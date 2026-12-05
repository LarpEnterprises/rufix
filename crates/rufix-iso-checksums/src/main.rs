//! Regenerate `data/windows-iso-sha256.json` from Microsoft's published tables.
//!
//! ```text
//! cargo run -p rufix-iso-checksums > data/windows-iso-sha256.json
//! ```
//!
//! Reads the "Verify your download" SHA-256 table on the Windows 11 x64 and
//! Arm64 software-download pages, and takes the build and language names from
//! the public SKU listing, so each entry joins to exactly one downloadable SKU.
//! Review the diff before committing.

use std::collections::BTreeSet;
use std::io::Read;
use std::process::Command;

use serde::{Deserialize, Serialize};

const API: &str = "https://www.microsoft.com/software-download-connector/api";
const UA: &str = "Rufix checksum updater (+https://github.com/LarpEnterprises/rufix)";
const PAGES: [(&str, &str); 2] = [
    (
        "https://www.microsoft.com/en-us/software-download/windows11",
        "x64",
    ),
    (
        "https://www.microsoft.com/en-us/software-download/windows11arm64",
        "arm64",
    ),
];

#[derive(Serialize)]
struct Document {
    _comment: &'static str,
    entries: Vec<Entry>,
}

#[derive(Serialize)]
struct Entry {
    file_name: Option<String>,
    sha256: String,
    product: String,
    release: String,
    language: String,
    arch: String,
    build: String,
}

#[derive(Deserialize)]
struct SkuResponse {
    #[serde(rename = "Skus")]
    skus: Vec<Sku>,
}

#[derive(Deserialize)]
struct Sku {
    #[serde(rename = "ProductDisplayName")]
    display_name: String,
    #[serde(rename = "LocalizedLanguage")]
    language: String,
}

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let mut entries = Vec::new();
    for (page, arch) in PAGES {
        let html = get(page)?;
        let edition =
            edition_id(&html).ok_or_else(|| format!("{page}: product edition not found"))?;
        let version = version_tag(&html).ok_or_else(|| format!("{page}: version not found"))?;

        let sku_url = format!(
            "{API}/getskuinformationbyproductedition?profile=606624d44113\
             &ProductEditionId={edition}&SKU=undefined&friendlyFileName=undefined\
             &Locale=en-US&sessionID={}",
            uuid4()
        );
        let sku_json = get(&sku_url)?;
        let skus: SkuResponse = serde_json::from_str(&sku_json)
            .map_err(|error| format!("{page}: bad SKU response: {error}"))?;

        let mut builds = BTreeSet::new();
        let mut names = BTreeSet::new();
        for sku in &skus.skus {
            let build = build_of(&sku.display_name)
                .ok_or_else(|| format!("{page}: no build in {:?}", sku.display_name))?;
            builds.insert(build);
            names.insert(sku.language.clone());
        }
        let build = match builds.len() {
            1 => builds.into_iter().next().unwrap(),
            _ => return Err(format!("{page}: expected one build, got {builds:?}")),
        };

        let rows = table_rows(&html);
        for (label, sha256) in &rows {
            let language = language_name(label);
            if !names.contains(&language) {
                return Err(format!("{page}: table language {language:?} has no SKU"));
            }
            entries.push(Entry {
                file_name: None,
                sha256: sha256.clone(),
                product: format!("Windows 11 {version}"),
                release: "11".to_string(),
                language,
                arch: arch.to_string(),
                build: build.clone(),
            });
        }
        if rows.len() != skus.skus.len() {
            return Err(format!(
                "{page}: {} table rows for {} SKUs",
                rows.len(),
                skus.skus.len()
            ));
        }
    }

    entries.sort_by(|a, b| (&a.arch, &a.language).cmp(&(&b.arch, &b.language)));
    let document = Document {
        _comment: "Official SHA-256 values Microsoft publishes under 'Verify your download' on \
                   https://www.microsoft.com/en-us/software-download/windows11 and /windows11arm64. \
                   Languages use the download API's LocalizedLanguage names. \
                   Regenerate with `cargo run -p rufix-iso-checksums`; see docs/downloads.md \
                   'Updating the checksum database'.",
        entries,
    };
    let json = serde_json::to_string_pretty(&document)
        .map_err(|error| format!("could not serialise the table: {error}"))?;
    println!("{json}");
    Ok(())
}

fn get(url: &str) -> Result<String, String> {
    let output = Command::new("curl")
        .args(["-fsSL", "--max-time", "60", "-A", UA, url])
        .output()
        .map_err(|error| format!("could not run curl: {error}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("{url}: curl failed: {}", stderr.trim()));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Product edition id behind the page's "Select Windows 11 ISOs" dropdown.
/// The first option is a placeholder (`value="null"`), so keep looking until a
/// numeric id shows up.
fn edition_id(html: &str) -> Option<String> {
    let marker = "id=\"product-edition\"";
    let mut rest = &html[html.find(marker)?..];
    let option = "<option value=\"";
    loop {
        let start = rest.find(option)? + option.len();
        rest = &rest[start..];
        let end = rest.find('"')?;
        let value = &rest[..end];
        if !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()) {
            return Some(value.to_string());
        }
        rest = &rest[end..];
    }
}

/// Release tag such as `26H2`.
fn version_tag(html: &str) -> Option<String> {
    let marker = "Version ";
    let start = html.find(marker)? + marker.len();
    let bytes = html.as_bytes();
    let is_digit = |index: usize| bytes.get(index).is_some_and(u8::is_ascii_digit);
    if is_digit(start)
        && is_digit(start + 1)
        && bytes.get(start + 2) == Some(&b'H')
        && is_digit(start + 3)
    {
        Some(html[start..start + 4].to_string())
    } else {
        None
    }
}

/// Build number such as `26300.9457` inside a SKU display name.
fn build_of(name: &str) -> Option<String> {
    let bytes = name.as_bytes();
    let mut index = 0;
    while index + 6 < bytes.len() {
        let five_digits = bytes[index..index + 5]
            .iter()
            .all(|byte| byte.is_ascii_digit());
        if five_digits && bytes[index + 5] == b'.' && bytes[index + 6].is_ascii_digit() {
            let mut end = index + 6;
            while end < bytes.len() && bytes[end].is_ascii_digit() {
                end += 1;
            }
            return Some(name[index..end].to_string());
        }
        index += 1;
    }
    None
}

/// Language as the download API names it.
fn language_name(label: &str) -> String {
    let collapsed = label.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = collapsed.strip_suffix(" 64-bit").unwrap_or(&collapsed);
    if trimmed == "English" {
        "English (United States)".to_string()
    } else {
        trimmed.to_string()
    }
}

/// The `<tr><td>label</td><td>sha256</td></tr>` rows of the verify table.
fn table_rows(html: &str) -> Vec<(String, String)> {
    let mut rows = Vec::new();
    let mut rest = html;
    while let Some(start) = rest.find("<tr><td>") {
        rest = &rest[start + "<tr><td>".len()..];
        let Some(middle) = rest.find("</td><td>") else {
            break;
        };
        let label = &rest[..middle];
        rest = &rest[middle + "</td><td>".len()..];
        let Some(end) = rest.find("</td></tr>") else {
            break;
        };
        let sha256 = &rest[..end];
        if sha256.len() == 64 && sha256.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            rows.push((label.to_string(), sha256.to_ascii_lowercase()));
        }
        rest = &rest[end + "</td></tr>".len()..];
    }
    rows
}

fn uuid4() -> String {
    let mut bytes = [0u8; 16];
    let filled = std::fs::File::open("/dev/urandom")
        .and_then(|mut file| file.read_exact(&mut bytes))
        .is_ok();
    if !filled {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let pid = std::process::id() as u128;
        let seed = nanos ^ (pid << 64);
        for (index, byte) in bytes.iter_mut().enumerate() {
            *byte = (seed >> ((index % 16) * 8)) as u8;
        }
    }
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex = |slice: &[u8]| {
        slice
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    };
    format!(
        "{}-{}-{}-{}-{}",
        hex(&bytes[0..4]),
        hex(&bytes[4..6]),
        hex(&bytes[6..8]),
        hex(&bytes[8..10]),
        hex(&bytes[10..16])
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_edition_and_version() {
        let html = r#"<select id="product-edition" aria-label="Select"><option value="null" selected="selected"><option value="3321">Windows 11</option></select><p>Version 26H2</p>"#;
        assert_eq!(edition_id(html).as_deref(), Some("3321"));
        assert_eq!(version_tag(html).as_deref(), Some("26H2"));
        assert_eq!(edition_id("<html></html>"), None);
    }

    #[test]
    fn finds_the_build() {
        assert_eq!(
            build_of("Windows 11 Pro 26H2 64-bit (build 26300.9457)").as_deref(),
            Some("26300.9457")
        );
        assert_eq!(build_of("Windows 11"), None);
    }

    #[test]
    fn normalises_language_labels() {
        assert_eq!(language_name("English  64-bit"), "English (United States)");
        assert_eq!(
            language_name("Chinese  Simplified 64-bit"),
            "Chinese Simplified"
        );
        assert_eq!(language_name("German"), "German");
    }

    #[test]
    fn parses_table_rows() {
        let sha = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let html = format!(
            "<table><tr><td>English 64-bit</td><td>{sha}</td></tr>\
             <tr><td>German</td><td>{}</td></tr></table>",
            sha.to_uppercase()
        );
        let rows = table_rows(&html);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].1, sha);
        assert_eq!(rows[1].1, sha, "hashes are lower-cased");
        assert!(table_rows("<tr><td>oops</td></tr>").is_empty());
    }

    #[test]
    fn uuid_has_the_right_shape() {
        let id = uuid4();
        assert_eq!(id.len(), 36);
        assert_eq!(id.as_bytes()[8], b'-');
        assert_eq!(id.as_bytes()[13], b'-');
        assert_eq!(id.as_bytes()[14], b'4');
    }
}
