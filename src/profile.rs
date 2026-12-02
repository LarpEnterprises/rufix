use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Architecture {
    Amd64,
    Arm64,
    X86,
}

impl Architecture {
    pub fn xml_name(self) -> &'static str {
        match self {
            Architecture::Amd64 => "amd64",
            Architecture::Arm64 => "arm64",
            Architecture::X86 => "x86",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DebloatLevel {
    Stock,
    Debloated,
    Minimal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PrivacyLevel {
    Default,
    Strict,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DiskMode {
    /// Let the user pick/partition disks interactively during Windows Setup.
    Interactive,
    /// Automatically wipe Disk 0 and create GPT (EFI + MSR + NTFS Windows).
    AutoWipeGpt,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalAccount {
    pub username: String,
    #[serde(default)]
    pub password: String,
    #[serde(default = "default_true")]
    pub administrator: bool,
    #[serde(default)]
    pub auto_logon: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WindowsBypasses {
    #[serde(default = "default_true")]
    pub bypass_tpm: bool,
    #[serde(default = "default_true")]
    pub bypass_secure_boot: bool,
    #[serde(default = "default_true")]
    pub bypass_ram: bool,
    #[serde(default = "default_true")]
    pub bypass_cpu: bool,
    #[serde(default = "default_true")]
    pub bypass_nro: bool,
    #[serde(default = "default_true")]
    pub disable_bitlocker: bool,
}

impl Default for WindowsBypasses {
    fn default() -> Self {
        Self {
            bypass_tpm: true,
            bypass_secure_boot: true,
            bypass_ram: true,
            bypass_cpu: true,
            bypass_nro: true,
            disable_bitlocker: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SystemTweaks {
    #[serde(default)]
    pub disable_fast_startup: bool,
    #[serde(default)]
    pub best_performance_visuals: bool,
    #[serde(default)]
    pub disable_widgets_and_copilot: bool,
    #[serde(default)]
    pub show_file_extensions: bool,
    #[serde(default)]
    pub show_hidden_files: bool,
    #[serde(default)]
    pub disable_core_isolation: bool,
    #[serde(default)]
    pub vm_guest_tools: bool,
}

impl Default for SystemTweaks {
    fn default() -> Self {
        Self {
            disable_fast_startup: false,
            best_performance_visuals: false,
            disable_widgets_and_copilot: false,
            show_file_extensions: true,
            show_hidden_files: false,
            disable_core_isolation: false,
            vm_guest_tools: false,
        }
    }
}

/// Single source of truth for a Rufix unattended configuration (`.rufix.json`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RufixProfile {
    pub name: String,
    pub description: String,
    pub architecture: Architecture,
    pub language: String,
    pub keyboard_layout: String,
    pub timezone: String,
    #[serde(default)]
    pub computer_name: Option<String>,
    #[serde(default = "default_image_index")]
    pub image_index: u32,
    pub bypasses: WindowsBypasses,
    pub disk_mode: DiskMode,
    pub account: Option<LocalAccount>,
    pub debloat: DebloatLevel,
    pub privacy: PrivacyLevel,
    pub tweaks: SystemTweaks,
    #[serde(default)]
    pub first_logon_scripts: Vec<String>,
    /// Safety mode: write `notautounattend.xml` instead of `autounattend.xml`
    /// so leaving the USB plugged in won't accidentally trigger unattended setup.
    #[serde(default)]
    pub safe_filename_mode: bool,
}

fn default_image_index() -> u32 {
    1
}

impl RufixProfile {
    pub fn preset(name: &str) -> Result<Self> {
        match name.to_ascii_lowercase().as_str() {
            "just-works" => Ok(Self::preset_just_works()),
            "clean-private" => Ok(Self::preset_clean_private()),
            "gaming-rig" => Ok(Self::preset_gaming_rig()),
            "virtual-machine" | "vm" => Ok(Self::preset_virtual_machine()),
            "hands-off" | "hands-off-reinstall" => Ok(Self::preset_hands_off()),
            other => anyhow::bail!(
                "unknown preset '{}'. Available presets: just-works, clean-private, gaming-rig, virtual-machine, hands-off",
                other
            ),
        }
    }

    pub fn all_presets() -> Vec<Self> {
        vec![
            Self::preset_just_works(),
            Self::preset_clean_private(),
            Self::preset_gaming_rig(),
            Self::preset_virtual_machine(),
            Self::preset_hands_off(),
        ]
    }

    pub fn preset_just_works() -> Self {
        Self {
            name: "just-works".into(),
            description: "Skips Windows 11 hardware checks, creates a local account, no online sign-in. Otherwise stock Windows.".into(),
            architecture: Architecture::Amd64,
            language: "en-US".into(),
            keyboard_layout: "0409:00000409".into(),
            timezone: "UTC".into(),
            computer_name: None,
            image_index: 1,
            bypasses: WindowsBypasses::default(),
            disk_mode: DiskMode::Interactive,
            account: Some(LocalAccount {
                username: "User".into(),
                password: String::new(),
                administrator: true,
                auto_logon: false,
            }),
            debloat: DebloatLevel::Stock,
            privacy: PrivacyLevel::Default,
            tweaks: SystemTweaks::default(),
            first_logon_scripts: Vec::new(),
            safe_filename_mode: false,
        }
    }

    pub fn preset_clean_private() -> Self {
        let mut p = Self::preset_just_works();
        p.name = "clean-private".into();
        p.description = "Just works + bloatware removal, telemetry off, ads and suggestions disabled.".into();
        p.debloat = DebloatLevel::Debloated;
        p.privacy = PrivacyLevel::Strict;
        p.tweaks.show_file_extensions = true;
        p.tweaks.disable_widgets_and_copilot = true;
        p
    }

    pub fn preset_gaming_rig() -> Self {
        let mut p = Self::preset_clean_private();
        p.name = "gaming-rig".into();
        p.description = "Clean & private + Fast Startup off, best-performance visuals, no Widgets or Copilot.".into();
        p.tweaks.disable_fast_startup = true;
        p.tweaks.best_performance_visuals = true;
        p.tweaks.disable_widgets_and_copilot = true;
        p
    }

    pub fn preset_virtual_machine() -> Self {
        let mut p = Self::preset_clean_private();
        p.name = "virtual-machine".into();
        p.description = "Debloated Windows tuned for VMs: disables Core Isolation, prepares guest tools hook.".into();
        p.debloat = DebloatLevel::Minimal;
        p.tweaks.disable_core_isolation = true;
        p.tweaks.vm_guest_tools = true;
        p.account = Some(LocalAccount {
            username: "vmuser".into(),
            password: String::new(),
            administrator: true,
            auto_logon: true,
        });
        p
    }

    pub fn preset_hands_off() -> Self {
        let mut p = Self::preset_clean_private();
        p.name = "hands-off".into();
        p.description = "Fully automatic reinstall: WIPES Disk 0 (GPT), creates local admin account, applies tweaks.".into();
        p.disk_mode = DiskMode::AutoWipeGpt;
        p.account = Some(LocalAccount {
            username: "Admin".into(),
            password: String::new(),
            administrator: true,
            auto_logon: true,
        });
        p
    }

    pub fn load(path: &Path) -> Result<Self> {
        let raw = std::fs::read_to_string(path)
            .with_context(|| format!("failed to read profile {}", path.display()))?;
        serde_json::from_str(&raw)
            .with_context(|| format!("failed to parse profile JSON {}", path.display()))
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let json = serde_json::to_string_pretty(self)?;
        std::fs::write(path, json)
            .with_context(|| format!("failed to write profile {}", path.display()))
    }

    pub fn xml_filename(&self) -> &'static str {
        if self.safe_filename_mode {
            "notautounattend.xml"
        } else {
            "autounattend.xml"
        }
    }

    /// Plain-English summary shown to the user before writing anything.
    pub fn plain_english_summary(&self) -> Vec<String> {
        let mut lines = Vec::new();
        lines.push(format!(
            "Profile '{}' ({}, language {}, timezone {})",
            self.name,
            self.architecture.xml_name(),
            self.language,
            self.timezone
        ));

        let mut bypass_list = Vec::new();
        if self.bypasses.bypass_tpm {
            bypass_list.push("TPM 2.0");
        }
        if self.bypasses.bypass_secure_boot {
            bypass_list.push("Secure Boot");
        }
        if self.bypasses.bypass_ram {
            bypass_list.push("RAM");
        }
        if self.bypasses.bypass_cpu {
            bypass_list.push("CPU");
        }
        if !bypass_list.is_empty() {
            lines.push(format!(
                "Skip Windows 11 hardware checks: {}",
                bypass_list.join(", ")
            ));
        }
        if self.bypasses.bypass_nro {
            lines.push("Skip mandatory Microsoft Account & internet connection during OOBE".into());
        }
        if self.bypasses.disable_bitlocker {
            lines.push("Disable automatic BitLocker device encryption".into());
        }

        match &self.account {
            Some(acc) => {
                let role = if acc.administrator {
                    "Administrator"
                } else {
                    "Standard User"
                };
                let pw = if acc.password.is_empty() {
                    "blank password"
                } else {
                    "password set"
                };
                let auto = if acc.auto_logon { ", auto-logon" } else { "" };
                lines.push(format!(
                    "Create local account '{}' ({}, {}{})",
                    acc.username, role, pw, auto
                ));
            }
            None => lines.push("Ask for user account during Windows OOBE".into()),
        }

        match self.disk_mode {
            DiskMode::Interactive => {
                lines.push("Disk partitioning: Interactive (you choose disk/partitions during Setup)".into());
            }
            DiskMode::AutoWipeGpt => {
                lines.push("WARNING — Disk partitioning: AUTOMATICALLY WIPE Disk 0 and format GPT (EFI + MSR + NTFS)".into());
            }
        }

        lines.push(format!("Bloatware removal: {:?}", self.debloat));
        lines.push(format!("Privacy / telemetry level: {:?}", self.privacy));

        if self.tweaks.disable_fast_startup {
            lines.push("Disable Windows Fast Startup (hiberboot)".into());
        }
        if self.tweaks.best_performance_visuals {
            lines.push("Configure visual effects for best performance".into());
        }
        if self.tweaks.disable_widgets_and_copilot {
            lines.push("Disable Taskbar Widgets & Copilot".into());
        }
        if self.tweaks.disable_core_isolation {
            lines.push("Disable Core Isolation / HVCI (for VM performance)".into());
        }
        if !self.first_logon_scripts.is_empty() {
            lines.push(format!(
                "Run {} custom FirstLogon command(s)",
                self.first_logon_scripts.len()
            ));
        }
        if self.safe_filename_mode {
            lines.push("Safety mode ON: file will be written as `notautounattend.xml` (rename to `autounattend.xml` to activate)".into());
        }
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_five_presets_load_and_serialize() {
        for name in [
            "just-works",
            "clean-private",
            "gaming-rig",
            "virtual-machine",
            "hands-off",
        ] {
            let p = RufixProfile::preset(name).unwrap();
            let json = serde_json::to_string(&p).unwrap();
            let decoded: RufixProfile = serde_json::from_str(&json).unwrap();
            assert_eq!(decoded.name, p.name);
            assert!(!decoded.plain_english_summary().is_empty());
        }
    }
}
