//! Linux backend: partitioning, formatting, image writing and safety gates.

use anyhow::{Context, Result};
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

static MOUNT_SEQ: AtomicUsize = AtomicUsize::new(0);

use crate::bios_boot::BiosBootPlan;
use crate::devices::{format_bytes, refuse_system_device, BlockDevice};
use crate::iso::IsoReport;
use crate::options::{
    AdvancedDriveProperties, AdvancedFormatOptions, Architecture, BootSelection, ClusterSize,
    FileSystem, ImageOption, PartitionScheme, RufusJobConfig, TargetSystem, WriteMode,
    WindowsUserExperience, MIB,
};
use crate::wue::{generate_unattend_xml, needs_winpe_pass};

const GPT_BASIC_DATA_GUID: &str = "EBD0A0A2-B9E5-4433-87C0-68B6B72699C7";
const GPT_LINUX_FS_GUID: &str = "0FC63DAF-8483-4772-8E79-3D69D8477DE4";
const GPT_EFI_SYSTEM_GUID: &str = "C12A7328-F81F-11D2-BA4B-00A0C93EC93B";
// `/usr/local` too: pkexec resets PATH without it, and tools built from source
// (like `ms-sys` on Debian/Ubuntu/Fedora) install there.
const FALLBACK_BIN_DIRS: &[&str] = &["/sbin", "/usr/sbin", "/bin", "/usr/bin", "/usr/local/sbin", "/usr/local/bin"];
const SECTOR_SIZE: u64 = 512;
const PART_ALIGN_SECTORS: u64 = 2048; // 1 MiB
const UEFI_NTFS_SECTORS: u64 = crate::uefi_ntfs::IMAGE_BYTES / SECTOR_SIZE; // 1 MiB
const GPT_BACKUP_SECTORS: u64 = 64;
const COPY_CHUNK: usize = 4 * 1024 * 1024;

/// Size of each `.swm` part when `install.wim` is split for a FAT32 target.
/// Comfortably below FAT32's 4 GiB - 1 file limit (wimlib treats the part size
/// as a soft limit, and no single install.wim resource gets near the slack).
pub const WIM_SPLIT_PART_MIB: u64 = 3800;

/// Live progress reported while a write or format job is running.
///
/// Callers can render this however they like (the terminal wizard draws a
/// progress bar, while the GUI / plain CLI can ignore it).
#[derive(Debug, Clone)]
pub enum WriteProgress {
    /// A named phase (partition table, extraction, sync, ...) has started.
    Phase(String),
    /// Completion of the current phase: `fraction` is clamped to `0.0..=1.0`
    /// and `detail` is a human-readable counter such as `1.2 GiB / 4.0 GiB`.
    Progress { fraction: f64, detail: String },
}

/// Callback used by the `*_with_progress` variants.
pub type ProgressCallback<'a> = &'a mut dyn FnMut(WriteProgress);

fn report_fraction(progress: ProgressCallback<'_>, done: u64, total: u64) {
    let fraction = if total == 0 {
        0.0
    } else {
        (done as f64 / total as f64).clamp(0.0, 1.0)
    };
    let detail = if total > 0 {
        format!("{} / {}", format_bytes(done), format_bytes(total))
    } else {
        format_bytes(done)
    };
    progress(WriteProgress::Progress { fraction, detail });
}

/// Return the last `NN%` value in a raw chunk of tool output.
///
/// `7z -bsp1` uses carriage returns / backspaces while overwriting its
/// progress line, so scanning the bytes directly is more reliable than
/// splitting lines.
pub fn last_percent(bytes: &[u8]) -> Option<u8> {
    let mut found = None;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let mut value: u32 = 0;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                value = value.saturating_mul(10).saturating_add((bytes[i] - b'0') as u32);
                i += 1;
            }
            if i < bytes.len() && bytes[i] == b'%' && value <= 100 {
                found = Some(value as u8);
            }
        } else {
            i += 1;
        }
    }
    found
}

/// Tools the AppImage ships next to the `rufix` binary. A copy beside the
/// running executable wins over `$PATH`: under `pkexec` the AppImage stages
/// `rufix` and these tools together in one private `usr/bin`, with their data
/// files in the matching `usr/share/rufix` (see [`bundled_data_dir`]).
const BUNDLED_TOOLS: &[&str] = &["ms-sys", "syslinux", "syslinux4", "grub-install"];

/// `<prefix>/share/rufix/<name>` for the running executable at
/// `<prefix>/bin/`: where the AppImage keeps bundled tools' data files.
pub fn bundled_data_dir(name: &str) -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    Some(exe.parent()?.parent()?.join("share/rufix").join(name))
}

/// The bundled copy of `name` beside `exe`, if `name` is a bundled tool and
/// the copy is there.
fn bundled_tool(exe: &Path, name: &str) -> Option<PathBuf> {
    let sibling = exe.with_file_name(name);
    (BUNDLED_TOOLS.contains(&name) && is_executable_file(&sibling)).then_some(sibling)
}

/// Locate an external utility even when `/sbin` is absent from `$PATH`.
/// Resolved hits are memoized per process to avoid rescanning `$PATH` on every
/// subprocess call.
pub fn find_binary(name: &str) -> PathBuf {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};

    if name.contains(std::path::MAIN_SEPARATOR) {
        return PathBuf::from(name);
    }
    if let Some(bundled) = std::env::current_exe().ok().and_then(|exe| bundled_tool(&exe, name)) {
        return bundled;
    }

    static CACHE: OnceLock<Mutex<HashMap<String, PathBuf>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock() {
        if let Some(hit) = guard.get(name) {
            return hit.clone();
        }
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
            if let Ok(mut guard) = cache.lock() {
                guard.insert(name.to_string(), candidate.clone());
            }
            return candidate;
        }
    }
    PathBuf::from(name)
}

/// Create an exclusive `0700` temporary directory under `/tmp`, retrying on
/// collision so a pre-planted directory or symlink in `/tmp` cannot be hijacked
/// when running as root.
pub(crate) fn create_private_temp_dir(prefix: &str) -> Result<PathBuf> {
    use std::os::unix::fs::DirBuilderExt;
    let base = std::env::temp_dir();
    let pid = std::process::id();
    for _ in 0..64 {
        let seq = MOUNT_SEQ.fetch_add(1, Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0);
        let candidate = base.join(format!("{prefix}-{pid}-{seq}-{nanos:09x}"));
        let mut builder = std::fs::DirBuilder::new();
        builder.mode(0o700);
        match builder.create(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(e).with_context(|| {
                    format!("failed to create private temp directory {}", candidate.display())
                });
            }
        }
    }
    anyhow::bail!("could not allocate an exclusive temporary directory for {prefix}")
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

/// Whether `path` is an executable file (for tool availability checks).
pub(crate) fn is_executable(path: &Path) -> bool {
    is_executable_file(path)
}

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

/// Re-read the partition table and wait until the kernel materialises the node.
/// Short-circuits immediately when the node already exists and bounds
/// `udevadm settle` so unrelated host udev events cannot stall flashing.
pub fn wait_for_partition_node(part_path: &str, timeout: Duration) -> Result<()> {
    if Path::new(part_path).exists() {
        return Ok(());
    }

    let start = Instant::now();
    let parent_dev = device_for_partition(part_path);
    let mut probed = false;
    while !Path::new(part_path).exists() {
        if !probed {
            let mut cmd = Command::new(find_binary("partprobe"));
            if let Some(dev) = &parent_dev {
                cmd.arg(dev);
            }
            let _ = cmd.stdout(Stdio::null()).stderr(Stdio::null()).status();
            let _ = Command::new(find_binary("udevadm"))
                .args([
                    "settle",
                    "--timeout=2",
                    &format!("--exit-if-exists={part_path}"),
                ])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            probed = true;
            if Path::new(part_path).exists() {
                return Ok(());
            }
        }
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

// ---------------------------------------------------------------------------
// Plans
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct WriteStep {
    pub title: String,
    pub detail: String,
}

#[derive(Debug, Clone)]
pub struct FormatOnlyOptions {
    pub device: BlockDevice,
    pub scheme: PartitionScheme,
    pub filesystem: FileSystem,
    pub cluster_size: ClusterSize,
    pub label: String,
    pub use_uefi_ntfs: bool,
    pub uefi_ntfs_img: Option<PathBuf>,
    pub advanced_format: AdvancedFormatOptions,
    /// Boot loader to install after formatting (FreeDOS, Syslinux, ...);
    /// `None` leaves the drive non-bootable.
    pub boot: Option<crate::standalone_boot::Loader>,
    pub dry_run: bool,
}

#[derive(Debug, Clone)]
pub struct WriteOptions {
    pub iso_path: PathBuf,
    pub device: BlockDevice,
    pub scheme: PartitionScheme,
    pub target: TargetSystem,
    pub filesystem: FileSystem,
    pub cluster_size: ClusterSize,
    pub label: String,
    pub image_option: ImageOption,
    pub write_mode: WriteMode,
    pub use_uefi_ntfs: bool,
    pub uefi_ntfs_img: Option<PathBuf>,
    pub wue: Option<WindowsUserExperience>,
    pub advanced_format: AdvancedFormatOptions,
    pub advanced_drive: AdvancedDriveProperties,
    pub drivers_dir: Option<PathBuf>,
    pub dry_run: bool,
}

impl WriteOptions {
    pub fn is_dd(&self) -> bool {
        self.write_mode == WriteMode::DdImage
    }

    pub fn persistence_mb(&self) -> u64 {
        self.image_option.persistence_mb()
    }
}

/// Build write options from a reconciled job configuration.
pub fn write_options_from_config(cfg: &RufusJobConfig, device: BlockDevice) -> WriteOptions {
    let uefi_ntfs_needed = cfg.uefi_ntfs_img.is_some()
        || cfg.boot_selection == BootSelection::UefiNtfs
        || ((cfg.file_system == FileSystem::Ntfs || cfg.file_system == FileSystem::Exfat)
            && matches!(
                cfg.target_system,
                TargetSystem::UefiNonCsm | TargetSystem::BiosOrUefi
            )
            && cfg.boot_selection == BootSelection::DiskOrIsoImage);
    WriteOptions {
        iso_path: cfg.iso_path.clone().unwrap_or_default(),
        device,
        scheme: cfg.partition_scheme,
        target: cfg.target_system,
        filesystem: cfg.file_system,
        cluster_size: cfg.cluster_size,
        label: cfg.volume_label.clone(),
        image_option: cfg.image_option,
        write_mode: cfg.write_mode,
        use_uefi_ntfs: uefi_ntfs_needed,
        uefi_ntfs_img: cfg.uefi_ntfs_img.clone(),
        wue: if cfg.wue.any_active() {
            Some(cfg.wue.clone())
        } else {
            None
        },
        advanced_format: cfg.advanced_format,
        advanced_drive: cfg.advanced_drive,
        drivers_dir: cfg.drivers_dir.clone(),
        dry_run: cfg.dry_run,
    }
}

pub fn format_options_from_config(cfg: &RufusJobConfig, device: BlockDevice) -> FormatOnlyOptions {
    FormatOnlyOptions {
        device,
        scheme: cfg.partition_scheme,
        filesystem: cfg.file_system,
        cluster_size: cfg.cluster_size,
        label: cfg.volume_label.clone(),
        use_uefi_ntfs: cfg.uefi_ntfs_img.is_some() || cfg.boot_selection == BootSelection::UefiNtfs,
        uefi_ntfs_img: cfg.uefi_ntfs_img.clone(),
        advanced_format: cfg.advanced_format,
        boot: crate::standalone_boot::Loader::for_selection(cfg.boot_selection),
        dry_run: cfg.dry_run,
    }
}

pub(crate) fn mounted_devices(device: &BlockDevice) -> Vec<String> {
    device
        .partitions
        .iter()
        .flat_map(|p| p.mountpoints.iter().cloned())
        .collect()
}

fn bad_blocks_step(opts: &AdvancedFormatOptions) -> Option<WriteStep> {
    if opts.check_bad_blocks {
        Some(WriteStep {
            title: "Check bad blocks".into(),
            detail: format!(
                "badblocks -w -s -v with {} on the unmounted device",
                opts.bad_blocks_passes.display_name()
            ),
        })
    } else {
        None
    }
}

/// Human-readable, ordered plan for a format-only operation.
pub fn build_format_plan(opts: &FormatOnlyOptions) -> Vec<WriteStep> {
    let mut steps = Vec::new();
    let mounted = mounted_devices(&opts.device);
    if !mounted.is_empty() {
        steps.push(WriteStep {
            title: "Unmount existing partitions".into(),
            detail: format!("umount {}", mounted.join(", ")),
        });
    }
    if let Some(step) = bad_blocks_step(&opts.advanced_format) {
        steps.push(step);
    }

    if opts.scheme == PartitionScheme::SuperFloppyDisk {
        steps.push(WriteStep {
            title: "Format super floppy (no partition table)".into(),
            detail: format!(
                "Write {} directly to {} (no MBR/GPT header creation)",
                opts.filesystem.display_name(opts.device.size_bytes),
                opts.device.path
            ),
        });
    } else {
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
                "{} on {}: one {} data partition{}",
                opts.scheme.display_name(),
                opts.device.path,
                opts.filesystem.display_name(opts.device.size_bytes),
                if opts.use_uefi_ntfs {
                    " plus a 1 MiB EFI System Partition for UEFI:NTFS"
                } else {
                    ""
                }
            ),
        });
    }

    if !opts.advanced_format.quick_format {
        steps.push(WriteStep {
            title: "Zero-fill target (non-quick format)".into(),
            detail: "Write zeros to the start of the target before mkfs".into(),
        });
    }

    let target = if opts.scheme == PartitionScheme::SuperFloppyDisk {
        opts.device.path.clone()
    } else {
        partition_path(&opts.device.path, 1)
    };
    steps.push(WriteStep {
        title: "Format main partition".into(),
        detail: format!(
            "Format {} as {} ({}) with label '{}'",
            target,
            opts.filesystem.display_name(opts.device.size_bytes),
            opts.cluster_size.display_name(),
            sanitize_volume_label(&opts.label, opts.filesystem)
        ),
    });

    if let Some(loader) = opts.boot {
        let detail = if opts.scheme == PartitionScheme::Mbr {
            crate::standalone_boot::describe(loader, opts.filesystem)
        } else {
            format!("ERROR: {} boot needs an MBR partition scheme", loader.name())
        };
        steps.push(WriteStep { title: format!("Install {} boot loader", loader.name()), detail });
    }
    if opts.advanced_format.create_extended_label_and_icon {
        steps.push(WriteStep {
            title: "Write extended label".into(),
            detail: format!("autorun.inf with label={}", opts.label),
        });
    }
    if opts.use_uefi_ntfs {
        let img = crate::uefi_ntfs::resolve_source(opts.uefi_ntfs_img.as_deref()).describe();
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

/// Build the ordered Rufus-style write plan for review and execution.
pub fn build_write_plan(opts: &WriteOptions, iso_report: Option<&IsoReport>) -> Vec<WriteStep> {
    let mut steps = Vec::new();
    let mounted = mounted_devices(&opts.device);
    if !mounted.is_empty() {
        steps.push(WriteStep {
            title: "Unmount existing partitions".into(),
            detail: format!("umount {}", mounted.join(", ")),
        });
    }

    if opts.is_dd() {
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

    if let Some(step) = bad_blocks_step(&opts.advanced_format) {
        steps.push(step);
    }

    if opts.scheme == PartitionScheme::SuperFloppyDisk {
        steps.push(WriteStep {
            title: "Format super floppy (no partition table)".into(),
            detail: format!(
                "Write {} directly to {}",
                opts.filesystem.display_name(opts.device.size_bytes),
                opts.device.path
            ),
        });
    } else {
        steps.push(WriteStep {
            title: "Clear MBR and primary/backup GPT headers".into(),
            detail: format!("Zero first 2 MiB and last 2 MiB of {}", opts.device.path),
        });
        let layout = match (opts.scheme, opts.use_uefi_ntfs, opts.persistence_mb()) {
            (PartitionScheme::Gpt, true, p) => format!(
                "GPT on {}: Partition 1 = {} (main data), Partition 2 = 1 MiB FAT (UEFI:NTFS){}, {}",
                opts.device.path,
                opts.filesystem.display_name(opts.device.size_bytes),
                if p > 0 { ", Partition 3 = ext4 persistence" } else { "" },
                if p > 0 { format!("{p} MiB") } else { "no persistence".into() }
            ),
            (PartitionScheme::Gpt, false, p) => format!(
                "GPT on {}: Partition 1 = {} (1 MiB aligned){}",
                opts.device.path,
                opts.filesystem.display_name(opts.device.size_bytes),
                if p > 0 {
                    format!(", Partition 2 = ext4 persistence ({p} MiB)")
                } else {
                    String::new()
                }
            ),
            (PartitionScheme::Mbr, true, p) => format!(
                "MBR on {}: Partition 1 = {} (bootable), Partition 2 = 1 MiB FAT (UEFI:NTFS){}",
                opts.device.path,
                opts.filesystem.display_name(opts.device.size_bytes),
                if p > 0 { ", Partition 3 = ext4 persistence" } else { "" }
            ),
            (PartitionScheme::Mbr, false, p) => format!(
                "MBR on {}: Partition 1 = {} (bootable){}",
                opts.device.path,
                opts.filesystem.display_name(opts.device.size_bytes),
                if p > 0 {
                    format!(", Partition 2 = ext4 persistence ({p} MiB)")
                } else {
                    String::new()
                }
            ),
            (PartitionScheme::SuperFloppyDisk, _, _) => String::new(),
        };
        steps.push(WriteStep {
            title: "Create partition table".into(),
            detail: layout,
        });
    }

    if !opts.advanced_format.quick_format {
        steps.push(WriteStep {
            title: "Zero-fill target (non-quick format)".into(),
            detail: "Write zeros to the start of the target before mkfs".into(),
        });
    }

    let part1 = if opts.scheme == PartitionScheme::SuperFloppyDisk {
        opts.device.path.clone()
    } else {
        partition_path(&opts.device.path, 1)
    };
    steps.push(WriteStep {
        title: "Format main partition".into(),
        detail: format!(
            "Format {} as {} ({}) with label '{}'",
            part1,
            opts.filesystem.display_name(opts.device.size_bytes),
            opts.cluster_size.display_name(),
            sanitize_volume_label(&opts.label, opts.filesystem)
        ),
    });
    let bios_plan = bios_boot_plan(opts, iso_report);
    if let Some(detail) = crate::bios_boot::describe(bios_plan) {
        let detail = if matches!(bios_plan, BiosBootPlan::Windows { .. }) && !detail.starts_with("ERROR:") {
            format!("{detail} on {} and {part1}", opts.device.path)
        } else {
            detail
        };
        steps.push(WriteStep { title: "Write BIOS boot code".into(), detail });
    }
    if opts.use_uefi_ntfs {
        let img = crate::uefi_ntfs::resolve_source(opts.uefi_ntfs_img.as_deref()).describe();
        steps.push(WriteStep {
            title: "Write UEFI:NTFS boot partition".into(),
            detail: format!("Write {} to {}", img, partition_path(&opts.device.path, 2)),
        });
    }
    if opts.persistence_mb() > 0 {
        let part = partition_path(
            &opts.device.path,
            persistence_part_number(opts.use_uefi_ntfs),
        );
        steps.push(WriteStep {
            title: "Create persistence partition".into(),
            detail: format!(
                "Format {} as ext4, label {}, write persistence.conf with '/ union'",
                part,
                persistence_label(iso_report)
            ),
        });
    }

    let split_src = wim_split_source(opts, iso_report);
    let extract_note = match (split_src, check_large_files(opts, iso_report)) {
        (_, Err(e)) => format!(" (ERROR: {e})"),
        (Some(rel), Ok(())) => format!(" (excluding {rel})"),
        (None, Ok(())) => String::new(),
    };
    steps.push(WriteStep {
        title: "Extract ISO contents".into(),
        detail: format!(
            "Mount {} and extract {} via 7z{}",
            part1,
            opts.iso_path.display(),
            extract_note
        ),
    });
    if let Some((from, to)) = iso_label_rewrite(opts, iso_report) {
        steps.push(WriteStep {
            title: "Match boot menus to the drive label".into(),
            detail: format!("Change label references (CDLABEL=, archisolabel=, search --label) from '{from}' to '{to}'"),
        });
    }
    if let Some(rel) = split_src {
        steps.push(WriteStep {
            title: "Split install.wim for FAT32".into(),
            detail: format!(
                "Loop-mount the image read-only and `wimlib-imagex split` {rel} into {}/install.swm, install2.swm, ... ({WIM_SPLIT_PART_MIB} MiB parts)",
                swm_dest_rel(rel)
            ),
        });
    }

    if let Some(wue) = &opts.wue {
        steps.push(WriteStep {
            title: "Write unattended answer file".into(),
            detail: format!(
                "{} (Windows User Experience)",
                unattend_xml_relpath(wue)
            ),
        });
        if let Some(own) = iso_report.and_then(|r| r.own_answer_file()) {
            let detail = if own == unattend_xml_relpath(wue) {
                format!("The image's own {own} is replaced by Rufix's")
            } else {
                format!(
                    "The image already has {own}; Windows Setup also reads it, so its settings can override or clash with Rufix's"
                )
            };
            steps.push(WriteStep { title: "Note: image has its own answer file".into(), detail });
        }
    }
    steps.extend(crate::ca2023::plan_steps(opts, iso_report));
    if opts.advanced_format.create_extended_label_and_icon {
        steps.push(WriteStep {
            title: "Write extended label".into(),
            detail: format!(
                "autorun.inf with label={} (kept as-is if the image already has one)",
                opts.label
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

// ---------------------------------------------------------------------------
// Volume labels / partition scripts / mkfs arguments (pure helpers)
// ---------------------------------------------------------------------------

pub fn sanitize_volume_label(label: &str, fs: FileSystem) -> String {
    let cleaned: String = label
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-' || *c == ' ')
        .take(fs.max_label_len())
        .collect();
    let cleaned = cleaned.trim();
    if cleaned.is_empty() {
        "RUFIX".to_string()
    } else if fs.is_fat() {
        cleaned.to_ascii_uppercase()
    } else {
        cleaned.to_string()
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

fn mbr_type(fs: FileSystem) -> &'static str {
    match fs {
        FileSystem::Fat16 => "6",
        FileSystem::Fat32 => "c",
        FileSystem::Ntfs | FileSystem::Exfat | FileSystem::Udf => "7",
        FileSystem::Ext2 | FileSystem::Ext3 | FileSystem::Ext4 => "83",
    }
}

fn gpt_type(fs: FileSystem) -> &'static str {
    if fs.is_ext() {
        GPT_LINUX_FS_GUID
    } else {
        GPT_BASIC_DATA_GUID
    }
}

/// `sfdisk` script for the common case (no persistence partition).
pub fn build_sfdisk_script(
    disk_size: u64,
    scheme: PartitionScheme,
    fs: FileSystem,
    use_uefi_ntfs: bool,
) -> String {
    build_sfdisk_script_for_job(disk_size, scheme, fs, use_uefi_ntfs, 0)
}

/// Full script, including a trailing ext4 persistence partition when requested.
pub fn build_sfdisk_script_for_job(
    disk_size: u64,
    scheme: PartitionScheme,
    fs: FileSystem,
    use_uefi_ntfs: bool,
    persistence_mb: u64,
) -> String {
    if scheme == PartitionScheme::SuperFloppyDisk {
        return String::new(); // raw filesystem on the whole device
    }

    let total = disk_size / SECTOR_SIZE;
    let start = PART_ALIGN_SECTORS;
    let uefi_sectors = if use_uefi_ntfs { UEFI_NTFS_SECTORS } else { 0 };
    let reserved = if scheme == PartitionScheme::Gpt {
        GPT_BACKUP_SECTORS
    } else {
        0
    };
    let persistence_sectors = (persistence_mb * MIB) / SECTOR_SIZE;

    // Leave at least 1 MiB for the main partition after all reserved areas.
    let fits = total
        > start
            + uefi_sectors
            + reserved
            + persistence_sectors
            + PART_ALIGN_SECTORS;
    let (extra_uefi, extra_persistence) = if fits {
        (uefi_sectors, persistence_sectors)
    } else {
        (0, 0)
    };
    let main_size = total.saturating_sub(start + extra_uefi + extra_persistence + reserved);

    match scheme {
        PartitionScheme::Gpt => {
            let mut s = String::from("label: gpt\nunit: sectors\n");
            s.push_str(&format!(
                "start={start}, size={main_size}, type={}, name=\"Main Data Partition\"\n",
                gpt_type(fs)
            ));
            let mut next = start + main_size;
            if extra_uefi > 0 {
                s.push_str(&format!(
                    "start={next}, size={extra_uefi}, type={GPT_EFI_SYSTEM_GUID}, name=\"UEFI:NTFS\"\n"
                ));
                next += extra_uefi;
            }
            if extra_persistence > 0 {
                s.push_str(&format!(
                    "start={next}, size={extra_persistence}, type={GPT_LINUX_FS_GUID}, name=\"Persistence\"\n"
                ));
            }
            s
        }
        PartitionScheme::Mbr => {
            let mut s = String::from("label: dos\nunit: sectors\n");
            s.push_str(&format!(
                "start={start}, size={main_size}, type={}, bootable\n",
                mbr_type(fs)
            ));
            let mut next = start + main_size;
            if extra_uefi > 0 {
                s.push_str(&format!(
                    "start={next}, size={extra_uefi}, type=ef\n"
                ));
                next += extra_uefi;
            }
            if extra_persistence > 0 {
                s.push_str(&format!("start={next}, size={extra_persistence}, type=83\n"));
            }
            s
        }
        PartitionScheme::SuperFloppyDisk => String::new(),
    }
}

/// `(program, args)` for `mkfs.*`; the target path is appended by the caller.
pub fn format_command_args(
    fs: FileSystem,
    label: &str,
    cluster: ClusterSize,
    sector_size: u32,
    quick_format: bool,
) -> (String, Vec<String>) {
    match fs {
        FileSystem::Fat16 | FileSystem::Fat32 => {
            let mut args = vec![
                "-F".to_string(),
                if fs == FileSystem::Fat16 { "16" } else { "32" }.to_string(),
            ];
            if let Some(bytes) = cluster.bytes() {
                let sectors = (bytes / sector_size.max(512)).clamp(1, 128);
                args.push("-s".to_string());
                args.push(sectors.to_string());
            }
            args.push("-n".to_string());
            args.push(label.to_string());
            ("mkfs.fat".to_string(), args)
        }
        FileSystem::Ntfs => {
            let mut args = Vec::new();
            if quick_format {
                args.push("-Q".to_string());
            }
            args.push("-F".to_string());
            if let Some(bytes) = cluster.bytes() {
                args.push("-c".to_string());
                args.push(bytes.to_string());
            }
            args.push("-L".to_string());
            args.push(label.to_string());
            ("mkfs.ntfs".to_string(), args)
        }
        FileSystem::Exfat => {
            let mut args = Vec::new();
            if let Some(bytes) = cluster.bytes() {
                args.push("-c".to_string());
                args.push(bytes.to_string());
            }
            args.push("-L".to_string());
            args.push(label.to_string());
            ("mkfs.exfat".to_string(), args)
        }
        FileSystem::Ext2 | FileSystem::Ext3 | FileSystem::Ext4 => {
            let program = format!("mkfs.{}", fs.display_name(0));
            let mut args = vec!["-F".to_string()];
            if let Some(bytes) = cluster.bytes() {
                args.push("-b".to_string());
                args.push(bytes.to_string());
            }
            args.push("-L".to_string());
            args.push(label.to_string());
            (program, args)
        }
        FileSystem::Udf => ("mkudffs".to_string(), vec!["--label".into(), label.to_string()]),
    }
}

/// Where Rufus places the generated answer file for a given WUE selection.
pub fn unattend_xml_relpath(wue: &WindowsUserExperience) -> &'static str {
    if needs_winpe_pass(wue) {
        "autounattend.xml"
    } else {
        "sources/$OEM$/$$/Panther/unattend.xml"
    }
}

pub fn persistence_label(iso: Option<&IsoReport>) -> &'static str {
    if let Some(r) = iso {
        if r.uses_casper {
            return "casper-rw";
        }
        let hint = format!("{} {}", r.path, r.volume_label.clone().unwrap_or_default())
            .to_ascii_lowercase();
        if hint.contains("ubuntu") {
            return "casper-rw";
        }
    }
    "persistence"
}

pub fn persistence_part_number(use_uefi_ntfs: bool) -> u8 {
    if use_uefi_ntfs { 3 } else { 2 }
}

// ---------------------------------------------------------------------------
// Execution
// ---------------------------------------------------------------------------

pub(crate) fn ensure_root() -> Result<()> {
    let uid = Command::new(find_binary("id"))
        .arg("-u")
        .output()
        .context("failed to check current UID")?;
    if String::from_utf8_lossy(&uid.stdout).trim() != "0" {
        anyhow::bail!(
            "writing to block devices requires root privileges. Re-run with `sudo` or `pkexec` (or pass `--dry-run`)."
        );
    }
    Ok(())
}

pub(crate) fn unmount_child_partitions(device: &BlockDevice) -> Result<()> {
    for part in &device.partitions {
        for mp in &part.mountpoints {
            run_checked("umount", &[mp])?;
        }
    }
    Ok(())
}

pub fn wipefs(device_path: &str) {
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

pub fn clear_mbr_and_gpt(device_path: &str, disk_size: u64) -> Result<()> {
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
    fs: FileSystem,
    use_uefi_ntfs: bool,
    persistence_mb: u64,
) -> Result<()> {
    if use_uefi_ntfs || persistence_mb > 0 {
        let total = disk_size / SECTOR_SIZE;
        let reserved = if scheme == PartitionScheme::Gpt {
            GPT_BACKUP_SECTORS
        } else {
            0
        };
        let uefi_sectors = if use_uefi_ntfs { UEFI_NTFS_SECTORS } else { 0 };
        let persistence_sectors = (persistence_mb * MIB) / SECTOR_SIZE;
        let needed = PART_ALIGN_SECTORS * 2 + uefi_sectors + persistence_sectors + reserved;
        if total <= needed {
            anyhow::bail!(
                "device {} ({} bytes) is too small for the requested partitions (UEFI:NTFS={}, persistence={} MiB)",
                device_path,
                disk_size,
                use_uefi_ntfs,
                persistence_mb
            );
        }
    }
    let script = build_sfdisk_script_for_job(disk_size, scheme, fs, use_uefi_ntfs, persistence_mb);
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

fn resolve_udf_tool() -> Result<&'static str> {
    for candidate in ["mkudffs", "mkfs.udf"] {
        let path = find_binary(candidate);
        if is_executable_file(&path) {
            return Ok(candidate);
        }
    }
    anyhow::bail!("UDF formatting requires `mkudffs` or `mkfs.udf` (udftools); install it and retry")
}

pub(crate) fn format_partition(
    target: &str,
    fs: FileSystem,
    label: &str,
    cluster: ClusterSize,
    sector_size: u32,
    quick_format: bool,
) -> Result<()> {
    let (mut program, args) = format_command_args(fs, label, cluster, sector_size, quick_format);
    if fs == FileSystem::Udf {
        program = resolve_udf_tool()?.to_string();
    }
    let mut owned: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    owned.push(target);
    run_checked(&program, &owned)
}

fn zero_fill_start(target: &str) -> Result<()> {
    let mut f = OpenOptions::new()
        .write(true)
        .open(target)
        .with_context(|| format!("failed to open {target} for zero-fill"))?;
    let zeros = vec![0u8; 1024 * 1024];
    f.write_all(&zeros)?;
    f.sync_all()?;
    Ok(())
}

/// Kernel filesystem type to pass to `mount -t`. Always explicit: letting
/// `mount` probe can reuse libblkid's cached (up to ~2 s old) type for a
/// partition that was just reformatted, e.g. try vfat on a fresh exFAT volume.
pub fn mount_fs_type(fs: FileSystem) -> &'static str {
    match fs {
        FileSystem::Fat16 | FileSystem::Fat32 => "vfat",
        FileSystem::Ntfs => "ntfs3",
        FileSystem::Exfat => "exfat",
        FileSystem::Udf => "udf",
        FileSystem::Ext2 => "ext2",
        FileSystem::Ext3 => "ext3",
        FileSystem::Ext4 => "ext4",
    }
}

pub(crate) fn mount_partition(part_path: &str, mount_dir: &Path, fs: FileSystem) -> Result<()> {
    let mountpoint = mount_dir.to_string_lossy().to_string();
    let fs_type = mount_fs_type(fs);
    let primary = run_checked("mount", &["-t", fs_type, "-o", "noatime", part_path, &mountpoint])
        .or_else(|_| run_checked("mount", &["-t", fs_type, part_path, &mountpoint]));
    match primary {
        Ok(()) => Ok(()),
        Err(mount_err) if fs == FileSystem::Ntfs => {
            run_checked("ntfs-3g", &[part_path, &mountpoint]).with_context(|| {
                format!("`mount` failed ({mount_err}); ntfs-3g fallback also failed")
            })
        }
        Err(mount_err) if fs == FileSystem::Exfat => {
            run_checked("mount.exfat-fuse", &[part_path, &mountpoint]).with_context(|| {
                format!("`mount` failed ({mount_err}); mount.exfat-fuse fallback also failed")
            })
        }
        Err(e) => Err(e),
    }
}

/// Write the extended-label `autorun.inf`, unless the image already brought
/// one (Windows media ship their own, pointing at setup.exe): like Rufus, an
/// existing file is kept. Returns whether a file was written.
fn write_autorun(mount_dir: &Path, raw_label: &str, _fs: FileSystem) -> Result<bool> {
    let existing = std::fs::read_dir(mount_dir)
        .with_context(|| format!("failed to read {}", mount_dir.display()))?
        .filter_map(|e| e.ok())
        .any(|e| e.file_name().to_string_lossy().eq_ignore_ascii_case("autorun.inf"));
    if existing {
        return Ok(false);
    }
    let path = mount_dir.join("autorun.inf");
    let content = format!("[autorun]\r\nlabel={raw_label}\r\n");
    std::fs::write(&path, content)
        .with_context(|| format!("failed to write {}", path.display()))?;
    Ok(true)
}

fn write_unattend(mount_dir: &Path, wue: &WindowsUserExperience, arch: Architecture) -> Result<()> {
    let Some(xml) = generate_unattend_xml(wue, arch)? else {
        return Ok(());
    };
    let rel = unattend_xml_relpath(wue);
    let path = mount_dir.join(rel);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("failed to create {}", parent.display()))?;
    }
    std::fs::write(&path, xml)
        .with_context(|| format!("failed to write {}", path.display()))?;
    Ok(())
}

/// Unmount `dir`, retrying for a few seconds: a desktop automounter or file
/// indexer can hold a fresh file system open briefly. A target that stays
/// mounted is an error, because the write is not finished until it's
/// flushed and unmounted.
pub(crate) fn unmount_retrying(dir: &Path) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let out = Command::new(find_binary("umount"))
            .arg(dir)
            .output()
            .context("failed to run umount")?;
        if out.status.success() {
            return Ok(());
        }
        if Instant::now() > deadline {
            anyhow::bail!(
                "could not unmount {}: {}",
                dir.display(),
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

pub(crate) fn mount_with_cleanup<F>(part: &str, fs: FileSystem, action: F) -> Result<()>
where
    F: FnOnce(&Path) -> Result<()>,
{
    let mount_dir = create_private_temp_dir("rufix-mnt")?;
    let mounted = mount_partition(part, &mount_dir, fs);
    let result = match mounted {
        Ok(()) => action(&mount_dir),
        Err(e) => Err(e),
    };
    let unmounted = unmount_retrying(&mount_dir);
    if unmounted.is_ok() {
        let _ = std::fs::remove_dir(&mount_dir);
    }
    result.and(unmounted)
}

fn format_target(
    target: &str,
    opts: &AdvancedFormatOptions,
    fs: FileSystem,
    label: &str,
    cluster: ClusterSize,
    sector_size: u32,
) -> Result<()> {
    if !opts.quick_format {
        zero_fill_start(target)?;
    }
    format_partition(target, fs, &sanitize_volume_label(label, fs), cluster, sector_size, opts.quick_format)
}

/// Format a drive without writing an ISO. Refuses system disks; `--dry-run` is
/// non-destructive.
/// Get the UEFI:NTFS image ready (downloading its payload if needed) before
/// the disk is touched, so a failure here leaves the drive as it was.
fn prepare_uefi_ntfs(
    use_uefi_ntfs: bool,
    scheme: PartitionScheme,
    supplied: Option<&Path>,
    progress: ProgressCallback<'_>,
) -> Result<Option<crate::uefi_ntfs::PreparedImage>> {
    if !use_uefi_ntfs || scheme == PartitionScheme::SuperFloppyDisk {
        return Ok(None);
    }
    progress(WriteProgress::Phase("Preparing UEFI:NTFS boot partition image".into()));
    crate::uefi_ntfs::prepare_image(supplied, &mut |msg| progress(WriteProgress::Phase(msg.into()))).map(Some)
}

pub fn format_drive_only(opts: &FormatOnlyOptions) -> Result<()> {
    format_drive_only_with_progress(opts, &mut |_| {})
}

/// Progress-reporting variant of [`format_drive_only`].
pub fn format_drive_only_with_progress(
    opts: &FormatOnlyOptions,
    progress: ProgressCallback<'_>,
) -> Result<()> {
    if opts.device.has_system_mount {
        anyhow::bail!(
            "REFUSED: {} contains a mounted system filesystem (/, /boot, /home, etc.)",
            opts.device.path
        );
    }
    refuse_system_device(&opts.device.path)?;

    let plan = build_format_plan(opts);
    if opts.dry_run {
        println!("[DRY RUN] Planned format operations (no disk writes performed):");
        for (i, step) in plan.iter().enumerate() {
            println!("  {}. {} — {}", i + 1, step.title, step.detail);
        }
        return Ok(());
    }

    if let Some(loader) = opts.boot {
        if opts.scheme != PartitionScheme::Mbr {
            anyhow::bail!("{} boot needs an MBR partition scheme", loader.name());
        }
        crate::standalone_boot::preflight(loader, opts.filesystem)?;
    }

    ensure_root()?;
    if !mounted_devices(&opts.device).is_empty() {
        progress(WriteProgress::Phase("Unmounting existing partitions".into()));
    }
    unmount_child_partitions(&opts.device)?;

    let uefi_image = prepare_uefi_ntfs(opts.use_uefi_ntfs, opts.scheme, opts.uefi_ntfs_img.as_deref(), progress)?;
    let boot_files = match opts.boot {
        Some(loader) => {
            progress(WriteProgress::Phase(format!("Preparing {} boot files", loader.name())));
            Some(crate::standalone_boot::prepare(loader, opts.filesystem, &mut |msg| {
                progress(WriteProgress::Phase(msg.into()))
            })?)
        }
        None => None,
    };

    if opts.advanced_format.check_bad_blocks {
        progress(WriteProgress::Phase("Checking device for bad blocks".into()));
        let report = crate::badblocks::run_bad_blocks_check(
            &opts.device.path,
            opts.device.size_bytes,
            opts.advanced_format.bad_blocks_passes,
        )?;
        if !report.is_clean() {
            anyhow::bail!(
                "bad blocks found on {}: {} bad, {} read, {} write, {} corruption errors",
                opts.device.path,
                report.bad_blocks,
                report.read_errors,
                report.write_errors,
                report.corruption_errors
            );
        }
    }

    let target = if opts.scheme == PartitionScheme::SuperFloppyDisk {
        progress(WriteProgress::Phase("Formatting super floppy".into()));
        opts.device.path.clone()
    } else {
        progress(WriteProgress::Phase("Clearing partition table".into()));
        clear_mbr_and_gpt(&opts.device.path, opts.device.size_bytes)?;
        progress(WriteProgress::Phase("Creating partition table".into()));
        partition_disk(
            &opts.device.path,
            opts.device.size_bytes,
            opts.scheme,
            opts.filesystem,
            opts.use_uefi_ntfs,
            0,
        )?;
        let part1 = partition_path(&opts.device.path, 1);
        wait_for_partition_node(&part1, Duration::from_secs(10))?;
        part1
    };

    progress(WriteProgress::Phase(format!(
        "Formatting {} as {}",
        target,
        opts.filesystem.display_name(opts.device.size_bytes)
    )));
    format_target(
        &target,
        &opts.advanced_format,
        opts.filesystem,
        &opts.label,
        opts.cluster_size,
        opts.device.sector_size,
    )?;

    if let Some(prepared) = &boot_files {
        progress(WriteProgress::Phase(format!("Installing {} boot loader", prepared.loader.name())));
        crate::standalone_boot::install(
            prepared,
            &opts.device.path,
            &target,
            PART_ALIGN_SECTORS,
            opts.filesystem,
            &mut |action| mount_with_cleanup(&target, opts.filesystem, |dir| action(dir)),
        )?;
    }

    if opts.advanced_format.create_extended_label_and_icon {
        progress(WriteProgress::Phase("Writing extended volume label".into()));
        mount_with_cleanup(&target, opts.filesystem, |dir| {
            write_autorun(dir, &opts.label, opts.filesystem).map(|_| ())
        })?;
    }
    if opts.use_uefi_ntfs && opts.scheme != PartitionScheme::SuperFloppyDisk {
        let uefi_img = uefi_image.as_ref().context("UEFI:NTFS image was not prepared")?;
        progress(WriteProgress::Phase("Writing UEFI:NTFS boot partition".into()));
        let part2 = partition_path(&opts.device.path, 2);
        wait_for_partition_node(&part2, Duration::from_secs(10))?;
        write_dd_image_with_progress(&uefi_img.path, &part2, progress)?;
    }
    progress(WriteProgress::Phase("Syncing caches".into()));
    run_checked("sync", &[])?;
    Ok(())
}

/// What BIOS boot code this write gets (see [`crate::bios_boot`]).
/// For an ISO-mode write of a Linux ISO whose label the drive can't carry
/// as-is (FAT holds 11 upper-case characters), the (ISO label, drive label)
/// pair whose references the boot menus need changed.
pub fn iso_label_rewrite(opts: &WriteOptions, iso_report: Option<&IsoReport>) -> Option<(String, String)> {
    let r = iso_report.filter(|r| !r.is_dd_only && !r.is_windows_iso)?;
    if opts.is_dd() {
        return None;
    }
    let iso_label = r.volume_label.clone()?;
    let stick = sanitize_volume_label(&opts.label, opts.filesystem);
    (iso_label != stick).then_some((iso_label, stick))
}

/// Decide, before the disk is touched, which Linux BIOS loader to install.
/// `Ok(None)` with a reason means the drive will boot on UEFI only.
fn resolve_linux_loader(
    plan: BiosBootPlan,
    iso: &Path,
) -> Result<(Option<crate::linux_boot::LinuxLoader>, Option<String>)> {
    let BiosBootPlan::Linux { required } = plan else { return Ok((None, None)) };
    let loader = match crate::linux_boot::detect_loader_in_iso(iso)? {
        Some(l) => l,
        None if required => anyhow::bail!(
            "found no ISOLINUX or GRUB BIOS boot loader in {}, so it can't be made to boot on BIOS. \
             Choose \"UEFI (non CSM)\" as the target system, or write in DD mode.",
            iso.display()
        ),
        None => return Ok((None, Some("the ISO has no ISOLINUX or GRUB BIOS loader".into()))),
    };
    match crate::linux_boot::missing_for(&loader) {
        None => Ok((Some(loader), None)),
        Some(missing) if required => anyhow::bail!(
            "this ISO boots on BIOS with {}, and installing it needs {missing}. Or choose \
             \"UEFI (non CSM)\" as the target system, or write in DD mode.",
            loader.name()
        ),
        Some(missing) => Ok((None, Some(format!("{} needs {missing}", loader.name())))),
    }
}

pub fn bios_boot_plan(opts: &WriteOptions, iso_report: Option<&IsoReport>) -> BiosBootPlan {
    crate::bios_boot::plan_for_write(opts.write_mode, opts.scheme, opts.target, opts.filesystem, iso_report)
}

/// The install image (as listed inside the ISO) that this write must split
/// into `.swm` parts, if any: ISO-mode FAT32 writes of an image whose only
/// oversized file is a splittable `install.wim`.
pub fn wim_split_source<'a>(opts: &WriteOptions, iso_report: Option<&'a IsoReport>) -> Option<&'a str> {
    if opts.is_dd() || opts.filesystem != FileSystem::Fat32 {
        return None;
    }
    let report = iso_report?;
    if !report.fat32_needs_wim_split() {
        return None;
    }
    report.install_image_path.as_deref()
}

/// Directory (relative to the USB root) that receives the `.swm` parts:
/// the directory that held `install.wim` in the image, normally `sources`.
fn swm_dest_rel(install_rel: &str) -> &str {
    match install_rel.rfind('/') {
        Some(idx) => &install_rel[..idx],
        None => "",
    }
}

/// Refuse, before anything is written, a FAT target that cannot hold the
/// image's largest file, and make sure `wimlib-imagex` exists when the
/// install image has to be split.
pub fn check_large_files(opts: &WriteOptions, iso_report: Option<&IsoReport>) -> Result<()> {
    if opts.is_dd() || !matches!(opts.filesystem, FileSystem::Fat16 | FileSystem::Fat32) {
        return Ok(());
    }
    let Some(report) = iso_report else {
        return Ok(());
    };
    if !report.has_4gb_file {
        return Ok(());
    }
    if opts.filesystem == FileSystem::Fat16 || !report.fat32_needs_wim_split() {
        anyhow::bail!(
            "{} ({}) is larger than the 4 GiB {} file limit and cannot be split \
             (only a non-solid install.wim can be split; ESD images cannot). Choose NTFS instead",
            report.largest_file_path.as_deref().unwrap_or("a file in the image"),
            format_bytes(report.largest_file_size),
            opts.filesystem.display_name(opts.device.size_bytes)
        );
    }
    if !is_executable_file(&find_binary("wimlib-imagex")) {
        anyhow::bail!(
            "splitting {} for FAT32 needs `wimlib-imagex` (package `wimlib` / `wimtools`); install it or choose NTFS",
            report.install_image_path.as_deref().unwrap_or("install.wim")
        );
    }
    Ok(())
}

pub fn execute_write(opts: &WriteOptions, iso_report: Option<&IsoReport>) -> Result<()> {
    execute_write_with_progress(opts, iso_report, &mut |_| {})
}

/// Progress-reporting variant of [`execute_write`].
pub fn execute_write_with_progress(
    opts: &WriteOptions,
    iso_report: Option<&IsoReport>,
    progress: ProgressCallback<'_>,
) -> Result<()> {
    if opts.device.has_system_mount {
        anyhow::bail!(
            "REFUSED: {} contains a mounted system filesystem (/, /boot, /home, etc.)",
            opts.device.path
        );
    }
    refuse_system_device(&opts.device.path)?;

    let image_size = std::fs::metadata(&opts.iso_path)
        .map(|m| m.len())
        .ok()
        .or_else(|| iso_report.map(|r| r.size_bytes));
    if let Some(image_size) = image_size {
        crate::rules::check_image_fits_device(
            image_size,
            opts.device.size_bytes,
            opts.write_mode,
            opts.use_uefi_ntfs,
            opts.persistence_mb(),
        )?;
    }

    check_large_files(opts, iso_report)?;
    let bios_plan = bios_boot_plan(opts, iso_report);
    crate::bios_boot::preflight(bios_plan)?;
    let (linux_loader, linux_skip) = resolve_linux_loader(bios_plan, &opts.iso_path)?;
    // CA 2023 checks loop-mount the image, so a dry run without root only
    // gets the checks that need no image access.
    let ca2023_deferred = opts.dry_run && crate::ca2023::requested(opts) && ensure_root().is_err();
    let ca2023 = if ca2023_deferred {
        crate::ca2023::check_cheap(opts, iso_report)?;
        None
    } else {
        if !opts.dry_run && crate::ca2023::requested(opts) {
            ensure_root()?;
        }
        crate::ca2023::preflight(opts, iso_report)?
    };

    let plan = build_write_plan(opts, iso_report);
    if opts.dry_run {
        println!("[DRY RUN] Planned operations (no disk writes performed):");
        for (i, step) in plan.iter().enumerate() {
            println!("  {}. {} — {}", i + 1, step.title, step.detail);
        }
        if let Some(files) = &ca2023 {
            println!(
                "  CA 2023 check passed: install image build {}, boot loaders from sources/boot.wim image {}",
                files.install_build, files.boot_index
            );
        } else if ca2023_deferred {
            println!("  CA 2023 image checks need root (loop mount); they run before the drive is wiped.");
        }
        return Ok(());
    }

    ensure_root()?;
    if !mounted_devices(&opts.device).is_empty() {
        progress(WriteProgress::Phase("Unmounting existing partitions".into()));
    }
    unmount_child_partitions(&opts.device)?;

    if opts.is_dd() {
        progress(WriteProgress::Phase("Writing raw image (DD mode)".into()));
        return write_dd_image_with_progress(&opts.iso_path, &opts.device.path, progress);
    }

    let uefi_image = prepare_uefi_ntfs(opts.use_uefi_ntfs, opts.scheme, opts.uefi_ntfs_img.as_deref(), progress)?;

    if opts.advanced_format.check_bad_blocks {
        progress(WriteProgress::Phase("Checking device for bad blocks".into()));
        let report = crate::badblocks::run_bad_blocks_check(
            &opts.device.path,
            opts.device.size_bytes,
            opts.advanced_format.bad_blocks_passes,
        )?;
        if !report.is_clean() {
            anyhow::bail!(
                "bad blocks found on {}: {} bad, {} read, {} write, {} corruption errors",
                opts.device.path,
                report.bad_blocks,
                report.read_errors,
                report.write_errors,
                report.corruption_errors
            );
        }
    }

    let target = if opts.scheme == PartitionScheme::SuperFloppyDisk {
        progress(WriteProgress::Phase("Formatting super floppy".into()));
        opts.device.path.clone()
    } else {
        progress(WriteProgress::Phase("Clearing partition table".into()));
        clear_mbr_and_gpt(&opts.device.path, opts.device.size_bytes)?;
        progress(WriteProgress::Phase("Creating partition table".into()));
        partition_disk(
            &opts.device.path,
            opts.device.size_bytes,
            opts.scheme,
            opts.filesystem,
            opts.use_uefi_ntfs,
            opts.persistence_mb(),
        )?;
        let part1 = partition_path(&opts.device.path, 1);
        wait_for_partition_node(&part1, Duration::from_secs(10))?;
        part1
    };

    progress(WriteProgress::Phase(format!(
        "Formatting {} as {}",
        target,
        opts.filesystem.display_name(opts.device.size_bytes)
    )));
    format_target(
        &target,
        &opts.advanced_format,
        opts.filesystem,
        &opts.label,
        opts.cluster_size,
        opts.device.sector_size,
    )?;

    if opts.use_uefi_ntfs && opts.scheme != PartitionScheme::SuperFloppyDisk {
        let uefi_img = uefi_image.as_ref().context("UEFI:NTFS image was not prepared")?;
        progress(WriteProgress::Phase("Writing UEFI:NTFS boot partition".into()));
        let part2 = partition_path(&opts.device.path, 2);
        wait_for_partition_node(&part2, Duration::from_secs(10))?;
        write_dd_image_with_progress(&uefi_img.path, &part2, progress)?;
    }

    if let BiosBootPlan::Windows { pbr, required } = bios_plan {
        if required || crate::bios_boot::ms_sys_available() {
            progress(WriteProgress::Phase("Writing BIOS boot code (MBR and boot record)".into()));
            crate::bios_boot::install_windows_boot_code(&opts.device.path, &target, PART_ALIGN_SECTORS, pbr)?;
        } else {
            progress(WriteProgress::Phase(format!(
                "Skipping BIOS boot code: `{}` is not installed (the drive will boot on UEFI only)",
                crate::bios_boot::MS_SYS
            )));
        }
    }
    if let Some(reason) = &linux_skip {
        progress(WriteProgress::Phase(format!(
            "Skipping BIOS boot loader: {reason} (the drive will boot on UEFI only)"
        )));
    }

    if opts.persistence_mb() > 0 && opts.scheme != PartitionScheme::SuperFloppyDisk {
        let part = partition_path(
            &opts.device.path,
            persistence_part_number(opts.use_uefi_ntfs),
        );
        wait_for_partition_node(&part, Duration::from_secs(10))?;
        progress(WriteProgress::Phase("Creating persistence partition".into()));
        let label = persistence_label(iso_report);
        run_checked("mkfs.ext4", &["-F", "-L", label, &part])?;
        if label == "persistence" {
            mount_with_cleanup(&part, FileSystem::Ext4, |dir| {
                std::fs::write(dir.join("persistence.conf"), "/ union\n")
                    .context("failed to write persistence.conf")?;
                Ok(())
            })?;
        }
    }

    let split_src = wim_split_source(opts, iso_report);
    progress(WriteProgress::Phase("Extracting image contents".into()));
    mount_with_cleanup(&target, opts.filesystem, |mount_dir| {
        extract_iso_with_progress(&opts.iso_path, mount_dir, split_src, progress)?;
        if let Some(rel) = split_src {
            progress(WriteProgress::Phase(format!(
                "Splitting {rel} into FAT32-sized .swm parts"
            )));
            with_image_mounted(&opts.iso_path, |image_dir| {
                split_wim_with_progress(
                    &image_dir.join(rel),
                    &mount_dir.join(swm_dest_rel(rel)),
                    WIM_SPLIT_PART_MIB,
                    progress,
                )
            })?;
        }
        if let Some(files) = &ca2023 {
            progress(WriteProgress::Phase("Swapping in Windows CA 2023 boot loaders".into()));
            crate::ca2023::apply(files, mount_dir)?;
        }
        if let Some(wue) = &opts.wue {
            progress(WriteProgress::Phase("Writing unattended answer file".into()));
            let arch = iso_report
                .map(|r| r.detected_arch)
                .unwrap_or(Architecture::Amd64);
            write_unattend(mount_dir, wue, arch)?;
        }
        if opts.advanced_format.create_extended_label_and_icon {
            progress(WriteProgress::Phase("Writing extended volume label".into()));
            write_autorun(mount_dir, &opts.label, opts.filesystem)?;
        }
        if let Some((from, to)) = iso_label_rewrite(opts, iso_report) {
            progress(WriteProgress::Phase(format!("Pointing boot menus at drive label {to}")));
            crate::linux_boot::rewrite_iso_label(mount_dir, &from, &to)?;
        }
        match &linux_loader {
            Some(crate::linux_boot::LinuxLoader::Syslinux { dir }) => {
                progress(WriteProgress::Phase("Preparing Syslinux (BIOS boot)".into()));
                crate::linux_boot::prepare_syslinux(mount_dir, dir)?;
            }
            Some(crate::linux_boot::LinuxLoader::Grub { config }) => {
                progress(WriteProgress::Phase("Installing GRUB (BIOS boot)".into()));
                crate::linux_boot::install_grub(&opts.device.path, mount_dir, Some(config))?;
            }
            None => {}
        }
        if let Some(drivers_src) = &opts.drivers_dir {
            progress(WriteProgress::Phase("Copying extra Windows drivers".into()));
            let dst = mount_dir.join("$WinPEDriver$");
            std::fs::create_dir_all(&dst)?;
            run_checked(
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
    // Syslinux installs into the unmounted file system.
    if let Some(crate::linux_boot::LinuxLoader::Syslinux { dir }) = &linux_loader {
        progress(WriteProgress::Phase("Installing Syslinux (BIOS boot)".into()));
        crate::linux_boot::install_syslinux(&opts.device.path, &target, dir)?;
    }
    Ok(())
}

/// Fill `buf` up to `buf.len()` bytes before returning (fewer only at EOF),
/// so raw block writes stay aligned to 4 MiB chunks.
fn read_full_chunk(reader: &mut File, buf: &mut [u8]) -> Result<usize> {
    let mut filled = 0usize;
    while filled < buf.len() {
        let n = reader.read(&mut buf[filled..])?;
        if n == 0 {
            break;
        }
        filled += n;
    }
    Ok(filled)
}

/// Stream an image to a raw device or partition in 4 MiB aligned blocks with fsync.
pub fn write_dd_image(src: &Path, dst_device: &str) -> Result<()> {
    write_dd_image_with_progress(src, dst_device, &mut |_| {})
}

/// Progress-reporting variant of [`write_dd_image`].
pub fn write_dd_image_with_progress(
    src: &Path,
    dst_device: &str,
    progress: ProgressCallback<'_>,
) -> Result<()> {
    let total = std::fs::metadata(src).map(|m| m.len()).unwrap_or(0);
    let mut input =
        File::open(src).with_context(|| format!("failed to open image {}", src.display()))?;
    let mut output = OpenOptions::new()
        .write(true)
        .open(dst_device)
        .with_context(|| format!("failed to open device {} for writing", dst_device))?;
    let mut buf = vec![0u8; COPY_CHUNK];
    let mut written = 0u64;
    let mut last_pct: u8 = 0;
    let mut last_emit = Instant::now();
    loop {
        let n = read_full_chunk(&mut input, &mut buf)?;
        if n == 0 {
            break;
        }
        output.write_all(&buf[..n])?;
        written += n as u64;
        let pct = if total > 0 {
            ((written as f64 / total as f64) * 100.0).min(100.0) as u8
        } else {
            0
        };
        if pct > last_pct || last_emit.elapsed() >= Duration::from_millis(100) {
            last_pct = pct;
            last_emit = Instant::now();
            report_fraction(progress, written, total);
        }
    }
    output.sync_all()?;
    report_fraction(progress, total.max(written), total.max(written));
    Ok(())
}

/// Extract an ISO/image into `mount_dir` with `7z -bsp1`, forwarding the
/// percentage it prints as progress events. `exclude` names one archive path
/// (as 7z lists it) to leave out, e.g. an install.wim that is split separately.
pub fn extract_iso_with_progress(
    iso: &Path,
    mount_dir: &Path,
    exclude: Option<&str>,
    progress: ProgressCallback<'_>,
) -> Result<()> {
    let mut cmd = Command::new(find_binary("7z"));
    cmd.arg("x")
        .arg("-y")
        .arg("-bsp1")
        .arg(format!("-o{}", mount_dir.display()));
    if let Some(path) = exclude {
        cmd.arg(format!("-x!{path}"));
    }
    cmd.arg("--").arg(iso);
    run_with_percent_progress(cmd, &format!("`7z` failed to extract {}", iso.display()), progress).map_err(|e| {
        if format!("{e:#}").contains("Dangerous link path") {
            e.context(
                "this ISO relies on symbolic links, which can't be copied to the drive in ISO mode \
                 (some, like Proxmox VE, say to write them in DD mode). Write it in DD mode instead.",
            )
        } else {
            e
        }
    })
}

/// Split a (non-solid) WIM into `install.swm`, `install2.swm`, ... inside
/// `dest_dir`, each at most `part_mib` MiB, with `wimlib-imagex split`.
pub fn split_wim_with_progress(
    src_wim: &Path,
    dest_dir: &Path,
    part_mib: u64,
    progress: ProgressCallback<'_>,
) -> Result<()> {
    std::fs::create_dir_all(dest_dir)
        .with_context(|| format!("failed to create {}", dest_dir.display()))?;
    let mut cmd = Command::new(find_binary("wimlib-imagex"));
    cmd.arg("split")
        .arg(src_wim)
        .arg(dest_dir.join("install.swm"))
        .arg(part_mib.to_string());
    run_with_percent_progress(
        cmd,
        &format!("`wimlib-imagex split` failed for {}", src_wim.display()),
        progress,
    )
}

/// Loop-mount a disk image read-only for the duration of `action`. UDF is
/// tried first: Windows ISOs only carry their real file tree in UDF.
pub(crate) fn with_image_mounted<F>(image: &Path, action: F) -> Result<()>
where
    F: FnOnce(&Path) -> Result<()>,
{
    let seq = MOUNT_SEQ.fetch_add(1, Ordering::Relaxed);
    let mount_dir = std::env::temp_dir().join(format!("rufix-iso-{}-{seq}", std::process::id()));
    std::fs::create_dir_all(&mount_dir)?;
    let mounted = run_checked(
        "mount",
        &[
            "-o",
            "loop,ro",
            "-t",
            "udf,iso9660",
            &image.to_string_lossy(),
            &mount_dir.to_string_lossy(),
        ],
    );
    let result = match mounted {
        Ok(()) => action(&mount_dir),
        Err(e) => Err(e.context(format!("failed to loop-mount {}", image.display()))),
    };
    let unmounted = unmount_retrying(&mount_dir);
    if unmounted.is_ok() {
        let _ = std::fs::remove_dir(&mount_dir);
    }
    result.and(unmounted)
}

/// Run a tool that prints `NN%` progress on stdout (with `\r` overwrites),
/// forwarding each new percentage as a progress event. On failure the error
/// starts with `failure` and carries the tool's stderr.
fn run_with_percent_progress(
    mut cmd: Command,
    failure: &str,
    progress: ProgressCallback<'_>,
) -> Result<()> {
    let program = cmd.get_program().to_string_lossy().to_string();
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("failed to execute `{program}`"))?;

    let mut stdout = child
        .stdout
        .take()
        .with_context(|| format!("`{program}` produced no stdout handle"))?;
    let stderr_handle = child.stderr.take().map(|stderr| {
        std::thread::spawn(move || {
            const MAX_STDERR: u64 = 64 * 1024;
            let mut text = String::new();
            let _ = stderr.take(MAX_STDERR).read_to_string(&mut text);
            text
        })
    });

    const CARRY_MAX: usize = 16;
    let mut window = [0u8; CARRY_MAX + 8192];
    let mut carry_len = 0usize;
    let mut last_reported: Option<u8> = None;
    loop {
        let n = stdout.read(&mut window[carry_len..])?;
        if n == 0 {
            break;
        }
        let total_len = carry_len + n;
        if let Some(percent) = last_percent(&window[..total_len]) {
            if last_reported != Some(percent) {
                last_reported = Some(percent);
                progress(WriteProgress::Progress {
                    fraction: percent as f64 / 100.0,
                    detail: format!("{percent}%"),
                });
            }
        }
        let next_carry = total_len.min(CARRY_MAX);
        window.copy_within(total_len - next_carry..total_len, 0);
        carry_len = next_carry;
    }

    let status = child
        .wait()
        .with_context(|| format!("failed to wait for `{program}`"))?;
    let stderr_text = stderr_handle
        .and_then(|handle| handle.join().ok())
        .unwrap_or_default();
    if !status.success() {
        anyhow::bail!("{failure}: {}", stderr_text.trim());
    }
    progress(WriteProgress::Progress {
        fraction: 1.0,
        detail: "100%".to_string(),
    });
    Ok(())
}

/// Stream a raw block device to a `.img`/`.vhd` file with fsync. Refuses
/// system/mounted devices. Returns the number of bytes written.
pub fn save_drive_to_image(device_path: &str, output_path: &Path) -> Result<u64> {
    if device_path.starts_with("/dev/") {
        ensure_root()?;
    }
    refuse_system_device(device_path)?;
    let mut input = File::open(device_path)
        .with_context(|| format!("failed to open device {} for reading", device_path))?;
    let mut output = File::create(output_path)
        .with_context(|| format!("failed to create image {}", output_path.display()))?;
    let mut buf = vec![0u8; COPY_CHUNK];
    let mut written = 0u64;
    loop {
        let n = read_full_chunk(&mut input, &mut buf)?;
        if n == 0 {
            break;
        }
        output.write_all(&buf[..n])?;
        written += n as u64;
    }
    output.sync_all()?;
    Ok(written)
}

pub(crate) fn run_checked(program: &str, args: &[&str]) -> Result<()> {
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
    fn autorun_keeps_an_existing_file_from_the_image() {
        let dir = std::env::temp_dir().join(format!("rufix-autorun-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(write_autorun(&dir, "MY USB", FileSystem::Fat32).unwrap());
        assert_eq!(
            std::fs::read_to_string(dir.join("autorun.inf")).unwrap(),
            "[autorun]\r\nlabel=MY USB\r\n"
        );

        std::fs::remove_file(dir.join("autorun.inf")).unwrap();
        let shipped = "[AutoRun.Amd64]\r\nopen=setup.exe\r\nicon=setup.exe,0\r\n";
        std::fs::write(dir.join("AUTORUN.INF"), shipped).unwrap();
        assert!(!write_autorun(&dir, "MY USB", FileSystem::Fat32).unwrap());
        assert_eq!(std::fs::read_to_string(dir.join("AUTORUN.INF")).unwrap(), shipped);
        assert!(!dir.join("autorun.inf").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bundled_tools_are_found_beside_the_executable() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("rufix-bundled-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("rufix");
        assert_eq!(bundled_tool(&exe, "ms-sys"), None, "nothing staged yet");
        for name in ["ms-sys", "syslinux", "grub-install", "sfdisk"] {
            std::fs::write(dir.join(name), "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(dir.join(name), std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        assert_eq!(bundled_tool(&exe, "ms-sys"), Some(dir.join("ms-sys")));
        assert_eq!(bundled_tool(&exe, "syslinux"), Some(dir.join("syslinux")));
        assert_eq!(bundled_tool(&exe, "grub-install"), Some(dir.join("grub-install")));
        assert_eq!(bundled_tool(&exe, "sfdisk"), None, "only bundled tools come from beside the exe");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn partition_naming_handles_sdx_and_nvme() {
        assert_eq!(partition_path("/dev/sdb", 1), "/dev/sdb1");
        assert_eq!(partition_path("/dev/nvme0n1", 2), "/dev/nvme0n1p2");
        assert_eq!(partition_path("/dev/mmcblk0", 1), "/dev/mmcblk0p1");
    }

    #[test]
    fn sfdisk_scripts_cover_all_schemes() {
        let size = 32 * 1024 * 1024 * 1024;
        let gpt = build_sfdisk_script(size, PartitionScheme::Gpt, FileSystem::Ntfs, true);
        assert!(gpt.starts_with("label: gpt\n"));
        assert!(gpt.contains(GPT_EFI_SYSTEM_GUID));
        assert!(gpt.contains("Main Data Partition"));

        let mbr = build_sfdisk_script(size, PartitionScheme::Mbr, FileSystem::Fat32, false);
        assert!(mbr.starts_with("label: dos\n"));
        assert!(mbr.contains("type=c"));
        assert!(!mbr.contains("type=ef"));

        assert_eq!(
            build_sfdisk_script(size, PartitionScheme::SuperFloppyDisk, FileSystem::Fat32, false),
            ""
        );
    }

    #[test]
    fn mkfs_args_use_cluster_size_flags() {
        let (prog, args) = format_command_args(
            FileSystem::Fat32,
            "WIN",
            ClusterSize::Bytes(8192),
            512,
            true,
        );
        assert_eq!(prog, "mkfs.fat");
        assert_eq!(args, ["-F", "32", "-s", "16", "-n", "WIN"]);

        let (prog, args) = format_command_args(
            FileSystem::Ntfs,
            "WIN",
            ClusterSize::Bytes(4096),
            512,
            false,
        );
        assert_eq!(prog, "mkfs.ntfs");
        assert!(!args.contains(&"-Q".to_string()));
        assert!(args.contains(&"-c".to_string()));

        let (_, args) = format_command_args(
            FileSystem::Ext4,
            "LINUX",
            ClusterSize::Bytes(1024),
            512,
            true,
        );
        assert!(args.contains(&"-b".to_string()));
    }

    #[test]
    fn unattend_path_follows_winpe_need() {
        let mut wue = WindowsUserExperience::default();
        assert_eq!(unattend_xml_relpath(&wue), "sources/$OEM$/$$/Panther/unattend.xml");
        wue.bypass_tpm_secureboot_ram = true;
        assert_eq!(unattend_xml_relpath(&wue), "autounattend.xml");
        wue = WindowsUserExperience::default();
        wue.silent_install = true;
        assert_eq!(unattend_xml_relpath(&wue), "autounattend.xml");
    }

    #[test]
    fn volume_label_sanitizes_for_all_fs() {
        assert_eq!(
            sanitize_volume_label("Windows 11 Pro!", FileSystem::Fat32),
            "WINDOWS 11"
        );
        assert_eq!(
            sanitize_volume_label("A/B\\C", FileSystem::Ext4),
            "ABC"
        );
        assert_eq!(sanitize_volume_label("", FileSystem::Ntfs), "RUFIX");
    }

    #[test]
    fn last_percent_reads_carriage_return_progress() {
        assert_eq!(last_percent(b"  0% 1 - a.iso"), Some(0));
        assert_eq!(last_percent(b" 42%\r 43%\r"), Some(43));
        assert_eq!(last_percent(b"100%"), Some(100));
        assert_eq!(last_percent(b"no progress here"), None);
        assert_eq!(last_percent(b"150%"), None);
    }

    #[test]
    fn dd_write_reports_monotonic_progress_and_copies_bytes() {
        let dir = std::env::temp_dir().join(format!("rufix-dd-progress-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("in.bin");
        let dst = dir.join("out.bin");
        let data: Vec<u8> = (0..(5 * 1024 * 1024 + 123))
            .map(|index| (index % 251) as u8)
            .collect();
        std::fs::write(&src, &data).unwrap();
        File::create(&dst).unwrap();

        let mut fractions = Vec::new();
        write_dd_image_with_progress(&src, dst.to_str().unwrap(), &mut |event| {
            if let WriteProgress::Progress { fraction, .. } = event {
                fractions.push(fraction);
            }
        })
        .unwrap();

        assert!(!fractions.is_empty());
        assert!(fractions.windows(2).all(|window| window[0] <= window[1]));
        assert_eq!(fractions.last().copied(), Some(1.0));
        assert_eq!(std::fs::read(&dst).unwrap(), data);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
