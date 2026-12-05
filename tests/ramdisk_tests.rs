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
        let target = path.to_str().unwrap();
        let mounted = Command::new(find_binary("mount"))
            .args(["-t", mount_fs_type(fs), part, target])
            .status()
            .is_ok_and(|s| s.success());
        // Kernels without ntfs3/exfat (CI's): fall back to FUSE helpers, like the writer does.
        if !mounted {
            match fs {
                FileSystem::Ntfs => run("ntfs-3g", &[part, target]),
                FileSystem::Exfat => run("mount.exfat-fuse", &[part, target]),
                _ => panic!("cannot mount {part} as {fs:?}"),
            };
        }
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
    make_windows_iso_with_loader(dir, b"MOCK EFI BOOTLOADER")
}

/// Like [`make_windows_iso`], with `bootx64` as `efi/boot/bootx64.efi`.
fn make_windows_iso_with_loader(dir: &Path, bootx64: &[u8]) -> (PathBuf, Vec<(String, String)>) {
    make_windows_iso_with(dir, bootx64, b"MOCK BOOTMGR")
}

/// Like [`make_windows_iso`], with custom UEFI and BIOS loaders.
fn make_windows_iso_with(dir: &Path, bootx64: &[u8], bootmgr: &[u8]) -> (PathBuf, Vec<(String, String)>) {
    let stage = dir.join("stage");
    let tree = dir.join("wimtree");
    std::fs::create_dir_all(stage.join("efi/boot")).unwrap();
    std::fs::create_dir_all(stage.join("sources")).unwrap();
    std::fs::create_dir_all(&tree).unwrap();

    std::fs::write(stage.join("efi/boot/bootx64.efi"), bootx64).unwrap();
    std::fs::write(stage.join("bootmgr"), bootmgr).unwrap();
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
            boot: None,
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

// ---------------------------------------------------------------------------
// UEFI:NTFS
// ---------------------------------------------------------------------------

/// The real, hash-checked UEFI:NTFS payload. `scripts/ramdisk-tests.sh`
/// fetches it as your user first; running as root via sudo finds that cache.
fn uefi_ntfs_payload() -> PathBuf {
    rufix::uefi_ntfs::find_payload().unwrap_or_else(|| {
        panic!("UEFI:NTFS payload not found: run `cargo run -- uefi-ntfs fetch` as your user first")
    })
}

fn read_prefix(path: &str, len: usize) -> Vec<u8> {
    let mut buf = vec![0u8; len];
    std::fs::File::open(path).unwrap().read_exact(&mut buf).unwrap();
    buf
}

fn assert_no_leftover_uefi_ntfs_temp() {
    let leftovers: Vec<_> = std::fs::read_dir(std::env::temp_dir())
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().starts_with(&format!("rufix-uefi-ntfs-{}", std::process::id())))
        .collect();
    assert!(leftovers.is_empty(), "temporary UEFI:NTFS image left behind: {leftovers:?}");
}

/// NTFS write with no `--uefi-ntfs-img`: Rufix builds the partition itself.
/// Partition 2 must hold exactly the image built from the pinned payload,
/// pass fsck.fat, and expose the loader and drivers at the paths UEFI:NTFS
/// expects.
#[test]
#[ignore]
fn ramdisk_ntfs_write_builds_uefi_ntfs_partition() {
    require_root!();
    let payload = uefi_ntfs_payload();
    let expected = rufix::uefi_ntfs::build_image(&payload).unwrap();
    let work = RamDir::new();
    let (iso, payloads) = make_windows_iso(&work.path);
    let report = inspect_iso(&iso, false).unwrap();

    for scheme in [PartitionScheme::Gpt, PartitionScheme::Mbr] {
        let disk = RamDisk::new(GIB);
        let mut opts = write_opts(&iso, disk.device(), FileSystem::Ntfs);
        opts.scheme = scheme;
        opts.use_uefi_ntfs = true;
        execute_write(&opts, Some(&report)).unwrap_or_else(|e| panic!("{scheme:?} write failed: {e:#}"));
        assert_no_leftover_image_mounts();
        assert_no_leftover_uefi_ntfs_temp();

        let part1 = disk.part(1);
        let part2 = disk.part(2);
        check_fs(&part1, FileSystem::Ntfs);
        assert_eq!(read_prefix(&part2, expected.len()), expected, "{scheme:?}: partition 2 is not the built image");
        run("fsck.fat", &["-n", &part2]);

        let table = run("sfdisk", &["--json", &disk.dev]);
        let want = if scheme == PartitionScheme::Gpt { "C12A7328-F81F-11D2-BA4B-00A0C93EC93B" } else { "\"type\": \"ef\"" };
        assert!(table.contains(want), "{scheme:?}: partition 2 is not an EFI System partition:\n{table}");

        let esp = Mounted::new(&part2, FileSystem::Fat32, &work.path);
        for f in rufix::uefi_ntfs::PAYLOAD {
            let data = std::fs::read(esp.path.join(f.image_path)).unwrap_or_else(|e| panic!("{}: {e}", f.image_path));
            assert_eq!(sha256_hex(&data), f.sha256, "{}", f.image_path);
        }
        drop(esp);

        let usb = Mounted::new(&part1, FileSystem::Ntfs, &work.path);
        assert!(usb.path.join("efi/boot/bootx64.efi").exists());
        for (rel, want) in &payloads {
            assert_eq!(&sha256_hex(&std::fs::read(usb.path.join(rel)).unwrap()), want, "payload {rel}");
        }
    }
}

/// Smallest possible x86-64 UEFI application: prints `msg` on the console,
/// then spins (the test kills the VM). PE32+, one .text section, no
/// relocations needed because the code only uses RIP-relative addressing.
fn marker_efi_app(msg: &str) -> Vec<u8> {
    let mut pe = vec![0u8; 0x400];
    pe[0..2].copy_from_slice(b"MZ");
    pe[0x3C..0x40].copy_from_slice(&0x40u32.to_le_bytes());
    pe[0x40..0x44].copy_from_slice(b"PE\0\0");
    let put = |pe: &mut Vec<u8>, off: usize, bytes: &[u8]| pe[off..off + bytes.len()].copy_from_slice(bytes);
    // COFF header
    put(&mut pe, 0x44, &0x8664u16.to_le_bytes()); // AMD64
    put(&mut pe, 0x46, &1u16.to_le_bytes()); // sections
    put(&mut pe, 0x54, &0xF0u16.to_le_bytes()); // optional header size
    put(&mut pe, 0x56, &0x0022u16.to_le_bytes()); // executable, large-address aware
    // Optional header (PE32+)
    let o = 0x58;
    put(&mut pe, o, &0x20Bu16.to_le_bytes());
    put(&mut pe, o + 4, &0x200u32.to_le_bytes()); // SizeOfCode
    put(&mut pe, o + 16, &0x1000u32.to_le_bytes()); // AddressOfEntryPoint
    put(&mut pe, o + 20, &0x1000u32.to_le_bytes()); // BaseOfCode
    put(&mut pe, o + 24, &0x1000_0000u64.to_le_bytes()); // ImageBase
    put(&mut pe, o + 32, &0x1000u32.to_le_bytes()); // SectionAlignment
    put(&mut pe, o + 36, &0x200u32.to_le_bytes()); // FileAlignment
    put(&mut pe, o + 56, &0x2000u32.to_le_bytes()); // SizeOfImage
    put(&mut pe, o + 60, &0x200u32.to_le_bytes()); // SizeOfHeaders
    put(&mut pe, o + 68, &10u16.to_le_bytes()); // EFI application
    for (i, v) in [0x10000u64, 0x10000, 0x10000, 0x10000].iter().enumerate() {
        put(&mut pe, o + 72 + i * 8, &v.to_le_bytes()); // stack/heap reserve+commit
    }
    put(&mut pe, o + 108, &16u32.to_le_bytes()); // NumberOfRvaAndSizes (all empty)
    // Section header
    let sh = o + 0xF0;
    put(&mut pe, sh, b".text\0\0\0");
    put(&mut pe, sh + 8, &0x200u32.to_le_bytes()); // VirtualSize
    put(&mut pe, sh + 12, &0x1000u32.to_le_bytes()); // VirtualAddress
    put(&mut pe, sh + 16, &0x200u32.to_le_bytes()); // SizeOfRawData
    put(&mut pe, sh + 20, &0x200u32.to_le_bytes()); // PointerToRawData
    put(&mut pe, sh + 36, &0x6000_0020u32.to_le_bytes()); // code, execute, read
    // efi_main(ImageHandle = rcx, SystemTable = rdx)
    let code: [u8; 20] = [
        0x48, 0x83, 0xEC, 0x28, // sub rsp, 0x28
        0x48, 0x8B, 0x4A, 0x40, // mov rcx, [rdx+0x40]  ; SystemTable->ConOut
        0x48, 0x8D, 0x15, 0x11, 0x00, 0x00, 0x00, // lea rdx, [rip+0x11] ; msg at +0x20
        0xFF, 0x51, 0x08, // call [rcx+8]  ; ConOut->OutputString
        0xEB, 0xFE, // jmp $
    ];
    put(&mut pe, 0x200, &code);
    let text: Vec<u8> = format!("\r\n{msg}\r\n\0").encode_utf16().flat_map(u16::to_le_bytes).collect();
    assert!(0x20 + text.len() <= 0x200);
    put(&mut pe, 0x220, &text);
    pe
}

fn find_ovmf() -> Option<(PathBuf, PathBuf)> {
    [
        ("/usr/share/edk2/x64/OVMF_CODE.4m.fd", "/usr/share/edk2/x64/OVMF_VARS.4m.fd"),
        ("/usr/share/OVMF/OVMF_CODE_4M.fd", "/usr/share/OVMF/OVMF_VARS_4M.fd"),
        ("/usr/share/edk2/ovmf/OVMF_CODE.fd", "/usr/share/edk2/ovmf/OVMF_VARS.fd"),
        ("/usr/share/OVMF/OVMF_CODE.fd", "/usr/share/OVMF/OVMF_VARS.fd"),
    ]
    .into_iter()
    .map(|(c, v)| (PathBuf::from(c), PathBuf::from(v)))
    .find(|(c, v)| c.is_file() && v.is_file())
}

/// Boot the RAM disk in QEMU/OVMF (Secure Boot off) and wait for `marker`
/// on the serial console. Returns the console log.
fn boot_in_qemu(backing: &Path, work: &Path, marker: &str) -> Result<String, String> {
    use std::io::BufRead;
    use std::sync::{Arc, Mutex};
    let (code, vars) = find_ovmf().ok_or("OVMF firmware not found")?;
    let vars_copy = work.join("OVMF_VARS.fd");
    std::fs::copy(&vars, &vars_copy).unwrap();
    let mut child = Command::new("qemu-system-x86_64")
        .args(["-machine", "q35", "-accel", "kvm", "-accel", "tcg", "-m", "512"])
        .args(["-nographic", "-nic", "none", "-no-reboot"])
        .arg("-drive")
        .arg(format!("if=pflash,format=raw,unit=0,readonly=on,file={}", code.display()))
        .arg("-drive")
        .arg(format!("if=pflash,format=raw,unit=1,file={}", vars_copy.display()))
        .arg("-drive")
        .arg(format!("file={},format=raw,if=virtio,snapshot=on", backing.display()))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot start qemu-system-x86_64: {e}"))?;
    let log = Arc::new(Mutex::new(String::new()));
    let reader = {
        let log = Arc::clone(&log);
        let out = child.stdout.take().unwrap();
        std::thread::spawn(move || {
            for line in std::io::BufReader::new(out).split(b'\n').map_while(Result::ok) {
                log.lock().unwrap().push_str(&String::from_utf8_lossy(&line));
                log.lock().unwrap().push('\n');
            }
        })
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
    let found = loop {
        if log.lock().unwrap().contains(marker) {
            break true;
        }
        if std::time::Instant::now() > deadline || child.try_wait().ok().flatten().is_some() {
            break false;
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    };
    let _ = child.kill();
    let _ = child.wait();
    let _ = reader.join();
    // Strip terminal escape sequences so the log is readable in failures.
    let text = log.lock().unwrap().replace('\x1b', "^[");
    if found { Ok(text) } else { Err(text) }
}

/// End-to-end: write an NTFS stick with an auto-built UEFI:NTFS partition,
/// then boot it in QEMU with OVMF (no NTFS driver in the firmware). The
/// firmware must start UEFI:NTFS from partition 2, which must load the NTFS
/// driver, find partition 1 and start its `efi/boot/bootx64.efi`: a marker
/// app that prints a known string.
#[test]
#[ignore]
fn ramdisk_uefi_ntfs_partition_boots_ntfs_in_qemu() {
    require_root!();
    if find_ovmf().is_none() || Command::new("qemu-system-x86_64").arg("--version").output().is_err() {
        panic!("needs qemu-system-x86_64 and OVMF (edk2-ovmf / ovmf package)");
    }
    let _ = uefi_ntfs_payload();
    let marker = "RUFIX-NTFS-BOOT-OK";
    let work = RamDir::new();
    let (iso, _) = make_windows_iso_with_loader(&work.path, &marker_efi_app(marker));
    let report = inspect_iso(&iso, false).unwrap();

    let disk = RamDisk::new(GIB);
    let mut opts = write_opts(&iso, disk.device(), FileSystem::Ntfs);
    opts.use_uefi_ntfs = true;
    execute_write(&opts, Some(&report)).unwrap_or_else(|e| panic!("write failed: {e:#}"));
    run("sync", &[]);

    match boot_in_qemu(&disk.backing, &work.path, marker) {
        Ok(log) => {
            assert!(log.contains("UEFI:NTFS"), "marker seen but no UEFI:NTFS banner:\n{log}");
            let tail: String = log.chars().skip(log.chars().count().saturating_sub(1500)).collect();
            println!("QEMU console (tail):\n{tail}");
        }
        Err(log) => panic!("{marker} never appeared on the QEMU console:\n{log}"),
    }
}

/// Format-only jobs (boot selection "UEFI:NTFS", or an image given) also get
/// the automatically built partition.
#[test]
#[ignore]
fn ramdisk_format_only_builds_uefi_ntfs_partition() {
    require_root!();
    let expected = rufix::uefi_ntfs::build_image(&uefi_ntfs_payload()).unwrap();
    let disk = RamDisk::new(GIB);
    for (scheme, fs) in [(PartitionScheme::Gpt, FileSystem::Ntfs), (PartitionScheme::Mbr, FileSystem::Exfat)] {
        let opts = FormatOnlyOptions {
            device: disk.device(),
            scheme,
            filesystem: fs,
            cluster_size: ClusterSize::Default,
            label: "RUFIX".into(),
            use_uefi_ntfs: true,
            uefi_ntfs_img: None,
            advanced_format: AdvancedFormatOptions::default(),
            boot: None,
            dry_run: false,
        };
        format_drive_only(&opts).unwrap_or_else(|e| panic!("{scheme:?}/{fs:?}: {e:#}"));
        assert_no_leftover_uefi_ntfs_temp();
        check_fs(&disk.part(1), fs);
        assert_eq!(read_prefix(&disk.part(2), expected.len()), expected, "{scheme:?}/{fs:?}: partition 2");
        run("fsck.fat", &["-n", &disk.part(2)]);
    }
}

// ---------------------------------------------------------------------------
// Legacy BIOS boot
// ---------------------------------------------------------------------------

/// Stand-in for `bootmgr`: 16-bit real-mode code that writes `msg` to COM1
/// and halts. Windows NT6 boot records load `bootmgr` at 2000:0000 and jump
/// to its first byte; the code is position-independent anyway.
fn marker_bootmgr(msg: &str) -> Vec<u8> {
    let mut code: Vec<u8> = vec![
        0x0E, 0x1F, // push cs; pop ds
        0xE8, 0x00, 0x00, // call +0 (pushes the address of the next byte)
        0x5E, // pop si            ; si = offset 5
        0x83, 0xC6, 0x13, // add si, 19   ; si = offset 24 (message)
        0xBA, 0xF8, 0x03, // mov dx, 0x3F8 (COM1)
        0xAC, // .next: lodsb
        0x84, 0xC0, // test al, al
        0x74, 0x03, // jz .halt
        0xEE, // out dx, al
        0xEB, 0xF8, // jmp .next
        0xFA, 0xF4, 0xEB, 0xFD, // .halt: cli; hlt; jmp .halt
    ];
    assert_eq!(code.len(), 24);
    code.extend_from_slice(format!("\r\n{msg}\r\n\0").as_bytes());
    // Pad like a real loader so nothing trips over a tiny file.
    code.resize(16 * 1024, 0);
    code
}

/// Boot the RAM disk with QEMU's default SeaBIOS (legacy BIOS, no UEFI) as
/// an IDE hard disk and wait for `marker` on COM1, which QEMU writes to a
/// file in `work` (its stdio serial backend doesn't reliably reach a pipe).
fn boot_in_qemu_bios(backing: &Path, work: &Path, marker: &str) -> Result<String, String> {
    let serial = work.join("bios-serial.log");
    let _ = std::fs::remove_file(&serial);
    let mut child = Command::new("qemu-system-x86_64")
        .args(["-machine", "pc", "-accel", "kvm", "-accel", "tcg", "-m", "256"])
        .args(["-display", "none", "-nic", "none", "-no-reboot"])
        .arg("-serial")
        .arg(format!("file:{}", serial.display()))
        .arg("-drive")
        .arg(format!("file={},format=raw,if=ide,snapshot=on", backing.display()))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| format!("cannot start qemu-system-x86_64: {e}"))?;
    let read = || String::from_utf8_lossy(&std::fs::read(&serial).unwrap_or_default()).replace('\x1b', "^[");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let found = loop {
        if read().contains(marker) {
            break true;
        }
        if std::time::Instant::now() > deadline || child.try_wait().ok().flatten().is_some() {
            break false;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    };
    let _ = child.kill();
    let _ = child.wait();
    if found { Ok(read()) } else { Err(read()) }
}

fn require_ms_sys() {
    assert!(
        rufix::bios_boot::ms_sys_available(),
        "needs the ms-sys tool (BIOS boot code); install it to run this test"
    );
}

const NOT_BOOTABLE: &[u8] = b"This is not a bootable disk";

/// MBR Windows writes get boot code in the MBR (partition table untouched)
/// and a Windows boot record in partition 1 with the right hidden sectors,
/// and the file system stays clean.
#[test]
#[ignore]
fn ramdisk_mbr_windows_write_installs_bios_boot_code() {
    require_root!();
    require_ms_sys();
    let work = RamDir::new();
    let (iso, payloads) = make_windows_iso(&work.path);
    let report = inspect_iso(&iso, false).unwrap();

    for fs in [FileSystem::Ntfs, FileSystem::Fat32] {
        let disk = RamDisk::new(GIB);
        let mut opts = write_opts(&iso, disk.device(), fs);
        opts.scheme = PartitionScheme::Mbr;
        opts.target = TargetSystem::BiosOrUefiCsm;
        execute_write(&opts, Some(&report)).unwrap_or_else(|e| panic!("{fs:?} write failed: {e:#}"));
        assert_no_leftover_image_mounts();

        let mbr = read_prefix(&disk.dev, 512);
        assert!(mbr[..440].iter().any(|&b| b != 0), "{fs:?}: no MBR boot code");
        assert_eq!(&mbr[510..], &[0x55, 0xAA], "{fs:?}: MBR signature");
        assert_eq!(mbr[446], 0x80, "{fs:?}: partition 1 is not active");
        assert_eq!(&mbr[446 + 8..446 + 12], &2048u32.to_le_bytes(), "{fs:?}: partition 1 start");
        let table = run("sfdisk", &["--json", &disk.dev]);
        assert!(table.contains("\"bootable\": true"), "{fs:?}: partition table damaged:\n{table}");

        let part1 = disk.part(1);
        let pbr = read_prefix(&part1, 8192);
        assert!(
            !pbr.windows(NOT_BOOTABLE.len()).any(|w| w == NOT_BOOTABLE),
            "{fs:?}: partition 1 still has the mkfs \"not bootable\" stub"
        );
        assert_eq!(&pbr[0x1C..0x20], &2048u32.to_le_bytes(), "{fs:?}: hidden sectors");
        if fs == FileSystem::Fat32 {
            assert_eq!(pbr[..512], pbr[6 * 512..7 * 512], "FAT32 backup boot sector differs");
        }
        // check_fs runs ntfsfix, which also compares NTFS's backup boot sector.
        check_fs(&part1, fs);

        let usb = Mounted::new(&part1, fs, &work.path);
        assert!(usb.path.join("bootmgr").exists());
        for (rel, want) in &payloads {
            assert_eq!(&sha256_hex(&std::fs::read(usb.path.join(rel)).unwrap()), want, "{fs:?}: payload {rel}");
        }
    }
}

/// End-to-end: an MBR Windows stick boots on legacy BIOS. SeaBIOS runs the
/// MBR, which chain-loads partition 1's boot record, which must find and
/// start `\bootmgr` (a marker program) on NTFS and on FAT32.
#[test]
#[ignore]
fn ramdisk_mbr_windows_stick_boots_bootmgr_on_bios_in_qemu() {
    require_root!();
    require_ms_sys();
    let marker = "RUFIX-BIOS-BOOT-OK";
    let work = RamDir::new();
    let (iso, _) = make_windows_iso_with(&work.path, b"MOCK EFI BOOTLOADER", &marker_bootmgr(marker));
    let report = inspect_iso(&iso, false).unwrap();

    for fs in [FileSystem::Ntfs, FileSystem::Fat32] {
        let disk = RamDisk::new(GIB);
        let mut opts = write_opts(&iso, disk.device(), fs);
        opts.scheme = PartitionScheme::Mbr;
        opts.target = TargetSystem::BiosOrUefiCsm;
        execute_write(&opts, Some(&report)).unwrap_or_else(|e| panic!("{fs:?} write failed: {e:#}"));
        run("sync", &[]);
        match boot_in_qemu_bios(&disk.backing, &work.path, marker) {
            Ok(_) => println!("{fs:?}: BIOS boot reached bootmgr"),
            Err(log) => panic!("{fs:?}: {marker} never appeared on COM1:\n{log}"),
        }
    }
}

// ---------------------------------------------------------------------------
// Linux ISOs: Syslinux / GRUB for BIOS
// ---------------------------------------------------------------------------

fn require_linux_loader(loader: &rufix::linux_boot::LinuxLoader) {
    use rufix::linux_boot::LinuxLoader;
    if let Some(missing) = rufix::linux_boot::missing_for(loader) {
        panic!("{} BIOS boot test needs {missing}", loader.name());
    }
    let (tool, data) = match loader {
        LinuxLoader::Syslinux { .. } => (find_binary("syslinux"), rufix::linux_boot::syslinux_module_dir().unwrap()),
        LinuxLoader::Grub { .. } => (rufix::linux_boot::grub_install().unwrap(), rufix::linux_boot::grub_bios_platform_dir().unwrap()),
    };
    println!("{}: {} with {}", loader.name(), tool.display(), data.display());
    // CI runs this binary from inside the extracted AppImage to test what ships.
    if std::env::var_os("RUFIX_EXPECT_BUNDLED").is_some() {
        let exe = std::env::current_exe().unwrap();
        let bin_dir = exe.parent().unwrap();
        assert_eq!(tool.parent(), Some(bin_dir), "{} is not the bundled copy", tool.display());
        assert!(data.starts_with(bin_dir.parent().unwrap().join("share/rufix")), "{} is not bundled", data.display());
    }
}

/// Write options for a Linux ISO the way the GUI sets them up: MBR, "BIOS or
/// UEFI", FAT32 and the ISO's own label (which FAT then shortens).
fn linux_write_opts(iso: &Path, report: &IsoReport, device: BlockDevice) -> WriteOptions {
    let mut opts = write_opts(iso, device, FileSystem::Fat32);
    opts.scheme = PartitionScheme::Mbr;
    opts.target = if report.has_efi_boot { TargetSystem::BiosOrUefi } else { TargetSystem::BiosOrUefiCsm };
    opts.label = report.volume_label.clone().unwrap_or_else(|| "RUFIX".into());
    opts.image_option = ImageOption::Persistence { size_mb: 0 };
    opts
}

/// A small ISOLINUX ISO. Its menu (menu.c32) shows `marker` as its title on
/// COM1, and refers to the ISO by label the way live ISOs do.
/// It ships a stale `menu.c32` that a write must replace.
fn make_isolinux_iso(dir: &Path, label: &str, marker: &str) -> PathBuf {
    let stage = dir.join("isolinux-stage");
    std::fs::create_dir_all(stage.join("isolinux")).unwrap();
    std::fs::create_dir_all(stage.join("EFI/BOOT")).unwrap();
    let modules = rufix::linux_boot::syslinux_module_dir().expect("Syslinux BIOS modules");
    let isolinux_bin = ["isolinux.bin"]
        .iter()
        .map(|n| modules.join(n))
        .find(|p| p.is_file())
        .or_else(|| ["/usr/lib/ISOLINUX/isolinux.bin", "/usr/lib/syslinux/bios/isolinux.bin", "/usr/share/syslinux/isolinux.bin"].iter().map(PathBuf::from).find(|p| p.is_file()))
        .expect("isolinux.bin");
    std::fs::copy(&isolinux_bin, stage.join("isolinux/isolinux.bin")).unwrap();
    // The menu needs libutil/libcom32 from the same release; the ISO's
    // menu.c32 itself is stale and only works once a write replaces it.
    for lib in ["libutil.c32", "libcom32.c32"] {
        std::fs::copy(modules.join(lib), stage.join("isolinux").join(lib)).unwrap();
    }
    std::fs::write(stage.join("isolinux/menu.c32"), b"STALE MODULE FROM ANOTHER SYSLINUX RELEASE").unwrap();
    std::fs::write(
        stage.join("isolinux/isolinux.cfg"),
        format!(
            "SERIAL 0 115200\nUI menu.c32\nMENU TITLE {marker}\nTIMEOUT 600\nDEFAULT live\nLABEL live\n  \
             MENU LABEL Live\n  KERNEL /casper/vmlinuz\n  APPEND root=live:CDLABEL={label} rd.live.image quiet\n"
        ),
    )
    .unwrap();
    std::fs::write(stage.join("EFI/BOOT/BOOTX64.EFI"), b"MOCK EFI LOADER").unwrap();
    let iso = dir.join("mock-isolinux.iso");
    run(
        "mkisofs",
        &[
            "-quiet", "-R", "-J", "-V", label, "-b", "isolinux/isolinux.bin", "-c", "isolinux/boot.cat",
            "-no-emul-boot", "-boot-load-size", "4", "-boot-info-table", "-o", iso.to_str().unwrap(),
            stage.to_str().unwrap(),
        ],
    );
    iso
}

/// A small GRUB ISO laid out like Fedora's (config in `boot/grub2`). Its
/// menu prints `marker` on COM1 only if `search --label` finds the stick.
fn make_grub_iso(dir: &Path, label: &str, marker: &str) -> PathBuf {
    let stage = dir.join("grub-stage");
    std::fs::create_dir_all(stage.join("boot/x86_64/loader")).unwrap();
    std::fs::create_dir_all(stage.join("boot/grub2")).unwrap();
    std::fs::create_dir_all(stage.join("EFI/BOOT")).unwrap();
    std::fs::write(stage.join("boot/x86_64/loader/eltorito.img"), b"MOCK GRUB ELTORITO IMAGE").unwrap();
    std::fs::write(
        stage.join("boot/grub2/grub.cfg"),
        format!(
            "serial --unit=0 --speed=115200\nterminal_input serial\nterminal_output serial\n\
             if search --no-floppy --set=root --label '{label}'; then\n  echo {marker}\nelse\n  \
             echo RUFIX-GRUB-LABEL-NOT-FOUND\nfi\nsleep 60\n"
        ),
    )
    .unwrap();
    std::fs::write(stage.join("EFI/BOOT/BOOTX64.EFI"), b"MOCK EFI LOADER").unwrap();
    let iso = dir.join("mock-grub.iso");
    run("mkisofs", &["-quiet", "-R", "-J", "-V", label, "-o", iso.to_str().unwrap(), stage.to_str().unwrap()]);
    iso
}

/// An ISOLINUX ISO written in ISO mode boots on BIOS through Syslinux: the
/// config is found, its menu module runs, the ISO's stale module is replaced and the label
/// reference follows the (shortened) FAT label.
#[test]
#[ignore]
fn ramdisk_isolinux_iso_boots_syslinux_on_bios_in_qemu() {
    require_root!();
    require_linux_loader(&rufix::linux_boot::LinuxLoader::Syslinux { dir: String::new() });
    let marker = "RUFIX-SYSLINUX-MENU-OK";
    let label = "Rufix-Linux-Test-Live";
    let work = RamDir::new();
    let iso = make_isolinux_iso(&work.path, label, marker);
    let report = inspect_iso(&iso, false).unwrap();
    assert!(report.has_bios_boot && !report.is_windows_iso, "{report:?}");
    assert_eq!(report.recommended_scheme, PartitionScheme::Mbr);

    let disk = RamDisk::new(GIB);
    let opts = linux_write_opts(&iso, &report, disk.device());
    execute_write(&opts, Some(&report)).unwrap_or_else(|e| panic!("write failed: {e:#}"));
    assert_no_leftover_image_mounts();
    let part = disk.part(1);
    check_fs(&part, FileSystem::Fat32);
    let stick_label = run("blkid", &["-o", "value", "-s", "LABEL", &part]).trim().to_string();
    assert_eq!(stick_label, "RUFIX-LINUX");
    {
        let usb = Mounted::new(&part, FileSystem::Fat32, &work.path);
        let dir = usb.path.join("isolinux");
        assert!(dir.join("ldlinux.sys").is_file(), "ldlinux.sys missing");
        let modules = rufix::linux_boot::syslinux_module_dir().unwrap();
        assert_eq!(std::fs::read(dir.join("menu.c32")).unwrap(), std::fs::read(modules.join("menu.c32")).unwrap());
        let cfg = std::fs::read_to_string(dir.join("syslinux.cfg")).expect("syslinux.cfg");
        assert!(cfg.contains("root=live:CDLABEL=RUFIX-LINUX rd.live.image"), "{cfg}");
    }
    let mbr = read_prefix(&disk.dev, 512);
    let syslinux_mbr = std::fs::read(rufix::linux_boot::syslinux_mbr().unwrap()).unwrap();
    assert_eq!(&mbr[..440], &syslinux_mbr[..440.min(syslinux_mbr.len())], "MBR is not Syslinux's");
    assert_eq!(mbr[446], 0x80, "partition 1 is not active");

    run("sync", &[]);
    match boot_in_qemu_bios(&disk.backing, &work.path, marker) {
        Ok(_) => println!("Syslinux loaded its config on BIOS"),
        Err(log) => panic!("{marker} never appeared on COM1:\n{log}"),
    }
}

/// A GRUB ISO with its config in `boot/grub2` (as Fedora's) boots on BIOS
/// through GRUB, and its `search --label` finds the stick.
#[test]
#[ignore]
fn ramdisk_grub_iso_boots_grub_on_bios_in_qemu() {
    require_root!();
    require_linux_loader(&rufix::linux_boot::LinuxLoader::Grub { config: String::new() });
    let marker = "RUFIX-GRUB-LABEL-OK";
    let work = RamDir::new();
    let iso = make_grub_iso(&work.path, "Rufix-Grub-Test-Live", marker);
    let report = inspect_iso(&iso, false).unwrap();
    assert!(report.has_bios_boot && !report.is_windows_iso, "{report:?}");

    let disk = RamDisk::new(GIB);
    let opts = linux_write_opts(&iso, &report, disk.device());
    execute_write(&opts, Some(&report)).unwrap_or_else(|e| panic!("write failed: {e:#}"));
    assert_no_leftover_image_mounts();
    let part = disk.part(1);
    check_fs(&part, FileSystem::Fat32);
    {
        let usb = Mounted::new(&part, FileSystem::Fat32, &work.path);
        assert!(usb.path.join("boot/grub/i386-pc/normal.mod").is_file(), "GRUB modules missing");
        let stub = std::fs::read_to_string(usb.path.join("boot/grub/grub.cfg")).expect("stub grub.cfg");
        assert!(stub.contains("configfile /boot/grub2/grub.cfg"), "{stub}");
        let cfg = std::fs::read_to_string(usb.path.join("boot/grub2/grub.cfg")).unwrap();
        assert!(cfg.contains("--label 'RUFIX-GRUB-'"), "{cfg}");
    }

    run("sync", &[]);
    match boot_in_qemu_bios(&disk.backing, &work.path, marker) {
        Ok(_) => println!("GRUB found the stick by label on BIOS"),
        Err(log) => panic!("{marker} never appeared on COM1:\n{log}"),
    }
}

/// Boot `backing` on SeaBIOS for `secs` seconds, saving PNG screenshots
/// (through QMP) at the given second marks into `shots`. Returns false if
/// the machine reset or stopped early: a loader crash, with `-no-reboot`.
fn boot_in_qemu_bios_screenshots(backing: &Path, work: &Path, shots: &Path, name: &str, marks: &[u64]) -> bool {
    use std::io::BufRead;
    use std::os::unix::net::UnixStream;
    let sock = work.join("qmp.sock");
    let mut child = Command::new("qemu-system-x86_64")
        .args(["-machine", "pc", "-accel", "kvm", "-accel", "tcg", "-m", "2048", "-smp", "2"])
        .args(["-display", "none", "-nic", "none", "-no-reboot"])
        .arg("-qmp")
        .arg(format!("unix:{},server=on,wait=off", sock.display()))
        .arg("-drive")
        .arg(format!("file={},format=raw,if=ide,snapshot=on", backing.display()))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("cannot start qemu-system-x86_64");
    let started = std::time::Instant::now();
    let stream = (0..50)
        .find_map(|_| {
            UnixStream::connect(&sock).ok().or_else(|| {
                std::thread::sleep(std::time::Duration::from_millis(100));
                None
            })
        })
        .expect("cannot connect to QMP");
    let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
    let mut writer = stream;
    let mut line = String::new();
    let mut qmp = |cmd: String| -> bool {
        if writeln!(writer, "{cmd}").is_err() {
            return false;
        }
        loop {
            line.clear();
            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                return false;
            }
            if line.contains("\"return\"") || line.contains("\"error\"") {
                return line.contains("\"return\"");
            }
        }
    };
    let _ = qmp(String::from(r#"{"execute":"qmp_capabilities"}"#));
    let mut alive = true;
    for &mark in marks {
        while started.elapsed().as_secs() < mark {
            if child.try_wait().ok().flatten().is_some() {
                alive = false;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        if !alive {
            break;
        }
        let png = shots.join(format!("{name}-{mark:03}s.png"));
        let ok = qmp(format!(
            r#"{{"execute":"screendump","arguments":{{"filename":"{}","format":"png"}}}}"#,
            png.display()
        ));
        if !ok {
            alive = false;
            break;
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    alive
}

/// A real Linux ISO (`RUFIX_TEST_LINUX_ISO`, several separated by `:`)
/// written in ISO mode: the write succeeds, the right BIOS loader is
/// installed, and the stick runs on SeaBIOS for 90 seconds without the
/// machine resetting. Screenshots along the way go to
/// `RUFIX_TEST_SCREENSHOT_DIR` (default: the RAM work dir, discarded) for a
/// person to check that the boot menu and the live system come up.
#[test]
#[ignore]
fn ramdisk_real_linux_iso_boots_on_bios_in_qemu() {
    require_root!();
    let Some(list) = std::env::var_os("RUFIX_TEST_LINUX_ISO") else {
        eprintln!("skipping: set RUFIX_TEST_LINUX_ISO=/path/to/linux.iso[:more.iso] to run it");
        return;
    };
    let mut failures = Vec::new();
    for iso in std::env::split_paths(&list) {
        let name = iso.file_stem().unwrap().to_string_lossy().into_owned();
        let report = inspect_iso(&iso, false).expect("inspect_iso failed");
        let loader = rufix::linux_boot::detect_loader_in_iso(&iso).unwrap().expect("no BIOS loader detected");
        let disk = RamDisk::new((std::fs::metadata(&iso).unwrap().len() / GIB + 2) * GIB);
        let work = RamDir::new();
        let shots = std::env::var_os("RUFIX_TEST_SCREENSHOT_DIR").map(PathBuf::from).unwrap_or_else(|| work.path.clone());
        let started = std::time::Instant::now();
        let opts = linux_write_opts(&iso, &report, disk.device());
        if let Err(e) = execute_write(&opts, Some(&report)) {
            failures.push(format!("{name}: write failed: {e:#}"));
            continue;
        }
        assert_no_leftover_image_mounts();
        check_fs(&disk.part(1), FileSystem::Fat32);
        let written = started.elapsed();
        run("sync", &[]);
        let alive = boot_in_qemu_bios_screenshots(&disk.backing, &work.path, &shots, &name, &[5, 15, 30, 60, 90]);
        println!("== {name}: {} loader, written in {written:.0?}, still running after 90 s: {alive}", loader.name());
        if !alive {
            failures.push(format!("{name}: the machine reset or stopped during boot"));
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

// ---------------------------------------------------------------------------
// ISO-less boot selections: FreeDOS, Syslinux, GRUB, Grub4DOS, ReactOS
// ---------------------------------------------------------------------------

use rufix::standalone_boot::Loader;

/// A boot sector that writes `msg` to COM1 and halts (for loaders that
/// chain-load a boot sector file at 0000:7C00).
fn marker_boot_sector(msg: &str) -> Vec<u8> {
    let mut code = marker_bootmgr(msg);
    code.truncate(512);
    assert!(24 + msg.len() + 5 < 510, "marker message too long");
    code[510] = 0x55;
    code[511] = 0xAA;
    code
}

fn standalone_opts(device: BlockDevice, loader: Loader, fs: FileSystem) -> FormatOnlyOptions {
    FormatOnlyOptions {
        device,
        scheme: PartitionScheme::Mbr,
        filesystem: fs,
        cluster_size: ClusterSize::Default,
        label: "RUFIXBOOT".into(),
        use_uefi_ntfs: false,
        uefi_ntfs_img: None,
        advanced_format: AdvancedFormatOptions::default(),
        boot: Some(loader),
        dry_run: false,
    }
}

fn require_loader(loader: Loader, fs: FileSystem) {
    let missing = rufix::standalone_boot::missing(loader, fs);
    assert!(missing.is_empty(), "{} test needs: {}", loader.name(), missing.join("; "));
}

/// After formatting with a boot selection: the MBR carries boot code, the
/// partition table is intact with partition 1 active, and the file system
/// is clean. Loaders with their own partition boot record replaced mkfs's
/// "not bootable" stub.
fn assert_bootable_layout(disk: &RamDisk, loader: Loader, fs: FileSystem) {
    let what = format!("{}/{fs:?}", loader.name());
    let mbr = read_prefix(&disk.dev, 512);
    assert!(mbr[..440].iter().any(|&b| b != 0), "{what}: no MBR boot code");
    assert_eq!(&mbr[510..], &[0x55, 0xAA], "{what}: MBR signature");
    assert_eq!(mbr[446], 0x80, "{what}: partition 1 is not active");
    assert_eq!(&mbr[446 + 8..446 + 12], &2048u32.to_le_bytes(), "{what}: partition 1 start");
    let pbr = read_prefix(&disk.part(1), 1024);
    if matches!(loader, Loader::FreeDos | Loader::ReactOs | Loader::Syslinux4 | Loader::Syslinux6) {
        assert!(
            !pbr.windows(NOT_BOOTABLE.len()).any(|w| w == NOT_BOOTABLE),
            "{what}: partition 1 still has the mkfs \"not bootable\" stub"
        );
    }
    if matches!(loader, Loader::FreeDos | Loader::ReactOs) {
        assert_eq!(&pbr[0x1C..0x20], &2048u32.to_le_bytes(), "{what}: hidden sectors");
    }
    check_fs(&disk.part(1), fs);
}

/// Files each loader must have put on the drive.
fn expected_files(loader: Loader) -> &'static [&'static str] {
    match loader {
        Loader::FreeDos => &["KERNEL.SYS", "COMMAND.COM", "AUTOEXEC.BAT"],
        Loader::ReactOs => &["FREELDR.SYS", "freeldr.ini"],
        Loader::Grub4Dos => &["grldr", "grldr.mbr", "menu.lst"],
        Loader::Grub2 => &["boot/grub/i386-pc/normal.mod", "boot/grub/i386-pc/core.img"],
        Loader::Syslinux6 => &["ldlinux.sys", "ldlinux.c32"],
        Loader::Syslinux4 => &["ldlinux.sys"],
    }
}

/// Replace the starter config with one that prints `marker` on COM1.
fn add_marker_config(root: &Path, loader: Loader, marker: &str) {
    let write = |rel: &str, text: String| std::fs::write(root.join(rel), text).unwrap();
    match loader {
        Loader::FreeDos => write("AUTOEXEC.BAT", format!("@ECHO OFF\r\nECHO {marker}> COM1\r\n")),
        Loader::ReactOs => {
            std::fs::write(root.join("MARKER.BIN"), marker_boot_sector(marker)).unwrap();
            write(
                "freeldr.ini",
                "[FREELOADER]\r\nDefaultOS=Marker\r\nTimeOut=0\r\n\r\n[Operating Systems]\r\nMarker=\"Marker\"\r\n\r\n\
                 [Marker]\r\nBootType=BootSector\r\nBootSectorFile=\\MARKER.BIN\r\n"
                    .into(),
            );
        }
        Loader::Grub4Dos => {
            std::fs::write(root.join("marker.bin"), marker_boot_sector(marker)).unwrap();
            write("menu.lst", "timeout 0\ndefault 0\ntitle marker\nchainloader /marker.bin\nboot\n".into());
        }
        Loader::Grub2 => write(
            "boot/grub/grub.cfg",
            format!(
                "serial --unit=0 --speed=115200\nterminal_input serial\nterminal_output serial\necho {marker}\nsleep 60\n"
            ),
        ),
        // `SAY` doesn't reach the serial port; chain-load a marker boot sector.
        Loader::Syslinux6 | Loader::Syslinux4 => {
            std::fs::write(root.join("marker.bs"), marker_boot_sector(marker)).unwrap();
            write("syslinux.cfg", "SERIAL 0 115200\nDEFAULT m\nTIMEOUT 1\nLABEL m\n  KERNEL marker.bs\n".into())
        }
    }
}

/// An ISO-less boot selection on the given file systems (1 GiB drive): the format succeeds, the drive has the loader's boot code
/// and files, and it boots that loader on SeaBIOS in QEMU (each loader
/// prints a marker on COM1 from a test config written onto the drive).
fn standalone_boot_case(loader: Loader, filesystems: &[FileSystem]) {
    let work = RamDir::new();
    for &fs in filesystems {
        require_loader(loader, fs);
        let marker = format!("RUFIX-{}-{fs:?}-OK", loader.name().replace(' ', "").to_uppercase());
        let disk = RamDisk::new(GIB);
        format_drive_only(&standalone_opts(disk.device(), loader, fs))
            .unwrap_or_else(|e| panic!("{}/{fs:?}: {e:#}", loader.name()));
        assert_bootable_layout(&disk, loader, fs);
        {
            let usb = Mounted::new(&disk.part(1), fs, &work.path);
            for rel in expected_files(loader) {
                assert!(usb.path.join(rel).is_file(), "{}/{fs:?}: {rel} missing", loader.name());
            }
            if let Some(set) = loader.payload() {
                for (dest, data) in set.load(&set.find().expect("payload")).unwrap() {
                    assert_eq!(std::fs::read(usb.path.join(dest)).unwrap(), data, "{}: {dest}", loader.name());
                }
            }
            add_marker_config(&usb.path, loader, &marker);
        }
        run("sync", &[]);
        match boot_in_qemu_bios(&disk.backing, &work.path, &marker) {
            Ok(_) => println!("{}/{fs:?}: booted on BIOS", loader.name()),
            Err(log) => {
                // RUFIX_TEST_KEEP_FAILED=<dir> keeps the drive image for a look.
                if let Some(dir) = std::env::var_os("RUFIX_TEST_KEEP_FAILED") {
                    let keep = Path::new(&dir).join(format!("{marker}.img"));
                    run("cp", &["--sparse=always", disk.backing.to_str().unwrap(), keep.to_str().unwrap()]);
                    println!("kept the failed drive image as {}", keep.display());
                }
                panic!("{}/{fs:?}: {marker} never appeared on COM1:\n{log}", loader.name())
            }
        }
    }
}

#[test]
#[ignore]
fn ramdisk_freedos_boots_on_bios_in_qemu() {
    require_root!();
    standalone_boot_case(Loader::FreeDos, &[FileSystem::Fat16, FileSystem::Fat32]);
}

#[test]
#[ignore]
fn ramdisk_reactos_freeldr_boots_on_bios_in_qemu() {
    require_root!();
    standalone_boot_case(Loader::ReactOs, &[FileSystem::Fat16, FileSystem::Fat32]);
}

#[test]
#[ignore]
fn ramdisk_grub4dos_boots_on_bios_in_qemu() {
    require_root!();
    standalone_boot_case(Loader::Grub4Dos, &[FileSystem::Fat16, FileSystem::Fat32, FileSystem::Ntfs]);
}

#[test]
#[ignore]
fn ramdisk_grub2_boots_on_bios_in_qemu() {
    require_root!();
    standalone_boot_case(Loader::Grub2, &[FileSystem::Fat16, FileSystem::Fat32, FileSystem::Ext4]);
}

#[test]
#[ignore]
fn ramdisk_syslinux6_boots_on_bios_in_qemu() {
    require_root!();
    standalone_boot_case(Loader::Syslinux6, &[FileSystem::Fat16, FileSystem::Fat32]);
}

#[test]
#[ignore]
fn ramdisk_syslinux4_boots_on_bios_in_qemu() {
    require_root!();
    standalone_boot_case(Loader::Syslinux4, &[FileSystem::Fat16, FileSystem::Fat32]);
}

/// A missing tool or unsupported file system stops the format before the
/// drive is touched.
#[test]
#[ignore]
fn ramdisk_standalone_boot_refuses_before_touching_disk() {
    require_root!();
    let disk = RamDisk::new(GIB);
    std::fs::OpenOptions::new().write(true).open(&disk.dev).unwrap().write_all(b"UNTOUCHED").unwrap();
    let err = format_drive_only(&standalone_opts(disk.device(), Loader::FreeDos, FileSystem::Ntfs)).unwrap_err();
    assert!(err.to_string().contains("can't boot"), "{err:#}");
    let mut gpt = standalone_opts(disk.device(), Loader::Grub2, FileSystem::Fat32);
    gpt.scheme = PartitionScheme::Gpt;
    assert!(format_drive_only(&gpt).unwrap_err().to_string().contains("MBR"));
    assert_eq!(&read_prefix(&disk.dev, 9), b"UNTOUCHED");
}

// ---------------------------------------------------------------------------
// Windows CA 2023 boot loaders
// ---------------------------------------------------------------------------

const CA2023_BOOTMGFW: &[u8] = b"CA2023 BOOTMGFW_EX MARKER";
const CA2023_BOOTMGR: &[u8] = b"CA2023 BOOTMGR_EX MARKER";
const CA2023_FONT: &[u8] = b"CA2023 SEGOE BOOT FONT";

/// UDF fake Windows ISO built with genisoimage: CA 2011 loaders on the
/// media, a `sources/boot.wim` whose Setup image holds `EFI_EX` + `FONTS_EX`,
/// and an install.wim that records `build`.
fn make_ca2023_iso(dir: &Path, build: u32) -> PathBuf {
    let stage = dir.join("stage");
    let setup = dir.join("setup-tree");
    let os = dir.join("os-tree");
    for d in [
        stage.join("efi/boot"),
        stage.join("efi/microsoft/boot/fonts"),
        stage.join("sources"),
        setup.join("Windows/Boot/EFI_EX"),
        setup.join("Windows/Boot/FONTS_EX"),
        os.join("Windows"),
    ] {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::write(stage.join("efi/boot/bootx64.efi"), b"CA2011 BOOTX64").unwrap();
    std::fs::write(stage.join("bootmgr.efi"), b"CA2011 BOOTMGR.EFI").unwrap();
    std::fs::write(stage.join("bootmgr"), b"MOCK BOOTMGR").unwrap();
    std::fs::write(stage.join("efi/microsoft/boot/fonts/segoe_slboot.ttf"), b"CA2011 FONT").unwrap();
    std::fs::write(setup.join("Windows/Boot/EFI_EX/bootmgfw_EX.efi"), CA2023_BOOTMGFW).unwrap();
    std::fs::write(setup.join("Windows/Boot/EFI_EX/bootmgr_EX.efi"), CA2023_BOOTMGR).unwrap();
    std::fs::write(setup.join("Windows/Boot/FONTS_EX/segoe_slboot_EX.ttf"), CA2023_FONT).unwrap();
    std::fs::write(os.join("Windows/explorer.exe"), noise(256 * 1024, 3)).unwrap();

    let boot = stage.join("sources/boot.wim");
    let boot = boot.to_str().unwrap();
    run("wimlib-imagex", &["capture", setup.to_str().unwrap(), boot, "Microsoft Windows Setup (amd64)", "--boot"]);
    let install = stage.join("sources/install.wim");
    let install = install.to_str().unwrap();
    run("wimlib-imagex", &["capture", os.to_str().unwrap(), install, "Windows 11 Pro"]);
    let prop = format!("WINDOWS/VERSION/BUILD={build}");
    run("wimlib-imagex", &["info", install, "1", "--image-property", &prop]);

    let iso = dir.join("mock-win11.iso");
    run(
        "genisoimage",
        &["-quiet", "-udf", "-R", "-J", "-V", "MOCK_WIN11", "-o", iso.to_str().unwrap(), stage.to_str().unwrap()],
    );
    iso
}

/// Your own answer file is written verbatim, to `$OEM$\Panther` when it has
/// no windowsPE pass and to the root as `autounattend.xml` when it has one.
#[test]
#[ignore]
fn ramdisk_write_places_custom_answer_file_by_its_passes() {
    require_root!();
    let work = RamDir::new();
    let (iso, _) = make_windows_iso(&work.path);
    let report = inspect_iso(&iso, false).unwrap();
    let oobe_only = "<unattend xmlns=\"urn:schemas-microsoft-com:unattend\">\n  <settings pass=\"oobeSystem\"/>\n</unattend>\n";
    let with_pe = oobe_only.replace("oobeSystem", "windowsPE");
    for (xml, rel, other) in [
        (oobe_only.to_string(), "sources/$OEM$/$$/Panther/unattend.xml", "autounattend.xml"),
        (with_pe, "autounattend.xml", "sources/$OEM$/$$/Panther/unattend.xml"),
    ] {
        let file = work.path.join("mine.xml");
        std::fs::write(&file, &xml).unwrap();
        let disk = RamDisk::new(256 * MIB);
        let mut opts = write_opts(&iso, disk.device(), FileSystem::Fat32);
        opts.wue = Some(rufix::options::WindowsUserExperience {
            custom_unattend: Some(file),
            ..Default::default()
        });
        execute_write(&opts, Some(&report)).unwrap_or_else(|e| panic!("write failed: {e:#}"));
        let usb = Mounted::new(&disk.part(1), FileSystem::Fat32, &work.path);
        assert_eq!(std::fs::read_to_string(usb.path.join(rel)).unwrap(), xml);
        assert!(!usb.path.join(other).exists(), "{other} should not be written");
    }
}

fn ca2023_opts(iso: &Path, device: BlockDevice, fs: FileSystem) -> WriteOptions {
    let mut opts = write_opts(iso, device, fs);
    opts.wue = Some(rufix::options::WindowsUserExperience {
        use_ms2023_bootloaders: true,
        ..Default::default()
    });
    opts
}

fn assert_no_leftover_ca2023_temp() {
    let left: Vec<_> = std::fs::read_dir(std::env::temp_dir())
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with(&format!("rufix-ca2023-{}-", std::process::id())))
        .collect();
    assert!(left.is_empty(), "CA 2023 temp files left behind: {left:?}");
}

fn fill_marker(disk: &RamDisk) -> Vec<u8> {
    let marker = noise(4 * MIB as usize, 2023);
    let mut dev = OpenOptions::new().write(true).open(&disk.dev).unwrap();
    dev.write_all(&marker).unwrap();
    dev.sync_all().unwrap();
    marker
}

fn assert_marker_intact(disk: &RamDisk, marker: &[u8]) {
    let mut readback = vec![0u8; marker.len()];
    std::fs::File::open(&disk.dev).unwrap().read_exact(&mut readback).unwrap();
    assert!(readback == marker, "the disk was modified before the write was refused");
}

#[test]
#[ignore]
fn ramdisk_ca2023_write_swaps_in_efi_ex_loaders() {
    require_root!();
    let work = RamDir::new();
    let iso = make_ca2023_iso(&work.path, 26200);
    let iso_hash = sha256_hex(&std::fs::read(&iso).unwrap());
    let report = inspect_iso(&iso, false).unwrap();
    assert!(report.is_windows_iso);

    for fs in [FileSystem::Fat32, FileSystem::Ntfs] {
        let disk = RamDisk::new(GIB);
        execute_write(&ca2023_opts(&iso, disk.device(), fs), Some(&report))
            .unwrap_or_else(|e| panic!("{fs:?} write failed: {e:#}"));
        assert_no_leftover_image_mounts();
        assert_no_leftover_ca2023_temp();

        let part = disk.part(1);
        check_fs(&part, fs);
        let usb = Mounted::new(&part, fs, &work.path);
        assert_eq!(std::fs::read(usb.path.join("efi/boot/bootx64.efi")).unwrap(), CA2023_BOOTMGFW, "{fs:?}");
        assert_eq!(std::fs::read(usb.path.join("bootmgr.efi")).unwrap(), CA2023_BOOTMGR, "{fs:?}");
        assert_eq!(
            std::fs::read(usb.path.join("efi/microsoft/boot/fonts/segoe_slboot.ttf")).unwrap(),
            CA2023_FONT,
            "{fs:?}"
        );
        assert_eq!(std::fs::read(usb.path.join("bootmgr")).unwrap(), b"MOCK BOOTMGR");
        assert_eq!(std::fs::read_dir(usb.path.join("efi/boot")).unwrap().count(), 1, "{fs:?}");
    }
    assert_eq!(sha256_hex(&std::fs::read(&iso).unwrap()), iso_hash, "the source ISO changed");
}

#[test]
#[ignore]
fn ramdisk_ca2023_refuses_build_26100_before_touching_disk() {
    require_root!();
    let work = RamDir::new();
    let iso = make_ca2023_iso(&work.path, 26100);
    let report = inspect_iso(&iso, false).unwrap();
    let disk = RamDisk::new(256 * MIB);
    let marker = fill_marker(&disk);

    let err = execute_write(&ca2023_opts(&iso, disk.device(), FileSystem::Fat32), Some(&report)).unwrap_err();
    let err = format!("{err:#}");
    assert!(err.contains("build 26100") && err.contains("26200"), "{err}");
    assert_marker_intact(&disk, &marker);
    assert_no_leftover_image_mounts();
    assert_no_leftover_ca2023_temp();
}

/// Opt-in: a real pre-25H2 Windows ISO (`RUFIX_TEST_ISO`, e.g. Windows 10
/// 22H2, build 19041/19045, no EFI_EX) must be refused before any write.
#[test]
#[ignore]
fn ramdisk_ca2023_refuses_real_older_windows_iso() {
    require_root!();
    let Some(iso) = std::env::var_os("RUFIX_TEST_ISO").map(PathBuf::from) else {
        eprintln!("skipping: set RUFIX_TEST_ISO=/path/to/Windows.iso to run it");
        return;
    };
    let report = inspect_iso(&iso, false).expect("inspect_iso failed");
    let disk = RamDisk::new(256 * MIB);
    let marker = fill_marker(&disk);
    match execute_write(&ca2023_opts(&iso, disk.device(), FileSystem::Ntfs), Some(&report)) {
        Ok(()) => panic!("{} was accepted; is it really older than build 26200?", iso.display()),
        Err(e) => {
            let err = format!("{e:#}");
            eprintln!("refused as expected: {err}");
            assert!(err.contains("26200") || err.contains("bootmgfw_EX"), "{err}");
        }
    }
    assert_marker_intact(&disk, &marker);
    assert_no_leftover_image_mounts();
    assert_no_leftover_ca2023_temp();
}

// ---------------------------------------------------------------------------
// Ventoy + Oversize Capacity Guard RAM-disk tests
// ---------------------------------------------------------------------------

#[test]
#[ignore]
fn ramdisk_ventoy_flashes_and_verifies_random_iso() {
    require_root!();
    let work = RamDir::new();

    // Generate a 4 MiB random .iso payload in RAM.
    let iso_path = work.path.join("random-live.iso");
    let mut payload = vec![0u8; 4 * MIB as usize];
    let mut state: u64 = 0x5EED_CAFE_BABE_1234;
    for chunk in payload.chunks_mut(8) {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let bytes = state.to_le_bytes();
        for (dst, src) in chunk.iter_mut().zip(bytes.iter()) {
            *dst = *src;
        }
    }
    std::fs::write(&iso_path, &payload).unwrap();
    let expected_sha = sha256_hex(&payload);

    let disk = RamDisk::new(256 * MIB);
    let opts = rufix::ventoy::VentoyOptions {
        device: disk.device(),
        scheme: PartitionScheme::Mbr,
        filesystem: FileSystem::Exfat,
        label: "VENTOY_TST".into(),
        secure_boot: true,
        theme: false,
        images: vec![iso_path.clone()],
        wue: None,
        drivers_dir: None,
        dry_run: false,
    };

    rufix::ventoy::execute_ventoy(&opts).expect("Ventoy flash & verification failed");

    // Verify partition 1 (exFAT data) contains our exact random ISO.
    let part1 = disk.part(1);
    check_fs(&part1, FileSystem::Exfat);
    let mounted = Mounted::new(&part1, FileSystem::Exfat, &work.path);
    let copied = std::fs::read(mounted.path.join("random-live.iso")).unwrap();
    assert_eq!(sha256_hex(&copied), expected_sha, "Ventoy ISO SHA-256 mismatch");
    drop(mounted);

    // Verify partition 2 (VTOYEFI) exists and is a valid FAT16 EFI partition.
    let part2 = disk.part(2);
    check_fs(&part2, FileSystem::Fat16);
}

/// Ventoy without Secure Boot support (`Ventoy2Disk.sh -S`) edits VTOYEFI in
/// a way `fsck.fat` flags; the flash must still verify.
#[test]
#[ignore]
fn ramdisk_ventoy_without_secure_boot_verifies() {
    require_root!();
    let work = RamDir::new();
    let iso = work.path.join("random-live.iso");
    std::fs::write(&iso, noise(MIB as usize, 43)).unwrap();
    let disk = RamDisk::new(128 * MIB);
    let opts = rufix::ventoy::VentoyOptions {
        device: disk.device(),
        scheme: PartitionScheme::Mbr,
        filesystem: FileSystem::Exfat,
        label: "VENTOY_TST".into(),
        secure_boot: false,
        theme: false,
        images: vec![iso],
        wue: None,
        drivers_dir: None,
        dry_run: false,
    };
    rufix::ventoy::execute_ventoy(&opts).expect("Ventoy -S flash failed verification");
}

fn local_account_wue() -> rufix::options::WindowsUserExperience {
    let mut wue = rufix::options::WindowsUserExperience::default();
    wue.bypass_online_account = true;
    wue.create_local_account = true;
    wue.local_username = "gatetest".into();
    wue.disable_data_collection = true;
    wue
}

/// Ventoy + a Windows ISO + Windows setup options: the answer file and
/// ventoy.json land on partition 1, list only the Windows ISO, and carry the
/// windowsPE pass that Windows Setup needs to accept the file under Ventoy.
#[test]
#[ignore]
fn ramdisk_ventoy_writes_windows_answer_file() {
    require_root!();
    let work = RamDir::new();
    let (win_iso, _) = make_windows_iso(&work.path);
    let other_iso = work.path.join("random-live.iso");
    std::fs::write(&other_iso, noise(MIB as usize, 41)).unwrap();
    let drivers = work.path.join("drivers");
    std::fs::create_dir_all(drivers.join("net")).unwrap();
    std::fs::write(drivers.join("net/mock.inf"), b"; mock driver\r\n").unwrap();

    let disk = RamDisk::new(256 * MIB);
    let opts = rufix::ventoy::VentoyOptions {
        device: disk.device(),
        scheme: PartitionScheme::Mbr,
        filesystem: FileSystem::Exfat,
        label: "VENTOY_TST".into(),
        secure_boot: true,
        theme: false,
        images: vec![win_iso.clone(), other_iso.clone()],
        wue: Some(local_account_wue()),
        drivers_dir: Some(drivers.clone()),
        dry_run: false,
    };
    rufix::ventoy::execute_ventoy(&opts).expect("Ventoy flash with answer file failed");

    let part1 = disk.part(1);
    check_fs(&part1, FileSystem::Exfat);
    let mounted = Mounted::new(&part1, FileSystem::Exfat, &work.path);
    let json: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(mounted.path.join("ventoy/ventoy.json")).unwrap(),
    )
    .expect("ventoy.json is not valid JSON");
    let entries = json["auto_install"].as_array().unwrap();
    assert_eq!(entries.len(), 1, "only the Windows ISO gets a template: {json}");
    assert_eq!(entries[0]["image"], "/mock-windows.iso");
    assert_eq!(entries[0]["template"][0], "/ventoy/script/rufix-amd64.xml");
    assert_eq!(entries[0]["autosel"], 1);

    let xml = std::fs::read_to_string(mounted.path.join("ventoy/script/rufix-amd64.xml")).unwrap();
    assert!(xml.contains("<settings pass=\"windowsPE\">"), "{xml}");
    assert!(xml.contains("<Key />"), "{xml}");
    assert!(xml.contains("<Name>gatetest</Name>"), "{xml}");
    assert!(xml.contains("BypassNRO"), "{xml}");
    assert!(mounted.path.join("mock-windows.iso").is_file());
    assert!(mounted.path.join("random-live.iso").is_file());
    assert_eq!(
        std::fs::read(mounted.path.join("$WinPEDriver$/net/mock.inf")).unwrap(),
        b"; mock driver\r\n"
    );
    drop(mounted);
    check_fs(&disk.part(2), FileSystem::Fat16);
}

/// Options Ventoy cannot apply, or WUE options with no Windows ISO queued,
/// are refused before the disk is touched.
#[test]
#[ignore]
fn ramdisk_ventoy_refuses_bad_windows_options_before_touching_disk() {
    require_root!();
    let work = RamDir::new();
    let (win_iso, _) = make_windows_iso(&work.path);
    let other_iso = work.path.join("random-live.iso");
    std::fs::write(&other_iso, noise(MIB as usize, 42)).unwrap();
    let disk = RamDisk::new(128 * MIB);
    let marker = fill_marker(&disk);

    let mut silent = local_account_wue();
    silent.silent_install = true;
    for (images, wue) in [
        (vec![win_iso.clone()], silent),
        (vec![other_iso.clone()], local_account_wue()),
    ] {
        let opts = rufix::ventoy::VentoyOptions {
            device: disk.device(),
            scheme: PartitionScheme::Mbr,
            filesystem: FileSystem::Exfat,
            label: "VENTOY_TST".into(),
            secure_boot: true,
            theme: false,
            images,
            wue: Some(wue),
            drivers_dir: None,
            dry_run: false,
        };
        assert!(rufix::ventoy::execute_ventoy(&opts).is_err());
        assert_marker_intact(&disk, &marker);
    }
}

#[test]
#[ignore]
fn ramdisk_oversize_image_refused_before_touching_disk() {
    require_root!();
    let work = RamDir::new();
    let disk = RamDisk::new(128 * MIB);
    let marker = fill_marker(&disk);

    // Create a sparse 200 MiB .iso file in RAM (> 128 MiB drive).
    let big_iso = work.path.join("huge.iso");
    let f = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&big_iso)
        .unwrap();
    f.set_len(200 * MIB).unwrap();
    drop(f);

    // 1. DD write must refuse before touching disk.
    let mut write_opts = rufix::writer::write_options_from_config(
        &rufix::options::RufusJobConfig {
            iso_path: Some(big_iso.clone()),
            write_mode: WriteMode::DdImage,
            ..Default::default()
        },
        disk.device(),
    );
    write_opts.write_mode = WriteMode::DdImage;
    let dd_err = execute_write(&write_opts, None).unwrap_err();
    assert!(
        format!("{dd_err:#}").contains("too large"),
        "expected oversize error, got: {dd_err:#}"
    );
    assert_marker_intact(&disk, &marker);

    // 2. Ventoy must also refuse before touching disk.
    let ventoy_opts = rufix::ventoy::VentoyOptions {
        device: disk.device(),
        scheme: PartitionScheme::Mbr,
        filesystem: FileSystem::Exfat,
        label: "Ventoy".into(),
        secure_boot: true,
        theme: false,
        images: vec![big_iso],
        wue: None,
        drivers_dir: None,
        dry_run: false,
    };
    let v_err = rufix::ventoy::execute_ventoy(&ventoy_opts).unwrap_err();
    assert!(
        format!("{v_err:#}").contains("exceed usable drive capacity"),
        "expected Ventoy capacity error, got: {v_err:#}"
    );
    assert_marker_intact(&disk, &marker);
}
