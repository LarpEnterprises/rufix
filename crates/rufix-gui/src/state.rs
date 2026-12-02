//! Pure UI state and controller logic for the Rufix GPUI app.
//!
//! Everything in this module is free of GPUI types and does no I/O, so the
//! transitions, guards and write plan can be unit-tested without a display.

use std::path::PathBuf;

use rufix::devices::BlockDevice;
use rufix::iso::{IsoReport, PartitionScheme, TargetFilesystem};
use rufix::profile::{DebloatLevel, DiskMode, PrivacyLevel, RufixProfile, WindowsBypasses};
use rufix::writer::{build_write_plan, WriteOptions, WriteStep};

const MAX_LOGS: usize = 80;

/// The complete, serialisable-in-principle state of the application window.
#[derive(Debug, Clone)]
pub struct AppState {
    pub advanced_mode: bool,
    pub iso_path: Option<PathBuf>,
    pub iso_report: Option<IsoReport>,
    pub iso_error: Option<String>,
    pub devices: Vec<BlockDevice>,
    pub selected_device_path: Option<String>,
    pub show_fixed_drives: bool,
    pub scheme: PartitionScheme,
    pub filesystem: TargetFilesystem,
    pub volume_label: String,
    pub use_uefi_ntfs: bool,
    pub dd_mode: bool,
    pub profile: RufixProfile,
    pub show_xml_preview: bool,
    pub confirm_modal_open: bool,
    pub is_running: bool,
    pub status_message: String,
    pub logs: Vec<String>,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            advanced_mode: false,
            iso_path: None,
            iso_report: None,
            iso_error: None,
            devices: Vec::new(),
            selected_device_path: None,
            show_fixed_drives: false,
            scheme: PartitionScheme::Gpt,
            filesystem: TargetFilesystem::Fat32,
            volume_label: "RUFIX_WIN".to_string(),
            use_uefi_ntfs: false,
            dd_mode: false,
            profile: RufixProfile::preset_clean_private(),
            show_xml_preview: false,
            confirm_modal_open: false,
            is_running: false,
            status_message: "Choose a Windows ISO to begin.".to_string(),
            logs: Vec::new(),
        }
    }
}

impl AppState {
    pub fn new() -> Self {
        Self::default()
    }

    // ---------------------------------------------------------------------
    // Presets and "Make It Yours"
    // ---------------------------------------------------------------------

    /// Switch to one of the five built-in presets. Returns false for an
    /// unknown name (the current profile is left untouched).
    pub fn select_preset(&mut self, name: &str) -> bool {
        match RufixProfile::preset(name) {
            Ok(profile) => {
                self.profile = profile;
                self.push_log(format!("Preset '{}' selected.", self.profile.name));
                true
            }
            Err(_) => false,
        }
    }

    pub fn set_cleanliness(&mut self, level: DebloatLevel) {
        self.profile.debloat = level;
    }

    pub fn set_privacy(&mut self, level: PrivacyLevel) {
        self.profile.privacy = level;
    }

    pub fn set_disk_mode(&mut self, mode: DiskMode) {
        self.profile.disk_mode = mode;
    }

    /// Set the local account username, keeping it short and safe for Windows.
    pub fn set_username(&mut self, username: &str) {
        let cleaned: String = username
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .take(32)
            .collect();
        let username = if cleaned.is_empty() {
            "User".to_string()
        } else {
            cleaned
        };
        match self.profile.account.as_mut() {
            Some(account) => account.username = username,
            None => {
                self.profile.account = Some(rufix::profile::LocalAccount {
                    username,
                    password: String::new(),
                    administrator: true,
                    auto_logon: false,
                });
            }
        }
    }

    pub fn username(&self) -> &str {
        self.profile
            .account
            .as_ref()
            .map(|a| a.username.as_str())
            .unwrap_or("")
    }

    /// Cycle through a few sensible local-account name suggestions.
    pub fn cycle_username(&mut self) {
        const SUGGESTIONS: [&str; 4] = ["User", "Admin", "vmuser", "Rufix"];
        let current = self.username().to_ascii_lowercase();
        let next = SUGGESTIONS
            .iter()
            .copied()
            .find(|name| name.to_ascii_lowercase() != current)
            .unwrap_or(SUGGESTIONS[0]);
        self.set_username(next);
    }

    pub fn set_volume_label(&mut self, label: &str) {
        let cleaned: String = label
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-' || *c == ' ')
            .take(32)
            .collect();
        self.volume_label = if cleaned.is_empty() {
            "RUFIX_WIN".to_string()
        } else {
            cleaned
        };
    }

    /// Cycle through a few common volume-label suggestions.
    pub fn cycle_volume_label(&mut self) {
        const SUGGESTIONS: [&str; 4] = ["RUFIX_WIN", "WINDOWS", "WIN11", "RUFIX"];
        let current = self.volume_label.to_ascii_uppercase();
        let next = SUGGESTIONS
            .iter()
            .copied()
            .find(|label| label.to_ascii_uppercase() != current)
            .unwrap_or(SUGGESTIONS[0]);
        self.volume_label = next.to_string();
    }

    pub fn set_auto_logon(&mut self, enabled: bool) {
        if let Some(account) = self.profile.account.as_mut() {
            account.auto_logon = enabled;
        }
    }

    pub fn auto_logon(&self) -> bool {
        self.profile
            .account
            .as_ref()
            .map(|a| a.auto_logon)
            .unwrap_or(false)
    }

    pub fn set_safe_filename(&mut self, enabled: bool) {
        self.profile.safe_filename_mode = enabled;
    }

    pub fn safe_filename(&self) -> bool {
        self.profile.safe_filename_mode
    }

    pub fn set_bypass(&mut self, key: &str, value: bool) {
        let WindowsBypasses {
            bypass_tpm,
            bypass_secure_boot,
            bypass_ram,
            bypass_cpu,
            bypass_nro,
            disable_bitlocker,
        } = &mut self.profile.bypasses;
        match key {
            "tpm" => *bypass_tpm = value,
            "secure_boot" => *bypass_secure_boot = value,
            "ram" => *bypass_ram = value,
            "cpu" => *bypass_cpu = value,
            "nro" => *bypass_nro = value,
            "bitlocker" => *disable_bitlocker = value,
            _ => {}
        }
    }

    pub fn bypass(&self, key: &str) -> bool {
        let b = &self.profile.bypasses;
        match key {
            "tpm" => b.bypass_tpm,
            "secure_boot" => b.bypass_secure_boot,
            "ram" => b.bypass_ram,
            "cpu" => b.bypass_cpu,
            "nro" => b.bypass_nro,
            "bitlocker" => b.disable_bitlocker,
            _ => false,
        }
    }

    pub fn set_tweak(&mut self, key: &str, value: bool) {
        let tweaks = &mut self.profile.tweaks;
        match key {
            "fast_startup" => tweaks.disable_fast_startup = value,
            "visuals" => tweaks.best_performance_visuals = value,
            "widgets_copilot" => tweaks.disable_widgets_and_copilot = value,
            "core_isolation" => tweaks.disable_core_isolation = value,
            "vm_tools" => tweaks.vm_guest_tools = value,
            "file_extensions" => tweaks.show_file_extensions = value,
            "hidden_files" => tweaks.show_hidden_files = value,
            _ => {}
        }
    }

    pub fn tweak(&self, key: &str) -> bool {
        let t = &self.profile.tweaks;
        match key {
            "fast_startup" => t.disable_fast_startup,
            "visuals" => t.best_performance_visuals,
            "widgets_copilot" => t.disable_widgets_and_copilot,
            "core_isolation" => t.disable_core_isolation,
            "vm_tools" => t.vm_guest_tools,
            "file_extensions" => t.show_file_extensions,
            "hidden_files" => t.show_hidden_files,
            _ => false,
        }
    }

    // ---------------------------------------------------------------------
    // Mode and layout toggles
    // ---------------------------------------------------------------------

    pub fn set_advanced_mode(&mut self, advanced: bool) {
        self.advanced_mode = advanced;
        if !advanced {
            self.show_xml_preview = false;
        }
    }

    pub fn toggle_advanced_mode(&mut self) {
        self.set_advanced_mode(!self.advanced_mode);
    }

    pub fn set_scheme(&mut self, scheme: PartitionScheme) {
        self.scheme = scheme;
    }

    pub fn set_filesystem(&mut self, filesystem: TargetFilesystem) {
        self.filesystem = filesystem;
    }

    pub fn set_use_uefi_ntfs(&mut self, enabled: bool) {
        self.use_uefi_ntfs = enabled;
    }

    pub fn set_dd_mode(&mut self, enabled: bool) {
        self.dd_mode = enabled;
    }

    pub fn set_show_fixed_drives(&mut self, show: bool) {
        self.show_fixed_drives = show;
    }

    pub fn set_show_xml_preview(&mut self, show: bool) {
        self.show_xml_preview = show && self.advanced_mode;
    }

    pub fn toggle_show_xml_preview(&mut self) {
        self.set_show_xml_preview(!self.show_xml_preview);
    }

    // ---------------------------------------------------------------------
    // Source ISO
    // ---------------------------------------------------------------------

    /// Apply an ISO inspection report: remember the file and adopt the
    /// recommended partition scheme, filesystem and UEFI:NTFS setting.
    pub fn apply_iso_report(&mut self, report: IsoReport) {
        let path = PathBuf::from(&report.path);
        self.iso_path = Some(path.clone());
        self.iso_error = None;
        self.scheme = report.recommended_scheme;
        self.filesystem = report.recommended_fs;
        self.use_uefi_ntfs = report.needs_uefi_ntfs;
        self.dd_mode = false;
        self.status_message = format!("Inspected {}", file_name(&path));
        self.push_log(format!(
            "ISO: {} — {} — scheme {:?}, filesystem {:?}{}",
            file_name(&path),
            rufix::devices::format_bytes(report.size_bytes),
            self.scheme,
            self.filesystem,
            if self.use_uefi_ntfs {
                ", UEFI:NTFS enabled"
            } else {
                ""
            },
        ));
        if report.has_file_over_4gb && self.filesystem == TargetFilesystem::Fat32 {
            self.push_log("Warning: file >4 GiB found; FAT32 needs WIM splitting.".to_string());
        }
        self.iso_report = Some(report);
    }

    pub fn set_iso_error(&mut self, error: impl Into<String>) {
        let error = error.into();
        self.iso_error = Some(error.clone());
        self.iso_report = None;
        self.status_message = "Could not inspect the selected ISO.".to_string();
        self.push_log(format!("ISO error: {error}"));
    }

    // ---------------------------------------------------------------------
    // Target device
    // ---------------------------------------------------------------------

    pub fn refresh_devices(&mut self, devices: Vec<BlockDevice>) {
        self.devices = devices;
        if let Some(path) = self.selected_device_path.clone() {
            if !self.is_selectable(&path) {
                self.selected_device_path = None;
            }
        }
        self.push_log(format!("Found {} candidate drive(s).", self.devices.len()));
    }

    /// A drive can only be selected if it exists, is writable and does not
    /// hold a system mount. System disks are always protected.
    pub fn is_selectable(&self, path: &str) -> bool {
        self.devices
            .iter()
            .find(|device| device.path == path)
            .map(|device| !device.read_only && !device.has_system_mount)
            .unwrap_or(false)
    }

    pub fn select_device(&mut self, path: &str) -> bool {
        if !self.is_selectable(path) {
            self.push_log(format!("Refused to select protected drive {path}."));
            return false;
        }
        self.selected_device_path = Some(path.to_string());
        self.push_log(format!("Target drive: {path}."));
        true
    }

    pub fn selected_device(&self) -> Option<&BlockDevice> {
        self.selected_device_path
            .as_ref()
            .and_then(|path| self.devices.iter().find(|device| &device.path == path))
    }

    // ---------------------------------------------------------------------
    // Guards
    // ---------------------------------------------------------------------

    /// Whether the real write may proceed. An ISO, a safe writable target and
    /// an idle app are all required. This does *not* bypass the confirmation
    /// modal: `confirm_modal_open` must also be set by `open_confirm`.
    pub fn can_start(&self) -> bool {
        self.iso_path.is_some()
            && self.iso_error.is_none()
            && !self.is_running
            && self
                .selected_device()
                .map(|d| !d.read_only && !d.has_system_mount)
                .unwrap_or(false)
    }

    /// Open the destructive confirmation modal, but only for a valid target.
    pub fn open_confirm(&mut self) -> bool {
        if !self.can_start() {
            return false;
        }
        self.confirm_modal_open = true;
        true
    }

    pub fn cancel_confirm(&mut self) {
        self.confirm_modal_open = false;
    }

    /// Called once the user confirms in the modal.
    pub fn confirm_write(&mut self) -> bool {
        if !self.confirm_modal_open || !self.can_start() {
            return false;
        }
        self.confirm_modal_open = false;
        self.is_running = true;
        self.status_message = "Starting write…".to_string();
        self.push_log("Confirmed: starting privileged write.".to_string());
        true
    }

    pub fn finish_write(&mut self, message: impl Into<String>) {
        self.is_running = false;
        self.status_message = message.into();
        self.push_log(self.status_message.clone());
    }

    // ---------------------------------------------------------------------
    // Review, plan and command construction
    // ---------------------------------------------------------------------

    /// Plain-English review bullets shown in the right column.
    pub fn review_bullets(&self) -> Vec<String> {
        let mut bullets = Vec::new();

        match &self.iso_report {
            Some(report) => bullets.push(format!(
                "Source: {} ({}, {} boot{})",
                file_name(&PathBuf::from(&report.path)),
                rufix::devices::format_bytes(report.size_bytes),
                boot_modes(report),
                if report.has_file_over_4gb {
                    ", contains a file >4 GiB"
                } else {
                    ""
                },
            )),
            None => bullets.push("Source: no ISO chosen yet".to_string()),
        }

        match self.selected_device() {
            Some(device) => bullets.push(format!(
                "Target: {} — {} ({}, {})",
                device.path,
                device_label(device),
                rufix::devices::format_bytes(device.size_bytes),
                device.transport,
            )),
            None => bullets.push("Target: no safe USB drive selected".to_string()),
        }

        bullets.push(format!(
            "Layout: {:?} + {:?}{}",
            self.scheme,
            self.filesystem,
            if self.use_uefi_ntfs {
                " with UEFI:NTFS"
            } else {
                ""
            },
        ));
        if self.dd_mode {
            bullets.push("Raw DD image mode: the ISO is streamed byte-for-byte.".to_string());
        }

        bullets.extend(self.profile.plain_english_summary());
        bullets
    }

    /// Build the `WriteOptions` used for the plan and the CLI subprocess.
    pub fn build_write_options(&self, dry_run: bool) -> Option<WriteOptions> {
        let device = self.selected_device()?.clone();
        let iso_path = self.iso_path.clone()?;
        Some(WriteOptions {
            iso_path,
            device,
            scheme: self.scheme,
            filesystem: self.filesystem,
            label: self.volume_label.clone(),
            use_uefi_ntfs: self.use_uefi_ntfs,
            uefi_ntfs_img: None,
            dd_mode: self.dd_mode,
            profile: Some(self.profile.clone()),
            drivers_dir: None,
            dry_run,
        })
    }

    /// Live numbered write-plan steps (empty until an ISO and device exist).
    pub fn write_steps(&self) -> Vec<WriteStep> {
        match self.build_write_options(false) {
            Some(opts) => build_write_plan(&opts, self.iso_report.as_ref()),
            None => Vec::new(),
        }
    }

    /// Append the previewed plan to the activity log ("Dry-Run").
    pub fn log_dry_run(&mut self) -> usize {
        let steps = self.write_steps();
        if steps.is_empty() {
            self.push_log("Dry run: choose an ISO and a target drive first.".to_string());
            return 0;
        }
        self.push_log(format!(
            "Dry run — {} planned steps (no disk writes):",
            steps.len()
        ));
        for (i, step) in steps.iter().enumerate() {
            self.push_log(format!("  {}. {} — {}", i + 1, step.title, step.detail));
        }
        steps.len()
    }

    /// Arguments for the privileged CLI subprocess invoked after confirmation.
    pub fn write_command_args(&self, rufix_bin: &str) -> Option<Vec<String>> {
        let device = self.selected_device()?;
        let iso_path = self.iso_path.as_ref()?;
        let mut args = vec![
            rufix_bin.to_string(),
            "write".to_string(),
            "--iso".to_string(),
            iso_path.to_string_lossy().into_owned(),
            "--device".to_string(),
            device.path.clone(),
            "--scheme".to_string(),
            scheme_arg(self.scheme).to_string(),
            "--fs".to_string(),
            fs_arg(self.filesystem).to_string(),
            "--label".to_string(),
            rufix::writer::sanitize_volume_label(&self.volume_label, self.filesystem),
            "--preset".to_string(),
            self.profile.name.clone(),
        ];
        if self.dd_mode {
            args.push("--dd".to_string());
        }
        args.push("--yes".to_string());
        Some(args)
    }

    /// Keep the log feed bounded.
    pub fn push_log(&mut self, line: impl Into<String>) {
        self.logs.push(line.into());
        if self.logs.len() > MAX_LOGS {
            let excess = self.logs.len() - MAX_LOGS;
            self.logs.drain(..excess);
        }
    }
}

fn file_name(path: &std::path::Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

fn boot_modes(report: &IsoReport) -> String {
    match (report.has_efi_boot, report.has_bios_boot) {
        (true, true) => "UEFI + BIOS".to_string(),
        (true, false) => "UEFI".to_string(),
        (false, true) => "BIOS".to_string(),
        (false, false) => "unknown boot".to_string(),
    }
}

fn device_label(device: &BlockDevice) -> String {
    let label = format!("{} {}", device.vendor, device.model);
    let label = label.trim();
    if label.is_empty() {
        device.name.clone()
    } else {
        label.to_string()
    }
}

fn scheme_arg(scheme: PartitionScheme) -> &'static str {
    match scheme {
        PartitionScheme::Gpt => "gpt",
        PartitionScheme::Mbr => "mbr",
    }
}

fn fs_arg(fs: TargetFilesystem) -> &'static str {
    match fs {
        TargetFilesystem::Fat32 => "fat32",
        TargetFilesystem::Ntfs => "ntfs",
        TargetFilesystem::Exfat => "exfat",
        TargetFilesystem::Ext4 => "ext4",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rufix::iso::{analyze_entries, ArchiveEntry};
    use rufix::profile::{LocalAccount, SystemTweaks};

    fn device(path: &str, system: bool) -> BlockDevice {
        BlockDevice {
            name: path.trim_start_matches("/dev/").to_string(),
            path: path.to_string(),
            size_bytes: 32 * 1024 * 1024 * 1024,
            model: "Ultra Fit".to_string(),
            vendor: "SanDisk".to_string(),
            transport: "usb".to_string(),
            removable: true,
            read_only: false,
            has_system_mount: system,
            partitions: Vec::new(),
        }
    }

    fn state_with_target() -> AppState {
        let mut state = AppState::new();
        state.refresh_devices(vec![device("/dev/sdb", false)]);
        state.select_device("/dev/sdb");
        state.apply_iso_report(small_windows_report());
        state
    }

    fn small_windows_report() -> IsoReport {
        let entries = vec![
            ArchiveEntry {
                path: "efi/boot/bootx64.efi".into(),
                size: 1_500_000,
            },
            ArchiveEntry {
                path: "sources/boot.wim".into(),
                size: 500_000_000,
            },
            ArchiveEntry {
                path: "sources/install.esd".into(),
                size: 3_500_000_000,
            },
        ];
        analyze_entries("Win11_ESD.iso", 4_100_000_000, &entries)
    }

    fn big_windows_report() -> IsoReport {
        let entries = vec![
            ArchiveEntry {
                path: "bootmgr".into(),
                size: 423_626,
            },
            ArchiveEntry {
                path: "efi/boot/bootx64.efi".into(),
                size: 1_581_056,
            },
            ArchiveEntry {
                path: "sources/boot.wim".into(),
                size: 620_000_000,
            },
            ArchiveEntry {
                path: "sources/install.wim".into(),
                size: 5_400_000_000,
            },
        ];
        analyze_entries("Win11_24H2.iso", 6_100_000_000, &entries)
    }

    #[test]
    fn default_state_is_clean_private_and_conservative() {
        let state = AppState::new();
        assert_eq!(state.profile.name, "clean-private");
        assert_eq!(state.profile.debloat, DebloatLevel::Debloated);
        assert_eq!(state.profile.privacy, PrivacyLevel::Strict);
        assert_eq!(state.profile.disk_mode, DiskMode::Interactive);
        assert!(!state.advanced_mode);
        assert!(!state.confirm_modal_open);
        assert!(!state.is_running);
        assert_eq!(state.volume_label, "RUFIX_WIN");
        assert!(!state.can_start());
    }

    #[test]
    fn preset_switching_updates_profile_and_mode_fields() {
        let mut state = AppState::new();
        assert!(state.select_preset("gaming-rig"));
        assert_eq!(state.profile.name, "gaming-rig");
        assert!(state.profile.tweaks.disable_fast_startup);
        assert!(state.profile.tweaks.best_performance_visuals);

        assert!(state.select_preset("virtual-machine"));
        assert_eq!(state.profile.name, "virtual-machine");
        assert_eq!(state.profile.debloat, DebloatLevel::Minimal);
        assert!(state.profile.tweaks.disable_core_isolation);
        assert_eq!(state.username(), "vmuser");

        assert!(state.select_preset("hands-off"));
        assert_eq!(state.profile.disk_mode, DiskMode::AutoWipeGpt);
        assert_eq!(state.username(), "Admin");

        assert!(!state.select_preset("does-not-exist"));
        assert_eq!(state.profile.name, "hands-off");
    }

    #[test]
    fn iso_report_applies_recommended_scheme_fs_and_uefi_ntfs() {
        let mut state = AppState::new();
        state.apply_iso_report(big_windows_report());

        assert_eq!(state.scheme, PartitionScheme::Gpt);
        assert_eq!(state.filesystem, TargetFilesystem::Ntfs);
        assert!(state.use_uefi_ntfs);
        assert!(state.iso_path.is_some());
        assert!(state.iso_error.is_none());
        assert!(state.iso_report.as_ref().unwrap().has_file_over_4gb);
        assert!(state.logs.iter().any(|l| l.contains("UEFI:NTFS enabled")));
    }

    #[test]
    fn small_iso_recommends_fat32_without_uefi_ntfs() {
        let mut state = AppState::new();
        state.apply_iso_report(big_windows_report());
        state.apply_iso_report(small_windows_report());

        assert_eq!(state.scheme, PartitionScheme::Gpt);
        assert_eq!(state.filesystem, TargetFilesystem::Fat32);
        assert!(!state.use_uefi_ntfs);
        assert!(!state.dd_mode);
    }

    #[test]
    fn iso_error_clears_report_and_blocks_start() {
        let mut state = state_with_target();
        state.set_iso_error("7z not installed");
        assert!(state.iso_error.is_some());
        assert!(state.iso_report.is_none());
        assert!(!state.can_start());
    }

    #[test]
    fn simple_and_advanced_modes_control_extra_panels() {
        let mut state = AppState::new();
        state.set_show_xml_preview(true);
        assert!(!state.show_xml_preview, "XML preview is Advanced-only");

        state.set_advanced_mode(true);
        state.set_show_xml_preview(true);
        assert!(state.show_xml_preview);
        state.toggle_show_xml_preview();
        assert!(!state.show_xml_preview);

        state.toggle_advanced_mode();
        assert!(!state.advanced_mode);
        assert!(
            !state.show_xml_preview,
            "leaving Advanced hides the XML preview"
        );
    }

    #[test]
    fn system_disks_are_never_selectable() {
        let mut state = AppState::new();
        state.refresh_devices(vec![
            device("/dev/nvme0n1", true),
            device("/dev/sdb", false),
        ]);

        assert!(state.devices[0].has_system_mount);
        assert!(!state.is_selectable("/dev/nvme0n1"));
        assert!(!state.select_device("/dev/nvme0n1"));
        assert!(state.selected_device_path.is_none());

        assert!(state.select_device("/dev/sdb"));
        assert_eq!(state.selected_device_path.as_deref(), Some("/dev/sdb"));

        let mut read_only = device("/dev/sdc", false);
        read_only.read_only = true;
        state.refresh_devices(vec![read_only]);
        assert!(!state.is_selectable("/dev/sdc"));
        assert!(
            state.selected_device_path.is_none(),
            "refresh clears a selection that is no longer safe"
        );
    }

    #[test]
    fn start_requires_iso_and_safe_device() {
        let mut state = AppState::new();
        state.refresh_devices(vec![
            device("/dev/nvme0n1", true),
            device("/dev/sdb", false),
        ]);

        state.select_device("/dev/sdb");
        assert!(!state.can_start(), "ISO missing");
        state.apply_iso_report(small_windows_report());
        assert!(state.can_start());

        assert!(
            !state.select_device("/dev/nvme0n1"),
            "system disk must never be selected"
        );
        assert_eq!(
            state.selected_device_path.as_deref(),
            Some("/dev/sdb"),
            "a refused selection keeps the previous safe target"
        );
    }

    #[test]
    fn confirmation_guard_must_be_opened_and_confirmed() {
        let mut state = state_with_target();
        assert!(state.can_start());
        assert!(
            !state.confirm_write(),
            "cannot confirm without opening the modal"
        );

        assert!(state.open_confirm());
        assert!(state.confirm_modal_open);
        assert!(state.confirm_write());
        assert!(state.is_running);
        assert!(!state.confirm_modal_open);
        assert!(!state.can_start(), "cannot start a second concurrent write");

        state.finish_write("Write finished.");
        assert!(!state.is_running);
        assert_eq!(state.status_message, "Write finished.");
    }

    #[test]
    fn confirm_modal_refuses_unsafe_target() {
        let mut state = AppState::new();
        state.refresh_devices(vec![device("/dev/nvme0n1", true)]);
        state.select_device("/dev/nvme0n1");
        state.apply_iso_report(small_windows_report());
        assert!(!state.open_confirm());
        assert!(!state.confirm_modal_open);
    }

    #[test]
    fn username_volume_label_and_toggles_are_editable() {
        let mut state = AppState::new();
        state.set_username("my-user_01!");
        assert_eq!(state.username(), "my-user_01");
        state.set_auto_logon(true);
        assert!(state.auto_logon());
        state.set_safe_filename(true);
        assert!(state.safe_filename());
        assert_eq!(state.profile.xml_filename(), "notautounattend.xml");

        state.set_volume_label("My-Windows_USB!");
        assert_eq!(state.volume_label, "My-Windows_USB");
        state.cycle_volume_label();
        assert_ne!(state.volume_label, "My-Windows_USB");

        state.cycle_username();
        assert_ne!(state.username(), "my-user_01");

        state.set_bypass("tpm", false);
        assert!(!state.bypass("tpm"));
        state.set_tweak("fast_startup", true);
        assert!(state.tweak("fast_startup"));

        state.set_cleanliness(DebloatLevel::Minimal);
        state.set_privacy(PrivacyLevel::Default);
        state.set_disk_mode(DiskMode::AutoWipeGpt);
        assert_eq!(state.profile.debloat, DebloatLevel::Minimal);
        assert_eq!(state.profile.privacy, PrivacyLevel::Default);
        assert_eq!(state.profile.disk_mode, DiskMode::AutoWipeGpt);
    }

    #[test]
    fn write_options_plan_and_review_are_live() {
        let mut state = state_with_target();
        let opts = state.build_write_options(false).expect("write options");
        assert_eq!(opts.device.path, "/dev/sdb");
        assert_eq!(opts.scheme, PartitionScheme::Gpt);
        assert_eq!(opts.filesystem, TargetFilesystem::Fat32);
        assert!(opts.profile.is_some());

        let steps = state.write_steps();
        assert!(steps.len() >= 4);
        assert!(steps.iter().any(|s| s.title == "Create partition table"));
        assert!(steps.iter().any(|s| s.title == "Extract ISO contents"));
        assert!(steps
            .iter()
            .any(|s| s.title == "Write unattended answer file"));

        let bullets = state.review_bullets();
        assert!(bullets.iter().any(|b| b.contains("Source: Win11_ESD.iso")));
        assert!(bullets.iter().any(|b| b.contains("Target: /dev/sdb")));
        assert!(bullets.iter().any(|b| b.contains("Create local account")));

        assert_eq!(state.log_dry_run(), steps.len());
        assert!(state.logs.iter().any(|l| l.contains("Dry run")));
    }

    #[test]
    fn dd_mode_shortens_the_plan() {
        let mut state = state_with_target();
        state.set_dd_mode(true);
        let steps = state.write_steps();
        assert!(steps.iter().any(|s| s.title.contains("DD mode")));
        assert!(!steps.iter().any(|s| s.title == "Create partition table"));
    }

    #[test]
    fn write_command_names_exact_drive_and_always_uses_yes() {
        let state = state_with_target();
        let args = state.write_command_args("/usr/bin/rufix").unwrap();
        assert_eq!(args[0], "/usr/bin/rufix");
        assert_eq!(args[1], "write");
        assert!(args.windows(2).any(|w| w == ["--device", "/dev/sdb"]));
        assert!(args.windows(2).any(|w| w[0] == "--scheme" && w[1] == "gpt"));
        assert!(args.windows(2).any(|w| w[0] == "--fs" && w[1] == "fat32"));
        assert!(args.last().map(String::as_str) == Some("--yes"));
        assert!(!args.iter().any(|a| a == "--dd"));

        let mut dd = state;
        dd.set_dd_mode(true);
        let args = dd.write_command_args("rufix").unwrap();
        assert!(args.iter().any(|a| a == "--dd"));
    }

    #[test]
    fn logs_are_bounded() {
        let mut state = AppState::new();
        for i in 0..200 {
            state.push_log(format!("line {i}"));
        }
        assert!(state.logs.len() <= 80);
        assert!(state.logs.last().unwrap().contains("line 199"));
    }

    #[test]
    fn presets_and_bypasses_round_trip_through_profile_structs() {
        let mut state = AppState::new();
        state.profile.account = Some(LocalAccount {
            username: "Tester".into(),
            password: String::new(),
            administrator: true,
            auto_logon: false,
        });
        state.profile.tweaks = SystemTweaks::default();
        assert_eq!(state.username(), "Tester");
        assert!(state.review_bullets().iter().any(|b| b.contains("Tester")));
    }
}
