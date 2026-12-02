//! Real-USB hardware tests.
//!
//! These tests are `#[ignore]`d by default and additionally gated on the
//! `RUFIX_TEST_USB_DEVICE` environment variable, e.g.:
//!
//! ```text
//! sudo RUFIX_TEST_USB_DEVICE=/dev/sdb cargo test --test usb_hardware_tests -- --ignored
//! ```
//!
//! A single global mutex serialises every test in this file, so the default
//! parallel test runner is safe: no two tests ever touch the drive at once.
//! Every test starts by (re)formatting or raw-writing the drive, so the suite
//! is order independent; `z_cleanup_usb_fat32` leaves a clean FAT32 drive.

use rufix::devices::{list_devices, BlockDevice};
use rufix::iso::{PartitionScheme, TargetFilesystem};
use rufix::profile::RufixProfile;
use rufix::verify::{
    verify_partition_fs, verify_raw_prefix_sha256, verify_unattend_file,
    write_and_verify_payload,
};
use rufix::writer::{
    execute_write, find_binary, format_drive_only, partition_path, FormatOnlyOptions, WriteOptions,
};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

static USB_LOCK: Mutex<()> = Mutex::new(());
static TEMP_COUNTER: AtomicUsize = AtomicUsize::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "rufix-hw-{}-{}-{}",
            tag,
            std::process::id(),
            TEMP_COUNTER.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&path).expect("create hardware test temp dir");
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn lock_usb() -> std::sync::MutexGuard<'static, ()> {
    USB_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Locate the user-provided test device through the same discovery path the
/// application uses, and refuse anything that is not clearly a removable USB
/// stick with no system mounts. Returns `None` when the gate is unset.
fn hardware_device() -> Option<BlockDevice> {
    let requested = match std::env::var("RUFIX_TEST_USB_DEVICE") {
        Ok(value) if !value.trim().is_empty() => value.trim().to_string(),
        _ => {
            eprintln!(
                "skipping hardware test: set RUFIX_TEST_USB_DEVICE=/dev/sdX to run it"
            );
            return None;
        }
    };

    let devices = list_devices(true).expect("list_devices(true) failed");
    let device = devices
        .into_iter()
        .find(|d| d.path == requested || d.name == requested)
        .unwrap_or_else(|| panic!("RUFIX_TEST_USB_DEVICE={requested} was not found by lsblk"));

    assert!(
        device.transport == "usb" || device.removable,
        "REFUSED to test {}: not USB and not removable (transport={}, removable={})",
        device.path,
        device.transport,
        device.removable
    );
    assert!(
        !device.has_system_mount,
        "REFUSED to test {}: it contains a mounted system filesystem",
        device.path
    );
    assert!(!device.read_only, "REFUSED to test {}: device is read-only", device.path);
    Some(device)
}

fn sha256_hex(data: &[u8]) -> String {
    let digest = Sha256::digest(data);
    digest.iter().map(|b| format!("{:02x}", b)).collect()
}

fn run(program: &str, args: &[&str]) {
    let status = Command::new(find_binary(program))
        .args(args)
        .status()
        .unwrap_or_else(|e| panic!("failed to run {program}: {e}"));
    assert!(status.success(), "`{program} {}` failed", args.join(" "));
}

fn format_usb(
    device: &BlockDevice,
    scheme: PartitionScheme,
    fs: TargetFilesystem,
    label: &str,
    uefi_img: Option<PathBuf>,
) {
    let opts = FormatOnlyOptions {
        device: device.clone(),
        scheme,
        filesystem: fs,
        label: label.to_string(),
        use_uefi_ntfs: uefi_img.is_some(),
        uefi_ntfs_img: uefi_img,
        dry_run: false,
    };
    format_drive_only(&opts).expect("format_drive_only failed");
}

fn check_fs(part: &str, fs: TargetFilesystem) {
    let res = verify_partition_fs(part, fs).expect("verify_partition_fs failed");
    assert!(
        res.passed,
        "{} check failed on {} (exit {}):\n{}",
        res.tool, part, res.exit_code, res.output
    );
}

fn mount_partition(part: &str, fs: TargetFilesystem) -> PathBuf {
    let mount_dir = std::env::temp_dir().join(format!(
        "rufix-hw-mnt-{}-{}",
        std::process::id(),
        TEMP_COUNTER.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&mount_dir).expect("create mount point");

    let mountpoint = mount_dir.to_string_lossy().to_string();
    let status = Command::new(find_binary("mount"))
        .args([part, &mountpoint])
        .status()
        .expect("failed to run mount");
    if !status.success() && fs == TargetFilesystem::Ntfs {
        let fallback = Command::new(find_binary("ntfs-3g"))
            .args([part, &mountpoint])
            .status()
            .expect("failed to run ntfs-3g");
        assert!(fallback.success(), "mount and ntfs-3g both failed for {part}");
    } else {
        assert!(status.success(), "mount failed for {part}");
    }
    mount_dir
}

fn unmount(mount_dir: &Path) {
    let _ = Command::new(find_binary("umount")).arg(mount_dir).status();
    let _ = std::fs::remove_dir(mount_dir);
}

/// Build a structurally complete mock-Windows ISO with deterministic payloads.
/// Returns (temp dir kept alive, ISO path, [(relative path, sha256)]).
fn make_mock_iso() -> (TempDir, PathBuf, Vec<(String, String)>) {
    let dir = TempDir::new("iso");
    let stage = dir.path.join("stage");
    std::fs::create_dir_all(stage.join("efi/boot")).unwrap();
    std::fs::create_dir_all(stage.join("sources")).unwrap();
    std::fs::create_dir_all(stage.join("verify")).unwrap();

    std::fs::write(stage.join("efi/boot/bootx64.efi"), b"MOCK EFI BOOTLOADER").unwrap();
    std::fs::write(stage.join("bootmgr"), b"MOCK BOOTMGR").unwrap();
    std::fs::write(stage.join("sources/boot.wim"), vec![0x42u8; 64 * 1024]).unwrap();
    std::fs::write(stage.join("sources/install.wim"), vec![0x43u8; 128 * 1024]).unwrap();

    let mut payloads = Vec::new();
    let files = vec![
        (
            "verify/payload_0.bin".to_string(),
            (0..1024 * 1024).map(|i| (i % 251) as u8).collect::<Vec<u8>>(),
        ),
        (
            "verify/payload_1.bin".to_string(),
            (0..256 * 1024).map(|i| (i % 253) as u8).collect::<Vec<u8>>(),
        ),
        (
            "verify/readme.txt".to_string(),
            b"Rufix hardware verification payload\n".to_vec(),
        ),
    ];
    for (rel, data) in files {
        std::fs::write(stage.join(&rel), &data).unwrap();
        payloads.push((rel, sha256_hex(&data)));
    }

    let iso = dir.path.join("mock-windows.iso");
    run(
        "mkisofs",
        &[
            "-quiet",
            "-R",
            "-J",
            "-o",
            iso.to_str().unwrap(),
            stage.to_str().unwrap(),
        ],
    );
    assert!(iso.exists());
    (dir, iso, payloads)
}

fn write_iso_usb(
    device: &BlockDevice,
    iso: &Path,
    scheme: PartitionScheme,
    fs: TargetFilesystem,
    uefi_img: Option<PathBuf>,
    profile: RufixProfile,
) {
    let opts = WriteOptions {
        iso_path: iso.to_path_buf(),
        device: device.clone(),
        scheme,
        filesystem: fs,
        label: "RUFIX_WIN".into(),
        use_uefi_ntfs: uefi_img.is_some(),
        uefi_ntfs_img: uefi_img,
        dd_mode: false,
        profile: Some(profile),
        drivers_dir: None,
        dry_run: false,
    };
    execute_write(&opts, None).expect("execute_write failed");
}

fn verify_payloads(mount_dir: &Path, payloads: &[(String, String)]) {
    for (rel, expected_hash) in payloads {
        let path = mount_dir.join(rel);
        let data = std::fs::read(&path)
            .unwrap_or_else(|e| panic!("missing extracted payload {}: {e}", path.display()));
        assert_eq!(
            sha256_hex(&data),
            *expected_hash,
            "SHA-256 mismatch for {}",
            path.display()
        );
    }
}

/// Create a fresh 1 MiB FAT12 image from scratch (no external binary assets).
fn make_uefi_ntfs_img(dir: &Path) -> PathBuf {
    let img = dir.join("uefi-ntfs.img");
    run(
        "dd",
        &[
            "if=/dev/zero",
            &format!("of={}", img.display()),
            "bs=1M",
            "count=1",
            "status=none",
        ],
    );
    run("mkfs.fat", &["-F", "12", "-n", "UEFI", img.to_str().unwrap()]);
    img
}

#[test]
#[ignore = "requires RUFIX_TEST_USB_DEVICE pointing at a removable USB stick"]
fn a_gpt_fat32_format_and_iso_write() {
    let _guard = lock_usb();
    let Some(device) = hardware_device() else { return };

    format_usb(&device, PartitionScheme::Gpt, TargetFilesystem::Fat32, "RUFIX", None);
    let part1 = partition_path(&device.path, 1);
    check_fs(&part1, TargetFilesystem::Fat32);

    let (_iso_dir, iso, payloads) = make_mock_iso();
    let profile = RufixProfile::preset("clean-private").unwrap();
    write_iso_usb(
        &device,
        &iso,
        PartitionScheme::Gpt,
        TargetFilesystem::Fat32,
        None,
        profile.clone(),
    );

    let mount_dir = mount_partition(&part1, TargetFilesystem::Fat32);
    verify_payloads(&mount_dir, &payloads);
    assert!(
        verify_unattend_file(&mount_dir, profile.xml_filename()).unwrap(),
        "generated unattend answer file missing or invalid"
    );
    unmount(&mount_dir);
}

#[test]
#[ignore = "requires RUFIX_TEST_USB_DEVICE pointing at a removable USB stick"]
fn b_gpt_ntfs_uefi_ntfs_and_iso_write() {
    let _guard = lock_usb();
    let Some(device) = hardware_device() else { return };
    let temp = TempDir::new("uefi-img");
    let uefi_img = make_uefi_ntfs_img(&temp.path);

    format_usb(
        &device,
        PartitionScheme::Gpt,
        TargetFilesystem::Ntfs,
        "RUFIX_WIN",
        Some(uefi_img.clone()),
    );
    let part1 = partition_path(&device.path, 1);
    let part2 = partition_path(&device.path, 2);
    check_fs(&part1, TargetFilesystem::Ntfs);
    assert!(Path::new(&part2).exists(), "UEFI:NTFS partition 2 is missing");

    let (_iso_dir, iso, payloads) = make_mock_iso();
    let profile = RufixProfile::preset("clean-private").unwrap();
    write_iso_usb(
        &device,
        &iso,
        PartitionScheme::Gpt,
        TargetFilesystem::Ntfs,
        Some(uefi_img),
        profile.clone(),
    );

    assert!(Path::new(&part2).exists(), "UEFI:NTFS partition 2 vanished after write");
    let mount_dir = mount_partition(&part1, TargetFilesystem::Ntfs);
    verify_payloads(&mount_dir, &payloads);
    assert!(verify_unattend_file(&mount_dir, profile.xml_filename()).unwrap());
    unmount(&mount_dir);
}

#[test]
#[ignore = "requires RUFIX_TEST_USB_DEVICE pointing at a removable USB stick"]
fn c_mbr_exfat_format_and_iso_write() {
    let _guard = lock_usb();
    let Some(device) = hardware_device() else { return };

    format_usb(&device, PartitionScheme::Mbr, TargetFilesystem::Exfat, "RUFIX", None);
    let part1 = partition_path(&device.path, 1);
    check_fs(&part1, TargetFilesystem::Exfat);

    let (_iso_dir, iso, payloads) = make_mock_iso();
    write_iso_usb(
        &device,
        &iso,
        PartitionScheme::Mbr,
        TargetFilesystem::Exfat,
        None,
        RufixProfile::preset("just-works").unwrap(),
    );

    let mount_dir = mount_partition(&part1, TargetFilesystem::Exfat);
    verify_payloads(&mount_dir, &payloads);
    unmount(&mount_dir);
}

#[test]
#[ignore = "requires RUFIX_TEST_USB_DEVICE pointing at a removable USB stick"]
fn d_gpt_ext4_format_and_payload_write_verify() {
    let _guard = lock_usb();
    let Some(device) = hardware_device() else { return };

    format_usb(&device, PartitionScheme::Gpt, TargetFilesystem::Ext4, "RUFIX_LINUX", None);
    let part1 = partition_path(&device.path, 1);
    check_fs(&part1, TargetFilesystem::Ext4);

    let mount_dir = mount_partition(&part1, TargetFilesystem::Ext4);
    let result = write_and_verify_payload(&mount_dir, 8).expect("write_and_verify_payload failed");
    assert!(result.all_matched, "payload mismatch: {:?}", result.details);
    assert_eq!(result.files_checked, 8);
    assert_eq!(result.total_bytes, 8 * 1024 * 1024);
    assert!(!mount_dir.join(".rufix_verify").exists(), "test payload was not cleaned up");
    unmount(&mount_dir);
}

#[test]
#[ignore = "requires RUFIX_TEST_USB_DEVICE pointing at a removable USB stick"]
fn e_dd_raw_image_write_and_bit_exact_verification() {
    let _guard = lock_usb();
    let Some(device) = hardware_device() else { return };
    let temp = TempDir::new("raw");
    let image = temp.path.join("raw-16MiB.img");

    // 16 MiB deterministic image, generated entirely in this test.
    let mut file = File::create(&image).unwrap();
    let chunk: Vec<u8> = (0..64 * 1024).map(|i| ((i * 7) % 251) as u8).collect();
    for _ in 0..256 {
        file.write_all(&chunk).unwrap();
    }
    file.sync_all().unwrap();
    let image_len = std::fs::metadata(&image).unwrap().len();
    assert_eq!(image_len, 16 * 1024 * 1024);

    let expected = rufix::iso::compute_sha256(&image).expect("compute_sha256 failed");

    let opts = WriteOptions {
        iso_path: image.clone(),
        device: device.clone(),
        scheme: PartitionScheme::Gpt,
        filesystem: TargetFilesystem::Fat32,
        label: "RUFIX_DD".into(),
        use_uefi_ntfs: false,
        uefi_ntfs_img: None,
        dd_mode: true,
        profile: None,
        drivers_dir: None,
        dry_run: false,
    };
    execute_write(&opts, None).expect("DD-mode execute_write failed");

    assert!(
        verify_raw_prefix_sha256(&device.path, image_len, &expected).unwrap(),
        "raw image prefix does not match the source SHA-256"
    );
    assert!(
        !verify_raw_prefix_sha256(&device.path, image_len, &"00".repeat(32)).unwrap(),
        "wrong SHA-256 unexpectedly matched"
    );
}

#[test]
#[ignore = "requires RUFIX_TEST_USB_DEVICE pointing at a removable USB stick"]
fn z_cleanup_usb_fat32() {
    let _guard = lock_usb();
    let Some(device) = hardware_device() else { return };

    // Best-effort unmount of any partition left mounted by an earlier test.
    for part in &device.partitions {
        for mp in &part.mountpoints {
            let _ = Command::new(find_binary("umount")).arg(mp).status();
        }
    }

    format_usb(&device, PartitionScheme::Gpt, TargetFilesystem::Fat32, "RUFIX", None);
    let part1 = partition_path(&device.path, 1);
    check_fs(&part1, TargetFilesystem::Fat32);

    let mounts = std::fs::read_to_string("/proc/mounts").unwrap_or_default();
    assert!(
        !mounts.lines().any(|line| line.split_whitespace().next() == Some(part1.as_str())),
        "{part1} is still mounted after cleanup"
    );
}
