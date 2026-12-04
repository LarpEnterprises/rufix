//! "Use 'Windows CA 2023' signed bootloaders": swap the stick's boot managers
//! for the CA 2023-signed copies Windows media carries inside `boot.wim`.
//!
//! Windows 11 media ships two sets of boot files. The ones on the ISO itself
//! (`\efi\boot\bootx64.efi`, `\bootmgr.efi`) are signed with the Microsoft
//! Windows Production PCA 2011, which the Secure Boot revocations for
//! CVE-2023-24932 are retiring. The WinPE image in `sources\boot.wim` also
//! holds `\Windows\Boot\EFI_EX\`, the same boot managers signed with the
//! Windows UEFI CA 2023. When the option is set, Rufix:
//!
//! 1. **before the drive is wiped**, loop-mounts the image read-only, checks
//!    that the install image is build >= [`MIN_BUILD`] (25H2), that this is a
//!    standard installation (not Windows To Go), and that `boot.wim`'s boot
//!    image holds both `_EX` boot managers, then extracts them (and any
//!    `FONTS_EX` boot fonts) to a temporary directory with `wimlib-imagex`;
//! 2. after extraction, copies `bootmgfw_EX.efi` over `efi/boot/boot<arch>.efi`
//!    and `bootmgr_EX.efi` over `/bootmgr.efi` on the stick, plus each `_EX`
//!    font over the matching font under `efi/microsoft/boot/fonts/`.
//!
//! Anything that rules the swap out is an error, never a silent skip: a stick
//! that quietly keeps its 2011 loaders would not boot where the user expects.
//! The source image is only ever read.
//!
//! The build is read from the install image (what gets installed), not from
//! `boot.wim`: 25H2 is an enablement package on 24H2, so its WinPE may still
//! report build 26100. `boot.wim`'s build is used only when the install image
//! has none recorded.

use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::iso::IsoReport;
use crate::options::{Architecture, FileSystem};
use crate::writer::{find_binary, WriteOptions, WriteStep};

/// Lowest Windows build whose media Rufix patches (Windows 11 25H2).
pub const MIN_BUILD: u32 = 26200;
/// CA 2023-signed UEFI boot manager inside `boot.wim`.
pub const BOOTMGFW_EX: &str = "/Windows/Boot/EFI_EX/bootmgfw_EX.efi";
/// CA 2023-signed `bootmgr.efi` inside `boot.wim`.
pub const BOOTMGR_EX: &str = "/Windows/Boot/EFI_EX/bootmgr_EX.efi";
/// CA 2023 boot fonts inside `boot.wim`, if the image has them.
pub const FONTS_EX_DIR: &str = "/Windows/Boot/FONTS_EX";
/// Where Windows media keeps its boot fonts, relative to the stick root.
pub const MEDIA_FONTS_DIR: &str = "efi/microsoft/boot/fonts";

static TEMP_SEQ: AtomicUsize = AtomicUsize::new(0);

/// True when this write asks for the CA 2023 swap at all.
pub fn requested(opts: &WriteOptions) -> bool {
    !opts.is_dd() && opts.wue.as_ref().is_some_and(|w| w.use_ms2023_bootloaders)
}

/// UEFI loader name on the stick for `arch`, or why it can't be patched.
pub fn loader_name(arch: Architecture) -> Result<&'static str> {
    match arch {
        Architecture::Amd64 | Architecture::Arm64 => Ok(arch.efi_boot_filename()),
        Architecture::X86 => bail!(
            "CA 2023 boot loaders exist only for 64-bit Windows 11 (x64 and ARM64), \
             and this image boots 32-bit UEFI. Turn off \"Use 'Windows CA 2023' signed bootloaders\""
        ),
    }
}

/// Checks that need no image access, for the plan and the preflight.
pub fn check_cheap(opts: &WriteOptions, iso_report: Option<&IsoReport>) -> Result<&'static str> {
    const TURN_OFF: &str = "or turn off \"Use 'Windows CA 2023' signed bootloaders\"";
    let Some(report) = iso_report else {
        bail!("CA 2023 boot loaders need the image inspected first; inspect it, {TURN_OFF}");
    };
    if !report.is_windows_iso {
        bail!("CA 2023 boot loaders only apply to Windows installation media; {TURN_OFF}");
    }
    if opts.image_option.is_windows_to_go() {
        bail!(
            "CA 2023 boot loaders are only for standard Windows installation media, not \
             Windows To Go; choose \"Standard Windows installation\", {TURN_OFF}"
        );
    }
    let loader = loader_name(report.detected_arch)?;
    if !crate::writer::is_executable(&find_binary("wimlib-imagex")) {
        bail!(
            "CA 2023 boot loaders are taken from sources/boot.wim with `wimlib-imagex` \
             (package `wimlib` / `wimtools`); install it, {TURN_OFF}"
        );
    }
    Ok(loader)
}

/// The plan step for the swap: what will happen, or `ERROR: ...`.
pub fn plan_steps(opts: &WriteOptions, iso_report: Option<&IsoReport>) -> Vec<WriteStep> {
    if !requested(opts) {
        return Vec::new();
    }
    let mut steps = vec![WriteStep {
        title: "Use Windows CA 2023 boot loaders".into(),
        detail: match check_cheap(opts, iso_report) {
            Err(e) => format!("ERROR: {e:#}"),
            Ok(loader) => format!(
                "Before wiping: check the install image is build {MIN_BUILD}+ and sources/boot.wim has \
                 {BOOTMGFW_EX} and {BOOTMGR_EX}. After extraction: copy them over efi/boot/{loader} \
                 and /bootmgr.efi (plus {FONTS_EX_DIR} fonts over {MEDIA_FONTS_DIR}, if present)"
            ),
        },
    }];
    if opts.use_uefi_ntfs {
        let detail = if opts.filesystem == FileSystem::Exfat {
            format!(
                "The bundled UEFI:NTFS {} loader is Microsoft UEFI CA 2011 signed and its exFAT driver is \
                 not signed at all, so this drive needs Secure Boot off. Choose FAT32 for a CA 2023-only boot chain",
                crate::uefi_ntfs::LOADER_VERSION
            )
        } else {
            format!(
                "The bundled UEFI:NTFS {} loader and NTFS driver are Microsoft UEFI CA 2011 signed and \
                 chain-load the CA 2023 boot manager, so with Secure Boot on the PC must trust both CAs. \
                 Choose FAT32 for a CA 2023-only boot chain",
                crate::uefi_ntfs::LOADER_VERSION
            )
        };
        steps.push(WriteStep { title: "Note: UEFI:NTFS is CA 2011 signed".into(), detail });
    }
    steps
}

// ---------------------------------------------------------------------------
// wimlib-imagex queries
// ---------------------------------------------------------------------------

/// One image listed by `wimlib-imagex info`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WimImage {
    pub index: u32,
    pub name: String,
    pub build: Option<u32>,
}

/// What `wimlib-imagex info <wim>` reports that the swap needs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WimInfo {
    /// `Boot Index`, `None` when 0 (no bootable image marked).
    pub boot_index: Option<u32>,
    pub images: Vec<WimImage>,
}

impl WimInfo {
    /// The image WinPE boots: the marked boot image, else the last one
    /// (Windows Setup, index 2 on retail media).
    pub fn boot_image(&self) -> Option<&WimImage> {
        match self.boot_index {
            Some(i) => self.images.iter().find(|img| img.index == i),
            None => self.images.last(),
        }
    }

    /// Highest build any image records.
    pub fn max_build(&self) -> Option<u32> {
        self.images.iter().filter_map(|i| i.build).max()
    }
}

/// Parse `wimlib-imagex info <wim>` output.
pub fn parse_wim_info(stdout: &str) -> WimInfo {
    let mut info = WimInfo::default();
    for line in stdout.lines() {
        let Some((key, value)) = line.split_once(':') else { continue };
        let value = value.trim();
        match key.trim() {
            "Boot Index" => info.boot_index = value.parse().ok().filter(|&i: &u32| i > 0),
            "Index" => {
                if let Ok(index) = value.parse() {
                    info.images.push(WimImage { index, name: String::new(), build: None });
                }
            }
            "Name" => {
                if let Some(img) = info.images.last_mut() {
                    img.name = value.to_string();
                }
            }
            "Build" => {
                if let Some(img) = info.images.last_mut() {
                    img.build = value.parse().ok();
                }
            }
            _ => {}
        }
    }
    info
}

/// `wimlib-imagex` with case-insensitive path matching (Windows media is
/// not consistent about case, and WIM paths are matched exactly by default).
fn wimlib() -> Command {
    let mut cmd = Command::new(find_binary("wimlib-imagex"));
    cmd.env("WIMLIB_IMAGEX_IGNORE_CASE", "1");
    cmd
}

fn run_wimlib(args: &[&std::ffi::OsStr], what: &str) -> Result<String> {
    let out = wimlib()
        .args(args)
        .output()
        .with_context(|| format!("failed to run `wimlib-imagex` to {what}"))?;
    if !out.status.success() {
        bail!(
            "`wimlib-imagex` failed to {what}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Read a WIM's (or ESD's, or first `.swm` part's) image list.
pub fn wim_info(wim: &Path) -> Result<WimInfo> {
    let out = run_wimlib(&["info".as_ref(), wim.as_os_str()], &format!("read {}", wim.display()))?;
    Ok(parse_wim_info(&out))
}

/// Whether `path` exists in image `index` of `wim`.
pub fn wim_has_path(wim: &Path, index: u32, path: &str) -> Result<bool> {
    let out = wimlib()
        .arg("dir")
        .arg(wim)
        .arg(index.to_string())
        .arg(format!("--path={path}"))
        .output()
        .with_context(|| format!("failed to run `wimlib-imagex dir` on {}", wim.display()))?;
    Ok(out.status.success())
}

// ---------------------------------------------------------------------------
// Preflight: check and extract before the drive is touched
// ---------------------------------------------------------------------------

/// CA 2023 boot files extracted from `boot.wim`, in a private temporary
/// directory that is removed on drop.
#[derive(Debug)]
pub struct Ca2023Files {
    dir: PathBuf,
    pub loader: &'static str,
    pub bootmgfw: PathBuf,
    pub bootmgr: PathBuf,
    /// `_EX` fonts, each with the name it replaces on the media.
    pub fonts: Vec<(PathBuf, String)>,
    pub install_build: u32,
    pub boot_index: u32,
}

impl Drop for Ca2023Files {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Find `rel` (slash-separated) under `root`, ignoring case per component.
pub fn find_case_insensitive(root: &Path, rel: &str) -> Option<PathBuf> {
    let mut cur = root.to_path_buf();
    for part in rel.split('/').filter(|p| !p.is_empty()) {
        let exact = cur.join(part);
        if exact.exists() {
            cur = exact;
            continue;
        }
        let found = std::fs::read_dir(&cur)
            .ok()?
            .filter_map(|e| e.ok())
            .find(|e| e.file_name().to_string_lossy().eq_ignore_ascii_case(part))?;
        cur = found.path();
    }
    Some(cur)
}

/// `segoe_slboot_EX.ttf` -> `segoe_slboot.ttf`; `None` without an `_EX` stem.
pub fn strip_ex_suffix(name: &str) -> Option<String> {
    let (stem, ext) = match name.rfind('.') {
        Some(i) => (&name[..i], &name[i..]),
        None => (name, ""),
    };
    let base = stem.len().checked_sub(3)?;
    stem[base..]
        .eq_ignore_ascii_case("_EX")
        .then(|| format!("{}{ext}", &stem[..base]))
}

/// Check a Windows image tree (the mounted ISO, or any directory laid out
/// like one) and extract its CA 2023 boot files. Reads only.
pub fn prepare_from_tree(
    image_root: &Path,
    install_rel: Option<&str>,
    loader: &'static str,
) -> Result<Ca2023Files> {
    const TURN_OFF: &str = "Turn off \"Use 'Windows CA 2023' signed bootloaders\" to write it with its own boot loaders";
    let boot_wim = find_case_insensitive(image_root, "sources/boot.wim")
        .context("the image has no sources/boot.wim, which holds the CA 2023 boot loaders")?;
    let boot_info = wim_info(&boot_wim)?;
    let boot_img = boot_info
        .boot_image()
        .context("sources/boot.wim lists no images")?
        .clone();

    let install = install_rel
        .and_then(|rel| find_case_insensitive(image_root, rel))
        .or_else(|| {
            ["sources/install.wim", "sources/install.esd", "sources/install.swm"]
                .iter()
                .find_map(|rel| find_case_insensitive(image_root, rel))
        });
    let install_build = match &install {
        Some(path) => wim_info(path)?.max_build(),
        None => None,
    };
    let Some(build) = install_build.or(boot_img.build) else {
        bail!("couldn't read the Windows build from the install image or sources/boot.wim. {TURN_OFF}.");
    };
    if build < MIN_BUILD {
        bail!(
            "this image is Windows build {build}; CA 2023 boot loaders are only swapped in for \
             build {MIN_BUILD} (Windows 11 25H2) or later, whose media carries matching CA 2023 \
             boot files. {TURN_OFF}, or use newer media."
        );
    }
    for path in [BOOTMGFW_EX, BOOTMGR_EX] {
        if !wim_has_path(&boot_wim, boot_img.index, path)? {
            bail!(
                "sources/boot.wim image {} (\"{}\") has no {path}, so this media has no CA 2023 \
                 boot loaders to use. {TURN_OFF}.",
                boot_img.index,
                boot_img.name
            );
        }
    }

    let dir = std::env::temp_dir().join(format!(
        "rufix-ca2023-{}-{}",
        std::process::id(),
        TEMP_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).with_context(|| format!("failed to create {}", dir.display()))?;
    let mut files = Ca2023Files {
        bootmgfw: dir.join("bootmgfw_EX.efi"),
        bootmgr: dir.join("bootmgr_EX.efi"),
        dir,
        loader,
        fonts: Vec::new(),
        install_build: build,
        boot_index: boot_img.index,
    };
    let fonts_glob = format!("{FONTS_EX_DIR}/*");
    let index = boot_img.index.to_string();
    let dest = format!("--dest-dir={}", files.dir.display());
    let args: [&std::ffi::OsStr; 9] = [
        "extract".as_ref(),
        boot_wim.as_os_str(),
        index.as_ref(),
        BOOTMGFW_EX.as_ref(),
        BOOTMGR_EX.as_ref(),
        fonts_glob.as_ref(),
        "--nullglob".as_ref(),
        "--no-acls".as_ref(),
        dest.as_ref(),
    ];
    run_wimlib(&args, "extract the CA 2023 boot files from sources/boot.wim")?;
    // Extracted names keep the image's case; look them up loosely.
    for want in ["bootmgfw_EX.efi", "bootmgr_EX.efi"] {
        let got = find_case_insensitive(&files.dir, want)
            .with_context(|| format!("`wimlib-imagex extract` did not produce {want}"))?;
        if want.starts_with("bootmgfw") {
            files.bootmgfw = got;
        } else {
            files.bootmgr = got;
        }
    }
    let mut fonts = Vec::new();
    for entry in std::fs::read_dir(&files.dir)?.filter_map(|e| e.ok()) {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.to_ascii_lowercase().starts_with("bootmg") {
            continue;
        }
        if let Some(target) = strip_ex_suffix(&name) {
            fonts.push((entry.path(), target));
        }
    }
    fonts.sort();
    files.fonts = fonts;
    Ok(files)
}

/// Run all checks and extract the CA 2023 boot files, before any write.
/// `Ok(None)` when the option is off. Needs root (loop mount).
pub fn preflight(opts: &WriteOptions, iso_report: Option<&IsoReport>) -> Result<Option<Ca2023Files>> {
    if !requested(opts) {
        return Ok(None);
    }
    let loader = check_cheap(opts, iso_report)?;
    let install_rel = iso_report.and_then(|r| r.install_image_path.as_deref());
    let mut prepared = None;
    crate::writer::with_image_mounted(&opts.iso_path, |root| {
        prepared = Some(prepare_from_tree(root, install_rel, loader)?);
        Ok(())
    })?;
    prepared.context("CA 2023 preflight produced no files")
        .map(Some)
}

// ---------------------------------------------------------------------------
// Patch the stick
// ---------------------------------------------------------------------------

/// Copy `src` over `rel` under `root`, reusing an existing file's name in
/// whatever case it has (so NTFS never ends up with `BOOTX64.EFI` and
/// `bootx64.efi` side by side). Creates the file if it is missing.
fn replace_file(root: &Path, rel: &str, src: &Path) -> Result<PathBuf> {
    let dest = match find_case_insensitive(root, rel) {
        Some(existing) => existing,
        None => {
            let (parent, name) = rel.rsplit_once('/').unwrap_or(("", rel));
            let dir = match find_case_insensitive(root, parent) {
                Some(d) => d,
                None => {
                    let d = root.join(parent);
                    std::fs::create_dir_all(&d)
                        .with_context(|| format!("failed to create {}", d.display()))?;
                    d
                }
            };
            dir.join(name)
        }
    };
    std::fs::copy(src, &dest)
        .with_context(|| format!("failed to copy {} to {}", src.display(), dest.display()))?;
    Ok(dest)
}

/// Swap the extracted CA 2023 files onto the stick mounted at `usb_root`.
/// Returns the stick paths (relative) that were replaced.
pub fn apply(files: &Ca2023Files, usb_root: &Path) -> Result<Vec<String>> {
    let rel = |p: PathBuf| p.strip_prefix(usb_root).unwrap_or(&p).to_string_lossy().into_owned();
    let mut done = vec![
        rel(replace_file(usb_root, &format!("efi/boot/{}", files.loader), &files.bootmgfw)?),
        rel(replace_file(usb_root, "bootmgr.efi", &files.bootmgr)?),
    ];
    for (src, name) in &files.fonts {
        let target = format!("{MEDIA_FONTS_DIR}/{name}");
        // Only fonts the media already uses: never add files it doesn't expect.
        if find_case_insensitive(usb_root, &target).is_some() {
            done.push(rel(replace_file(usb_root, &target, src)?));
        }
    }
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::*;

    const INFO: &str = "WIM Information:\n----------------\nPath:           boot.wim\nImage Count:    2\nBoot Index:     2\n\n\
Available Images:\n-----------------\nIndex:                  1\nName:                   Microsoft Windows PE (amd64)\n\
Build:                  26100\n\nIndex:                  2\nName:                   Microsoft Windows Setup (amd64)\n\
Architecture:           x86_64\nBuild:                  26200\nService Pack Build:     0\n";

    #[test]
    fn parses_boot_index_and_builds() {
        let info = parse_wim_info(INFO);
        assert_eq!(info.boot_index, Some(2));
        assert_eq!(info.images.len(), 2);
        let boot = info.boot_image().unwrap();
        assert_eq!(boot.index, 2);
        assert_eq!(boot.name, "Microsoft Windows Setup (amd64)");
        assert_eq!(boot.build, Some(26200));
        assert_eq!(info.max_build(), Some(26200));
    }

    #[test]
    fn missing_boot_index_falls_back_to_last_image() {
        let info = parse_wim_info(&INFO.replace("Boot Index:     2", "Boot Index:     0"));
        assert_eq!(info.boot_index, None);
        assert_eq!(info.boot_image().unwrap().index, 2);
        assert_eq!(parse_wim_info("").boot_image(), None);
    }

    #[test]
    fn strips_ex_from_font_names() {
        assert_eq!(strip_ex_suffix("segoe_slboot_EX.ttf").as_deref(), Some("segoe_slboot.ttf"));
        assert_eq!(strip_ex_suffix("wgl4_boot_ex.TTF").as_deref(), Some("wgl4_boot.TTF"));
        assert_eq!(strip_ex_suffix("plain.ttf"), None);
        assert_eq!(strip_ex_suffix("EX.ttf"), None);
    }

    #[test]
    fn loaders_follow_architecture() {
        assert_eq!(loader_name(Architecture::Amd64).unwrap(), "bootx64.efi");
        assert_eq!(loader_name(Architecture::Arm64).unwrap(), "bootaa64.efi");
        assert!(loader_name(Architecture::X86).is_err());
    }

    #[test]
    fn replaces_existing_files_in_their_own_case() {
        let root = std::env::temp_dir().join(format!("rufix-ca2023-unit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("EFI/BOOT")).unwrap();
        std::fs::write(root.join("EFI/BOOT/BOOTX64.EFI"), b"old").unwrap();
        let src = root.join("new.efi");
        std::fs::write(&src, b"new").unwrap();
        let dest = replace_file(&root, "efi/boot/bootx64.efi", &src).unwrap();
        assert_eq!(dest, root.join("EFI/BOOT/BOOTX64.EFI"));
        assert_eq!(std::fs::read(&dest).unwrap(), b"new");
        assert_eq!(std::fs::read_dir(root.join("EFI/BOOT")).unwrap().count(), 1);
        let created = replace_file(&root, "bootmgr.efi", &src).unwrap();
        assert_eq!(created, root.join("bootmgr.efi"));
        std::fs::remove_dir_all(&root).unwrap();
    }
}
