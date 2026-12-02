use rufix::profile::RufixProfile;
use rufix::unattend::generate_unattend_xml;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

static TEMP_COUNTER: AtomicUsize = AtomicUsize::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "rufix-unattend-{}-{}-{}",
            tag,
            std::process::id(),
            TEMP_COUNTER.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

#[test]
fn all_five_presets_generate_valid_xml() {
    let names = [
        "just-works",
        "clean-private",
        "gaming-rig",
        "virtual-machine",
        "hands-off",
    ];
    assert_eq!(RufixProfile::all_presets().len(), names.len());

    for name in names {
        let profile = RufixProfile::preset(name).unwrap();
        assert_eq!(profile.name, name);
        assert!(!profile.description.is_empty());

        let xml = generate_unattend_xml(&profile);
        assert!(
            xml.starts_with("<?xml version=\"1.0\" encoding=\"utf-8\"?>"),
            "preset {name} missing XML declaration"
        );
        assert!(xml.contains("<unattend"), "preset {name} missing root element");
        assert!(
            xml.trim_end().ends_with("</unattend>"),
            "preset {name} missing closing root element"
        );
        for pass in ["windowsPE", "specialize", "oobeSystem"] {
            assert!(
                xml.contains(&format!("<settings pass=\"{pass}\">")),
                "preset {name} missing {pass} pass"
            );
        }
        assert!(xml.contains("<AcceptEula>true</AcceptEula>"));
        assert!(xml.contains("<TimeZone>"));
    }
}

#[test]
fn all_three_xml_passes_are_present_with_expected_content() {
    let profile = RufixProfile::preset("clean-private").unwrap();
    let xml = generate_unattend_xml(&profile);

    // windowsPE: language + Win11 LabConfig bypass commands
    let winpe = xml
        .split("<settings pass=\"windowsPE\">")
        .nth(1)
        .unwrap()
        .split("</settings>")
        .next()
        .unwrap();
    assert!(winpe.contains("Microsoft-Windows-International-Core-WinPE"));
    assert!(winpe.contains("<UILanguage>en-US</UILanguage>"));
    assert!(winpe.contains("BypassTPMCheck"));
    assert!(winpe.contains("BypassSecureBootCheck"));
    assert!(winpe.contains("BypassRAMCheck"));
    assert!(winpe.contains("BypassCPUCheck"));

    // specialize: BypassNRO, telemetry, machine account tweaks
    let specialize = xml
        .split("<settings pass=\"specialize\">")
        .nth(1)
        .unwrap()
        .split("</settings>")
        .next()
        .unwrap();
    assert!(specialize.contains("Microsoft-Windows-Deployment"));
    assert!(specialize.contains("BypassNRO"));
    assert!(specialize.contains("AllowTelemetry"));
    assert!(specialize.contains("PreventDeviceEncryption"));

    // oobeSystem: local account, OOBE skips, FirstLogonCommands
    let oobe = xml
        .split("<settings pass=\"oobeSystem\">")
        .nth(1)
        .unwrap()
        .split("</settings>")
        .next()
        .unwrap();
    assert!(oobe.contains("<OOBE>"));
    assert!(oobe.contains("<HideOnlineAccountScreens>true</HideOnlineAccountScreens>"));
    assert!(oobe.contains("<LocalAccounts>"));
    assert!(oobe.contains("<FirstLogonCommands>"));
    assert!(oobe.contains("Remove-AppxPackage"));
}

#[test]
fn xml_escapes_all_five_special_characters() {
    let mut profile = RufixProfile::preset("just-works").unwrap();
    profile.account.as_mut().unwrap().username = "A&B<C>\"D'E".into();
    profile.computer_name = Some("PC&<>'\"".into());
    profile.first_logon_scripts = vec!["cmd /c echo A&B<C>\"D'E".into()];

    let xml = generate_unattend_xml(&profile);

    assert!(xml.contains("<Name>A&amp;B&lt;C&gt;&quot;D&apos;E</Name>"));
    assert!(xml.contains("<ComputerName>PC&amp;&lt;&gt;&apos;&quot;</ComputerName>"));
    assert!(xml.contains("<CommandLine>cmd /c echo A&amp;B&lt;C&gt;&quot;D&apos;E</CommandLine>"));
    assert!(!xml.contains("A&B<C>\"D'E"));
    assert!(!xml.contains("PC&<>'\""));
}

#[test]
fn safe_filename_mode_uses_notautounattend_xml() {
    let mut profile = RufixProfile::preset("just-works").unwrap();
    assert_eq!(profile.xml_filename(), "autounattend.xml");
    assert!(!generate_unattend_xml(&profile).is_empty());

    profile.safe_filename_mode = true;
    assert_eq!(profile.xml_filename(), "notautounattend.xml");
    assert!(profile
        .plain_english_summary()
        .iter()
        .any(|line| line.contains("notautounattend.xml")));

    let xml = generate_unattend_xml(&profile);
    assert!(xml.contains("<unattend"));
    assert!(xml.contains("</unattend>"));
}

#[test]
fn custom_first_logon_commands_are_emitted_in_order() {
    let mut profile = RufixProfile::preset("just-works").unwrap();
    profile.tweaks.show_file_extensions = false;
    profile.first_logon_scripts = vec![
        "powershell -NoProfile -Command \"Write-Host first\"".into(),
        "cmd /c echo second".into(),
    ];

    let xml = generate_unattend_xml(&profile);
    let first = "powershell -NoProfile -Command &quot;Write-Host first&quot;";
    assert!(xml.contains(&format!("<CommandLine>{first}</CommandLine>")));
    assert!(xml.contains("<CommandLine>cmd /c echo second</CommandLine>"));
    assert!(xml.find(first).unwrap() < xml.find("cmd /c echo second").unwrap());
    assert!(xml.contains("Custom FirstLogon script #1"));
    assert!(xml.contains("Custom FirstLogon script #2"));
}

#[test]
fn profile_json_save_load_round_trip_in_temp_dir() {
    let dir = TempDir::new("roundtrip");
    let path = dir.path.join("profile.rufix.json");

    let mut profile = RufixProfile::preset("hands-off").unwrap();
    profile.computer_name = Some("DESKTOP-RUFIX".into());
    profile.first_logon_scripts = vec!["cmd /c echo hi".into()];
    profile.safe_filename_mode = true;

    profile.save(&path).unwrap();
    let loaded = RufixProfile::load(&path).unwrap();

    assert_eq!(loaded.name, profile.name);
    assert_eq!(loaded.description, profile.description);
    assert_eq!(loaded.architecture.xml_name(), profile.architecture.xml_name());
    assert_eq!(loaded.language, profile.language);
    assert_eq!(loaded.computer_name, profile.computer_name);
    assert_eq!(loaded.first_logon_scripts, profile.first_logon_scripts);
    assert_eq!(loaded.safe_filename_mode, profile.safe_filename_mode);
    assert_eq!(loaded.xml_filename(), "notautounattend.xml");
    assert_eq!(
        generate_unattend_xml(&loaded),
        generate_unattend_xml(&profile)
    );

    // The file really is valid JSON on disk.
    let raw = std::fs::read_to_string(&path).unwrap();
    let from_str: RufixProfile = serde_json::from_str(&raw).unwrap();
    assert_eq!(from_str.name, "hands-off");
}
