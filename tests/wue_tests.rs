//! Windows User Experience (Rufus 4.17) tests — all 12 flags, all 4 XML passes,
//! reconciliation, username rules, escaping and answer-file placement.

use rufix::hash::compute_all_checksums;
use rufix::options::{
    AdvancedDriveProperties, Architecture, BootSelection, FileSystem, ImageOption,
    PartitionScheme, RufusJobConfig, TargetSystem, WindowsUserExperience,
};
use rufix::rules::reconcile_config;
use rufix::wue::{
    detect_host_locale_and_timezone, escape_xml, generate_unattend_xml, iana_to_windows_timezone,
    needs_winpe_pass, validate_and_sanitize_username, wue_summary,
};
use rufix::writer::unattend_xml_relpath;
use std::io::Write;

fn all_flags() -> WindowsUserExperience {
    WindowsUserExperience {
        bypass_tpm_secureboot_ram: true,
        // Note: force_s_mode is incompatible with bypass_online_account;
        // BypassNRO is tested separately in flag_2_bypasses_online_account.
        bypass_online_account: false,
        create_local_account: true,
        local_username: "TestUser".into(),
        duplicate_regional_options: true,
        timezone_override: Some("W. Europe Standard Time".into()),
        locale_override: Some("it-IT".into()),
        keyboard_override: Some("0410:00000410".into()),
        disable_data_collection: true,
        disable_bitlocker: true,
        silent_install: true,
        silent_edition_index: 2,
        qol_enhancements: true,
        use_ms2023_bootloaders: true,
        apply_skusipolicy: true,
        offline_internal_drives: true,
        force_s_mode: true,
        custom_unattend: None,
        computer_name: None,
        setup_commands: Vec::new(),
        first_logon_commands: Vec::new(),
    }
}

fn xml_of(wue: &WindowsUserExperience) -> String {
    generate_unattend_xml(wue, Architecture::Amd64)
        .unwrap()
        .expect("active WUE must generate an answer file")
}

#[test]
fn no_active_flags_emit_no_answer_file() {
    let wue = WindowsUserExperience::default();
    assert!(wue_summary(&wue).is_empty());
    assert!(!needs_winpe_pass(&wue));
    assert_eq!(generate_unattend_xml(&wue, Architecture::Amd64).unwrap(), None);
}

#[test]
fn all_four_xml_passes_are_emitted() {
    let xml = xml_of(&all_flags());
    assert!(xml.starts_with("<?xml version=\"1.0\" encoding=\"utf-8\"?>"));
    assert!(xml.contains("<unattend"));
    assert!(xml.trim_end().ends_with("</unattend>"));
    for pass in ["windowsPE", "specialize", "oobeSystem", "offlineServicing"] {
        assert!(
            xml.contains(&format!("<settings pass=\"{pass}\">")),
            "missing pass {pass}"
        );
    }
    // Architectures are rendered verbatim.
    let arm = generate_unattend_xml(&all_flags(), Architecture::Arm64).unwrap().unwrap();
    assert!(arm.contains("processorArchitecture=\"arm64\""));
}

#[test]
fn flag_1_bypasses_tpm_secureboot_ram() {
    let mut wue = WindowsUserExperience::default();
    wue.bypass_tpm_secureboot_ram = true;
    let xml = xml_of(&wue);
    assert!(xml.contains("HKLM\\SYSTEM\\Setup\\LabConfig"));
    assert!(xml.contains("BypassTPMCheck"));
    assert!(xml.contains("BypassSecureBootCheck"));
    assert!(xml.contains("BypassRAMCheck"));
    assert!(xml.contains("<ProductKey>\n          <Key />\n        </ProductKey>"));
    assert!(needs_winpe_pass(&wue));
}

#[test]
fn flag_2_bypasses_online_account() {
    let mut wue = WindowsUserExperience::default();
    wue.bypass_online_account = true;
    let xml = xml_of(&wue);
    assert!(xml.contains("Microsoft-Windows-Deployment"));
    assert!(xml.contains("BypassNRO"));
    assert!(xml.contains("REG_DWORD"));
    assert!(!needs_winpe_pass(&wue));
    assert!(!xml.contains("<settings pass=\"windowsPE\">"));
}

#[test]
fn flag_3_creates_local_account_with_fixed_blank_password() {
    let mut wue = WindowsUserExperience::default();
    wue.create_local_account = true;
    wue.local_username = "RufixUser".into();
    let xml = xml_of(&wue);
    assert!(xml.contains("<LocalAccounts>"));
    assert!(xml.contains("wcm:action=\"add\""));
    assert!(xml.contains("<Name>RufixUser</Name>"));
    assert!(xml.contains("<DisplayName>RufixUser</DisplayName>"));
    assert!(xml.contains("<Group>Administrators;Power Users</Group>"));
    assert!(xml.contains("<Value>UABhAHMAcwB3AG8AcgBkAA==</Value>"));
    assert!(xml.contains("<PlainText>false</PlainText>"));
    assert!(xml.contains("net user &quot;RufixUser&quot; /logonpasswordchg:yes"));
    assert!(xml.contains("net accounts /maxpwage:unlimited"));
    assert!(!xml.contains("<OOBE>"));
    assert!(!xml.contains("<settings pass=\"windowsPE\">"));
}

#[test]
fn flag_4_duplicates_regional_options_and_overrides() {
    let mut wue = WindowsUserExperience::default();
    wue.duplicate_regional_options = true;
    let xml = xml_of(&wue);
    assert!(xml.contains("<TimeZone>"));
    assert!(xml.contains("Microsoft-Windows-International-Core"));
    for tag in ["InputLocale", "SystemLocale", "UserLocale", "UILanguage", "UILanguageFallback"] {
        assert!(xml.contains(&format!("<{tag}>")), "missing {tag}");
    }
    let (tz, locale, keyboard) = detect_host_locale_and_timezone();
    assert!(!tz.is_empty() && !locale.is_empty());
    assert_eq!(keyboard, "0409:00000409");

    wue.timezone_override = Some("Pacific Standard Time".into());
    wue.locale_override = Some("en-GB".into());
    wue.keyboard_override = Some("0809:00000809".into());
    let xml = xml_of(&wue);
    assert!(xml.contains("<TimeZone>Pacific Standard Time</TimeZone>"));
    assert!(xml.contains("<UserLocale>en-GB</UserLocale>"));
    assert!(xml.contains("<InputLocale>0809:00000809</InputLocale>"));
}

#[test]
fn flag_5_disables_data_collection_and_is_implicit_for_silent_install() {
    let mut wue = WindowsUserExperience::default();
    wue.disable_data_collection = true;
    let xml = xml_of(&wue);
    assert!(xml.contains("<HideEULAPage>true</HideEULAPage>"));
    assert!(xml.contains("<ProtectYourPC>3</ProtectYourPC>"));

    let mut silent = WindowsUserExperience::default();
    silent.silent_install = true;
    let xml = xml_of(&silent);
    assert!(xml.contains("<HideEULAPage>true</HideEULAPage>"));
}

#[test]
fn flag_6_disables_bitlocker_encryption() {
    let mut wue = WindowsUserExperience::default();
    wue.disable_bitlocker = true;
    let xml = xml_of(&wue);
    assert!(xml.contains("Microsoft-Windows-SecureStartup-FilterDriver"));
    assert!(xml.contains("<PreventDeviceEncryption>true</PreventDeviceEncryption>"));
    assert!(xml.contains("Microsoft-Windows-EnhancedStorage-Adm"));
    assert!(xml.contains("<TCGSecurityActivationDisabled>1</TCGSecurityActivationDisabled>"));

    wue.silent_install = true;
    let xml = xml_of(&wue);
    assert!(xml.contains("<DisableEncryptedDiskProvisioning>true</DisableEncryptedDiskProvisioning>"));
}

#[test]
fn flag_7_silent_install_wipes_disk_zero_with_safety_guard() {
    let mut wue = WindowsUserExperience::default();
    wue.silent_install = true;
    wue.silent_edition_index = 4;
    let xml = xml_of(&wue);
    assert!(xml.contains("RUFIX_BOOT"));
    assert!(xml.contains("<WillWipeDisk>true</WillWipeDisk>"));
    assert!(xml.contains("/IMAGE/INDEX"));
    assert!(xml.contains("<Value>4</Value>"));
    assert!(xml.contains("<Type>EFI</Type>"));
    assert!(xml.contains("<Type>MSR</Type>"));
    assert!(xml.contains("<Letter>C</Letter>"));
    assert!(xml.contains("<HideOnlineAccountScreens>true</HideOnlineAccountScreens>"));
    assert!(xml.contains("<HideWirelessSetupInOOBE>true</HideWirelessSetupInOOBE>"));
    assert!(xml.contains("Microsoft-Windows-International-Core-WinPE"));
    assert!(needs_winpe_pass(&wue));
}

#[test]
fn flag_8_qol_enhancements_cover_all_documented_tweaks() {
    let mut wue = WindowsUserExperience::default();
    wue.qol_enhancements = true;
    let xml = xml_of(&wue);
    for needle in [
        "Policies\\Microsoft\\Windows\\OneDrive",
        "DisableFileSyncNGSC",
        "OneDriveSetup.exe",
        "*Outlook*",
        "*Teams*",
        "HiberbootEnabled",
        "ShowCopilotButton",
        "TurnOffWindowsCopilot",
        "SearchboxTaskbarMode",
        "BingSearchEnabled",
        "DisableWindowsConsumerFeatures",
        "Policies\\Microsoft\\Windows\\Device Metadata",
        "PreventDeviceMetadataFromNetwork",
        "AllowNewsAndInterests",
        "ConfigureChatAutoInstall",
        "Policies\\Microsoft\\Edge",
        "HideFirstRunExperience",
        "Start_Layout",
        "86ca1aa0-34aa-4e8b-a509-50c905bae2a2",
    ] {
        assert!(xml.contains(needle), "QoL tweak missing: {needle}");
    }
    assert_eq!(iana_to_windows_timezone("Europe/Rome"), "W. Europe Standard Time");
    assert_eq!(iana_to_windows_timezone("America/New_York"), "Eastern Standard Time");
}

#[test]
fn flag_9_ca2023_bootloaders_are_recorded() {
    let mut wue = WindowsUserExperience::default();
    wue.use_ms2023_bootloaders = true;
    let xml = xml_of(&wue);
    assert!(xml.contains("Windows CA 2023"));
    assert!(wue_summary(&wue).iter().any(|s| s.contains("CA 2023")));
}

#[test]
fn flag_10_applies_skusipolicy_with_escaped_ampersands() {
    let mut wue = WindowsUserExperience::default();
    wue.apply_skusipolicy = true;
    let xml = xml_of(&wue);
    assert!(xml.contains("SkuSiPolicy.p7b"));
    assert!(xml.contains("mountvol S: /S &amp;&amp; copy"));
    assert!(!xml.contains("/S && copy"));
}

#[test]
fn flag_11_takes_internal_drives_offline() {
    let mut wue = WindowsUserExperience::default();
    wue.offline_internal_drives = true;
    let xml = xml_of(&wue);
    assert!(xml.contains("Microsoft-Windows-PartitionManager"));
    assert!(xml.contains("<SanPolicy>4</SanPolicy>"));
}

#[test]
fn flag_12_force_s_mode_conflicts_with_online_account_bypass() {
    let mut wue = WindowsUserExperience::default();
    wue.force_s_mode = true;
    let xml = xml_of(&wue);
    assert!(xml.contains("Microsoft-Windows-CodeIntegrity"));
    assert!(xml.contains("<SkuPolicyRequired>1</SkuPolicyRequired>"));

    // Reconciliation clears BypassNRO when S-Mode is enabled.
    let mut cfg = RufusJobConfig {
        advanced_drive: AdvancedDriveProperties {
            expert_mode: true,
            ..Default::default()
        },
        ..Default::default()
    };
    cfg.wue.force_s_mode = true;
    cfg.wue.bypass_online_account = true;
    assert!(cfg.wue.has_s_mode_conflict());
    reconcile_config(&mut cfg, None, None);
    assert!(cfg.wue.force_s_mode);
    assert!(!cfg.wue.bypass_online_account);

    // S-Mode is hidden without expert mode, so reconcile clears it too.
    cfg.advanced_drive.expert_mode = false;
    reconcile_config(&mut cfg, None, None);
    assert!(!cfg.wue.force_s_mode);
}

#[test]
fn reserved_usernames_are_rejected_and_unsafe_chars_sanitized() {
    for name in [
        "Administrator", "administrator", "Guest", "DefaultAccount", "WDAGUtilityAccount",
        "HelpAssistant", "KRBTGT", "Local", "NONE", "SYSTEM", "Administrateur", "Administrador",
    ] {
        assert!(
            validate_and_sanitize_username(name).is_err(),
            "reserved name {name} was accepted"
        );
    }
    assert_eq!(
        validate_and_sanitize_username("  A/B\\C:D;E|F,G+H*I?J<K>L%M@N&O\"P  ").unwrap(),
        "A_B_C_D_E_F_G_H_I_J_K_L_M_N_O_P"
    );
    assert_eq!(validate_and_sanitize_username("  Rufix User  ").unwrap(), "Rufix User");
    assert!(validate_and_sanitize_username("   ").is_err());
}

#[test]
fn xml_escapes_every_reserved_character() {
    let escaped = escape_xml("A&B<C>\"D'E");
    assert_eq!(escaped, "A&amp;B&lt;C&gt;&quot;D&apos;E");

    // Usernames are sanitised before emission; free-form override fields are
    // XML-escaped verbatim.
    let mut wue = WindowsUserExperience::default();
    wue.create_local_account = true;
    wue.local_username = "A&B<C>\"D'E".into();
    wue.duplicate_regional_options = true;
    wue.timezone_override = Some("A&B<C>\"D'E".into());
    let xml = generate_unattend_xml(&wue, Architecture::X86).unwrap().unwrap();
    assert!(xml.contains("<Name>A_B"));
    assert!(!xml.contains("<Name>A&B"));
    assert!(xml.contains("<TimeZone>A&amp;B&lt;C&gt;&quot;D&apos;E</TimeZone>"));
    assert!(!xml.contains("A&B<C>"));
}

#[test]
fn answer_file_path_switches_between_root_and_panther() {
    let mut wue = WindowsUserExperience::default();
    wue.bypass_online_account = true;
    assert_eq!(unattend_xml_relpath(&wue), "sources/$OEM$/$$/Panther/unattend.xml");

    wue = WindowsUserExperience::default();
    wue.bypass_tpm_secureboot_ram = true;
    assert_eq!(unattend_xml_relpath(&wue), "autounattend.xml");
    assert!(needs_winpe_pass(&wue));

    wue = WindowsUserExperience::default();
    wue.silent_install = true;
    assert_eq!(unattend_xml_relpath(&wue), "autounattend.xml");
    assert!(needs_winpe_pass(&wue));
}

#[test]
fn checksum_and_summary_helpers_are_deterministic() {
    let dir = std::env::temp_dir().join(format!("rufix-wue-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("abc.bin");
    let mut f = std::fs::File::create(&path).unwrap();
    f.write_all(b"abc").unwrap();
    drop(f);
    let sums = compute_all_checksums(&path).unwrap();
    assert_eq!(sums.md5, "900150983cd24fb0d6963f7d28e17f72");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn wue_summary_lists_every_active_option() {
    let summary = wue_summary(&all_flags());
    assert_eq!(summary.len(), 14); // 11 non-conflicting flags + 3 explicit overrides
    assert!(summary.iter().any(|s| s.contains("S-Mode")));
    assert!(summary.iter().any(|s| s.contains("SkuSiPolicy")));
    assert!(summary.iter().any(|s| s.contains("wipe Disk 0")));
}

// Keep unused-import-free even when future refactors drop a check.
#[allow(dead_code)]
fn _assert_api_surface() {
    let _ = (
        BootSelection::DiskOrIsoImage,
        PartitionScheme::Gpt,
        TargetSystem::UefiNonCsm,
        FileSystem::Ntfs,
        ImageOption::WindowsToGo,
    );
}
