//! Windows CA 2023 boot loader swap: plan steps, image checks against
//! synthetic WIMs built with `wimlib-imagex capture`, and patching a fake
//! stick tree. Hardware-free and root-free (the loop-mounted write path is
//! covered in `ramdisk_tests.rs`).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use rufix::ca2023::{apply, prepare_from_tree, MIN_BUILD};
use rufix::devices::BlockDevice;
use rufix::iso::{analyze_entries, ArchiveEntry, IsoReport};
use rufix::options::{
    AdvancedDriveProperties, AdvancedFormatOptions, Architecture, ClusterSize, FileSystem,
    ImageOption, PartitionScheme, TargetSystem, WindowsUserExperience, WriteMode,
};
use rufix::writer::{build_write_plan, execute_write, find_binary, WriteOptions};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

struct TempDir(PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        let p = std::env::temp_dir().join(format!(
            "rufix-ca2023-test-{tag}-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        Self(p)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn have_wimlib() -> bool {
    Command::new(find_binary("wimlib-imagex")).arg("--version").output().is_ok_and(|o| o.status.success())
}

macro_rules! require_wimlib {
    () => {
        if !have_wimlib() {
            eprintln!("skipping: wimlib-imagex is not installed");
            return;
        }
    };
}

fn wimlib(args: &[&str]) {
    let out = Command::new(find_binary("wimlib-imagex")).args(args).output().unwrap();
    assert!(out.status.success(), "wimlib-imagex {args:?}: {}", String::from_utf8_lossy(&out.stderr));
}

const BOOTMGFW_EX: &[u8] = b"CA2023 BOOTMGFW_EX";
const BOOTMGR_EX: &[u8] = b"CA2023 BOOTMGR_EX";
const FONT_EX: &[u8] = b"CA2023 SEGOE FONT";

/// Lay out a Windows image tree in `root`: media boot files, a two-image
/// `sources/boot.wim` (Setup marked bootable, holding EFI_EX when `with_ex`,
/// spelled in `case`), and a `sources/install.wim` recording `build`.
fn make_image_tree(root: &Path, build: u32, with_ex: bool, lowercase: bool) {
    let work = root.with_extension("work");
    let pe = work.join("pe");
    let setup = work.join("setup");
    std::fs::create_dir_all(pe.join("Windows/System32")).unwrap();
    std::fs::write(pe.join("Windows/System32/winpe.txt"), b"pe").unwrap();
    let boot_dir = if lowercase { setup.join("windows/boot") } else { setup.join("Windows/Boot") };
    std::fs::create_dir_all(boot_dir.join(if lowercase { "efi" } else { "EFI" })).unwrap();
    std::fs::write(boot_dir.join(if lowercase { "efi" } else { "EFI" }).join("bootmgfw.efi"), b"OLD").unwrap();
    if with_ex {
        let (ex, fonts) = if lowercase { ("efi_ex", "fonts_ex") } else { ("EFI_EX", "FONTS_EX") };
        std::fs::create_dir_all(boot_dir.join(ex)).unwrap();
        std::fs::create_dir_all(boot_dir.join(fonts)).unwrap();
        std::fs::write(boot_dir.join(ex).join("bootmgfw_EX.efi"), BOOTMGFW_EX).unwrap();
        std::fs::write(boot_dir.join(ex).join("bootmgr_EX.efi"), BOOTMGR_EX).unwrap();
        std::fs::write(boot_dir.join(fonts).join("segoe_slboot_EX.ttf"), FONT_EX).unwrap();
        std::fs::write(boot_dir.join(fonts).join("wgl4_boot_EX.ttf"), b"unused font").unwrap();
    }
    let os = work.join("os");
    std::fs::create_dir_all(os.join("Windows")).unwrap();
    std::fs::write(os.join("Windows/explorer.exe"), b"os").unwrap();

    std::fs::create_dir_all(root.join("sources")).unwrap();
    std::fs::create_dir_all(root.join("efi/boot")).unwrap();
    std::fs::create_dir_all(root.join("efi/microsoft/boot/fonts")).unwrap();
    std::fs::write(root.join("efi/boot/bootx64.efi"), b"CA2011 BOOTX64").unwrap();
    std::fs::write(root.join("bootmgr.efi"), b"CA2011 BOOTMGR.EFI").unwrap();
    std::fs::write(root.join("bootmgr"), b"BIOS BOOTMGR").unwrap();
    std::fs::write(root.join("efi/microsoft/boot/fonts/segoe_slboot.ttf"), b"CA2011 FONT").unwrap();

    let boot = root.join("sources/boot.wim");
    let boot = boot.to_str().unwrap();
    wimlib(&["capture", pe.to_str().unwrap(), boot, "Microsoft Windows PE (amd64)"]);
    wimlib(&["append", setup.to_str().unwrap(), boot, "Microsoft Windows Setup (amd64)", "--boot"]);
    // WinPE on 25H2 media can still say 26100: the gate reads install.wim.
    wimlib(&["info", boot, "2", "--image-property", "WINDOWS/VERSION/BUILD=26100"]);
    let install = root.join("sources/install.wim");
    let install = install.to_str().unwrap();
    wimlib(&["capture", os.to_str().unwrap(), install, "Windows 11 Pro"]);
    wimlib(&["info", install, "1", "--image-property", &format!("WINDOWS/VERSION/BUILD={build}")]);
    std::fs::remove_dir_all(&work).unwrap();
}

fn tree_hashes(root: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(&dir).unwrap().filter_map(|e| e.ok()) {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else {
                out.push((p.clone(), std::fs::read(&p).unwrap()));
            }
        }
    }
    out.sort();
    out
}

fn copy_tree(src: &Path, dst: &Path) {
    let st = Command::new("cp").arg("-a").arg(src).arg(dst).status().unwrap();
    assert!(st.success());
}

#[test]
fn build_26200_media_is_patched_from_efi_ex() {
    require_wimlib!();
    let t = TempDir::new("ok");
    let image = t.0.join("image");
    make_image_tree(&image, MIN_BUILD, true, false);
    let before = tree_hashes(&image);

    let files = prepare_from_tree(&image, Some("sources/install.wim"), "bootx64.efi")
        .unwrap_or_else(|e| panic!("{e:#}"));
    assert_eq!(files.install_build, MIN_BUILD);
    assert_eq!(files.boot_index, 2);

    let usb = t.0.join("usb");
    copy_tree(&image, &usb);
    let replaced = apply(&files, &usb).unwrap();
    assert_eq!(std::fs::read(usb.join("efi/boot/bootx64.efi")).unwrap(), BOOTMGFW_EX);
    assert_eq!(std::fs::read(usb.join("bootmgr.efi")).unwrap(), BOOTMGR_EX);
    assert_eq!(std::fs::read(usb.join("efi/microsoft/boot/fonts/segoe_slboot.ttf")).unwrap(), FONT_EX);
    // A font the media never had is not added; BIOS bootmgr is left alone.
    assert!(!usb.join("efi/microsoft/boot/fonts/wgl4_boot.ttf").exists());
    assert_eq!(std::fs::read(usb.join("bootmgr")).unwrap(), b"BIOS BOOTMGR");
    assert_eq!(replaced.len(), 3, "{replaced:?}");

    assert_eq!(tree_hashes(&image), before, "the source image was modified");
    drop(files);
}

#[test]
fn extracted_files_are_cleaned_up_on_drop() {
    require_wimlib!();
    let t = TempDir::new("drop");
    let image = t.0.join("image");
    make_image_tree(&image, MIN_BUILD + 100, true, false);
    let files = prepare_from_tree(&image, None, "bootaa64.efi").unwrap();
    let dir = files.bootmgfw.parent().unwrap().to_path_buf();
    assert!(dir.exists());
    let usb = t.0.join("usb");
    std::fs::create_dir_all(&usb).unwrap();
    apply(&files, &usb).unwrap();
    assert_eq!(std::fs::read(usb.join("efi/boot/bootaa64.efi")).unwrap(), BOOTMGFW_EX);
    drop(files);
    assert!(!dir.exists(), "temporary CA 2023 files were left behind");
}

#[test]
fn image_paths_match_regardless_of_case() {
    require_wimlib!();
    let t = TempDir::new("case");
    let image = t.0.join("image");
    make_image_tree(&image, MIN_BUILD, true, true);
    let files = prepare_from_tree(&image, Some("SOURCES/INSTALL.WIM"), "bootx64.efi")
        .unwrap_or_else(|e| panic!("{e:#}"));
    assert_eq!(std::fs::read(&files.bootmgfw).unwrap(), BOOTMGFW_EX);
    assert_eq!(files.fonts.len(), 2);
}

#[test]
fn build_26100_media_is_refused() {
    require_wimlib!();
    let t = TempDir::new("old");
    let image = t.0.join("image");
    make_image_tree(&image, 26100, true, false);
    let err = format!("{:#}", prepare_from_tree(&image, Some("sources/install.wim"), "bootx64.efi").unwrap_err());
    assert!(err.contains("build 26100") && err.contains("26200"), "{err}");
    assert!(err.contains("Turn off"), "{err}");
}

#[test]
fn media_without_efi_ex_is_refused() {
    require_wimlib!();
    let t = TempDir::new("noex");
    let image = t.0.join("image");
    make_image_tree(&image, MIN_BUILD, false, false);
    let err = format!("{:#}", prepare_from_tree(&image, None, "bootx64.efi").unwrap_err());
    assert!(err.contains("bootmgfw_EX.efi"), "{err}");
    assert!(err.contains("Microsoft Windows Setup"), "{err}");
}

#[test]
fn media_without_boot_wim_is_refused() {
    let t = TempDir::new("nowim");
    std::fs::create_dir_all(t.0.join("sources")).unwrap();
    let err = format!("{:#}", prepare_from_tree(&t.0, None, "bootx64.efi").unwrap_err());
    assert!(err.contains("sources/boot.wim"), "{err}");
}

// ---------------------------------------------------------------------------
// Plan
// ---------------------------------------------------------------------------

fn device() -> BlockDevice {
    BlockDevice {
        name: "mockdisk".into(),
        path: "/dev/rufix-mock-ca2023".into(),
        size_bytes: 32 * 1024 * 1024 * 1024,
        model: "Mock USB".into(),
        vendor: "RufixTest".into(),
        transport: "usb".into(),
        removable: true,
        is_usb: true,
        sector_size: 512,
        label: None,
        read_only: false,
        has_system_mount: false,
        partitions: Vec::new(),
    }
}

fn opts(fs: FileSystem, ca2023: bool) -> WriteOptions {
    WriteOptions {
        iso_path: PathBuf::from("/nonexistent/win11.iso"),
        device: device(),
        scheme: PartitionScheme::Gpt,
        target: TargetSystem::UefiNonCsm,
        filesystem: fs,
        cluster_size: ClusterSize::Default,
        label: "RUFIX_WIN".into(),
        image_option: ImageOption::StandardWindowsInstallation,
        write_mode: WriteMode::IsoImage,
        use_uefi_ntfs: fs == FileSystem::Ntfs,
        uefi_ntfs_img: None,
        wue: Some(WindowsUserExperience { use_ms2023_bootloaders: ca2023, ..Default::default() }),
        advanced_format: AdvancedFormatOptions::default(),
        advanced_drive: AdvancedDriveProperties::default(),
        drivers_dir: None,
        dry_run: true,
    }
}

fn windows_report(efi: &str) -> IsoReport {
    let entries: Vec<ArchiveEntry> = [efi, "bootmgr", "bootmgr.efi", "sources/boot.wim", "sources/install.wim"]
        .iter()
        .map(|p| ArchiveEntry { path: (*p).into(), size: 1024 })
        .collect();
    analyze_entries("win11.iso", 6 << 30, &entries)
}

fn ca_steps(o: &WriteOptions, r: Option<&IsoReport>) -> Vec<(String, String)> {
    build_write_plan(o, r)
        .into_iter()
        .filter(|s| s.title.contains("CA 2023") || s.title.contains("CA 2011"))
        .map(|s| (s.title, s.detail))
        .collect()
}

#[test]
fn plan_shows_the_swap_for_fat32_x64_and_arm64() {
    let x64 = windows_report("efi/boot/bootx64.efi");
    let steps = ca_steps(&opts(FileSystem::Fat32, true), Some(&x64));
    assert_eq!(steps.len(), 1, "{steps:?}");
    let detail = &steps[0].1;
    if have_wimlib() {
        assert!(!detail.starts_with("ERROR"), "{detail}");
        assert!(detail.contains("efi/boot/bootx64.efi") && detail.contains("26200"), "{detail}");
        assert!(detail.contains("bootmgfw_EX.efi") && detail.contains("/bootmgr.efi"), "{detail}");
    }
    let arm = windows_report("efi/boot/bootaa64.efi");
    assert_eq!(arm.detected_arch, Architecture::Arm64);
    let steps = ca_steps(&opts(FileSystem::Fat32, true), Some(&arm));
    if have_wimlib() {
        assert!(steps[0].1.contains("efi/boot/bootaa64.efi"), "{steps:?}");
    }
}

#[test]
fn plan_has_no_swap_when_off_or_in_dd_mode() {
    let r = windows_report("efi/boot/bootx64.efi");
    assert!(ca_steps(&opts(FileSystem::Fat32, false), Some(&r)).is_empty());
    let mut dd = opts(FileSystem::Fat32, true);
    dd.write_mode = WriteMode::DdImage;
    assert!(ca_steps(&dd, Some(&r)).is_empty());
}

#[test]
fn plan_flags_unsupported_jobs_as_errors() {
    let r = windows_report("efi/boot/bootx64.efi");
    let mut wtg = opts(FileSystem::Fat32, true);
    wtg.image_option = ImageOption::WindowsToGo;
    let steps = ca_steps(&wtg, Some(&r));
    assert!(steps[0].1.starts_with("ERROR:") && steps[0].1.contains("Windows To Go"), "{steps:?}");

    let ia32 = windows_report("efi/boot/bootia32.efi");
    let steps = ca_steps(&opts(FileSystem::Fat32, true), Some(&ia32));
    assert!(steps[0].1.starts_with("ERROR:") && steps[0].1.contains("64-bit"), "{steps:?}");

    let linux = analyze_entries("linux.iso", 1 << 30, &[ArchiveEntry { path: "EFI/BOOT/BOOTX64.EFI".into(), size: 1 }]);
    let steps = ca_steps(&opts(FileSystem::Fat32, true), Some(&linux));
    assert!(steps[0].1.starts_with("ERROR:") && steps[0].1.contains("Windows installation media"), "{steps:?}");

    let steps = ca_steps(&opts(FileSystem::Fat32, true), None);
    assert!(steps[0].1.starts_with("ERROR:"), "{steps:?}");
}

#[test]
fn ntfs_plan_notes_the_ca_2011_uefi_ntfs_loader() {
    let r = windows_report("efi/boot/bootx64.efi");
    let steps = ca_steps(&opts(FileSystem::Ntfs, true), Some(&r));
    assert_eq!(steps.len(), 2, "{steps:?}");
    assert!(steps[1].1.contains("CA 2011") && steps[1].1.contains("v2.8"), "{steps:?}");
    assert!(ca_steps(&opts(FileSystem::Ntfs, false), Some(&r)).is_empty());
    // NTFS without a UEFI:NTFS partition involves no bundled loader.
    let mut plain = opts(FileSystem::Ntfs, true);
    plain.use_uefi_ntfs = false;
    assert_eq!(ca_steps(&plain, Some(&r)).len(), 1);
    // exFAT's driver is unsigned: Secure Boot has to be off.
    let mut exfat = opts(FileSystem::Exfat, true);
    exfat.use_uefi_ntfs = true;
    let steps = ca_steps(&exfat, Some(&r));
    assert!(steps[1].1.contains("Secure Boot off"), "{steps:?}");
}

#[test]
fn real_write_without_root_asks_for_root_not_a_mount_error() {
    let uid = Command::new("id").arg("-u").output().unwrap();
    if String::from_utf8_lossy(&uid.stdout).trim() == "0" {
        eprintln!("skipping: running as root");
        return;
    }
    let r = windows_report("efi/boot/bootx64.efi");
    let mut o = opts(FileSystem::Fat32, true);
    o.dry_run = false;
    let err = format!("{:#}", execute_write(&o, Some(&r)).unwrap_err());
    assert!(err.contains("root privileges"), "{err}");
}

#[test]
fn dry_run_refuses_windows_to_go_before_anything_else() {
    let r = windows_report("efi/boot/bootx64.efi");
    let mut wtg = opts(FileSystem::Fat32, true);
    wtg.image_option = ImageOption::WindowsToGo;
    let err = format!("{:#}", execute_write(&wtg, Some(&r)).unwrap_err());
    assert!(err.contains("Windows To Go"), "{err}");
}
