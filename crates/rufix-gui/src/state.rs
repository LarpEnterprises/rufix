//! Pure Rufus 4.17 GUI state, cascade logic, WUE flow and CLI arg builders.
//!
//! Deliberately **no presets**: every option maps 1:1 to `rufix::options`,
//! `rufix::rules`, `rufix::wue`, and `rufix::writer`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use rufix::download::{Arch as DlArch, DownloadRequest, Release, Sku};

use rufix::devices::{format_bytes, BlockDevice};
use rufix::hash::ImageChecksums;
use rufix::iso::IsoReport;
use rufix::options::{
    Architecture, BadBlocksPasses, BootSelection, ClusterSize, FileSystem, ImageOption,
    PartitionScheme, RufusJobConfig, TargetSystem, WriteMode, GIB,
};
use rufix::rules::{
    allowed_boot_selections, allowed_cluster_sizes, allowed_filesystems, allowed_partition_schemes,
    allowed_target_systems, can_enable_old_bios_fixes, can_enable_uefi_validation,
    check_image_fits_device, check_ventoy_images_fit_device, reconcile_config,
};
use rufix::ventoy::{
    build_ventoy_plan, detect_windows_images, is_supported_image,
    supported_extensions_display, validate_ventoy_image_paths, VentoyOptions,
};
use rufix::writer::{
    build_format_plan, build_write_plan, format_options_from_config, sanitize_volume_label,
    write_options_from_config, WriteStep,
};
use rufix::wue::{
    generate_unattend_xml, generate_ventoy_unattend_xml, ventoy_unsupported_options, needs_winpe_pass, validate_and_sanitize_username, wue_summary,
};

pub const SILENT_ACK_LABELS: [&str; 3] = [
    "I understand unattended installation will ERASE Disk 0 on the target PC.",
    "I have verified the target Edition Index matches the desired Windows edition.",
    "I confirm all important data on the destination PC and USB drive is backed up.",
];

/// Tracks which modal should resume to Start when the user clicks OK.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WueOpenOrigin {
    CustomizeButton,
    StartWorkflow,
}

#[derive(Debug, Clone)]
pub struct GuiState {
    pub config: RufusJobConfig,
    pub devices: Vec<BlockDevice>,
    pub iso_report: Option<IsoReport>,
    pub iso_error: Option<String>,
    pub checksums: Option<ImageChecksums>,
    pub checksums_loading: bool,
    pub checksums_error: Option<String>,
    pub show_advanced_drive: bool,
    pub show_advanced_format: bool,
    pub wue_modal_open: bool,
    pub wue_origin: WueOpenOrigin,
    pub wue_prompted_for_current_iso: bool,
    pub checksums_modal_open: bool,
    pub isohybrid_modal_open: bool,
    pub confirm_modal_open: bool,
    pub log_open: bool,
    pub show_xml_preview: bool,
    pub xml_arch: Architecture,
    pub silent_ack: [bool; 3],
    pub is_running: bool,
    /// Monotonic flash progress in `0.0..=1.0` while `is_running` is true.
    pub flash_progress: Option<f32>,
    pub status_message: String,
    pub logs: Vec<String>,
    pub download: DownloadUi,
    pub ventoy_image_error: Option<String>,
    /// Queued Ventoy images detected as Windows ISOs (inspected when added),
    /// with the ISO's own answer file if it ships one.
    pub ventoy_windows_images: Vec<(PathBuf, Option<&'static str>)>,
}

impl Default for GuiState {
    fn default() -> Self {
        Self::new()
    }
}

impl GuiState {
    pub fn new() -> Self {
        let mut config = RufusJobConfig::default();
        reconcile_config(&mut config, None, None);
        Self {
            config,
            devices: Vec::new(),
            iso_report: None,
            iso_error: None,
            checksums: None,
            checksums_loading: false,
            checksums_error: None,
            show_advanced_drive: false,
            show_advanced_format: false,
            wue_modal_open: false,
            wue_origin: WueOpenOrigin::CustomizeButton,
            wue_prompted_for_current_iso: false,
            checksums_modal_open: false,
            isohybrid_modal_open: false,
            confirm_modal_open: false,
            log_open: false,
            show_xml_preview: false,
            xml_arch: Architecture::Amd64,
            silent_ack: [false; 3],
            is_running: false,
            flash_progress: None,
            status_message: "Select an ISO or drive to begin.".to_string(),
            logs: vec![format!("Rufix v{} ready.", env!("CARGO_PKG_VERSION"))],
            download: DownloadUi::default(),
            ventoy_image_error: None,
            ventoy_windows_images: Vec::new(),
        }
    }

    pub fn push_log(&mut self, line: impl Into<String>) {
        self.logs.push(line.into());
        if self.logs.len() > 250 {
            let overflow = self.logs.len() - 250;
            self.logs.drain(0..overflow);
        }
    }

    /// The log as pasted into a bug report: oldest first, home folder hidden.
    pub fn log_text(&self, home: Option<&str>) -> String {
        let text = self.logs.join("\n");
        match home.filter(|h| h.len() > 1) {
            Some(home) => text.replace(home, "~"),
            None => text,
        }
    }

    pub fn clear_logs(&mut self) {
        self.logs.clear();
        self.push_log("Log cleared.");
    }

    pub fn selected_device(&self) -> Option<&BlockDevice> {
        self.devices
            .iter()
            .find(|d| d.path == self.config.device_path)
    }

    pub fn disk_size(&self) -> u64 {
        self.selected_device()
            .map(|d| d.size_bytes)
            .unwrap_or(16 * GIB)
    }

    pub fn sector_size(&self) -> u32 {
        self.selected_device()
            .map(|d| d.sector_size.max(512))
            .unwrap_or(512)
    }

    pub fn iso_for_rules(&self) -> Option<&IsoReport> {
        if self.config.boot_selection == BootSelection::DiskOrIsoImage {
            self.iso_report.as_ref()
        } else {
            None
        }
    }

    pub fn reconcile(&mut self) {
        self.config.confirm_silent_wipe = self.silent_ack_complete();
        let device = self.selected_device().cloned();
        let iso = self.iso_for_rules().cloned();
        reconcile_config(&mut self.config, device.as_ref(), iso.as_ref());
        if !self.config.wue.silent_install {
            self.silent_ack = [false; 3];
            self.config.confirm_silent_wipe = false;
        }
    }

    pub fn allowed_boot_selections(&self) -> Vec<BootSelection> {
        allowed_boot_selections(self.show_advanced_drive)
    }

    pub fn allowed_partition_schemes(&self) -> Vec<PartitionScheme> {
        allowed_partition_schemes(
            self.config.boot_selection,
            self.iso_for_rules(),
            &self.config.advanced_drive,
            &self.config.image_option,
        )
    }

    pub fn allowed_target_systems(&self) -> Vec<TargetSystem> {
        allowed_target_systems(
            self.config.boot_selection,
            self.config.partition_scheme,
            self.iso_for_rules(),
            &self.config.advanced_drive,
            &self.config.image_option,
        )
    }

    pub fn allowed_filesystems(&self) -> Vec<FileSystem> {
        allowed_filesystems(
            self.config.boot_selection,
            self.disk_size(),
            self.config.target_system,
            self.iso_for_rules(),
            &self.config.advanced_drive,
            &self.config.image_option,
        )
    }

    pub fn allowed_cluster_sizes(&self) -> (Vec<ClusterSize>, ClusterSize) {
        allowed_cluster_sizes(
            self.config.file_system,
            self.disk_size(),
            self.sector_size(),
        )
    }

    pub fn can_enable_old_bios_fixes(&self) -> bool {
        can_enable_old_bios_fixes(
            self.config.boot_selection,
            self.config.partition_scheme,
            self.config.target_system,
            self.iso_for_rules(),
        )
    }

    pub fn can_enable_uefi_validation(&self) -> bool {
        can_enable_uefi_validation(
            self.config.boot_selection,
            self.config.target_system,
            self.iso_for_rules(),
            &self.config.advanced_drive,
            &self.config.image_option,
        )
    }

    // -----------------------------------------------------------------------
    // Device & ISO mutations
    // -----------------------------------------------------------------------

    pub fn refresh_devices(&mut self, devices: Vec<BlockDevice>) {
        self.devices = devices;
        let current_valid = self
            .selected_device()
            .is_some_and(|d| !d.has_system_mount && !d.read_only);
        if !current_valid {
            self.config.device_path = self
                .devices
                .iter()
                .find(|d| !d.has_system_mount && !d.read_only)
                .map(|d| d.path.clone())
                .unwrap_or_default();
        }
        let usable = self
            .devices
            .iter()
            .filter(|d| !d.has_system_mount && !d.read_only)
            .count();
        self.push_log(format!(
            "Scanned {} drive(s) ({usable} writable USB target(s)).",
            self.devices.len()
        ));
        self.reconcile();
        self.status_message = match self.selected_device() {
            Some(dev) => format!(
                "Selected {} ({}, {}).",
                dev.path,
                format_bytes(dev.size_bytes),
                dev.transport
            ),
            None if self.devices.is_empty() => "No USB drives detected.".to_string(),
            None => "Only protected drives found — plug in an unprotected USB key.".to_string(),
        };
    }

    /// Update the drive list from a udev hotplug event. Returns `false` when
    /// the visible drive list did not change, avoiding log/status noise on
    /// unrelated kernel block events.
    pub fn refresh_devices_hotplug(&mut self, devices: Vec<BlockDevice>) -> bool {
        if self.devices == devices {
            return false;
        }
        let old_paths: Vec<String> = self.devices.iter().map(|d| d.path.clone()).collect();
        let new_paths: Vec<String> = devices.iter().map(|d| d.path.clone()).collect();

        for dev in &devices {
            if !old_paths.contains(&dev.path) {
                self.push_log(format!(
                    "USB drive connected: {} ({})",
                    dev.path,
                    format_bytes(dev.size_bytes)
                ));
            }
        }
        for old_path in &old_paths {
            if !new_paths.contains(old_path) {
                self.push_log(format!("USB drive removed: {old_path}"));
            }
        }

        self.devices = devices;
        let current_valid = self
            .selected_device()
            .is_some_and(|d| !d.has_system_mount && !d.read_only);
        if !current_valid {
            self.config.device_path = self
                .devices
                .iter()
                .find(|d| !d.has_system_mount && !d.read_only)
                .map(|d| d.path.clone())
                .unwrap_or_default();
        }
        self.reconcile();
        self.status_message = match self.selected_device() {
            Some(dev) => format!(
                "Selected {} ({}, {}).",
                dev.path,
                format_bytes(dev.size_bytes),
                dev.transport
            ),
            None if self.devices.is_empty() => "No USB drives detected.".to_string(),
            None => "Only protected drives found — plug in an unprotected USB key.".to_string(),
        };
        true
    }

    pub fn is_ventoy(&self) -> bool {
        self.config.boot_selection == BootSelection::Ventoy
    }

    pub fn add_ventoy_images(&mut self, paths: Vec<PathBuf>) {
        self.ventoy_image_error = None;
        let mut rejected = Vec::new();
        let mut added = 0usize;

        for path in paths {
            if !is_supported_image(&path) {
                let name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map(String::from)
                    .unwrap_or_else(|| path.display().to_string());
                rejected.push(name);
                continue;
            }
            let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let duplicate = self.config.ventoy_images.iter().any(|existing| {
                existing == &path
                    || existing
                        .file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.eq_ignore_ascii_case(file_name))
            });
            if duplicate {
                rejected.push(format!("{file_name} (duplicate filename)"));
                continue;
            }
            let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            if let Some(img) =
                detect_windows_images(&[(path.clone(), file_name.to_string(), size)]).pop()
            {
                self.ventoy_windows_images.push((path.clone(), img.own_answer_file));
            }
            self.config.ventoy_images.push(path);
            added += 1;
        }

        if !rejected.is_empty() {
            let msg = format!(
                "Skipped unsupported/duplicate file(s): {} (Ventoy accepts {}).",
                rejected.join(", "),
                supported_extensions_display()
            );
            self.ventoy_image_error = Some(msg.clone());
            self.push_log(msg);
        }
        if added > 0 {
            self.push_log(format!(
                "Added {added} Ventoy image(s) ({} total).",
                self.config.ventoy_images.len()
            ));
            self.status_message = format!(
                "Ventoy: {} image(s) queued ({}).",
                self.config.ventoy_images.len(),
                format_bytes(self.ventoy_images_total_bytes())
            );
        }
        self.reconcile();
    }

    pub fn remove_ventoy_image(&mut self, index: usize) {
        if index < self.config.ventoy_images.len() {
            let removed = self.config.ventoy_images.remove(index);
            self.ventoy_windows_images.retain(|(p, _)| p != &removed);
            self.ventoy_image_error = None;
            self.reconcile();
        }
    }

    pub fn clear_ventoy_images(&mut self) {
        self.config.ventoy_images.clear();
        self.ventoy_windows_images.clear();
        self.ventoy_image_error = None;
        self.reconcile();
    }

    /// True in Ventoy mode when at least one queued image is a Windows ISO.
    pub fn ventoy_has_windows_iso(&self) -> bool {
        self.is_ventoy() && !self.ventoy_windows_images.is_empty()
    }

    /// File names of the queued Windows ISOs the Ventoy answer file applies to.
    pub fn ventoy_windows_names(&self) -> Vec<String> {
        self.ventoy_windows_images
            .iter()
            .filter_map(|(p, _)| p.file_name().and_then(|n| n.to_str()).map(String::from))
            .collect()
    }

    /// One note per queued Windows ISO that ships its own answer file.
    pub fn ventoy_own_answer_notes(&self) -> Vec<String> {
        self.ventoy_windows_images
            .iter()
            .filter_map(|(p, own)| {
                let own = (*own)?;
                let name = p.file_name()?.to_str()?;
                Some(format!(
                    "{name} has its own {own}; Windows Setup may also apply its settings."
                ))
            })
            .collect()
    }

    /// The drivers folder passed to a Ventoy job, if any applies.
    fn ventoy_drivers_dir(&self) -> Option<PathBuf> {
        self.ventoy_has_windows_iso()
            .then(|| self.config.drivers_dir.clone())
            .flatten()
    }

    /// True when the Windows setup options will be written: a Windows ISO in
    /// ISO mode, or a queued Windows ISO in Ventoy mode.
    pub fn wue_applies(&self) -> bool {
        self.is_windows_iso() || self.ventoy_has_windows_iso()
    }

    /// The WUE options passed to a Ventoy job, if any apply.
    fn ventoy_wue(&self) -> Option<rufix::options::WindowsUserExperience> {
        (self.ventoy_has_windows_iso() && self.config.wue.any_active())
            .then(|| self.config.wue.clone())
    }

    pub fn set_ventoy_theme(&mut self, enabled: bool) {
        self.config.ventoy_theme = enabled;
    }

    pub fn set_ventoy_secure_boot(&mut self, enabled: bool) {
        self.config.ventoy_secure_boot = enabled;
    }

    pub fn ventoy_images_total_bytes(&self) -> u64 {
        self.config
            .ventoy_images
            .iter()
            .filter_map(|p| std::fs::metadata(p).ok().map(|m| m.len()))
            .fold(0u64, u64::saturating_add)
    }

    /// Returns a human-readable error if the selected image(s) do not fit on
    /// the selected USB target drive.
    pub fn capacity_error(&self) -> Option<String> {
        let dev = self.selected_device()?;
        match self.config.boot_selection {
            BootSelection::DiskOrIsoImage => {
                let report = self.iso_report.as_ref()?;
                let use_uefi_ntfs = self.config.uefi_ntfs_img.is_some()
                    || (self.config.file_system == FileSystem::Ntfs
                        && self.config.write_mode == WriteMode::IsoImage);
                check_image_fits_device(
                    report.size_bytes,
                    dev.size_bytes,
                    self.config.write_mode,
                    use_uefi_ntfs,
                    self.config.image_option.persistence_mb(),
                )
                .err()
                .map(|e| e.to_string())
            }
            BootSelection::Ventoy => {
                let pairs: Vec<(String, u64)> = self
                    .config
                    .ventoy_images
                    .iter()
                    .filter_map(|p| {
                        let meta = std::fs::metadata(p).ok()?;
                        let name = p.file_name()?.to_str()?.to_string();
                        Some((name, meta.len()))
                    })
                    .collect();
                check_ventoy_images_fit_device(&pairs, dev.size_bytes, self.config.file_system)
                    .err()
                    .map(|e| e.to_string())
            }
            _ => None,
        }
    }

    pub fn select_device(&mut self, path: &str) {
        if let Some(dev) = self.devices.iter().find(|d| d.path == path) {
            if dev.has_system_mount || dev.read_only {
                self.status_message = format!("{} is protected and cannot be wiped.", dev.path);
                return;
            }
            let summary = format!("{} ({})", dev.path, format_bytes(dev.size_bytes));
            self.config.device_path = dev.path.clone();
            if !self.config.user_edited_label {
                if let Some(iso_label) = self
                    .iso_report
                    .as_ref()
                    .and_then(|r| r.volume_label.as_ref())
                {
                    self.config.volume_label = iso_label.clone();
                } else if let Some(dev_label) = dev.label.as_ref().filter(|s| !s.trim().is_empty())
                {
                    self.config.volume_label = dev_label.clone();
                }
            }
            self.reconcile();
            self.status_message = format!("Target drive: {summary}");
        }
    }

    pub fn apply_iso_report(&mut self, report: IsoReport) {
        self.iso_error = None;
        self.checksums = report.checksums.clone();
        self.checksums_loading = false;
        self.checksums_error = None;
        self.wue_prompted_for_current_iso = false;

        self.config.boot_selection = BootSelection::DiskOrIsoImage;
        self.config.iso_path = Some(PathBuf::from(&report.path));
        self.xml_arch = report.detected_arch;

        self.config.image_option = if report.has_persistence {
            match self.config.image_option {
                ImageOption::Persistence { size_mb } => ImageOption::Persistence { size_mb },
                _ => ImageOption::Persistence { size_mb: 0 },
            }
        } else {
            ImageOption::StandardWindowsInstallation
        };
        self.config.partition_scheme = report.recommended_scheme;
        self.config.target_system = report.recommended_target;
        self.config.file_system = report.recommended_fs;
        if !self.config.user_edited_label {
            if let Some(lbl) = report
                .volume_label
                .as_ref()
                .filter(|s| !s.trim().is_empty())
            {
                self.config.volume_label = lbl.clone();
            } else {
                self.config.volume_label = "RUFIX_WIN".to_string();
            }
        }

        let name = Path::new(&report.path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(&report.path)
            .to_string();
        self.push_log(format!(
            "Inspected {} ({}, Windows={}, ISOHybrid={}, DD-only={}).",
            name,
            format_bytes(report.size_bytes),
            report.is_windows_iso,
            report.is_isohybrid,
            report.is_dd_only
        ));
        self.iso_report = Some(report);
        self.reconcile();
        self.status_message = format!("Loaded {name}");
    }

    /// Replace every setting with one loaded from a `.rufix.json` file. The
    /// selected drive stays selected (config files never name one). Returns
    /// the image to inspect, if the file names one; attach the result with
    /// [`Self::attach_loaded_iso_report`] so the loaded layout is kept.
    pub fn apply_loaded_config(
        &mut self,
        mut cfg: rufix::options::RufusJobConfig,
        source: &Path,
    ) -> Option<PathBuf> {
        cfg.device_path = self.config.device_path.clone();
        let images = std::mem::take(&mut cfg.ventoy_images);
        self.config = cfg;
        self.iso_report = None;
        self.iso_error = None;
        self.checksums = None;
        self.silent_ack = [false; 3];
        self.ventoy_windows_images.clear();
        self.add_ventoy_images(images);
        self.reconcile();
        self.push_log(format!("Loaded settings from {}", source.display()));
        self.status_message = format!(
            "Loaded settings from {}",
            source.file_name().and_then(|n| n.to_str()).unwrap_or("file")
        );
        (self.config.boot_selection == BootSelection::DiskOrIsoImage)
            .then(|| self.config.iso_path.clone())
            .flatten()
    }

    /// Attach the inspection of a loaded config's image without replacing the
    /// loaded layout by the image's recommendations.
    pub fn attach_loaded_iso_report(&mut self, report: IsoReport) {
        self.xml_arch = report.detected_arch;
        self.checksums = report.checksums.clone();
        self.iso_report = Some(report);
        self.reconcile();
    }

    pub fn set_iso_error(&mut self, message: impl Into<String>) {
        let msg = message.into();
        self.iso_error = Some(msg.clone());
        self.status_message = "Could not inspect image.".to_string();
        self.push_log(format!("ISO inspect failed: {msg}"));
    }

    pub fn reset_volume_label(&mut self) {
        self.config.user_edited_label = false;
        self.config.volume_label = self
            .iso_report
            .as_ref()
            .and_then(|r| r.volume_label.clone())
            .or_else(|| {
                self.selected_device()
                    .and_then(|d| d.label.clone())
                    .filter(|s| !s.trim().is_empty())
            })
            .unwrap_or_else(|| "RUFIX".to_string());
        self.reconcile();
    }

    // -----------------------------------------------------------------------
    // Rufus option setters (all delegate compatibility to `rules`)
    // -----------------------------------------------------------------------

    pub fn set_boot_selection(&mut self, boot: BootSelection) {
        let switched_to_ventoy =
            boot == BootSelection::Ventoy && self.config.boot_selection != BootSelection::Ventoy;
        self.config.boot_selection = boot;
        if switched_to_ventoy {
            // Default to Ventoy's native exFAT (supports >4 GiB ISOs); users
            // can still switch to NTFS, FAT32, UDF or ext2/3/4 afterwards.
            self.config.file_system = FileSystem::Exfat;
        }
        self.reconcile();
        self.status_message = format!("Boot selection: {}", boot.display_name());
    }

    pub fn set_image_option(&mut self, option: ImageOption) {
        self.config.image_option = option;
        self.reconcile();
    }

    pub fn set_persistence_mb(&mut self, size_mb: u64) {
        let max_mb = (self.disk_size() / (1024 * 1024)).saturating_sub(256);
        self.config.image_option = ImageOption::Persistence {
            size_mb: size_mb.min(max_mb),
        };
        self.reconcile();
    }

    pub fn adjust_persistence_mb(&mut self, delta: i64) {
        let cur = self.config.image_option.persistence_mb() as i64;
        let max_mb = (self.disk_size() / (1024 * 1024))
            .saturating_sub(256)
            .max(0) as i64;
        let next = (cur + delta).clamp(0, max_mb) as u64;
        self.config.image_option = ImageOption::Persistence { size_mb: next };
        self.reconcile();
    }

    pub fn set_partition_scheme(&mut self, scheme: PartitionScheme) {
        self.config.partition_scheme = scheme;
        self.reconcile();
    }

    pub fn set_target_system(&mut self, target: TargetSystem) {
        self.config.target_system = target;
        self.reconcile();
    }

    pub fn set_file_system(&mut self, fs: FileSystem) {
        self.config.file_system = fs;
        self.reconcile();
    }

    pub fn set_cluster_size(&mut self, cs: ClusterSize) {
        self.config.cluster_size = cs;
        self.reconcile();
    }

    pub fn set_volume_label(&mut self, label: &str) {
        self.config.user_edited_label = true;
        self.config.volume_label = label.to_string();
        self.reconcile();
    }

    pub fn set_write_mode(&mut self, mode: WriteMode) {
        self.config.write_mode = mode;
        self.reconcile();
    }

    pub fn toggle_advanced_drive_panel(&mut self) {
        self.show_advanced_drive = !self.show_advanced_drive;
        if !self.show_advanced_drive && self.config.boot_selection.is_advanced() {
            self.config.boot_selection = BootSelection::DiskOrIsoImage;
            self.reconcile();
        }
    }

    pub fn toggle_advanced_format_panel(&mut self) {
        self.show_advanced_format = !self.show_advanced_format;
    }

    pub fn set_list_usb_hard_drives(&mut self, enabled: bool) {
        self.config.advanced_drive.list_usb_hard_drives = enabled;
        self.reconcile();
    }

    pub fn set_old_bios_fixes(&mut self, enabled: bool) {
        self.config.advanced_drive.add_old_bios_fixes = enabled;
        self.reconcile();
    }

    pub fn set_uefi_media_validation(&mut self, enabled: bool) {
        self.config.advanced_drive.enable_uefi_media_validation = enabled;
        self.reconcile();
    }

    pub fn set_allow_dual_uefi_bios(&mut self, enabled: bool) {
        self.config.advanced_drive.allow_dual_uefi_bios = enabled;
        self.reconcile();
    }

    pub fn set_expert_mode(&mut self, enabled: bool) {
        self.config.advanced_drive.expert_mode = enabled;
        self.reconcile();
    }

    pub fn set_uefi_ntfs_img(&mut self, path: Option<PathBuf>) {
        self.config.uefi_ntfs_img = path;
        self.reconcile();
    }

    pub fn set_drivers_dir(&mut self, path: Option<PathBuf>) {
        self.config.drivers_dir = path;
        self.reconcile();
    }

    pub fn set_quick_format(&mut self, enabled: bool) {
        self.config.advanced_format.quick_format = enabled;
    }

    pub fn set_extended_label_and_icon(&mut self, enabled: bool) {
        self.config.advanced_format.create_extended_label_and_icon = enabled;
    }

    pub fn set_check_bad_blocks(&mut self, enabled: bool) {
        self.config.advanced_format.check_bad_blocks = enabled;
    }

    pub fn set_bad_blocks_passes(&mut self, passes: BadBlocksPasses) {
        self.config.advanced_format.bad_blocks_passes = passes;
    }

    // -----------------------------------------------------------------------
    // Windows User Experience (all 12 Rufus 4.17 flags)
    // -----------------------------------------------------------------------

    pub fn set_bypass_tpm_secureboot_ram(&mut self, enabled: bool) {
        self.config.wue.bypass_tpm_secureboot_ram = enabled;
        self.reconcile();
    }

    pub fn set_bypass_online_account(&mut self, enabled: bool) {
        if enabled && self.config.wue.force_s_mode {
            // Mutually exclusive in Rufus 4.17: Force S-Mode takes precedence.
            self.status_message =
                "Online account bypass cannot be enabled while S-Mode restriction is active."
                    .to_string();
            return;
        }
        self.config.wue.bypass_online_account = enabled;
        self.reconcile();
    }

    pub fn set_create_local_account(&mut self, enabled: bool) {
        self.config.wue.create_local_account = enabled;
        self.reconcile();
    }

    pub fn set_computer_name(&mut self, name: &str) {
        self.config.wue.computer_name = (!name.is_empty()).then(|| name.to_string());
    }

    pub fn computer_name_error(&self) -> Option<String> {
        let name = self.config.wue.computer_name.as_deref()?;
        rufix::wue::validate_computer_name(name).err().map(|e| e.to_string())
    }

    pub fn set_local_username(&mut self, username: &str) {
        self.config.wue.local_username = username.to_string();
        self.reconcile();
    }

    pub fn set_duplicate_regional_options(&mut self, enabled: bool) {
        self.config.wue.duplicate_regional_options = enabled;
        self.reconcile();
    }

    /// The app edits one command per stage; a settings file may hold more.
    pub fn set_setup_command(&mut self, cmd: &str) {
        self.config.wue.setup_commands = (!cmd.is_empty()).then(|| cmd.to_string()).into_iter().collect();
    }

    pub fn set_first_logon_command(&mut self, cmd: &str) {
        self.config.wue.first_logon_commands = (!cmd.is_empty()).then(|| cmd.to_string()).into_iter().collect();
    }

    pub fn set_timezone_override(&mut self, val: &str) {
        self.config.wue.timezone_override = if val.is_empty() {
            None
        } else {
            Some(val.to_string())
        };
    }

    pub fn set_locale_override(&mut self, val: &str) {
        self.config.wue.locale_override = if val.is_empty() {
            None
        } else {
            Some(val.to_string())
        };
    }

    pub fn set_keyboard_override(&mut self, val: &str) {
        self.config.wue.keyboard_override = if val.is_empty() {
            None
        } else {
            Some(val.to_string())
        };
    }

    pub fn set_disable_data_collection(&mut self, enabled: bool) {
        self.config.wue.disable_data_collection = enabled;
        self.reconcile();
    }

    pub fn set_disable_bitlocker(&mut self, enabled: bool) {
        self.config.wue.disable_bitlocker = enabled;
        self.reconcile();
    }

    pub fn set_silent_install(&mut self, enabled: bool) {
        self.config.wue.silent_install = enabled;
        if !enabled {
            self.silent_ack = [false; 3];
        }
        self.reconcile();
    }

    pub fn adjust_silent_edition_index(&mut self, delta: i32) {
        let next = (self.config.wue.silent_edition_index as i32 + delta).clamp(1, 32);
        self.config.wue.silent_edition_index = next as u32;
    }

    pub fn toggle_silent_ack(&mut self, idx: usize) {
        if let Some(slot) = self.silent_ack.get_mut(idx) {
            *slot = !*slot;
            self.reconcile();
        }
    }

    pub fn silent_ack_complete(&self) -> bool {
        self.silent_ack.iter().all(|&b| b)
    }

    pub fn set_qol_enhancements(&mut self, enabled: bool) {
        self.config.wue.qol_enhancements = enabled;
        self.reconcile();
    }

    pub fn set_use_ms2023_bootloaders(&mut self, enabled: bool) {
        self.config.wue.use_ms2023_bootloaders = enabled;
        self.reconcile();
    }

    pub fn set_apply_skusipolicy(&mut self, enabled: bool) {
        self.config.wue.apply_skusipolicy = enabled;
        self.reconcile();
    }

    pub fn set_offline_internal_drives(&mut self, enabled: bool) {
        self.config.wue.offline_internal_drives = enabled;
        self.reconcile();
    }

    pub fn set_custom_unattend(&mut self, path: Option<PathBuf>) {
        if let Some(p) = &path {
            self.push_log(format!("Using your own answer file: {}", p.display()));
        }
        self.config.wue.custom_unattend = path;
    }

    pub fn set_force_s_mode(&mut self, enabled: bool) {
        if enabled && !self.config.advanced_drive.expert_mode {
            self.status_message =
                "Enable Expert mode under Advanced drive properties for S-Mode.".to_string();
            return;
        }
        self.config.wue.force_s_mode = enabled;
        self.reconcile();
    }

    pub fn wue_active_count(&self) -> usize {
        let w = &self.config.wue;
        [
            w.bypass_tpm_secureboot_ram,
            w.bypass_online_account,
            w.create_local_account,
            w.duplicate_regional_options,
            w.disable_data_collection,
            w.disable_bitlocker,
            w.silent_install,
            w.qol_enhancements,
            w.use_ms2023_bootloaders,
            w.apply_skusipolicy,
            w.offline_internal_drives,
            w.force_s_mode,
        ]
        .into_iter()
        .filter(|&b| b)
        .count()
    }

    pub fn username_error(&self) -> Option<String> {
        if !self.config.wue.create_local_account {
            return None;
        }
        validate_and_sanitize_username(&self.config.wue.local_username)
            .err()
            .map(|e| e.to_string())
    }

    pub fn wue_valid(&self) -> bool {
        self.username_error().is_none()
            && (!self.config.wue.silent_install || self.silent_ack_complete())
    }

    pub fn unattend_filename(&self) -> &'static str {
        if self.is_ventoy() {
            "ventoy/script/rufix-<arch>.xml"
        } else if needs_winpe_pass(&self.config.wue) {
            "autounattend.xml"
        } else {
            "unattend.xml"
        }
    }

    pub fn preview_unattend_xml(&self) -> String {
        if !self.config.wue.any_active() {
            return "<!-- No Windows User Experience options are enabled. -->".to_string();
        }
        let generated = if self.is_ventoy() {
            generate_ventoy_unattend_xml(&self.config.wue, self.xml_arch)
        } else {
            generate_unattend_xml(&self.config.wue, self.xml_arch)
        };
        match generated {
            Ok(Some(xml)) => xml,
            Ok(None) => "<!-- No Windows User Experience options are enabled. -->".to_string(),
            Err(err) => format!("<!-- Error generating XML: {err} -->"),
        }
    }

    // -----------------------------------------------------------------------
    // Preconditions, planning & Start workflow modals
    // -----------------------------------------------------------------------

    pub fn is_windows_iso(&self) -> bool {
        self.config.boot_selection == BootSelection::DiskOrIsoImage
            && self
                .iso_report
                .as_ref()
                .is_some_and(|r| r.is_windows_iso || r.has_wintogo)
    }

    pub fn show_wue_button(&self) -> bool {
        self.wue_applies() || self.config.wue.any_active()
    }

    pub fn start_block_reason(&self) -> Option<String> {
        if self.is_running {
            return Some("Operation already in progress.".to_string());
        }
        let Some(dev) = self.selected_device() else {
            return Some("Select an unprotected USB target drive.".to_string());
        };
        if dev.has_system_mount || dev.read_only {
            return Some(format!("{} is protected or read-only.", dev.path));
        }
        match self.config.boot_selection {
            BootSelection::NonBootable => {}
            BootSelection::DiskOrIsoImage => {
                if self.config.iso_path.is_none() {
                    return Some("Choose a Disk or ISO image first.".to_string());
                }
                if let Some(err) = self.capacity_error() {
                    return Some(err);
                }
            }
            BootSelection::Ventoy => {
                if let Err(e) = validate_ventoy_image_paths(&self.config.ventoy_images) {
                    return Some(e.to_string());
                }
                if self.ventoy_wue().is_some() {
                    let unsupported = ventoy_unsupported_options(&self.config.wue);
                    if !unsupported.is_empty() {
                        return Some(format!(
                            "Not available in Ventoy mode: {}. Turn it off under Windows setup.",
                            unsupported.join(", ")
                        ));
                    }
                }
                if let Some(err) = self.capacity_error() {
                    return Some(err);
                }
            }
            BootSelection::UefiNtfs => {
                if self.config.uefi_ntfs_img.is_none() {
                    return Some(
                        "UEFI:NTFS boot requires specifying a uefi-ntfs.img under Advanced drive properties."
                            .to_string(),
                    );
                }
            }
            other => {
                if let Err(e) = rufix::bios_boot::check_boot_selection_supported(other) {
                    return Some(e.to_string());
                }
                if let Some(loader) = rufix::standalone_boot::Loader::for_selection(other) {
                    if let Err(e) = rufix::standalone_boot::preflight(loader, self.config.file_system) {
                        return Some(e.to_string());
                    }
                }
            }
        }
        // Only check the Windows setup options when they will be written:
        // leftover settings must not block a job that ignores them.
        if !self.wue_applies() {
            return None;
        }
        if self.config.wue.custom_unattend.is_some() {
            if let Err(err) = generate_unattend_xml(&self.config.wue, self.xml_arch) {
                return Some(format!("Answer file: {err:#}"));
            }
        }
        if let Some(err) = self.username_error() {
            return Some(format!("WUE local account error: {err}"));
        }
        if let Some(err) = self.computer_name_error() {
            return Some(format!("Computer name: {err}"));
        }
        if self.config.wue.silent_install && !self.silent_ack_complete() {
            return Some(
                "Acknowledge all 3 silent-install Disk 0 wipe warnings in WUE Options before starting."
                    .to_string(),
            );
        }
        None
    }

    pub fn can_start(&self) -> bool {
        self.start_block_reason().is_none()
    }

    pub fn can_save_image(&self) -> bool {
        !self.is_running
            && self
                .selected_device()
                .is_some_and(|d| !d.has_system_mount && d.size_bytes > 0)
    }

    pub fn can_compute_checksums(&self) -> bool {
        self.config.iso_path.is_some()
    }

    pub fn plan_steps(&self) -> Vec<WriteStep> {
        let Some(dev) = self.selected_device().cloned() else {
            return Vec::new();
        };
        match self.config.boot_selection {
            BootSelection::DiskOrIsoImage => {
                if self.config.iso_path.is_none() {
                    return Vec::new();
                }
                let opts = write_options_from_config(&self.config, dev);
                build_write_plan(&opts, self.iso_for_rules())
            }
            BootSelection::Ventoy => {
                let opts = VentoyOptions {
                    device: dev,
                    scheme: self.config.partition_scheme,
                    filesystem: self.config.file_system,
                    label: self.config.volume_label.clone(),
                    secure_boot: self.config.ventoy_secure_boot,
                    theme: self.config.ventoy_theme,
                    images: self.config.ventoy_images.clone(),
                    wue: self.ventoy_wue(),
                    drivers_dir: self.ventoy_drivers_dir(),
                    dry_run: true,
                };
                build_ventoy_plan(&opts)
            }
            _ => {
                let opts = format_options_from_config(&self.config, dev);
                build_format_plan(&opts)
            }
        }
    }

    pub fn review_bullets(&self) -> Vec<String> {
        let mut bullets = Vec::new();
        let disk_size = self.disk_size();
        if let Some(dev) = self.selected_device() {
            bullets.push(format!(
                "Target: {} ({}) — label '{}'",
                dev.path,
                format_bytes(dev.size_bytes),
                sanitize_volume_label(&self.config.volume_label, self.config.file_system)
            ));
        } else {
            bullets.push("Target: no drive selected".to_string());
        }
        bullets.push(format!(
            "Layout: {} / {} / {} clusters ({})",
            self.config.partition_scheme.display_name(),
            self.config.target_system.display_name(),
            self.config.cluster_size.display_name(),
            self.config.file_system.display_name(disk_size)
        ));
        match self.config.boot_selection {
            BootSelection::DiskOrIsoImage => {
                if let Some(iso) = &self.config.iso_path {
                    bullets.push(format!(
                        "Source ({}): {} [{}]",
                        self.config.write_mode.display_name(),
                        iso.display(),
                        self.config.image_option.display_name()
                    ));
                }
                for line in wue_summary(&self.config.wue) {
                    bullets.push(format!("WUE: {line}"));
                }
            }
            BootSelection::Ventoy => {
                bullets.push(format!(
                    "Ventoy: latest official release (Secure Boot: {})",
                    if self.config.ventoy_secure_boot {
                        "enabled"
                    } else {
                        "disabled"
                    }
                ));
                if self.config.ventoy_images.is_empty() {
                    bullets.push("Images: none queued (Ventoy bootloader only)".to_string());
                } else {
                    bullets.push(format!(
                        "Images ({}, {} total): SHA-256 verified after copy",
                        self.config.ventoy_images.len(),
                        format_bytes(self.ventoy_images_total_bytes())
                    ));
                    for path in &self.config.ventoy_images {
                        let name = path
                            .file_name()
                            .and_then(|n| n.to_str())
                            .map(String::from)
                            .unwrap_or_else(|| path.display().to_string());
                        bullets.push(format!("  • {name}"));
                    }
                }
                if self.ventoy_wue().is_some() {
                    bullets.push(format!(
                        "Windows setup applies to: {} (boot menu default after {} s; \"Boot without auto installation template\" stays available)",
                        self.ventoy_windows_names().join(", "),
                        rufix::ventoy::AUTO_INSTALL_TIMEOUT_SECS
                    ));
                    for line in wue_summary(&self.config.wue) {
                        bullets.push(format!("WUE: {line}"));
                    }
                    for note in self.ventoy_own_answer_notes() {
                        bullets.push(format!("Note: {note}"));
                    }
                }
                if let Some(dir) = self.ventoy_drivers_dir() {
                    bullets.push(format!("Drivers: {} -> $WinPEDriver$", dir.display()));
                }
            }
            other => {
                bullets.push(format!("Boot selection: {}", other.display_name()));
            }
        }
        if self.config.advanced_format.check_bad_blocks {
            bullets.push(format!(
                "Bad blocks check: {}",
                self.config.advanced_format.bad_blocks_passes.display_name()
            ));
        }
        bullets
    }

    pub fn open_wue_modal(&mut self) {
        self.wue_origin = WueOpenOrigin::CustomizeButton;
        self.wue_modal_open = true;
    }

    pub fn cancel_wue_modal(&mut self) {
        self.wue_modal_open = false;
    }

    pub fn confirm_wue_modal(&mut self) -> bool {
        if !self.wue_valid() {
            if let Some(err) = self.username_error() {
                self.status_message = err;
            } else {
                self.status_message =
                    "Check all 3 silent-install confirmation boxes to continue.".to_string();
            }
            return false;
        }
        self.wue_modal_open = false;
        self.wue_prompted_for_current_iso = true;
        if self.wue_origin == WueOpenOrigin::StartWorkflow && self.can_start() {
            self.advance_after_wue();
        }
        true
    }

    pub fn begin_start_flow(&mut self) -> bool {
        if let Some(reason) = self.start_block_reason() {
            self.status_message = reason.clone();
            self.push_log(format!("Cannot start: {reason}"));
            return false;
        }
        if self.is_windows_iso() && !self.wue_prompted_for_current_iso {
            self.wue_origin = WueOpenOrigin::StartWorkflow;
            self.wue_modal_open = true;
            self.status_message =
                "Review Windows User Experience options before writing.".to_string();
            return true;
        }
        self.advance_after_wue();
        true
    }

    fn advance_after_wue(&mut self) {
        let isohybrid_choice = self.config.boot_selection == BootSelection::DiskOrIsoImage
            && self
                .iso_report
                .as_ref()
                .is_some_and(|r| r.is_isohybrid && !r.is_dd_only);
        if isohybrid_choice {
            self.isohybrid_modal_open = true;
        } else {
            self.confirm_modal_open = true;
        }
    }

    pub fn cancel_isohybrid_modal(&mut self) {
        self.isohybrid_modal_open = false;
    }

    pub fn confirm_isohybrid_modal(&mut self) {
        self.isohybrid_modal_open = false;
        if self.can_start() {
            self.confirm_modal_open = true;
        }
    }

    pub fn cancel_confirm(&mut self) {
        self.confirm_modal_open = false;
    }

    pub fn confirm_write(&mut self) -> bool {
        if !self.confirm_modal_open || !self.can_start() {
            return false;
        }
        self.confirm_modal_open = false;
        self.is_running = true;
        self.flash_progress = Some(0.0);
        true
    }

    pub fn update_flash_progress_from_line(&mut self, line: &str) {
        if let Some(frac) = parse_progress_line(line) {
            let current = self.flash_progress.unwrap_or(0.0);
            self.flash_progress = Some(frac.max(current).clamp(0.0, 1.0));
        }
    }

    pub fn finish_write(&mut self, message: impl Into<String>) {
        let msg = message.into();
        self.is_running = false;
        self.flash_progress = None;
        self.status_message = msg.clone();
        self.push_log(msg);
    }

    pub fn log_dry_run(&mut self) {
        self.log_open = true;
        if let Some(reason) = self.start_block_reason() {
            self.status_message = reason.clone();
            self.push_log(format!("[Dry-Run blocked] {reason}"));
            return;
        }
        let steps = self.plan_steps();
        self.push_log(format!("=== Dry-Run ({} step(s)) ===", steps.len()));
        for (i, step) in steps.iter().enumerate() {
            self.push_log(format!("  {}. {} — {}", i + 1, step.title, step.detail));
        }
        if let Some(args) = self.write_command_args("rufix") {
            self.push_log(format!("CLI equivalent: {}", args.join(" ")));
        }
        self.status_message = format!("Dry-run complete ({} steps logged).", steps.len());
    }

    // -----------------------------------------------------------------------
    // Exact CLI invocation builders (aligned with `src/main.rs`)
    // -----------------------------------------------------------------------

    pub fn write_command_args(&self, rufix_bin: &str) -> Option<Vec<String>> {
        if !self.can_start() {
            return None;
        }
        let dev = self.selected_device()?;
        let mut args = vec![rufix_bin.to_string()];

        let boot = self.config.boot_selection;
        if boot == BootSelection::Ventoy {
            args.push("ventoy".into());
            args.extend(["--device".into(), dev.path.clone()]);
            args.extend([
                "--scheme".into(),
                cli_scheme(self.config.partition_scheme).into(),
            ]);
            args.extend(["--fs".into(), cli_fs(self.config.file_system).into()]);
            args.extend([
                "--label".into(),
                sanitize_volume_label(&self.config.volume_label, self.config.file_system),
            ]);
            if !self.config.ventoy_secure_boot {
                args.push("--no-secure-boot".into());
            }
            if !self.config.ventoy_theme {
                args.push("--no-theme".into());
            }
            for img in &self.config.ventoy_images {
                args.extend(["--image".into(), img.display().to_string()]);
            }
            if self.ventoy_wue().is_some() {
                append_wue_args(&self.config, &mut args);
            }
            if let Some(dir) = self.ventoy_drivers_dir() {
                args.extend(["--drivers".into(), dir.display().to_string()]);
            }
            args.push("--yes".into());
            return Some(args);
        }
        if boot != BootSelection::DiskOrIsoImage {
            args.push("format".into());
            args.extend(["--device".into(), dev.path.clone()]);
            if rufix::standalone_boot::Loader::for_selection(boot).is_some() {
                args.extend(["--boot".into(), cli_boot(boot).into()]);
            }
            args.extend([
                "--scheme".into(),
                cli_scheme(self.config.partition_scheme).into(),
            ]);
            args.extend(["--fs".into(), cli_fs(self.config.file_system).into()]);
            args.extend([
                "--label".into(),
                sanitize_volume_label(&self.config.volume_label, self.config.file_system),
            ]);
            if let Some(cs) = cli_cluster(self.config.cluster_size) {
                args.extend(["--cluster-size".into(), cs]);
            }
            if let Some(img) = &self.config.uefi_ntfs_img {
                args.extend(["--uefi-ntfs-img".into(), img.display().to_string()]);
            }
            append_advanced_args(&self.config, &mut args);
            append_format_args(&self.config, &mut args);
            args.push("--yes".into());
            return Some(args);
        }

        let iso = self.config.iso_path.as_ref()?;
        args.push("write".into());
        args.extend(["--iso".into(), iso.display().to_string()]);
        args.extend(["--device".into(), dev.path.clone()]);
        args.extend(["--boot".into(), cli_boot(self.config.boot_selection).into()]);
        args.extend([
            "--scheme".into(),
            cli_scheme(self.config.partition_scheme).into(),
        ]);
        args.extend([
            "--target".into(),
            cli_target(self.config.target_system).into(),
        ]);
        args.extend(["--fs".into(), cli_fs(self.config.file_system).into()]);
        if let Some(cs) = cli_cluster(self.config.cluster_size) {
            args.extend(["--cluster-size".into(), cs]);
        }
        args.extend([
            "--label".into(),
            sanitize_volume_label(&self.config.volume_label, self.config.file_system),
        ]);
        match self.config.image_option {
            ImageOption::StandardWindowsInstallation => {
                args.extend(["--image-option".into(), "standard".into()]);
            }
            ImageOption::WindowsToGo => {
                args.extend(["--image-option".into(), "w2-g".into()]);
            }
            ImageOption::Persistence { size_mb } => {
                args.extend(["--image-option".into(), "persistence".into()]);
                args.extend(["--persistence-mb".into(), size_mb.to_string()]);
            }
        }
        args.extend([
            "--write-mode".into(),
            cli_write_mode(self.config.write_mode).into(),
        ]);
        if let Some(img) = &self.config.uefi_ntfs_img {
            args.extend(["--uefi-ntfs-img".into(), img.display().to_string()]);
        }
        if let Some(dir) = &self.config.drivers_dir {
            args.extend(["--drivers".into(), dir.display().to_string()]);
        }
        append_wue_args(&self.config, &mut args);
        append_advanced_args(&self.config, &mut args);
        append_format_args(&self.config, &mut args);
        if self.config.wue.silent_install && self.config.confirm_silent_wipe {
            args.push("--confirm-silent-wipe".into());
        }
        args.push("--yes".into());
        Some(args)
    }

    pub fn save_image_command_args(&self, rufix_bin: &str, output: &Path) -> Option<Vec<String>> {
        if !self.can_save_image() {
            return None;
        }
        let dev = self.selected_device()?;
        Some(vec![
            rufix_bin.to_string(),
            "save-image".into(),
            "--device".into(),
            dev.path.clone(),
            "--output".into(),
            output.display().to_string(),
        ])
    }
}

/// Parse a `[ 42%] ...` or `[100%] ...` progress line emitted by the `rufix`
/// CLI into a `0.0..=1.0` fraction.
pub fn parse_progress_line(line: &str) -> Option<f32> {
    let trimmed = line.trim_start();
    let rest = trimmed.strip_prefix('[')?;
    let end = rest.find(']')?;
    let inner = rest[..end].trim();
    let num_str = inner.strip_suffix('%')?.trim();
    let pct: f32 = num_str.parse().ok()?;
    if pct.is_finite() {
        Some((pct / 100.0).clamp(0.0, 1.0))
    } else {
        None
    }
}

fn cli_boot(b: BootSelection) -> &'static str {
    match b {
        BootSelection::NonBootable => "non-bootable",
        BootSelection::DiskOrIsoImage => "disk-or-iso-image",
        BootSelection::MsDos => "ms-dos",
        BootSelection::FreeDos => "free-dos",
        BootSelection::Syslinux4 => "syslinux4",
        BootSelection::Syslinux6 => "syslinux6",
        BootSelection::ReactOs => "react-os",
        BootSelection::Grub2 => "grub2",
        BootSelection::Grub4Dos => "grub4-dos",
        BootSelection::UefiNtfs => "uefi-ntfs",
        BootSelection::Ventoy => "ventoy",
    }
}

fn cli_scheme(s: PartitionScheme) -> &'static str {
    match s {
        PartitionScheme::Gpt => "gpt",
        PartitionScheme::Mbr => "mbr",
        PartitionScheme::SuperFloppyDisk => "sfd",
    }
}

fn cli_target(t: TargetSystem) -> &'static str {
    match t {
        TargetSystem::BiosOrUefiCsm => "bios-or-uefi-csm",
        TargetSystem::UefiNonCsm => "uefi-non-csm",
        TargetSystem::BiosOrUefi => "bios-or-uefi",
    }
}

fn cli_fs(f: FileSystem) -> &'static str {
    match f {
        FileSystem::Fat16 => "fat16",
        FileSystem::Fat32 => "fat32",
        FileSystem::Ntfs => "ntfs",
        FileSystem::Udf => "udf",
        FileSystem::Exfat => "exfat",
        FileSystem::Ext2 => "ext2",
        FileSystem::Ext3 => "ext3",
        FileSystem::Ext4 => "ext4",
    }
}

fn cli_cluster(c: ClusterSize) -> Option<String> {
    match c {
        ClusterSize::Default => None,
        ClusterSize::Bytes(b) => Some(b.to_string()),
    }
}

fn cli_write_mode(m: WriteMode) -> &'static str {
    match m {
        WriteMode::IsoImage => "iso",
        WriteMode::DdImage => "dd",
    }
}

fn cli_passes(p: BadBlocksPasses) -> &'static str {
    match p {
        BadBlocksPasses::OnePass => "one",
        BadBlocksPasses::TwoPasses => "two",
        BadBlocksPasses::FourPassesSlc => "four-slc",
        BadBlocksPasses::FourPassesMlc => "four-mlc",
        BadBlocksPasses::FourPassesTlc => "four-tlc",
    }
}

fn append_advanced_args(cfg: &RufusJobConfig, args: &mut Vec<String>) {
    let a = &cfg.advanced_drive;
    if a.list_usb_hard_drives {
        args.push("--list-usb-hard-drives".into());
    }
    if a.add_old_bios_fixes {
        args.push("--old-bios-fixes".into());
    }
    if a.enable_uefi_media_validation {
        args.push("--uefi-media-validation".into());
    }
    if a.allow_dual_uefi_bios {
        args.push("--dual-uefi-bios".into());
    }
    if a.expert_mode {
        args.push("--expert-mode".into());
    }
}

fn append_format_args(cfg: &RufusJobConfig, args: &mut Vec<String>) {
    let f = &cfg.advanced_format;
    if f.check_bad_blocks {
        args.push("--check-bad-blocks".into());
        args.extend([
            "--bad-blocks-passes".into(),
            cli_passes(f.bad_blocks_passes).into(),
        ]);
    }
    if !f.quick_format {
        args.push("--no-quick-format".into());
    }
    if !f.create_extended_label_and_icon {
        args.push("--no-extended-label".into());
    }
}

/// A new-issue link with the bug form's fields filled in. The log is left out:
/// it is long and can name drives and files, so the user pastes it.
pub fn bug_report_url(version: &str, system: &str) -> String {
    fn encode(value: &str) -> String {
        value
            .bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
                _ => format!("%{b:02X}"),
            })
            .collect()
    }
    format!(
        "https://github.com/LarpEnterprises/rufix/issues/new?template=bug.yml&version={}&distro={}&interface={}",
        encode(version),
        encode(system),
        encode("Desktop app"),
    )
}

/// "Fedora Linux 43, GNOME, wayland", from whatever the system reports.
pub fn system_summary(os_release: &str, desktop: Option<&str>, session: Option<&str>) -> String {
    let name = os_release
        .lines()
        .find_map(|l| l.strip_prefix("PRETTY_NAME="))
        .map(|v| v.trim_matches('"'))
        .unwrap_or("Linux");
    [Some(name), desktop, session]
        .into_iter()
        .flatten()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(", ")
}

fn append_wue_args(cfg: &RufusJobConfig, args: &mut Vec<String>) {
    let w = &cfg.wue;
    if let Some(path) = &w.custom_unattend {
        args.extend(["--unattend-file".into(), path.display().to_string()]);
    }
    if let Some(name) = w.computer_name.as_deref().filter(|n| !n.trim().is_empty()) {
        args.extend(["--computer-name".into(), name.trim().to_string()]);
    }
    for cmd in &w.setup_commands {
        args.extend(["--setup-command".into(), cmd.clone()]);
    }
    for cmd in &w.first_logon_commands {
        args.extend(["--first-logon-command".into(), cmd.clone()]);
    }
    if w.bypass_tpm_secureboot_ram {
        args.push("--bypass-tpm-secureboot-ram".into());
    }
    if w.bypass_online_account {
        args.push("--bypass-online-account".into());
    }
    if w.create_local_account {
        args.push("--create-local-account".into());
        if !w.local_username.trim().is_empty() {
            args.extend(["--username".into(), w.local_username.trim().to_string()]);
        }
    }
    if w.duplicate_regional_options {
        args.push("--duplicate-regional-options".into());
    }
    if let Some(tz) = w
        .timezone_override
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        args.extend(["--timezone".into(), tz.to_string()]);
    }
    if let Some(loc) = w
        .locale_override
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        args.extend(["--locale".into(), loc.to_string()]);
    }
    if let Some(kbd) = w
        .keyboard_override
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        args.extend(["--keyboard".into(), kbd.to_string()]);
    }
    if w.disable_data_collection {
        args.push("--disable-data-collection".into());
    }
    if w.disable_bitlocker {
        args.push("--disable-bitlocker".into());
    }
    if w.silent_install {
        args.push("--silent-install".into());
        args.extend(["--edition-index".into(), w.silent_edition_index.to_string()]);
    }
    if w.qol_enhancements {
        args.push("--qol-enhancements".into());
    }
    if w.use_ms2023_bootloaders {
        args.push("--use-ms2023-bootloaders".into());
    }
    if w.apply_skusipolicy {
        args.push("--apply-skusipolicy".into());
    }
    if w.offline_internal_drives {
        args.push("--offline-internal-drives".into());
    }
    if w.force_s_mode {
        args.push("--force-s-mode".into());
    }
}

/// An operating system the download modal offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OsChoice {
    Windows(Release),
    /// A `rufix::distros` id.
    Linux(&'static str),
}

impl OsChoice {
    pub fn name(&self) -> String {
        match self {
            OsChoice::Windows(Release::Win11) => "Windows 11".into(),
            OsChoice::Windows(Release::Win10) => "Windows 10 22H2".into(),
            OsChoice::Linux(id) => rufix::distros::find(id).map_or_else(|| id.to_string(), |d| d.name.to_string()),
        }
    }
}

/// One queued download.
#[derive(Debug, Clone)]
pub enum DownloadJob {
    Windows(DownloadRequest),
    Linux { distro: &'static str, edition: &'static str, out_dir: PathBuf },
}

impl DownloadJob {
    pub fn label(&self) -> String {
        match self {
            DownloadJob::Windows(r) => format!(
                "Windows {} {} ({})",
                r.release.number(),
                r.arch.as_str(),
                r.language.as_deref().unwrap_or("English")
            ),
            DownloadJob::Linux { distro, edition, .. } => {
                let d = rufix::distros::find(distro);
                let name = d.map_or(*distro, |d| d.name);
                let ed = d
                    .and_then(|d| d.editions.iter().find(|e| e.id == *edition))
                    .map_or(*edition, |e| e.name);
                if d.is_some_and(|d| d.editions.len() > 1) {
                    format!("{name} {ed}")
                } else {
                    name.to_string()
                }
            }
        }
    }
}

/// State of the "Download ISO" modal.
#[derive(Debug, Clone)]
pub struct DownloadUi {
    pub modal_open: bool,
    /// Opened from the Ventoy image list: several OSes can be ticked and
    /// finished files are added to the Ventoy images.
    pub multi: bool,
    /// The OS whose options are shown. Nothing is fetched until one is picked.
    pub focused: Option<OsChoice>,
    /// Ticked OSes in multi mode, in the order they were ticked.
    pub picked: Vec<OsChoice>,
    /// Chosen edition per distro (absent: the distro's first edition).
    pub linux_editions: Vec<(&'static str, &'static str)>,
    pub release: Release,
    pub arch: DlArch,
    /// Languages for the current release/arch, once fetched.
    pub languages: Vec<Sku>,
    pub languages_loading: bool,
    /// Bumped on every release/arch change so stale language lists are dropped.
    pub languages_generation: u64,
    /// Selected `Sku::language`.
    pub language: Option<String>,
    pub out_dir: PathBuf,
    pub running: bool,
    /// Started for the Ventoy image list (fixed when the queue starts).
    pub for_ventoy: bool,
    pub fraction: f32,
    pub detail: String,
    pub error: Option<String>,
    pub cancel: Option<Arc<AtomicBool>>,
}

impl Default for DownloadUi {
    fn default() -> Self {
        let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let downloads = home.join("Downloads");
        Self {
            modal_open: false,
            multi: false,
            focused: None,
            picked: Vec::new(),
            linux_editions: Vec::new(),
            release: Release::Win11,
            arch: DlArch::X64,
            languages: Vec::new(),
            languages_loading: false,
            languages_generation: 0,
            language: None,
            out_dir: if downloads.is_dir() { downloads } else { home },
            running: false,
            for_ventoy: false,
            fraction: 0.0,
            detail: String::new(),
            error: None,
            cancel: None,
        }
    }
}

impl DownloadUi {
    /// Every OS in display order: Windows first, then the Linux catalog.
    pub fn all_choices() -> Vec<OsChoice> {
        let mut out = vec![OsChoice::Windows(Release::Win11), OsChoice::Windows(Release::Win10)];
        out.extend(rufix::distros::catalog().iter().map(|d| OsChoice::Linux(d.id)));
        out
    }

    pub fn open(&mut self, multi: bool) {
        self.modal_open = true;
        if !self.running {
            self.multi = multi;
            if multi != self.for_ventoy || !multi {
                self.picked.clear();
            }
            self.error = None;
        }
    }

    /// Show `choice`'s options. In multi mode this also ticks or unticks it.
    /// Returns true when a Windows language list should be fetched.
    pub fn focus(&mut self, choice: OsChoice) -> bool {
        if self.multi {
            if let Some(i) = self.picked.iter().position(|c| *c == choice) {
                if self.focused == Some(choice) {
                    self.picked.remove(i);
                }
            } else {
                self.picked.push(choice);
            }
        }
        self.focused = Some(choice);
        self.error = None;
        if let OsChoice::Windows(release) = choice {
            self.set_release(release);
            return true;
        }
        false
    }

    pub fn is_picked(&self, choice: OsChoice) -> bool {
        if self.multi {
            self.picked.contains(&choice)
        } else {
            self.focused == Some(choice)
        }
    }

    pub fn edition_for(&self, distro: &str) -> &'static str {
        self.linux_editions
            .iter()
            .find(|(d, _)| *d == distro)
            .map(|(_, e)| *e)
            .or_else(|| rufix::distros::find(distro).map(|d| d.editions[0].id))
            .unwrap_or("")
    }

    pub fn set_edition(&mut self, distro: &'static str, edition: &'static str) {
        self.linux_editions.retain(|(d, _)| *d != distro);
        self.linux_editions.push((distro, edition));
    }

    /// Windows 10 has no Arm64 ISO, so picking 10 forces x64.
    pub fn set_release(&mut self, release: Release) {
        if self.release != release {
            self.release = release;
            if release == Release::Win10 {
                self.arch = DlArch::X64;
            }
            self.reset_languages();
        }
    }

    pub fn set_arch(&mut self, arch: DlArch) {
        if self.arch != arch && !(self.release == Release::Win10 && arch == DlArch::Arm64) {
            self.arch = arch;
            self.reset_languages();
        }
    }

    fn reset_languages(&mut self) {
        self.languages.clear();
        self.languages_loading = false;
        self.languages_generation += 1;
        self.error = None;
    }

    /// Store a fetched language list, keeping the selection when it still
    /// exists and otherwise preferring US English.
    pub fn set_languages(&mut self, skus: Vec<Sku>) {
        self.languages_loading = false;
        let keep = self
            .language
            .as_ref()
            .is_some_and(|l| skus.iter().any(|s| &s.language == l));
        if !keep {
            self.language = skus
                .iter()
                .find(|s| s.language == "English")
                .or_else(|| skus.first())
                .map(|s| s.language.clone());
        }
        self.languages = skus;
    }

    /// The OSes that would be downloaded.
    pub fn selection(&self) -> Vec<OsChoice> {
        if self.multi {
            self.picked.clone()
        } else {
            self.focused.into_iter().collect()
        }
    }

    pub fn jobs(&self) -> Vec<DownloadJob> {
        self.selection()
            .into_iter()
            .filter_map(|choice| match choice {
                OsChoice::Windows(release) => Some(DownloadJob::Windows(DownloadRequest {
                    release,
                    // Windows 10 has no Arm64 ISO.
                    arch: if release == Release::Win10 { DlArch::X64 } else { self.arch },
                    language: Some(self.language.clone()?),
                    out_dir: self.out_dir.clone(),
                    url: None,
                })),
                OsChoice::Linux(distro) => Some(DownloadJob::Linux {
                    distro,
                    edition: self.edition_for(distro),
                    out_dir: self.out_dir.clone(),
                }),
            })
            .collect()
    }

    pub fn can_start(&self) -> bool {
        let selection = self.selection();
        let needs_language = selection.iter().any(|c| matches!(c, OsChoice::Windows(_)));
        !self.running
            && !selection.is_empty()
            && !(needs_language && (self.languages_loading || self.language.is_none()))
            && self.jobs().len() == selection.len()
    }

    pub fn start(&mut self) -> Arc<AtomicBool> {
        let cancel = Arc::new(AtomicBool::new(false));
        self.running = true;
        self.for_ventoy = self.multi;
        self.fraction = 0.0;
        self.detail = "Starting…".to_string();
        self.error = None;
        self.cancel = Some(cancel.clone());
        cancel
    }

    pub fn request_cancel(&mut self) {
        if let Some(cancel) = &self.cancel {
            cancel.store(true, Ordering::Relaxed);
            self.detail = "Cancelling…".to_string();
        }
    }

    /// The whole queue ended. Any error keeps the modal open.
    pub fn finish(&mut self, error: Option<String>) {
        self.running = false;
        self.cancel = None;
        self.error = error;
        if self.error.is_none() {
            self.fraction = 1.0;
            self.modal_open = false;
            self.picked.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usb_dev(path: &str, size_gib: u64) -> BlockDevice {
        BlockDevice {
            name: path.trim_start_matches("/dev/").into(),
            path: path.into(),
            size_bytes: size_gib * GIB,
            model: "Flash Disk".into(),
            vendor: "Verbatim".into(),
            transport: "usb".into(),
            removable: true,
            is_usb: true,
            sector_size: 512,
            label: Some("USB_KEY".into()),
            read_only: false,
            has_system_mount: false,
            partitions: Vec::new(),
        }
    }

    fn windows_iso(isohybrid: bool, has_4gb_file: bool) -> IsoReport {
        IsoReport {
            path: "/tmp/Win11_24H2.iso".into(),
            size_bytes: 5 * GIB,
            is_isohybrid: isohybrid,
            is_dd_only: false,
            is_windows_iso: true,
            has_efi_boot: true,
            has_bios_boot: false,
            has_panther_unattend: false,
            has_root_autounattend: false,
            has_wintogo: true,
            has_persistence: false,
            uses_casper: false,
            detected_arch: Architecture::Amd64,
            volume_label: Some("CCCOMA_X64FRE_EN-US_DV9".into()),
            install_image_path: Some("sources/install.wim".into()),
            install_image_size: Some(if has_4gb_file {
                4_700_000_000
            } else {
                3_500_000_000
            }),
            has_4gb_file,
            largest_file_path: Some("sources/install.wim".into()),
            largest_file_size: if has_4gb_file {
                4_700_000_000
            } else {
                3_500_000_000
            },
            recommended_scheme: PartitionScheme::Gpt,
            recommended_target: TargetSystem::UefiNonCsm,
            recommended_fs: if has_4gb_file {
                FileSystem::Ntfs
            } else {
                FileSystem::Fat32
            },
            needs_uefi_ntfs: has_4gb_file,
            checksums: None,
        }
    }

    #[test]
    fn no_wue_options_active_by_default() {
        let state = GuiState::new();
        assert_eq!(state.wue_active_count(), 0);
        assert!(state
            .preview_unattend_xml()
            .contains("No Windows User Experience"));
    }

    #[test]
    fn refresh_devices_selects_safe_usb_and_skips_protected() {
        let mut state = GuiState::new();
        let mut sys = usb_dev("/dev/nvme0n1", 512);
        sys.has_system_mount = true;
        sys.is_usb = false;
        sys.removable = false;
        sys.transport = "nvme".into();

        state.refresh_devices(vec![sys, usb_dev("/dev/sda", 16)]);
        assert_eq!(state.config.device_path, "/dev/sda");
        state.select_device("/dev/nvme0n1");
        assert_eq!(state.config.device_path, "/dev/sda");
    }

    #[test]
    fn wue_workflow_opens_before_isohybrid_and_confirm() {
        let mut state = GuiState::new();
        state.refresh_devices(vec![usb_dev("/dev/sda", 16)]);
        state.apply_iso_report(windows_iso(true, true));

        assert!(state.begin_start_flow());
        assert!(state.wue_modal_open);
        assert!(!state.isohybrid_modal_open);
        assert!(!state.confirm_modal_open);

        assert!(state.confirm_wue_modal());
        assert!(!state.wue_modal_open);
        assert!(state.isohybrid_modal_open);
        assert!(!state.confirm_modal_open);

        state.confirm_isohybrid_modal();
        assert!(!state.isohybrid_modal_open);
        assert!(state.confirm_modal_open);
        assert!(state.confirm_write());
        assert!(state.is_running);
    }

    #[test]
    fn silent_install_requires_three_acknowledgements() {
        let mut state = GuiState::new();
        state.refresh_devices(vec![usb_dev("/dev/sda", 16)]);
        state.apply_iso_report(windows_iso(false, false));

        state.open_wue_modal();
        state.set_silent_install(true);
        assert!(!state.wue_valid());
        assert!(!state.can_start());
        assert!(!state.confirm_wue_modal());

        state.toggle_silent_ack(0);
        state.toggle_silent_ack(1);
        assert!(!state.wue_valid());
        state.toggle_silent_ack(2);
        assert!(state.wue_valid());
        assert!(state.can_start());
        assert!(state.confirm_wue_modal());

        let args = state.write_command_args("/usr/bin/rufix").unwrap();
        assert!(args.contains(&"--silent-install".to_string()));
        assert!(args.contains(&"--confirm-silent-wipe".to_string()));
    }

    #[test]
    fn s_mode_requires_expert_mode_and_excludes_bypass_nro() {
        let mut state = GuiState::new();
        state.set_bypass_online_account(true);
        assert!(state.config.wue.bypass_online_account);

        state.set_force_s_mode(true);
        assert!(!state.config.wue.force_s_mode);

        state.set_expert_mode(true);
        state.set_force_s_mode(true);
        assert!(state.config.wue.force_s_mode);
        assert!(!state.config.wue.bypass_online_account);

        state.set_bypass_online_account(true);
        assert!(!state.config.wue.bypass_online_account);
    }

    #[test]
    fn format_mode_generates_format_cli_with_super_floppy() {
        let mut state = GuiState::new();
        state.refresh_devices(vec![usb_dev("/dev/sda", 16)]);
        state.set_boot_selection(BootSelection::NonBootable);
        state.set_partition_scheme(PartitionScheme::SuperFloppyDisk);
        state.set_file_system(FileSystem::Fat32);
        state.set_quick_format(false);
        state.set_check_bad_blocks(true);
        state.set_bad_blocks_passes(BadBlocksPasses::TwoPasses);

        let args = state.write_command_args("rufix").unwrap();
        assert_eq!(args[0], "rufix");
        assert_eq!(args[1], "format");
        assert!(args.windows(2).any(|w| w == ["--scheme", "sfd"]));
        assert!(args.contains(&"--no-quick-format".to_string()));
        assert!(args.windows(2).any(|w| w == ["--bad-blocks-passes", "two"]));
    }

    #[test]
    fn standalone_boot_selections_use_the_format_path() {
        let mut state = GuiState::new();
        state.refresh_devices(vec![usb_dev("/dev/sda", 16)]);
        state.show_advanced_drive = true;
        state.set_boot_selection(BootSelection::FreeDos);
        assert_eq!(state.config.partition_scheme, PartitionScheme::Mbr);
        assert!(state.plan_steps().iter().any(|s| s.title == "Install FreeDOS boot loader"));
        match state.write_command_args("rufix") {
            Some(args) => {
                assert_eq!(args[1], "format");
                assert!(args.windows(2).any(|w| w == ["--boot", "free-dos"]));
            }
            // Machines without ms-sys can't make FreeDOS drives; Start says why.
            None => assert!(state.start_block_reason().unwrap().contains("FreeDOS boot needs")),
        }
        state.set_boot_selection(BootSelection::MsDos);
        assert!(state.start_block_reason().unwrap().contains("MS-DOS"));
        assert!(state.write_command_args("rufix").is_none());
    }

    #[test]
    fn bug_report_link_is_prefilled_and_log_hides_home() {
        let system = system_summary("NAME=x\nPRETTY_NAME=\"Fedora Linux 43\"\n", Some("GNOME"), None);
        assert_eq!(system, "Fedora Linux 43, GNOME");
        let url = bug_report_url("1.0.0", &system);
        assert!(url.contains("template=bug.yml&version=1.0.0&distro=Fedora%20Linux%2043%2C%20GNOME"), "{url}");

        let mut state = GuiState::new();
        state.logs = vec!["Saved /home/me/a.iso".into(), "done".into()];
        assert_eq!(state.log_text(Some("/home/me")), "Saved ~/a.iso\ndone");
    }

    #[test]
    fn computer_name_is_checked_and_passed_to_the_cli() {
        let mut state = GuiState::new();
        state.refresh_devices(vec![usb_dev("/dev/sda", 32)]);
        state.apply_iso_report(windows_iso(false, true));
        state.set_computer_name("WORK-PC");
        assert!(state.can_start(), "{:?}", state.start_block_reason());
        let args = state.write_command_args("rufix").unwrap();
        assert!(args.windows(2).any(|w| w == ["--computer-name", "WORK-PC"]));
        state.set_computer_name("work pc");
        assert!(state.start_block_reason().unwrap().starts_with("Computer name"));
        state.set_computer_name("");
        assert_eq!(state.config.wue.computer_name, None);
    }

    #[test]
    fn custom_answer_file_is_passed_and_cannot_mix_with_builtin_options() {
        let dir = std::env::temp_dir().join(format!("rufix-gui-custom-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let xml = dir.join("autounattend.xml");
        std::fs::write(
            &xml,
            "<unattend xmlns=\"urn:schemas-microsoft-com:unattend\"><settings pass=\"windowsPE\"/></unattend>",
        )
        .unwrap();
        let mut state = GuiState::new();
        state.refresh_devices(vec![usb_dev("/dev/sda", 32)]);
        state.apply_iso_report(windows_iso(false, true));
        state.set_custom_unattend(Some(xml.clone()));
        assert!(state.can_start(), "{:?}", state.start_block_reason());
        assert_eq!(state.unattend_filename(), "autounattend.xml");
        let args = state.write_command_args("rufix").unwrap();
        assert!(args.windows(2).any(|w| w[0] == "--unattend-file" && w[1] == xml.display().to_string()));

        state.set_create_local_account(true);
        state.set_local_username("user");
        let reason = state.start_block_reason().unwrap();
        assert!(reason.contains("replaces the built-in"), "{reason}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_mode_preserves_explicit_wue_flags_and_drivers() {
        let mut state = GuiState::new();
        state.refresh_devices(vec![usb_dev("/dev/sda", 32)]);
        state.apply_iso_report(windows_iso(false, true));
        state.set_bypass_tpm_secureboot_ram(true);
        state.set_create_local_account(true);
        state.set_local_username("Admin");
        assert!(state.can_start());

        // Reserved account name blocks Start.
        state.set_local_username("Administrator");
        assert!(!state.can_start());
        assert!(state.username_error().is_some());

        state.set_local_username("Valerio");
        state.set_drivers_dir(Some(PathBuf::from("/tmp/drivers")));
        let args = state.write_command_args("rufix").unwrap();
        assert_eq!(args[1], "write");
        assert!(args.contains(&"--bypass-tpm-secureboot-ram".to_string()));
        assert!(args.windows(2).any(|w| w == ["--username", "Valerio"]));
        assert!(args.windows(2).any(|w| w == ["--drivers", "/tmp/drivers"]));
    }

    #[test]
    fn save_image_cli_args_target_device() {
        let mut state = GuiState::new();
        state.refresh_devices(vec![usb_dev("/dev/sda", 8)]);
        let args = state
            .save_image_command_args("/tmp/rufix", Path::new("/tmp/backup.img"))
            .unwrap();
        assert_eq!(
            args,
            [
                "/tmp/rufix",
                "save-image",
                "--device",
                "/dev/sda",
                "--output",
                "/tmp/backup.img"
            ]
        );
    }

    fn sku(language: &str) -> Sku {
        Sku {
            id: format!("id-{language}"),
            language: language.into(),
            localized_language: language.into(),
            product_display_name: "Windows 11 Client - Build 26300.9457".into(),
        }
    }

    #[test]
    fn download_ui_waits_for_an_os_and_prefers_english() {
        let mut dl = DownloadUi::default();
        dl.open(false);
        assert!(dl.focused.is_none() && !dl.can_start(), "nothing is picked or fetched on open");
        assert!(dl.focus(OsChoice::Windows(Release::Win11)), "picking Windows asks for languages");
        dl.set_languages(vec![sku("Arabic"), sku("English"), sku("German")]);
        assert_eq!(dl.language.as_deref(), Some("English"));
        assert!(dl.can_start());
        dl.language = Some("German".into());
        dl.set_arch(DlArch::Arm64);
        assert!(dl.languages.is_empty());
        dl.set_languages(vec![sku("German"), sku("English")]);
        assert_eq!(dl.language.as_deref(), Some("German"));

        let generation = dl.languages_generation;
        dl.focus(OsChoice::Windows(Release::Win10));
        assert_eq!(dl.arch, DlArch::X64, "Windows 10 has no Arm64 ISO");
        assert!(dl.languages_generation > generation);
        dl.set_arch(DlArch::Arm64);
        assert_eq!(dl.arch, DlArch::X64);

        // A Linux pick needs no language list and replaces the Windows pick.
        assert!(!dl.focus(OsChoice::Linux("debian")));
        assert_eq!(dl.selection(), vec![OsChoice::Linux("debian")]);
        dl.set_edition("debian", "kde");
        match &dl.jobs()[0] {
            DownloadJob::Linux { distro, edition, .. } => assert_eq!((*distro, *edition), ("debian", "kde")),
            other => panic!("unexpected {other:?}"),
        }
        assert_eq!(dl.jobs()[0].label(), "Debian Live KDE Plasma");
    }

    #[test]
    fn download_ui_multi_select_for_ventoy() {
        let mut dl = DownloadUi::default();
        dl.open(true);
        dl.focus(OsChoice::Linux("fedora"));
        dl.focus(OsChoice::Linux("arch"));
        dl.focus(OsChoice::Windows(Release::Win10));
        assert_eq!(dl.selection().len(), 3);
        assert!(!dl.can_start(), "Windows needs a language first");
        dl.set_languages(vec![sku("English")]);
        assert!(dl.can_start());
        // Clicking the focused entry again unticks it; clicking another only focuses it first.
        dl.focus(OsChoice::Windows(Release::Win10));
        assert!(!dl.is_picked(OsChoice::Windows(Release::Win10)));
        dl.focus(OsChoice::Linux("arch"));
        assert!(dl.is_picked(OsChoice::Linux("arch")));
        assert_eq!(dl.jobs().len(), 2);
        dl.start();
        assert!(dl.for_ventoy);
        dl.finish(None);
        assert!(!dl.modal_open && dl.picked.is_empty());
    }

    #[test]
    fn download_ui_start_cancel_finish() {
        let mut dl = DownloadUi::default();
        dl.open(false);
        dl.focus(OsChoice::Windows(Release::Win11));
        dl.set_languages(vec![sku("English")]);
        let flag = dl.start();
        assert!(dl.running && !dl.can_start());
        dl.request_cancel();
        assert!(flag.load(Ordering::Relaxed));
        dl.finish(Some("download cancelled".into()));
        assert!(!dl.running && dl.modal_open && dl.error.is_some());
        dl.start();
        dl.finish(None);
        assert!(!dl.modal_open);
        match &dl.jobs()[0] {
            DownloadJob::Windows(r) => assert_eq!(r.language.as_deref(), Some("English")),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn hotplug_detects_usb_insert_remove_and_ignores_noop() {
        let mut state = GuiState::new();
        assert!(!state.refresh_devices_hotplug(Vec::new()));

        let stick = usb_dev("/dev/sdb", 16);
        assert!(state.refresh_devices_hotplug(vec![stick.clone()]));
        assert_eq!(state.config.device_path, "/dev/sdb");

        // Identical list is a silent no-op.
        let log_len = state.logs.len();
        assert!(!state.refresh_devices_hotplug(vec![stick]));
        assert_eq!(state.logs.len(), log_len);

        // Removing the USB stick clears selection immediately.
        assert!(state.refresh_devices_hotplug(Vec::new()));
        assert!(state.config.device_path.is_empty());
        assert!(state.devices.is_empty());
    }

    #[test]
    fn oversize_image_is_blocked_on_small_usb() {
        let mut state = GuiState::new();
        state.refresh_devices(vec![usb_dev("/dev/sdb", 4)]);
        let mut big_iso = windows_iso(true, false);
        big_iso.size_bytes = 14 * GIB;
        state.apply_iso_report(big_iso);

        assert!(!state.can_start());
        let reason = state.start_block_reason().unwrap();
        assert!(reason.contains("too large"), "unexpected reason: {reason}");

        // Switching to a 32 GiB stick unblocks it.
        state.refresh_devices(vec![usb_dev("/dev/sdb", 32)]);
        assert!(state.can_start());
    }

    #[test]
    fn ventoy_mode_filters_formats_enforces_capacity_and_builds_cli() {
        let dir = std::env::temp_dir().join(format!("rufix-gui-vtest-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let iso = dir.join("ubuntu.iso");
        let bad = dir.join("notes.txt");
        std::fs::write(&iso, vec![0u8; 4096]).unwrap();
        std::fs::write(&bad, b"not an iso").unwrap();

        let mut state = GuiState::new();
        state.refresh_devices(vec![usb_dev("/dev/sdb", 32)]);
        state.show_advanced_drive = true;
        state.set_boot_selection(BootSelection::Ventoy);

        assert!(state.is_ventoy());
        assert_eq!(state.config.file_system, FileSystem::Exfat);
        assert_eq!(state.config.target_system, TargetSystem::BiosOrUefi);
        assert_eq!(state.config.volume_label, "Ventoy");
        state.set_boot_selection(BootSelection::DiskOrIsoImage);
        assert_eq!(state.config.volume_label, "USB_KEY");
        state.set_boot_selection(BootSelection::Ventoy);
        assert_eq!(state.config.volume_label, "Ventoy");

        state.add_ventoy_images(vec![iso.clone(), bad]);
        assert_eq!(state.config.ventoy_images, vec![iso.clone()]);
        assert!(state.ventoy_image_error.is_some());
        assert!(state.can_start());

        let args = state.write_command_args("rufix").unwrap();
        assert_eq!(args[1], "ventoy");
        assert!(args.windows(2).any(|w| w == ["--device", "/dev/sdb"]));
        assert!(args.windows(2).any(|w| w == ["--fs", "exfat"]));
        assert!(args
            .windows(2)
            .any(|w| w[0] == "--image" && w[1] == iso.display().to_string()));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn loading_a_config_keeps_the_selected_drive() {
        let mut state = GuiState::new();
        state.refresh_devices(vec![usb_dev("/dev/sdb", 32)]);
        let selected = state.config.device_path.clone();
        assert!(!selected.is_empty());
        let mut cfg = rufix::options::RufusJobConfig {
            device_path: "/dev/sda".into(),
            boot_selection: BootSelection::Ventoy,
            volume_label: "FROMFILE".into(),
            ..Default::default()
        };
        cfg.wue.create_local_account = true;
        cfg.wue.local_username = "user".into();
        state.silent_ack = [true; 3];
        let to_inspect = state.apply_loaded_config(cfg, Path::new("/tmp/job.rufix.json"));
        assert_eq!(to_inspect, None);
        assert_eq!(state.config.device_path, selected);
        assert!(state.is_ventoy());
        assert!(state.config.wue.create_local_account);
        assert_eq!(state.silent_ack, [false; 3]);
    }

    fn ventoy_state_with_iso(tag: &str, windows: bool) -> (GuiState, PathBuf) {
        let dir = std::env::temp_dir().join(format!("rufix-gui-vwue-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let iso = dir.join("Win11.iso");
        std::fs::write(&iso, vec![0u8; 4096]).unwrap();
        let mut state = GuiState::new();
        state.refresh_devices(vec![usb_dev("/dev/sdb", 32)]);
        state.set_boot_selection(BootSelection::Ventoy);
        state.add_ventoy_images(vec![iso.clone()]);
        if windows {
            // The fixture is not a real ISO; mark it as detected Windows.
            state.ventoy_windows_images = vec![(iso.clone(), None)];
        }
        (state, dir)
    }

    #[test]
    fn ventoy_passes_windows_setup_options_only_with_a_windows_iso() {
        let (mut state, dir) = ventoy_state_with_iso("on", true);
        assert!(state.wue_applies());
        state.set_create_local_account(true);
        state.set_local_username("user");
        state.set_bypass_online_account(true);
        assert!(state.can_start(), "{:?}", state.start_block_reason());
        let args = state.write_command_args("rufix").unwrap();
        assert!(args.windows(2).any(|w| w == ["--username", "user"]));
        assert!(args.iter().any(|a| a == "--bypass-online-account"));
        assert!(state
            .plan_steps()
            .iter()
            .any(|s| s.title == "Write Windows answer file"));
        assert!(state.review_bullets().iter().any(|b| b.contains("applies to: Win11.iso")));
        assert!(state.preview_unattend_xml().contains("<settings pass=\"windowsPE\">"));

        state.set_drivers_dir(Some(PathBuf::from("/tmp/drivers")));
        let args = state.write_command_args("rufix").unwrap();
        assert!(args.windows(2).any(|w| w == ["--drivers", "/tmp/drivers"]));
        state.ventoy_windows_images[0].1 = Some("autounattend.xml");
        assert_eq!(state.ventoy_own_answer_notes().len(), 1);
        assert!(state.review_bullets().iter().any(|b| b.starts_with("Note: Win11.iso has its own")));

        // Removing the Windows ISO drops the options from the job.
        state.remove_ventoy_image(0);
        assert!(!state.wue_applies());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ventoy_blocks_unsupported_options_but_ignores_stale_ones() {
        let (mut state, dir) = ventoy_state_with_iso("block", true);
        state.set_use_ms2023_bootloaders(true);
        let reason = state.start_block_reason().unwrap();
        assert!(reason.contains("Not available in Ventoy mode"), "{reason}");
        let _ = std::fs::remove_dir_all(&dir);

        // Without a Windows ISO the options are not written, so leftover
        // settings (even an unacknowledged silent install) must not block.
        let (mut state, dir) = ventoy_state_with_iso("stale", false);
        state.set_silent_install(true);
        state.set_create_local_account(true);
        state.set_local_username("Administrator");
        state.set_drivers_dir(Some(PathBuf::from("/tmp/drivers")));
        assert!(!state.wue_applies());
        assert!(state.can_start(), "{:?}", state.start_block_reason());
        let args = state.write_command_args("rufix").unwrap();
        assert!(!args
            .iter()
            .any(|a| a == "--create-local-account" || a == "--silent-install" || a == "--drivers"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn flash_progress_parses_cli_lines_and_stays_monotonic() {
        assert_eq!(parse_progress_line("[  0%] Starting"), Some(0.0));
        assert_eq!(parse_progress_line("[ 42%] Copying ubuntu.iso"), Some(0.42));
        assert_eq!(parse_progress_line("[100%] Done!"), Some(1.0));
        assert_eq!(parse_progress_line("Plain log line"), None);
        assert_eq!(parse_progress_line("! stderr line"), None);

        let mut state = GuiState::new();
        state.flash_progress = Some(0.0);
        state.update_flash_progress_from_line("[ 35%] Copying");
        assert_eq!(state.flash_progress, Some(0.35));
        // Never moves backwards on out-of-order/lower phase messages.
        state.update_flash_progress_from_line("[ 10%] Phase");
        assert_eq!(state.flash_progress, Some(0.35));
        state.update_flash_progress_from_line("[100%] Done");
        assert_eq!(state.flash_progress, Some(1.0));
        state.finish_write("Flash completed.");
        assert_eq!(state.flash_progress, None);
    }
}
