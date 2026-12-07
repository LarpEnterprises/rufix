//! Translations of the app's fixed labels. The key is the English text, so a
//! missing entry simply shows English. Messages built from names or numbers,
//! logs, errors from the engine and the CLI stay in English on purpose: they
//! are what bug reports quote.

use gpui::SharedString;
use std::collections::HashMap;
use std::sync::OnceLock;

const CATALOGS: &[(&str, &str)] = &[
    ("de", include_str!("../locales/de.json")),
    ("es", include_str!("../locales/es.json")),
    ("fr", include_str!("../locales/fr.json")),
    ("it", include_str!("../locales/it.json")),
    ("ja", include_str!("../locales/ja.json")),
    ("pt", include_str!("../locales/pt.json")),
    ("ru", include_str!("../locales/ru.json")),
    ("zh", include_str!("../locales/zh.json")),
];

/// The catalog for a locale name such as `pt_BR.UTF-8`.
fn catalog_for(locale: &str) -> Option<&'static str> {
    let language = locale.split(['_', '-', '.', '@']).next()?;
    // The Chinese catalog is Simplified; don't show it to Traditional readers.
    if language == "zh" && ["TW", "HK", "MO", "Hant"].iter().any(|t| locale.contains(t)) {
        return None;
    }
    CATALOGS.iter().find(|(code, _)| *code == language).map(|(_, json)| *json)
}

/// `RUFIX_LANG` overrides; otherwise the usual POSIX order.
fn system_locale() -> String {
    ["RUFIX_LANG", "LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .find_map(|name| std::env::var(name).ok().filter(|v| !v.is_empty()))
        .unwrap_or_default()
}

pub fn tr(text: impl Into<SharedString>) -> SharedString {
    static ACTIVE: OnceLock<HashMap<String, String>> = OnceLock::new();
    let table = ACTIVE.get_or_init(|| {
        catalog_for(&system_locale())
            .and_then(|json| serde_json::from_str(json).ok())
            .unwrap_or_default()
    });
    let text = text.into();
    match table.get(text.as_ref()) {
        Some(translated) => translated.clone().into(),
        None => text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn keys() -> BTreeSet<String> {
        serde_json::from_str(include_str!("../locales/keys.json")).unwrap()
    }

    #[test]
    fn every_catalog_translates_exactly_the_listed_keys() {
        for (code, json) in CATALOGS {
            let table: HashMap<String, String> = serde_json::from_str(json).unwrap();
            let have: BTreeSet<String> = table.keys().cloned().collect();
            assert_eq!(have, keys(), "{code}");
            assert!(table.values().all(|v| !v.trim().is_empty()), "{code} has an empty entry");
        }
    }

    /// A reworded label would otherwise fall back to English unnoticed.
    #[test]
    fn every_key_is_still_in_the_source() {
        let source = [include_str!("app.rs"), include_str!("components.rs"), include_str!("state.rs")].concat();
        for key in keys() {
            let literal = key.replace('\\', "\\\\").replace('"', "\\\"");
            assert!(source.contains(&format!("\"{literal}\"")), "unused translation key: {key}");
        }
    }

    #[test]
    fn locales_are_matched_by_language() {
        assert!(catalog_for("pt_BR.UTF-8").is_some());
        assert!(catalog_for("de_AT").is_some());
        assert!(catalog_for("zh_CN.UTF-8").is_some());
        assert!(catalog_for("zh_TW.UTF-8").is_none());
        assert!(catalog_for("en_US.UTF-8").is_none());
        assert!(catalog_for("C").is_none());
    }
}
