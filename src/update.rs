//! Update checker: tells the user a newer Rufix release exists. It never
//! downloads or installs anything.
//!
//! One request to GitHub's public "latest release" endpoint (drafts and
//! pre-releases are excluded there). Set `RUFIX_NO_UPDATE_CHECK=1` to turn it
//! off everywhere.

use crate::download::http_get;
use anyhow::{Context, Result};
use std::cmp::Ordering;

/// The project's home page, shown in the app and on Ventoy drives.
pub const PROJECT_URL: &str = "https://larpenterprises.github.io";
/// The same address without the scheme, for places that only show text.
pub const PROJECT_HOST: &str = "larpenterprises.github.io";
pub const RELEASES_URL: &str = "https://github.com/LarpEnterprises/rufix/releases";
const LATEST_API: &str = "https://api.github.com/repos/LarpEnterprises/rufix/releases/latest";

/// The version of this build.
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// A release newer than this build.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Update {
    pub version: String,
    pub url: String,
}

/// True when the user turned update checks off.
pub fn disabled() -> bool {
    std::env::var("RUFIX_NO_UPDATE_CHECK").is_ok_and(|v| !v.is_empty() && v != "0")
}

/// Compare two SemVer versions (`v` prefix allowed). A pre-release sorts
/// before its release (`0.3.1-dev.1` < `0.3.1`). `None` if either is malformed.
pub fn compare_versions(a: &str, b: &str) -> Option<Ordering> {
    fn parse(v: &str) -> Option<([u64; 3], Option<Vec<String>>)> {
        let v = v.trim().trim_start_matches('v');
        let v = v.split('+').next()?;
        let (core, pre) = match v.split_once('-') {
            Some((c, p)) => (c, Some(p.split('.').map(str::to_string).collect())),
            None => (v, None),
        };
        let mut nums = core.split('.').map(|n| n.parse::<u64>().ok());
        let out = [nums.next()??, nums.next()??, nums.next()??];
        nums.next().is_none().then_some((out, pre))
    }
    let (ca, pa) = parse(a)?;
    let (cb, pb) = parse(b)?;
    Some(ca.cmp(&cb).then_with(|| match (pa, pb) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(x), Some(y)) => {
            for (i, j) in x.iter().zip(&y) {
                let ord = match (i.parse::<u64>(), j.parse::<u64>()) {
                    (Ok(m), Ok(n)) => m.cmp(&n),
                    (Ok(_), Err(_)) => Ordering::Less,
                    (Err(_), Ok(_)) => Ordering::Greater,
                    (Err(_), Err(_)) => i.cmp(j),
                };
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            x.len().cmp(&y.len())
        }
    }))
}

/// Read GitHub's latest-release reply and return it if it is newer than `current`.
pub fn parse_latest(json: &str, current: &str) -> Result<Option<Update>> {
    let value: serde_json::Value = serde_json::from_str(json).context("GitHub's reply is not valid JSON")?;
    let tag = value["tag_name"].as_str().context("GitHub's reply names no release")?;
    let url = value["html_url"].as_str().unwrap_or(RELEASES_URL);
    let newer = compare_versions(tag, current) == Some(Ordering::Greater);
    Ok(newer.then(|| Update { version: tag.trim_start_matches('v').to_string(), url: url.to_string() }))
}

/// Ask GitHub for the latest release. `Ok(None)` means this build is current
/// (or checks are turned off).
pub fn check() -> Result<Option<Update>> {
    if disabled() {
        return Ok(None);
    }
    parse_latest(&http_get(LATEST_API)?, CURRENT_VERSION)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orders_versions_like_semver() {
        use Ordering::*;
        assert_eq!(compare_versions("v0.4.0", "0.3.1-dev.1"), Some(Greater));
        assert_eq!(compare_versions("0.3.1", "0.3.1-dev.1"), Some(Greater));
        assert_eq!(compare_versions("0.3.0", "0.3.1-dev.1"), Some(Less));
        assert_eq!(compare_versions("0.3.1-dev.10", "0.3.1-dev.9"), Some(Greater));
        assert_eq!(compare_versions("1.0.0", "v1.0.0"), Some(Equal));
        assert_eq!(compare_versions("nightly", "0.3.0"), None);
    }

    #[test]
    fn reports_only_newer_releases() {
        let reply = r#"{"tag_name":"v0.4.0","html_url":"https://github.com/LarpEnterprises/rufix/releases/tag/v0.4.0"}"#;
        let update = parse_latest(reply, "0.3.1-dev.1").unwrap().unwrap();
        assert_eq!(update.version, "0.4.0");
        assert!(update.url.ends_with("/v0.4.0"));
        assert_eq!(parse_latest(reply, "0.4.0").unwrap(), None);
        assert_eq!(parse_latest(r#"{"tag_name":"v0.3.0"}"#, "0.3.1-dev.1").unwrap(), None);
        assert!(parse_latest(r#"{"message":"Not Found"}"#, "0.3.0").is_err());
    }
}
