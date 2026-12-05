//! Rufus 4.17 option model.
//!
//! This module is the **single source of truth** for every control exposed by
//! the main Rufus window, the format options, the ISOHybrid write-mode dialog
//! and the Windows User Experience (WUE) dialog.  There are deliberately **no
//! presets**: users get the exact same controls as Rufus 4.17.

use anyhow::Context;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::str::FromStr;

pub const KIB: u64 = 1024;
pub const MIB: u64 = 1024 * KIB;
pub const GIB: u64 = 1024 * MIB;
pub const TIB: u64 = 1024 * GIB;

/// Maximum byte capacity of a single file on FAT32 (4 GiB - 1).
pub const FAT32_MAX_FILE_SIZE: u64 = 4_294_967_295;

// ---------------------------------------------------------------------------
// Boot selection
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BootSelection {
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

impl Default for BootSelection {
    fn default() -> Self {
        Self::DiskOrIsoImage
    }
}

impl BootSelection {
    /// True for the entries hidden behind "Show advanced drive properties".
    pub fn is_advanced(self) -> bool {
        matches!(
            self,
            Self::Syslinux4
                | Self::Syslinux6
                | Self::ReactOs
                | Self::Grub2
                | Self::Grub4Dos
                | Self::UefiNtfs
        )
    }

    /// Human-readable label used by the UI (verbatim Rufus 4.17 wording).
    pub fn display_name(self) -> &'static str {
        match self {
            Self::NonBootable => "Non bootable",
            Self::DiskOrIsoImage => "Disk or ISO image (Please select)",
            Self::MsDos => "MS-DOS",
            Self::FreeDos => "FreeDOS",
            Self::Syslinux4 => "Syslinux 4.x",
            Self::Syslinux6 => "Syslinux 6.x",
            Self::ReactOs => "ReactOS",
            Self::Grub2 => "Grub 2",
            Self::Grub4Dos => "Grub4DOS",
            Self::UefiNtfs => "UEFI:NTFS",
            Self::Ventoy => "Ventoy",
        }
    }

    pub fn needs_bootloader_files(self) -> bool {
        !matches!(self, Self::NonBootable | Self::DiskOrIsoImage)
    }
}

// ---------------------------------------------------------------------------
// Image option (contextual to the selected image)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ImageOption {
    StandardWindowsInstallation,
    WindowsToGo,
    /// Linux live media persistence. `size_mb == 0` means "No persistence".
    Persistence { size_mb: u64 },
}

impl Default for ImageOption {
    fn default() -> Self {
        Self::StandardWindowsInstallation
    }
}

impl ImageOption {
    pub fn display_name(self) -> String {
        match self {
            Self::StandardWindowsInstallation => "Standard Windows installation".into(),
            Self::WindowsToGo => "Windows To Go".into(),
            Self::Persistence { size_mb } if size_mb == 0 => "No persistence".into(),
            Self::Persistence { size_mb } => format!("Persistent partition ({size_mb} MB)"),
        }
    }

    pub fn is_windows_to_go(self) -> bool {
        self == Self::WindowsToGo
    }

    pub fn persistence_mb(self) -> u64 {
        match self {
            Self::Persistence { size_mb } => size_mb,
            _ => 0,
        }
    }
}

// ---------------------------------------------------------------------------
// Partition scheme / target system
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PartitionScheme {
    Mbr,
    Gpt,
    /// A filesystem written directly to the device, with no partition table.
    SuperFloppyDisk,
}

impl Default for PartitionScheme {
    fn default() -> Self {
        Self::Gpt
    }
}

impl PartitionScheme {
    pub fn display_name(self) -> &'static str {
        match self {
            Self::Mbr => "MBR",
            Self::Gpt => "GPT",
            Self::SuperFloppyDisk => "Super Floppy Disk",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TargetSystem {
    BiosOrUefiCsm,
    UefiNonCsm,
    BiosOrUefi,
}

impl Default for TargetSystem {
    fn default() -> Self {
        Self::UefiNonCsm
    }
}

impl TargetSystem {
    pub fn display_name(self) -> &'static str {
        match self {
            Self::BiosOrUefiCsm => "BIOS (or UEFI-CSM)",
            Self::UefiNonCsm => "UEFI (non CSM)",
            Self::BiosOrUefi => "BIOS or UEFI",
        }
    }
}

// ---------------------------------------------------------------------------
// File system
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FileSystem {
    Fat16,
    Fat32,
    Ntfs,
    Udf,
    Exfat,
    Ext2,
    Ext3,
    Ext4,
}

impl Default for FileSystem {
    fn default() -> Self {
        Self::Fat32
    }
}

impl FileSystem {
    /// `FAT32` on disks larger than 32 GiB is shown as `Large FAT32` by Rufus.
    pub fn display_name(self, disk_size: u64) -> &'static str {
        match self {
            Self::Fat16 => "FAT16",
            Self::Fat32 if disk_size > 32 * GIB => "Large FAT32",
            Self::Fat32 => "FAT32",
            Self::Ntfs => "NTFS",
            Self::Udf => "UDF",
            Self::Exfat => "exFAT",
            Self::Ext2 => "ext2",
            Self::Ext3 => "ext3",
            Self::Ext4 => "ext4",
        }
    }

    pub fn is_fat(self) -> bool {
        matches!(self, Self::Fat16 | Self::Fat32)
    }

    pub fn is_ext(self) -> bool {
        matches!(self, Self::Ext2 | Self::Ext3 | Self::Ext4)
    }

    /// Maximum characters accepted in a volume label for this filesystem.
    pub fn max_label_len(self) -> usize {
        match self {
            Self::Fat16 | Self::Fat32 | Self::Exfat => 11,
            Self::Ext2 | Self::Ext3 | Self::Ext4 => 16,
            Self::Ntfs | Self::Udf => 32,
        }
    }
}

// ---------------------------------------------------------------------------
// Cluster size
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ClusterSize {
    Default,
    Bytes(u32),
}

impl Default for ClusterSize {
    fn default() -> Self {
        Self::Default
    }
}

impl ClusterSize {
    pub fn bytes(self) -> Option<u32> {
        match self {
            Self::Default => None,
            Self::Bytes(b) => Some(b),
        }
    }

    pub fn display_name(self) -> String {
        match self {
            Self::Default => "(Default)".into(),
            Self::Bytes(b) if b < 1024 => format!("{b} B"),
            Self::Bytes(b) if b < 1024 * 1024 => format!("{} KB", b / 1024),
            Self::Bytes(b) => format!("{} MB", b / (1024 * 1024)),
        }
    }
}

impl FromStr for ClusterSize {
    type Err = anyhow::Error;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        let s = raw.trim().to_ascii_lowercase();
        if s.is_empty() || s == "default" || s == "(default)" || s == "-" {
            return Ok(Self::Default);
        }

        let (number, multiplier): (&str, u32) = if let Some(n) = s.strip_suffix("kib") {
            (n, 1024)
        } else if let Some(n) = s.strip_suffix("mib") {
            (n, 1024 * 1024)
        } else if let Some(n) = s.strip_suffix("kb") {
            (n, 1024)
        } else if let Some(n) = s.strip_suffix("mb") {
            (n, 1024 * 1024)
        } else if let Some(n) = s.strip_suffix('k') {
            (n, 1024)
        } else if let Some(n) = s.strip_suffix('m') {
            (n, 1024 * 1024)
        } else if let Some(n) = s.strip_suffix('b') {
            (n, 1)
        } else {
            (s.as_str(), 1)
        };

        let value: u32 = number
            .trim()
            .parse()
            .with_context(|| format!("invalid cluster size '{raw}'"))?;
        let bytes = value
            .checked_mul(multiplier)
            .with_context(|| format!("cluster size '{raw}' is too large"))?;
        if bytes == 0 || !bytes.is_power_of_two() {
            anyhow::bail!("cluster size '{raw}' must be a positive power of two");
        }
        Ok(Self::Bytes(bytes))
    }
}

// ---------------------------------------------------------------------------
// Bad blocks
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BadBlocksPasses {
    OnePass,
    TwoPasses,
    FourPassesSlc,
    FourPassesMlc,
    FourPassesTlc,
}

impl Default for BadBlocksPasses {
    fn default() -> Self {
        Self::OnePass
    }
}

impl BadBlocksPasses {
    pub fn display_name(self) -> &'static str {
        match self {
            Self::OnePass => "1 pass",
            Self::TwoPasses => "2 passes",
            Self::FourPassesSlc => "4 passes (SLC)",
            Self::FourPassesMlc => "4 passes (MLC)",
            Self::FourPassesTlc => "4 passes (TLC)",
        }
    }

    pub fn pass_count(self) -> usize {
        match self {
            Self::OnePass => 1,
            Self::TwoPasses => 2,
            Self::FourPassesSlc | Self::FourPassesMlc | Self::FourPassesTlc => 4,
        }
    }
}

// ---------------------------------------------------------------------------
// Advanced toggles
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", default)]
pub struct AdvancedDriveProperties {
    pub list_usb_hard_drives: bool,
    pub add_old_bios_fixes: bool,
    pub enable_uefi_media_validation: bool,
    pub allow_dual_uefi_bios: bool,
    pub expert_mode: bool,
}

impl Default for AdvancedDriveProperties {
    fn default() -> Self {
        Self {
            list_usb_hard_drives: false,
            add_old_bios_fixes: false,
            enable_uefi_media_validation: false,
            allow_dual_uefi_bios: false,
            expert_mode: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", default)]
pub struct AdvancedFormatOptions {
    pub quick_format: bool,
    pub create_extended_label_and_icon: bool,
    pub check_bad_blocks: bool,
    pub bad_blocks_passes: BadBlocksPasses,
}

impl Default for AdvancedFormatOptions {
    fn default() -> Self {
        Self {
            quick_format: true,
            create_extended_label_and_icon: true,
            check_bad_blocks: false,
            bad_blocks_passes: BadBlocksPasses::OnePass,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WriteMode {
    IsoImage,
    DdImage,
}

impl Default for WriteMode {
    fn default() -> Self {
        Self::IsoImage
    }
}

impl WriteMode {
    pub fn display_name(self) -> &'static str {
        match self {
            Self::IsoImage => "Write in ISO Image mode (Recommended)",
            Self::DdImage => "Write in DD Image mode",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Architecture {
    Amd64,
    Arm64,
    X86,
}

impl Default for Architecture {
    fn default() -> Self {
        Self::Amd64
    }
}

impl Architecture {
    pub fn xml_name(self) -> &'static str {
        match self {
            Self::Amd64 => "amd64",
            Self::Arm64 => "arm64",
            Self::X86 => "x86",
        }
    }

    pub fn efi_boot_filename(self) -> &'static str {
        match self {
            Self::Amd64 => "bootx64.efi",
            Self::Arm64 => "bootaa64.efi",
            Self::X86 => "bootia32.efi",
        }
    }
}

// ---------------------------------------------------------------------------
// Windows User Experience (12 Rufus 4.17 options + free-form fields)
// ---------------------------------------------------------------------------

/// All 12 Windows User Experience options from Rufus 4.17. **No presets.**
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct WindowsUserExperience {
    /// 1. Remove 4 GB+ RAM / Secure Boot / TPM 2.0 requirements.
    #[serde(default)]
    pub bypass_tpm_secureboot_ram: bool,
    /// 2. Remove the online Microsoft account requirement (BypassNRO).
    #[serde(default)]
    pub bypass_online_account: bool,
    /// 3. Create a local account with the given username.
    #[serde(default)]
    pub create_local_account: bool,
    #[serde(default)]
    pub local_username: String,
    /// 4. Duplicate this host's regional options into the installed Windows.
    #[serde(default)]
    pub duplicate_regional_options: bool,
    #[serde(default)]
    pub timezone_override: Option<String>,
    #[serde(default)]
    pub locale_override: Option<String>,
    #[serde(default)]
    pub keyboard_override: Option<String>,
    /// 5. Disable data collection / skip privacy questions.
    #[serde(default)]
    pub disable_data_collection: bool,
    /// 6. Disable BitLocker automatic device encryption.
    #[serde(default)]
    pub disable_bitlocker: bool,
    /// 7. ⚠SILENTLY⚠ erase disk and install Windows.
    #[serde(default)]
    pub silent_install: bool,
    #[serde(default = "default_edition_index")]
    pub silent_edition_index: u32,
    /// 8. Quality-of-life improvements (Copilot, OneDrive, Fast Startup, ...).
    #[serde(default)]
    pub qol_enhancements: bool,
    /// 9. Use 'Windows CA 2023' signed bootloaders.
    #[serde(default)]
    pub use_ms2023_bootloaders: bool,
    /// 10. Apply SkuSiPolicy.p7b (KB5042562).
    #[serde(default)]
    pub apply_skusipolicy: bool,
    /// 11. Prevent Windows To Go from accessing internal disks.
    #[serde(default)]
    pub offline_internal_drives: bool,
    /// 12. Restrict Windows to S-Mode (expert mode; conflicts with #2).
    #[serde(default)]
    pub force_s_mode: bool,
    /// Use this answer file instead of generating one from the options
    /// above (which must then be off).
    #[serde(default)]
    pub custom_unattend: Option<PathBuf>,
    /// Name the installed PC (specialize pass). `None` lets Windows pick one.
    #[serde(default)]
    pub computer_name: Option<String>,
    /// Commands run as SYSTEM during the specialize pass, in order.
    #[serde(default)]
    pub setup_commands: Vec<String>,
    /// Commands run at the first sign-in, after Rufix's own, in order.
    #[serde(default)]
    pub first_logon_commands: Vec<String>,
}

fn default_edition_index() -> u32 {
    1
}

impl Default for WindowsUserExperience {
    fn default() -> Self {
        Self {
            bypass_tpm_secureboot_ram: false,
            bypass_online_account: false,
            create_local_account: false,
            local_username: String::new(),
            duplicate_regional_options: false,
            timezone_override: None,
            locale_override: None,
            keyboard_override: None,
            disable_data_collection: false,
            disable_bitlocker: false,
            silent_install: false,
            silent_edition_index: 1,
            qol_enhancements: false,
            use_ms2023_bootloaders: false,
            apply_skusipolicy: false,
            offline_internal_drives: false,
            force_s_mode: false,
            custom_unattend: None,
            computer_name: None,
            setup_commands: Vec::new(),
            first_logon_commands: Vec::new(),
        }
    }
}

impl WindowsUserExperience {
    /// Any flag enabled => an unattended answer file should be generated.
    pub fn any_active(&self) -> bool {
        self.bypass_tpm_secureboot_ram
            || self.bypass_online_account
            || self.create_local_account
            || self.duplicate_regional_options
            || self.disable_data_collection
            || self.disable_bitlocker
            || self.silent_install
            || self.qol_enhancements
            || self.use_ms2023_bootloaders
            || self.apply_skusipolicy
            || self.offline_internal_drives
            || self.force_s_mode
            || self.custom_unattend.is_some()
            || self.computer_name.as_deref().is_some_and(|n| !n.trim().is_empty())
            || !self.setup_commands.is_empty()
            || !self.first_logon_commands.is_empty()
    }

    /// True when any built-in option (everything except a custom answer
    /// file) is on.
    pub fn builtin_options_active(&self) -> bool {
        let mut w = self.clone();
        w.custom_unattend = None;
        w.any_active()
    }

    /// True when the two mutually exclusive Rufus options are both requested.
    /// `rules::reconcile_config` clears `bypass_online_account` in this case.
    pub fn has_s_mode_conflict(&self) -> bool {
        self.force_s_mode && self.bypass_online_account
    }
}

// ---------------------------------------------------------------------------
// Complete job configuration
// ---------------------------------------------------------------------------

/// All main-window options for one Rufus job. Serialisable so the GUI and CLI
/// can share exactly the same configuration with no synthetic presets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", default)]
pub struct RufusJobConfig {
    pub device_path: String,
    pub boot_selection: BootSelection,
    pub iso_path: Option<PathBuf>,
    pub image_option: ImageOption,
    pub partition_scheme: PartitionScheme,
    pub target_system: TargetSystem,
    pub file_system: FileSystem,
    pub cluster_size: ClusterSize,
    pub volume_label: String,
    /// When false the ISO/device label may replace `volume_label` automatically.
    pub user_edited_label: bool,
    pub advanced_drive: AdvancedDriveProperties,
    pub advanced_format: AdvancedFormatOptions,
    pub wue: WindowsUserExperience,
    pub uefi_ntfs_img: Option<PathBuf>,
    pub drivers_dir: Option<PathBuf>,
    pub write_mode: WriteMode,
    pub dry_run: bool,
    /// Required acknowledgement for `WindowsUserExperience::silent_install`.
    #[serde(default)]
    pub confirm_silent_wipe: bool,
    /// Bootable image files (`.iso`, `.wim`, `.img`, `.vhd`, `.vhdx`, `.efi`)
    /// to copy onto the Ventoy data partition after flashing Ventoy.
    #[serde(default)]
    pub ventoy_images: Vec<PathBuf>,
    /// Enable Ventoy Secure Boot support (`Ventoy2Disk.sh -s` vs `-S`).
    #[serde(default = "default_true")]
    pub ventoy_secure_boot: bool,
    /// Install the Rufix boot menu theme on the Ventoy drive.
    #[serde(default = "default_true")]
    pub ventoy_theme: bool,
}

fn default_true() -> bool {
    true
}

impl Default for RufusJobConfig {
    fn default() -> Self {
        Self {
            device_path: String::new(),
            boot_selection: BootSelection::default(),
            iso_path: None,
            image_option: ImageOption::default(),
            partition_scheme: PartitionScheme::default(),
            target_system: TargetSystem::default(),
            file_system: FileSystem::default(),
            cluster_size: ClusterSize::default(),
            volume_label: "RUFIX".into(),
            user_edited_label: false,
            advanced_drive: AdvancedDriveProperties::default(),
            advanced_format: AdvancedFormatOptions::default(),
            wue: WindowsUserExperience::default(),
            uefi_ntfs_img: None,
            drivers_dir: None,
            write_mode: WriteMode::default(),
            dry_run: false,
            confirm_silent_wipe: false,
            ventoy_images: Vec::new(),
            ventoy_secure_boot: true,
            ventoy_theme: true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cluster_size_parses_common_rufus_inputs() {
        assert_eq!("default".parse::<ClusterSize>().unwrap(), ClusterSize::Default);
        assert_eq!("512".parse::<ClusterSize>().unwrap(), ClusterSize::Bytes(512));
        assert_eq!("4k".parse::<ClusterSize>().unwrap(), ClusterSize::Bytes(4096));
        assert_eq!("4096".parse::<ClusterSize>().unwrap(), ClusterSize::Bytes(4096));
        assert_eq!("1M".parse::<ClusterSize>().unwrap(), ClusterSize::Bytes(1024 * 1024));
        assert!("3000".parse::<ClusterSize>().is_err());
    }

    #[test]
    fn fat32_display_name_switches_to_large_at_32_gib() {
        assert_eq!(FileSystem::Fat32.display_name(32 * GIB), "FAT32");
        assert_eq!(FileSystem::Fat32.display_name(32 * GIB + 1), "Large FAT32");
    }
}
