use crate::profile::{DebloatLevel, DiskMode, LocalAccount, PrivacyLevel, RufixProfile};
use anyhow::Result;
use std::io::{self, Write};

/// Interactive plain-language wizard matching the Rufix README flow:
/// 1. Base preset
/// 2. Who's using this PC? (username, password, auto-logon)
/// 3. How clean do you want it? (Stock / Debloated / Minimal)
/// 4. Privacy? (Default / Strict)
/// 5. Wipe the whole disk? (Interactive vs Auto-wipe GPT)
/// 6. Safety filename mode (`notautounattend.xml`)
pub fn run_interactive_wizard() -> Result<RufixProfile> {
    println!("=== Rufix Unattended Setup Wizard ===\n");
    println!("Choose a starting preset:");
    println!("  1) just-works       — Win11 bypasses + local account, otherwise stock");
    println!("  2) clean-private    — Debloated + strict privacy + no ads");
    println!("  3) gaming-rig       — Clean & private + Fast Startup off + performance visuals");
    println!("  4) virtual-machine  — Minimal + Core Isolation off + VM guest tools hook");
    println!("  5) hands-off        — Fully automatic reinstall (auto-wipes Disk 0)");

    let preset_choice = prompt_default("Preset [1-5]", "2")?;
    let mut profile = match preset_choice.as_str() {
        "1" | "just-works" => RufixProfile::preset_just_works(),
        "2" | "clean-private" => RufixProfile::preset_clean_private(),
        "3" | "gaming-rig" => RufixProfile::preset_gaming_rig(),
        "4" | "virtual-machine" | "vm" => RufixProfile::preset_virtual_machine(),
        "5" | "hands-off" => RufixProfile::preset_hands_off(),
        _ => RufixProfile::preset_clean_private(),
    };

    println!("\n-- Who's using this PC? --");
    let default_user = profile
        .account
        .as_ref()
        .map(|a| a.username.as_str())
        .unwrap_or("User");
    let username = prompt_default("Local account username", default_user)?;
    let password = prompt_default("Password (leave empty for none)", "")?;
    let auto_logon = prompt_yes_no("Automatically log in on first boot?", true)?;
    profile.account = Some(LocalAccount {
        username,
        password,
        administrator: true,
        auto_logon,
    });

    println!("\n-- How clean do you want it? --");
    println!("  1) Stock      (keep default Windows apps)");
    println!("  2) Debloated  (remove Bing, Solitaire, Teams, Clipchamp, etc.)");
    println!("  3) Minimal    (remove almost all optional preinstalled apps)");
    let default_debloat = match profile.debloat {
        DebloatLevel::Stock => "1",
        DebloatLevel::Debloated => "2",
        DebloatLevel::Minimal => "3",
    };
    profile.debloat = match prompt_default("Cleanliness [1-3]", default_debloat)?.as_str() {
        "1" => DebloatLevel::Stock,
        "3" => DebloatLevel::Minimal,
        _ => DebloatLevel::Debloated,
    };

    println!("\n-- Privacy? --");
    println!("  1) Default");
    println!("  2) Strict (telemetry off, ads/suggestions off, advertising ID off)");
    let default_privacy = match profile.privacy {
        PrivacyLevel::Default => "1",
        PrivacyLevel::Strict => "2",
    };
    profile.privacy = match prompt_default("Privacy [1-2]", default_privacy)?.as_str() {
        "1" => PrivacyLevel::Default,
        _ => PrivacyLevel::Strict,
    };

    println!("\n-- Wipe the whole disk automatically? --");
    let default_wipe = profile.disk_mode == DiskMode::AutoWipeGpt;
    let auto_wipe = prompt_yes_no(
        "DANGER: Automatically wipe Disk 0 and partition GPT during setup?",
        default_wipe,
    )?;
    profile.disk_mode = if auto_wipe {
        DiskMode::AutoWipeGpt
    } else {
        DiskMode::Interactive
    };

    profile.safe_filename_mode = prompt_yes_no(
        "Enable safety filename mode (write `notautounattend.xml` instead of `autounattend.xml`)?",
        false,
    )?;

    profile.name = "custom-wizard".into();

    println!("\n=== Plain-English Review ===");
    for line in profile.plain_english_summary() {
        println!("  • {}", line);
    }
    println!();

    Ok(profile)
}

fn prompt_default(label: &str, default: &str) -> Result<String> {
    if default.is_empty() {
        print!("{}: ", label);
    } else {
        print!("{} [{}]: ", label, default);
    }
    io::stdout().flush()?;
    let mut input = String::new();
    io::stdin().read_line(&mut input)?;
    let trimmed = input.trim();
    if trimmed.is_empty() {
        Ok(default.to_string())
    } else {
        Ok(trimmed.to_string())
    }
}

fn prompt_yes_no(label: &str, default: bool) -> Result<bool> {
    let hint = if default { "Y/n" } else { "y/N" };
    print!("{} [{}]: ", label, hint);
    io::stdout().flush()?;
    let mut input = String::new();
    io::stdin().read_line(&mut input)?;
    let trimmed = input.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        Ok(default)
    } else {
        Ok(trimmed == "y" || trimmed == "yes")
    }
}
