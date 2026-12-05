//! Linux distribution ISO catalog.
//!
//! Each entry knows where its project publishes the current release and its
//! checksum list, so Rufix can offer "the latest Fedora Workstation" without
//! shipping version numbers that go stale:
//!
//! | Distro | Release lookup | Checksum |
//! |---|---|---|
//! | Fedora | `fedoraproject.org/releases.json` (Beta and test entries skipped) | SHA-256 in the same file |
//! | Ubuntu | newest supported entry of `changelogs.ubuntu.com/meta-release-lts` | `releases.ubuntu.com/<ver>/SHA256SUMS` |
//! | Debian | `cdimage.debian.org/debian-cd/current…/SHA256SUMS` | same file |
//! | Arch Linux | `archlinux.org/iso/latest/sha256sums.txt` | same file |
//! | CachyOS | ISO links on `cachyos.org/download/` | `<iso>.sha256` next to the ISO |
//! | PikaOS | ISO links on `pika-os.com` | `<iso>.md5` (PikaOS publishes MD5 only) |
//! | Linux Mint | newest version folder on the kernel.org Mint mirror | `sha256sum.txt` in that folder |
//! | openSUSE Tumbleweed | `…-Current.iso.sha256` | same file |
//!
//! Lookups only happen when the user picks a distro. The ISO can come from
//! any mirror a project redirects to, because the finished file is checked
//! against the hash fetched from the project's own listing.

use crate::download::{download_file, http_get, refuse_root};
use crate::writer::{ProgressCallback, WriteProgress};
use anyhow::{bail, Context, Result};
use std::cmp::Ordering;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

/// The checksum a project publishes for an ISO.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Checksum {
    Sha256(String),
    Md5(String),
}

impl Checksum {
    pub fn algorithm(&self) -> &'static str {
        match self {
            Checksum::Sha256(_) => "SHA-256",
            Checksum::Md5(_) => "MD5",
        }
    }

    pub fn hex(&self) -> &str {
        match self {
            Checksum::Sha256(h) | Checksum::Md5(h) => h,
        }
    }
}

/// One flavour of a distro (desktop environment, netinst, …).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Edition {
    pub id: &'static str,
    pub name: &'static str,
}

/// A distro in the catalog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Distro {
    pub id: &'static str,
    pub name: &'static str,
    /// Short description shown under the name.
    pub blurb: &'static str,
    /// The project's download page, offered when a lookup fails.
    pub homepage: &'static str,
    pub editions: &'static [Edition],
}

const fn ed(id: &'static str, name: &'static str) -> Edition {
    Edition { id, name }
}

static CATALOG: &[Distro] = &[
    Distro {
        id: "fedora",
        name: "Fedora",
        blurb: "Latest stable release",
        homepage: "https://fedoraproject.org/",
        editions: &[ed("workstation", "Workstation (GNOME)"), ed("kde", "KDE Plasma")],
    },
    Distro {
        id: "ubuntu",
        name: "Ubuntu",
        blurb: "Latest LTS desktop",
        homepage: "https://ubuntu.com/download/desktop",
        editions: &[ed("desktop", "Desktop")],
    },
    Distro {
        id: "debian",
        name: "Debian",
        blurb: "Current stable",
        homepage: "https://www.debian.org/distrib/",
        editions: &[
            ed("netinst", "Net installer"),
            ed("gnome", "Live GNOME"),
            ed("kde", "Live KDE Plasma"),
            ed("xfce", "Live Xfce"),
        ],
    },
    Distro {
        id: "arch",
        name: "Arch Linux",
        blurb: "Monthly installer snapshot",
        homepage: "https://archlinux.org/download/",
        editions: &[ed("installer", "Installer")],
    },
    Distro {
        id: "cachyos",
        name: "CachyOS",
        blurb: "Latest installer",
        homepage: "https://cachyos.org/download/",
        editions: &[ed("desktop", "Desktop"), ed("handheld", "Handheld")],
    },
    Distro {
        id: "pikaos",
        name: "PikaOS",
        blurb: "Latest release (MD5-checked)",
        homepage: "https://pika-os.com/",
        editions: &[
            ed("KDE", "KDE Plasma"),
            ed("GNOME", "GNOME"),
            ed("COSMIC", "COSMIC"),
            ed("Hyprland", "Hyprland"),
            ed("Niri", "Niri"),
        ],
    },
    Distro {
        id: "mint",
        name: "Linux Mint",
        blurb: "Latest release",
        homepage: "https://www.linuxmint.com/download.php",
        editions: &[ed("cinnamon", "Cinnamon"), ed("mate", "MATE"), ed("xfce", "Xfce")],
    },
    Distro {
        id: "opensuse",
        name: "openSUSE Tumbleweed",
        blurb: "Rolling snapshot",
        homepage: "https://get.opensuse.org/tumbleweed/",
        editions: &[ed("DVD", "Offline installer"), ed("NET", "Net installer"), ed("KDE-Live", "Live KDE Plasma")],
    },
];

/// Every distro Rufix can download, in display order.
pub fn catalog() -> &'static [Distro] {
    CATALOG
}

pub fn find(id: &str) -> Option<&'static Distro> {
    CATALOG.iter().find(|d| d.id == id)
}

/// A looked-up ISO: where to get it and what it must hash to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    pub url: String,
    pub file_name: String,
    pub checksum: Checksum,
}

// ---------------------------------------------------------------------------
// Parsing helpers (pure; tested against saved listings)
// ---------------------------------------------------------------------------

/// Parse a `sha256sum`/`md5sum` style listing: `<hex>  <name>`, `<hex> *<name>`
/// or `<hex>  ./dir/<name>`. Returns `(hash, bare file name)` pairs.
pub fn parse_sums(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let hash = parts.next()?;
            let name = parts.next()?.trim_start_matches('*');
            let name = name.rsplit('/').next()?;
            (hash.len() >= 32 && hash.chars().all(|c| c.is_ascii_hexdigit()) && !name.is_empty())
                .then(|| (hash.to_ascii_lowercase(), name.to_string()))
        })
        .collect()
}

/// Compare two strings by their embedded numbers ("22.10" > "22.3").
pub fn version_cmp(a: &str, b: &str) -> Ordering {
    fn nums(s: &str) -> Vec<u64> {
        s.split(|c: char| !c.is_ascii_digit()).filter(|p| !p.is_empty()).filter_map(|p| p.parse().ok()).collect()
    }
    nums(a).cmp(&nums(b))
}

/// Every `prefix…` URL in `html`, cut at the first quote, `&`, `<` or space.
fn links_with_prefix(html: &str, prefix: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut rest = html;
    while let Some(i) = rest.find(prefix) {
        let tail = &rest[i..];
        let end = tail[prefix.len()..]
            .find(|c: char| matches!(c, '"' | '\'' | '&' | '<' | '>' | ' ' | '\n'))
            .map_or(tail.len(), |e| e + prefix.len());
        let link = tail[..end].to_string();
        if !out.contains(&link) {
            out.push(link);
        }
        rest = &tail[end..];
    }
    out
}

fn base_name(url: &str) -> Option<String> {
    let name = url.rsplit('/').next()?;
    (!name.is_empty() && !name.contains("..")).then(|| name.to_string())
}

/// Fedora: newest stable `x86_64` live ISO of `variant` from `releases.json`.
pub fn pick_fedora(json: &str, variant: &str) -> Result<Resolved> {
    let entries: Vec<serde_json::Value> = serde_json::from_str(json).context("Fedora's releases.json is not valid JSON")?;
    let best = entries
        .iter()
        .filter(|e| e["arch"] == "x86_64" && e["variant"] == variant)
        .filter(|e| {
            let version = e["version"].as_str().unwrap_or("");
            let link = e["link"].as_str().unwrap_or("");
            !version.contains("Beta") && !link.contains("/test/") && link.ends_with(".iso")
        })
        .max_by(|a, b| version_cmp(a["version"].as_str().unwrap_or(""), b["version"].as_str().unwrap_or("")))
        .with_context(|| format!("no stable Fedora {variant} ISO in releases.json"))?;
    let url = best["link"].as_str().unwrap_or_default().to_string();
    let sha = best["sha256"].as_str().context("Fedora entry has no sha256")?;
    Ok(Resolved { file_name: base_name(&url).context("bad Fedora link")?, url, checksum: Checksum::Sha256(sha.to_ascii_lowercase()) })
}

/// Ubuntu: the newest supported version in `meta-release-lts` (e.g. `26.04`).
pub fn pick_ubuntu_version(meta: &str) -> Result<String> {
    let mut best: Option<String> = None;
    for block in meta.split("\n\n") {
        let field = |key: &str| block.lines().find_map(|l| l.strip_prefix(key)).map(str::trim);
        if field("Supported:") != Some("1") {
            continue;
        }
        if let Some(version) = field("Version:") {
            let version = version.split_whitespace().next().unwrap_or(version);
            // The release folder is named after MAJOR.MINOR; point releases live inside it.
            let folder: String = version.splitn(3, '.').take(2).collect::<Vec<_>>().join(".");
            if best.as_deref().is_none_or(|b| version_cmp(&folder, b) == Ordering::Greater) {
                best = Some(folder);
            }
        }
    }
    best.context("no supported Ubuntu LTS release in meta-release-lts")
}

/// Pick the newest file in a checksum listing named `<prefix><version><suffix>`,
/// where the version is digits and dots only (so `debian-edu-…` does not
/// match the `debian-` prefix).
pub fn pick_newest(sums: &[(String, String)], prefix: &str, suffix: &str) -> Option<(String, String)> {
    let version = |name: &str| -> Option<String> {
        let v = name.strip_prefix(prefix)?.strip_suffix(suffix)?;
        (!v.is_empty() && v.chars().all(|c| c.is_ascii_digit() || c == '.')).then(|| v.to_string())
    };
    sums.iter()
        .filter_map(|(h, n)| Some((version(n)?, h, n)))
        .max_by(|a, b| version_cmp(&a.0, &b.0))
        .map(|(_, h, n)| (h.clone(), n.clone()))
}

/// Newest numbered folder (`22.3/`) in an HTML directory index.
pub fn pick_index_folder(html: &str) -> Option<String> {
    links_with_prefix(html, "href=\"")
        .into_iter()
        .filter_map(|l| l.strip_prefix("href=\"").map(|s| s.trim_end_matches('/').to_string()))
        .filter(|d| !d.is_empty() && d.chars().all(|c| c.is_ascii_digit() || c == '.'))
        .max_by(|a, b| version_cmp(a, b))
}

/// CachyOS: newest `https://iso.cachyos.org/<edition>/<date>/…iso` link.
pub fn pick_cachyos(html: &str, edition: &str) -> Option<String> {
    links_with_prefix(html, &format!("https://iso.cachyos.org/{edition}/"))
        .into_iter()
        .filter(|l| l.ends_with(".iso") && l.contains(&format!("cachyos-{edition}-linux-")))
        .max_by(|a, b| version_cmp(a, b))
}

/// PikaOS: newest non-NVIDIA ISO link for a desktop (`KDE`, `GNOME`, …).
pub fn pick_pikaos(html: &str, desktop: &str) -> Option<String> {
    links_with_prefix(html, "https://iso.pika-os.com/")
        .into_iter()
        .filter(|l| l.ends_with(".iso") && !l.contains("NVIDIA") && l.contains(&format!("-{desktop}-")))
        .max_by(|a, b| version_cmp(a, b))
}

fn checksum_for(sums: &[(String, String)], name: &str) -> Option<String> {
    sums.iter().find(|(_, n)| n == name).map(|(h, _)| h.clone())
}

// ---------------------------------------------------------------------------
// Network lookups
// ---------------------------------------------------------------------------

/// Look up the current ISO of `distro`/`edition`. A failed lookup names the
/// project's download page, since some projects refuse automated requests
/// for a while (PikaOS's CDN does after a few lookups).
pub fn resolve(distro: &str, edition: &str) -> Result<Resolved> {
    let d = find(distro).with_context(|| format!("unknown distro `{distro}`"))?;
    if !d.editions.iter().any(|e| e.id == edition) {
        bail!("{} has no edition `{edition}`", d.name);
    }
    lookup(distro, edition).with_context(|| {
        format!("could not look up the latest {} ISO; try again later or download it from {}", d.name, d.homepage)
    })
}

fn lookup(distro: &str, edition: &str) -> Result<Resolved> {
    let resolved = match distro {
        "fedora" => {
            let variant = if edition == "kde" { "KDE" } else { "Workstation" };
            pick_fedora(&http_get("https://fedoraproject.org/releases.json")?, variant)?
        }
        "ubuntu" => {
            let version = pick_ubuntu_version(&http_get("https://changelogs.ubuntu.com/meta-release-lts")?)?;
            let base = format!("https://releases.ubuntu.com/{version}/");
            let sums = parse_sums(&http_get(&format!("{base}SHA256SUMS"))?);
            let (hash, name) = pick_newest(&sums, "ubuntu-", "-desktop-amd64.iso")
                .with_context(|| format!("no desktop ISO in Ubuntu {version}'s SHA256SUMS"))?;
            Resolved { url: format!("{base}{name}"), file_name: name, checksum: Checksum::Sha256(hash) }
        }
        "debian" => {
            let (base, prefix, suffix) = match edition {
                "netinst" => ("https://cdimage.debian.org/debian-cd/current/amd64/iso-cd/", "debian-", "-amd64-netinst.iso"),
                "gnome" => ("https://cdimage.debian.org/debian-cd/current-live/amd64/iso-hybrid/", "debian-live-", "-amd64-gnome.iso"),
                "kde" => ("https://cdimage.debian.org/debian-cd/current-live/amd64/iso-hybrid/", "debian-live-", "-amd64-kde.iso"),
                _ => ("https://cdimage.debian.org/debian-cd/current-live/amd64/iso-hybrid/", "debian-live-", "-amd64-xfce.iso"),
            };
            let sums = parse_sums(&http_get(&format!("{base}SHA256SUMS"))?);
            let (hash, name) = pick_newest(&sums, prefix, suffix).context("no matching ISO in Debian's SHA256SUMS")?;
            Resolved { url: format!("{base}{name}"), file_name: name, checksum: Checksum::Sha256(hash) }
        }
        "arch" => {
            let sums = parse_sums(&http_get("https://archlinux.org/iso/latest/sha256sums.txt")?);
            let (hash, name) = pick_arch(&sums).context("no dated ISO in Arch's sha256sums.txt")?;
            Resolved {
                url: format!("https://geo.mirror.pkgbuild.com/iso/latest/{name}"),
                file_name: name,
                checksum: Checksum::Sha256(hash),
            }
        }
        "cachyos" => {
            let url = pick_cachyos(&http_get("https://cachyos.org/download/")?, edition)
                .context("no ISO link found on cachyos.org/download/")?;
            let name = base_name(&url).context("bad CachyOS link")?;
            let sums = parse_sums(&http_get(&format!("{url}.sha256"))?);
            let hash = checksum_for(&sums, &name).context("CachyOS checksum file does not list the ISO")?;
            Resolved { url, file_name: name, checksum: Checksum::Sha256(hash) }
        }
        "pikaos" => {
            let url = pick_pikaos(&http_get("https://pika-os.com/")?, edition)
                .context("no ISO link found on pika-os.com")?;
            let name = base_name(&url).context("bad PikaOS link")?;
            let md5_url = format!("{}.md5", url.trim_end_matches(".iso"));
            let sums = parse_sums(&http_get(&md5_url)?);
            let hash = checksum_for(&sums, &name).context("PikaOS checksum file does not list the ISO")?;
            Resolved { url, file_name: name, checksum: Checksum::Md5(hash) }
        }
        "mint" => {
            const MIRROR: &str = "https://mirrors.edge.kernel.org/linuxmint/stable/";
            let version = pick_index_folder(&http_get(MIRROR)?).context("no release folder on the Mint mirror")?;
            let base = format!("{MIRROR}{version}/");
            let sums = parse_sums(&http_get(&format!("{base}sha256sum.txt"))?);
            let name = format!("linuxmint-{version}-{edition}-64bit.iso");
            let hash = checksum_for(&sums, &name).with_context(|| format!("{name} is not in Mint's sha256sum.txt"))?;
            Resolved { url: format!("{base}{name}"), file_name: name, checksum: Checksum::Sha256(hash) }
        }
        "opensuse" => {
            const BASE: &str = "https://download.opensuse.org/tumbleweed/iso/";
            let sums = parse_sums(&http_get(&format!("{BASE}openSUSE-Tumbleweed-{edition}-x86_64-Current.iso.sha256"))?);
            let (hash, name) = sums.into_iter().next().context("empty openSUSE checksum file")?;
            Resolved { url: format!("{BASE}{name}"), file_name: name, checksum: Checksum::Sha256(hash) }
        }
        other => bail!("no lookup for `{other}`"),
    };
    if resolved.file_name.starts_with('.') || resolved.file_name.contains('/') {
        bail!("refusing unsafe file name `{}`", resolved.file_name);
    }
    Ok(resolved)
}

/// Arch lists the ISO twice (dated and `archlinux-x86_64.iso`); prefer the
/// dated name so the saved file says which snapshot it is.
pub fn pick_arch(sums: &[(String, String)]) -> Option<(String, String)> {
    pick_newest(sums, "archlinux-", "-x86_64.iso")
}

/// Outcome of a Linux download.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinuxDownload {
    pub path: PathBuf,
    pub checksum: Checksum,
}

/// Hash `path` and compare it with `expected`. A mismatch renames the file
/// to `<name>.bad` and fails.
pub fn verify_checksum(path: &Path, expected: &Checksum, progress: ProgressCallback<'_>) -> Result<()> {
    progress(WriteProgress::Phase(format!("Computing {}", expected.algorithm())));
    let actual = match expected {
        Checksum::Sha256(_) => crate::hash::compute_sha256(path)?,
        Checksum::Md5(_) => crate::hash::compute_md5(path)?,
    };
    if actual.eq_ignore_ascii_case(expected.hex()) {
        return Ok(());
    }
    let bad = PathBuf::from(format!("{}.bad", path.display()));
    let _ = std::fs::rename(path, &bad);
    bail!(
        "{} mismatch: {} has {actual}, but the published value is {}. The file was kept as {} — do not use it; delete it and download again.",
        expected.algorithm(),
        path.display(),
        expected.hex(),
        bad.display()
    )
}

/// Look up, download (resuming a `.part` file) and verify a distro ISO.
pub fn download_linux(
    distro: &str,
    edition: &str,
    out_dir: &Path,
    cancel: Option<&AtomicBool>,
    progress: ProgressCallback<'_>,
) -> Result<LinuxDownload> {
    refuse_root()?;
    let name = find(distro).map(|d| d.name).unwrap_or(distro);
    progress(WriteProgress::Phase(format!("Looking up the latest {name} ISO")));
    let resolved = resolve(distro, edition)?;
    let dest = out_dir.join(&resolved.file_name);
    let path = if dest.is_file() {
        progress(WriteProgress::Phase(format!("{} already exists; verifying it", dest.display())));
        dest
    } else {
        download_file(&resolved.url, out_dir, &resolved.file_name, cancel, progress)?
    };
    verify_checksum(&path, &resolved.checksum, progress)?;
    Ok(LinuxDownload { path, checksum: resolved.checksum })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> String {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/distros").join(name);
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
    }

    #[test]
    fn catalog_is_well_formed() {
        assert!(catalog().len() >= 8);
        for d in catalog() {
            assert!(!d.editions.is_empty(), "{}", d.id);
            assert!(d.homepage.starts_with("https://"));
            assert_eq!(find(d.id), Some(d));
        }
    }

    #[test]
    fn parses_checksum_listings() {
        let sums = parse_sums("ABCDEF0123456789abcdef0123456789  ./output/a.iso\nnot a line\n0123456789abcdef0123456789abcdef *b.iso\n");
        assert_eq!(sums[0], ("abcdef0123456789abcdef0123456789".into(), "a.iso".into()));
        assert_eq!(sums[1].1, "b.iso");
        assert_eq!(sums.len(), 2);
    }

    #[test]
    fn compares_versions_numerically() {
        assert_eq!(version_cmp("22.10", "22.3"), Ordering::Greater);
        assert_eq!(version_cmp("45", "45 Beta"), Ordering::Equal);
        assert_eq!(version_cmp("26.04.1", "26.04"), Ordering::Greater);
    }

    #[test]
    fn picks_fedora_stable_release() {
        let r = pick_fedora(&fixture("fedora-releases.json"), "Workstation").unwrap();
        assert!(r.url.contains("/releases/45/Workstation/x86_64/iso/"), "{}", r.url);
        assert_eq!(r.file_name, "Fedora-Workstation-Live-45-1.4.x86_64.iso");
        assert!(matches!(r.checksum, Checksum::Sha256(ref h) if h.len() == 64));
        let kde = pick_fedora(&fixture("fedora-releases.json"), "KDE").unwrap();
        assert!(kde.file_name.starts_with("Fedora-KDE-Desktop-Live-45"));
    }

    #[test]
    fn picks_ubuntu_lts_and_point_release() {
        assert_eq!(pick_ubuntu_version(&fixture("ubuntu-meta-release-lts")).unwrap(), "26.04");
        let sums = parse_sums(&fixture("ubuntu-SHA256SUMS"));
        let (hash, name) = pick_newest(&sums, "ubuntu-", "-desktop-amd64.iso").unwrap();
        assert_eq!(name, "ubuntu-26.04.1-desktop-amd64.iso");
        assert!(hash.starts_with("601e30fb"));
    }

    #[test]
    fn picks_debian_flavours() {
        let net = parse_sums(&fixture("debian-netinst-SHA256SUMS"));
        assert_eq!(pick_newest(&net, "debian-", "-amd64-netinst.iso").unwrap().1, "debian-13.8.0-amd64-netinst.iso");
        let live = parse_sums(&fixture("debian-live-SHA256SUMS"));
        for flavour in ["gnome", "kde", "xfce"] {
            let suffix = format!("-amd64-{flavour}.iso");
            let (_, name) = pick_newest(&live, "debian-live-", &suffix).unwrap();
            assert_eq!(name, format!("debian-live-13.8.0{suffix}"));
        }
    }

    #[test]
    fn picks_arch_dated_iso() {
        let (hash, name) = pick_arch(&parse_sums(&fixture("arch-sha256sums.txt"))).unwrap();
        assert_eq!(name, "archlinux-2026.12.01-x86_64.iso");
        assert!(hash.starts_with("f8afaefe"));
    }

    #[test]
    fn picks_cachyos_and_pikaos_links() {
        let html = fixture("cachyos-download-snippet.html");
        assert_eq!(
            pick_cachyos(&html, "desktop").unwrap(),
            "https://iso.cachyos.org/desktop/261123/cachyos-desktop-linux-261123.iso"
        );
        assert!(pick_cachyos(&html, "handheld").unwrap().ends_with("cachyos-handheld-linux-260628.iso"));
        let sums = parse_sums(&fixture("cachyos-desktop.sha256"));
        assert!(checksum_for(&sums, "cachyos-desktop-linux-261123.iso").is_some());

        let pika = fixture("pikaos-home-snippet.html");
        let kde = pick_pikaos(&pika, "KDE").unwrap();
        assert_eq!(kde, "https://iso.pika-os.com/PikaOS-Nest-KDE-4.0-amd64-v3-26.08.20-4.iso");
        assert!(pick_pikaos(&pika, "Niri").unwrap().contains("-Niri-"));
        let md5 = parse_sums(&fixture("pikaos-kde.md5"));
        assert_eq!(checksum_for(&md5, "PikaOS-Nest-KDE-4.0-amd64-v3-26.08.20-4.iso").unwrap().len(), 32);
    }

    #[test]
    fn picks_mint_and_opensuse() {
        assert_eq!(pick_index_folder(&fixture("mint-stable-index.html")).unwrap(), "22.3");
        let sums = parse_sums(&fixture("mint-sha256sum.txt"));
        assert!(checksum_for(&sums, "linuxmint-22.3-xfce-64bit.iso").is_some());
        let suse = parse_sums(&fixture("opensuse-dvd.sha256"));
        assert_eq!(suse[0].1, "openSUSE-Tumbleweed-DVD-x86_64-Snapshot20261204-Media.iso");
    }

    #[test]
    fn verify_checksum_flags_mismatches() {
        let dir = std::env::temp_dir().join(format!("rufix-distro-verify-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("x.iso");
        std::fs::write(&file, b"abc").unwrap();
        let mut noop = |_: WriteProgress| {};
        let md5 = Checksum::Md5("900150983cd24fb0d6963f7d28e17f72".into());
        verify_checksum(&file, &md5, &mut noop).unwrap();
        let wrong = Checksum::Sha256("00".repeat(32));
        assert!(verify_checksum(&file, &wrong, &mut noop).is_err());
        assert!(dir.join("x.iso.bad").is_file());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
