use anyhow::{Context, Result};
use clap::{Parser, Subcommand, ValueEnum};
use rufix::devices::{format_bytes, list_devices};
use rufix::iso::{inspect_iso, PartitionScheme, TargetFilesystem};
use rufix::profile::RufixProfile;
use rufix::unattend::generate_unattend_xml;
use rufix::verify::{verify_partition_fs, verify_raw_prefix_sha256};
use rufix::wizard::run_interactive_wizard;
use rufix::writer::{
    build_format_plan, build_write_plan, execute_write, format_drive_only, partition_path,
    FormatOnlyOptions, WriteOptions,
};
use std::io::{self, Write};
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "rufix",
    version,
    about = "Linux Rufus-like bootable Windows USB creator with built-in unattended setup generator"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Copy, Clone, ValueEnum)]
enum CliScheme {
    Gpt,
    Mbr,
}

impl From<CliScheme> for PartitionScheme {
    fn from(s: CliScheme) -> Self {
        match s {
            CliScheme::Gpt => PartitionScheme::Gpt,
            CliScheme::Mbr => PartitionScheme::Mbr,
        }
    }
}

#[derive(Copy, Clone, ValueEnum)]
enum CliFs {
    Fat32,
    Ntfs,
    Exfat,
    Ext4,
}

impl From<CliFs> for TargetFilesystem {
    fn from(f: CliFs) -> Self {
        match f {
            CliFs::Fat32 => TargetFilesystem::Fat32,
            CliFs::Ntfs => TargetFilesystem::Ntfs,
            CliFs::Exfat => TargetFilesystem::Exfat,
            CliFs::Ext4 => TargetFilesystem::Ext4,
        }
    }
}

#[derive(Subcommand)]
enum Commands {
    /// List candidate USB block devices on Linux
    Devices {
        /// Also show fixed/internal disks (marked with warnings)
        #[arg(long)]
        all: bool,
        /// Output machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Inspect an ISO image (Windows detection, >4 GiB check, bootloaders, optional SHA-256)
    Inspect {
        /// Path to the .iso file
        iso: PathBuf,
        /// Compute SHA-256 checksum
        #[arg(long)]
        hash: bool,
        /// Output machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// List built-in unattended setup presets
    Presets,

    /// Run the plain-language interactive wizard to create a profile and autounattend.xml
    Wizard {
        /// Save resulting profile JSON (.rufix.json)
        #[arg(long)]
        save_profile: Option<PathBuf>,
        /// Save generated XML directly to a file
        #[arg(long)]
        output_xml: Option<PathBuf>,
    },

    /// Generate autounattend.xml from a preset or .rufix.json profile
    Generate {
        /// Built-in preset name (just-works, clean-private, gaming-rig, virtual-machine, hands-off)
        #[arg(long, conflicts_with = "profile")]
        preset: Option<String>,
        /// Path to a .rufix.json profile file
        #[arg(long)]
        profile: Option<PathBuf>,
        /// Override local username
        #[arg(long)]
        username: Option<String>,
        /// Output path (defaults to stdout)
        #[arg(short, long)]
        output: Option<PathBuf>,
        /// Also print plain-English summary to stderr
        #[arg(long)]
        summary: bool,
    },

    /// Create a bootable USB drive from an ISO (with optional autounattend.xml)
    Write {
        /// Path to Windows/Linux ISO or raw image
        #[arg(long)]
        iso: PathBuf,
        /// Target block device path (e.g. /dev/sdb)
        #[arg(long)]
        device: String,
        /// Partition scheme (defaults to ISO recommendation)
        #[arg(long)]
        scheme: Option<CliScheme>,
        /// Target filesystem (defaults to ISO recommendation)
        #[arg(long)]
        fs: Option<CliFs>,
        /// Volume label
        #[arg(long, default_value = "RUFIX_WIN")]
        label: String,
        /// Write raw image in DD mode instead of ISO file-mode
        #[arg(long)]
        dd: bool,
        /// Path to uefi-ntfs.img when using NTFS/exFAT on UEFI
        #[arg(long)]
        uefi_ntfs_img: Option<PathBuf>,
        /// Built-in unattended preset to write onto the USB
        #[arg(long, conflicts_with = "profile")]
        preset: Option<String>,
        /// Path to .rufix.json profile to write onto the USB
        #[arg(long)]
        profile: Option<PathBuf>,
        /// Optional folder of extra Windows drivers to copy to $WinPEDriver$
        #[arg(long)]
        drivers: Option<PathBuf>,
        /// Preview the full Rufus-style write plan without touching the disk
        #[arg(long)]
        dry_run: bool,
        /// Skip interactive confirmation prompt (dangerous)
        #[arg(long)]
        yes: bool,
    },

    /// Format a drive only (partition + filesystem, no ISO written)
    Format {
        /// Target block device path (e.g. /dev/sdb)
        #[arg(long)]
        device: String,
        /// Target filesystem
        #[arg(long, value_enum)]
        fs: CliFs,
        /// Partition scheme
        #[arg(long, value_enum)]
        scheme: CliScheme,
        /// Volume label
        #[arg(long)]
        label: String,
        /// Path to uefi-ntfs.img; enables the 1 MiB UEFI:NTFS partition
        #[arg(long)]
        uefi_ntfs_img: Option<PathBuf>,
        /// Run a read-only filesystem check after formatting
        #[arg(long)]
        verify: bool,
        /// Preview the format plan without touching the disk
        #[arg(long)]
        dry_run: bool,
        /// Skip interactive confirmation prompt (dangerous)
        #[arg(long)]
        yes: bool,
    },

    /// Verify a partition filesystem or a raw image prefix checksum
    Verify {
        /// Partition to check with fsck (mutually exclusive with --device)
        #[arg(long)]
        part: Option<String>,
        /// Filesystem of --part (required with --part)
        #[arg(long, value_enum)]
        fs: Option<CliFs>,
        /// Device/file whose prefix should be hashed (mutually exclusive with --part)
        #[arg(long)]
        device: Option<String>,
        /// Number of bytes to hash (required with --device)
        #[arg(long)]
        bytes: Option<u64>,
        /// Expected SHA-256 hex digest (required with --device)
        #[arg(long)]
        expected_sha256: Option<String>,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();

    match cli.command {
        Commands::Devices { all, json } => {
            let devs = list_devices(all)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&devs)?);
                return Ok(());
            }
            if devs.is_empty() {
                println!("No removable USB drives detected. Pass `--all` to inspect all disks.");
                return Ok(());
            }
            println!(
                "{:<14} {:<10} {:<8} {:<24} {}",
                "DEVICE", "SIZE", "TRAN", "MODEL", "STATUS"
            );
            for d in devs {
                let model = format!("{} {}", d.vendor, d.model).trim().to_string();
                let status = if d.has_system_mount {
                    "SYSTEM DISK (PROTECTED)"
                } else if d.read_only {
                    "READ-ONLY"
                } else {
                    "READY"
                };
                println!(
                    "{:<14} {:<10} {:<8} {:<24} {}",
                    d.path,
                    format_bytes(d.size_bytes),
                    d.transport,
                    model,
                    status
                );
            }
        }

        Commands::Inspect { iso, hash, json } => {
            let report = inspect_iso(&iso, hash)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
                return Ok(());
            }
            println!("ISO Report: {}", report.path);
            println!("  Size:               {}", format_bytes(report.size_bytes));
            println!(
                "  Windows ISO:        {}",
                if report.is_windows_iso { "yes" } else { "no" }
            );
            println!(
                "  Boot modes:         UEFI={} | BIOS={}",
                report.has_efi_boot, report.has_bios_boot
            );
            if let Some(img) = &report.install_image_path {
                println!(
                    "  Install image:      {} ({})",
                    img,
                    format_bytes(report.install_image_size.unwrap_or(0))
                );
            }
            println!(
                "  File > 4 GiB:       {}",
                if report.has_file_over_4gb {
                    "YES (exceeds FAT32 limit)"
                } else {
                    "no"
                }
            );
            println!(
                "  Recommended layout: {:?} + {:?}{}",
                report.recommended_scheme,
                report.recommended_fs,
                if report.needs_uefi_ntfs {
                    " (+ UEFI:NTFS boot partition)"
                } else {
                    ""
                }
            );
            if let Some(sha) = &report.sha256 {
                println!("  SHA-256:            {}", sha);
            }
        }

        Commands::Presets => {
            println!("Available Rufix presets:\n");
            for p in RufixProfile::all_presets() {
                println!("  {:<18} {}", p.name, p.description);
            }
        }

        Commands::Wizard {
            save_profile,
            output_xml,
        } => {
            let profile = run_interactive_wizard()?;
            if let Some(p_path) = save_profile {
                profile.save(&p_path)?;
                println!("Saved profile to {}", p_path.display());
            }
            let xml = generate_unattend_xml(&profile);
            if let Some(xml_path) = output_xml {
                std::fs::write(&xml_path, &xml)?;
                println!("Saved {} to {}", profile.xml_filename(), xml_path.display());
            } else {
                println!("--- {} ---\n{}", profile.xml_filename(), xml);
            }
        }

        Commands::Generate {
            preset,
            profile,
            username,
            output,
            summary,
        } => {
            let mut prof = if let Some(path) = profile {
                RufixProfile::load(&path)?
            } else {
                let name = preset.as_deref().unwrap_or("just-works");
                RufixProfile::preset(name)?
            };

            if let Some(user) = username {
                if let Some(acc) = prof.account.as_mut() {
                    acc.username = user;
                }
            }

            if summary {
                eprintln!("Plain-English summary:");
                for line in prof.plain_english_summary() {
                    eprintln!("  • {}", line);
                }
            }

            let xml = generate_unattend_xml(&prof);
            if let Some(out_path) = output {
                std::fs::write(&out_path, &xml)?;
                eprintln!(
                    "Wrote {} ({} bytes)",
                    out_path.display(),
                    xml.len()
                );
            } else {
                print!("{}", xml);
            }
        }

        Commands::Write {
            iso,
            device,
            scheme,
            fs,
            label,
            dd,
            uefi_ntfs_img,
            preset,
            profile,
            drivers,
            dry_run,
            yes,
        } => {
            let all_devs = list_devices(true)?;
            let target_dev = all_devs
                .into_iter()
                .find(|d| d.path == device)
                .with_context(|| format!("block device {} not found", device))?;

            let iso_report = if dd {
                None
            } else {
                Some(inspect_iso(&iso, false)?)
            };

            let resolved_scheme = scheme
                .map(Into::into)
                .or_else(|| iso_report.as_ref().map(|r| r.recommended_scheme))
                .unwrap_or(PartitionScheme::Gpt);

            let resolved_fs = fs
                .map(Into::into)
                .or_else(|| iso_report.as_ref().map(|r| r.recommended_fs))
                .unwrap_or(TargetFilesystem::Ntfs);

            let use_uefi_ntfs = !dd
                && (resolved_fs == TargetFilesystem::Ntfs || resolved_fs == TargetFilesystem::Exfat)
                && iso_report.as_ref().map(|r| r.has_efi_boot).unwrap_or(true);

            let resolved_profile = if let Some(path) = profile {
                Some(RufixProfile::load(&path)?)
            } else if let Some(preset_name) = preset {
                Some(RufixProfile::preset(&preset_name)?)
            } else {
                None
            };

            let opts = WriteOptions {
                iso_path: iso,
                device: target_dev.clone(),
                scheme: resolved_scheme,
                filesystem: resolved_fs,
                label,
                use_uefi_ntfs,
                uefi_ntfs_img,
                dd_mode: dd,
                profile: resolved_profile.clone(),
                drivers_dir: drivers,
                dry_run,
            };

            // Plain-English pre-flight review
            println!("=== Rufix Write Summary ===");
            println!(
                "  Target drive: {} ({} {}, {})",
                target_dev.path,
                target_dev.vendor,
                target_dev.model,
                format_bytes(target_dev.size_bytes)
            );
            if let Some(prof) = &resolved_profile {
                println!("\nUnattended Setup:");
                for line in prof.plain_english_summary() {
                    println!("  • {}", line);
                }
            }
            println!("\nPlanned Disk Steps:");
            for (i, step) in build_write_plan(&opts, iso_report.as_ref())
                .iter()
                .enumerate()
            {
                println!("  {}. {} — {}", i + 1, step.title, step.detail);
            }

            if !dry_run && !yes {
                println!(
                    "\nWARNING: ALL DATA ON {} WILL BE PERMANENTLY ERASED!",
                    target_dev.path
                );
                print!("Type '{}' to confirm: ", target_dev.name);
                io::stdout().flush()?;
                let mut confirm = String::new();
                io::stdin().read_line(&mut confirm)?;
                if confirm.trim() != target_dev.name {
                    println!("Aborted.");
                    return Ok(());
                }
            }

            execute_write(&opts, iso_report.as_ref())?;
            if !dry_run {
                println!("\nDone! {} is ready to boot.", target_dev.path);
            }
        }

        Commands::Format {
            device,
            fs,
            scheme,
            label,
            uefi_ntfs_img,
            verify,
            dry_run,
            yes,
        } => {
            let all_devs = list_devices(true)?;
            let target_dev = all_devs
                .into_iter()
                .find(|d| d.path == device)
                .with_context(|| format!("block device {} not found", device))?;

            if target_dev.has_system_mount {
                anyhow::bail!(
                    "REFUSED: {} contains a mounted system filesystem (/, /boot, /home, etc.)",
                    target_dev.path
                );
            }

            let opts = FormatOnlyOptions {
                device: target_dev.clone(),
                scheme: scheme.into(),
                filesystem: fs.into(),
                label,
                use_uefi_ntfs: uefi_ntfs_img.is_some(),
                uefi_ntfs_img,
                dry_run,
            };

            println!("=== Rufix Format Summary ===");
            println!(
                "  Target drive: {} ({} {}, {})",
                target_dev.path,
                target_dev.vendor,
                target_dev.model,
                format_bytes(target_dev.size_bytes)
            );
            for (i, step) in build_format_plan(&opts).iter().enumerate() {
                println!("  {}. {} — {}", i + 1, step.title, step.detail);
            }

            if !dry_run && !yes {
                println!(
                    "\nWARNING: ALL DATA ON {} WILL BE PERMANENTLY ERASED!",
                    target_dev.path
                );
                print!("Type '{}' to confirm: ", target_dev.name);
                io::stdout().flush()?;
                let mut confirm = String::new();
                io::stdin().read_line(&mut confirm)?;
                if confirm.trim() != target_dev.name {
                    println!("Aborted.");
                    return Ok(());
                }
            }

            format_drive_only(&opts)?;

            if verify && !dry_run {
                let part1 = partition_path(&target_dev.path, 1);
                let res = verify_partition_fs(&part1, opts.filesystem)?;
                println!("Filesystem check: {} on {}", res.tool, part1);
                println!("  Passed:    {}", res.passed);
                println!("  Exit code: {}", res.exit_code);
                println!("  Output:\n{}", res.output);
                if !res.passed {
                    anyhow::bail!("filesystem verification failed for {}", part1);
                }
            }

            if !dry_run {
                println!("\nDone! {} is formatted.", target_dev.path);
            }
        }

        Commands::Verify {
            part,
            fs,
            device,
            bytes,
            expected_sha256,
        } => {
            if let Some(part_path) = part {
                let fs = fs.context("--fs is required together with --part")?;
                let res = verify_partition_fs(&part_path, fs.into())?;
                println!("Filesystem check: {} on {}", res.tool, part_path);
                println!("  Passed:    {}", res.passed);
                println!("  Exit code: {}", res.exit_code);
                println!("  Output:\n{}", res.output);
                if !res.passed {
                    anyhow::bail!("filesystem verification failed for {}", part_path);
                }
            } else if let Some(device_path) = device {
                let bytes = bytes.context("--bytes is required together with --device")?;
                let expected = expected_sha256
                    .context("--expected-sha256 is required together with --device")?;
                let matched = verify_raw_prefix_sha256(&device_path, bytes, &expected)?;
                println!(
                    "SHA-256 prefix check for {} ({} bytes): {}",
                    device_path,
                    bytes,
                    if matched { "MATCH" } else { "MISMATCH" }
                );
                if !matched {
                    anyhow::bail!("SHA-256 mismatch for {}", device_path);
                }
            } else {
                anyhow::bail!(
                    "verify requires either --part <partition> --fs <fs> or --device <dev> --bytes <n> --expected-sha256 <hex>"
                );
            }
        }
    }

    Ok(())
}
