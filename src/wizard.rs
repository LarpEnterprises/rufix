//! Interactive terminal flashing wizard (`rufix wizard`).
//!
//! Mirrors the GPUI frontend's step-by-step flow using only stdin/stdout:
//! pick a target USB drive, pick an image, review every compatibility option,
//! confirm the destructive write, and watch a live progress bar while Rufix
//! partitions, formats and extracts the image.

use anyhow::{bail, Result};
use std::collections::HashSet;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use crate::devices::{format_bytes, list_devices, BlockDevice};
use crate::iso::{inspect_iso, IsoReport};
use crate::options::{
    BadBlocksPasses, BootSelection, FileSystem, ImageOption, RufusJobConfig, TargetSystem,
    WriteMode, MIB,
};
use crate::rules::{
    allowed_cluster_sizes, allowed_filesystems, allowed_partition_schemes, allowed_target_systems,
    can_enable_old_bios_fixes, can_enable_uefi_validation, reconcile_config,
};
use crate::writer::{
    build_format_plan, build_write_plan, execute_write_with_progress,
    format_drive_only_with_progress, format_options_from_config, sanitize_volume_label,
    write_options_from_config, WriteProgress,
};
use crate::wue::{validate_and_sanitize_username, wue_summary};

/// Entry point for `rufix wizard`.
pub fn run_wizard(dry_run: bool, assume_yes: bool) -> Result<()> {
    print_banner();

    if !dry_run && !is_root() {
        bail!(
            "writing to a USB drive requires root privileges.\n\
             Re-run the compiled binary with sudo/pkexec, for example:\n\n    \
             sudo ./target/debug/rufix wizard\n\n\
             Or add --dry-run to review the plan without writing."
        );
    }

    let (device, show_usb_hard_drives) = select_device()?;

    let mut cfg = RufusJobConfig::default();
    cfg.device_path = device.path.clone();
    cfg.advanced_drive.list_usb_hard_drives = show_usb_hard_drives;
    cfg.dry_run = dry_run;

    section(2, "What do you want to do?");
    let action = choose_index(
        "Choose an action:",
        &[
            "Flash a distro / Windows image to the drive".to_string(),
            "Format the drive only (no image)".to_string(),
            "Make the drive boot FreeDOS, Syslinux, GRUB, Grub4DOS or ReactOS (no image)".to_string(),
        ],
        0,
    )?;

    let report = if action == 1 {
        cfg.boot_selection = BootSelection::NonBootable;
        reconcile_config(&mut cfg, Some(&device), None);
        println!("Format-only mode selected.");
        None
    } else if action == 2 {
        let loaders = crate::standalone_boot::Loader::ALL;
        let names: Vec<String> = loaders.iter().map(|l| l.name().to_string()).collect();
        let pick = choose_index("Boot selection:", &names, 0)?;
        cfg.boot_selection = match loaders[pick] {
            crate::standalone_boot::Loader::FreeDos => BootSelection::FreeDos,
            crate::standalone_boot::Loader::Syslinux4 => BootSelection::Syslinux4,
            crate::standalone_boot::Loader::Syslinux6 => BootSelection::Syslinux6,
            crate::standalone_boot::Loader::Grub2 => BootSelection::Grub2,
            crate::standalone_boot::Loader::Grub4Dos => BootSelection::Grub4Dos,
            crate::standalone_boot::Loader::ReactOs => BootSelection::ReactOs,
        };
        reconcile_config(&mut cfg, Some(&device), None);
        println!("{} selected.", cfg.boot_selection.display_name());
        None
    } else {
        let (path, report) = select_image()?;
        cfg.boot_selection = BootSelection::DiskOrIsoImage;
        cfg.iso_path = Some(path);
        apply_image_defaults(&mut cfg, &device, &report);
        reconcile_config(&mut cfg, Some(&device), Some(&report));
        Some(report)
    };

    configure_layout(&mut cfg, &device, report.as_ref())?;
    configure_image_options(&mut cfg, &device, report.as_ref())?;
    configure_advanced_drive(&mut cfg, &device, report.as_ref())?;
    configure_format_options(&mut cfg)?;
    configure_wue(&mut cfg, &device, report.as_ref())?;

    reconcile_config(&mut cfg, Some(&device), report.as_ref());
    review(&cfg, &device, report.as_ref(), dry_run, assume_yes)?;

    if dry_run {
        println!(
            "\nDry run complete — no changes were made to {}.",
            device.path
        );
        return Ok(());
    }

    println!("\nStarting flash of {} ...\n", device.path);
    let mut bar = BarRenderer::new();
    let result = if cfg.boot_selection == BootSelection::DiskOrIsoImage {
        let opts = write_options_from_config(&cfg, device.clone());
        execute_write_with_progress(&opts, report.as_ref(), &mut |event| bar.handle(event))
    } else {
        let opts = format_options_from_config(&cfg, device.clone());
        format_drive_only_with_progress(&opts, &mut |event| bar.handle(event))
    };
    bar.finish();
    result?;

    println!("\nDone! {} is ready.", device.path);
    Ok(())
}

// ---------------------------------------------------------------------------
// Terminal helpers
// ---------------------------------------------------------------------------

fn print_banner() {
    println!();
    println!("Rufix flashing wizard");
    println!("=====================");
    println!("Step-by-step USB creation with live progress.");
    println!("Press Ctrl-C at any time to abort.\n");
}

fn section(step: u8, title: &str) {
    println!("\n=== Step {step}: {title} ===");
}

fn read_line(prompt: &str) -> Result<String> {
    print!("{prompt}");
    io::stdout().flush()?;
    let mut input = String::new();
    let read = io::stdin().read_line(&mut input)?;
    if read == 0 {
        bail!("standard input closed — wizard aborted");
    }
    Ok(input
        .trim_end_matches(|c| c == '\r' || c == '\n')
        .to_string())
}

fn choose_index(title: &str, items: &[String], default: usize) -> Result<usize> {
    if items.is_empty() {
        bail!("no choices available");
    }
    println!("\n{title}");
    for (index, item) in items.iter().enumerate() {
        let marker = if index == default { "*" } else { " " };
        println!("  {marker}{:>2}) {item}", index + 1);
    }
    let default = default.min(items.len() - 1);
    loop {
        let raw = read_line(&format!("Select [{}]: ", default + 1))?;
        let raw = raw.trim();
        if raw.is_empty() {
            return Ok(default);
        }
        if raw.eq_ignore_ascii_case("q") {
            bail!("aborted by user");
        }
        if let Ok(number) = raw.parse::<usize>() {
            if (1..=items.len()).contains(&number) {
                return Ok(number - 1);
            }
        }
        println!("  Please enter 1-{} (or q to quit).", items.len());
    }
}

fn prompt_bool(label: &str, default: bool) -> Result<bool> {
    let hint = if default { "Y/n" } else { "y/N" };
    loop {
        let raw = read_line(&format!("{label} [{hint}]: "))?;
        match raw.trim().to_ascii_lowercase().as_str() {
            "" => return Ok(default),
            "y" | "yes" => return Ok(true),
            "n" | "no" => return Ok(false),
            "q" | "quit" => bail!("aborted by user"),
            _ => println!("  Please answer y or n."),
        }
    }
}

fn prompt_text(label: &str, default: Option<&str>, allow_empty: bool) -> Result<String> {
    let hint = default.unwrap_or("");
    loop {
        let prompt = if hint.is_empty() {
            format!("{label}: ")
        } else {
            format!("{label} [{hint}]: ")
        };
        let raw = read_line(&prompt)?;
        let value = raw.trim();
        if value.is_empty() {
            if let Some(default) = default {
                return Ok(default.to_string());
            }
            if allow_empty {
                return Ok(String::new());
            }
            println!("  A value is required.");
            continue;
        }
        if value.eq_ignore_ascii_case("q") {
            bail!("aborted by user");
        }
        return Ok(value.to_string());
    }
}

fn prompt_optional(label: &str, current: Option<&str>) -> Result<Option<String>> {
    let hint = current.unwrap_or("(none)");
    let raw = read_line(&format!("{label} [{hint}] (empty = keep, '-' = clear): "))?;
    let value = raw.trim();
    if value.is_empty() {
        Ok(current.map(str::to_string))
    } else if value == "-" {
        Ok(None)
    } else if value.eq_ignore_ascii_case("q") {
        bail!("aborted by user");
    } else {
        Ok(Some(value.to_string()))
    }
}

fn expand_path(raw: &str) -> PathBuf {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("~/") {
        home_dir().join(rest)
    } else if trimmed == "~" {
        home_dir()
    } else {
        PathBuf::from(trimmed)
    }
}

fn is_root() -> bool {
    Command::new(crate::writer::find_binary("id"))
        .arg("-u")
        .output()
        .map(|output| String::from_utf8_lossy(&output.stdout).trim() == "0")
        .unwrap_or(false)
}

fn home_dir() -> PathBuf {
    if let Ok(user) = std::env::var("SUDO_USER") {
        let user = user.trim();
        if !user.is_empty() && user != "root" {
            if let Ok(output) = Command::new("getent").args(["passwd", user]).output() {
                if output.status.success() {
                    let text = String::from_utf8_lossy(&output.stdout);
                    if let Some(home) = text.trim().split(':').nth(5) {
                        if !home.is_empty() {
                            return PathBuf::from(home);
                        }
                    }
                }
            }
            let candidate = PathBuf::from("/home").join(user);
            if candidate.is_dir() {
                return candidate;
            }
        }
    }
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

// ---------------------------------------------------------------------------
// Drive selection
// ---------------------------------------------------------------------------

fn select_device() -> Result<(BlockDevice, bool)> {
    let mut show_usb_hard_drives = false;
    loop {
        section(1, "Target drive");
        let devices = list_devices(show_usb_hard_drives, false)?;
        if devices.is_empty() {
            if !show_usb_hard_drives {
                println!("No removable USB flash drives found.");
                if prompt_bool("Include non-removable USB hard drives too?", false)? {
                    show_usb_hard_drives = true;
                    continue;
                }
            }
            bail!("no writable USB drive found. Plug one in and run the wizard again.");
        }

        println!("Detected USB drives:");
        let mut choices = Vec::new();
        let mut selectable = Vec::new();
        for device in &devices {
            let model = format!("{} {}", device.vendor, device.model)
                .trim()
                .to_string();
            let label = device
                .label
                .as_deref()
                .filter(|label| !label.is_empty())
                .map(|label| format!(" label={label}"))
                .unwrap_or_default();
            let status = if device.read_only {
                "READ-ONLY".to_string()
            } else {
                format!("{}{}", device.transport, label)
            };
            choices.push(format!(
                "{:<13} {:>11}  {:<28}  {}",
                device.path,
                format_bytes(device.size_bytes),
                if model.is_empty() {
                    "(unknown model)"
                } else {
                    &model
                },
                status
            ));
            if !device.read_only && !device.has_system_mount {
                selectable.push(device.path.clone());
            }
        }
        choices.push(format!(
            "[rescan with USB hard drives {}]",
            if show_usb_hard_drives {
                "shown"
            } else {
                "hidden"
            }
        ));

        let default = devices
            .iter()
            .position(|device| selectable.contains(&device.path))
            .unwrap_or(0);
        let index = choose_index("Select the drive that will be erased:", &choices, default)?;

        if index == choices.len() - 1 {
            show_usb_hard_drives = !show_usb_hard_drives;
            continue;
        }

        let device = devices[index].clone();
        if device.read_only || device.has_system_mount {
            println!("That drive is protected and cannot be used. Pick another.");
            continue;
        }
        println!(
            "Selected {} ({}).",
            device.path,
            format_bytes(device.size_bytes)
        );
        return Ok((device, show_usb_hard_drives));
    }
}

// ---------------------------------------------------------------------------
// Image selection
// ---------------------------------------------------------------------------

fn select_image() -> Result<(PathBuf, IsoReport)> {
    section(3, "Source image");
    loop {
        let images = find_images();
        let mut choices: Vec<String> = images
            .iter()
            .map(|path| path.display().to_string())
            .collect();
        choices.push("Enter an image path manually...".to_string());

        let index = if images.is_empty() {
            println!("No ISO/IMG/VHD images found in the current directory, ~/Downloads, ~/Desktop or ~/Documents.");
            0
        } else {
            println!("Local distro / Windows images found:");
            choose_index("Select an image to flash:", &choices, 0)?
        };

        let path = if images.is_empty() || index == choices.len() - 1 {
            let raw = prompt_text("Image path (ISO, IMG, VHD)", None, false)?;
            expand_path(&raw)
        } else {
            images[index].clone()
        };

        if !path.is_file() {
            println!("{} is not a file.", path.display());
            if !prompt_bool("Try another image?", true)? {
                bail!("no readable image selected");
            }
            continue;
        }

        match inspect_iso(&path, false) {
            Ok(report) => {
                print_iso_summary(&report);
                return Ok((path, report));
            }
            Err(error) => {
                println!("Could not inspect {}: {error:#}", path.display());
                if !prompt_bool("Try another image?", true)? {
                    bail!("could not inspect the selected image");
                }
            }
        }
    }
}

fn find_images() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Ok(current) = std::env::current_dir() {
        dirs.push(current.clone());
        for sub in ["isos", "ISOs", "images"] {
            dirs.push(current.join(sub));
        }
    }
    let home = home_dir();
    for sub in ["Downloads", "Desktop", "Documents", ""] {
        dirs.push(home.join(sub));
    }

    let mut seen_dirs = HashSet::new();
    let mut seen_images = HashSet::new();
    let mut images = Vec::new();
    for dir in dirs {
        if !seen_dirs.insert(dir.clone()) {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() || !is_image_path(&path) {
                continue;
            }
            let key = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
            if seen_images.insert(key) {
                images.push(path);
            }
        }
    }
    images.sort();
    images
}

fn is_image_path(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|ext| ext.to_str())
            .map(|ext| ext.to_ascii_lowercase())
            .as_deref(),
        Some("iso" | "img" | "raw" | "vhd" | "vhdx")
    )
}

fn print_iso_summary(report: &IsoReport) {
    println!(
        "\nLoaded {} ({})",
        report.path,
        format_bytes(report.size_bytes)
    );
    println!(
        "  Windows media: {:<3}  UEFI boot: {:<3}  BIOS boot: {:<3}  ISOHybrid: {:<3}",
        yes_no(report.is_windows_iso),
        yes_no(report.has_efi_boot),
        yes_no(report.has_bios_boot),
        yes_no(report.is_isohybrid)
    );
    if report.is_dd_only {
        println!("  Raw disk image: yes (DD image mode is required)");
    }
    if report.has_4gb_file {
        println!(
            "  Large file: {} ({}) — {}",
            report.largest_file_path.as_deref().unwrap_or("unknown"),
            format_bytes(report.largest_file_size),
            if report.fat32_needs_wim_split() {
                "use NTFS + UEFI:NTFS, or FAT32 with install.wim split into .swm parts"
            } else {
                "too large for FAT32: use NTFS + UEFI:NTFS"
            }
        );
    }
    if report.uses_casper || report.has_persistence {
        println!("  Linux persistence is supported by this image.");
    }
}

fn yes_no(value: bool) -> &'static str {
    if value {
        "yes"
    } else {
        "no"
    }
}

fn apply_image_defaults(cfg: &mut RufusJobConfig, device: &BlockDevice, report: &IsoReport) {
    cfg.image_option = if report.uses_casper || report.has_persistence {
        ImageOption::Persistence { size_mb: 0 }
    } else {
        ImageOption::StandardWindowsInstallation
    };
    cfg.partition_scheme = report.recommended_scheme;
    cfg.target_system = report.recommended_target;
    cfg.file_system = report.recommended_fs;
    cfg.write_mode = if report.is_dd_only {
        WriteMode::DdImage
    } else {
        WriteMode::IsoImage
    };
    if report
        .volume_label
        .as_deref()
        .is_some_and(|l| !l.trim().is_empty())
    {
        cfg.volume_label = sanitize_volume_label(
            report.volume_label.as_deref().unwrap_or("RUFIX_WIN"),
            cfg.file_system,
        );
    } else {
        cfg.volume_label = if report.is_windows_iso {
            "RUFIX_WIN".to_string()
        } else {
            device.label.clone().unwrap_or_else(|| "RUFIX".to_string())
        };
    }
    cfg.user_edited_label = false;
}

// ---------------------------------------------------------------------------
// Layout / image options
// ---------------------------------------------------------------------------

fn configure_layout(
    cfg: &mut RufusJobConfig,
    device: &BlockDevice,
    report: Option<&IsoReport>,
) -> Result<()> {
    section(4, "Partition scheme, target system and file system");

    let schemes = allowed_partition_schemes(
        cfg.boot_selection,
        report,
        &cfg.advanced_drive,
        &cfg.image_option,
    );
    let labels: Vec<String> = schemes
        .iter()
        .map(|scheme| scheme.display_name().to_string())
        .collect();
    let default = schemes
        .iter()
        .position(|scheme| *scheme == cfg.partition_scheme)
        .unwrap_or(0);
    let index = choose_index("Partition scheme:", &labels, default)?;
    cfg.partition_scheme = schemes[index];
    reconcile_config(cfg, Some(device), report);

    let targets = allowed_target_systems(
        cfg.boot_selection,
        cfg.partition_scheme,
        report,
        &cfg.advanced_drive,
        &cfg.image_option,
    );
    let labels: Vec<String> = targets
        .iter()
        .map(|target| target.display_name().to_string())
        .collect();
    let default = targets
        .iter()
        .position(|target| *target == cfg.target_system)
        .unwrap_or(0);
    let index = choose_index("Target system:", &labels, default)?;
    cfg.target_system = targets[index];
    reconcile_config(cfg, Some(device), report);

    let filesystems = allowed_filesystems(
        cfg.boot_selection,
        device.size_bytes,
        cfg.target_system,
        report,
        &cfg.advanced_drive,
        &cfg.image_option,
    );
    let labels: Vec<String> = filesystems
        .iter()
        .map(|fs| fs.display_name(device.size_bytes).to_string())
        .collect();
    let default = filesystems
        .iter()
        .position(|fs| *fs == cfg.file_system)
        .unwrap_or(0);
    let index = choose_index("File system:", &labels, default)?;
    cfg.file_system = filesystems[index];
    reconcile_config(cfg, Some(device), report);

    let (clusters, default_cluster) =
        allowed_cluster_sizes(cfg.file_system, device.size_bytes, device.sector_size);
    let labels: Vec<String> = clusters
        .iter()
        .map(|cluster| cluster.display_name())
        .collect();
    let default = clusters
        .iter()
        .position(|cluster| *cluster == cfg.cluster_size)
        .unwrap_or_else(|| {
            clusters
                .iter()
                .position(|cluster| *cluster == default_cluster)
                .unwrap_or(0)
        });
    let index = choose_index("Cluster size:", &labels, default)?;
    cfg.cluster_size = clusters[index];

    let current = sanitize_volume_label(&cfg.volume_label, cfg.file_system);
    let label = prompt_text(
        &format!(
            "Volume label (max {} characters)",
            cfg.file_system.max_label_len()
        ),
        Some(&current),
        false,
    )?;
    cfg.volume_label = sanitize_volume_label(&label, cfg.file_system);
    cfg.user_edited_label = true;
    reconcile_config(cfg, Some(device), report);
    Ok(())
}

fn configure_image_options(
    cfg: &mut RufusJobConfig,
    device: &BlockDevice,
    report: Option<&IsoReport>,
) -> Result<()> {
    let Some(report) = report else {
        return Ok(());
    };
    section(5, "Image-specific options and write mode");

    if report.is_windows_iso || report.has_wintogo {
        let mut choices = vec!["Standard Windows installation".to_string()];
        if report.has_wintogo {
            choices.push("Windows To Go".to_string());
        }
        let default = usize::from(report.has_wintogo && cfg.image_option.is_windows_to_go());
        let index = choose_index("Image option:", &choices, default)?;
        cfg.image_option = if index == 1 {
            ImageOption::WindowsToGo
        } else {
            ImageOption::StandardWindowsInstallation
        };
    } else if report.uses_casper || report.has_persistence {
        let max_mb = (device.size_bytes / MIB).saturating_sub(256);
        let current = cfg.image_option.persistence_mb().min(max_mb);
        let raw = prompt_text(
            &format!("Persistence size in MB (0 = none, max {max_mb})"),
            Some(&current.to_string()),
            true,
        )?;
        let size_mb = raw.trim().parse::<u64>().unwrap_or(0).min(max_mb);
        cfg.image_option = ImageOption::Persistence { size_mb };
    } else {
        cfg.image_option = ImageOption::StandardWindowsInstallation;
        println!("No image-specific options apply; contents will be extracted normally.");
    }
    reconcile_config(cfg, Some(device), Some(report));

    if report.is_dd_only {
        cfg.write_mode = WriteMode::DdImage;
        println!("Raw disk image detected — DD image mode is required.");
    } else if report.is_isohybrid {
        let choices = vec![
            WriteMode::IsoImage.display_name().to_string(),
            WriteMode::DdImage.display_name().to_string(),
        ];
        let default = usize::from(cfg.write_mode == WriteMode::DdImage);
        let index = choose_index(
            "This is a hybrid ISO. Choose write mode:",
            &choices,
            default,
        )?;
        cfg.write_mode = if index == 1 {
            WriteMode::DdImage
        } else {
            WriteMode::IsoImage
        };
    } else {
        cfg.write_mode = WriteMode::IsoImage;
        println!("Writing in ISO image mode (recommended).");
    }
    Ok(())
}

fn will_use_uefi_ntfs(cfg: &RufusJobConfig, report: Option<&IsoReport>) -> bool {
    cfg.uefi_ntfs_img.is_some()
        || cfg.boot_selection == BootSelection::UefiNtfs
        || (report.is_some_and(|report| report.needs_uefi_ntfs)
            && matches!(cfg.file_system, FileSystem::Ntfs | FileSystem::Exfat))
        || ((cfg.file_system == FileSystem::Ntfs || cfg.file_system == FileSystem::Exfat)
            && matches!(
                cfg.target_system,
                TargetSystem::UefiNonCsm | TargetSystem::BiosOrUefi
            )
            && cfg.boot_selection == BootSelection::DiskOrIsoImage)
}

// ---------------------------------------------------------------------------
// Advanced drive & format properties
// ---------------------------------------------------------------------------

fn configure_advanced_drive(
    cfg: &mut RufusJobConfig,
    device: &BlockDevice,
    report: Option<&IsoReport>,
) -> Result<()> {
    section(6, "Advanced drive properties");
    let configure = prompt_bool("Configure advanced drive properties?", false)?;

    if configure {
        cfg.advanced_drive.list_usb_hard_drives = prompt_bool(
            "List USB hard drives?",
            cfg.advanced_drive.list_usb_hard_drives,
        )?;

        if can_enable_old_bios_fixes(
            cfg.boot_selection,
            cfg.partition_scheme,
            cfg.target_system,
            report,
        ) {
            cfg.advanced_drive.add_old_bios_fixes = prompt_bool(
                "Add fixes for old BIOSes?",
                cfg.advanced_drive.add_old_bios_fixes,
            )?;
        } else {
            cfg.advanced_drive.add_old_bios_fixes = false;
        }

        if can_enable_uefi_validation(
            cfg.boot_selection,
            cfg.target_system,
            report,
            &cfg.advanced_drive,
            &cfg.image_option,
        ) {
            cfg.advanced_drive.enable_uefi_media_validation = prompt_bool(
                "Enable UEFI media validation?",
                cfg.advanced_drive.enable_uefi_media_validation,
            )?;
        } else {
            cfg.advanced_drive.enable_uefi_media_validation = false;
        }

        cfg.advanced_drive.allow_dual_uefi_bios = prompt_bool(
            "Allow dual UEFI/BIOS (Alt-E)?",
            cfg.advanced_drive.allow_dual_uefi_bios,
        )?;
        cfg.advanced_drive.expert_mode =
            prompt_bool("Enable Expert mode?", cfg.advanced_drive.expert_mode)?;

        if prompt_bool(
            "Add an extra Windows drivers folder ($WinPEDriver$)?",
            cfg.drivers_dir.is_some(),
        )? {
            let current = cfg
                .drivers_dir
                .as_ref()
                .map(|path| path.display().to_string());
            if let Some(raw) = prompt_optional("Drivers folder", current.as_deref())? {
                cfg.drivers_dir = Some(expand_path(&raw));
            }
        } else {
            cfg.drivers_dir = None;
        }
    }

    // A UEFI:NTFS boot partition is required by some layouts regardless of
    // whether the user opened the advanced panel, so ask for the payload here.
    if will_use_uefi_ntfs(cfg, report) {
        let current = cfg
            .uefi_ntfs_img
            .as_ref()
            .map(|path| path.display().to_string());
        println!(
            "\nThis layout needs a UEFI:NTFS boot partition. Rufix builds it from {} \
             (downloaded once and hash-checked); you can supply your own image instead.",
            crate::uefi_ntfs::payload_description()
        );
        if let Some(raw) = prompt_optional(
            "Custom UEFI:NTFS image path (empty = keep, '-' = build automatically)",
            current.as_deref(),
        )? {
            let path = expand_path(&raw);
            if !path.is_file() {
                println!("warning: {} does not exist.", path.display());
            }
            cfg.uefi_ntfs_img = Some(path);
        } else {
            cfg.uefi_ntfs_img = None;
        }
    }

    reconcile_config(cfg, Some(device), report);
    Ok(())
}

fn configure_format_options(cfg: &mut RufusJobConfig) -> Result<()> {
    section(7, "Format options");
    cfg.advanced_format.quick_format =
        prompt_bool("Quick format?", cfg.advanced_format.quick_format)?;
    cfg.advanced_format.create_extended_label_and_icon = prompt_bool(
        "Create extended label and icon files (autorun.inf)?",
        cfg.advanced_format.create_extended_label_and_icon,
    )?;
    cfg.advanced_format.check_bad_blocks = prompt_bool(
        "Check device for bad blocks? (destructive and slow)",
        cfg.advanced_format.check_bad_blocks,
    )?;

    if cfg.advanced_format.check_bad_blocks {
        let passes = [
            BadBlocksPasses::OnePass,
            BadBlocksPasses::TwoPasses,
            BadBlocksPasses::FourPassesSlc,
            BadBlocksPasses::FourPassesMlc,
            BadBlocksPasses::FourPassesTlc,
        ];
        let labels: Vec<String> = passes
            .iter()
            .map(|pass| pass.display_name().to_string())
            .collect();
        let default = passes
            .iter()
            .position(|pass| *pass == cfg.advanced_format.bad_blocks_passes)
            .unwrap_or(0);
        let index = choose_index("Bad blocks passes:", &labels, default)?;
        cfg.advanced_format.bad_blocks_passes = passes[index];
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Windows User Experience
// ---------------------------------------------------------------------------

fn configure_wue(
    cfg: &mut RufusJobConfig,
    device: &BlockDevice,
    report: Option<&IsoReport>,
) -> Result<()> {
    let windows_media = report.is_some_and(|report| report.is_windows_iso || report.has_wintogo);
    if !windows_media && !cfg.wue.any_active() {
        return Ok(());
    }

    section(8, "Windows User Experience");
    if !prompt_bool(
        "Customize Windows unattended / User Experience options?",
        false,
    )? {
        return Ok(());
    }
    wue_menu(cfg, device, report)
}

fn wue_menu(
    cfg: &mut RufusJobConfig,
    device: &BlockDevice,
    report: Option<&IsoReport>,
) -> Result<()> {
    loop {
        println!();
        println!("Windows User Experience options:");
        for (index, (label, enabled)) in wue_flags(cfg).iter().enumerate() {
            println!(
                "  {:>2}) [{}] {label}",
                index + 1,
                if *enabled { "x" } else { " " }
            );
        }
        println!(
            "  13) Local account username: {}",
            if cfg.wue.local_username.is_empty() {
                "(not set)"
            } else {
                &cfg.wue.local_username
            }
        );
        println!(
            "  14) Silent install edition index: {}",
            cfg.wue.silent_edition_index
        );
        println!(
            "  15) Timezone override: {}",
            cfg.wue.timezone_override.as_deref().unwrap_or("(none)")
        );
        println!(
            "  16) Locale override: {}",
            cfg.wue.locale_override.as_deref().unwrap_or("(none)")
        );
        println!(
            "  17) Keyboard override: {}",
            cfg.wue.keyboard_override.as_deref().unwrap_or("(none)")
        );
        println!("   d) Done");

        let raw = read_line("Toggle an option or type 'd' when done: ")?;
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "d" | "done" => break,
            "1" => cfg.wue.bypass_tpm_secureboot_ram = !cfg.wue.bypass_tpm_secureboot_ram,
            "2" => {
                if cfg.wue.force_s_mode && !cfg.wue.bypass_online_account {
                    println!("  Online account bypass conflicts with S-Mode restriction.");
                } else {
                    cfg.wue.bypass_online_account = !cfg.wue.bypass_online_account;
                }
            }
            "3" => {
                cfg.wue.create_local_account = !cfg.wue.create_local_account;
                if cfg.wue.create_local_account && cfg.wue.local_username.is_empty() {
                    let username = prompt_text("Local account username", None, false)?;
                    set_username(cfg, &username);
                }
            }
            "4" => cfg.wue.duplicate_regional_options = !cfg.wue.duplicate_regional_options,
            "5" => cfg.wue.disable_data_collection = !cfg.wue.disable_data_collection,
            "6" => cfg.wue.disable_bitlocker = !cfg.wue.disable_bitlocker,
            "7" => {
                if cfg.wue.silent_install {
                    cfg.wue.silent_install = false;
                    cfg.confirm_silent_wipe = false;
                    println!("  Silent install disabled.");
                } else {
                    enable_silent_install(cfg)?;
                }
            }
            "8" => cfg.wue.qol_enhancements = !cfg.wue.qol_enhancements,
            "9" => cfg.wue.use_ms2023_bootloaders = !cfg.wue.use_ms2023_bootloaders,
            "10" => cfg.wue.apply_skusipolicy = !cfg.wue.apply_skusipolicy,
            "11" => cfg.wue.offline_internal_drives = !cfg.wue.offline_internal_drives,
            "12" => {
                if cfg.wue.force_s_mode {
                    cfg.wue.force_s_mode = false;
                } else if !cfg.advanced_drive.expert_mode {
                    println!("  Enable Expert mode under step 6 before using S-Mode.");
                } else {
                    cfg.wue.force_s_mode = true;
                    cfg.wue.bypass_online_account = false;
                }
            }
            "13" => {
                let current = if cfg.wue.local_username.is_empty() {
                    None
                } else {
                    Some(cfg.wue.local_username.as_str())
                };
                let raw = prompt_text("Local account username", current, false)?;
                set_username(cfg, &raw);
            }
            "14" => {
                let raw = prompt_text(
                    "Silent install edition index (1-32)",
                    Some(&cfg.wue.silent_edition_index.to_string()),
                    false,
                )?;
                cfg.wue.silent_edition_index = raw.trim().parse::<u32>().unwrap_or(1).clamp(1, 32);
            }
            "15" => {
                cfg.wue.timezone_override =
                    prompt_optional("Timezone override", cfg.wue.timezone_override.as_deref())?
            }
            "16" => {
                cfg.wue.locale_override =
                    prompt_optional("Locale override", cfg.wue.locale_override.as_deref())?
            }
            "17" => {
                cfg.wue.keyboard_override =
                    prompt_optional("Keyboard override", cfg.wue.keyboard_override.as_deref())?
            }
            "q" | "quit" => bail!("aborted by user"),
            _ => println!("  Unknown choice."),
        }
        reconcile_config(cfg, Some(device), report);
    }
    Ok(())
}

fn wue_flags(cfg: &RufusJobConfig) -> [(&'static str, bool); 12] {
    [
        (
            "Bypass TPM / Secure Boot / 4 GB RAM",
            cfg.wue.bypass_tpm_secureboot_ram,
        ),
        (
            "Bypass Microsoft online account",
            cfg.wue.bypass_online_account,
        ),
        ("Create a local account", cfg.wue.create_local_account),
        (
            "Duplicate host regional options",
            cfg.wue.duplicate_regional_options,
        ),
        (
            "Disable data collection / privacy prompts",
            cfg.wue.disable_data_collection,
        ),
        (
            "Disable BitLocker automatic encryption",
            cfg.wue.disable_bitlocker,
        ),
        (
            "Silent install (ERASES Disk 0 of the target PC)",
            cfg.wue.silent_install,
        ),
        ("Quality-of-life enhancements", cfg.wue.qol_enhancements),
        (
            "Use Windows CA 2023 bootloaders",
            cfg.wue.use_ms2023_bootloaders,
        ),
        ("Apply SkuSiPolicy.p7b", cfg.wue.apply_skusipolicy),
        (
            "Take internal drives offline (Windows To Go)",
            cfg.wue.offline_internal_drives,
        ),
        (
            "Restrict Windows to S-Mode (Expert mode)",
            cfg.wue.force_s_mode,
        ),
    ]
}

fn set_username(cfg: &mut RufusJobConfig, raw: &str) {
    match validate_and_sanitize_username(raw) {
        Ok(username) => cfg.wue.local_username = username,
        Err(error) => println!("  Invalid username: {error}"),
    }
}

fn enable_silent_install(cfg: &mut RufusJobConfig) -> Result<()> {
    const ACKS: [&str; 3] = [
        "I understand unattended installation will ERASE Disk 0 on the target PC.",
        "I have verified the target Edition Index matches the desired Windows edition.",
        "I confirm all important data on the destination PC and USB drive is backed up.",
    ];
    println!("\nWARNING: silent install will automatically wipe Disk 0 on the machine that boots this USB.");
    for (index, ack) in ACKS.iter().enumerate() {
        if !prompt_bool(&format!("Acknowledgement {}/3: {ack}", index + 1), false)? {
            println!("  Silent install NOT enabled.");
            cfg.wue.silent_install = false;
            cfg.confirm_silent_wipe = false;
            return Ok(());
        }
    }
    cfg.wue.silent_install = true;
    cfg.confirm_silent_wipe = true;
    println!("  Silent install enabled (all 3 warnings acknowledged).");
    Ok(())
}

// ---------------------------------------------------------------------------
// Review and progress bar
// ---------------------------------------------------------------------------

fn review(
    cfg: &RufusJobConfig,
    device: &BlockDevice,
    report: Option<&IsoReport>,
    dry_run: bool,
    assume_yes: bool,
) -> Result<()> {
    section(9, "Review & flash");

    println!("Target drive: {}", device.path);
    println!("  Size:       {}", format_bytes(device.size_bytes));
    println!(
        "  Model:      {}",
        format!("{} {}", device.vendor, device.model).trim()
    );
    if let Some(iso) = &cfg.iso_path {
        println!("Source image: {}", iso.display());
    } else {
        println!("Source image: (none — format only)");
    }
    println!(
        "Layout:       {} / {} / {} clusters",
        cfg.partition_scheme.display_name(),
        cfg.target_system.display_name(),
        cfg.cluster_size.display_name()
    );
    println!(
        "File system:  {}",
        cfg.file_system.display_name(device.size_bytes)
    );
    println!(
        "Volume label: {}",
        sanitize_volume_label(&cfg.volume_label, cfg.file_system)
    );
    if cfg.boot_selection == BootSelection::DiskOrIsoImage {
        println!("Write mode:   {}", cfg.write_mode.display_name());
        if report.is_some_and(|report| {
            report.is_windows_iso
                || report.has_wintogo
                || report.uses_casper
                || report.has_persistence
        }) {
            println!("Image option: {}", cfg.image_option.display_name());
        }
    }
    if cfg.advanced_format.check_bad_blocks {
        println!(
            "Bad blocks:   {}",
            cfg.advanced_format.bad_blocks_passes.display_name()
        );
    }
    if will_use_uefi_ntfs(cfg, report) {
        println!(
            "UEFI:NTFS:    {}",
            cfg.uefi_ntfs_img
                .as_ref()
                .map(|path| path.display().to_string())
                .unwrap_or_else(|| crate::uefi_ntfs::resolve_source(None).describe())
        );
    }
    for line in wue_summary(&cfg.wue) {
        println!("WUE:          {line}");
    }

    let steps = if cfg.boot_selection == BootSelection::DiskOrIsoImage {
        let opts = write_options_from_config(cfg, device.clone());
        build_write_plan(&opts, report)
    } else {
        let opts = format_options_from_config(cfg, device.clone());
        build_format_plan(&opts)
    };
    println!("\nPlanned operations:");
    for (index, step) in steps.iter().enumerate() {
        println!("  {}. {} — {}", index + 1, step.title, step.detail);
    }


    if dry_run {
        return Ok(());
    }
    if !assume_yes {
        println!(
            "\nWARNING: ALL DATA ON {} WILL BE PERMANENTLY ERASED!",
            device.path
        );
        let answer = read_line(&format!("Type '{}' to confirm: ", device.name))?;
        if answer.trim() != device.name {
            bail!("aborted — confirmation did not match");
        }
    }
    Ok(())
}

struct BarRenderer {
    fraction: f64,
    detail: String,
    last_draw: Instant,
    line_open: bool,
}

impl BarRenderer {
    fn new() -> Self {
        Self {
            fraction: 0.0,
            detail: String::new(),
            last_draw: Instant::now() - Duration::from_secs(1),
            line_open: false,
        }
    }

    fn handle(&mut self, event: WriteProgress) {
        match event {
            WriteProgress::Phase(name) => {
                if self.line_open {
                    println!();
                    self.line_open = false;
                }
                println!("-> {name}");
                self.fraction = 0.0;
                self.detail.clear();
                self.last_draw = Instant::now() - Duration::from_secs(1);
            }
            WriteProgress::Progress { fraction, detail } => {
                self.fraction = fraction.max(self.fraction).clamp(0.0, 1.0);
                self.detail = detail;
                if self.last_draw.elapsed() >= Duration::from_millis(80) || self.fraction >= 1.0 {
                    self.draw();
                }
            }
        }
    }

    fn draw(&mut self) {
        let width = 34usize;
        let filled = (self.fraction * width as f64).round() as usize;
        let bar = format!(
            "{}{}",
            "#".repeat(filled.min(width)),
            "-".repeat(width.saturating_sub(filled.min(width)))
        );
        let detail = truncate(&self.detail, 32);
        print!("\r  [{bar}] {:>3.0}%  {detail:<32}", self.fraction * 100.0);
        let _ = io::stdout().flush();
        self.line_open = true;
        self.last_draw = Instant::now();
    }

    fn finish(&mut self) {
        if self.line_open {
            println!();
            self.line_open = false;
        }
    }
}

fn truncate(text: &str, width: usize) -> String {
    if text.chars().count() <= width {
        return text.to_string();
    }
    let keep = width.saturating_sub(3);
    format!("{}...", text.chars().take(keep).collect::<String>())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::options::{PartitionScheme, GIB};

    fn usb_device(path: &str) -> BlockDevice {
        BlockDevice {
            name: path.trim_start_matches("/dev/").to_string(),
            path: path.to_string(),
            size_bytes: 32 * GIB,
            model: "Flash Disk".into(),
            vendor: "SanDisk".into(),
            transport: "usb".into(),
            removable: true,
            is_usb: true,
            sector_size: 512,
            label: Some("USB".into()),
            read_only: false,
            has_system_mount: false,
            partitions: Vec::new(),
        }
    }

    #[test]
    fn image_extensions_are_case_insensitive() {
        assert!(is_image_path(Path::new("Win11.ISO")));
        assert!(is_image_path(Path::new("ubuntu.img")));
        assert!(is_image_path(Path::new("disk.vhdx")));
        assert!(!is_image_path(Path::new("notes.txt")));
    }

    #[test]
    fn uefi_ntfs_is_required_for_ntfs_uefi_media() {
        let mut cfg = RufusJobConfig::default();
        cfg.boot_selection = BootSelection::DiskOrIsoImage;
        cfg.file_system = FileSystem::Ntfs;
        cfg.target_system = TargetSystem::UefiNonCsm;
        assert!(will_use_uefi_ntfs(&cfg, None));

        cfg.file_system = FileSystem::Fat32;
        assert!(!will_use_uefi_ntfs(&cfg, None));
    }

    #[test]
    fn image_defaults_follow_iso_recommendations() {
        let device = usb_device("/dev/sdb");
        let report = IsoReport {
            path: "/tmp/Win11.iso".into(),
            size_bytes: 5 * GIB,
            is_isohybrid: true,
            is_dd_only: false,
            is_windows_iso: true,
            has_efi_boot: true,
            has_bios_boot: false,
            has_panther_unattend: false,
            has_root_autounattend: false,
            has_wintogo: true,
            has_persistence: false,
            uses_casper: false,
            detected_arch: crate::options::Architecture::Amd64,
            volume_label: Some("WIN11".into()),
            install_image_path: Some("sources/install.wim".into()),
            install_image_size: Some(5 * GIB),
            has_4gb_file: true,
            largest_file_path: Some("sources/install.wim".into()),
            largest_file_size: 5 * GIB,
            recommended_scheme: PartitionScheme::Gpt,
            recommended_target: TargetSystem::UefiNonCsm,
            recommended_fs: FileSystem::Ntfs,
            needs_uefi_ntfs: true,
            checksums: None,
        };
        let mut cfg = RufusJobConfig::default();
        apply_image_defaults(&mut cfg, &device, &report);
        assert_eq!(cfg.partition_scheme, PartitionScheme::Gpt);
        assert_eq!(cfg.target_system, TargetSystem::UefiNonCsm);
        assert_eq!(cfg.file_system, FileSystem::Ntfs);
        assert_eq!(cfg.write_mode, WriteMode::IsoImage);
        assert_eq!(cfg.volume_label, "WIN11");
    }

    #[test]
    fn truncate_keeps_short_details_intact() {
        assert_eq!(truncate("1.2 GiB / 4.0 GiB", 32), "1.2 GiB / 4.0 GiB");
        assert_eq!(truncate("abcdefghij", 6), "abc...");
    }
}
