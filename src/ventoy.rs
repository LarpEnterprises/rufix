//! Ventoy bootable multi-ISO USB creator and integrity verifier.
//!
//! Fetches the latest official Ventoy Linux release tarball from GitHub
//! (`ventoy/Ventoy`), verifies its SHA-256 against `sha256.txt`, runs
//! `Ventoy2Disk.sh` against the target block device, optionally reformats
//! partition 1 to the chosen Ventoy-supported filesystem (exFAT, NTFS, FAT32,
//! UDF, ext2/3/4), copies selected bootable image files, and verifies both
//! copied file SHA-256 hashes (via unmount + read-only remount) and partition
//! filesystem integrity.

use anyhow::{bail, Context, Result};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::devices::{format_bytes, refuse_system_device, BlockDevice};
use crate::iso::inspect_iso;
use crate::options::{
    Architecture, ClusterSize, FileSystem, PartitionScheme, WindowsUserExperience,
};
use crate::rules::check_ventoy_images_fit_device;
use crate::verify::verify_partition_fs;
use crate::wue::generate_ventoy_unattend_xml;
use crate::writer::{
    create_private_temp_dir, ensure_root, find_binary, format_partition, mount_partition,
    mount_with_cleanup, mounted_devices, partition_path, sanitize_volume_label,
    unmount_child_partitions, unmount_retrying, wait_for_partition_node, ProgressCallback,
    WriteProgress, WriteStep,
};

/// Base URL for official Ventoy GitHub releases.
pub const VENTOY_RELEASES_URL: &str = "https://github.com/ventoy/Ventoy/releases";

/// Official Ventoy-supported bootable image file extensions (case-insensitive).
///
/// Per Ventoy documentation: ISO, WIM, IMG, VHD, VHDX, and EFI files.
pub const SUPPORTED_EXTENSIONS: &[&str] = &["iso", "wim", "img", "vhd", "vhdx", "efi"];

/// Options for flashing Ventoy and copying bootable images onto a drive.
#[derive(Debug, Clone)]
pub struct VentoyOptions {
    pub device: BlockDevice,
    pub scheme: PartitionScheme,
    pub filesystem: FileSystem,
    pub label: String,
    /// Enable Secure Boot support (`Ventoy2Disk.sh -s` vs `-S`).
    pub secure_boot: bool,
    /// Bootable images to copy to the Ventoy data partition after installation.
    pub images: Vec<PathBuf>,
    /// Windows setup options applied to every Windows ISO in `images` through
    /// Ventoy's `auto_install` plugin. `None` (or no active option) writes no
    /// answer file.
    pub wue: Option<WindowsUserExperience>,
    /// Extra Windows drivers, copied to `$WinPEDriver$` on the Ventoy data
    /// partition, where Windows Setup looks for them on every drive.
    pub drivers_dir: Option<PathBuf>,
    /// Install the Rufix boot menu theme (`ventoy/theme/rufix/`).
    pub theme: bool,
    pub dry_run: bool,
}

/// Seconds Ventoy's boot-time template menu waits before picking the Rufix
/// answer file. The menu always offers "Boot without auto installation
/// template", so the drive can still boot Windows Setup untouched (for
/// "Repair your computer", say).
pub const AUTO_INSTALL_TIMEOUT_SECS: u32 = 10;

/// A queued image that Windows Setup will boot from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowsImage {
    /// File name at the root of the Ventoy partition.
    pub file_name: String,
    pub arch: Architecture,
    /// The ISO's own answer file, if it has one (see
    /// [`IsoReport::own_answer_file`](crate::iso::IsoReport::own_answer_file)).
    pub own_answer_file: Option<&'static str>,
}

/// Inspect the queued images and return the Windows ISOs with their
/// architecture. Only `.iso` files are considered: Ventoy's `auto_install`
/// plugin applies to ISOs.
pub fn detect_windows_images(images: &[(PathBuf, String, u64)]) -> Vec<WindowsImage> {
    images
        .iter()
        .filter(|(path, _, _)| {
            path.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("iso"))
        })
        .filter_map(|(path, name, _)| {
            let report = inspect_iso(path, false).ok()?;
            (report.is_windows_iso || report.has_wintogo).then(|| WindowsImage {
                file_name: name.clone(),
                arch: report.detected_arch,
                own_answer_file: report.own_answer_file(),
            })
        })
        .collect()
}

/// Path of the answer file for `arch`, relative to the Ventoy partition root.
pub fn template_rel_path(arch: Architecture) -> String {
    format!("ventoy/script/rufix-{}.xml", arch.xml_name())
}

/// Path of Ventoy's plugin configuration, relative to the partition root.
pub const VENTOY_JSON_REL_PATH: &str = "ventoy/ventoy.json";

/// Folder of the Rufix boot menu theme, relative to the partition root.
pub const THEME_REL_DIR: &str = "ventoy/theme/rufix";

/// The Rufix theme's files (written by Rufix; no Ventoy theme files are
/// copied). Uses only the font Ventoy already loads.
pub const THEME_FILES: &[(&str, &[u8])] = &[
    ("theme.txt", include_bytes!("../data/ventoy-theme/theme.txt")),
    ("menu_c.png", include_bytes!("../data/ventoy-theme/menu_c.png")),
    ("menu_n.png", include_bytes!("../data/ventoy-theme/menu_n.png")),
    ("menu_s.png", include_bytes!("../data/ventoy-theme/menu_s.png")),
    ("menu_e.png", include_bytes!("../data/ventoy-theme/menu_e.png")),
    ("menu_w.png", include_bytes!("../data/ventoy-theme/menu_w.png")),
    ("menu_ne.png", include_bytes!("../data/ventoy-theme/menu_ne.png")),
    ("menu_nw.png", include_bytes!("../data/ventoy-theme/menu_nw.png")),
    ("menu_se.png", include_bytes!("../data/ventoy-theme/menu_se.png")),
    ("menu_sw.png", include_bytes!("../data/ventoy-theme/menu_sw.png")),
    ("select_c.png", include_bytes!("../data/ventoy-theme/select_c.png")),
    ("thumb_c.png", include_bytes!("../data/ventoy-theme/thumb_c.png")),
];

/// The `theme` entry of `ventoy.json` for the Rufix theme.
fn theme_json() -> serde_json::Value {
    serde_json::json!({
        "file": format!("/{THEME_REL_DIR}/theme.txt"),
        "display_mode": "GUI",
        "ventoy_left": "70%",
        "ventoy_top": "3%",
        "ventoy_color": "#808080",
    })
}

/// Everything Rufix writes onto the Ventoy data partition besides the
/// images: the answer files for `wue` (see [`build_unattend_files`]), the
/// Rufix theme when `theme` is set, and one `ventoy/ventoy.json` that
/// carries both plugins.
pub fn build_drive_files(
    wue: Option<&WindowsUserExperience>,
    images: &[WindowsImage],
    theme: bool,
) -> Result<Vec<(String, Vec<u8>)>> {
    let mut files: Vec<(String, Vec<u8>)> = build_unattend_files(wue, images)?
        .into_iter()
        .filter(|(rel, _)| rel != VENTOY_JSON_REL_PATH)
        .map(|(rel, text)| (rel, text.into_bytes()))
        .collect();
    let auto_install = !files.is_empty();
    if theme {
        files.extend(THEME_FILES.iter().map(|(name, bytes)| (format!("{THEME_REL_DIR}/{name}"), bytes.to_vec())));
    }
    if auto_install || theme {
        let mut json = serde_json::Map::new();
        if auto_install {
            json.insert("auto_install".into(), auto_install_json(images));
        }
        if theme {
            json.insert("theme".into(), theme_json());
        }
        let mut out = serde_json::to_string_pretty(&serde_json::Value::Object(json)).expect("ventoy.json is plain JSON");
        out.push('\n');
        files.push((VENTOY_JSON_REL_PATH.to_string(), out.into_bytes()));
    }
    Ok(files)
}

fn auto_install_json(images: &[WindowsImage]) -> serde_json::Value {
    images
        .iter()
        .map(|img| {
            serde_json::json!({
                "image": format!("/{}", img.file_name),
                "template": [format!("/{}", template_rel_path(img.arch))],
                "autosel": 1,
                "timeout": AUTO_INSTALL_TIMEOUT_SECS,
            })
        })
        .collect()
}

/// Build `ventoy/ventoy.json`: one `auto_install` entry per Windows image,
/// pointing at the answer file for its architecture. Paths are absolute from
/// the partition root and case-sensitive, as Ventoy requires.
pub fn build_ventoy_json(images: &[WindowsImage]) -> String {
    let mut out = serde_json::to_string_pretty(&serde_json::json!({ "auto_install": auto_install_json(images) }))
        .expect("ventoy.json is plain JSON");
    out.push('\n');
    out
}

/// The files to write onto the Ventoy partition for `wue`: one answer file per
/// architecture among `images`, plus `ventoy/ventoy.json`. Empty when no WUE
/// option is active. Errors when an option is active but no queued image is a
/// Windows ISO, or when an option cannot work under Ventoy.
pub fn build_unattend_files(
    wue: Option<&WindowsUserExperience>,
    images: &[WindowsImage],
) -> Result<Vec<(String, String)>> {
    let Some(wue) = wue.filter(|w| w.any_active()) else {
        return Ok(Vec::new());
    };
    if images.is_empty() {
        bail!(
            "Windows setup options are selected, but none of the queued images is a Windows ISO."
        );
    }
    let mut files = Vec::new();
    let mut arches: Vec<Architecture> = Vec::new();
    for img in images {
        if !arches.contains(&img.arch) {
            arches.push(img.arch);
        }
    }
    for arch in arches {
        let xml = generate_ventoy_unattend_xml(wue, arch)?
            .context("no answer file generated for the selected Windows setup options")?;
        files.push((template_rel_path(arch), xml));
    }
    files.push((VENTOY_JSON_REL_PATH.to_string(), build_ventoy_json(images)));
    Ok(files)
}

/// Extracted Ventoy release directory (cleaned up on drop when temporary).
pub struct VentoyBundle {
    pub version: String,
    pub dir: PathBuf,
    temp_dir: Option<PathBuf>,
}

impl Drop for VentoyBundle {
    fn drop(&mut self) {
        if let Some(dir) = &self.temp_dir {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

/// True if `path` has a Ventoy-supported image extension
/// (`.iso`, `.wim`, `.img`, `.vhd`, `.vhdx`, `.efi`).
pub fn is_supported_image(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| {
            let lower = e.to_ascii_lowercase();
            SUPPORTED_EXTENSIONS.contains(&lower.as_str())
        })
        .unwrap_or(false)
}

/// Human-readable list of supported extensions for error messages and UI hints.
pub fn supported_extensions_display() -> String {
    SUPPORTED_EXTENSIONS
        .iter()
        .map(|ext| format!(".{ext}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Validate a list of Ventoy image paths: each must exist, be a regular file,
/// have a Ventoy-supported extension, and have a unique filename (since all
/// images are copied into the Ventoy partition root).
pub fn validate_ventoy_image_paths(paths: &[PathBuf]) -> Result<Vec<(PathBuf, String, u64)>> {
    let mut seen_names = HashSet::new();
    let mut out = Vec::with_capacity(paths.len());
    for path in paths {
        if !is_supported_image(path) {
            bail!(
                "Unsupported file format '{}': Ventoy only accepts {} images.",
                path.display(),
                supported_extensions_display()
            );
        }
        let meta = std::fs::metadata(path)
            .with_context(|| format!("cannot read Ventoy image '{}'", path.display()))?;
        if !meta.is_file() {
            bail!("'{}' is not a regular file.", path.display());
        }
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|n| !n.is_empty())
            .with_context(|| format!("invalid image filename '{}'", path.display()))?
            .to_string();
        let lower_name = name.to_ascii_lowercase();
        if !seen_names.insert(lower_name) {
            bail!("Duplicate Ventoy image filename '{name}': two selected files have the same name.");
        }
        out.push((path.clone(), name, meta.len()));
    }
    Ok(out)
}

/// Parse Ventoy's `sha256.txt` for `asset_name` and return its lowercase hex SHA-256.
pub fn parse_sha256_txt(contents: &str, asset_name: &str) -> Option<String> {
    for line in contents.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let hash = parts.next()?;
        let name = parts.next()?.trim_start_matches('*');
        if name == asset_name
            && hash.len() == 64
            && hash.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

/// Resolve the latest Ventoy release version from GitHub (`releases/latest`),
/// or return `RUFIX_VENTOY_VERSION` when overridden.
pub fn resolve_latest_version() -> Result<String> {
    if let Ok(override_ver) = std::env::var("RUFIX_VENTOY_VERSION") {
        let v = override_ver.trim().trim_start_matches('v').to_string();
        if !v.is_empty() {
            return Ok(v);
        }
    }
    let latest_url = format!("{VENTOY_RELEASES_URL}/latest");
    let out = Command::new(find_binary("curl"))
        .args([
            "--proto",
            "=https",
            "-fsSL",
            "-o",
            "/dev/null",
            "-w",
            "%{url_effective}",
            &latest_url,
        ])
        .output()
        .context("failed to run `curl` to check latest Ventoy release")?;
    if !out.status.success() {
        bail!(
            "could not reach Ventoy releases ({}): {}",
            latest_url,
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    let effective = String::from_utf8_lossy(&out.stdout).trim().trim_end_matches('/').to_string();
    let tag = effective.rsplit('/').next().unwrap_or("");
    let version = tag.strip_prefix('v').unwrap_or(tag);
    if version.is_empty() || !version.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        bail!("unexpected Ventoy release redirect URL: {effective}");
    }
    Ok(version.to_string())
}

fn sha256_file(path: &Path) -> Result<String> {
    crate::hash::compute_sha256(path)
}

/// When running as root, only trust an explicit `RUFIX_VENTOY_DIR` override if
/// both the directory and `Ventoy2Disk.sh` are owned by root and not
/// group/world-writable. Prevents unprivileged users from injecting a
/// trojanized script into an elevated `rufix` invocation.
fn is_safe_override_dir(dir: &Path) -> bool {
    let script = dir.join("Ventoy2Disk.sh");
    if !script.is_file() {
        return false;
    }
    if ensure_root().is_err() {
        return true;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let check = |p: &Path| {
            std::fs::metadata(p)
                .map(|m| m.uid() == 0 && (m.mode() & 0o022) == 0)
                .unwrap_or(false)
        };
        check(dir) && check(&script)
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn ventoy_cache_dir(version: &str) -> Option<PathBuf> {
    // Under sudo/pkexec, reuse the invoking user's cache when possible so
    // Ventoy doesn't need to be downloaded repeatedly.
    if let Ok(uid) = std::env::var("PKEXEC_UID").or_else(|_| std::env::var("SUDO_UID")) {
        if let Ok(out) = Command::new("getent").args(["passwd", uid.trim()]).output() {
            if out.status.success() {
                if let Some(home) = String::from_utf8_lossy(&out.stdout)
                    .trim()
                    .split(':')
                    .nth(5)
                    .filter(|h| !h.is_empty())
                {
                    return Some(PathBuf::from(home).join(".cache/rufix/ventoy").join(version));
                }
            }
        }
    }
    let base = std::env::var_os("XDG_CACHE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))?;
    Some(base.join("rufix/ventoy").join(version))
}

fn download_https(url: &str, dest: &Path) -> Result<()> {
    let dest_str = dest.to_string_lossy().to_string();
    let out = Command::new(find_binary("curl"))
        .args([
            "--proto",
            "=https",
            "-fsSL",
            "--retry",
            "3",
            "--connect-timeout",
            "15",
            "-o",
            &dest_str,
            url,
        ])
        .output()
        .with_context(|| format!("failed to run `curl` for {url}"))?;
    if !out.status.success() {
        bail!(
            "failed to download {url}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(())
}

/// Download (or reuse cached) Ventoy Linux release tarball, verify its SHA-256
/// against Ventoy's `sha256.txt`, and extract it into a temporary directory.
pub fn fetch_or_cached_ventoy(
    version_override: Option<&str>,
    progress: ProgressCallback<'_>,
) -> Result<VentoyBundle> {
    if let Ok(dir) = std::env::var("RUFIX_VENTOY_DIR") {
        let dir = PathBuf::from(dir);
        if is_safe_override_dir(&dir) {
            return Ok(VentoyBundle {
                version: version_override.unwrap_or("local").to_string(),
                dir,
                temp_dir: None,
            });
        }
    }

    progress(WriteProgress::Phase(
        "Resolving latest Ventoy release".into(),
    ));
    let version = match version_override {
        Some(v) => v.trim().trim_start_matches('v').to_string(),
        None => resolve_latest_version()?,
    };

    let asset_name = format!("ventoy-{version}-linux.tar.gz");
    let tag = format!("v{version}");
    let sha_url = format!("{VENTOY_RELEASES_URL}/download/{tag}/sha256.txt");
    let tarball_url = format!("{VENTOY_RELEASES_URL}/download/{tag}/{asset_name}");

    let work_dir = create_private_temp_dir("rufix-ventoy")?;

    let cache_dir = ventoy_cache_dir(&version);
    let cached_tarball = cache_dir.as_ref().map(|d| d.join(&asset_name));

    // Always fetch authoritative sha256.txt over HTTPS into the private 0700
    // work directory — never trust a cached sha256.txt from a user-writable
    // directory when running privileged.
    let sha_path = work_dir.join("sha256.txt");
    download_https(&sha_url, &sha_path)?;
    let sha_contents = std::fs::read_to_string(&sha_path)?;
    let expected_sha = parse_sha256_txt(&sha_contents, &asset_name)
        .with_context(|| format!("could not find SHA-256 for {asset_name} in sha256.txt"))?;

    // Copy any cached tarball into our private 0700 work directory *before*
    // hashing so the verified file cannot be swapped out (TOCTOU) before tar
    // extracts it.
    let tarball_path = work_dir.join(&asset_name);
    let mut have_valid_cache = false;
    if let Some(c_tar) = cached_tarball.as_ref().filter(|p| p.is_file()) {
        if std::fs::copy(c_tar, &tarball_path).is_ok() {
            if sha256_file(&tarball_path).ok().as_deref() == Some(expected_sha.as_str()) {
                progress(WriteProgress::Phase(format!(
                    "Using cached Ventoy v{version} (SHA-256 verified)"
                )));
                have_valid_cache = true;
            } else {
                let _ = std::fs::remove_file(&tarball_path);
            }
        }
    }

    if !have_valid_cache {
        progress(WriteProgress::Phase(format!(
            "Downloading Ventoy v{version} ({asset_name})"
        )));
        download_https(&tarball_url, &tarball_path)?;
        let actual_sha = sha256_file(&tarball_path)?;
        if actual_sha != expected_sha {
            bail!(
                "Ventoy tarball SHA-256 mismatch: expected {expected_sha}, got {actual_sha}"
            );
        }
        // Best-effort cache write of the tarball only (non-fatal if unwritable).
        if let Some(dir) = &cache_dir {
            if std::fs::create_dir_all(dir).is_ok() {
                let _ = std::fs::copy(&tarball_path, dir.join(&asset_name));
            }
        }
    }

    progress(WriteProgress::Phase(format!(
        "Extracting Ventoy v{version}"
    )));
    let extract_dir = work_dir.join("extract");
    std::fs::create_dir_all(&extract_dir)?;
    let status = Command::new(find_binary("tar"))
        .args([
            "-xzf",
            &tarball_path.to_string_lossy(),
            "-C",
            &extract_dir.to_string_lossy(),
        ])
        .status()
        .context("failed to run `tar` to extract Ventoy")?;
    if !status.success() {
        bail!("`tar` failed to extract Ventoy archive");
    }

    let script_dir = std::fs::read_dir(&extract_dir)?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .find(|p| p.join("Ventoy2Disk.sh").is_file())
        .or_else(|| {
            extract_dir
                .join("Ventoy2Disk.sh")
                .is_file()
                .then_some(extract_dir.clone())
        })
        .context("extracted Ventoy archive did not contain Ventoy2Disk.sh")?;

    Ok(VentoyBundle {
        version,
        dir: script_dir,
        temp_dir: Some(work_dir),
    })
}

/// Build the human-readable execution plan for a Ventoy flash job.
pub fn build_ventoy_plan(opts: &VentoyOptions) -> Vec<WriteStep> {
    let mut steps = Vec::new();
    let label = sanitize_volume_label(&opts.label, opts.filesystem);
    let scheme_flag = match opts.scheme {
        PartitionScheme::Gpt => "GPT (-g)",
        _ => "MBR",
    };
    let sb_flag = if opts.secure_boot {
        "Secure Boot enabled (-s)"
    } else {
        "Secure Boot disabled (-S)"
    };

    steps.push(WriteStep {
        title: "Verify target & capacity".into(),
        detail: format!(
            "{} ({}) — {} image(s) queued",
            opts.device.path,
            format_bytes(opts.device.size_bytes),
            opts.images.len()
        ),
    });
    steps.push(WriteStep {
        title: "Fetch & verify latest Ventoy".into(),
        detail: "Download official Ventoy Linux release from GitHub and verify SHA-256".into(),
    });
    steps.push(WriteStep {
        title: "Flash Ventoy bootloader & partitions".into(),
        detail: format!(
            "Ventoy2Disk.sh -I ({scheme_flag}, {sb_flag}, label '{label}') on {}",
            opts.device.path
        ),
    });
    if opts.filesystem != FileSystem::Exfat {
        steps.push(WriteStep {
            title: "Format Ventoy data partition".into(),
            detail: format!(
                "Reformat {} as {} (label '{label}'), keeping VTOYEFI intact",
                partition_path(&opts.device.path, 1),
                opts.filesystem.display_name(opts.device.size_bytes)
            ),
        });
    }
    if !opts.images.is_empty() {
        let total: u64 = opts
            .images
            .iter()
            .filter_map(|p| std::fs::metadata(p).ok().map(|m| m.len()))
            .sum();
        steps.push(WriteStep {
            title: "Copy & SHA-256 verify bootable images".into(),
            detail: format!(
                "Copy {} image(s) ({}) to Ventoy partition, remount read-only, and verify SHA-256",
                opts.images.len(),
                format_bytes(total)
            ),
        });
    }
    if opts.wue.as_ref().is_some_and(|w| w.any_active()) {
        steps.push(WriteStep {
            title: "Write Windows answer file".into(),
            detail: format!(
                "Write ventoy/ventoy.json and ventoy/script/rufix-<arch>.xml so Windows ISOs offer the Rufix setup options at boot (default after {AUTO_INSTALL_TIMEOUT_SECS} s)"
            ),
        });
    }
    if opts.theme {
        steps.push(WriteStep {
            title: "Install Rufix boot menu theme".into(),
            detail: format!("Write {THEME_REL_DIR}/ and point ventoy/ventoy.json's theme plugin at it"),
        });
    }
    if let Some(drivers) = &opts.drivers_dir {
        steps.push(WriteStep {
            title: "Copy extra Windows drivers".into(),
            detail: format!("Copy {} -> <Ventoy partition>/$WinPEDriver$", drivers.display()),
        });
    }
    steps.push(WriteStep {
        title: "Verify filesystem integrity".into(),
        detail: format!(
            "Run read-only fsck on {} and VTOYEFI ({})",
            partition_path(&opts.device.path, 1),
            partition_path(&opts.device.path, 2)
        ),
    });
    steps
}

/// Build the exact `Ventoy2Disk.sh` argument list for `opts`.
pub fn ventoy2disk_args(opts: &VentoyOptions) -> Vec<String> {
    let label = sanitize_volume_label(&opts.label, opts.filesystem);
    let mut args = vec!["-I".to_string()];
    if opts.scheme == PartitionScheme::Gpt {
        args.push("-g".to_string());
    }
    if opts.secure_boot {
        args.push("-s".to_string());
    } else {
        args.push("-S".to_string());
    }
    if !label.is_empty() {
        args.push("-L".to_string());
        args.push(label);
    }
    args.push(opts.device.path.clone());
    args
}

/// Copy `src` to `dst` while computing the SHA-256 of the source stream and
/// reporting fractional progress.
fn copy_and_hash(
    src: &Path,
    dst: &Path,
    bytes_done_before: u64,
    total_bytes: u64,
    display_name: &str,
    progress: ProgressCallback<'_>,
) -> Result<String> {
    let mut reader = File::open(src).with_context(|| format!("cannot open {}", src.display()))?;
    let mut writer =
        File::create(dst).with_context(|| format!("cannot create {}", dst.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 4 * 1024 * 1024];
    let mut copied = 0u64;
    let mut last_report = Instant::now();
    let mut last_pct: u32 = u32::MAX;

    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        writer.write_all(&buf[..n])?;
        hasher.update(&buf[..n]);
        copied += n as u64;
        if total_bytes > 0 {
            let frac = ((bytes_done_before + copied) as f64 / total_bytes as f64).clamp(0.0, 1.0);
            let pct = (frac * 100.0) as u32;
            if pct != last_pct || last_report.elapsed() >= Duration::from_millis(100) {
                last_pct = pct;
                last_report = Instant::now();
                progress(WriteProgress::Progress {
                    fraction: frac,
                    detail: format!("Copying {display_name} ({})", format_bytes(copied)),
                });
            }
        }
    }
    writer.sync_all()?;
    if total_bytes > 0 {
        let frac = ((bytes_done_before + copied) as f64 / total_bytes as f64).clamp(0.0, 1.0);
        progress(WriteProgress::Progress {
            fraction: frac,
            detail: format!("Copying {display_name} ({})", format_bytes(copied)),
        });
    }
    Ok(hasher.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Flash Ventoy onto `opts.device`, optionally reformat partition 1, copy
/// selected bootable images, and verify full SHA-256 + filesystem integrity.
pub fn execute_ventoy_with_progress(
    opts: &VentoyOptions,
    progress: ProgressCallback<'_>,
) -> Result<()> {
    if opts.device.has_system_mount {
        bail!(
            "REFUSED: {} contains a mounted system filesystem (/, /boot, /home, etc.)",
            opts.device.path
        );
    }
    if opts.device.read_only {
        bail!("REFUSED: {} is read-only.", opts.device.path);
    }
    refuse_system_device(&opts.device.path)?;

    if opts.scheme == PartitionScheme::SuperFloppyDisk {
        bail!("Ventoy does not support Super Floppy Disk; choose MBR or GPT.");
    }
    if opts.filesystem == FileSystem::Fat16 {
        bail!("Ventoy does not support FAT16; choose exFAT, NTFS, FAT32, UDF, or ext2/3/4.");
    }

    let validated_images = validate_ventoy_image_paths(&opts.images)?;
    let size_pairs: Vec<(String, u64)> = validated_images
        .iter()
        .map(|(_, name, size)| (name.clone(), *size))
        .collect();
    check_ventoy_images_fit_device(&size_pairs, opts.device.size_bytes, opts.filesystem)?;

    // Build the answer files before touching the disk, so a bad option or a
    // queue with no Windows ISO fails without a write.
    let windows_images = if opts.wue.as_ref().is_some_and(|w| w.any_active()) {
        progress(WriteProgress::Phase("Inspecting images for Windows ISOs".into()));
        let windows_images = detect_windows_images(&validated_images);
        for img in &windows_images {
            if let Some(own) = img.own_answer_file {
                progress(WriteProgress::Phase(format!(
                    "Note: {} has its own {own}; Windows Setup may also apply its settings",
                    img.file_name
                )));
            }
        }
        windows_images
    } else {
        Vec::new()
    };
    let drive_files = build_drive_files(opts.wue.as_ref(), &windows_images, opts.theme)?;
    if let Some(dir) = &opts.drivers_dir {
        if !dir.is_dir() {
            bail!("Drivers folder '{}' does not exist or is not a folder.", dir.display());
        }
    }

    let plan = build_ventoy_plan(opts);
    if opts.dry_run {
        println!("[DRY RUN] Planned Ventoy operations (no disk writes performed):");
        for (i, step) in plan.iter().enumerate() {
            println!("  {}. {} — {}", i + 1, step.title, step.detail);
        }
        return Ok(());
    }

    ensure_root()?;

    progress(WriteProgress::Progress {
        fraction: 0.05,
        detail: "Resolving latest Ventoy release".into(),
    });
    let bundle = fetch_or_cached_ventoy(None, progress)?;
    progress(WriteProgress::Progress {
        fraction: 0.14,
        detail: format!("Ventoy v{} verified", bundle.version),
    });

    if !mounted_devices(&opts.device).is_empty() {
        progress(WriteProgress::Phase("Unmounting existing partitions".into()));
        unmount_child_partitions(&opts.device)?;
    }

    progress(WriteProgress::Progress {
        fraction: 0.18,
        detail: format!(
            "Flashing Ventoy v{} onto {}",
            bundle.version, opts.device.path
        ),
    });
    let script_args = ventoy2disk_args(opts);
    let mut child = Command::new(find_binary("sh"))
        .arg("Ventoy2Disk.sh")
        .args(&script_args)
        .current_dir(&bundle.dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("failed to spawn Ventoy2Disk.sh in {}", bundle.dir.display()))?;

    if let Some(mut stdin) = child.stdin.take() {
        // Ventoy2Disk.sh prompts twice ("Continue? (y/n)" and double-check).
        let _ = stdin.write_all(b"y\ny\n");
    }
    let output = child
        .wait_with_output()
        .context("failed while waiting for Ventoy2Disk.sh")?;
    if !output.status.success() {
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!(
            "Ventoy2Disk.sh exited with {}:\n{}\n{}",
            output.status,
            stdout.trim(),
            stderr.trim()
        );
    }

    let part1 = partition_path(&opts.device.path, 1);
    let part2 = partition_path(&opts.device.path, 2);
    wait_for_partition_node(&part1, Duration::from_secs(10))?;
    wait_for_partition_node(&part2, Duration::from_secs(10))?;

    let post_flash_frac =
        if validated_images.is_empty() && drive_files.is_empty() && opts.drivers_dir.is_none() {
            0.85
        } else {
            0.28
        };
    progress(WriteProgress::Progress {
        fraction: post_flash_frac,
        detail: "Ventoy partitions ready".into(),
    });

    if opts.filesystem != FileSystem::Exfat {
        let label = sanitize_volume_label(&opts.label, opts.filesystem);
        progress(WriteProgress::Phase(format!(
            "Reformatting {} as {}",
            part1,
            opts.filesystem.display_name(opts.device.size_bytes)
        )));
        format_partition(
            &part1,
            opts.filesystem,
            &label,
            ClusterSize::Default,
            opts.device.sector_size,
            true,
        )?;
    }

    if !validated_images.is_empty() || !drive_files.is_empty() || opts.drivers_dir.is_some() {
        let total_bytes: u64 = validated_images.iter().map(|(_, _, s)| *s).sum();
        let mut expected_hashes: Vec<(String, String)> = Vec::with_capacity(validated_images.len());

        progress(WriteProgress::Progress {
            fraction: 0.30,
            detail: format!(
                "Copying {} bootable image(s) to Ventoy partition",
                validated_images.len()
            ),
        });
        mount_with_cleanup(&part1, opts.filesystem, |mount_dir| {
            let mut done = 0u64;
            for (src_path, file_name, size) in &validated_images {
                let dst = mount_dir.join(file_name);
                let mut scaled = |ev: WriteProgress| match ev {
                    WriteProgress::Progress { fraction, detail } => {
                        progress(WriteProgress::Progress {
                            fraction: 0.30 + fraction.clamp(0.0, 1.0) * 0.52,
                            detail,
                        });
                    }
                    other => progress(other),
                };
                let digest =
                    copy_and_hash(src_path, &dst, done, total_bytes, file_name, &mut scaled)?;
                done += *size;
                expected_hashes.push((file_name.clone(), digest));
            }
            if !drive_files.is_empty() {
                progress(WriteProgress::Phase("Writing Ventoy settings (answer files, theme)".into()));
            }
            for (rel, contents) in &drive_files {
                let dst = mount_dir.join(rel);
                if let Some(parent) = dst.parent() {
                    std::fs::create_dir_all(parent)
                        .with_context(|| format!("failed to create {}", parent.display()))?;
                }
                let mut f = File::create(&dst)
                    .with_context(|| format!("cannot create {}", dst.display()))?;
                f.write_all(contents)?;
                f.sync_all()?;
                let digest: String = Sha256::digest(contents)
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect();
                expected_hashes.push((rel.clone(), digest));
            }
            if let Some(drivers_src) = &opts.drivers_dir {
                progress(WriteProgress::Phase("Copying extra Windows drivers".into()));
                let dst = mount_dir.join("$WinPEDriver$");
                std::fs::create_dir_all(&dst)
                    .with_context(|| format!("failed to create {}", dst.display()))?;
                crate::writer::run_checked(
                    "cp",
                    &[
                        "-r",
                        "--",
                        &format!("{}/.", drivers_src.display()),
                        &dst.to_string_lossy(),
                    ],
                )?;
            }
            Ok(())
        })?;

        // Remount read-only (drops mount cache) and verify SHA-256 of every
        // copied image directly from the Ventoy partition.
        progress(WriteProgress::Progress {
            fraction: 0.84,
            detail: "Verifying SHA-256 integrity of copied images".into(),
        });
        let verify_dir = create_private_temp_dir("rufix-ventoy-verify")?;
        let mount_res = mount_partition(&part1, &verify_dir, opts.filesystem);
        let verify_res = if let Err(e) = mount_res {
            Err(e)
        } else {
            let mut inner_res = Ok(());
            let total_verify = expected_hashes.len().max(1);
            for (idx, (file_name, expected_sha)) in expected_hashes.iter().enumerate() {
                let target_file = verify_dir.join(file_name);
                match sha256_file(&target_file) {
                    Ok(actual_sha) if actual_sha == *expected_sha => {
                        let frac = 0.84 + ((idx + 1) as f64 / total_verify as f64) * 0.11;
                        progress(WriteProgress::Progress {
                            fraction: frac,
                            detail: format!("Verified {file_name} (SHA-256 OK)"),
                        });
                    }
                    Ok(actual_sha) => {
                        inner_res = Err(anyhow::anyhow!(
                            "Integrity verification failed for '{file_name}': expected SHA-256 {expected_sha}, got {actual_sha}"
                        ));
                        break;
                    }
                    Err(e) => {
                        inner_res = Err(e);
                        break;
                    }
                }
            }
            let umount_res = unmount_retrying(&verify_dir);
            inner_res.and(umount_res)
        };
        let _ = std::fs::remove_dir(&verify_dir);
        verify_res?;
    }

    progress(WriteProgress::Progress {
        fraction: 0.96,
        detail: "Verifying Ventoy partition filesystems".into(),
    });
    let fs_report = verify_partition_fs(&part1, opts.filesystem)?;
    if !fs_report.passed {
        bail!(
            "Filesystem integrity check failed on {}: {}",
            part1,
            fs_report.output.trim()
        );
    }
    let efi_report = verify_partition_fs(&part2, FileSystem::Fat16)?;
    if !vtoyefi_check_ok(&efi_report) {
        bail!(
            "VTOYEFI filesystem check failed on {}: {}",
            part2,
            efi_report.output.trim()
        );
    }

    progress(WriteProgress::Progress {
        fraction: 1.0,
        detail: format!(
            "Ventoy v{} flashed and verified on {}",
            bundle.version, opts.device.path
        ),
    });
    Ok(())
}

/// True when the read-only `fsck.fat` run on VTOYEFI found nothing but the
/// marks Ventoy itself leaves there. With Secure Boot support off
/// (`Ventoy2Disk.sh -S`) Ventoy deletes its Secure Boot files by editing the
/// FAT directly, which leaves orphaned long-file-name entries and only
/// updates the first FAT. Windows, Linux and firmware read that volume
/// fine; anything else `fsck.fat` reports still fails the check.
pub fn vtoyefi_check_ok(report: &crate::verify::FsCheckResult) -> bool {
    if report.passed {
        return true;
    }
    if report.exit_code != 1 || !report.tool.contains("fsck.fat") && !report.tool.contains("fsck.vfat") {
        return false;
    }
    let mut lines = report.output.lines().map(str::trim).filter(|l| !l.is_empty());
    lines.all(|line| {
        line.starts_with("fsck.fat ")
            || line.starts_with("fsck.vfat ")
            || line == "FATs differ but appear to be intact."
            || line == "Using first FAT."
            || (line.starts_with("Orphaned long file name part \"") && line.ends_with('"'))
            || line == "Auto-deleting."
            || line == "Leaving filesystem unchanged."
            || (line.contains(" files, ") && line.ends_with(" clusters"))
    })
}

pub fn execute_ventoy(opts: &VentoyOptions) -> Result<()> {
    execute_ventoy_with_progress(opts, &mut |_| {})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supported_extensions_filter_matches_ventoy_docs() {
        for ok in [
            "ubuntu-24.04.iso",
            "WIN11.ISO",
            "boot.wim",
            "raspi.img",
            "windows.vhd",
            "disk.VHDX",
            "shell.efi",
        ] {
            assert!(is_supported_image(Path::new(ok)), "should accept {ok}");
        }
        for bad in [
            "notes.txt",
            "archive.zip",
            "archive.tar.gz",
            "setup.exe",
            "document.pdf",
            "no_extension",
        ] {
            assert!(!is_supported_image(Path::new(bad)), "should reject {bad}");
        }
    }

    #[test]
    fn parses_ventoy_sha256_txt() {
        let sample = "\
7eaa775fc5ecaef75ee81b5f0e98c976560db8e1d4032190ea8d70144da1e4a9  ventoy-1.1.19-linux.tar.gz
3ef9d79c62c266f1eaadcd992b7c60fd77f2ec317e47a1fe1ad5359eb8685cc3  ventoy-1.1.19-livecd.iso
";
        assert_eq!(
            parse_sha256_txt(sample, "ventoy-1.1.19-linux.tar.gz").as_deref(),
            Some("7eaa775fc5ecaef75ee81b5f0e98c976560db8e1d4032190ea8d70144da1e4a9")
        );
        assert_eq!(parse_sha256_txt(sample, "missing.tar.gz"), None);
    }

    #[test]
    fn ventoy2disk_args_match_scheme_secure_boot_and_label() {
        let dev = BlockDevice {
            name: "sdb".into(),
            path: "/dev/sdb".into(),
            size_bytes: 32 * crate::options::GIB,
            model: "USB".into(),
            vendor: "Test".into(),
            transport: "usb".into(),
            removable: true,
            is_usb: true,
            sector_size: 512,
            label: None,
            read_only: false,
            has_system_mount: false,
            partitions: Vec::new(),
        };
        let opts = VentoyOptions {
            device: dev,
            scheme: PartitionScheme::Gpt,
            filesystem: FileSystem::Exfat,
            label: "MY_VENTOY".into(),
            secure_boot: true,
            theme: false,
            images: Vec::new(),
            wue: None,
            drivers_dir: None,
            dry_run: true,
        };
        assert_eq!(
            ventoy2disk_args(&opts),
            vec!["-I", "-g", "-s", "-L", "MY_VENTOY", "/dev/sdb"]
        );
    }

    fn local_account_wue() -> WindowsUserExperience {
        let mut wue = WindowsUserExperience::default();
        wue.bypass_online_account = true;
        wue.create_local_account = true;
        wue.local_username = "user".into();
        wue
    }

    #[test]
    fn ventoy_json_points_each_windows_iso_at_its_arch_template() {
        let images = vec![
            WindowsImage { file_name: "Win11_24H2.iso".into(), arch: Architecture::Amd64, own_answer_file: None },
            WindowsImage { file_name: "Win11 ARM \"test\".iso".into(), arch: Architecture::Arm64, own_answer_file: None },
        ];
        let json: serde_json::Value = serde_json::from_str(&build_ventoy_json(&images)).unwrap();
        let entries = json["auto_install"].as_array().unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0]["image"], "/Win11_24H2.iso");
        assert_eq!(entries[0]["template"][0], "/ventoy/script/rufix-amd64.xml");
        assert_eq!(entries[1]["image"], "/Win11 ARM \"test\".iso");
        assert_eq!(entries[1]["template"][0], "/ventoy/script/rufix-arm64.xml");
        for e in entries {
            // autosel with a timeout keeps "boot without template" selectable.
            assert_eq!(e["autosel"], 1);
            assert_eq!(e["timeout"], AUTO_INSTALL_TIMEOUT_SECS);
        }
    }

    #[test]
    fn theme_files_share_ventoy_json_with_auto_install() {
        // Theme only: theme files plus a ventoy.json with just the theme plugin.
        let files = build_drive_files(None, &[], true).unwrap();
        assert_eq!(files.len(), THEME_FILES.len() + 1);
        assert!(files.iter().any(|(rel, _)| rel == "ventoy/theme/rufix/theme.txt"));
        let (_, json) = files.iter().find(|(rel, _)| rel == VENTOY_JSON_REL_PATH).unwrap();
        let json: serde_json::Value = serde_json::from_slice(json).unwrap();
        assert_eq!(json["theme"]["file"], "/ventoy/theme/rufix/theme.txt");
        assert!(json.get("auto_install").is_none());

        // Neither: nothing to write.
        assert!(build_drive_files(None, &[], false).unwrap().is_empty());

        // Both: one ventoy.json carrying both plugins.
        let mut wue = WindowsUserExperience::default();
        wue.bypass_tpm_secureboot_ram = true;
        let images = vec![WindowsImage { file_name: "Win11.iso".into(), arch: Architecture::Amd64, own_answer_file: None }];
        let files = build_drive_files(Some(&wue), &images, true).unwrap();
        let jsons: Vec<_> = files.iter().filter(|(rel, _)| rel == VENTOY_JSON_REL_PATH).collect();
        assert_eq!(jsons.len(), 1);
        let json: serde_json::Value = serde_json::from_slice(&jsons[0].1).unwrap();
        assert_eq!(json["auto_install"][0]["image"], "/Win11.iso");
        assert!(json["theme"].is_object());
    }

    #[test]
    fn theme_assets_are_pngs_and_reference_only_shipped_files() {
        let theme = std::str::from_utf8(THEME_FILES[0].1).unwrap();
        for (name, bytes) in &THEME_FILES[1..] {
            assert!(bytes.starts_with(b"\x89PNG"), "{name}");
        }
        for prefix in ["menu_", "select_", "thumb_"] {
            assert!(theme.contains(&format!("\"{prefix}*.png\"")));
            assert!(THEME_FILES.iter().any(|(n, _)| n.starts_with(prefix) && n.ends_with("_c.png")));
        }
        assert!(!theme.contains(".pf2"), "the theme must only use fonts Ventoy already loads");
    }

    #[test]
    fn unattend_files_one_xml_per_arch_plus_ventoy_json() {
        let wue = local_account_wue();
        let images = vec![
            WindowsImage { file_name: "a.iso".into(), arch: Architecture::Amd64, own_answer_file: None },
            WindowsImage { file_name: "b.iso".into(), arch: Architecture::Amd64, own_answer_file: None },
            WindowsImage { file_name: "c.iso".into(), arch: Architecture::Arm64, own_answer_file: None },
        ];
        let files = build_unattend_files(Some(&wue), &images).unwrap();
        let names: Vec<&str> = files.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "ventoy/script/rufix-amd64.xml",
                "ventoy/script/rufix-arm64.xml",
                "ventoy/ventoy.json"
            ]
        );
        assert!(files[0].1.contains("processorArchitecture=\"amd64\""));
        assert!(files[1].1.contains("processorArchitecture=\"arm64\""));
        assert!(files[0].1.contains("<settings pass=\"windowsPE\">"));
    }

    #[test]
    fn unattend_files_empty_without_options_and_errors_without_windows_iso() {
        let images = vec![WindowsImage { file_name: "a.iso".into(), arch: Architecture::Amd64, own_answer_file: None }];
        assert!(build_unattend_files(None, &images).unwrap().is_empty());
        assert!(build_unattend_files(Some(&WindowsUserExperience::default()), &images)
            .unwrap()
            .is_empty());
        assert!(build_unattend_files(Some(&local_account_wue()), &[]).is_err());
        let mut silent = local_account_wue();
        silent.silent_install = true;
        assert!(build_unattend_files(Some(&silent), &images).is_err());
    }

    #[test]
    fn plan_lists_answer_file_step_only_with_options() {
        let dev = BlockDevice {
            name: "sdb".into(),
            path: "/dev/sdb".into(),
            size_bytes: 32 * crate::options::GIB,
            model: "USB".into(),
            vendor: "Test".into(),
            transport: "usb".into(),
            removable: true,
            is_usb: true,
            sector_size: 512,
            label: None,
            read_only: false,
            has_system_mount: false,
            partitions: Vec::new(),
        };
        let mut opts = VentoyOptions {
            device: dev,
            scheme: PartitionScheme::Mbr,
            filesystem: FileSystem::Exfat,
            label: "Ventoy".into(),
            secure_boot: true,
            theme: false,
            images: Vec::new(),
            wue: None,
            drivers_dir: None,
            dry_run: true,
        };
        let has_step = |o: &VentoyOptions| {
            build_ventoy_plan(o).iter().any(|s| s.title == "Write Windows answer file")
        };
        assert!(!has_step(&opts));
        opts.wue = Some(local_account_wue());
        assert!(has_step(&opts));
    }

    fn fsck(exit_code: i32, output: &str) -> crate::verify::FsCheckResult {
        crate::verify::FsCheckResult {
            passed: exit_code == 0,
            tool: "fsck.fat".into(),
            exit_code,
            output: output.into(),
        }
    }

    #[test]
    fn vtoyefi_check_accepts_only_ventoys_own_marks() {
        // Captured from a real `Ventoy2Disk.sh -S` flash (Ventoy 1.1.19).
        let no_secure_boot = "fsck.fat 4.2 (2021-01-31)
FATs differ but appear to be intact.
  Using first FAT.
Orphaned long file name part \"ENROLL_THIS_KEY_IN_MOKMANAGER.cer\"
  Auto-deleting.
Orphaned long file name part \"mmia32.efi\"
  Auto-deleting.

Leaving filesystem unchanged.
/dev/loop0p2: 1007 files, 49517/64995 clusters
";
        assert!(vtoyefi_check_ok(&fsck(1, no_secure_boot)));
        assert!(vtoyefi_check_ok(&fsck(0, "fsck.fat 4.2\n/dev/sdb2: 10 files\n")));

        // Real damage still fails.
        let damaged = "fsck.fat 4.2 (2021-01-31)
/EFI/BOOT/BOOTX64.EFI
  Contains a free cluster (1234). Assuming EOF.
Leaving filesystem unchanged.
/dev/sdb2: 1007 files, 49517/64995 clusters
";
        assert!(!vtoyefi_check_ok(&fsck(1, damaged)));
        assert!(!vtoyefi_check_ok(&fsck(4, no_secure_boot)));
        let mut other_tool = fsck(1, no_secure_boot);
        other_tool.tool = "e2fsck".into();
        assert!(!vtoyefi_check_ok(&other_tool));
    }

    #[test]
    fn validate_ventoy_image_paths_rejects_unsupported_and_duplicates() {
        let dir = std::env::temp_dir().join(format!("rufix-vtest-{}", std::process::id()));
        let sub = dir.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        let bad = dir.join("readme.txt");
        let iso1 = dir.join("linux.iso");
        let iso2 = sub.join("linux.iso");
        std::fs::write(&bad, b"hello").unwrap();
        std::fs::write(&iso1, b"iso1").unwrap();
        std::fs::write(&iso2, b"iso2").unwrap();

        assert!(validate_ventoy_image_paths(&[bad]).is_err());
        assert!(validate_ventoy_image_paths(&[iso1.clone(), iso2]).is_err());
        let ok = validate_ventoy_image_paths(&[iso1]).unwrap();
        assert_eq!(ok.len(), 1);
        assert_eq!(ok[0].1, "linux.iso");
        assert_eq!(ok[0].2, 4);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
