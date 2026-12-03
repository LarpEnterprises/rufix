//! "Virtual USB" tests: real, destructive writes against a loop device whose
//! backing file lives in RAM (tmpfs, `/dev/shm` by default). They exercise
//! partitioning, mkfs, mounting, extraction, WIM splitting and verification
//! exactly like a real stick, minus USB detection and flash-media quirks, with
//! no wear on physical hardware.
//!
//! Needs root (loop devices + mount), so every test is `#[ignore]`d. Run them
//! with the helper, which builds as your user and runs only the test binary
//! under sudo:
//!
//! ```text
//! ./scripts/ramdisk-tests.sh
//! ```
//!
//! `RUFIX_RAMDISK_DIR` overrides the backing directory; it must be tmpfs.

use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use rufix::devices::BlockDevice;
use rufix::iso::{inspect_iso, IsoReport};
use rufix::options::{
    AdvancedDriveProperties, AdvancedFormatOptions, ClusterSize, FileSystem, ImageOption,
    PartitionScheme, TargetSystem, WriteMode, GIB, MIB,
};
use rufix::verify::verify_partition_fs;
use rufix::writer::{
    execute_write, find_binary, format_drive_only, mount_fs_type, partition_path, FormatOnlyOptions,
    WriteOptions,
};
use sha2::{Digest, Sha256};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

// ---------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------

fn is_root() -> bool {
    Command::new("id")
        .arg("-u")
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim() == "0")
        .unwrap_or(false)
}

/// Skip (with a note) unless running as root.
macro_rules! require_root {
    () => {
        if !is_root() {
            eprintln!("skipping: RAM-disk tests need root; run ./scripts/ramdisk-tests.sh");
            return;
        }
    };
}

fn run(program: &str, args: &[&str]) -> String {
    let out = Command::new(find_binary(program))
        .args(args)
        .output()
        .unwrap_or_else(|e| panic!("failed to run {program}: {e}"));
    assert!(
        out.status.success(),
        "`{program} {}` failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn ram_dir() -> PathBuf {
    let base = PathBuf::from(
        std::env::var("RUFIX_RAMDISK_DIR").unwrap_or_else(|_| "/dev/shm".into()),
    );
    let fs_type = run("stat", &["-f", "-c", "%T", base.to_str().unwrap()]);
    assert_eq!(
        fs_type.trim(),
        "tmpfs",
        "{} is not tmpfs; RAM-disk tests refuse to write to persistent storage",
        base.display()
    );
    let dir = base.join(format!(
        "rufix-ramdisk-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Scratch directory in RAM, removed on drop.
struct RamDir {
    path: PathBuf,
}
impl RamDir {
    fn new() -> Self {
        Self { path: ram_dir() }
    }
}
impl Drop for RamDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// A sparse tmpfs file attached as a partition-scanning loop device. Only
/// blocks that are actually written consume RAM. Detached and deleted on drop,
/// even when the test panics.
struct RamDisk {
    dir: RamDir,
    backing: PathBuf,
    dev: String,
    size: u64,
}

impl RamDisk {
    fn new(size: u64) -> Self {
        let dir = RamDir::new();
        let backing = dir.path.join("usb.img");
        std::fs::File::create(&backing)
            .unwrap()
            .set_len(size)
            .unwrap();
        let dev = run(
            "losetup",
            &["--find", "--show", "--partscan", backing.to_str().unwrap()],
        )
        .trim()
        .to_string();

        // Safety: only ever touch the loop device we just attached to our file.
        assert!(dev.starts_with("/dev/loop"), "unexpected device {dev}");
        let back = run("losetup", &["--noheadings", "--output", "BACK-FILE", &dev]);
        assert_eq!(
            Path::new(back.trim()),
            backing.as_path(),
            "{dev} is not backed by our RAM file"
        );
        Self { dir, backing, dev, size }
    }

    fn device(&self) -> BlockDevice {
        BlockDevice {
            name: self.dev.trim_start_matches("/dev/").to_string(),
            path: self.dev.clone(),
            size_bytes: self.size,
            model: "RAM disk".into(),
            vendor: "Rufix".into(),
            transport: "loop".into(),
            removable: true,
            is_usb: false,
            sector_size: 512,
            label: None,
            read_only: false,
            has_system_mount: false,
            partitions: Vec::new(),
        }
    }

    fn part(&self, n: u8) -> String {
        partition_path(&self.dev, n)
    }
}

impl Drop for RamDisk {
    fn drop(&mut self) {
        let mounts = std::fs::read_to_string("/proc/mounts").unwrap_or_default();
        for line in mounts.lines() {
            let mut fields = line.split_whitespace();
            if let (Some(src), Some(dst)) = (fields.next(), fields.next()) {
                if src.starts_with(&self.dev) {
                    let _ = Command::new(find_binary("umount")).arg(dst).status();
                }
            }
        }
        let _ = Command::new(find_binary("losetup")).args(["-d", &self.dev]).status();
        let _ = std::fs::remove_file(&self.backing);
        let _ = &self.dir; // RamDir removes the directory
    }
}

/// Mount a partition for inspection; unmounted on drop.
struct Mounted {
    path: PathBuf,
}
impl Mounted {
    fn new(part: &str, fs: FileSystem, under: &Path) -> Self {
        let path = under.join(format!("mnt-{}", COUNTER.fetch_add(1, Ordering::SeqCst)));
        std::fs::create_dir_all(&path).unwrap();
        run("mount", &["-t", mount_fs_type(fs), part, path.to_str().unwrap()]);
        Self { path }
    }
}
impl Drop for Mounted {
    fn drop(&mut self) {
        let _ = Command::new(find_binary("umount")).arg(&self.path).status();
        let _ = std::fs::remove_dir(&self.path);
    }
}

fn sha256_hex(data: &[u8]) -> String {
    Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect()
}

/// Deterministic, incompressible bytes.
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

fn check_fs(part: &str, fs: FileSystem) {
    let res = verify_partition_fs(part, fs).expect("verify_partition_fs failed");
    assert!(res.passed, "{} failed on {}: {}", res.tool, part, res.output);
}

fn assert_no_leftover_image_mounts() {
    let mounts = std::fs::read_to_string("/proc/mounts").unwrap_or_default();
    assert!(
        !mounts.contains("rufix-iso-"),
        "the read-only ISO loop mount was left behind:\n{mounts}"
    );
}

/// UDF mock Windows ISO (like real media) whose `sources/install.wim` is a
/// genuine WIM, plus payload files with known hashes.
fn make_windows_iso(dir: &Path) -> (PathBuf, Vec<(String, String)>) {
    let stage = dir.join("stage");
    let tree = dir.join("wimtree");
    std::fs::create_dir_all(stage.join("efi/boot")).unwrap();
    std::fs::create_dir_all(stage.join("sources")).unwrap();
    std::fs::create_dir_all(&tree).unwrap();

    std::fs::write(stage.join("efi/boot/bootx64.efi"), b"MOCK EFI BOOTLOADER").unwrap();
    std::fs::write(stage.join("bootmgr"), b"MOCK BOOTMGR").unwrap();
    std::fs::write(stage.join("sources/boot.wim"), vec![0x42u8; 64 * 1024]).unwrap();
    for i in 0..8u64 {
        std::fs::write(tree.join(format!("file{i}.bin")), noise(512 * 1024, i + 7)).unwrap();
    }
    run(
        "wimlib-imagex",
        &[
            "capture",
            tree.to_str().unwrap(),
            stage.join("sources/install.wim").to_str().unwrap(),
            "Mock Windows",
        ],
    );

    let mut payloads = Vec::new();
    for (rel, data) in [
        ("payload_a.bin", noise(3 * 1024 * 1024, 99)),
        ("sources/payload_b.bin", noise(200 * 1024, 5)),
    ] {
        std::fs::write(stage.join(rel), &data).unwrap();
        payloads.push((rel.to_string(), sha256_hex(&data)));
    }

    let iso = dir.join("mock-windows.iso");
    run(
        "mkisofs",
        &["-quiet", "-udf", "-R", "-J", "-V", "MOCK_WIN", "-o", iso.to_str().unwrap(), stage.to_str().unwrap()],
    );
    (iso, payloads)
}

/// Pretend the install image is over FAT32's 4 GiB limit. A genuinely
/// oversized WIM would need ~9 GiB of RAM for the WIM, ISO and disk; the
/// multi-part split itself is covered by `iso_and_plan_tests`.
fn as_oversized(mut report: IsoReport) -> IsoReport {
    report.has_4gb_file = true;
    report.largest_file_path = report.install_image_path.clone();
    report.largest_file_size = 5_400_000_000;
    report.install_image_size = Some(5_400_000_000);
    report
}

fn write_opts(iso: &Path, device: BlockDevice, fs: FileSystem) -> WriteOptions {
    WriteOptions {
        iso_path: iso.to_path_buf(),
        device,
        scheme: PartitionScheme::Gpt,
        target: TargetSystem::UefiNonCsm,
        filesystem: fs,
        cluster_size: ClusterSize::Default,
        label: "RUFIX_WIN".into(),
        image_option: ImageOption::StandardWindowsInstallation,
        write_mode: WriteMode::IsoImage,
        use_uefi_ntfs: false,
        uefi_ntfs_img: None,
        wue: None,
        advanced_format: AdvancedFormatOptions::default(),
        advanced_drive: AdvancedDriveProperties::default(),
        drivers_dir: None,
        dry_run: false,
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[test]
#[ignore]
fn ramdisk_format_matrix_passes_fsck() {
    require_root!();
    let disk = RamDisk::new(GIB);
    for (scheme, fs) in [
        (PartitionScheme::Gpt, FileSystem::Fat32),
        (PartitionScheme::Mbr, FileSystem::Fat32),
        (PartitionScheme::Gpt, FileSystem::Ntfs),
        (PartitionScheme::Mbr, FileSystem::Exfat),
        (PartitionScheme::Gpt, FileSystem::Ext4),
    ] {
        let opts = FormatOnlyOptions {
            device: disk.device(),
            scheme,
            filesystem: fs,
            cluster_size: ClusterSize::Default,
            label: "RUFIX".into(),
            use_uefi_ntfs: false,
            uefi_ntfs_img: None,
            advanced_format: AdvancedFormatOptions::default(),
            dry_run: false,
        };
        format_drive_only(&opts).unwrap_or_else(|e| panic!("{scheme:?}/{fs:?}: {e:#}"));
        check_fs(&disk.part(1), fs);
    }
}

#[test]
#[ignore]
fn ramdisk_fat32_write_splits_install_wim() {
    require_root!();
    let work = RamDir::new();
    let (iso, payloads) = make_windows_iso(&work.path);
    let report = as_oversized(inspect_iso(&iso, false).unwrap());
    assert_eq!(report.install_image_path.as_deref(), Some("sources/install.wim"));
    assert!(report.fat32_needs_wim_split());

    let disk = RamDisk::new(2 * GIB);
    execute_write(&write_opts(&iso, disk.device(), FileSystem::Fat32), Some(&report))
        .unwrap_or_else(|e| panic!("write failed: {e:#}"));
    assert_no_leftover_image_mounts();

    let part = disk.part(1);
    check_fs(&part, FileSystem::Fat32);
    let usb = Mounted::new(&part, FileSystem::Fat32, &work.path);
    let sources = usb.path.join("sources");
    assert!(!sources.join("install.wim").exists(), "install.wim was copied, not split");
    assert!(sources.join("install.swm").exists(), "install.swm missing");
    assert!(sources.join("boot.wim").exists());
    assert!(usb.path.join("efi/boot/bootx64.efi").exists());
    for (rel, expected) in &payloads {
        let data = std::fs::read(usb.path.join(rel)).unwrap();
        assert_eq!(&sha256_hex(&data), expected, "payload {rel}");
    }
    run(
        "wimlib-imagex",
        &[
            "verify",
            sources.join("install.swm").to_str().unwrap(),
            &format!("--ref={}/install*.swm", sources.display()),
        ],
    );
}

#[test]
#[ignore]
fn ramdisk_fat32_write_refuses_unsplittable_file_before_touching_disk() {
    require_root!();
    let disk = RamDisk::new(256 * MIB);
    let marker = noise(4 * MIB as usize, 42);
    {
        let mut dev = OpenOptions::new().write(true).open(&disk.dev).unwrap();
        dev.write_all(&marker).unwrap();
        dev.sync_all().unwrap();
    }

    let mut report = as_oversized(
        rufix::iso::analyze_entries(
            "mock.iso",
            6 * GIB,
            &[rufix::iso::ArchiveEntry { path: "sources/install.esd".into(), size: 1 }],
        ),
    );
    report.install_image_path = Some("sources/install.esd".into());
    report.largest_file_path = report.install_image_path.clone();

    let err = execute_write(
        &write_opts(Path::new("/nonexistent.iso"), disk.device(), FileSystem::Fat32),
        Some(&report),
    )
    .unwrap_err();
    assert!(format!("{err:#}").contains("Choose NTFS"), "{err:#}");

    let mut readback = vec![0u8; marker.len()];
    std::fs::File::open(&disk.dev)
        .unwrap()
        .read_exact(&mut readback)
        .unwrap();
    assert!(readback == marker, "the disk was modified before the write was refused");
}

/// Opt-in: write a real Windows ISO (`RUFIX_TEST_ISO=/path/Win.iso`) whose
/// install.wim exceeds 4 GiB to a FAT32 RAM disk, then check every file and
/// the split WIM. Needs roughly the ISO's size in free RAM.
#[test]
#[ignore]
fn ramdisk_real_windows_iso_fat32_split() {
    require_root!();
    let Some(iso) = std::env::var_os("RUFIX_TEST_ISO").map(PathBuf::from) else {
        eprintln!("skipping: set RUFIX_TEST_ISO=/path/to/Windows.iso to run it");
        return;
    };
    let started = std::time::Instant::now();
    let report = inspect_iso(&iso, false).expect("inspect_iso failed");
    if !report.fat32_needs_wim_split() {
        eprintln!(
            "skipping: {} has no splittable >4 GiB install.wim (largest: {:?})",
            iso.display(),
            report.largest_file_path
        );
        return;
    }
    let install_rel = report.install_image_path.clone().unwrap();

    let iso_size = std::fs::metadata(&iso).unwrap().len();
    let disk = RamDisk::new((iso_size / GIB + 2) * GIB);
    let work = RamDir::new();
    execute_write(&write_opts(&iso, disk.device(), FileSystem::Fat32), Some(&report))
        .unwrap_or_else(|e| panic!("write failed: {e:#}"));
    eprintln!("write finished in {:.1?}", started.elapsed());
    assert_no_leftover_image_mounts();

    let part = disk.part(1);
    check_fs(&part, FileSystem::Fat32);
    let usb = Mounted::new(&part, FileSystem::Fat32, &work.path);

    // Every file except the install image is present with the right size.
    let listing = run("7z", &["l", "-slt", iso.to_str().unwrap()]);
    let mut checked = 0usize;
    for entry in rufix::iso::parse_7z_slt(&listing) {
        if entry.path.eq_ignore_ascii_case(&install_rel) {
            continue;
        }
        let on_usb = usb.path.join(&entry.path);
        let meta = std::fs::metadata(&on_usb)
            .unwrap_or_else(|e| panic!("{} missing on USB: {e}", entry.path));
        if meta.is_dir() {
            continue;
        }
        assert_eq!(meta.len(), entry.size, "size mismatch for {}", entry.path);
        checked += 1;
    }
    eprintln!("{checked} files match the ISO listing");

    // The install image became >= 2 FAT32-sized .swm parts that verify.
    let sources = usb.path.join(
        Path::new(&install_rel).parent().unwrap_or(Path::new("")),
    );
    assert!(!usb.path.join(&install_rel).exists(), "install.wim was copied, not split");
    let mut parts: Vec<(String, u64)> = std::fs::read_dir(&sources)
        .unwrap()
        .map(|e| e.unwrap())
        .filter(|e| {
            let n = e.file_name().to_string_lossy().to_ascii_lowercase();
            n.starts_with("install") && n.ends_with(".swm")
        })
        .map(|e| (e.file_name().to_string_lossy().into_owned(), e.metadata().unwrap().len()))
        .collect();
    parts.sort();
    eprintln!("split parts: {parts:?}");
    assert!(parts.len() >= 2, "expected at least 2 .swm parts, got {parts:?}");
    assert!(parts.iter().all(|(_, len)| *len <= rufix::options::FAT32_MAX_FILE_SIZE));
    let total: u64 = parts.iter().map(|(_, len)| len).sum();
    assert!(
        total + 64 * MIB >= report.install_image_size.unwrap(),
        "split parts total {total} bytes, far below the original {:?}",
        report.install_image_size
    );

    run(
        "wimlib-imagex",
        &[
            "verify",
            sources.join("install.swm").to_str().unwrap(),
            &format!("--ref={}/install*.swm", sources.display()),
        ],
    );
    eprintln!("verified in {:.1?} total", started.elapsed());
}
