//! ISO inspection (all four checksums) and write/format plan coverage across
//! GPT, MBR, Super Floppy Disk, every filesystem, cluster sizes, UEFI:NTFS,
//! persistence and DD mode. All tests are hardware-free.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use rufix::devices::{parse_lsblk_json, BlockDevice};
use rufix::hash::{compute_all_checksums, compute_sha256};
use rufix::iso::{analyze_entries, inspect_iso, ArchiveEntry, IsoReport};
use rufix::options::{
    AdvancedDriveProperties, AdvancedFormatOptions, Architecture, BootSelection, ClusterSize,
    FileSystem, ImageOption, PartitionScheme, TargetSystem, WriteMode, WindowsUserExperience,
};
use rufix::writer::{
    build_format_plan, build_sfdisk_script, build_sfdisk_script_for_job, build_write_plan,
    check_large_files, execute_write, extract_iso_with_progress, find_binary,
    format_command_args, format_drive_only, partition_path, persistence_label,
    persistence_part_number, sanitize_volume_label, split_wim_with_progress,
    unattend_xml_relpath, wait_for_partition_node, wim_split_source, FormatOnlyOptions,
    WriteOptions, WriteProgress,
};
use sha2::{Digest, Sha256};

static TEMP_COUNTER: AtomicUsize = AtomicUsize::new(0);

struct TempDir {
    path: PathBuf,
}
impl TempDir {
    fn new(tag: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "rufix-iso-{}-{}-{}",
            tag,
            std::process::id(),
            TEMP_COUNTER.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn sha256_hex(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Build a small but structurally complete mock-Windows ISO with mkisofs.
fn make_mock_windows_iso(dir: &Path) -> (PathBuf, Vec<(String, Vec<u8>)>) {
    let stage = dir.join("stage");
    std::fs::create_dir_all(stage.join("efi/boot")).unwrap();
    std::fs::create_dir_all(stage.join("sources")).unwrap();

    let mut payloads: Vec<(String, Vec<u8>)> = Vec::new();
    let files: Vec<(String, Vec<u8>)> = vec![
        ("efi/boot/bootx64.efi".into(), b"MOCK EFI BOOTLOADER".to_vec()),
        ("bootmgr".into(), b"MOCK BOOTMGR".to_vec()),
        ("sources/boot.wim".into(), vec![0x42; 64 * 1024]),
        ("sources/install.wim".into(), {
            let data: Vec<u8> = (0..128 * 1024).map(|i| (i % 251) as u8).collect();
            payloads.push(("sources/install.wim".into(), data.clone()));
            data
        }),
        ("payload_alpha.bin".into(), {
            let data: Vec<u8> = (0..32 * 1024).map(|i| (i % 253) as u8).collect();
            payloads.push(("payload_alpha.bin".into(), data.clone()));
            data
        }),
        ("payload_beta.bin".into(), b"deterministic payload beta\0\x01\x02".to_vec()),
    ];
    for (rel, data) in &files {
        let path = stage.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, data).unwrap();
    }
    payloads.push((
        "payload_beta.bin".into(),
        b"deterministic payload beta\0\x01\x02".to_vec(),
    ));

    let iso = dir.join("mock-windows.iso");
    let status = Command::new(find_binary("mkisofs"))
        .args(["-quiet", "-R", "-J", "-V", "RUFIX_TEST", "-o"])
        .arg(&iso)
        .arg(&stage)
        .status()
        .expect("failed to run mkisofs; install cdrtools to run ISO tests");
    assert!(status.success(), "mkisofs failed");
    assert!(iso.exists() && std::fs::metadata(&iso).unwrap().len() > 0);
    (iso, payloads)
}

fn fake_device(path: &str, has_system_mount: bool) -> BlockDevice {
    BlockDevice {
        name: "mockdisk".into(),
        path: path.into(),
        size_bytes: 32 * 1024 * 1024 * 1024,
        model: "Mock USB".into(),
        vendor: "RufixTest".into(),
        transport: "usb".into(),
        removable: true,
        is_usb: true,
        sector_size: 512,
        label: None,
        read_only: false,
        has_system_mount,
        partitions: Vec::new(),
    }
}

fn write_options(
    iso: &Path,
    device: BlockDevice,
    scheme: PartitionScheme,
    fs: FileSystem,
    uefi_ntfs: bool,
    mode: WriteMode,
    persistence_mb: u64,
) -> WriteOptions {
    WriteOptions {
        iso_path: iso.to_path_buf(),
        device,
        scheme,
        target: TargetSystem::UefiNonCsm,
        filesystem: fs,
        cluster_size: ClusterSize::Bytes(4096),
        label: "RUFIX_WIN".into(),
        image_option: if persistence_mb > 0 {
            ImageOption::Persistence { size_mb: persistence_mb }
        } else {
            ImageOption::StandardWindowsInstallation
        },
        write_mode: mode,
        use_uefi_ntfs: uefi_ntfs,
        uefi_ntfs_img: if uefi_ntfs {
            Some(PathBuf::from("/tmp/rufix-uefi-test.img"))
        } else {
            None
        },
        wue: None,
        advanced_format: AdvancedFormatOptions::default(),
        advanced_drive: AdvancedDriveProperties::default(),
        drivers_dir: None,
        dry_run: false,
    }
}

fn format_options(
    device: BlockDevice,
    scheme: PartitionScheme,
    fs: FileSystem,
    cluster: ClusterSize,
    quick: bool,
) -> FormatOnlyOptions {
    FormatOnlyOptions {
        device,
        scheme,
        filesystem: fs,
        cluster_size: cluster,
        label: "Long Label For Sanitizing!!".into(),
        use_uefi_ntfs: false,
        uefi_ntfs_img: None,
        advanced_format: AdvancedFormatOptions {
            quick_format: quick,
            ..Default::default()
        },
        boot: None,
        dry_run: true,
    }
}

#[test]
fn mock_windows_iso_is_inspected_and_all_four_hashes_computed() {
    let dir = TempDir::new("inspect");
    let (iso, payloads) = make_mock_windows_iso(&dir.path);

    let report: IsoReport = inspect_iso(&iso, true).unwrap();
    assert!(report.is_windows_iso);
    assert!(report.has_efi_boot);
    assert!(report.has_bios_boot);
    assert!(!report.has_4gb_file);
    assert!(!report.is_dd_only);
    assert_eq!(report.recommended_scheme, PartitionScheme::Gpt);
    assert_eq!(report.recommended_target, TargetSystem::UefiNonCsm);
    assert_eq!(report.recommended_fs, FileSystem::Fat32);
    assert!(!report.needs_uefi_ntfs);
    assert_eq!(report.install_image_path.as_deref(), Some("sources/install.wim"));
    assert_eq!(report.install_image_size, Some(128 * 1024));
    assert_eq!(report.volume_label.as_deref(), Some("RUFIX_TEST"));
    assert!(report.has_wintogo);
    assert_eq!(
        report.recommended_image_option(),
        ImageOption::StandardWindowsInstallation
    );
    assert_eq!(report.detected_arch, Architecture::Amd64);

    let sums = compute_all_checksums(&iso).unwrap();
    let reported = report.checksums.as_ref().unwrap();
    assert_eq!(reported, &sums);
    assert_eq!(compute_sha256(&iso).unwrap(), sums.sha256);
    assert_eq!(reported.md5.len(), 32);
    assert_eq!(reported.sha1.len(), 40);
    assert_eq!(reported.sha256.len(), 64);
    assert_eq!(reported.sha512.len(), 128);
    assert_eq!(reported.size_bytes, std::fs::metadata(&iso).unwrap().len());

    // Real extraction: every deterministic payload survives the ISO round trip.
    let extract_dir = dir.path.join("extract");
    std::fs::create_dir_all(&extract_dir).unwrap();
    let out_arg = format!("-o{}", extract_dir.display());
    let output = Command::new(find_binary("7z"))
        .args(["x", "-y", &out_arg])
        .arg(&iso)
        .output()
        .unwrap();
    assert!(output.status.success(), "7z failed: {}", String::from_utf8_lossy(&output.stderr));
    for (name, expected) in payloads {
        let actual = std::fs::read(extract_dir.join(&name)).unwrap();
        assert_eq!(sha256_hex(&actual), sha256_hex(&expected), "payload {name}");
    }
}

#[test]
fn raw_image_extensions_are_detected_as_dd_only() {
    let dir = TempDir::new("raw");
    for ext in ["img", "vhd", "vhdx", "raw"] {
        let path = dir.path.join(format!("disk.{ext}"));
        std::fs::write(&path, vec![0xAA; 4096]).unwrap();
        let report = inspect_iso(&path, false).unwrap();
        assert!(report.is_dd_only, "{ext} was not detected as DD-only");
        assert!(!report.is_isohybrid);
        assert_eq!(report.recommended_fs, FileSystem::Fat32);
    }
}

fn listing(paths: &[&str]) -> Vec<ArchiveEntry> {
    paths.iter().map(|p| ArchiveEntry { path: p.to_string(), size: 1_000 }).collect()
}

#[test]
fn linux_isos_with_a_bios_loader_recommend_mbr_bios_or_uefi() {
    for paths in [
        // ISOLINUX (Mint-like) and a GRUB El Torito image (Fedora-like).
        &["isolinux/isolinux.bin", "isolinux/isolinux.cfg", "EFI/BOOT/BOOTX64.EFI", "casper/vmlinuz"][..],
        &["boot/x86_64/loader/eltorito.img", "boot/grub2/grub.cfg", "EFI/BOOT/BOOTX64.EFI"][..],
    ] {
        let r = analyze_entries("linux.iso", 1, &listing(paths));
        assert!(r.has_bios_boot && r.has_efi_boot && !r.is_windows_iso, "{paths:?}");
        assert_eq!(r.recommended_scheme, PartitionScheme::Mbr, "{paths:?}");
        assert_eq!(r.recommended_target, TargetSystem::BiosOrUefi, "{paths:?}");
    }
}

#[test]
fn efi_only_linux_isos_stay_gpt_uefi() {
    // GRUB for UEFI only: a grub.cfg but no El Torito image for BIOS.
    let r = analyze_entries("efi-only.iso", 1, &listing(&["boot/grub/grub.cfg", "EFI/BOOT/BOOTX64.EFI"]));
    assert!(!r.has_bios_boot);
    assert_eq!(r.recommended_scheme, PartitionScheme::Gpt);
    assert_eq!(r.recommended_target, TargetSystem::UefiNonCsm);
}

#[test]
fn windows_isos_are_not_treated_as_linux_bios_isos() {
    // Even with an isolinux.bin lying around, a Windows ISO keeps the Windows rules.
    let r = analyze_entries(
        "win.iso",
        1,
        &listing(&["bootmgr", "efi/boot/bootx64.efi", "sources/boot.wim", "sources/install.wim", "isolinux/isolinux.bin", "isolinux/isolinux.cfg"]),
    );
    assert!(r.is_windows_iso && r.has_bios_boot);
    assert_eq!(r.recommended_scheme, PartitionScheme::Gpt);
    assert_eq!(r.recommended_target, TargetSystem::UefiNonCsm);
}

#[test]
fn iso_analysis_detects_oversized_wim_and_recommends_uefi_ntfs() {
    let entries = vec![
        ArchiveEntry { path: "efi/boot/bootx64.efi".into(), size: 1_500_000 },
        ArchiveEntry { path: "bootmgr".into(), size: 400_000 },
        ArchiveEntry { path: "sources/boot.wim".into(), size: 600_000_000 },
        ArchiveEntry { path: "sources/install.wim".into(), size: 5_400_000_000 },
    ];
    let report = analyze_entries("mock.iso", 6_000_000_000, &entries);
    assert!(report.has_4gb_file);
    assert_eq!(report.recommended_fs, FileSystem::Ntfs);
    assert!(report.needs_uefi_ntfs);
    assert_eq!(report.recommended_scheme, PartitionScheme::Gpt);
    assert_eq!(report.recommended_target, TargetSystem::UefiNonCsm);
}

#[test]
fn sfdisk_scripts_cover_gpt_mbr_sfd_and_all_filesystems() {
    let disk_size = 32 * 1024 * 1024 * 1024u64;
    let fss = [
        FileSystem::Fat16, FileSystem::Fat32, FileSystem::Ntfs, FileSystem::Udf,
        FileSystem::Exfat, FileSystem::Ext2, FileSystem::Ext3, FileSystem::Ext4,
    ];
    let linux_guid = "0FC63DAF-8483-4772-8E79-3D69D8477DE4";
    let data_guid = "EBD0A0A2-B9E5-4433-87C0-68B6B72699C7";

    for fs in fss {
        let gpt = build_sfdisk_script(disk_size, PartitionScheme::Gpt, fs, false);
        assert!(gpt.starts_with("label: gpt\n"));
        assert_eq!(gpt.contains(linux_guid), fs.is_ext());
        assert_eq!(gpt.contains(data_guid), !fs.is_ext());

        let mbr = build_sfdisk_script(disk_size, PartitionScheme::Mbr, fs, false);
        assert!(mbr.starts_with("label: dos\n"));
        let expected_type = match fs {
            FileSystem::Fat16 => "type=6",
            FileSystem::Fat32 => "type=c",
            FileSystem::Ntfs | FileSystem::Exfat | FileSystem::Udf => "type=7",
            FileSystem::Ext2 | FileSystem::Ext3 | FileSystem::Ext4 => "type=83",
        };
        assert!(mbr.contains(expected_type), "MBR script for {fs:?}: {mbr}");
    }

    let gpt_uefi = build_sfdisk_script(disk_size, PartitionScheme::Gpt, FileSystem::Ntfs, true);
    assert!(gpt_uefi.contains("C12A7328-F81F-11D2-BA4B-00A0C93EC93B"));
    assert!(gpt_uefi.contains("UEFI:NTFS"));
    let mbr_uefi = build_sfdisk_script(disk_size, PartitionScheme::Mbr, FileSystem::Ntfs, true);
    assert!(mbr_uefi.contains("type=ef"));

    let sfd = build_sfdisk_script(disk_size, PartitionScheme::SuperFloppyDisk, FileSystem::Fat32, false);
    assert!(sfd.is_empty());
}

#[test]
fn persistence_partition_is_appended_to_gpt_and_mbr_scripts() {
    let size = 32 * 1024 * 1024 * 1024u64;
    let gpt = build_sfdisk_script_for_job(size, PartitionScheme::Gpt, FileSystem::Ntfs, true, 512);
    assert!(gpt.contains("name=\"Persistence\""));
    assert!(gpt.contains("0FC63DAF-8483-4772-8E79-3D69D8477DE4"));
    assert!(gpt.contains("UEFI:NTFS"));

    let mbr = build_sfdisk_script_for_job(size, PartitionScheme::Mbr, FileSystem::Fat32, false, 512);
    assert_eq!(mbr.matches("type=83").count(), 1);
    assert_eq!(persistence_part_number(true), 3);
    assert_eq!(persistence_part_number(false), 2);
    assert_eq!(persistence_label(None), "persistence");
    let mut ubuntu = analyze_entries("ubuntu-24.04.iso", 1, &[]);
    ubuntu.volume_label = Some("UBUNTU 24.04".into());
    assert_eq!(persistence_label(Some(&ubuntu)), "casper-rw");
}

#[test]
fn mkfs_argument_tables_cover_every_filesystem_and_cluster_option() {
    let cases: &[(FileSystem, &str, &[&str])] = &[
        (FileSystem::Fat16, "mkfs.fat", &["-F", "16", "-s", "4", "-n", "L"]),
        (FileSystem::Fat32, "mkfs.fat", &["-F", "32", "-n", "L"]),
        (FileSystem::Ntfs, "mkfs.ntfs", &["-Q", "-F", "-c", "4096", "-L", "L"]),
        (FileSystem::Exfat, "mkfs.exfat", &["-c", "8192", "-L", "L"]),
        (FileSystem::Ext2, "mkfs.ext2", &["-F", "-b", "1024", "-L", "L"]),
        (FileSystem::Ext3, "mkfs.ext3", &["-F", "-L", "L"]),
        (FileSystem::Ext4, "mkfs.ext4", &["-F", "-L", "L"]),
        (FileSystem::Udf, "mkudffs", &["--label", "L"]),
    ];
    for (fs, program, expected) in cases {
        let cluster = match fs {
            FileSystem::Fat16 => ClusterSize::Bytes(2048),
            FileSystem::Fat32 => ClusterSize::Default,
            FileSystem::Ntfs => ClusterSize::Bytes(4096),
            FileSystem::Exfat => ClusterSize::Bytes(8192),
            FileSystem::Ext2 => ClusterSize::Bytes(1024),
            _ => ClusterSize::Default,
        };
        let (prog, args) = format_command_args(*fs, "L", cluster, 512, true);
        assert_eq!(prog, *program, "{fs:?}");
        let actual: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
        assert_eq!(actual, *expected, "{fs:?}");

        // Non-quick NTFS drops -Q.
        if *fs == FileSystem::Ntfs {
            let (_, args) = format_command_args(*fs, "L", cluster, 512, false);
            assert!(!args.contains(&"-Q".to_string()));
        }
    }
}

#[test]
fn write_plans_cover_all_layout_combinations() {
    let disk_size = 32 * 1024 * 1024 * 1024u64;
    let iso = PathBuf::from("/tmp/mock.iso");
    let fss = [
        FileSystem::Fat16, FileSystem::Fat32, FileSystem::Ntfs, FileSystem::Udf,
        FileSystem::Exfat, FileSystem::Ext2, FileSystem::Ext3, FileSystem::Ext4,
    ];
    for scheme in [PartitionScheme::Gpt, PartitionScheme::Mbr] {
        for fs in fss {
            for uefi in [false, true] {
                let opts = write_options(&iso, fake_device("/dev/sdb", false), scheme, fs, uefi, WriteMode::IsoImage, 0);
                let plan = build_write_plan(&opts, None);
                assert!(plan.iter().any(|s| s.title == "Create partition table"));
                assert!(plan.iter().any(|s| s.title == "Format main partition"));
                assert!(plan.iter().any(|s| s.title == "Extract ISO contents"));
                assert!(plan.iter().any(|s| s.title == "Sync and unmount"));
                assert_eq!(plan.iter().any(|s| s.title == "Write UEFI:NTFS boot partition"), uefi);
                let step = plan.iter().find(|s| s.title == "Format main partition").unwrap();
                assert!(step.detail.contains(fs.display_name(disk_size)));
                assert!(step.detail.contains(&partition_path("/dev/sdb", 1)));
                assert!(step.detail.contains("4 KB"));
                assert!(step.detail.contains(&sanitize_volume_label("RUFIX_WIN", fs)));
            }
        }
    }
}

#[test]
fn write_plan_includes_persistence_wue_autorun_and_super_floppy() {
    let iso = PathBuf::from("/tmp/mock.iso");
    let mut opts = write_options(&iso, fake_device("/dev/sdb", false), PartitionScheme::Gpt, FileSystem::Fat32, false, WriteMode::IsoImage, 1024);
    opts.wue = Some(WindowsUserExperience {
        bypass_online_account: true,
        ..Default::default()
    });
    opts.advanced_format.check_bad_blocks = true;
    let plan = build_write_plan(&opts, None);
    assert!(plan.iter().any(|s| s.title == "Check bad blocks"));
    assert!(plan.iter().any(|s| s.title == "Create persistence partition"));
    assert!(plan.iter().any(|s| s.detail.contains(unattend_xml_relpath(opts.wue.as_ref().unwrap()))));
    assert!(plan.iter().any(|s| s.title == "Write extended label"));

    let sfd = write_options(&iso, fake_device("/dev/sdb", false), PartitionScheme::SuperFloppyDisk, FileSystem::Fat32, false, WriteMode::IsoImage, 0);
    let plan = build_write_plan(&sfd, None);
    assert_eq!(plan.iter().filter(|s| s.title == "Create partition table").count(), 0);
    assert!(plan.iter().any(|s| s.title == "Format super floppy (no partition table)"));
}

#[test]
fn dd_mode_plan_is_a_single_raw_stream_step() {
    let opts = write_options(
        Path::new("/tmp/raw.img"),
        fake_device("/dev/sdb", false),
        PartitionScheme::Gpt,
        FileSystem::Fat32,
        false,
        WriteMode::DdImage,
        0,
    );
    assert!(opts.is_dd());
    let plan = build_write_plan(&opts, None);
    assert_eq!(plan.len(), 1);
    assert_eq!(plan[0].title, "Stream raw image (DD mode)");
    assert!(plan[0].detail.contains("/tmp/raw.img"));
    assert!(plan[0].detail.contains("/dev/sdb"));
}

#[test]
fn format_plans_cover_every_filesystem_and_non_quick_mode() {
    for fs in [
        FileSystem::Fat16, FileSystem::Fat32, FileSystem::Ntfs, FileSystem::Udf,
        FileSystem::Exfat, FileSystem::Ext2, FileSystem::Ext3, FileSystem::Ext4,
    ] {
        let opts = format_options(fake_device("/dev/sdb", false), PartitionScheme::Gpt, fs, ClusterSize::Default, true);
        let plan = build_format_plan(&opts);
        assert!(plan.iter().any(|s| s.title == "Format main partition"));
        assert!(plan.iter().any(|s| s.title.contains("Wipe stale signatures")));
        assert!(plan.iter().any(|s| s.title == "Create partition table"));
        assert!(plan.iter().any(|s| s.title == "Write extended label"));
        let step = plan.iter().find(|s| s.title == "Format main partition").unwrap();
        assert!(step.detail.contains(&sanitize_volume_label(&opts.label, fs)));
        format_drive_only(&opts).unwrap(); // dry run never touches the disk
    }

    let nonquick = format_options(fake_device("/dev/sdb", false), PartitionScheme::Mbr, FileSystem::Ntfs, ClusterSize::Default, false);
    assert!(build_format_plan(&nonquick).iter().any(|s| s.title == "Zero-fill target (non-quick format)"));
}

#[test]
fn execute_write_and_format_drive_only_refuse_system_mounts() {
    let iso = PathBuf::from("/tmp/never-read.iso");
    let write_opts = write_options(&iso, fake_device("/dev/sda", true), PartitionScheme::Gpt, FileSystem::Fat32, false, WriteMode::IsoImage, 0);
    let err = execute_write(&write_opts, None).unwrap_err();
    assert!(err.to_string().contains("REFUSED"), "{err}");

    let format_opts = FormatOnlyOptions {
        device: fake_device("/dev/sda", true),
        scheme: PartitionScheme::Mbr,
        filesystem: FileSystem::Ext4,
        cluster_size: ClusterSize::Default,
        label: "RUFIX".into(),
        use_uefi_ntfs: false,
        uefi_ntfs_img: None,
        advanced_format: AdvancedFormatOptions::default(),
        boot: None,
        dry_run: false,
    };
    let err = format_drive_only(&format_opts).unwrap_err();
    assert!(err.to_string().contains("REFUSED"), "{err}");
}

#[test]
fn lsblk_parser_applies_usb_hard_drive_toggle_and_sector_size() {
    let sample = r#"{
        "blockdevices": [
            {"name":"nvme0n1","path":"/dev/nvme0n1","type":"disk","size":512110190592,
             "tran":"nvme","rm":false,"phy-sec":512,"log-sec":512,"mountpoints":[null],
             "children":[{"name":"nvme0n1p1","path":"/dev/nvme0n1p1","size":536870912,"mountpoints":["/"]}]},
            {"name":"sdb","path":"/dev/sdb","type":"disk","size":31000000000,"tran":"usb","rm":true,
             "phy-sec":4096,"log-sec":512,"label":"ULTRA","mountpoints":[null]},
            {"name":"sdc","path":"/dev/sdc","type":"disk","size":2000000000000,"tran":"usb","rm":false,
             "phy-sec":512,"log-sec":512,"mountpoints":[null]}
        ]
    }"#;
    let default = parse_lsblk_json(sample, false, false).unwrap();
    assert_eq!(default.len(), 1);
    assert_eq!(default[0].sector_size, 4096);
    assert_eq!(default[0].label.as_deref(), Some("ULTRA"));
    let usb_hdd = parse_lsblk_json(sample, true, false).unwrap();
    assert_eq!(usb_hdd.len(), 2);
    let all = parse_lsblk_json(sample, false, true).unwrap();
    assert_eq!(all.len(), 3);
    assert!(all[0].has_system_mount);
}

#[test]
fn wait_for_partition_node_polls_until_node_exists() {
    let dir = TempDir::new("partnode");
    let part = dir.path.join("mockdisk1");
    std::fs::write(&part, b"").unwrap();
    wait_for_partition_node(part.to_str().unwrap(), Duration::from_secs(2)).unwrap();
    let missing = dir.path.join("mockdisk9");
    assert!(wait_for_partition_node(missing.to_str().unwrap(), Duration::from_millis(150)).is_err());
}

#[test]
fn boot_selection_is_respected_in_recommended_layout() {
    assert_eq!(BootSelection::UefiNtfs.display_name(), "UEFI:NTFS");
    assert_eq!(WriteMode::DdImage.display_name(), "Write in DD Image mode");
    assert_eq!(ImageOption::WindowsToGo.display_name(), "Windows To Go");
}

// ---------------------------------------------------------------------------
// install.wim splitting for FAT32 targets
// ---------------------------------------------------------------------------

fn oversized_windows_report(install_path: &str) -> IsoReport {
    let entries = vec![
        ArchiveEntry { path: "efi/boot/bootx64.efi".into(), size: 1_500_000 },
        ArchiveEntry { path: "bootmgr".into(), size: 400_000 },
        ArchiveEntry { path: "sources/boot.wim".into(), size: 600_000_000 },
        ArchiveEntry { path: install_path.into(), size: 5_400_000_000 },
    ];
    analyze_entries("mock.iso", 6_000_000_000, &entries)
}

fn have_wimlib() -> bool {
    Command::new(find_binary("wimlib-imagex"))
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

/// Deterministic, incompressible bytes so the WIM really has to be split.
fn noise(len: usize, seed: u64) -> Vec<u8> {
    let mut x = seed | 1;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 24) as u8
        })
        .collect()
}

#[test]
fn oversized_install_wim_is_splittable_but_esd_and_other_files_are_not() {
    assert!(oversized_windows_report("sources/install.wim").fat32_needs_wim_split());
    assert!(!oversized_windows_report("sources/install.esd").fat32_needs_wim_split());

    let mut other = oversized_windows_report("sources/install.wim");
    other.largest_file_path = Some("sources/huge.bin".into());
    assert!(!other.fat32_needs_wim_split());

    let small = analyze_entries(
        "small.iso",
        3_000_000_000,
        &[ArchiveEntry { path: "sources/install.wim".into(), size: 2_000_000_000 }],
    );
    assert!(!small.fat32_needs_wim_split());
}

#[test]
fn fat32_write_plan_splits_oversized_install_wim() {
    let report = oversized_windows_report("sources/install.wim");
    let iso = PathBuf::from("/tmp/Win11.iso");
    let opts = write_options(&iso, fake_device("/dev/sdb", false), PartitionScheme::Gpt, FileSystem::Fat32, false, WriteMode::IsoImage, 0);

    assert_eq!(wim_split_source(&opts, Some(&report)), Some("sources/install.wim"));
    let plan = build_write_plan(&opts, Some(&report));
    let extract = plan.iter().find(|s| s.title == "Extract ISO contents").unwrap();
    if have_wimlib() {
        assert!(extract.detail.contains("excluding sources/install.wim"), "{}", extract.detail);
        check_large_files(&opts, Some(&report)).unwrap();
    } else {
        assert!(extract.detail.contains("ERROR") && extract.detail.contains("wimlib-imagex"), "{}", extract.detail);
        assert!(check_large_files(&opts, Some(&report)).is_err());
    }
    let split_idx = plan.iter().position(|s| s.title == "Split install.wim for FAT32").expect("split step");
    let extract_idx = plan.iter().position(|s| s.title == "Extract ISO contents").unwrap();
    assert_eq!(split_idx, extract_idx + 1);
    assert!(plan[split_idx].detail.contains("sources/install.swm"));

    // NTFS and DD writes never split.
    let ntfs = write_options(&iso, fake_device("/dev/sdb", false), PartitionScheme::Gpt, FileSystem::Ntfs, true, WriteMode::IsoImage, 0);
    assert_eq!(wim_split_source(&ntfs, Some(&report)), None);
    check_large_files(&ntfs, Some(&report)).unwrap();
    assert!(!build_write_plan(&ntfs, Some(&report)).iter().any(|s| s.title.contains("Split")));
    let dd = write_options(&iso, fake_device("/dev/sdb", false), PartitionScheme::Gpt, FileSystem::Fat32, false, WriteMode::DdImage, 0);
    assert_eq!(wim_split_source(&dd, Some(&report)), None);
    check_large_files(&dd, Some(&report)).unwrap();
}

#[test]
fn fat32_write_with_unsplittable_large_file_is_refused_before_writing() {
    let report = oversized_windows_report("sources/install.esd");
    let iso = PathBuf::from("/tmp/Win11.iso");
    let mut opts = write_options(&iso, fake_device("/dev/sdb", false), PartitionScheme::Gpt, FileSystem::Fat32, false, WriteMode::IsoImage, 0);
    opts.dry_run = true;

    assert_eq!(wim_split_source(&opts, Some(&report)), None);
    let err = check_large_files(&opts, Some(&report)).unwrap_err().to_string();
    assert!(err.contains("sources/install.esd") && err.contains("Choose NTFS"), "{err}");
    let plan = build_write_plan(&opts, Some(&report));
    let extract = plan.iter().find(|s| s.title == "Extract ISO contents").unwrap();
    assert!(extract.detail.contains("ERROR"), "{}", extract.detail);
}

#[test]
fn iso_extraction_can_leave_out_install_wim() {
    let dir = TempDir::new("exclude");
    let (iso, _) = make_mock_windows_iso(&dir.path);
    let out = dir.path.join("out");
    std::fs::create_dir_all(&out).unwrap();
    extract_iso_with_progress(&iso, &out, Some("sources/install.wim"), &mut |_| {}).unwrap();
    assert!(out.join("sources/boot.wim").exists());
    assert!(out.join("payload_alpha.bin").exists());
    assert!(!out.join("sources/install.wim").exists());
}

#[test]
fn split_wim_produces_parts_that_verify() {
    if !have_wimlib() {
        eprintln!("skipping: wimlib-imagex not installed");
        return;
    }
    let dir = TempDir::new("wimsplit");
    let src = dir.path.join("tree");
    std::fs::create_dir_all(&src).unwrap();
    for i in 0..12u64 {
        std::fs::write(src.join(format!("f{i}.bin")), noise(256 * 1024, i + 1)).unwrap();
    }
    let wim = dir.path.join("install.wim");
    let status = Command::new(find_binary("wimlib-imagex"))
        .arg("capture")
        .arg(&src)
        .arg(&wim)
        .stdout(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(status.success());

    let dest = dir.path.join("usb/sources");
    let mut fractions = Vec::new();
    split_wim_with_progress(&wim, &dest, 1, &mut |event| {
        if let WriteProgress::Progress { fraction, .. } = event {
            fractions.push(fraction);
        }
    })
    .unwrap();

    let mut parts: Vec<_> = std::fs::read_dir(&dest)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    parts.sort();
    assert!(parts.contains(&"install.swm".to_string()), "{parts:?}");
    assert!(parts.contains(&"install2.swm".to_string()), "{parts:?}");
    assert!(parts.iter().all(|p| p.starts_with("install") && p.ends_with(".swm")), "{parts:?}");
    for part in &parts {
        // 1 MiB parts, plus room for one 256 KiB resource and WIM headers.
        let len = std::fs::metadata(dest.join(part)).unwrap().len();
        assert!(len < 1024 * 1024 + 300 * 1024, "{part} is {len} bytes");
    }
    assert!(fractions.windows(2).all(|w| w[0] <= w[1]));
    assert_eq!(fractions.last().copied(), Some(1.0));

    let verify = Command::new(find_binary("wimlib-imagex"))
        .arg("verify")
        .arg(dest.join("install.swm"))
        .arg(format!("--ref={}/install*.swm", dest.display()))
        .output()
        .unwrap();
    assert!(verify.status.success(), "{}", String::from_utf8_lossy(&verify.stderr));
}

#[test]
fn uefi_ntfs_plan_builds_the_partition_when_no_image_is_given() {
    let mut opts = write_options(
        Path::new("/nonexistent/x.iso"),
        fake_device("/dev/sdz", false),
        PartitionScheme::Gpt,
        FileSystem::Ntfs,
        true,
        WriteMode::IsoImage,
        0,
    );
    opts.uefi_ntfs_img = None;
    let plan = build_write_plan(&opts, None);
    let step = plan.iter().find(|s| s.title == "Write UEFI:NTFS boot partition").unwrap();
    assert!(step.detail.contains(&rufix::uefi_ntfs::payload_description()), "{}", step.detail);
    assert!(!step.detail.contains("provide"), "{}", step.detail);
}

// ---------------------------------------------------------------------------
// Legacy BIOS boot code
// ---------------------------------------------------------------------------

fn bios_step(opts: &WriteOptions, report: &IsoReport) -> Option<String> {
    build_write_plan(opts, Some(report))
        .into_iter()
        .find(|s| s.title == "Write BIOS boot code")
        .map(|s| s.detail)
}

#[test]
fn mbr_windows_plans_show_bios_boot_code() {
    let report = oversized_windows_report("sources/install.wim");
    let iso = Path::new("/tmp/mock.iso");
    let dev = || fake_device("/dev/sdz", false);
    let opts = |scheme, fs, target, mode| {
        let mut o = write_options(iso, dev(), scheme, fs, false, mode, 0);
        o.target = target;
        o
    };
    use FileSystem::*;
    use PartitionScheme::*;
    use TargetSystem::*;

    let ntfs = bios_step(&opts(Mbr, Ntfs, BiosOrUefiCsm, WriteMode::IsoImage), &report).expect("MBR/NTFS step");
    if rufix::bios_boot::ms_sys_available() {
        assert!(ntfs.contains("NTFS NT6 boot record") && ntfs.contains("/dev/sdz1"), "{ntfs}");
    } else {
        assert!(ntfs.starts_with("ERROR:") && ntfs.contains("ms-sys"), "{ntfs}");
    }
    let exfat_bios = bios_step(&opts(Mbr, Exfat, BiosOrUefiCsm, WriteMode::IsoImage), &report).unwrap();
    assert!(exfat_bios.starts_with("ERROR:"), "{exfat_bios}");
    let exfat_dual = bios_step(&opts(Mbr, Exfat, BiosOrUefi, WriteMode::IsoImage), &report).unwrap();
    assert!(exfat_dual.contains("UEFI only"), "{exfat_dual}");

    assert!(bios_step(&opts(Gpt, Ntfs, BiosOrUefiCsm, WriteMode::IsoImage), &report).is_none());
    assert!(bios_step(&opts(Mbr, Ntfs, BiosOrUefiCsm, WriteMode::DdImage), &report).is_none());
    assert!(bios_step(&opts(Mbr, Exfat, UefiNonCsm, WriteMode::IsoImage), &report).is_none());
}
