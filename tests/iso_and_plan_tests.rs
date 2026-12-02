use rufix::devices::BlockDevice;
use rufix::iso::{
    compute_sha256, inspect_iso, ArchiveEntry, IsoReport, PartitionScheme, TargetFilesystem,
};
use rufix::writer::{
    build_format_plan, build_sfdisk_script, build_write_plan, execute_write, find_binary,
    format_drive_only, partition_path, sanitize_volume_label, wait_for_partition_node,
    FormatOnlyOptions, WriteOptions,
};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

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
    let digest = Sha256::digest(data);
    digest.iter().map(|b| format!("{:02x}", b)).collect()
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
    for (rel, data) in files {
        let path = stage.join(&rel);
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
        .args(["-quiet", "-R", "-J", "-o"])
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
        read_only: false,
        has_system_mount,
        partitions: Vec::new(),
    }
}

fn write_options(
    iso: &Path,
    device: BlockDevice,
    scheme: PartitionScheme,
    fs: TargetFilesystem,
    uefi_ntfs: bool,
    dd_mode: bool,
) -> WriteOptions {
    WriteOptions {
        iso_path: iso.to_path_buf(),
        device,
        scheme,
        filesystem: fs,
        label: "RUFIX_WIN".into(),
        use_uefi_ntfs: uefi_ntfs,
        uefi_ntfs_img: if uefi_ntfs {
            Some(PathBuf::from("/tmp/rufix-uefi-test.img"))
        } else {
            None
        },
        dd_mode,
        profile: None,
        drivers_dir: None,
        dry_run: false,
    }
}

#[test]
fn mock_windows_iso_is_inspected_and_hashed_correctly() {
    let dir = TempDir::new("inspect");
    let (iso, payloads) = make_mock_windows_iso(&dir.path);

    let report: IsoReport = inspect_iso(&iso, true).unwrap();
    assert!(report.is_windows_iso);
    assert!(report.has_efi_boot);
    assert!(report.has_bios_boot);
    assert!(!report.has_file_over_4gb);
    assert_eq!(report.recommended_scheme, PartitionScheme::Gpt);
    assert_eq!(report.recommended_fs, TargetFilesystem::Fat32);
    assert!(!report.needs_uefi_ntfs);
    assert_eq!(report.install_image_path.as_deref(), Some("sources/install.wim"));
    assert_eq!(report.install_image_size, Some(128 * 1024));
    assert_eq!(report.sha256.as_deref(), Some(compute_sha256(&iso).unwrap().as_str()));

    // Real extraction: every deterministic payload survives the ISO round trip.
    let extract_dir = dir.path.join("extract");
    std::fs::create_dir_all(&extract_dir).unwrap();
    let out_arg = format!("-o{}", extract_dir.display());
    let output = Command::new(find_binary("7z"))
        .args(["x", "-y", &out_arg])
        .arg(&iso)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "7z extraction failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    for (name, expected) in payloads {
        let actual = std::fs::read(extract_dir.join(&name)).unwrap();
        assert_eq!(sha256_hex(&actual), sha256_hex(&expected), "payload {name}");
    }
}

#[test]
fn iso_analysis_detects_oversized_wim_and_recommends_uefi_ntfs() {
    let entries = vec![
        ArchiveEntry {
            path: "efi/boot/bootx64.efi".into(),
            size: 1_500_000,
        },
        ArchiveEntry {
            path: "bootmgr".into(),
            size: 400_000,
        },
        ArchiveEntry {
            path: "sources/boot.wim".into(),
            size: 600_000_000,
        },
        ArchiveEntry {
            path: "sources/install.wim".into(),
            size: 5_400_000_000,
        },
    ];
    let report = rufix::iso::analyze_entries("mock.iso", 6_000_000_000, &entries);
    assert!(report.has_file_over_4gb);
    assert_eq!(report.recommended_fs, TargetFilesystem::Ntfs);
    assert!(report.needs_uefi_ntfs);
    assert_eq!(report.recommended_scheme, PartitionScheme::Gpt);
}

#[test]
fn sfdisk_scripts_and_write_plans_cover_all_layout_combinations() {
    let disk_size = 32 * 1024 * 1024 * 1024u64;
    let iso = PathBuf::from("/tmp/mock.iso");
    let fss = [
        TargetFilesystem::Fat32,
        TargetFilesystem::Ntfs,
        TargetFilesystem::Exfat,
        TargetFilesystem::Ext4,
    ];
    let schemes = [PartitionScheme::Gpt, PartitionScheme::Mbr];

    for scheme in schemes {
        for fs in fss {
            for uefi in [false, true] {
                let script = build_sfdisk_script(disk_size, scheme, fs, uefi);
                match scheme {
                    PartitionScheme::Gpt => {
                        assert!(script.starts_with("label: gpt\n"), "{script}");
                        if fs == TargetFilesystem::Ext4 {
                            assert!(script.contains("0FC63DAF-8483-4772-8E79-3D69D8477DE4"));
                            assert!(!script.contains("EBD0A0A2-B9E5-4433-87C0-68B6B72699C7"));
                        } else {
                            assert!(script.contains("EBD0A0A2-B9E5-4433-87C0-68B6B72699C7"));
                            assert!(!script.contains("0FC63DAF-8483-4772-8E79-3D69D8477DE4"));
                        }
                        assert_eq!(
                            script.contains("C12A7328-F81F-11D2-BA4B-00A0C93EC93B"),
                            uefi
                        );
                    }
                    PartitionScheme::Mbr => {
                        assert!(script.starts_with("label: dos\n"), "{script}");
                        let expected_type = match fs {
                            TargetFilesystem::Fat32 => "type=c",
                            TargetFilesystem::Ntfs | TargetFilesystem::Exfat => "type=7",
                            TargetFilesystem::Ext4 => "type=83",
                        };
                        assert!(script.contains(expected_type), "{script}");
                        assert_eq!(script.contains("type=ef"), uefi);
                    }
                }

                let opts = write_options(
                    &iso,
                    fake_device("/dev/sdb", false),
                    scheme,
                    fs,
                    uefi,
                    false,
                );
                let plan = build_write_plan(&opts, None);
                assert!(plan.iter().any(|s| s.title == "Create partition table"));
                assert!(plan.iter().any(|s| s.title == "Format main partition"));
                assert!(plan.iter().any(|s| s.title == "Extract ISO contents"));
                assert!(plan.iter().any(|s| s.title == "Sync and unmount"));
                assert_eq!(
                    plan.iter().any(|s| s.title == "Write UEFI:NTFS boot partition"),
                    uefi
                );
                let format_step = plan
                    .iter()
                    .find(|s| s.title == "Format main partition")
                    .unwrap();
                assert!(format_step.detail.contains(&format!("{:?}", fs)));
                assert!(format_step.detail.contains(&partition_path("/dev/sdb", 1)));
            }
        }
    }
}

#[test]
fn dd_mode_plan_is_a_single_raw_stream_step() {
    let opts = write_options(
        Path::new("/tmp/raw.img"),
        fake_device("/dev/sdb", false),
        PartitionScheme::Gpt,
        TargetFilesystem::Fat32,
        false,
        true,
    );
    let plan = build_write_plan(&opts, None);
    assert_eq!(plan.len(), 1);
    assert_eq!(plan[0].title, "Stream raw image (DD mode)");
    assert!(plan[0].detail.contains("/tmp/raw.img"));
    assert!(plan[0].detail.contains("/dev/sdb"));
}

#[test]
fn format_plan_and_dry_run_cover_all_filesystems() {
    for fs in [
        TargetFilesystem::Fat32,
        TargetFilesystem::Ntfs,
        TargetFilesystem::Exfat,
        TargetFilesystem::Ext4,
    ] {
        let opts = FormatOnlyOptions {
            device: fake_device("/dev/sdb", false),
            scheme: PartitionScheme::Gpt,
            filesystem: fs,
            label: "Long Label For Sanitizing!!".into(),
            use_uefi_ntfs: false,
            uefi_ntfs_img: None,
            dry_run: true,
        };
        let plan = build_format_plan(&opts);
        assert!(plan.iter().any(|s| s.title == "Format main partition"));
        assert!(plan.iter().any(|s| s.title.contains("Wipe stale signatures")));
        assert!(plan.iter().any(|s| s.title == "Create partition table"));
        let step = plan
            .iter()
            .find(|s| s.title == "Format main partition")
            .unwrap();
        assert!(step.detail.contains(&sanitize_volume_label(&opts.label, fs)));

        // Dry run never touches the disk.
        format_drive_only(&opts).unwrap();
    }
}

#[test]
fn execute_write_and_format_drive_only_refuse_system_mounts() {
    let iso = PathBuf::from("/tmp/never-read.iso");
    let write_opts = write_options(
        &iso,
        fake_device("/dev/sda", true),
        PartitionScheme::Gpt,
        TargetFilesystem::Fat32,
        false,
        false,
    );
    let err = execute_write(&write_opts, None).unwrap_err();
    assert!(err.to_string().contains("REFUSED"), "{err}");

    let format_opts = FormatOnlyOptions {
        device: fake_device("/dev/sda", true),
        scheme: PartitionScheme::Mbr,
        filesystem: TargetFilesystem::Ext4,
        label: "RUFIX".into(),
        use_uefi_ntfs: false,
        uefi_ntfs_img: None,
        dry_run: false,
    };
    let err = format_drive_only(&format_opts).unwrap_err();
    assert!(err.to_string().contains("REFUSED"), "{err}");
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
