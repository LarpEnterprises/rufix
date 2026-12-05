//! Portable `.rufix.json` job configurations.
//!
//! A config file holds every option of a [`RufusJobConfig`] so a job can be
//! saved, shared and repeated. It deliberately never carries the target
//! drive, dry-run, or the silent-install wipe confirmation: a file someone
//! sends you can't pick a drive or pre-approve erasing a disk.
//!
//! ```json
//! { "rufix-config": 1, "written-by": "rufix 0.4.0", "config": { ... } }
//! ```

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;

use crate::options::RufusJobConfig;

/// Format version written by this build. Files with a higher number are
/// refused instead of being half-understood.
pub const CONFIG_FORMAT_VERSION: u32 = 1;

/// Conventional file extension (without the leading dot).
pub const CONFIG_EXTENSION: &str = "rufix.json";

#[derive(Serialize, Deserialize)]
struct ConfigFile {
    #[serde(rename = "rufix-config")]
    format: u32,
    #[serde(rename = "written-by", default)]
    written_by: String,
    config: RufusJobConfig,
}

/// Clear the fields a config file must never carry.
fn strip_job_only_fields(cfg: &mut RufusJobConfig) {
    cfg.device_path.clear();
    cfg.dry_run = false;
    cfg.confirm_silent_wipe = false;
}

/// Serialize `cfg` as a `.rufix.json` document (pretty-printed, trailing newline).
pub fn to_json(cfg: &RufusJobConfig) -> String {
    let mut config = cfg.clone();
    strip_job_only_fields(&mut config);
    let file = ConfigFile {
        format: CONFIG_FORMAT_VERSION,
        written_by: format!("rufix {}", env!("CARGO_PKG_VERSION")),
        config,
    };
    let mut out = serde_json::to_string_pretty(&file).expect("job config is plain JSON");
    out.push('\n');
    out
}

/// Parse a `.rufix.json` document. Missing options take their defaults, so
/// files written by older versions (or by hand) still load.
pub fn from_json(text: &str) -> Result<RufusJobConfig> {
    let value: serde_json::Value =
        serde_json::from_str(text).context("not a valid JSON document")?;
    let format = value
        .get("rufix-config")
        .and_then(|v| v.as_u64())
        .context("not a Rufix config file (no \"rufix-config\" version field)")?;
    if format > u64::from(CONFIG_FORMAT_VERSION) {
        bail!(
            "this config file uses format {format}, but this Rufix only reads up to format {CONFIG_FORMAT_VERSION}; update Rufix"
        );
    }
    let file: ConfigFile = serde_json::from_value(value).context("invalid Rufix config")?;
    let mut cfg = file.config;
    strip_job_only_fields(&mut cfg);
    Ok(cfg)
}

/// Write `cfg` to `path` as a `.rufix.json` file.
pub fn save(cfg: &RufusJobConfig, path: &Path) -> Result<()> {
    std::fs::write(path, to_json(cfg))
        .with_context(|| format!("failed to write {}", path.display()))
}

/// Read a `.rufix.json` file.
pub fn load(path: &Path) -> Result<RufusJobConfig> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("failed to read {}", path.display()))?;
    from_json(&text).with_context(|| format!("{}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::options::{BootSelection, FileSystem, PartitionScheme};
    use std::path::PathBuf;

    fn sample() -> RufusJobConfig {
        let mut cfg = RufusJobConfig {
            device_path: "/dev/sdb".into(),
            boot_selection: BootSelection::Ventoy,
            partition_scheme: PartitionScheme::Gpt,
            file_system: FileSystem::Exfat,
            volume_label: "Ventoy".into(),
            ventoy_images: vec![PathBuf::from("/isos/Win11.iso")],
            dry_run: true,
            confirm_silent_wipe: true,
            ..Default::default()
        };
        cfg.wue.create_local_account = true;
        cfg.wue.local_username = "user".into();
        cfg.wue.bypass_online_account = true;
        cfg
    }

    #[test]
    fn round_trips_everything_except_job_only_fields() {
        let cfg = sample();
        let loaded = from_json(&to_json(&cfg)).unwrap();
        let mut expected = cfg.clone();
        expected.device_path.clear();
        expected.dry_run = false;
        expected.confirm_silent_wipe = false;
        assert_eq!(loaded, expected);
    }

    #[test]
    fn never_writes_the_target_drive_or_wipe_confirmation() {
        let json = to_json(&sample());
        assert!(!json.contains("/dev/sdb"), "{json}");
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(v["rufix-config"], CONFIG_FORMAT_VERSION);
        assert_eq!(v["config"]["confirm-silent-wipe"], false);
        assert_eq!(v["config"]["dry-run"], false);
    }

    #[test]
    fn hand_edited_file_cannot_smuggle_in_drive_or_confirmation() {
        let text = r#"{"rufix-config": 1, "config": {
            "device-path": "/dev/sda", "confirm-silent-wipe": true, "dry-run": true,
            "volume-label": "HANDMADE" }}"#;
        let cfg = from_json(text).unwrap();
        assert!(cfg.device_path.is_empty());
        assert!(!cfg.confirm_silent_wipe);
        assert!(!cfg.dry_run);
        assert_eq!(cfg.volume_label, "HANDMADE");
    }

    #[test]
    fn partial_file_takes_defaults() {
        let cfg = from_json(r#"{"rufix-config": 1, "config": {"boot-selection": "ventoy"}}"#)
            .unwrap();
        assert_eq!(cfg.boot_selection, BootSelection::Ventoy);
        assert_eq!(cfg.volume_label, RufusJobConfig::default().volume_label);
        assert!(cfg.ventoy_secure_boot);
    }

    #[test]
    fn refuses_newer_format_and_foreign_json() {
        let err = from_json(r#"{"rufix-config": 2, "config": {}}"#).unwrap_err();
        assert!(err.to_string().contains("update Rufix"), "{err}");
        assert!(from_json(r#"{"config": {}}"#).is_err());
        assert!(from_json("not json").is_err());
    }

    #[test]
    fn save_and_load_files() {
        let dir = std::env::temp_dir().join(format!("rufix-cfg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("job.rufix.json");
        save(&sample(), &path).unwrap();
        assert_eq!(load(&path).unwrap().volume_label, "Ventoy");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
