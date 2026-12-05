use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand, ValueEnum};
use rufix::devices::{format_bytes, list_devices};
use rufix::hash::compute_all_checksums;
use rufix::iso::inspect_iso;
use rufix::options::{
    AdvancedDriveProperties, AdvancedFormatOptions, Architecture, BadBlocksPasses, BootSelection,
    ClusterSize, FileSystem, ImageOption, PartitionScheme, RufusJobConfig, TargetSystem, WriteMode,
    WindowsUserExperience,
};
use rufix::rules::reconcile_config;
use rufix::verify::{verify_partition_fs, verify_raw_prefix_sha256};
use rufix::writer::{
    build_format_plan, build_write_plan, execute_write_with_progress, format_drive_only,
    format_options_from_config, partition_path, save_drive_to_image, write_options_from_config,
    WriteProgress,
};
use rufix::wue::{generate_unattend_xml, wue_summary};
use std::io::{self, Write};
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "rufix",
    version,
    about = "Linux Rufus 4.17 parity tool: bootable USB creator + WUE answer-file studio"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Copy, Clone, ValueEnum)]
enum CliScheme {
    Gpt,
    Mbr,
    Sfd,
}
impl From<CliScheme> for PartitionScheme {
    fn from(s: CliScheme) -> Self {
        match s {
            CliScheme::Gpt => Self::Gpt,
            CliScheme::Mbr => Self::Mbr,
            CliScheme::Sfd => Self::SuperFloppyDisk,
        }
    }
}

#[derive(Copy, Clone, ValueEnum)]
enum CliFs {
    Fat16,
    Fat32,
    Ntfs,
    Udf,
    Exfat,
    Ext2,
    Ext3,
    Ext4,
}
impl From<CliFs> for FileSystem {
    fn from(f: CliFs) -> Self {
        match f {
            CliFs::Fat16 => Self::Fat16,
            CliFs::Fat32 => Self::Fat32,
            CliFs::Ntfs => Self::Ntfs,
            CliFs::Udf => Self::Udf,
            CliFs::Exfat => Self::Exfat,
            CliFs::Ext2 => Self::Ext2,
            CliFs::Ext3 => Self::Ext3,
            CliFs::Ext4 => Self::Ext4,
        }
    }
}

#[derive(Copy, Clone, ValueEnum)]
enum CliTarget {
    BiosOrUefiCsm,
    UefiNonCsm,
    BiosOrUefi,
}
impl From<CliTarget> for TargetSystem {
    fn from(t: CliTarget) -> Self {
        match t {
            CliTarget::BiosOrUefiCsm => Self::BiosOrUefiCsm,
            CliTarget::UefiNonCsm => Self::UefiNonCsm,
            CliTarget::BiosOrUefi => Self::BiosOrUefi,
        }
    }
}

#[derive(Copy, Clone, ValueEnum)]
enum CliBoot {
    NonBootable,
    DiskOrIsoImage,
    MsDos,
    FreeDos,
    Syslinux4,
    Syslinux6,
    ReactOs,
    Grub2,
    Grub4Dos,
    UefiNtfs,
    Ventoy,
}
impl From<CliBoot> for BootSelection {
    fn from(b: CliBoot) -> Self {
        match b {
            CliBoot::NonBootable => Self::NonBootable,
            CliBoot::DiskOrIsoImage => Self::DiskOrIsoImage,
            CliBoot::MsDos => Self::MsDos,
            CliBoot::FreeDos => Self::FreeDos,
            CliBoot::Syslinux4 => Self::Syslinux4,
            CliBoot::Syslinux6 => Self::Syslinux6,
            CliBoot::ReactOs => Self::ReactOs,
            CliBoot::Grub2 => Self::Grub2,
            CliBoot::Grub4Dos => Self::Grub4Dos,
            CliBoot::UefiNtfs => Self::UefiNtfs,
            CliBoot::Ventoy => Self::Ventoy,
        }
    }
}

#[derive(Copy, Clone, ValueEnum)]
enum CliPasses {
    One,
    Two,
    FourSlc,
    FourMlc,
    FourTlc,
}
impl From<CliPasses> for BadBlocksPasses {
    fn from(p: CliPasses) -> Self {
        match p {
            CliPasses::One => Self::OnePass,
            CliPasses::Two => Self::TwoPasses,
            CliPasses::FourSlc => Self::FourPassesSlc,
            CliPasses::FourMlc => Self::FourPassesMlc,
            CliPasses::FourTlc => Self::FourPassesTlc,
        }
    }
}

#[derive(Copy, Clone, ValueEnum)]
enum CliWriteMode {
    Iso,
    Dd,
}
impl From<CliWriteMode> for WriteMode {
    fn from(m: CliWriteMode) -> Self {
        match m {
            CliWriteMode::Iso => Self::IsoImage,
            CliWriteMode::Dd => Self::DdImage,
        }
    }
}

#[derive(Copy, Clone, ValueEnum)]
enum CliImageOption {
    Standard,
    W2G,
    Persistence,
}

#[derive(Copy, Clone, ValueEnum)]
enum CliArch {
    Amd64,
    Arm64,
    X86,
}
impl From<CliArch> for Architecture {
    fn from(a: CliArch) -> Self {
        match a {
            CliArch::Amd64 => Self::Amd64,
            CliArch::Arm64 => Self::Arm64,
            CliArch::X86 => Self::X86,
        }
    }
}

/// All 12 Rufus 4.17 Windows User Experience flags. No presets.
#[derive(Args, Clone)]
struct WueArgs {
    #[arg(long)]
    bypass_tpm_secureboot_ram: bool,
    #[arg(long)]
    bypass_online_account: bool,
    #[arg(long)]
    create_local_account: bool,
    #[arg(long)]
    username: Option<String>,
    #[arg(long)]
    duplicate_regional_options: bool,
    #[arg(long)]
    timezone: Option<String>,
    #[arg(long)]
    locale: Option<String>,
    #[arg(long)]
    keyboard: Option<String>,
    #[arg(long)]
    disable_data_collection: bool,
    #[arg(long)]
    disable_bitlocker: bool,
    #[arg(long)]
    silent_install: bool,
    #[arg(long)]
    edition_index: Option<u32>,
    #[arg(long)]
    qol_enhancements: bool,
    #[arg(long)]
    use_ms2023_bootloaders: bool,
    #[arg(long)]
    apply_skusipolicy: bool,
    #[arg(long)]
    offline_internal_drives: bool,
    #[arg(long)]
    force_s_mode: bool,
    /// Use your own answer file instead of the options above (placed as
    /// autounattend.xml if it has a windowsPE pass, else in $OEM$\Panther)
    #[arg(long)]
    unattend_file: Option<PathBuf>,
    /// Name the installed PC (15 characters max: letters, digits, hyphens)
    #[arg(long)]
    computer_name: Option<String>,
    /// Command run as SYSTEM during setup (specialize pass); repeatable
    #[arg(long = "setup-command")]
    setup_commands: Vec<String>,
    /// Command run at the first sign-in; repeatable
    #[arg(long = "first-logon-command")]
    first_logon_commands: Vec<String>,
}

impl WueArgs {
    fn into_wue(self) -> WindowsUserExperience {
        WindowsUserExperience {
            bypass_tpm_secureboot_ram: self.bypass_tpm_secureboot_ram,
            bypass_online_account: self.bypass_online_account,
            create_local_account: self.create_local_account,
            local_username: self.username.unwrap_or_default(),
            duplicate_regional_options: self.duplicate_regional_options,
            timezone_override: self.timezone,
            locale_override: self.locale,
            keyboard_override: self.keyboard,
            disable_data_collection: self.disable_data_collection,
            disable_bitlocker: self.disable_bitlocker,
            silent_install: self.silent_install,
            silent_edition_index: self.edition_index.unwrap_or(1),
            qol_enhancements: self.qol_enhancements,
            use_ms2023_bootloaders: self.use_ms2023_bootloaders,
            apply_skusipolicy: self.apply_skusipolicy,
            offline_internal_drives: self.offline_internal_drives,
            force_s_mode: self.force_s_mode,
            custom_unattend: self.unattend_file,
            computer_name: self.computer_name,
            setup_commands: self.setup_commands,
            first_logon_commands: self.first_logon_commands,
        }
    }
}

#[derive(Args, Clone)]
struct AdvancedArgs {
    #[arg(long)]
    list_usb_hard_drives: bool,
    #[arg(long)]
    old_bios_fixes: bool,
    #[arg(long)]
    uefi_media_validation: bool,
    #[arg(long)]
    dual_uefi_bios: bool,
    #[arg(long)]
    expert_mode: bool,
}

impl AdvancedArgs {
    fn into_drive(self) -> AdvancedDriveProperties {
        AdvancedDriveProperties {
            list_usb_hard_drives: self.list_usb_hard_drives,
            add_old_bios_fixes: self.old_bios_fixes,
            enable_uefi_media_validation: self.uefi_media_validation,
            allow_dual_uefi_bios: self.dual_uefi_bios,
            expert_mode: self.expert_mode,
        }
    }
}

#[derive(Args, Clone)]
struct FormatArgs {
    #[arg(long)]
    check_bad_blocks: bool,
    #[arg(long, value_enum, default_value = "one")]
    bad_blocks_passes: CliPasses,
    #[arg(long)]
    no_quick_format: bool,
    #[arg(long)]
    no_extended_label: bool,
}

impl FormatArgs {
    fn into_format(self) -> AdvancedFormatOptions {
        AdvancedFormatOptions {
            quick_format: !self.no_quick_format,
            create_extended_label_and_icon: !self.no_extended_label,
            check_bad_blocks: self.check_bad_blocks,
            bad_blocks_passes: self.bad_blocks_passes.into(),
        }
    }
}

#[derive(Subcommand)]
enum Commands {
    /// List candidate USB block devices on Linux
    Devices {
        #[arg(long)]
        all: bool,
        #[arg(long)]
        usb_hard_drives: bool,
        #[arg(long)]
        json: bool,
    },
    /// Inspect an ISO/raw image (bootloaders, >4 GiB file, layout, optional hashes)
    Inspect {
        path: PathBuf,
        #[arg(long)]
        hash: bool,
        #[arg(long)]
        json: bool,
    },
    /// Compute MD5, SHA-1, SHA-256 and SHA-512 in one pass
    Hash {
        path: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Generate an unattended answer file from explicit WUE flags (no presets)
    Wue {
        #[command(flatten)]
        wue: WueArgs,
        /// Take the Windows setup options from a .rufix.json file instead of flags
        #[arg(long)]
        config: Option<PathBuf>,
        #[arg(long, value_enum, default_value = "amd64")]
        arch: CliArch,
        #[arg(short, long)]
        output: Option<PathBuf>,
        #[arg(long)]
        summary: bool,
    },
    /// Format a drive only (partition + filesystem, no ISO written); with
    /// --boot, also make it boot FreeDOS, Syslinux, GRUB, Grub4DOS or ReactOS
    Format {
        #[arg(long)]
        device: String,
        /// Boot selection (default: non-bootable). The scheme, target and file
        /// system are adjusted to what the selection allows, as in Rufus.
        #[arg(long, value_enum)]
        boot: Option<CliBoot>,
        #[arg(long, value_enum)]
        scheme: CliScheme,
        #[arg(long, value_enum)]
        fs: CliFs,
        #[arg(long, default_value = "RUFIX")]
        label: String,
        #[arg(long)]
        cluster_size: Option<String>,
        #[arg(long)]
        uefi_ntfs_img: Option<PathBuf>,
        #[command(flatten)]
        advanced: AdvancedArgs,
        #[command(flatten)]
        format: FormatArgs,
        #[arg(long)]
        verify: bool,
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        yes: bool,
    },
    /// Create a bootable USB drive from an ISO or raw image
    Write {
        #[arg(long)]
        iso: PathBuf,
        #[arg(long)]
        device: String,
        #[arg(long, value_enum)]
        boot: Option<CliBoot>,
        #[arg(long, value_enum)]
        scheme: Option<CliScheme>,
        #[arg(long, value_enum)]
        target: Option<CliTarget>,
        #[arg(long, value_enum)]
        fs: Option<CliFs>,
        #[arg(long)]
        cluster_size: Option<String>,
        #[arg(long)]
        label: Option<String>,
        #[arg(long, value_enum, default_value = "standard")]
        image_option: CliImageOption,
        #[arg(long)]
        persistence_mb: Option<u64>,
        #[arg(long, value_enum, default_value = "iso")]
        write_mode: CliWriteMode,
        #[arg(long)]
        uefi_ntfs_img: Option<PathBuf>,
        #[arg(long)]
        drivers: Option<PathBuf>,
        #[command(flatten)]
        wue: WueArgs,
        #[command(flatten)]
        advanced: AdvancedArgs,
        #[command(flatten)]
        format: FormatArgs,
        #[arg(long)]
        confirm_silent_wipe: bool,
        /// Also save these settings to a .rufix.json file (the target drive is
        /// not saved); combine with --dry-run to only save
        #[arg(long)]
        save_config: Option<PathBuf>,
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        yes: bool,
    },
    /// Verify a partition filesystem or a raw image prefix checksum
    Verify {
        #[arg(long)]
        part: Option<String>,
        #[arg(long, value_enum)]
        fs: Option<CliFs>,
        #[arg(long)]
        device: Option<String>,
        #[arg(long)]
        bytes: Option<u64>,
        #[arg(long)]
        expected_sha256: Option<String>,
    },
    /// Interactive step-by-step flashing wizard with progress bars
    Wizard {
        /// Show the selected options and plan without touching the drive
        #[arg(long)]
        dry_run: bool,
        /// Skip the final type-the-device-name confirmation
        #[arg(long)]
        yes: bool,
    },
    /// Save a raw block device to a .img/.vhd image with fsync
    SaveImage {
        #[arg(long)]
        device: String,
        #[arg(short, long)]
        output: PathBuf,
    },
    /// Run the job saved in a .rufix.json file on a drive (image write,
    /// Ventoy, or format, depending on the file's boot selection)
    Apply {
        #[arg(long)]
        config: PathBuf,
        #[arg(long)]
        device: String,
        /// Required when the file turns on silent install (erases Disk 0);
        /// a config file never carries this confirmation itself
        #[arg(long)]
        confirm_silent_wipe: bool,
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        yes: bool,
    },
    /// Inspect .rufix.json config files
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },
    /// Flash the latest Ventoy onto a drive and optionally copy & verify bootable images
    Ventoy {
        #[arg(long)]
        device: String,
        #[arg(long, value_enum, default_value = "mbr")]
        scheme: CliScheme,
        #[arg(long, value_enum, default_value = "exfat")]
        fs: CliFs,
        #[arg(long, default_value = "Ventoy")]
        label: String,
        /// Disable Secure Boot support (Ventoy2Disk.sh -S; enabled by default)
        #[arg(long)]
        no_secure_boot: bool,
        /// Keep Ventoy's own boot menu look instead of the Rufix theme
        #[arg(long)]
        no_theme: bool,
        /// Bootable image (.iso, .wim, .img, .vhd, .vhdx, .efi) to copy & verify (repeatable)
        #[arg(long = "image")]
        images: Vec<PathBuf>,
        /// Windows setup options, applied to every Windows ISO among the images
        /// through Ventoy's auto_install plugin (silent install and CA 2023
        /// bootloaders are not available in Ventoy mode)
        #[command(flatten)]
        wue: WueArgs,
        /// Folder of extra Windows drivers, copied to $WinPEDriver$ on the
        /// Ventoy partition
        #[arg(long)]
        drivers: Option<PathBuf>,
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        yes: bool,
    },
    /// Download an official Windows ISO from Microsoft, or a Linux ISO from its project, and verify it
    Download {
        #[command(subcommand)]
        what: DownloadWhat,
    },
    /// Fetch or build the UEFI:NTFS boot partition used for NTFS/exFAT UEFI boot
    UefiNtfs {
        #[command(subcommand)]
        action: UefiNtfsAction,
    },
    /// Show or download the pinned boot files of the FreeDOS, Grub4DOS and ReactOS boot selections
    BootFiles {
        #[command(subcommand)]
        action: BootFilesAction,
    },
    /// Check whether a newer Rufix release exists (never downloads or installs anything)
    CheckUpdate,
}

#[derive(Subcommand)]
enum ConfigAction {
    /// Print the settings in a .rufix.json file
    Show { file: PathBuf },
}

#[derive(Subcommand)]
enum BootFilesAction {
    /// Show the pinned files, the tools each boot selection needs, and what is missing
    Status,
    /// Download the pinned, hash-checked files into the user cache (no root needed)
    Fetch {
        /// Only this boot selection (default: all that download files)
        #[arg(long, value_enum)]
        boot: Option<CliBoot>,
    },
}

#[derive(Subcommand)]
enum UefiNtfsAction {
    /// Show the pinned payload and where it is (or would be) found
    Status,
    /// Download the pinned, hash-checked payload into the user cache (no root needed)
    Fetch {
        /// Download here instead of ~/.cache/rufix/
        #[arg(long)]
        dir: Option<PathBuf>,
    },
    /// Write a 1 MiB UEFI:NTFS partition image (downloads the payload if needed)
    Build {
        #[arg(short, long)]
        output: PathBuf,
        /// Use the payload in this directory instead of searching for one
        #[arg(long)]
        payload_dir: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
enum DownloadWhat {
    /// Windows 11 / Windows 10 ISO (Microsoft's software-download pages)
    Windows {
        /// Windows release: 11 or 10
        #[arg(long, default_value = "11")]
        release: String,
        /// Language, e.g. "English", "English International", "German" (default: English)
        #[arg(long)]
        lang: Option<String>,
        /// Architecture: x64 or arm64
        #[arg(long, default_value = "x64")]
        arch: String,
        /// List the available languages instead of downloading
        #[arg(long)]
        list: bool,
        /// Download directory (default: current directory)
        #[arg(long, default_value = ".")]
        out: PathBuf,
        /// Download this link (copied from Microsoft's page) instead of asking the API
        #[arg(long)]
        url: Option<String>,
    },
    /// Latest ISO of a Linux distribution, checked against the project's published checksum
    Linux {
        /// Distro id (see --list), e.g. fedora, ubuntu, debian, arch, cachyos, pikaos, mint, opensuse
        distro: Option<String>,
        /// Edition id (default: the distro's first edition)
        #[arg(long)]
        edition: Option<String>,
        /// List distros and editions instead of downloading
        #[arg(long)]
        list: bool,
        /// Only look up the ISO's link and checksum
        #[arg(long)]
        resolve: bool,
        /// Download directory (default: current directory)
        #[arg(long, default_value = ".")]
        out: PathBuf,
    },
}

fn parse_cluster(raw: Option<String>) -> Result<ClusterSize> {
    match raw {
        None => Ok(ClusterSize::Default),
        Some(s) => s.parse(),
    }
}

/// Run an image write for `cfg` on `dev` (shared by `write` and `apply`).
fn run_write_job(
    mut cfg: RufusJobConfig,
    dev: &rufix::devices::BlockDevice,
    report: &rufix::iso::IsoReport,
    yes: bool,
) -> Result<()> {
    let dev = dev.clone();
    let dry_run = cfg.dry_run;
    if let Some(loader) = rufix::standalone_boot::Loader::for_selection(cfg.boot_selection) {
        anyhow::bail!(
            "{} boot doesn't write an image; use `rufix format --boot ...` instead",
            loader.name()
        );
    }
    reconcile_config(&mut cfg, Some(&dev), Some(report));
    rufix::bios_boot::check_boot_selection_supported(cfg.boot_selection)?;

    if cfg.wue.silent_install && !cfg.confirm_silent_wipe {
        anyhow::bail!(
            "silent install requires --confirm-silent-wipe (it will erase Disk 0)"
        );
    }

    let opts = write_options_from_config(&cfg, dev.clone());
    println!("=== Rufix Write Summary ===");
    println!("  Target:  {} ({})", dev.path, format_bytes(dev.size_bytes));
    println!(
        "  Layout:  {} / {} / {} / {}",
        cfg.boot_selection.display_name(),
        cfg.partition_scheme.display_name(),
        cfg.target_system.display_name(),
        cfg.file_system.display_name(dev.size_bytes)
    );
    println!("  Mode:    {}", cfg.write_mode.display_name());
    for line in wue_summary(&cfg.wue) {
        println!("  • {line}");
    }
    for (i, step) in build_write_plan(&opts, Some(report)).iter().enumerate() {
        println!("  {}. {} — {}", i + 1, step.title, step.detail);
    }
    rufix::bios_boot::preflight(rufix::writer::bios_boot_plan(&opts, Some(report)))?;
    confirm_destructive(&dev, yes, dry_run)?;
    let mut last_pct: f64 = 0.0;
    execute_write_with_progress(&opts, Some(report), &mut |event| {
        match event {
            WriteProgress::Phase(msg) => {
                let lower = msg.to_ascii_lowercase();
                let mapped = if lower.contains("unmount") {
                    3.0
                } else if lower.contains("clear") || lower.contains("wipe") {
                    6.0
                } else if lower.contains("partition") {
                    10.0
                } else if lower.contains("format") {
                    16.0
                } else if lower.contains("extract")
                    || lower.contains("writing raw")
                    || lower.contains("streaming")
                {
                    20.0
                } else if lower.contains("split") {
                    78.0
                } else if lower.contains("boot")
                    || lower.contains("unattend")
                    || lower.contains("driver")
                {
                    88.0
                } else if lower.contains("sync") || lower.contains("flush") {
                    94.0
                } else if lower.contains("verif") {
                    97.0
                } else {
                    last_pct
                };
                if mapped > last_pct {
                    last_pct = mapped;
                }
                println!("[{:3.0}%] {msg}", last_pct);
            }
            WriteProgress::Progress { fraction, detail } => {
                let scaled = (20.0 + fraction.clamp(0.0, 1.0) * 68.0).max(last_pct);
                last_pct = scaled;
                println!("[{:3.0}%] {detail}", last_pct);
            }
        }
        let _ = io::stdout().flush();
    })?;
    if !dry_run {
        println!("[100%] Done! {} is ready.", dev.path);
        let _ = io::stdout().flush();
    }
    Ok(())
}

fn find_device(path: &str) -> Result<rufix::devices::BlockDevice> {
    list_devices(false, true)?
        .into_iter()
        .find(|d| d.path == path || d.name == path)
        .with_context(|| format!("block device {path} not found by lsblk"))
}

fn confirm_destructive(device: &rufix::devices::BlockDevice, yes: bool, dry_run: bool) -> Result<()> {
    if dry_run || yes {
        return Ok(());
    }
    println!(
        "\nWARNING: ALL DATA ON {} WILL BE PERMANENTLY ERASED!",
        device.path
    );
    print!("Type '{}' to confirm: ", device.name);
    io::stdout().flush()?;
    let mut input = String::new();
    io::stdin().read_line(&mut input)?;
    if input.trim() != device.name {
        anyhow::bail!("aborted");
    }
    Ok(())
}

fn run_boot_files(action: BootFilesAction) -> Result<()> {
    use rufix::options::FileSystem;
    use rufix::standalone_boot::{missing, Loader};
    let mut log = |msg: &str| println!("{msg}");
    match action {
        BootFilesAction::Status => {
            for loader in Loader::ALL {
                println!("{}:", loader.name());
                if let Some(set) = loader.payload() {
                    println!("  Files: {}", set.description);
                    for f in set.files {
                        println!("    {:<12} {}  {}", f.image_path, &f.sha256[..16], f.url);
                    }
                    match set.find() {
                        Some(dir) => println!("  Found: {}", dir.display()),
                        None => println!("  Not downloaded yet: run `rufix boot-files fetch` (or it is downloaded at write time)"),
                    }
                }
                let fs = if loader.supports(FileSystem::Fat32) { FileSystem::Fat32 } else { FileSystem::Fat16 };
                let missing = missing(loader, fs);
                if missing.is_empty() {
                    println!("  Ready");
                } else {
                    for m in missing {
                        println!("  Missing: {m}");
                    }
                }
            }
        }
        BootFilesAction::Fetch { boot } => {
            let loaders: Vec<Loader> = match boot {
                Some(b) => vec![Loader::for_selection(b.into()).context("that boot selection installs no boot files")?],
                None => Loader::ALL.to_vec(),
            };
            for loader in loaders {
                let Some(set) = loader.payload() else {
                    if boot.is_some() {
                        println!("{} uses installed tools and downloads nothing.", loader.name());
                    }
                    continue;
                };
                let dir = set.user_cache_dir().context("HOME is not set")?;
                set.fetch(&dir, &mut log)?;
                println!("{} ready in {}", set.description, dir.display());
            }
        }
    }
    Ok(())
}

fn run_uefi_ntfs(action: UefiNtfsAction) -> Result<()> {
    use rufix::uefi_ntfs;
    let mut log = |msg: &str| println!("{msg}");
    match action {
        UefiNtfsAction::Status => {
            println!("Payload: {}", uefi_ntfs::payload_description());
            for f in uefi_ntfs::PAYLOAD {
                println!("  {:<24} {}  {}", f.image_path, &f.sha256[..16], f.url);
            }
            println!("Search order:");
            for dir in uefi_ntfs::payload_search_dirs() {
                println!("  {}", dir.display());
            }
            match uefi_ntfs::find_payload() {
                Some(dir) => println!("Found: {}", dir.display()),
                None => println!("Not found: run `rufix uefi-ntfs fetch` (or it is downloaded at write time)"),
            }
        }
        UefiNtfsAction::Fetch { dir } => {
            let dir = match dir {
                Some(d) => d,
                None => uefi_ntfs::user_cache_dir().context("HOME is not set; pass --dir")?,
            };
            uefi_ntfs::fetch_payload(&dir, &mut log)?;
            println!("UEFI:NTFS payload ready in {}", dir.display());
        }
        UefiNtfsAction::Build { output, payload_dir } => {
            let dir = match payload_dir.or_else(uefi_ntfs::find_payload) {
                Some(d) => d,
                None => {
                    let d = uefi_ntfs::user_cache_dir().context("HOME is not set; pass --payload-dir")?;
                    uefi_ntfs::fetch_payload(&d, &mut log)?;
                    d
                }
            };
            std::fs::write(&output, uefi_ntfs::build_image(&dir)?)
                .with_context(|| format!("failed to write {}", output.display()))?;
            println!("Wrote {} ({}) to {}", uefi_ntfs::IMAGE_LABEL, uefi_ntfs::payload_description(), output.display());
        }
    }
    Ok(())
}

fn main() -> Result<()> {
    let cli = Cli::parse();

    match cli.command {
        Commands::Devices { all, usb_hard_drives, json } => {
            let devs = list_devices(usb_hard_drives, all)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&devs)?);
                return Ok(());
            }
            if devs.is_empty() {
                println!("No USB devices detected. Use --usb-hard-drives or --all to widen the search.");
                return Ok(());
            }
            println!("{:<16} {:<11} {:<7} {:<24} {:<7} {}", "DEVICE", "SIZE", "TRAN", "MODEL", "SECTOR", "STATUS");
            for d in devs {
                let model = format!("{} {}", d.vendor, d.model).trim().to_string();
                let status = if d.has_system_mount {
                    "SYSTEM (protected)"
                } else if d.read_only {
                    "READ-ONLY"
                } else {
                    "READY"
                };
                println!(
                    "{:<16} {:<11} {:<7} {:<24} {:<7} {}",
                    d.path,
                    format_bytes(d.size_bytes),
                    d.transport,
                    model,
                    d.sector_size,
                    status
                );
            }
        }

        Commands::Inspect { path, hash, json } => {
            let report = inspect_iso(&path, hash)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
                return Ok(());
            }
            println!("Image:              {}", report.path);
            println!("  Size:             {}", format_bytes(report.size_bytes));
            println!("  DD-only image:    {}", report.is_dd_only);
            println!("  ISOHybrid:        {}", report.is_isohybrid);
            println!("  Volume label:     {:?}", report.volume_label);
            println!("  Windows ISO:      {}", report.is_windows_iso);
            println!("  Boot:             UEFI={} BIOS={}", report.has_efi_boot, report.has_bios_boot);
            println!("  Panther XML:      {}", report.has_panther_unattend);
            println!("  Windows To Go:    {}", report.has_wintogo);
            println!("  Persistence:      {} (casper={})", report.has_persistence, report.uses_casper);
            if let Some(img) = &report.install_image_path {
                println!("  Install image:    {} ({})", img, format_bytes(report.install_image_size.unwrap_or(0)));
            }
            println!("  Largest file:     {:?} ({})", report.largest_file_path, format_bytes(report.largest_file_size));
            println!("  File > 4 GiB:     {}", report.has_4gb_file);
            println!(
                "  Recommended:      {} + {} / {}",
                report.recommended_scheme.display_name(),
                report.recommended_target.display_name(),
                report.recommended_fs.display_name(report.size_bytes)
            );
            println!("  UEFI:NTFS needed: {}", report.needs_uefi_ntfs);
            if let Some(c) = &report.checksums {
                println!("  MD5:              {}", c.md5);
                println!("  SHA-1:            {}", c.sha1);
                println!("  SHA-256:          {}", c.sha256);
                println!("  SHA-512:          {}", c.sha512);
                println!("  Official ISO:     {}", rufix::isodb::describe(&c.sha256));
            }
        }

        Commands::Hash { path, json } => {
            let sums = compute_all_checksums(&path)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&sums)?);
            } else {
                println!("File:     {}", path.display());
                println!("Size:     {}", sums.size_bytes);
                println!("MD5:      {}", sums.md5);
                println!("SHA-1:    {}", sums.sha1);
                println!("SHA-256:  {}", sums.sha256);
                println!("SHA-512:  {}", sums.sha512);
                println!("Official: {}", rufix::isodb::describe(&sums.sha256));
            }
        }

        Commands::Wue { wue, config, arch, output, summary } => {
            let flags = wue.into_wue();
            let wue = match config {
                Some(path) => {
                    if flags.any_active() {
                        anyhow::bail!("use either --config or Windows setup flags, not both");
                    }
                    rufix::config_file::load(&path)?.wue
                }
                None => flags,
            };
            if summary {
                eprintln!("Windows User Experience:");
                for line in wue_summary(&wue) {
                    eprintln!("  • {line}");
                }
            }
            let xml = generate_unattend_xml(&wue, arch.into())?;
            match (xml, output) {
                (Some(xml), Some(path)) => {
                    std::fs::write(&path, &xml)?;
                    eprintln!("Wrote {} ({} bytes)", path.display(), xml.len());
                }
                (Some(xml), None) => print!("{xml}"),
                (None, _) => eprintln!("No WUE options enabled — no answer file generated."),
            }
        }

        Commands::Format {
            device,
            boot,
            scheme,
            fs,
            label,
            cluster_size,
            uefi_ntfs_img,
            advanced,
            format,
            verify,
            dry_run,
            yes,
        } => {
            let dev = find_device(&device)?;
            let boot_selection = boot.map(Into::into).unwrap_or(BootSelection::NonBootable);
            if boot_selection == BootSelection::DiskOrIsoImage {
                anyhow::bail!("to write an ISO or disk image, use `rufix write --iso ...`");
            }
            rufix::bios_boot::check_boot_selection_supported(boot_selection)?;
            let mut cfg = RufusJobConfig {
                device_path: dev.path.clone(),
                boot_selection,
                partition_scheme: scheme.into(),
                file_system: fs.into(),
                cluster_size: parse_cluster(cluster_size)?,
                volume_label: label,
                user_edited_label: true,
                advanced_drive: advanced.into_drive(),
                advanced_format: format.into_format(),
                uefi_ntfs_img,
                dry_run,
                ..Default::default()
            };
            let fs_requested: rufix::options::FileSystem = fs.into();
            reconcile_config(&mut cfg, Some(&dev), None);
            if cfg.partition_scheme == PartitionScheme::SuperFloppyDisk {
                cfg.file_system = fs.into();
            }

            let opts = format_options_from_config(&cfg, dev.clone());
            println!("=== Rufix Format Summary ===");
            println!("  Target: {} ({})", dev.path, format_bytes(dev.size_bytes));
            println!(
                "  Layout: {} / {} / {} ({})",
                cfg.boot_selection.display_name(),
                cfg.partition_scheme.display_name(),
                cfg.file_system.display_name(dev.size_bytes),
                cfg.cluster_size.display_name()
            );
            if let Some(loader) = opts.boot {
                if fs_requested != cfg.file_system {
                    println!(
                        "  Note:   {} boots from {}, not {}; using {}",
                        loader.name(),
                        cfg.file_system.display_name(dev.size_bytes),
                        fs_requested.display_name(dev.size_bytes),
                        cfg.file_system.display_name(dev.size_bytes)
                    );
                }
            }
            for (i, step) in build_format_plan(&opts).iter().enumerate() {
                println!("  {}. {} — {}", i + 1, step.title, step.detail);
            }
            confirm_destructive(&dev, yes, dry_run)?;
            if !dry_run {
                println!("[ 10%] Formatting {}...", dev.path);
                let _ = io::stdout().flush();
            }
            format_drive_only(&opts)?;
            if verify && !dry_run {
                println!("[ 85%] Verifying filesystem...");
                let _ = io::stdout().flush();
                let target_part = if cfg.partition_scheme == PartitionScheme::SuperFloppyDisk {
                    dev.path.clone()
                } else {
                    partition_path(&dev.path, 1)
                };
                let res = verify_partition_fs(&target_part, cfg.file_system)?;
                println!("Filesystem check: {} on {} — passed={} (exit {})", res.tool, target_part, res.passed, res.exit_code);
                println!("{}", res.output);
                if !res.passed {
                    anyhow::bail!("filesystem verification failed");
                }
            }
            if !dry_run {
                println!("[100%] Done! {} is formatted.", dev.path);
                let _ = io::stdout().flush();
            }
        }

        Commands::Write {
            iso,
            device,
            boot,
            scheme,
            target,
            fs,
            cluster_size,
            label,
            image_option,
            persistence_mb,
            write_mode,
            uefi_ntfs_img,
            drivers,
            wue,
            advanced,
            format,
            confirm_silent_wipe,
            save_config,
            dry_run,
            yes,
        } => {
            let dev = find_device(&device)?;
            let wue = wue.into_wue();
            let advanced = advanced.into_drive();
            let report = inspect_iso(&iso, false)?;
            let mut mode: WriteMode = write_mode.into();
            if report.is_dd_only {
                mode = WriteMode::DdImage;
            }
            let img_option = match image_option {
                CliImageOption::Standard => ImageOption::StandardWindowsInstallation,
                CliImageOption::W2G => ImageOption::WindowsToGo,
                CliImageOption::Persistence => ImageOption::Persistence {
                    size_mb: persistence_mb.unwrap_or(0),
                },
            };

            let user_edited_label = label.is_some();
            let resolved_label = label
                .or_else(|| report.volume_label.clone())
                .unwrap_or_else(|| "RUFIX_WIN".to_string());
            let cfg = RufusJobConfig {
                device_path: dev.path.clone(),
                boot_selection: boot.map(Into::into).unwrap_or(BootSelection::DiskOrIsoImage),
                iso_path: Some(iso.clone()),
                image_option: img_option,
                partition_scheme: scheme.map(Into::into).unwrap_or(report.recommended_scheme),
                target_system: target.map(Into::into).unwrap_or(report.recommended_target),
                file_system: fs.map(Into::into).unwrap_or(report.recommended_fs),
                cluster_size: parse_cluster(cluster_size)?,
                volume_label: resolved_label,
                user_edited_label,
                advanced_drive: advanced,
                advanced_format: format.into_format(),
                wue: wue.clone(),
                uefi_ntfs_img,
                drivers_dir: drivers,
                write_mode: mode,
                dry_run,
                confirm_silent_wipe,
                ..Default::default()
            };
            if let Some(path) = &save_config {
                let mut saved = cfg.clone();
                reconcile_config(&mut saved, Some(&dev), Some(&report));
                rufix::config_file::save(&saved, path)?;
                println!("Saved settings to {}", path.display());
            }
            run_write_job(cfg, &dev, &report, yes)?;
        }

        Commands::Verify { part, fs, device, bytes, expected_sha256 } => {
            if let Some(part_path) = part {
                let fs = fs.context("--fs is required together with --part")?;
                let res = verify_partition_fs(&part_path, fs.into())?;
                println!("Filesystem check: {} on {} — passed={} (exit {})", res.tool, part_path, res.passed, res.exit_code);
                println!("{}", res.output);
                if !res.passed {
                    anyhow::bail!("filesystem verification failed for {part_path}");
                }
            } else if let Some(device_path) = device {
                let bytes = bytes.context("--bytes is required together with --device")?;
                let expected = expected_sha256
                    .context("--expected-sha256 is required together with --device")?;
                let matched = verify_raw_prefix_sha256(&device_path, bytes, &expected)?;
                println!("SHA-256 prefix check for {device_path} ({bytes} bytes): {}", if matched { "MATCH" } else { "MISMATCH" });
                if !matched {
                    anyhow::bail!("SHA-256 mismatch for {device_path}");
                }
            } else {
                anyhow::bail!("verify requires either --part <partition> --fs <fs> or --device <dev> --bytes <n> --expected-sha256 <hex>");
            }
        }

        Commands::SaveImage { device, output } => {
            let written = save_drive_to_image(&device, &output)?;
            println!("Saved {} bytes from {device} to {}", written, output.display());
        }

        Commands::Ventoy {
            device,
            scheme,
            fs,
            label,
            no_secure_boot,
            no_theme,
            images,
            wue,
            drivers,
            dry_run,
            yes,
        } => {
            let dev = find_device(&device)?;
            let wue = wue.into_wue();
            if wue.any_active() {
                for line in wue_summary(&wue) {
                    println!("Windows setup: {line}");
                }
            }
            let opts = rufix::ventoy::VentoyOptions {
                device: dev.clone(),
                scheme: scheme.into(),
                filesystem: fs.into(),
                label,
                secure_boot: !no_secure_boot,
                theme: !no_theme,
                images,
                wue: wue.any_active().then_some(wue),
                drivers_dir: drivers,
                dry_run,
            };
            confirm_destructive(&dev, yes, dry_run)?;
            rufix::ventoy::execute_ventoy_with_progress(&opts, &mut |event| {
                match event {
                    WriteProgress::Phase(msg) => println!("{msg}"),
                    WriteProgress::Progress { fraction, detail } => {
                        println!("[{:3.0}%] {detail}", fraction.clamp(0.0, 1.0) * 100.0);
                    }
                }
                let _ = io::stdout().flush();
            })?;
        }

        Commands::Apply { config, device, confirm_silent_wipe, dry_run, yes } => {
            let mut cfg = rufix::config_file::load(&config)?;
            let dev = find_device(&device)?;
            cfg.device_path = dev.path.clone();
            cfg.dry_run = dry_run;
            cfg.confirm_silent_wipe = confirm_silent_wipe;
            println!("Settings from {}", config.display());
            match cfg.boot_selection {
                BootSelection::DiskOrIsoImage => {
                    let iso = cfg
                        .iso_path
                        .clone()
                        .context("the config file names no image (iso-path)")?;
                    let report = inspect_iso(&iso, false)?;
                    run_write_job(cfg, &dev, &report, yes)?;
                }
                BootSelection::Ventoy => {
                    let wue = cfg.wue.any_active().then(|| cfg.wue.clone());
                    if let Some(w) = &wue {
                        for line in wue_summary(w) {
                            println!("Windows setup: {line}");
                        }
                    }
                    let opts = rufix::ventoy::VentoyOptions {
                        device: dev.clone(),
                        scheme: cfg.partition_scheme,
                        filesystem: cfg.file_system,
                        label: cfg.volume_label.clone(),
                        secure_boot: cfg.ventoy_secure_boot,
                        theme: cfg.ventoy_theme,
                        images: cfg.ventoy_images.clone(),
                        wue,
                        drivers_dir: cfg.drivers_dir.clone(),
                        dry_run,
                    };
                    confirm_destructive(&dev, yes, dry_run)?;
                    rufix::ventoy::execute_ventoy_with_progress(&opts, &mut |event| match event {
                        rufix::writer::WriteProgress::Phase(msg) => println!("{msg}"),
                        rufix::writer::WriteProgress::Progress { fraction, detail } => {
                            println!("[{:3.0}%] {detail}", fraction * 100.0);
                        }
                    })?;
                }
                _ => {
                    reconcile_config(&mut cfg, Some(&dev), None);
                    rufix::bios_boot::check_boot_selection_supported(cfg.boot_selection)?;
                    let opts = format_options_from_config(&cfg, dev.clone());
                    for (i, step) in build_format_plan(&opts).iter().enumerate() {
                        println!("  {}. {} — {}", i + 1, step.title, step.detail);
                    }
                    confirm_destructive(&dev, yes, dry_run)?;
                    format_drive_only(&opts)?;
                    if !dry_run {
                        println!("Done! {} is formatted.", dev.path);
                    }
                }
            }
        }

        Commands::Config { action: ConfigAction::Show { file } } => {
            let cfg = rufix::config_file::load(&file)?;
            println!("{}", file.display());
            println!("  Boot selection: {}", cfg.boot_selection.display_name());
            if let Some(iso) = &cfg.iso_path {
                println!("  Image:          {}", iso.display());
            }
            for img in &cfg.ventoy_images {
                println!("  Ventoy image:   {}", img.display());
            }
            println!(
                "  Layout:         {} / {} / {}",
                cfg.partition_scheme.display_name(),
                cfg.target_system.display_name(),
                cfg.file_system.display_name(0)
            );
            println!("  Label:          {}", cfg.volume_label);
            if let Some(dir) = &cfg.drivers_dir {
                println!("  Drivers:        {}", dir.display());
            }
            for line in wue_summary(&cfg.wue) {
                println!("  Windows setup:  {line}");
            }
        }

        Commands::Wizard { dry_run, yes } => {
            rufix::wizard::run_wizard(dry_run, yes)?;
        }

        Commands::UefiNtfs { action } => run_uefi_ntfs(action)?,
        Commands::BootFiles { action } => run_boot_files(action)?,

        Commands::Download { what } => run_download(what)?,

        Commands::CheckUpdate => {
            use rufix::update;
            println!("Rufix {}", update::CURRENT_VERSION);
            if update::disabled() {
                println!("Update checks are turned off (RUFIX_NO_UPDATE_CHECK).");
            } else {
                match update::check()? {
                    Some(u) => println!("Rufix {} is available: {}", u.version, u.url),
                    None => println!("You have the latest release."),
                }
            }
            println!("Project: {}", update::PROJECT_URL);
        }
    }

    Ok(())
}

fn cli_progress() -> impl FnMut(rufix::writer::WriteProgress) {
    use rufix::writer::WriteProgress;
    let mut last_len = 0;
    move |event| match event {
        WriteProgress::Phase(msg) => {
            if last_len > 0 {
                eprintln!();
                last_len = 0;
            }
            eprintln!("{msg}");
        }
        WriteProgress::Progress { detail, fraction } => {
            eprint!("\r  {detail:<8}");
            last_len = detail.len();
            if fraction >= 1.0 {
                eprintln!();
                last_len = 0;
            }
        }
    }
}

fn run_linux_download(distro: Option<String>, edition: Option<String>, list: bool, resolve: bool, out: PathBuf) -> Result<()> {
    use rufix::distros;
    if list || distro.is_none() {
        for d in distros::catalog() {
            let editions: Vec<String> = d.editions.iter().map(|e| format!("{} ({})", e.id, e.name)).collect();
            println!("{:<10} {:<20} {}", d.id, d.name, editions.join(", "));
        }
        return Ok(());
    }
    let distro = distro.unwrap_or_default();
    let d = distros::find(&distro).with_context(|| format!("unknown distro `{distro}`; see `rufix download linux --list`"))?;
    let edition = edition.unwrap_or_else(|| d.editions[0].id.to_string());
    if resolve {
        let r = distros::resolve(d.id, &edition)?;
        println!("File:     {}", r.file_name);
        println!("URL:      {}", r.url);
        println!("{:<9} {}", format!("{}:", r.checksum.algorithm()), r.checksum.hex());
        return Ok(());
    }
    let mut progress = cli_progress();
    let done = distros::download_linux(d.id, &edition, &out, None, &mut progress)?;
    println!("Saved:    {}", done.path.display());
    println!("Verified: {} {} matches the published value", done.checksum.algorithm(), done.checksum.hex());
    Ok(())
}

fn run_download(what: DownloadWhat) -> Result<()> {
    use rufix::download::{self, Arch, DownloadRequest, Release};
    use rufix::writer::WriteProgress;
    let (release, lang, arch, list, out, url) = match what {
        DownloadWhat::Windows { release, lang, arch, list, out, url } => (release, lang, arch, list, out, url),
        DownloadWhat::Linux { distro, edition, list, resolve, out } => {
            return run_linux_download(distro, edition, list, resolve, out)
        }
    };
    let release = Release::parse(&release)?;
    let arch = Arch::parse(&arch)?;
    if list {
        let skus = download::list_skus(release, arch, &download::new_session_id()?)?;
        println!("Windows {} {} languages ({}):", release.number(), arch.as_str(), download::page_url(release, arch));
        for sku in &skus {
            println!("  {:<26} {:<26} {}", sku.language, sku.localized_language, sku.product_display_name);
        }
        return Ok(());
    }
    let request = DownloadRequest { release, arch, language: lang, out_dir: out, url };
    let mut last_len = 0;
    let verified = download::download_windows(&request, None, &mut |event| match event {
        WriteProgress::Phase(msg) => {
            if last_len > 0 {
                eprintln!();
                last_len = 0;
            }
            eprintln!("{msg}");
        }
        WriteProgress::Progress { detail, .. } => {
            eprint!("\r  {detail:<8}");
            last_len = detail.len();
        }
    })?;
    if last_len > 0 {
        eprintln!();
    }
    println!("Saved:    {}", verified.path.display());
    println!("SHA-256:  {}", verified.sha256);
    match &verified.official {
        Some(entry) => println!("Verified: matches official {}", entry.label()),
        None => println!("Verified: not in database (newer than the bundled table, or not an official ISO); compare the SHA-256 with Microsoft's page"),
    }
    Ok(())
}
