//! Bundled database of official Windows ISO SHA-256 values.
//!
//! Microsoft publishes a "Verify your download" table on each software-download
//! page. Those values live in `data/windows-iso-sha256.json`, embedded at build
//! time, so a downloaded or user-supplied ISO can be checked offline. The docs
//! (docs/downloads.md, "Updating the checksum database") explain how to refresh the table.

use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

const DB_JSON: &str = include_str!("../data/windows-iso-sha256.json");

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IsoEntry {
    /// File name Microsoft serves the ISO as, when known. `None` when the
    /// table was captured without a matching download link.
    pub file_name: Option<String>,
    /// Lower-case hex SHA-256.
    pub sha256: String,
    /// Human-readable product, e.g. `Windows 11 26H2`.
    pub product: String,
    /// `11` or `10`.
    pub release: String,
    /// The download API's `LocalizedLanguage`, e.g. `English (United States)`.
    pub language: String,
    /// `x64` or `arm64`.
    pub arch: String,
    /// Build from the SKU's `ProductDisplayName`, e.g. `26300.9457`.
    pub build: String,
}

impl IsoEntry {
    /// A short label, e.g. `Windows 11 26H2 English (United States) x64`.
    pub fn label(&self) -> String {
        match &self.file_name {
            Some(name) => name.clone(),
            None => format!("{} {} {}", self.product, self.language, self.arch),
        }
    }
}

#[derive(Deserialize)]
struct DbFile {
    entries: Vec<IsoEntry>,
}

/// Parse a checksum database document (the bundled one, or a candidate update).
pub fn parse_db(json: &str) -> serde_json::Result<Vec<IsoEntry>> {
    let mut entries = serde_json::from_str::<DbFile>(json)?.entries;
    for entry in &mut entries {
        entry.sha256.make_ascii_lowercase();
    }
    Ok(entries)
}

/// Every bundled entry.
pub fn entries() -> &'static [IsoEntry] {
    static DB: OnceLock<Vec<IsoEntry>> = OnceLock::new();
    DB.get_or_init(|| parse_db(DB_JSON).expect("data/windows-iso-sha256.json is valid"))
}

pub fn lookup_sha256(sha256: &str) -> Option<&'static IsoEntry> {
    entries().iter().find(|e| e.sha256.eq_ignore_ascii_case(sha256.trim()))
}

pub fn lookup_file_name(name: &str) -> Option<&'static IsoEntry> {
    entries()
        .iter()
        .find(|e| e.file_name.as_deref().is_some_and(|f| f.eq_ignore_ascii_case(name)))
}

/// The entry for one exact download selection. The build must match too:
/// Microsoft refreshes ISOs, and a newer build than the table must not look
/// like a tampered file.
pub fn lookup_selection(release: &str, language: &str, arch: &str, build: &str) -> Option<&'static IsoEntry> {
    entries().iter().find(|e| {
        e.release == release
            && e.language.eq_ignore_ascii_case(language)
            && e.arch.eq_ignore_ascii_case(arch)
            && e.build == build
    })
}

/// Result of checking a hash against the database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// The hash is an official one.
    Match(&'static IsoEntry),
    /// We know which official file this should be, and the hash is different.
    Mismatch { expected: &'static IsoEntry },
    /// Nothing to compare against.
    Unknown,
}

/// Check `sha256`. `expected` is the entry the file is supposed to be (from
/// its file name or download selection); without one, any official hash
/// matches and anything else is [`Verdict::Unknown`].
pub fn verify(sha256: &str, expected: Option<&'static IsoEntry>) -> Verdict {
    match expected {
        Some(entry) if entry.sha256.eq_ignore_ascii_case(sha256.trim()) => Verdict::Match(entry),
        Some(entry) => Verdict::Mismatch { expected: entry },
        None => lookup_sha256(sha256).map_or(Verdict::Unknown, Verdict::Match),
    }
}

/// One-line description for `inspect --hash` and the GUI checksums modal.
pub fn describe(sha256: &str) -> String {
    match lookup_sha256(sha256) {
        Some(entry) => format!("matches official {}", entry.label()),
        None => "not in database".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EN_X64: &str = "bd4307df32bc8af33b39ccecb1174aeb345386630f89a2b86c7a4e36b55ea650";

    #[test]
    fn bundled_db_is_well_formed() {
        let all = entries();
        assert!(all.len() >= 76);
        let mut seen = std::collections::HashSet::new();
        for e in all {
            assert_eq!(e.sha256.len(), 64, "{e:?}");
            assert!(e.sha256.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()));
            assert!(seen.insert(e.sha256.clone()), "duplicate hash {}", e.sha256);
            assert!(e.arch == "x64" || e.arch == "arm64");
            assert!(e.release == "11" || e.release == "10");
        }
    }

    #[test]
    fn lookup_by_hash_is_case_insensitive() {
        let e = lookup_sha256(&EN_X64.to_uppercase()).unwrap();
        assert_eq!(e.language, "English (United States)");
        assert_eq!(e.arch, "x64");
        assert_eq!(describe(EN_X64), "matches official Windows 11 26H2 English (United States) x64");
        assert_eq!(describe(&"0".repeat(64)), "not in database");
    }

    #[test]
    fn selection_requires_matching_build() {
        assert!(lookup_selection("11", "english (united states)", "x64", "26300.9457").is_some());
        assert!(lookup_selection("11", "English (United States)", "x64", "26300.9999").is_none());
        assert!(lookup_selection("10", "English (United States)", "x64", "26300.9457").is_none());
    }

    #[test]
    fn verify_reports_mismatch_against_expected_entry() {
        let expected = lookup_selection("11", "English (United States)", "x64", "26300.9457");
        assert!(matches!(verify(EN_X64, expected), Verdict::Match(_)));
        let bad = "f".repeat(64);
        assert!(matches!(verify(&bad, expected), Verdict::Mismatch { .. }));
        assert_eq!(verify(&bad, None), Verdict::Unknown);
        assert!(matches!(verify(EN_X64, None), Verdict::Match(_)));
    }

    #[test]
    fn lookup_by_file_name_uses_named_entries() {
        let json = r#"{"entries":[{"file_name":"Win11_X_English_x64.iso","sha256":"AB","product":"p","release":"11","language":"English (United States)","arch":"x64","build":"1.1"}]}"#;
        let parsed = parse_db(json).unwrap();
        assert_eq!(parsed[0].sha256, "ab");
        assert_eq!(parsed[0].label(), "Win11_X_English_x64.iso");
        assert!(lookup_file_name("no-such.iso").is_none());
    }
}
