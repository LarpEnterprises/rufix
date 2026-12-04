//! Legacy BIOS boot for Linux ISOs written in ISO mode on MBR drives.
//!
//! A Linux ISO boots on BIOS from a CD through its own El Torito loader:
//! ISOLINUX (Mint, Debian, Arch, Void) or a GRUB El Torito image (Fedora,
//! Proxmox). Neither works from a USB stick, so after extracting the ISO,
//! Rufix installs the matching hard-disk loader on the stick:
//!
//! - **Syslinux** for ISOLINUX ISOs: `ldlinux.sys` in the directory that holds
//!   `isolinux.bin`, a `syslinux.cfg` copied from `isolinux.cfg` (Syslinux
//!   doesn't read `isolinux.cfg`), and Syslinux's MBR. The ISO's `.c32`
//!   modules are replaced with the installer's own: they must come from the
//!   same Syslinux release as `ldlinux.sys`, or menus fail to load.
//! - **GRUB** (`i386-pc`) for GRUB ISOs: `grub-install` puts `core.img` in the
//!   gap before partition 1 and a matching module set in `/boot/grub`, which
//!   then reads the ISO's own `grub.cfg`.
//!
//! Both are run as separate programs (`syslinux`, `grub-install`), like `7z`.
//!
//! Live ISOs also find their files again by volume label (`CDLABEL=`,
//! `archisolabel=`, `search --label`). A FAT32 label holds only 11 upper-case
//! characters, so [`rewrite_iso_label`] points those references at the
//! stick's label. That matters on UEFI too.

use anyhow::{bail, Context, Result};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::iso::{parse_7z_slt, ArchiveEntry};
use crate::writer::find_binary;

pub const SYSLINUX: &str = "syslinux";
const GRUB_INSTALL_NAMES: &[&str] = &["grub-install", "grub2-install"];

/// Bytes of boot code in an MBR, before the disk signature and partition table.
const MBR_CODE_BYTES: usize = 440;
/// Config files larger than this are not boot menus; leave them alone.
const MAX_CONFIG_BYTES: u64 = 1024 * 1024;

/// The BIOS boot loader a Linux ISO uses, as found in its file list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinuxLoader {
    /// ISOLINUX: `dir` holds `isolinux.bin` (no leading or trailing `/`).
    Syslinux { dir: String },
    /// GRUB El Torito image; `config` is the ISO's BIOS `grub.cfg`.
    Grub { config: String },
}

impl LinuxLoader {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Syslinux { .. } => "Syslinux",
            Self::Grub { .. } => "GRUB",
        }
    }
}

/// Find the BIOS boot loader in an ISO's file list. ISOLINUX wins when an
/// ISO has both (Mint ships GRUB only for UEFI).
pub fn detect_loader(entries: &[ArchiveEntry]) -> Option<LinuxLoader> {
    let lower: Vec<String> = entries.iter().map(|e| e.path.trim_start_matches('/').to_ascii_lowercase()).collect();
    let has = |p: &str| lower.iter().any(|l| l == p);

    for (entry, l) in entries.iter().zip(&lower) {
        let Some(dir) = l.strip_suffix("isolinux.bin") else { continue };
        if !(dir.is_empty() || dir.ends_with('/')) {
            continue;
        }
        let dir_l = dir.trim_end_matches('/');
        let prefix = if dir_l.is_empty() { String::new() } else { format!("{dir_l}/") };
        if has(&format!("{prefix}isolinux.cfg")) || has(&format!("{prefix}syslinux.cfg")) {
            let path = entry.path.trim_start_matches('/');
            let dir = path[..path.len() - "isolinux.bin".len()].trim_end_matches('/');
            return Some(LinuxLoader::Syslinux { dir: dir.to_string() });
        }
    }

    let grub_eltorito = lower.iter().any(|l| l.ends_with("/eltorito.img") || l == "eltorito.img");
    if grub_eltorito {
        for cfg in ["boot/grub/grub.cfg", "boot/grub2/grub.cfg"] {
            if let Some(i) = lower.iter().position(|l| l == cfg) {
                return Some(LinuxLoader::Grub { config: entries[i].path.trim_start_matches('/').to_string() });
            }
        }
    }
    None
}

/// List the ISO with `7z` and find its BIOS boot loader.
pub fn detect_loader_in_iso(iso: &Path) -> Result<Option<LinuxLoader>> {
    let out = Command::new(find_binary("7z"))
        .args(["l", "-slt", "--"])
        .arg(iso)
        .output()
        .context("failed to run 7z (is it installed?)")?;
    if !out.status.success() {
        bail!("`7z l` could not list {}", iso.display());
    }
    Ok(detect_loader(&parse_7z_slt(&String::from_utf8_lossy(&out.stdout))))
}

// ---------------------------------------------------------------------------
// Tools
// ---------------------------------------------------------------------------

fn runs(program: &Path) -> bool {
    Command::new(program).arg("--version").output().is_ok_and(|o| o.status.success())
}

/// Directories holding Syslinux's BIOS modules (`ldlinux.c32` and friends)
/// on common distributions, bundled copy first.
fn syslinux_module_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = crate::writer::bundled_data_dir("syslinux").into_iter().collect();
    for d in ["/usr/lib/syslinux/bios", "/usr/lib/syslinux/modules/bios", "/usr/share/syslinux", "/usr/lib/syslinux"] {
        dirs.push(PathBuf::from(d));
    }
    dirs
}

/// The Syslinux module directory: it must hold `ldlinux.c32`.
pub fn syslinux_module_dir() -> Option<PathBuf> {
    syslinux_module_dirs().into_iter().find(|d| d.join("ldlinux.c32").is_file())
}

/// Syslinux's MBR boot code.
pub fn syslinux_mbr() -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = syslinux_module_dirs().into_iter().map(|d| d.join("mbr.bin")).collect();
    candidates.push(PathBuf::from("/usr/lib/syslinux/mbr/mbr.bin"));
    candidates.push(PathBuf::from("/usr/lib/SYSLINUX/mbr.bin"));
    candidates.into_iter().find(|p| p.is_file())
}

/// `grub-install` (or Fedora's `grub2-install`), if it runs.
pub fn grub_install() -> Option<PathBuf> {
    GRUB_INSTALL_NAMES.iter().map(|n| find_binary(n)).find(|p| runs(p))
}

/// GRUB's BIOS (`i386-pc`) platform files, which `grub-install` needs. The
/// AppImage's own copy comes first, matching its bundled `grub-install`.
pub fn grub_bios_platform_dir() -> Option<PathBuf> {
    crate::writer::bundled_data_dir("grub/i386-pc")
        .into_iter()
        .chain(["/usr/lib/grub/i386-pc", "/usr/lib64/grub/i386-pc", "/usr/share/grub2/i386-pc"].iter().map(PathBuf::from))
        .find(|d| d.join("kernel.img").is_file())
}

/// What is missing to install `loader`, or `None` when everything is there.
pub fn missing_for(loader: &LinuxLoader) -> Option<String> {
    match loader {
        LinuxLoader::Syslinux { .. } => {
            let mut missing = Vec::new();
            if !runs(&find_binary(SYSLINUX)) {
                missing.push("the `syslinux` program");
            }
            if syslinux_module_dir().is_none() {
                missing.push("Syslinux's BIOS modules (ldlinux.c32)");
            }
            if syslinux_mbr().is_none() {
                missing.push("Syslinux's mbr.bin");
            }
            (!missing.is_empty()).then(|| format!("{} (install the `syslinux` package)", missing.join(", ")))
        }
        LinuxLoader::Grub { .. } => {
            let mut missing = Vec::new();
            if grub_install().is_none() {
                missing.push("`grub-install`");
            }
            if grub_bios_platform_dir().is_none() {
                missing.push("GRUB's BIOS files (i386-pc)");
            }
            (!missing.is_empty()).then(|| {
                format!(
                    "{} (install GRUB with BIOS support: `grub` on Arch, `grub-pc-bin` on Debian/Ubuntu, \
                     `grub2-pc-modules` on Fedora)",
                    missing.join(", ")
                )
            })
        }
    }
}

/// True when at least one of the two loaders could be installed. Used by
/// plans, which don't know yet which one the ISO needs.
pub fn any_loader_available() -> bool {
    missing_for(&LinuxLoader::Syslinux { dir: String::new() }).is_none()
        || missing_for(&LinuxLoader::Grub { config: String::new() }).is_none()
}

// ---------------------------------------------------------------------------
// Installing
// ---------------------------------------------------------------------------

/// Version banner inside an `isolinux.bin`, e.g. `ISOLINUX 6.04`.
pub fn isolinux_version(isolinux_bin: &[u8]) -> Option<String> {
    let needle = b"ISOLINUX ";
    let start = isolinux_bin.windows(needle.len()).position(|w| w == needle)? + needle.len();
    let version: String = isolinux_bin[start..]
        .iter()
        .take_while(|b| b.is_ascii_digit() || **b == b'.' || **b == b'-' || b.is_ascii_alphabetic())
        .map(|&b| b as char)
        .collect();
    (!version.is_empty()).then(|| version)
}

/// Prepare an extracted ISOLINUX tree at `root` for Syslinux. Returns the
/// number of `.c32` modules replaced with the installer's.
pub fn prepare_syslinux(root: &Path, dir: &str) -> Result<usize> {
    let modules = syslinux_module_dir().context("Syslinux's BIOS modules (ldlinux.c32) were not found")?;
    let boot_dir = root.join(dir);
    let mut replaced = 0;
    for entry in std::fs::read_dir(&boot_dir).with_context(|| format!("cannot read {}", boot_dir.display()))? {
        let path = entry?.path();
        let is_c32 = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("c32"));
        let Some(name) = path.file_name() else { continue };
        if is_c32 && modules.join(name).is_file() {
            std::fs::copy(modules.join(name), &path)
                .with_context(|| format!("cannot replace {}", path.display()))?;
            replaced += 1;
        }
    }
    std::fs::copy(modules.join("ldlinux.c32"), boot_dir.join("ldlinux.c32")).context("cannot copy ldlinux.c32")?;
    // Syslinux 5+ menu modules need these libraries, which ISOs built with
    // older releases (4.x) don't ship.
    for lib in std::fs::read_dir(&modules)?.flatten().map(|e| e.file_name()) {
        let name = lib.to_string_lossy();
        if name.starts_with("lib") && name.ends_with(".c32") && !boot_dir.join(&lib).exists() {
            std::fs::copy(modules.join(&lib), boot_dir.join(&lib))
                .with_context(|| format!("cannot copy {name}"))?;
        }
    }

    let syslinux_cfg = boot_dir.join("syslinux.cfg");
    if !syslinux_cfg.exists() {
        std::fs::copy(boot_dir.join("isolinux.cfg"), &syslinux_cfg).context("cannot create syslinux.cfg")?;
    }
    Ok(replaced)
}

/// Install Syslinux into the (unmounted) FAT partition `part`, with
/// `ldlinux.sys` in `dir`, and write Syslinux's MBR to `disk`.
pub fn install_syslinux(disk: &str, part: &str, dir: &str) -> Result<()> {
    let directory = format!("/{dir}");
    run(&find_binary(SYSLINUX), &["--install", "--directory", &directory, part])?;
    let mbr = syslinux_mbr().context("Syslinux's mbr.bin was not found")?;
    write_mbr_code(disk, &std::fs::read(&mbr).with_context(|| format!("cannot read {}", mbr.display()))?)
}

/// Write MBR boot code to `disk`, keeping its disk signature and partition table.
pub fn write_mbr_code(disk: &str, code: &[u8]) -> Result<()> {
    if code.len() < MBR_CODE_BYTES.min(64) {
        bail!("MBR boot code is only {} bytes", code.len());
    }
    let code = &code[..code.len().min(MBR_CODE_BYTES)];
    let mut dev = OpenOptions::new().write(true).open(disk).with_context(|| format!("cannot open {disk}"))?;
    dev.write_all(code).with_context(|| format!("cannot write the MBR of {disk}"))?;
    dev.sync_all().with_context(|| format!("cannot flush {disk}"))
}

/// Install GRUB for BIOS to `disk`, with its files under `root/boot/grub`
/// (`root` is the mounted partition). If the ISO keeps its BIOS config
/// somewhere else (Fedora: `boot/grub2/grub.cfg`), a one-line
/// `boot/grub/grub.cfg` hands over to it. With no `config`, GRUB starts at
/// its prompt (the standalone GRUB boot selection).
pub fn install_grub(disk: &str, root: &Path, config: Option<&str>) -> Result<()> {
    let grub_install = grub_install().context("`grub-install` was not found")?;
    let platform = grub_bios_platform_dir().context("GRUB's BIOS files (i386-pc) were not found")?;
    let boot = root.join("boot");
    let boot_arg = format!("--boot-directory={}", boot.display());
    let dir_arg = format!("--directory={}", platform.display());
    run(
        &grub_install,
        &["--target=i386-pc", &dir_arg, &boot_arg, "--locales=", "--themes=", "--fonts=", "--force", disk],
    )?;
    let default_cfg = boot.join("grub/grub.cfg");
    let Some(config) = config else { return Ok(()) };
    if !default_cfg.exists() {
        std::fs::write(&default_cfg, grub_stub_config(config))
            .with_context(|| format!("cannot write {}", default_cfg.display()))?;
    }
    Ok(())
}

pub fn grub_stub_config(config: &str) -> String {
    format!("# Written by Rufix: hand over to the ISO's own menu.\nconfigfile /{}\n", config.trim_start_matches('/'))
}

fn run(program: &Path, args: &[&str]) -> Result<()> {
    let out = Command::new(program)
        .args(args)
        .output()
        .with_context(|| format!("failed to run {}", program.display()))?;
    if !out.status.success() {
        bail!(
            "`{} {}` failed ({}): {}{}",
            program.display(),
            args.join(" "),
            out.status,
            String::from_utf8_lossy(&out.stdout).trim(),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Volume label references
// ---------------------------------------------------------------------------

/// Point the ISO's label references in boot configs (`*.cfg`, `*.conf`)
/// under `root` at the stick's label. Returns the files changed.
pub fn rewrite_iso_label(root: &Path, iso_label: &str, stick_label: &str) -> Result<Vec<PathBuf>> {
    let mut changed = Vec::new();
    if iso_label.is_empty() || iso_label == stick_label {
        return Ok(changed);
    }
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).with_context(|| format!("cannot read {}", dir.display()))? {
            let entry = entry?;
            let path = entry.path();
            let ft = entry.file_type()?;
            if ft.is_dir() {
                stack.push(path);
                continue;
            }
            let is_config = path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("cfg") || e.eq_ignore_ascii_case("conf"));
            if !ft.is_file() || !is_config || entry.metadata()?.len() > MAX_CONFIG_BYTES {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else { continue };
            if let Some(new) = replace_label_refs(&text, iso_label, stick_label) {
                std::fs::write(&path, new).with_context(|| format!("cannot rewrite {}", path.display()))?;
                changed.push(path);
            }
        }
    }
    changed.sort();
    Ok(changed)
}

/// Replace label references in one config. Only occurrences right after a
/// `label=`, `label ` or GRUB's ` -l ` (any case, optional quote) are touched, so menu titles
/// that happen to contain the label stay as they are. Labels with spaces
/// are also matched in their `\x20`-escaped form, which kernel command lines use.
pub fn replace_label_refs(text: &str, iso_label: &str, stick_label: &str) -> Option<String> {
    let forms = [
        (iso_label.to_string(), stick_label.to_string()),
        (iso_label.replace(' ', "\\x20"), stick_label.replace(' ', "\\x20")),
    ];
    let mut out = text.to_string();
    let mut any = false;
    for (from, to) in forms.iter() {
        if from.is_empty() {
            continue;
        }
        let mut result = String::with_capacity(out.len());
        let mut rest = out.as_str();
        while let Some(i) = rest.find(from.as_str()) {
            let before = &rest[..i];
            result.push_str(before);
            let mut tail: Vec<char> = result.chars().rev().take(10).collect();
            tail.reverse();
            let tail: String = tail.into_iter().collect();
            let p = tail.trim_end_matches(['"', '\'']).to_ascii_lowercase();
            let end = i + from.len();
            let next = rest[end..].chars().next();
            let token_ends = next.map_or(true, |c| !(c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.'));
            if (p.ends_with("label=") || p.ends_with("label ") || p.ends_with(" -l ")) && token_ends {
                result.push_str(to);
                any = true;
            } else {
                result.push_str(from);
            }
            rest = &rest[end..];
        }
        result.push_str(rest);
        out = result;
    }
    any.then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries(paths: &[&str]) -> Vec<ArchiveEntry> {
        paths.iter().map(|p| ArchiveEntry { path: p.to_string(), size: 1 }).collect()
    }

    #[test]
    fn detects_isolinux_in_any_directory() {
        let mint = entries(&["isolinux/isolinux.bin", "isolinux/isolinux.cfg", "boot/grub/grub.cfg", "EFI/boot/bootx64.efi"]);
        assert_eq!(detect_loader(&mint), Some(LinuxLoader::Syslinux { dir: "isolinux".into() }));
        let arch = entries(&["boot/syslinux/isolinux.bin", "boot/syslinux/syslinux.cfg"]);
        assert_eq!(detect_loader(&arch), Some(LinuxLoader::Syslinux { dir: "boot/syslinux".into() }));
        let root = entries(&["isolinux.bin", "isolinux.cfg"]);
        assert_eq!(detect_loader(&root), Some(LinuxLoader::Syslinux { dir: String::new() }));
    }

    #[test]
    fn isolinux_without_a_config_is_not_used() {
        assert_eq!(detect_loader(&entries(&["isolinux/isolinux.bin"])), None);
        assert_eq!(detect_loader(&entries(&["boot/myisolinux.bin", "boot/isolinux.cfg"])), None);
    }

    #[test]
    fn detects_grub_eltorito_and_its_config() {
        let proxmox = entries(&["boot/grub/i386-pc/eltorito.img", "boot/grub/grub.cfg"]);
        assert_eq!(detect_loader(&proxmox), Some(LinuxLoader::Grub { config: "boot/grub/grub.cfg".into() }));
        let fedora = entries(&["boot/x86_64/loader/eltorito.img", "boot/grub2/grub.cfg", "EFI/BOOT/grub.cfg"]);
        assert_eq!(detect_loader(&fedora), Some(LinuxLoader::Grub { config: "boot/grub2/grub.cfg".into() }));
        assert_eq!(detect_loader(&entries(&["boot/grub/grub.cfg", "EFI/BOOT/BOOTX64.EFI"])), None);
    }

    #[test]
    fn reads_the_isolinux_version_banner() {
        let mut bin = vec![0u8; 64];
        bin.extend_from_slice(b"ISOLINUX 6.04 6.04-pre1  Copyright");
        assert_eq!(isolinux_version(&bin).as_deref(), Some("6.04"));
        assert_eq!(isolinux_version(b"nothing here"), None);
    }

    #[test]
    fn rewrites_only_label_references() {
        let cfg = "menuentry 'Start Fedora-KDE-Live-42' {\n\
                   linux /vmlinuz root=live:CDLABEL=Fedora-KDE-Live-42 rd.live.image\n\
                   search --no-floppy --set=root --label 'Fedora-KDE-Live-42'\n}\n";
        let out = replace_label_refs(cfg, "Fedora-KDE-Live-42", "FEDORA-KDE-").unwrap();
        assert!(out.contains("'Start Fedora-KDE-Live-42'"));
        assert!(out.contains("root=live:CDLABEL=FEDORA-KDE- rd.live.image"));
        assert!(out.contains("--label 'FEDORA-KDE-'"));
    }

    #[test]
    fn rewrites_arch_and_escaped_labels() {
        let arch = "APPEND archisobasedir=arch archisolabel=COS_202606\n";
        assert_eq!(replace_label_refs(arch, "COS_202606", "MYSTICK").unwrap(), "APPEND archisobasedir=arch archisolabel=MYSTICK\n");
        let spaced = "linux /vmlinuz root=live:LABEL=My\\x20Distro\\x201 quiet\n";
        assert_eq!(
            replace_label_refs(spaced, "My Distro 1", "MY DISTRO").unwrap(),
            "linux /vmlinuz root=live:LABEL=MY\\x20DISTRO quiet\n"
        );
    }

    #[test]
    fn rewrites_grub_short_label_flag() {
        assert_eq!(replace_label_refs("search -s -l 'MY ISO 1'", "MY ISO 1", "MY ISO").unwrap(), "search -s -l 'MY ISO'");
    }

    #[test]
    fn leaves_longer_labels_and_unrelated_text_alone() {
        assert_eq!(replace_label_refs("CDLABEL=VOID_LIVE_2", "VOID_LIVE", "X"), None);
        assert_eq!(replace_label_refs("title VOID_LIVE", "VOID_LIVE", "X"), None);
    }

    #[test]
    fn rewrites_config_files_on_disk() {
        let dir = std::env::temp_dir().join(format!("rufix-label-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("boot/grub")).unwrap();
        std::fs::write(dir.join("boot/grub/grub.cfg"), "search --label PVE-9\n").unwrap();
        std::fs::write(dir.join("boot/grub/notes.txt"), "search --label PVE-9\n").unwrap();
        let changed = rewrite_iso_label(&dir, "PVE-9", "PVE9").unwrap();
        assert_eq!(changed, vec![dir.join("boot/grub/grub.cfg")]);
        assert_eq!(std::fs::read_to_string(dir.join("boot/grub/grub.cfg")).unwrap(), "search --label PVE9\n");
        assert_eq!(std::fs::read_to_string(dir.join("boot/grub/notes.txt")).unwrap(), "search --label PVE-9\n");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn grub_stub_points_at_the_iso_config() {
        assert_eq!(grub_stub_config("boot/grub2/grub.cfg"), "# Written by Rufix: hand over to the ISO's own menu.\nconfigfile /boot/grub2/grub.cfg\n");
    }
}
