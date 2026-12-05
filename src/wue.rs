//! Windows User Experience (WUE) dialog — clean-room implementation of
//! Rufus 4.17 `CreateUnattendXml`.
//!
//! All 12 Rufus options are mapped 1:1 to `unattend.xml`. There are no
//! presets and no shortcuts that quietly enable options the user did not pick.

use anyhow::{Context, Result};
use std::fmt::Write as _;
use std::path::Path;

use crate::options::{Architecture, WindowsUserExperience};

const NS_OPEN: &str = "<unattend xmlns=\"urn:schemas-microsoft-com:unattend\" \
    xmlns:wcm=\"http://schemas.microsoft.com/WMIConfig/2002/State\">\n";
const PASS_WINPE: &str = "windowsPE";
const PASS_SPECIALIZE: &str = "specialize";
const PASS_OOBE: &str = "oobeSystem";
const PASS_OFFLINE: &str = "offlineServicing";

/// Windows reserves these account names; Rufus rejects them before generating XML.
const RESERVED_USERNAMES: &[&str] = &[
    "administrator",
    "guest",
    "defaultaccount",
    "wdagutilityaccount",
    "helpassistant",
    "krbtgt",
    "local",
    "none",
    "system",
    // Localized spellings of "Administrator" used by non-English Windows.
    "administrateur",
    "administrador",
    "amministratore",
    "administratorisk",
];

const FORBIDDEN_USERNAME_CHARS: &[char] = &[
    '/', '\\', '[', ']', ':', ';', '|', '=', ',', '+', '*', '?', '<', '>', '%', '@', '&', '"',
];

pub fn escape_xml(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Check a computer name against Windows' rules: at most 15 characters,
/// letters, digits and hyphens only, not only digits. Returns it trimmed.
pub fn validate_computer_name(raw: &str) -> Result<String> {
    let name = raw.trim();
    if name.is_empty() {
        anyhow::bail!("the computer name is empty");
    }
    if name.len() > 15 {
        anyhow::bail!("the computer name '{name}' is longer than 15 characters");
    }
    if let Some(bad) = name.chars().find(|c| !(c.is_ascii_alphanumeric() || *c == '-')) {
        anyhow::bail!("the computer name '{name}' contains '{bad}'; use letters, digits and hyphens");
    }
    if name.chars().all(|c| c.is_ascii_digit()) {
        anyhow::bail!("the computer name '{name}' can't be only digits");
    }
    Ok(name.to_string())
}

/// Trim, reject reserved names and replace characters Windows forbids in a
/// local account name with `_`.
pub fn validate_and_sanitize_username(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        anyhow::bail!("a local account username is required when that WUE option is enabled");
    }
    if RESERVED_USERNAMES
        .iter()
        .any(|name| trimmed.eq_ignore_ascii_case(name))
    {
        anyhow::bail!("'{trimmed}' is a reserved Windows account name");
    }
    let sanitized: String = trimmed
        .chars()
        .map(|c| {
            if FORBIDDEN_USERNAME_CHARS.contains(&c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    Ok(sanitized)
}

/// Map common Linux IANA timezone identifiers to Windows TimeZoneKeyName values.
pub fn iana_to_windows_timezone(iana: &str) -> &'static str {
    match iana.trim() {
        "Europe/Rome" | "Europe/Berlin" | "Europe/Amsterdam" | "Europe/Vienna"
        | "Europe/Zurich" | "Europe/Stockholm" | "Europe/Oslo" => "W. Europe Standard Time",
        "Europe/Paris" | "Europe/Madrid" | "Europe/Brussels" | "Europe/Copenhagen" => {
            "Romance Standard Time"
        }
        "Europe/Warsaw" | "Europe/Prague" | "Europe/Budapest" => "Central European Standard Time",
        "Europe/London" | "Europe/Dublin" | "Europe/Lisbon" => "GMT Standard Time",
        "Europe/Athens" | "Europe/Bucharest" | "Europe/Helsinki" => "GTB Standard Time",
        "America/New_York" | "America/Toronto" | "America/Detroit" => "Eastern Standard Time",
        "America/Chicago" | "America/Mexico_City" => "Central Standard Time",
        "America/Denver" | "America/Phoenix" => "Mountain Standard Time",
        "America/Los_Angeles" | "America/Vancouver" => "Pacific Standard Time",
        "America/Sao_Paulo" => "E. South America Standard Time",
        "Asia/Tokyo" => "Tokyo Standard Time",
        "Asia/Seoul" => "Korea Standard Time",
        "Asia/Shanghai" | "Asia/Hong_Kong" | "Asia/Taipei" => "China Standard Time",
        "Asia/Singapore" => "Singapore Standard Time",
        "Asia/Kolkata" | "Asia/Calcutta" => "India Standard Time",
        "Australia/Sydney" | "Australia/Melbourne" => "AUS Eastern Standard Time",
        _ => "UTC",
    }
}

/// Best-effort detection of the host's Windows-compatible timezone, locale and
/// keyboard layout. Returns `(windows_timezone, locale, keyboard_id)`.
pub fn detect_host_locale_and_timezone() -> (String, String, String) {
    let iana_tz = std::env::var("TZ")
        .ok()
        .map(|s| s.trim().trim_start_matches(':').to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            std::fs::read_link("/etc/localtime").ok().and_then(|p| {
                let s = p.to_string_lossy();
                s.split("zoneinfo/")
                    .nth(1)
                    .map(|z| z.to_string())
                    .filter(|z| !z.is_empty())
            })
        })
        .unwrap_or_else(|| "UTC".to_string());

    let timezone = iana_to_windows_timezone(&iana_tz).to_string();

    let lang = std::env::var("LANG")
        .or_else(|_| std::env::var("LC_ALL"))
        .unwrap_or_default();
    let locale = lang
        .split('.')
        .next()
        .unwrap_or("en_US")
        .trim()
        .replace('_', "-");
    let locale = if locale.is_empty() || locale.eq_ignore_ascii_case("c") || locale == "POSIX" {
        "en-US".to_string()
    } else {
        locale
    };

    (timezone, locale, "0409:00000409".to_string())
}

/// A `windowsPE` pass is required only for the two WUE options that must act
/// before Windows Setup starts (hardware-check bypass and silent install).
pub fn needs_winpe_pass(wue: &WindowsUserExperience) -> bool {
    wue.bypass_tpm_secureboot_ram
        || wue.silent_install
        || wue
            .custom_unattend
            .as_deref()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|xml| check_custom_unattend(&xml).ok())
            .unwrap_or(false)
}

/// Check a user-supplied answer file: it must be well-formed XML with an
/// `<unattend>` root. Returns whether it has a `windowsPE` pass, which
/// decides where it goes (see [`needs_winpe_pass`]).
pub fn check_custom_unattend(xml: &str) -> Result<bool> {
    let doc = roxmltree::Document::parse(xml).context("not well-formed XML")?;
    if doc.root_element().tag_name().name() != "unattend" {
        anyhow::bail!(
            "not a Windows answer file: the root element is <{}>, not <unattend>",
            doc.root_element().tag_name().name()
        );
    }
    Ok(doc.descendants().any(|n| {
        n.tag_name().name() == "settings" && n.attribute("pass") == Some(PASS_WINPE)
    }))
}

/// The minimal `windowsPE` pass Setup needs to accept an answer file handed
/// over by Ventoy: an empty product key and nothing else.
fn minimal_winpe_pass(arch_name: &str) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "  <settings pass=\"{PASS_WINPE}\">");
    push_component_open(&mut out, "Microsoft-Windows-Setup", arch_name);
    out.push_str(
        "      <UserData>\n\
         \x20       <ProductKey>\n\
         \x20         <Key />\n\
         \x20       </ProductKey>\n\
         \x20     </UserData>\n",
    );
    out.push_str(COMPONENT_CLOSE);
    out.push_str("  </settings>\n");
    out
}

/// Add [`minimal_winpe_pass`] to a custom answer file that has no
/// `windowsPE` pass, using the file's own architecture when it names one.
fn with_minimal_winpe_pass(xml: &str, arch: Architecture) -> String {
    let arch_name = xml
        .split("processorArchitecture=\"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .filter(|a| !a.is_empty())
        .unwrap_or(arch.xml_name())
        .to_string();
    let block = minimal_winpe_pass(&arch_name);
    let at = xml
        .find("<settings")
        .map(|i| xml[..i].rfind('\n').map_or(i, |nl| nl + 1))
        .or_else(|| xml.rfind("</unattend>"))
        .unwrap_or(xml.len());
    format!("{}{}{}", &xml[..at], block, &xml[at..])
}

fn push_component_open(buf: &mut String, name: &str, arch: &str) {
    let _ = writeln!(
        buf,
        "    <component name=\"{name}\" processorArchitecture=\"{arch}\" \
         publicKeyToken=\"31bf3856ad364e35\" language=\"neutral\" versionScope=\"nonSxS\">"
    );
}

const COMPONENT_CLOSE: &str = "    </component>\n";

fn push_run_sync(buf: &mut String, commands: &[String]) {
    if commands.is_empty() {
        return;
    }
    buf.push_str("      <RunSynchronous>\n");
    for (i, cmd) in commands.iter().enumerate() {
        buf.push_str("        <RunSynchronousCommand wcm:action=\"add\">\n");
        let _ = writeln!(buf, "          <Order>{}</Order>", i + 1);
        let _ = writeln!(buf, "          <Path>{}</Path>", escape_xml(cmd));
        buf.push_str("        </RunSynchronousCommand>\n");
    }
    buf.push_str("      </RunSynchronous>\n");
}

fn push_first_logon(buf: &mut String, commands: &[String]) {
    if commands.is_empty() {
        return;
    }
    buf.push_str("      <FirstLogonCommands>\n");
    for (i, cmd) in commands.iter().enumerate() {
        buf.push_str("        <SynchronousCommand wcm:action=\"add\">\n");
        let _ = writeln!(buf, "          <Order>{}</Order>", i + 1);
        let _ = writeln!(
            buf,
            "          <CommandLine>{}</CommandLine>",
            escape_xml(cmd)
        );
        buf.push_str("        </SynchronousCommand>\n");
    }
    buf.push_str("      </FirstLogonCommands>\n");
}

/// Generate the complete unattended answer file. Returns `Ok(None)` when no
/// WUE option is active (Rufus does not create an empty answer file).
pub fn generate_unattend_xml(
    wue: &WindowsUserExperience,
    arch: Architecture,
) -> Result<Option<String>> {
    generate(wue, arch, false)
}

/// WUE options that cannot be applied to an image booted through Ventoy:
/// - the CA 2023 bootloader swap edits files on the install media, and Ventoy
///   boots the ISO untouched;
/// - silent install renames Disk 1 partition 2, which on a Ventoy drive is
///   the VTOYEFI partition, and wipes Disk 0.
pub fn ventoy_unsupported_options(wue: &WindowsUserExperience) -> Vec<&'static str> {
    let mut out = Vec::new();
    if wue.use_ms2023_bootloaders {
        out.push("Use 'Windows CA 2023' signed bootloaders");
    }
    if wue.silent_install {
        out.push("Silently erase disk and install Windows");
    }
    out
}

/// Generate the answer file for Ventoy's `auto_install` plugin.
///
/// Ventoy hands the file to Windows Setup through
/// `HKLM\System\Setup\UnattendFile`. Setup only accepts that file during
/// WinPE if it has a `windowsPE` pass, and drops it entirely otherwise
/// (setupact.log: "does not meet criteria"), taking the specialize and
/// oobeSystem settings with it. So a `windowsPE` pass is always emitted here;
/// when no option needs one, it holds only an empty product key, which Setup
/// requires once it reads a `windowsPE` pass. Verified in a VM with
/// Ventoy 1.1.19 and Windows 10 22H2.
pub fn generate_ventoy_unattend_xml(
    wue: &WindowsUserExperience,
    arch: Architecture,
) -> Result<Option<String>> {
    let unsupported = ventoy_unsupported_options(wue);
    if !unsupported.is_empty() {
        anyhow::bail!(
            "Not available in Ventoy mode: {}.",
            unsupported.join(", ")
        );
    }
    generate(wue, arch, true)
}

fn generate(
    wue: &WindowsUserExperience,
    arch: Architecture,
    always_winpe: bool,
) -> Result<Option<String>> {
    if !wue.any_active() {
        return Ok(None);
    }
    if let Some(path) = &wue.custom_unattend {
        if wue.builtin_options_active() {
            anyhow::bail!(
                "your own answer file replaces the built-in Windows setup options; turn them off or remove the file"
            );
        }
        let xml = std::fs::read_to_string(path)
            .with_context(|| format!("cannot read answer file {}", path.display()))?;
        let has_winpe = check_custom_unattend(&xml)
            .with_context(|| format!("answer file {}", path.display()))?;
        return Ok(Some(if always_winpe && !has_winpe {
            with_minimal_winpe_pass(&xml, arch)
        } else {
            xml
        }));
    }
    if wue.has_s_mode_conflict() {
        anyhow::bail!(
            "'Restrict Windows to S-Mode' is incompatible with 'Remove requirement for an online Microsoft account'"
        );
    }

    let arch_name = arch.xml_name();
    let username = if wue.create_local_account {
        validate_and_sanitize_username(&wue.local_username)?
    } else {
        String::new()
    };

    let (host_tz, host_locale, host_keyboard) = detect_host_locale_and_timezone();
    let timezone = wue
        .timezone_override
        .clone()
        .unwrap_or(host_tz);
    let locale = wue.locale_override.clone().unwrap_or(host_locale);
    let keyboard = wue.keyboard_override.clone().unwrap_or(host_keyboard);

    let mut winpe = String::new();
    let mut specialize = String::new();
    let mut oobe = String::new();
    let mut offline = String::new();

    // ---- windowsPE (only emitted when bypass or silent install is active) ---
    if needs_winpe_pass(wue) {
        let mut setup_body = String::with_capacity(2048);
        setup_body.push_str(
            "      <UserData>\n\
             \x20       <AcceptEula>true</AcceptEula>\n\
             \x20       <ProductKey>\n\
             \x20         <Key />\n\
             \x20       </ProductKey>\n\
             \x20     </UserData>\n",
        );

        if wue.silent_install {
            // Safety guard: fail label modification cleanly if another target disk
            // isn't unambiguously present, and avoid scratching Disk 1 (boot USB).
            setup_body.push_str("      <DiskConfiguration>\n");
            setup_body.push_str("        <WillShowUI>OnError</WillShowUI>\n");
            if wue.disable_bitlocker {
                setup_body.push_str(
                    "        <DisableEncryptedDiskProvisioning>true</DisableEncryptedDiskProvisioning>\n",
                );
            }
            setup_body.push_str(
                "        <Disk wcm:action=\"modify\">\n\
                 \x20         <DiskID>1</DiskID>\n\
                 \x20         <ModifyPartitions>\n\
                 \x20           <ModifyPartition wcm:action=\"modify\">\n\
                 \x20             <Order>1</Order>\n\
                 \x20             <PartitionID>2</PartitionID>\n\
                 \x20             <Label>RUFIX_BOOT</Label>\n\
                 \x20           </ModifyPartition>\n\
                 \x20         </ModifyPartitions>\n\
                 \x20       </Disk>\n",
            );
            setup_body.push_str("        <Disk wcm:action=\"add\">\n");
            setup_body.push_str("          <DiskID>0</DiskID>\n");
            setup_body.push_str("          <WillWipeDisk>true</WillWipeDisk>\n");
            setup_body.push_str("          <CreatePartitions>\n");
            for (order, kind, size) in [("1", "EFI", "260"), ("2", "MSR", "16"), ("3", "Primary", "")] {
                setup_body.push_str("            <CreatePartition wcm:action=\"add\">\n");
                let _ = writeln!(setup_body, "              <Order>{order}</Order>");
                let _ = writeln!(setup_body, "              <Type>{kind}</Type>");
                if size.is_empty() {
                    setup_body.push_str("              <Extend>true</Extend>\n");
                } else {
                    let _ = writeln!(setup_body, "              <Size>{size}</Size>");
                }
                setup_body.push_str("            </CreatePartition>\n");
            }
            setup_body.push_str("          </CreatePartitions>\n");
            setup_body.push_str("          <ModifyPartitions>\n");
            setup_body.push_str(
                "            <ModifyPartition wcm:action=\"add\">\n\
                 \x20             <Order>1</Order>\n\
                 \x20             <PartitionID>1</PartitionID>\n\
                 \x20             <Label>EFI</Label>\n\
                 \x20             <Format>FAT32</Format>\n\
                 \x20           </ModifyPartition>\n\
                 \x20           <ModifyPartition wcm:action=\"add\">\n\
                 \x20             <Order>2</Order>\n\
                 \x20             <PartitionID>3</PartitionID>\n\
                 \x20             <Label>Windows</Label>\n\
                 \x20             <Letter>C</Letter>\n\
                 \x20             <Format>NTFS</Format>\n\
                 \x20           </ModifyPartition>\n",
            );
            setup_body.push_str("          </ModifyPartitions>\n");
            setup_body.push_str("        </Disk>\n");
            setup_body.push_str("      </DiskConfiguration>\n");
            setup_body.push_str("      <ImageInstall>\n        <OSImage>\n");
            setup_body.push_str("          <WillShowUI>OnError</WillShowUI>\n");
            setup_body.push_str("          <InstallFrom>\n");
            setup_body.push_str("            <MetaData wcm:action=\"add\">\n");
            setup_body.push_str("              <Key>/IMAGE/INDEX</Key>\n");
            let _ = writeln!(
                setup_body,
                "              <Value>{}</Value>",
                wue.silent_edition_index
            );
            setup_body.push_str("            </MetaData>\n");
            setup_body.push_str("          </InstallFrom>\n");
            setup_body.push_str("          <InstallTo>\n");
            setup_body.push_str("            <DiskID>0</DiskID>\n");
            setup_body.push_str("            <PartitionID>3</PartitionID>\n");
            setup_body.push_str("          </InstallTo>\n");
            setup_body.push_str("        </OSImage>\n      </ImageInstall>\n");
        }

        let mut winpe_commands = Vec::new();
        if wue.bypass_tpm_secureboot_ram {
            winpe_commands.push(
                "reg add HKLM\\SYSTEM\\Setup\\LabConfig /v BypassTPMCheck /t REG_DWORD /d 1 /f"
                    .to_string(),
            );
            winpe_commands.push(
                "reg add HKLM\\SYSTEM\\Setup\\LabConfig /v BypassSecureBootCheck /t REG_DWORD /d 1 /f"
                    .to_string(),
            );
            winpe_commands.push(
                "reg add HKLM\\SYSTEM\\Setup\\LabConfig /v BypassRAMCheck /t REG_DWORD /d 1 /f"
                    .to_string(),
            );
        }
        push_run_sync(&mut setup_body, &winpe_commands);

        push_component_open(&mut winpe, "Microsoft-Windows-Setup", arch_name);
        winpe.push_str(&setup_body);
        winpe.push_str(COMPONENT_CLOSE);

        if wue.silent_install {
            push_component_open(&mut winpe, "Microsoft-Windows-International-Core-WinPE", arch_name);
            let _ = writeln!(winpe, "      <SetupUILanguage>");
            let _ = writeln!(winpe, "        <UILanguage>{}</UILanguage>", escape_xml(&locale));
            let _ = writeln!(winpe, "      </SetupUILanguage>");
            let _ = writeln!(winpe, "      <InputLocale>{}</InputLocale>", escape_xml(&keyboard));
            let _ = writeln!(winpe, "      <SystemLocale>{}</SystemLocale>", escape_xml(&locale));
            let _ = writeln!(winpe, "      <UILanguage>{}</UILanguage>", escape_xml(&locale));
            let _ = writeln!(winpe, "      <UserLocale>{}</UserLocale>", escape_xml(&locale));
            winpe.push_str(COMPONENT_CLOSE);
        }
    } else if always_winpe {
        push_component_open(&mut winpe, "Microsoft-Windows-Setup", arch_name);
        winpe.push_str(
            "      <UserData>\n\
             \x20       <ProductKey>\n\
             \x20         <Key />\n\
             \x20       </ProductKey>\n\
             \x20     </UserData>\n",
        );
        winpe.push_str(COMPONENT_CLOSE);
    }

    // ---- specialize ------------------------------------------------------
    let mut specialize_commands = Vec::new();
    if wue.bypass_online_account {
        specialize_commands.push(
            "reg add \"HKLM\\Software\\Microsoft\\Windows\\CurrentVersion\\OOBE\" /v BypassNRO /t REG_DWORD /d 1 /f"
                .to_string(),
        );
    }
    if wue.qol_enhancements {
        specialize_commands.push(
            "reg add \"HKLM\\SOFTWARE\\Policies\\Microsoft\\Windows\\OneDrive\" /v DisableFileSyncNGSC /t REG_DWORD /d 1 /f"
                .to_string(),
        );
        specialize_commands.push(
            "if exist \"%SystemRoot%\\System32\\OneDriveSetup.exe\" del /f /q \"%SystemRoot%\\System32\\OneDriveSetup.exe\""
                .to_string(),
        );
        specialize_commands.push(
            "powershell -NoProfile -WindowStyle Hidden -Command \"Get-AppxProvisionedPackage -Online | Where-Object {$_.PackageName -like '*Outlook*'} | Remove-AppxProvisionedPackage -Online -ErrorAction SilentlyContinue; Get-AppxPackage -AllUsers *Outlook* | Remove-AppxPackage -AllUsers -ErrorAction SilentlyContinue\""
                .to_string(),
        );
        specialize_commands.push(
            "powershell -NoProfile -WindowStyle Hidden -Command \"Get-AppxProvisionedPackage -Online | Where-Object {$_.PackageName -like '*Teams*'} | Remove-AppxProvisionedPackage -Online -ErrorAction SilentlyContinue; Get-AppxPackage -AllUsers *Teams* | Remove-AppxPackage -AllUsers -ErrorAction SilentlyContinue\""
                .to_string(),
        );
    }
    specialize_commands.extend(
        wue.setup_commands
            .iter()
            .map(|c| c.trim().to_string())
            .filter(|c| !c.is_empty()),
    );
    if let Some(name) = wue.computer_name.as_deref().filter(|n| !n.trim().is_empty()) {
        let name = validate_computer_name(name)?;
        push_component_open(&mut specialize, "Microsoft-Windows-Shell-Setup", arch_name);
        let _ = writeln!(specialize, "      <ComputerName>{}</ComputerName>", escape_xml(&name));
        specialize.push_str(COMPONENT_CLOSE);
    }
    if !specialize_commands.is_empty() {
        push_component_open(&mut specialize, "Microsoft-Windows-Deployment", arch_name);
        push_run_sync(&mut specialize, &specialize_commands);
        specialize.push_str(COMPONENT_CLOSE);
    }

    // ---- oobeSystem ------------------------------------------------------
    let mut shell_body = String::new();
    if wue.duplicate_regional_options || wue.silent_install {
        let _ = writeln!(shell_body, "      <TimeZone>{}</TimeZone>", escape_xml(&timezone));
    }

    let data_collection = wue.disable_data_collection || wue.silent_install;
    if data_collection || wue.silent_install {
        shell_body.push_str("      <OOBE>\n");
        if data_collection {
            shell_body.push_str("        <HideEULAPage>true</HideEULAPage>\n");
            shell_body.push_str("        <ProtectYourPC>3</ProtectYourPC>\n");
        }
        if wue.silent_install {
            shell_body
                .push_str("        <HideOnlineAccountScreens>true</HideOnlineAccountScreens>\n");
            shell_body
                .push_str("        <HideWirelessSetupInOOBE>true</HideWirelessSetupInOOBE>\n");
        }
        shell_body.push_str("      </OOBE>\n");
    }

    if wue.create_local_account {
        shell_body.push_str("      <UserAccounts>\n        <LocalAccounts>\n");
        shell_body.push_str("          <LocalAccount wcm:action=\"add\">\n");
        let _ = writeln!(shell_body, "            <Name>{}</Name>", escape_xml(&username));
        let _ = writeln!(shell_body, "            <DisplayName>{}</DisplayName>", escape_xml(&username));
        shell_body.push_str("            <Group>Administrators;Power Users</Group>\n");
        shell_body.push_str("            <Password>\n");
        shell_body.push_str("              <Value>UABhAHMAcwB3AG8AcgBkAA==</Value>\n");
        shell_body.push_str("              <PlainText>false</PlainText>\n");
        shell_body.push_str("            </Password>\n");
        shell_body.push_str("          </LocalAccount>\n");
        shell_body.push_str("        </LocalAccounts>\n      </UserAccounts>\n");
    }

    let mut first_commands = Vec::new();
    if wue.create_local_account {
        first_commands.push(format!("net user \"{username}\" /logonpasswordchg:yes"));
        first_commands.push("net accounts /maxpwage:unlimited".to_string());
    }
    if wue.qol_enhancements {
        first_commands.extend(qol_first_logon_commands());
    }
    if wue.apply_skusipolicy {
        first_commands.push(
            "cmd /c mountvol S: /S && copy %WINDIR%\\system32\\SecureBootUpdates\\SkuSiPolicy.p7b S:\\EFI\\Microsoft\\Boot && mountvol S: /D"
                .to_string(),
        );
    }
    first_commands.extend(
        wue.first_logon_commands
            .iter()
            .map(|c| c.trim().to_string())
            .filter(|c| !c.is_empty()),
    );
    push_first_logon(&mut shell_body, &first_commands);
    if !shell_body.is_empty() {
        push_component_open(&mut oobe, "Microsoft-Windows-Shell-Setup", arch_name);
        oobe.push_str(&shell_body);
        oobe.push_str(COMPONENT_CLOSE);
    }

    if wue.duplicate_regional_options || wue.silent_install {
        push_component_open(&mut oobe, "Microsoft-Windows-International-Core", arch_name);
        let _ = writeln!(oobe, "      <InputLocale>{}</InputLocale>", escape_xml(&keyboard));
        let _ = writeln!(oobe, "      <SystemLocale>{}</SystemLocale>", escape_xml(&locale));
        let _ = writeln!(oobe, "      <UserLocale>{}</UserLocale>", escape_xml(&locale));
        let _ = writeln!(oobe, "      <UILanguage>{}</UILanguage>", escape_xml(&locale));
        let _ = writeln!(oobe, "      <UILanguageFallback>{}</UILanguageFallback>", escape_xml(&locale));
        oobe.push_str(COMPONENT_CLOSE);
    }

    if wue.disable_bitlocker {
        push_component_open(&mut oobe, "Microsoft-Windows-SecureStartup-FilterDriver", arch_name);
        oobe.push_str("      <PreventDeviceEncryption>true</PreventDeviceEncryption>\n");
        oobe.push_str(COMPONENT_CLOSE);
        push_component_open(&mut oobe, "Microsoft-Windows-EnhancedStorage-Adm", arch_name);
        oobe.push_str("      <TCGSecurityActivationDisabled>1</TCGSecurityActivationDisabled>\n");
        oobe.push_str(COMPONENT_CLOSE);
    }

    // ---- offlineServicing ------------------------------------------------
    if wue.offline_internal_drives {
        push_component_open(&mut offline, "Microsoft-Windows-PartitionManager", arch_name);
        offline.push_str("      <SanPolicy>4</SanPolicy>\n");
        offline.push_str(COMPONENT_CLOSE);
    }
    if wue.force_s_mode {
        push_component_open(&mut offline, "Microsoft-Windows-CodeIntegrity", arch_name);
        offline.push_str("      <SkuPolicyRequired>1</SkuPolicyRequired>\n");
        offline.push_str(COMPONENT_CLOSE);
    }

    let mut xml = String::with_capacity(8192);
    xml.push_str("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n");
    xml.push_str("<!-- Generated by Rufix (https://github.com/LarpEnterprises/rufix) -->\n");
    if wue.use_ms2023_bootloaders {
        xml.push_str("<!-- WUE: Windows CA 2023 signed bootloaders swapped in from boot.wim -->\n");
    }
    if wue.silent_install {
        xml.push_str("<!-- WARNING: silent install will erase Disk 0 -->\n");
    }
    xml.push_str(NS_OPEN);
    append_pass(&mut xml, PASS_WINPE, &winpe);
    append_pass(&mut xml, PASS_SPECIALIZE, &specialize);
    append_pass(&mut xml, PASS_OOBE, &oobe);
    append_pass(&mut xml, PASS_OFFLINE, &offline);
    xml.push_str("</unattend>\n");

    Ok(Some(xml))
}

fn qol_first_logon_commands() -> Vec<String> {
    vec![
        "reg add \"HKLM\\System\\CurrentControlSet\\Control\\Session Manager\\Power\" /v HiberbootEnabled /t REG_DWORD /d 0 /f".into(),
        "reg add \"HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced\" /v ShowCopilotButton /t REG_DWORD /d 0 /f".into(),
        "reg add \"HKLM\\Software\\Policies\\Microsoft\\Windows\\WindowsCopilot\" /v TurnOffWindowsCopilot /t REG_DWORD /d 1 /f".into(),
        "reg add \"HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Search\" /v SearchboxTaskbarMode /t REG_DWORD /d 1 /f".into(),
        "reg add \"HKCU\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Search\" /v BingSearchEnabled /t REG_DWORD /d 0 /f".into(),
        "reg add \"HKLM\\Software\\Policies\\Microsoft\\Windows\\CloudContent\" /v DisableWindowsConsumerFeatures /t REG_DWORD /d 1 /f".into(),
        "reg add \"HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\ContentDeliveryManager\" /v SystemPaneSuggestionsEnabled /t REG_DWORD /d 0 /f".into(),
        "reg add \"HKLM\\Software\\Policies\\Microsoft\\Windows\\Device Metadata\" /v PreventDeviceMetadataFromNetwork /t REG_DWORD /d 1 /f".into(),
        "reg add \"HKLM\\Software\\Policies\\Microsoft\\Dsh\" /v AllowNewsAndInterests /t REG_DWORD /d 0 /f".into(),
        "reg add \"HKLM\\Software\\Policies\\Microsoft\\Windows\\Windows Feeds\" /v EnableFeeds /t REG_DWORD /d 0 /f".into(),
        "reg add \"HKLM\\Software\\Microsoft\\Windows\\CurrentVersion\\Communications\" /v ConfigureChatAutoInstall /t REG_DWORD /d 0 /f".into(),
        "reg add \"HKLM\\Software\\Policies\\Microsoft\\Edge\" /v HideFirstRunExperience /t REG_DWORD /d 1 /f".into(),
        "reg add \"HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced\" /v Start_Layout /t REG_DWORD /d 1 /f".into(),
        "reg add \"HKCU\\Software\\Classes\\CLSID\\{86ca1aa0-34aa-4e8b-a509-50c905bae2a2}\\InprocServer32\" /ve /t REG_SZ /d \"\" /f".into(),
    ]
}

fn append_pass(xml: &mut String, name: &str, body: &str) {
    if body.is_empty() {
        return;
    }
    let _ = writeln!(xml, "  <settings pass=\"{name}\">");
    xml.push_str(body);
    xml.push_str("  </settings>\n");
}

/// Plain-language review of the active WUE options, shown before writing.
pub fn wue_summary(wue: &WindowsUserExperience) -> Vec<String> {
    let mut lines = Vec::new();
    if let Some(path) = &wue.custom_unattend {
        lines.push(format!("Use your own answer file: {}", path.display()));
    }
    if let Some(name) = wue.computer_name.as_deref().filter(|n| !n.trim().is_empty()) {
        lines.push(format!("Name the PC '{}'", name.trim()));
    }
    for cmd in &wue.setup_commands {
        lines.push(format!("Run during setup (as SYSTEM): {cmd}"));
    }
    for cmd in &wue.first_logon_commands {
        lines.push(format!("Run at first sign-in: {cmd}"));
    }
    if wue.bypass_tpm_secureboot_ram {
        lines.push("Remove 4 GB+ RAM, Secure Boot and TPM 2.0 requirements".into());
    }
    if wue.bypass_online_account {
        lines.push("Remove the online Microsoft account requirement (BypassNRO)".into());
    }
    if wue.create_local_account {
        lines.push(format!(
            "Create a local account named '{}'",
            wue.local_username.trim()
        ));
    }
    if wue.duplicate_regional_options {
        lines.push("Use this host's regional options, timezone and keyboard layout".into());
    }
    if let Some(tz) = &wue.timezone_override {
        lines.push(format!("Timezone override: {tz}"));
    }
    if let Some(locale) = &wue.locale_override {
        lines.push(format!("Locale override: {locale}"));
    }
    if let Some(kbd) = &wue.keyboard_override {
        lines.push(format!("Keyboard override: {kbd}"));
    }
    if wue.disable_data_collection || wue.silent_install {
        lines.push("Disable data collection and skip privacy questions".into());
    }
    if wue.disable_bitlocker {
        lines.push("Disable BitLocker automatic device encryption".into());
    }
    if wue.silent_install {
        lines.push(format!(
            "WARNING: silently wipe Disk 0 and install image index {}",
            wue.silent_edition_index
        ));
    }
    if wue.qol_enhancements {
        lines.push("Apply quality-of-life improvements (Copilot, OneDrive, Fast Startup, ...)".into());
    }
    if wue.use_ms2023_bootloaders {
        lines.push("Use 'Windows CA 2023' signed bootloaders from boot.wim (build 26200+ media; the PC must trust the Windows UEFI CA 2023)".into());
    }
    if wue.apply_skusipolicy {
        lines.push("Apply SkuSiPolicy.p7b on installation (KB5042562)".into());
    }
    if wue.offline_internal_drives {
        lines.push("Prevent Windows To Go from accessing internal disks".into());
    }
    if wue.force_s_mode {
        lines.push("Restrict Windows to S-Mode (clears the online-account bypass)".into());
    }
    lines
}

/// True if `Path` points at an existing answer file with valid XML structure.
pub fn is_valid_unattend_file(path: &Path) -> bool {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return false;
    };
    raw.contains("<unattend") && raw.contains("</unattend>") && raw.contains("<settings pass=")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_wue_generates_nothing() {
        assert_eq!(generate_unattend_xml(&WindowsUserExperience::default(), Architecture::Amd64).unwrap(), None);
        assert!(!needs_winpe_pass(&WindowsUserExperience::default()));
    }

    #[test]
    fn sanitizes_and_rejects_usernames() {
        assert_eq!(validate_and_sanitize_username("  A/B\\C:D  ").unwrap(), "A_B_C_D");
        assert!(validate_and_sanitize_username("Administrator").is_err());
        assert!(validate_and_sanitize_username("ADMINISTRATEUR").is_err());
        assert!(validate_and_sanitize_username("   ").is_err());
    }

    /// The `windowsPE` pass of `xml`, or "" when there is none.
    fn winpe_pass(xml: &str) -> &str {
        let Some(start) = xml.find("<settings pass=\"windowsPE\">") else {
            return "";
        };
        let end = xml[start..].find("</settings>").unwrap() + start;
        &xml[start..end]
    }

    #[test]
    fn ventoy_xml_always_has_one_winpe_setup_component_with_product_key() {
        let mut local_only = WindowsUserExperience::default();
        local_only.bypass_online_account = true;
        local_only.create_local_account = true;
        local_only.local_username = "gatetest".into();
        local_only.disable_data_collection = true;
        assert!(!needs_winpe_pass(&local_only));

        let mut with_bypass = local_only.clone();
        with_bypass.bypass_tpm_secureboot_ram = true;

        for (wue, arch) in [
            (&local_only, Architecture::Amd64),
            (&local_only, Architecture::Arm64),
            (&with_bypass, Architecture::Amd64),
        ] {
            let xml = generate_ventoy_unattend_xml(wue, arch).unwrap().unwrap();
            let pe = winpe_pass(&xml);
            assert_eq!(
                pe.matches("name=\"Microsoft-Windows-Setup\"").count(),
                1,
                "{xml}"
            );
            assert_eq!(pe.matches("<ProductKey>").count(), 1, "{xml}");
            assert!(pe.contains("<Key />"), "{xml}");
            assert!(pe.contains(&format!("processorArchitecture=\"{}\"", arch.xml_name())));
            // The rest of the answer file is the same as for a normal write.
            assert!(xml.contains("<Name>gatetest</Name>"));
            assert!(xml.contains("BypassNRO"));
        }

        // The minimal pass adds nothing beyond the product key.
        let minimal = generate_ventoy_unattend_xml(&local_only, Architecture::Amd64)
            .unwrap()
            .unwrap();
        assert!(!winpe_pass(&minimal).contains("AcceptEula"));
        assert!(!winpe_pass(&minimal).contains("RunSynchronous"));
    }

    #[test]
    fn normal_xml_keeps_winpe_pass_optional() {
        let mut wue = WindowsUserExperience::default();
        wue.create_local_account = true;
        wue.local_username = "user".into();
        let xml = generate_unattend_xml(&wue, Architecture::Amd64).unwrap().unwrap();
        assert_eq!(winpe_pass(&xml), "");
    }

    #[test]
    fn ventoy_xml_refuses_options_that_need_the_media_or_vtoyefi() {
        let mut wue = WindowsUserExperience::default();
        wue.use_ms2023_bootloaders = true;
        assert!(generate_ventoy_unattend_xml(&wue, Architecture::Amd64).is_err());
        let mut wue = WindowsUserExperience::default();
        wue.silent_install = true;
        assert!(generate_ventoy_unattend_xml(&wue, Architecture::Amd64).is_err());
        assert_eq!(
            generate_ventoy_unattend_xml(&WindowsUserExperience::default(), Architecture::Amd64)
                .unwrap(),
            None
        );
    }

    fn custom_file(tag: &str, xml: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("rufix-custom-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("unattend.xml");
        std::fs::write(&path, xml).unwrap();
        path
    }

    const OOBE_ONLY: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<unattend xmlns="urn:schemas-microsoft-com:unattend">
  <settings pass="oobeSystem">
    <component name="Microsoft-Windows-Shell-Setup" processorArchitecture="arm64" publicKeyToken="31bf3856ad364e35" language="neutral" versionScope="nonSxS">
      <OOBE><HideEULAPage>true</HideEULAPage></OOBE>
    </component>
  </settings>
</unattend>
"#;

    #[test]
    fn custom_answer_file_is_used_verbatim_and_placed_by_its_passes() {
        let path = custom_file("verbatim", OOBE_ONLY);
        let mut wue = WindowsUserExperience::default();
        wue.custom_unattend = Some(path.clone());
        assert!(wue.any_active());
        assert!(!wue.builtin_options_active());
        assert!(!needs_winpe_pass(&wue));
        assert_eq!(generate_unattend_xml(&wue, Architecture::Amd64).unwrap().unwrap(), OOBE_ONLY);

        let with_pe = OOBE_ONLY.replace("oobeSystem", "windowsPE");
        std::fs::write(&path, &with_pe).unwrap();
        assert!(needs_winpe_pass(&wue));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn ventoy_adds_minimal_winpe_pass_to_custom_file_in_its_own_arch() {
        let path = custom_file("ventoy", OOBE_ONLY);
        let mut wue = WindowsUserExperience::default();
        wue.custom_unattend = Some(path.clone());
        let xml = generate_ventoy_unattend_xml(&wue, Architecture::Amd64).unwrap().unwrap();
        assert!(check_custom_unattend(&xml).unwrap(), "{xml}");
        let pe = winpe_pass(&xml);
        assert!(pe.contains("<Key />"));
        assert!(pe.contains("processorArchitecture=\"arm64\""), "{xml}");
        assert!(xml.contains("<HideEULAPage>true</HideEULAPage>"));
        // A file that already has a windowsPE pass is left alone.
        let with_pe = xml.clone();
        std::fs::write(&path, &with_pe).unwrap();
        assert_eq!(generate_ventoy_unattend_xml(&wue, Architecture::Amd64).unwrap().unwrap(), with_pe);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn custom_answer_file_is_checked_and_exclusive() {
        let mut wue = WindowsUserExperience::default();
        wue.custom_unattend = Some(custom_file("broken", "<unattend><settings></unattend>"));
        assert!(generate_unattend_xml(&wue, Architecture::Amd64).is_err());
        wue.custom_unattend = Some(custom_file("html", "<html><body/></html>"));
        let err = generate_unattend_xml(&wue, Architecture::Amd64).unwrap_err();
        assert!(format!("{err:#}").contains("not <unattend>"), "{err:#}");
        wue.custom_unattend = Some(custom_file("excl", OOBE_ONLY));
        wue.create_local_account = true;
        wue.local_username = "user".into();
        assert!(generate_unattend_xml(&wue, Architecture::Amd64).is_err());
        wue.custom_unattend = Some(std::path::PathBuf::from("/nonexistent/unattend.xml"));
        wue.create_local_account = false;
        assert!(generate_unattend_xml(&wue, Architecture::Amd64).is_err());
    }

    #[test]
    fn computer_name_rules() {
        assert_eq!(validate_computer_name("  WORK-PC-01 ").unwrap(), "WORK-PC-01");
        assert!(validate_computer_name("").is_err());
        assert!(validate_computer_name("A-NAME-THAT-IS-TOO-LONG").is_err());
        assert!(validate_computer_name("my pc").is_err());
        assert!(validate_computer_name("pc_1").is_err());
        assert!(validate_computer_name("12345").is_err());
    }

    #[test]
    fn computer_name_and_custom_commands_land_in_the_right_passes() {
        let mut wue = WindowsUserExperience::default();
        wue.computer_name = Some("WORK-PC".into());
        wue.setup_commands = vec!["reg add HKLM\\Software\\Test /v A /t REG_DWORD /d 1 /f".into()];
        wue.first_logon_commands = vec!["cmd /c echo a&b > %TEMP%\\x.txt".into(), "   ".into()];
        assert!(wue.any_active());
        let xml = generate_unattend_xml(&wue, Architecture::Amd64).unwrap().unwrap();
        assert!(check_custom_unattend(&xml).is_ok(), "generated XML must parse: {xml}");
        let specialize = &xml[xml.find("pass=\"specialize\"").unwrap()..xml.find("pass=\"oobeSystem\"").unwrap()];
        assert!(specialize.contains("<ComputerName>WORK-PC</ComputerName>"));
        assert!(specialize.contains("Software\\Test"));
        let oobe = &xml[xml.find("pass=\"oobeSystem\"").unwrap()..];
        assert!(oobe.contains("echo a&amp;b"), "commands are XML-escaped: {oobe}");
        assert_eq!(oobe.matches("<SynchronousCommand").count(), 1, "blank commands are dropped");

        wue.computer_name = Some("bad name".into());
        assert!(generate_unattend_xml(&wue, Architecture::Amd64).is_err());
    }

    #[test]
    fn s_mode_conflict_errors_in_xml_generator() {
        let mut wue = WindowsUserExperience::default();
        wue.force_s_mode = true;
        wue.bypass_online_account = true;
        assert!(generate_unattend_xml(&wue, Architecture::Amd64).is_err());
    }
}
