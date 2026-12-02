use crate::devices::BlockDevice;
use crate::iso::{IsoReport, PartitionScheme, TargetFilesystem};
use crate::profile::RufixProfile;
use crate::unattend::generate_unattend_xml;
use anyhow::{Context, Result};
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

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

    // 1. Unmount any mounted child partitions
    for part in &opts.device.partitions {
        for mp in &part.mountpoints {
            run_checked("umount", &[mp])?;
        }
    }

    if opts.dd_mode {
        return write_dd_image(&opts.iso_path, &opts.device.path);
    }

    // 2. Clear MBR + primary & backup GPT headers (Rufus ClearMBRGPT equivalent)
    clear_mbr_and_gpt(&opts.device.path, opts.device.size_bytes)?;

    // 3. Partition disk via sfdisk
    partition_disk(
        &opts.device.path,
        opts.device.size_bytes,
        opts.scheme,
        opts.filesystem,
        opts.use_uefi_ntfs,
    )?;

    // Let the kernel re-read the partition table
    let _ = Command::new("partprobe").arg(&opts.device.path).status();
    std::thread::sleep(std::time::Duration::from_millis(800));

    let part1 = partition_path(&opts.device.path, 1);
    let label = sanitize_volume_label(&opts.label, opts.filesystem);

    // 4. Format main partition
    format_partition(&part1, opts.filesystem, &label)?;

    // 5. Write UEFI:NTFS partition if enabled
    if opts.use_uefi_ntfs {
        let uefi_img = opts.uefi_ntfs_img.as_ref().context(
            "UEFI:NTFS partition enabled, but no --uefi-ntfs-img path was supplied",
        )?;
        let part2 = partition_path(&opts.device.path, 2);
        write_dd_image(uefi_img, &part2)?;
    }

    // 6. Mount main partition to temporary mountpoint and extract ISO
    let mount_dir = std::env::temp_dir().join(format!("rufix-mnt-{}", std::process::id()));
    std::fs::create_dir_all(&mount_dir)?;
    run_checked("mount", &[&part1, &mount_dir.to_string_lossy()])?;

    let extract_res = (|| -> Result<()> {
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
    })();

    let _ = Command::new("umount").arg(&mount_dir).status();
    let _ = std::fs::remove_dir(&mount_dir);

    extract_res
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
    let uid = Command::new("id")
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
    let mut child = Command::new("sfdisk")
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

    match scheme {
        PartitionScheme::Gpt => {
            let mut s = String::from("label: gpt\nunit: sectors\n");
            if use_uefi_ntfs && total_sectors > start_sector + uefi_ntfs_sectors + gpt_backup_sectors {
                let main_size = total_sectors - start_sector - uefi_ntfs_sectors - gpt_backup_sectors;
                let uefi_start = start_sector + main_size;
                s.push_str(&format!(
                    "start={start_sector}, size={main_size}, type=EBD0A0A2-B9E5-4433-87C0-68B6B72699C7, name=\"Main Data Partition\"\n"
                ));
                s.push_str(&format!(
                    "start={uefi_start}, size={uefi_ntfs_sectors}, type=C12A7328-F81F-11D2-BA4B-00A0C93EC93B, name=\"UEFI:NTFS\"\n"
                ));
            } else {
                s.push_str(&format!(
                    "start={start_sector}, type=EBD0A0A2-B9E5-4433-87C0-68B6B72699C7, name=\"Main Data Partition\"\n"
                ));
            }
            s
        }
        PartitionScheme::Mbr => {
            let mbr_type = match fs {
                TargetFilesystem::Fat32 => "c",
                TargetFilesystem::Ntfs | TargetFilesystem::Exfat => "7",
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
        TargetFilesystem::Ntfs => run_checked("mkfs.ntfs", &["-Q", "-L", label, part_path]),
        TargetFilesystem::Exfat => run_checked("mkfs.exfat", &["-L", label, part_path]),
    }
}

fn write_dd_image(src: &Path, dst_device: &str) -> Result<()> {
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
    let status = Command::new(program)
        .args(args)
        .status()
        .with_context(|| format!("failed to execute `{}`", program))?;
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
}
