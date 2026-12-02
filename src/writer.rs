use crate::devices::BlockDevice;
use crate::iso::{IsoReport, PartitionScheme, TargetFilesystem};
use crate::profile::RufixProfile;
use crate::unattend::generate_unattend_xml;
use anyhow::{Context, Result};
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const GPT_BASIC_DATA_GUID: &str = "EBD0A0A2-B9E5-4433-87C0-68B6B72699C7";
const GPT_LINUX_FS_GUID: &str = "0FC63DAF-8483-4772-8E79-3D69D8477DE4";
const GPT_EFI_SYSTEM_GUID: &str = "C12A7328-F81F-11D2-BA4B-00A0C93EC93B";
const FALLBACK_BIN_DIRS: &[&str] = &["/sbin", "/usr/sbin", "/bin", "/usr/bin"];

/// Locate an external utility even on distributions where `/sbin` (util-linux,
/// e2fsprogs, ...) is deliberately absent from a normal user's `PATH`.
///
/// Directories from `$PATH` are searched first; the classic system binary
/// directories are always appended. If nothing is found, the bare name is
/// returned so `Command` can still produce a useful error message.
pub fn find_binary(name: &str) -> PathBuf {
    if name.contains(std::path::MAIN_SEPARATOR) {
        return PathBuf::from(name);
    }

    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(path_var) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path_var));
    }
    for fallback in FALLBACK_BIN_DIRS {
        let dir = PathBuf::from(fallback);
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }

    for dir in dirs {
        let candidate = dir.join(name);
        if is_executable_file(&candidate) {
            return candidate;
        }
    }
    PathBuf::from(name)
}

#[cfg(unix)]
fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .map(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable_file(path: &Path) -> bool {
    path.is_file()
}

/// Derive the parent disk device from a partition node, e.g.
/// `/dev/sdb1 -> /dev/sdb`, `/dev/nvme0n1p1 -> /dev/nvme0n1`.
fn device_for_partition(part_path: &str) -> Option<String> {
    let path = Path::new(part_path);
    let name = path.file_name()?.to_str()?;
    let bytes = name.as_bytes();

    let mut end = bytes.len();
    while end > 0 && bytes[end - 1].is_ascii_digit() {
        end -= 1;
    }
    if end == 0 || end == bytes.len() {
        return None;
    }

    // nvme0n1p1 / mmcblk0p1 -> drop the partition separator `p`.
    let mut base_end = end;
    if bytes[base_end - 1] == b'p'
        && base_end >= 2
        && bytes[base_end - 2].is_ascii_digit()
    {
        base_end -= 1;
    }
    let base = &name[..base_end];
    let parent = path.parent().unwrap_or_else(|| Path::new("/dev"));
    Some(parent.join(base).to_string_lossy().to_string())
}

/// Re-read the partition table after `sfdisk` and wait until the kernel has
/// materialised the partition device node. Disk utilities are best-effort; a
/// missing `partprobe`/`udevadm` does not fail the write, a missing device
/// node within `timeout` does.
pub fn wait_for_partition_node(part_path: &str, timeout: Duration) -> Result<()> {
    // Re-probing is advisory: silence `partprobe`/`udevadm` diagnostics and
    // rely on the device-node poll below as the authoritative result.
    let probe = |maybe_dev: Option<&str>| {
        let mut cmd = Command::new(find_binary("partprobe"));
        if let Some(dev) = maybe_dev {
            cmd.arg(dev);
        }
        let _ = cmd.stdout(Stdio::null()).stderr(Stdio::null()).status();
    };
    match device_for_partition(part_path) {
        Some(dev) => probe(Some(&dev)),
        None => probe(None),
    }
    let _ = Command::new(find_binary("udevadm"))
        .args(["settle"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();

    let start = Instant::now();
    while !Path::new(part_path).exists() {
        if start.elapsed() >= timeout {
            anyhow::bail!(
                "partition node {} did not appear within {} ms",
                part_path,
                timeout.as_millis()
            );
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct FormatOnlyOptions {
    pub device: BlockDevice,
    pub scheme: PartitionScheme,
    pub filesystem: TargetFilesystem,
    pub label: String,
    pub use_uefi_ntfs: bool,
    pub uefi_ntfs_img: Option<PathBuf>,
    pub dry_run: bool,
}

/// Human-readable, ordered plan for a format-only operation.
pub fn build_format_plan(opts: &FormatOnlyOptions) -> Vec<WriteStep> {
    let mut steps = Vec::new();

    let mounted: Vec<String> = opts
        .device
        .partitions
        .iter()
        .flat_map(|p| p.mountpoints.iter().cloned())
        .collect();
    if !mounted.is_empty() {
        steps.push(WriteStep {
            title: "Unmount existing partitions".into(),
            detail: format!("umount {}", mounted.join(", ")),
        });
    }

    steps.push(WriteStep {
        title: "Wipe stale signatures and clear MBR/GPT".into(),
        detail: format!(
            "wipefs -a {} then zero first/last 2 MiB of {}",
            opts.device.path, opts.device.path
        ),
    });

    steps.push(WriteStep {
        title: "Create partition table".into(),
        detail: format!(
            "{:?} on {}: one {:?} data partition{}",
            opts.scheme,
            opts.device.path,
            opts.filesystem,
            if opts.use_uefi_ntfs {
                " plus a 1 MiB EFI System Partition for UEFI:NTFS"
            } else {
                ""
            }
        ),
    });

    steps.push(WriteStep {
        title: "Format main partition".into(),
        detail: format!(
            "Format {} as {:?} with label '{}'",
            partition_path(&opts.device.path, 1),
            opts.filesystem,
            sanitize_volume_label(&opts.label, opts.filesystem)
        ),
    });

    if opts.use_uefi_ntfs {
        let img = opts
            .uefi_ntfs_img
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "<provide --uefi-ntfs-img path>".into());
        steps.push(WriteStep {
            title: "Write UEFI:NTFS boot partition".into(),
            detail: format!("Write {} to {}", img, partition_path(&opts.device.path, 2)),
        });
    }

    steps.push(WriteStep {
        title: "Sync and finish".into(),
        detail: "Flush caches (`sync`)".into(),
    });

    steps
}

/// Format a drive without writing an ISO. Refuses system disks, supports a
/// non-destructive `--dry-run`, and mirrors the write path's safety checks.
pub fn format_drive_only(opts: &FormatOnlyOptions) -> Result<()> {
    if opts.device.has_system_mount {
        anyhow::bail!(
            "REFUSED: {} contains a mounted system filesystem (/, /boot, /home, etc.)",
            opts.device.path
        );
    }

    let plan = build_format_plan(opts);
    if opts.dry_run {
        println!("[DRY RUN] Planned format operations (no disk writes performed):");
        for (i, step) in plan.iter().enumerate() {
            println!("  {}. {} — {}", i + 1, step.title, step.detail);
        }
        return Ok(());
    }

    ensure_root()?;
    unmount_child_partitions(&opts.device)?;

    prepare_disk(
        &opts.device.path,
        opts.device.size_bytes,
        opts.scheme,
        opts.filesystem,
        opts.use_uefi_ntfs,
    )?;

    let part1 = partition_path(&opts.device.path, 1);
    wait_for_partition_node(&part1, Duration::from_secs(10))?;
    let label = sanitize_volume_label(&opts.label, opts.filesystem);
    format_partition(&part1, opts.filesystem, &label)?;

    if opts.use_uefi_ntfs {
        let uefi_img = opts.uefi_ntfs_img.as_ref().context(
            "UEFI:NTFS partition enabled, but no --uefi-ntfs-img path was supplied",
        )?;
        let part2 = partition_path(&opts.device.path, 2);
        wait_for_partition_node(&part2, Duration::from_secs(10))?;
        write_dd_image(uefi_img, &part2)?;
    }

    run_checked("sync", &[])?;
    Ok(())
}

#[derive(Debug, Clone)]
pub struct WriteOptions {
    pub iso_path: PathBuf,
    pub device: BlockDevice,
    pub scheme: PartitionScheme,
    pub filesystem: TargetFilesystem,
    pub label: String,
    pub use_uefi_ntfs: bool,
    pub uefi_ntfs_img: Option<PathBuf>,
    pub dd_mode: bool,
    pub profile: Option<RufixProfile>,
    pub drivers_dir: Option<PathBuf>,
    pub dry_run: bool,
}

#[derive(Debug, Clone)]
pub struct WriteStep {
    pub title: String,
    pub detail: String,
}

/// Build the ordered Rufus-style write plan for review and execution.
pub fn build_write_plan(opts: &WriteOptions, iso_report: Option<&IsoReport>) -> Vec<WriteStep> {
    let mut steps = Vec::new();

    if !opts.device.partitions.is_empty() {
        let mounted: Vec<String> = opts
            .device
            .partitions
            .iter()
            .flat_map(|p| p.mountpoints.iter().cloned())
            .collect();
        if !mounted.is_empty() {
            steps.push(WriteStep {
                title: "Unmount existing partitions".into(),
                detail: format!("umount {}", mounted.join(", ")),
            });
        }
    }

    if opts.dd_mode {
        steps.push(WriteStep {
            title: "Stream raw image (DD mode)".into(),
            detail: format!(
                "Write {} directly to {} (4 MiB blocks + fsync)",
                opts.iso_path.display(),
                opts.device.path
            ),
        });
        return steps;
    }

    steps.push(WriteStep {
        title: "Clear MBR and primary/backup GPT headers".into(),
        detail: format!("Zero first 2 MiB and last 2 MiB of {}", opts.device.path),
    });

    let layout_desc = match (opts.scheme, opts.use_uefi_ntfs) {
        (PartitionScheme::Gpt, true) => format!(
            "GPT on {}: Partition 1 = {:?} (main data), Partition 2 = 1 MiB FAT (UEFI:NTFS at disk end)",
            opts.device.path, opts.filesystem
        ),
        (PartitionScheme::Gpt, false) => format!(
            "GPT on {}: Partition 1 = {:?} (1 MiB aligned)",
            opts.device.path, opts.filesystem
        ),
        (PartitionScheme::Mbr, true) => format!(
            "MBR on {}: Partition 1 = {:?} (bootable), Partition 2 = 1 MiB FAT (UEFI:NTFS at disk end)",
            opts.device.path, opts.filesystem
        ),
        (PartitionScheme::Mbr, false) => format!(
            "MBR on {}: Partition 1 = {:?} (bootable)",
            opts.device.path, opts.filesystem
        ),
    };
    steps.push(WriteStep {
        title: "Create partition table".into(),
        detail: layout_desc,
    });

    let part1 = partition_path(&opts.device.path, 1);
    let label = sanitize_volume_label(&opts.label, opts.filesystem);
    steps.push(WriteStep {
        title: "Format main partition".into(),
        detail: format!(
            "Format {} as {:?} with label '{}'",
            part1, opts.filesystem, label
        ),
    });

    if opts.use_uefi_ntfs {
        let part2 = partition_path(&opts.device.path, 2);
        let img = opts
            .uefi_ntfs_img
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "<provide --uefi-ntfs-img path>".into());
        steps.push(WriteStep {
            title: "Write UEFI:NTFS boot partition".into(),
            detail: format!("Write {} to {}", img, part2),
        });
    }

    steps.push(WriteStep {
        title: "Extract ISO contents".into(),
        detail: format!(
            "Mount {} and extract {} via 7z{}",
            part1,
            opts.iso_path.display(),
            iso_report
                .filter(|r| r.has_file_over_4gb && opts.filesystem == TargetFilesystem::Fat32)
                .map(|_| " (WARNING: >4 GiB file detected; FAT32 requires WIM splitting!)")
                .unwrap_or("")
        ),
    });

    if let Some(profile) = &opts.profile {
        steps.push(WriteStep {
            title: "Write unattended answer file".into(),
            detail: format!(
                "Generate {} from profile '{}' into USB root",
                profile.xml_filename(),
                profile.name
            ),
        });
    }

    if let Some(drivers) = &opts.drivers_dir {
        steps.push(WriteStep {
            title: "Copy extra Windows drivers".into(),
            detail: format!("Copy {} -> <USB>/$WinPEDriver$", drivers.display()),
        });
    }

    steps.push(WriteStep {
        title: "Sync and unmount".into(),
        detail: format!("Flush caches (`sync`) and cleanly unmount {}", part1),
    });

    steps
}

/// Execute the write plan on Linux. Refuses to touch system disks and requires root unless `--dry-run`.
pub fn execute_write(opts: &WriteOptions, iso_report: Option<&IsoReport>) -> Result<()> {
    if opts.device.has_system_mount {
        anyhow::bail!(
            "REFUSED: {} contains a mounted system filesystem (/, /boot, /home, etc.)",
            opts.device.path
        );
    }

    let plan = build_write_plan(opts, iso_report);
    if opts.dry_run {
        println!("[DRY RUN] Planned operations (no disk writes performed):");
        for (i, step) in plan.iter().enumerate() {
            println!("  {}. {} — {}", i + 1, step.title, step.detail);
        }
        return Ok(());
    }

    ensure_root()?;

    unmount_child_partitions(&opts.device)?;

    if opts.dd_mode {
        return write_dd_image(&opts.iso_path, &opts.device.path);
    }

    // Clear stale signatures (hybrid ISO/GPT leftovers) and MBR+GPT headers.
    prepare_disk(
        &opts.device.path,
        opts.device.size_bytes,
        opts.scheme,
        opts.filesystem,
        opts.use_uefi_ntfs,
    )?;

    let part1 = partition_path(&opts.device.path, 1);
    wait_for_partition_node(&part1, Duration::from_secs(10))?;
    let label = sanitize_volume_label(&opts.label, opts.filesystem);

    // 4. Format main partition
    format_partition(&part1, opts.filesystem, &label)?;

    // 5. Write UEFI:NTFS partition if enabled
    if opts.use_uefi_ntfs {
        let uefi_img = opts.uefi_ntfs_img.as_ref().context(
            "UEFI:NTFS partition enabled, but no --uefi-ntfs-img path was supplied",
        )?;
        let part2 = partition_path(&opts.device.path, 2);
        wait_for_partition_node(&part2, Duration::from_secs(10))?;
        write_dd_image(uefi_img, &part2)?;
    }

    // 6. Mount main partition to temporary mountpoint and extract ISO
    let mount_dir = std::env::temp_dir().join(format!("rufix-mnt-{}", std::process::id()));
    std::fs::create_dir_all(&mount_dir)?;
    let mount_result = mount_partition(&part1, &mount_dir, opts.filesystem);

    let extract_res = match mount_result {
        Ok(()) => (|| -> Result<()> {
            let out_arg = format!("-o{}", mount_dir.display());
            run_checked(
                "7z",
                &["x", "-y", &out_arg, &opts.iso_path.to_string_lossy()],
            )?;

            // 7. Write autounattend.xml (or notautounattend.xml)
            if let Some(profile) = &opts.profile {
                let xml = generate_unattend_xml(profile);
                let xml_path = mount_dir.join(profile.xml_filename());
                std::fs::write(&xml_path, xml)
                    .with_context(|| format!("failed to write {}", xml_path.display()))?;
            }

            // 8. Optional extra drivers into $WinPEDriver$
            if let Some(drivers_src) = &opts.drivers_dir {
                let dst = mount_dir.join("$WinPEDriver$");
                std::fs::create_dir_all(&dst)?;
                run_checked(
                    "cp",
                    &[
                        "-r",
                        &format!("{}/.", drivers_src.display()),
                        &dst.to_string_lossy(),
                    ],
                )?;
            }

            run_checked("sync", &[])?;
            Ok(())
        })(),
        Err(e) => Err(e),
    };

    let _ = Command::new(find_binary("umount")).arg(&mount_dir).status();
    let _ = std::fs::remove_dir(&mount_dir);

    extract_res
}

/// Mount a target partition; on NTFS, fall back to `ntfs-3g` when the
/// in-kernel driver is unavailable (common with out-of-tree ntfs3 modules).
fn mount_partition(part_path: &str, mount_dir: &Path, fs: TargetFilesystem) -> Result<()> {
    let mountpoint = mount_dir.to_string_lossy().to_string();
    match run_checked("mount", &[part_path, &mountpoint]) {
        Ok(()) => Ok(()),
        Err(mount_err) if fs == TargetFilesystem::Ntfs => {
            run_checked("ntfs-3g", &[part_path, &mountpoint]).with_context(|| {
                format!(
                    "`mount` failed ({mount_err}); ntfs-3g fallback also failed"
                )
            })
        }
        Err(e) => Err(e),
    }
}

pub fn partition_path(disk_path: &str, part_num: u8) -> String {
    let needs_p = disk_path
        .chars()
        .last()
        .map(|c| c.is_ascii_digit())
        .unwrap_or(false);
    if needs_p {
        format!("{}p{}", disk_path, part_num)
    } else {
        format!("{}{}", disk_path, part_num)
    }
}

pub fn sanitize_volume_label(label: &str, fs: TargetFilesystem) -> String {
    let max_len = match fs {
        TargetFilesystem::Fat32 | TargetFilesystem::Exfat => 11,
        TargetFilesystem::Ext4 => 16,
        TargetFilesystem::Ntfs => 32,
    };
    let cleaned: String = label
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-' || *c == ' ')
        .take(max_len)
        .collect();
    if cleaned.trim().is_empty() {
        "RUFIX".to_string()
    } else if fs == TargetFilesystem::Fat32 {
        cleaned.trim().to_ascii_uppercase()
    } else {
        cleaned.trim().to_string()
    }
}

fn ensure_root() -> Result<()> {
    let uid = Command::new(find_binary("id"))
        .arg("-u")
        .output()
        .context("failed to check current UID")?;
    let uid_str = String::from_utf8_lossy(&uid.stdout);
    if uid_str.trim() != "0" {
        anyhow::bail!(
            "writing to block devices requires root privileges. Re-run with `sudo` or `pkexec` (or pass `--dry-run` to preview)."
        );
    }
    Ok(())
}

fn unmount_child_partitions(device: &BlockDevice) -> Result<()> {
    for part in &device.partitions {
        for mp in &part.mountpoints {
            run_checked("umount", &[mp])?;
        }
    }
    Ok(())
}

/// Remove stale filesystem signatures (iso9660/hybrid ISO, old GPT, RAID,
/// swap, ...) before rewriting headers. Best-effort by design: some tiny
/// media have no signatures at all, which `wipefs` reports as a no-op.
fn wipe_existing_signatures(device_path: &str) {
    match Command::new(find_binary("wipefs"))
        .args(["-a", device_path])
        .status()
    {
        Ok(status) if status.success() => {}
        Ok(status) => eprintln!(
            "warning: `wipefs -a {}` exited with {}; continuing",
            device_path, status
        ),
        Err(e) => eprintln!("warning: could not run `wipefs`: {}; continuing", e),
    }
}

fn prepare_disk(
    device_path: &str,
    disk_size: u64,
    scheme: PartitionScheme,
    fs: TargetFilesystem,
    use_uefi_ntfs: bool,
) -> Result<()> {
    wipe_existing_signatures(device_path);
    clear_mbr_and_gpt(device_path, disk_size)?;
    partition_disk(device_path, disk_size, scheme, fs, use_uefi_ntfs)
}

fn clear_mbr_and_gpt(device_path: &str, disk_size: u64) -> Result<()> {
    let mut f = OpenOptions::new()
        .write(true)
        .open(device_path)
        .with_context(|| format!("failed to open {} for clearing headers", device_path))?;

    let zeros = vec![0u8; 2 * 1024 * 1024];
    f.seek(SeekFrom::Start(0))?;
    f.write_all(&zeros)?;

    if disk_size > 4 * 1024 * 1024 {
        f.seek(SeekFrom::Start(disk_size - 2 * 1024 * 1024))?;
        f.write_all(&zeros)?;
    }
    f.sync_all()?;
    Ok(())
}

fn partition_disk(
    device_path: &str,
    disk_size: u64,
    scheme: PartitionScheme,
    fs: TargetFilesystem,
    use_uefi_ntfs: bool,
) -> Result<()> {
    let script = build_sfdisk_script(disk_size, scheme, fs, use_uefi_ntfs);
    let mut child = Command::new(find_binary("sfdisk"))
        .args(["--wipe", "always", device_path])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("failed to spawn `sfdisk`")?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(script.as_bytes())?;
    }
    let out = child.wait_with_output()?;
    if !out.status.success() {
        anyhow::bail!(
            "`sfdisk` failed on {}: {}",
            device_path,
            String::from_utf8_lossy(&out.stderr)
        );
    }
    Ok(())
}

pub fn build_sfdisk_script(
    disk_size: u64,
    scheme: PartitionScheme,
    fs: TargetFilesystem,
    use_uefi_ntfs: bool,
) -> String {
    let sector_size = 512u64;
    let total_sectors = disk_size / sector_size;
    let start_sector = 2048u64; // 1 MiB alignment
    let uefi_ntfs_sectors = 2048u64; // 1 MiB for uefi-ntfs.img
    let gpt_backup_sectors = 64u64;

    let main_guid = if fs == TargetFilesystem::Ext4 {
        GPT_LINUX_FS_GUID
    } else {
        GPT_BASIC_DATA_GUID
    };

    match scheme {
        PartitionScheme::Gpt => {
            let mut s = String::from("label: gpt\nunit: sectors\n");
            if use_uefi_ntfs && total_sectors > start_sector + uefi_ntfs_sectors + gpt_backup_sectors {
                let main_size = total_sectors - start_sector - uefi_ntfs_sectors - gpt_backup_sectors;
                let uefi_start = start_sector + main_size;
                s.push_str(&format!(
                    "start={start_sector}, size={main_size}, type={main_guid}, name=\"Main Data Partition\"\n"
                ));
                s.push_str(&format!(
                    "start={uefi_start}, size={uefi_ntfs_sectors}, type={GPT_EFI_SYSTEM_GUID}, name=\"UEFI:NTFS\"\n"
                ));
            } else {
                s.push_str(&format!(
                    "start={start_sector}, type={main_guid}, name=\"Main Data Partition\"\n"
                ));
            }
            s
        }
        PartitionScheme::Mbr => {
            let mbr_type = match fs {
                TargetFilesystem::Fat32 => "c",
                TargetFilesystem::Ntfs | TargetFilesystem::Exfat => "7",
                TargetFilesystem::Ext4 => "83",
            };
            let mut s = String::from("label: dos\nunit: sectors\n");
            if use_uefi_ntfs && total_sectors > start_sector + uefi_ntfs_sectors {
                let main_size = total_sectors - start_sector - uefi_ntfs_sectors;
                let uefi_start = start_sector + main_size;
                s.push_str(&format!(
                    "start={start_sector}, size={main_size}, type={mbr_type}, bootable\n"
                ));
                s.push_str(&format!(
                    "start={uefi_start}, size={uefi_ntfs_sectors}, type=ef\n"
                ));
            } else {
                s.push_str(&format!(
                    "start={start_sector}, type={mbr_type}, bootable\n"
                ));
            }
            s
        }
    }
}

fn format_partition(part_path: &str, fs: TargetFilesystem, label: &str) -> Result<()> {
    match fs {
        TargetFilesystem::Fat32 => run_checked("mkfs.fat", &["-F", "32", "-n", label, part_path]),
        TargetFilesystem::Ntfs => run_checked("mkfs.ntfs", &["-Q", "-F", "-L", label, part_path]),
        TargetFilesystem::Exfat => run_checked("mkfs.exfat", &["-L", label, part_path]),
        TargetFilesystem::Ext4 => run_checked("mkfs.ext4", &["-F", "-L", label, part_path]),
    }
}

/// Stream an image to a raw device or partition in 4 MiB blocks with fsync.
pub fn write_dd_image(src: &Path, dst_device: &str) -> Result<()> {
    let mut input =
        File::open(src).with_context(|| format!("failed to open image {}", src.display()))?;
    let mut output = OpenOptions::new()
        .write(true)
        .open(dst_device)
        .with_context(|| format!("failed to open device {} for writing", dst_device))?;

    let mut buf = vec![0u8; 4 * 1024 * 1024];
    loop {
        let n = input.read(&mut buf)?;
        if n == 0 {
            break;
        }
        output.write_all(&buf[..n])?;
    }
    output.sync_all()?;
    Ok(())
}

fn run_checked(program: &str, args: &[&str]) -> Result<()> {
    let exe = find_binary(program);
    let status = Command::new(&exe)
        .args(args)
        .status()
        .with_context(|| format!("failed to execute `{}` ({})", program, exe.display()))?;
    if !status.success() {
        anyhow::bail!("`{} {}` exited with {}", program, args.join(" "), status);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partition_naming_handles_sdx_and_nvme() {
        assert_eq!(partition_path("/dev/sdb", 1), "/dev/sdb1");
        assert_eq!(partition_path("/dev/nvme0n1", 2), "/dev/nvme0n1p2");
        assert_eq!(partition_path("/dev/mmcblk0", 1), "/dev/mmcblk0p1");
    }

    #[test]
    fn gpt_sfdisk_script_includes_uefi_ntfs_partition() {
        let script = build_sfdisk_script(
            32 * 1024 * 1024 * 1024,
            PartitionScheme::Gpt,
            TargetFilesystem::Ntfs,
            true,
        );
        assert!(script.contains("label: gpt"));
        assert!(script.contains("Main Data Partition"));
        assert!(script.contains("UEFI:NTFS"));
        assert!(script.contains("C12A7328-F81F-11D2-BA4B-00A0C93EC93B"));
    }

    #[test]
    fn volume_label_sanitizes_for_fat32() {
        assert_eq!(
            sanitize_volume_label("Windows 11 Pro!", TargetFilesystem::Fat32),
            "WINDOWS 11"
        );
    }

    #[test]
    fn find_binary_searches_fallback_system_dirs() {
        // /sbin and /usr/sbin are frequently missing from $PATH; utilities
        // such as sfdisk live there.
        let sfdisk = find_binary("sfdisk");
        assert!(sfdisk.exists(), "sfdisk not found at {}", sfdisk.display());
        assert!(find_binary("sh").exists());
        assert_eq!(find_binary("/dev/null"), PathBuf::from("/dev/null"));
    }

    #[test]
    fn device_for_partition_handles_common_naming_schemes() {
        assert_eq!(
            device_for_partition("/dev/sdb1").as_deref(),
            Some("/dev/sdb")
        );
        assert_eq!(
            device_for_partition("/dev/nvme0n1p2").as_deref(),
            Some("/dev/nvme0n1")
        );
        assert_eq!(
            device_for_partition("/dev/mmcblk0p1").as_deref(),
            Some("/dev/mmcblk0")
        );
    }

    #[test]
    fn ext4_uses_linux_gpt_guid_and_mbr_type_83() {
        let gpt = build_sfdisk_script(
            32 * 1024 * 1024 * 1024,
            PartitionScheme::Gpt,
            TargetFilesystem::Ext4,
            false,
        );
        assert!(gpt.contains("0FC63DAF-8483-4772-8E79-3D69D8477DE4"));
        assert!(!gpt.contains("EBD0A0A2-B9E5-4433-87C0-68B6B72699C7"));

        let mbr = build_sfdisk_script(
            32 * 1024 * 1024 * 1024,
            PartitionScheme::Mbr,
            TargetFilesystem::Ext4,
            false,
        );
        assert!(mbr.contains("type=83"));

        let fat32 = build_sfdisk_script(
            32 * 1024 * 1024 * 1024,
            PartitionScheme::Mbr,
            TargetFilesystem::Fat32,
            false,
        );
        assert!(fat32.contains("type=c"));
    }
}
