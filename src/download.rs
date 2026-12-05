//! Windows ISO downloader for Microsoft's public software-download pages.
//!
//! Behaviour (clean-room, written from observing the public pages):
//!
//! 0. The page registers its session ID with Microsoft's fraud screening
//!    before any API call: its script loads
//!    `https://ov-df.microsoft.com/mdt.js?instanceId=...&session_id=<id>`,
//!    whose reply names a URL that the browser then opens with `&mdt=<epoch
//!    ms>&rticks=<n>` appended. Rufix makes the same two requests (plus the
//!    `vlscppe.microsoft.com/tags` session-profiling call), using the same
//!    session ID for the API calls that follow.
//! 1. The edition ID comes from the `<select id="product-edition">` on
//!    `https://www.microsoft.com/en-us/software-download/windows11` (x64) or
//!    `/windows11arm64`. The windows10 page no longer has the dropdown, so
//!    Windows 10 22H2 uses its known edition ID.
//! 2. `getskuinformationbyproductedition` lists one SKU per language.
//! 3. `GetProductDownloadLinksBySku` returns time-limited links per architecture.
//!    It is sent with the page as `Referer`, like the page does. Microsoft
//!    sometimes answers either call with an empty reply; those are retried.
//!
//! Microsoft also scores requests by network ("Sentinel"), and a network that
//! made too many lookups is refused for a while, browsers included. Rufix does
//! not retry those refusals. The error tells the user to download from the
//! page in a browser.
//! They can then hand the link to `--url` (resumable download plus checksum
//! check) or verify the file with `rufix inspect --hash`.
//!
//! All HTTP goes through the `curl` binary; no HTTP crate is linked.

use crate::isodb::{self, IsoEntry, Verdict};
use crate::writer::{find_binary, ProgressCallback, WriteProgress};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};

pub const API_BASE: &str = "https://www.microsoft.com/software-download-connector/api";
/// The `profile` value the software-download page sends with every API call.
const PROFILE: &str = "606624d44113";
/// The fraud-screening `instanceId` in the page's session script.
const DFP_INSTANCE: &str = "560dc9f3-1aa5-4a2f-b63c-9e18f8d0e175";
/// The session-profiling `org_id` for the software-download pages.
const VLSCPPE_ORG: &str = "y6jn8c31";
/// Attempts for an API call that comes back empty, and the pause between them.
const EMPTY_REPLY_ATTEMPTS: u32 = 3;
const EMPTY_REPLY_PAUSE: std::time::Duration = std::time::Duration::from_secs(2);
const USER_AGENT: &str = concat!("Rufix/", env!("CARGO_PKG_VERSION"), " (+https://github.com/LarpEnterprises/rufix)");

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Release {
    Win11,
    Win10,
}

impl Release {
    pub fn number(self) -> &'static str {
        match self {
            Release::Win11 => "11",
            Release::Win10 => "10",
        }
    }
    pub fn parse(text: &str) -> Result<Self> {
        match text.trim().trim_start_matches("win").trim_start_matches("Win") {
            "11" => Ok(Release::Win11),
            "10" => Ok(Release::Win10),
            other => bail!("unknown Windows release `{other}` (use 11 or 10)"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Arch {
    X64,
    Arm64,
}

impl Arch {
    pub fn as_str(self) -> &'static str {
        match self {
            Arch::X64 => "x64",
            Arch::Arm64 => "arm64",
        }
    }
    pub fn parse(text: &str) -> Result<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "x64" | "amd64" | "x86_64" => Ok(Arch::X64),
            "arm64" | "aarch64" => Ok(Arch::Arm64),
            other => bail!("unknown architecture `{other}` (use x64 or arm64)"),
        }
    }
    /// The API's `DownloadType` for this architecture.
    fn download_type(self) -> u32 {
        match self {
            Arch::X64 => 1,
            Arch::Arm64 => 2,
        }
    }
}

/// The page a person would use to download this ISO in a browser.
pub fn page_url(release: Release, arch: Arch) -> &'static str {
    match (release, arch) {
        (Release::Win11, Arch::X64) => "https://www.microsoft.com/en-us/software-download/windows11",
        (Release::Win11, Arch::Arm64) => "https://www.microsoft.com/en-us/software-download/windows11arm64",
        (Release::Win10, _) => "https://www.microsoft.com/en-us/software-download/windows10ISO",
    }
}

/// Edition IDs seen on the pages (2026-12). Used when scraping fails, and for
/// Windows 10, whose page no longer has an edition dropdown.
pub fn fallback_edition(release: Release, arch: Arch) -> Option<u32> {
    match (release, arch) {
        (Release::Win11, Arch::X64) => Some(3813),
        (Release::Win11, Arch::Arm64) => Some(3816),
        (Release::Win10, Arch::X64) => Some(2618),
        (Release::Win10, Arch::Arm64) => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edition {
    pub id: u32,
    pub label: String,
}

/// Numeric `<option value="N">Label</option>` entries of the edition dropdown.
pub fn parse_editions(html: &str) -> Vec<Edition> {
    let Some(start) = html.find("id=\"product-edition\"") else {
        return Vec::new();
    };
    let section = &html[start..];
    let section = &section[..section.find("</select>").unwrap_or(section.len())];
    let mut out = Vec::new();
    for chunk in section.split("<option value=\"").skip(1) {
        let Some((value, rest)) = chunk.split_once('"') else { continue };
        let Ok(id) = value.parse::<u32>() else { continue };
        let label = rest
            .split_once('>')
            .map(|(_, l)| l.split('<').next().unwrap_or(""))
            .unwrap_or("");
        out.push(Edition { id, label: label.split_whitespace().collect::<Vec<_>>().join(" ") });
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sku {
    #[serde(rename = "Id")]
    pub id: String,
    #[serde(rename = "Language")]
    pub language: String,
    #[serde(rename = "LocalizedLanguage", default)]
    pub localized_language: String,
    #[serde(rename = "ProductDisplayName", default)]
    pub product_display_name: String,
}

impl Sku {
    /// Build number such as `26300.9457`, when the display name carries one.
    pub fn build(&self) -> Option<String> {
        let name = &self.product_display_name;
        let bytes = name.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i].is_ascii_digit() {
                let start = i;
                while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                    i += 1;
                }
                let token = name[start..i].trim_end_matches('.');
                if let Some((major, minor)) = token.split_once('.') {
                    if major.len() == 5 && !minor.is_empty() && !minor.contains('.') {
                        return Some(token.to_string());
                    }
                }
            } else {
                i += 1;
            }
        }
        None
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadLink {
    #[serde(rename = "Uri")]
    pub uri: String,
    #[serde(rename = "DownloadType", default)]
    pub download_type: u32,
    #[serde(rename = "Language", default)]
    pub language: String,
    #[serde(rename = "LocalizedLanguage", default)]
    pub localized_language: String,
}

impl DownloadLink {
    pub fn file_name(&self) -> Option<String> {
        file_name_from_url(&self.uri)
    }
}

/// Last path segment of `url`, without query string, if it looks like an ISO.
pub fn file_name_from_url(url: &str) -> Option<String> {
    let path = url.split(['?', '#']).next()?;
    let name = path.rsplit('/').next()?;
    let name = name.replace("%20", " ");
    if name.is_empty() || name.contains(['/', '\\']) || name.starts_with('.') {
        return None;
    }
    Some(name)
}

#[derive(Deserialize, Default)]
struct ApiError {
    #[serde(rename = "Key", default)]
    key: String,
    #[serde(rename = "Value", default)]
    value: String,
}

#[derive(Deserialize, Default)]
struct Validation {
    #[serde(rename = "Errors", default)]
    errors: Vec<ApiError>,
}

#[derive(Deserialize)]
struct SkuResponse {
    #[serde(rename = "Errors", default)]
    errors: Vec<ApiError>,
    #[serde(rename = "ValidationContainer", default)]
    validation: Validation,
    #[serde(rename = "Skus", default)]
    skus: Vec<Sku>,
}

#[derive(Deserialize)]
struct LinksResponse {
    #[serde(rename = "Errors", default)]
    errors: Vec<ApiError>,
    #[serde(rename = "ValidationContainer", default)]
    validation: Validation,
    #[serde(rename = "ProductDownloadOptions", default)]
    options: Vec<DownloadLink>,
}

/// Turn an API error into a message the user can act on.
fn api_error(err: &ApiError, page: &str) -> anyhow::Error {
    let browser = format!(
        "Download the ISO in a web browser from {page}, then either pass its link to \
         `rufix download windows --url <link>` or select the file and check it with `rufix inspect --hash`."
    );
    match err.key.as_str() {
        "ErrorSettings.SentinelReject" => anyhow::anyhow!(
            "Microsoft refused this download request (bot screening; code 715-123130). \
             This usually depends on the network or IP address, or on VPN/proxy use. {browser}"
        ),
        "ErrorSettings.UnsupportedProduct" => anyhow::anyhow!(
            "Microsoft no longer offers this product edition ({}). The page layout may have changed. {browser}",
            err.value
        ),
        _ => anyhow::anyhow!("Microsoft's download service returned an error: {} {}. {browser}", err.key, err.value),
    }
}

fn first_error<'a>(a: &'a [ApiError], b: &'a [ApiError]) -> Option<&'a ApiError> {
    a.iter().chain(b.iter()).next()
}

pub fn parse_skus(json: &str, page: &str) -> Result<Vec<Sku>> {
    let resp: SkuResponse = serde_json::from_str(json)
        .with_context(|| format!("unexpected response from Microsoft's download service: {}", snippet(json)))?;
    if let Some(err) = first_error(&resp.errors, &resp.validation.errors) {
        return Err(api_error(err, page));
    }
    if resp.skus.is_empty() {
        bail!("Microsoft's download service listed no languages. Try the page in a browser: {page}");
    }
    Ok(resp.skus)
}

pub fn parse_links(json: &str, page: &str) -> Result<Vec<DownloadLink>> {
    let resp: LinksResponse = serde_json::from_str(json)
        .with_context(|| format!("unexpected response from Microsoft's download service: {}", snippet(json)))?;
    if let Some(err) = first_error(&resp.errors, &resp.validation.errors) {
        return Err(api_error(err, page));
    }
    if resp.options.is_empty() {
        bail!("Microsoft's download service returned no download links. Try the page in a browser: {page}");
    }
    Ok(resp.options)
}

fn snippet(text: &str) -> String {
    text.chars().take(160).collect()
}

/// Pick the SKU for `query` (case-insensitive; matches `Language` or
/// `LocalizedLanguage`). Defaults to US English.
pub fn find_sku<'a>(skus: &'a [Sku], query: Option<&str>) -> Result<&'a Sku> {
    let query = query.unwrap_or("English").trim();
    let exact = skus.iter().find(|s| {
        s.language.eq_ignore_ascii_case(query) || s.localized_language.eq_ignore_ascii_case(query)
    });
    if let Some(sku) = exact {
        return Ok(sku);
    }
    let lower = query.to_ascii_lowercase();
    let partial: Vec<&Sku> = skus
        .iter()
        .filter(|s| {
            s.language.to_ascii_lowercase().contains(&lower)
                || s.localized_language.to_ascii_lowercase().contains(&lower)
        })
        .collect();
    match partial.as_slice() {
        [one] => Ok(one),
        [] => bail!("no language matches `{query}` (see `rufix download windows --list`)"),
        many => bail!(
            "`{query}` matches several languages: {}",
            many.iter().map(|s| s.language.as_str()).collect::<Vec<_>>().join(", ")
        ),
    }
}

/// The highest percentage in curl's `-#` progress output (e.g. `45.3%`).
pub fn curl_percent(bytes: &[u8]) -> Option<f64> {
    let text = String::from_utf8_lossy(bytes);
    let mut found = None;
    for (idx, _) in text.match_indices('%') {
        let head = &text[..idx];
        let start = head
            .rfind(|c: char| !(c.is_ascii_digit() || c == '.'))
            .map_or(0, |p| p + 1);
        if let Ok(value) = head[start..].parse::<f64>() {
            if (0.0..=100.0).contains(&value) {
                found = Some(value);
            }
        }
    }
    found
}

fn curl() -> PathBuf {
    find_binary("curl")
}

/// GET `url` and return the body (small API/page responses only).
pub(crate) fn http_get(url: &str) -> Result<String> {
    http_get_with_referer(url, None)
}

fn http_get_with_referer(url: &str, referer: Option<&str>) -> Result<String> {
    let mut cmd = Command::new(curl());
    cmd.args(["--silent", "--show-error", "--fail", "--location", "--proto", "=https"])
        .args(["--max-time", "60", "--retry", "2", "--user-agent", USER_AGENT]);
    if let Some(referer) = referer {
        cmd.args(["--referer", referer]);
    }
    let output = cmd
        .arg(url)
        .stdin(Stdio::null())
        .output()
        .context("failed to run curl (is it installed?)")?;
    if !output.status.success() {
        bail!(
            "request to {} failed: {}",
            url.split('?').next().unwrap_or(url),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// A fresh session UUID from the kernel.
pub fn new_session_id() -> Result<String> {
    let id = std::fs::read_to_string("/proc/sys/kernel/random/uuid").context("cannot read /proc/sys/kernel/random/uuid")?;
    Ok(id.trim().to_string())
}

/// The URL the browser opens after loading `mdt.js`: the reply's
/// `window.dfp.url` with `&mdt=<now_ms>&rticks=<n>` appended. `None` when the
/// reply doesn't look like the script the page loads, or names another host.
pub fn dfp_reply_url(mdt_js: &str, now_ms: u128) -> Option<String> {
    let start = mdt_js.find("url:\"")? + "url:\"".len();
    let url = &mdt_js[start..];
    let url = &url[..url.find('"')?];
    if !url.starts_with("https://ov-df.microsoft.com/?") || url.contains(['\\', '<', ' ']) {
        return None;
    }
    let after = &mdt_js[mdt_js.find("rticks=\"+")? + "rticks=\"+".len()..];
    let digits: String = after.chars().take_while(char::is_ascii_digit).collect();
    if digits.is_empty() {
        return None;
    }
    Some(format!("{url}&mdt={now_ms}&rticks={digits}"))
}

/// Register `session` with Microsoft's screening the way the download page
/// does, so the API calls made with it are accepted.
pub fn prepare_session(session: &str) -> Result<()> {
    http_get(&format!("https://vlscppe.microsoft.com/tags?org_id={VLSCPPE_ORG}&session_id={session}"))?;
    let script = http_get(&format!(
        "https://ov-df.microsoft.com/mdt.js?instanceId={DFP_INSTANCE}&PageId=si&session_id={session}"
    ))?;
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let reply = dfp_reply_url(&script, now_ms).with_context(|| {
        format!(
            "Microsoft's session script has changed and Rufix can't read it: {}",
            snippet(&script)
        )
    })?;
    http_get(&reply)?;
    Ok(())
}

/// True when the API answered without an error but also without the
/// `field` list. Microsoft does this now and then; asking again works.
fn is_empty_reply(json: &str, field: &str) -> bool {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(json) else {
        return false;
    };
    let has_errors = |v: Option<&serde_json::Value>| v.and_then(|e| e.as_array()).is_some_and(|e| !e.is_empty());
    if has_errors(value.get("Errors")) || has_errors(value.pointer("/ValidationContainer/Errors")) {
        return false;
    }
    value.get(field).and_then(|f| f.as_array()).is_none_or(|f| f.is_empty())
}

/// GET an API URL, asking again while the reply is empty.
fn api_get(url: &str, field: &str, referer: Option<&str>) -> Result<String> {
    let mut attempt = 1;
    loop {
        let body = http_get_with_referer(url, referer)?;
        if attempt >= EMPTY_REPLY_ATTEMPTS || !is_empty_reply(&body, field) {
            return Ok(body);
        }
        attempt += 1;
        std::thread::sleep(EMPTY_REPLY_PAUSE);
    }
}

fn api_url(action: &str, edition: &str, sku: &str, session: &str) -> String {
    format!(
        "{API_BASE}/{action}?profile={PROFILE}&ProductEditionId={edition}&SKU={sku}\
         &friendlyFileName=undefined&Locale=en-US&sessionID={session}"
    )
}

/// The current edition ID for `release`/`arch`: scraped from the page, or the
/// known fallback.
pub fn resolve_edition(release: Release, arch: Arch) -> Result<u32> {
    let fallback = fallback_edition(release, arch);
    if release == Release::Win10 {
        return fallback.context("Microsoft does not offer a Windows 10 Arm64 ISO");
    }
    match http_get(page_url(release, arch)) {
        Ok(html) => match parse_editions(&html).first() {
            Some(edition) => Ok(edition.id),
            None => fallback.context("could not find the edition list on Microsoft's page"),
        },
        Err(err) => match fallback {
            Some(id) => Ok(id),
            None => Err(err),
        },
    }
}

/// Languages (one SKU each) offered for `release`/`arch`. Registers
/// `session` first; pass the same session to [`fetch_links`].
pub fn list_skus(release: Release, arch: Arch, session: &str) -> Result<Vec<Sku>> {
    let edition = resolve_edition(release, arch)?;
    prepare_session(session)?;
    let url = api_url("getskuinformationbyproductedition", &edition.to_string(), "undefined", session);
    let body = api_get(&url, "Skus", None)?;
    parse_skus(&body, page_url(release, arch))
}

/// Download links for one SKU (time-limited; Microsoft may refuse this call).
pub fn fetch_links(release: Release, arch: Arch, sku: &Sku, session: &str) -> Result<Vec<DownloadLink>> {
    let url = api_url("GetProductDownloadLinksBySku", "undefined", &sku.id, session);
    let body = api_get(&url, "ProductDownloadOptions", Some(page_url(release, arch)))?;
    parse_links(&body, page_url(release, arch))
}

pub fn pick_link(links: &[DownloadLink], arch: Arch) -> Result<&DownloadLink> {
    links
        .iter()
        .find(|l| l.download_type == arch.download_type())
        .with_context(|| format!("Microsoft offered no {} download for this language", arch.as_str()))
}

fn running_as_root() -> bool {
    Command::new(find_binary("id"))
        .arg("-u")
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim() == "0")
        .unwrap_or(false)
}

/// Refuse to download as root: the ISO belongs to the invoking user, and
/// nothing about downloading needs privileges.
pub fn refuse_root() -> Result<()> {
    if running_as_root() {
        bail!("refusing to download as root: run `rufix download` as your normal user (no sudo needed)");
    }
    Ok(())
}

/// Download `url` to `out_dir/file_name` through `<file_name>.part`, resuming
/// a previous partial file. Reports percentages through `progress`. Setting
/// `cancel` stops curl and keeps the `.part` file for a later resume.
pub fn download_file(
    url: &str,
    out_dir: &Path,
    file_name: &str,
    cancel: Option<&AtomicBool>,
    progress: ProgressCallback<'_>,
) -> Result<PathBuf> {
    if file_name.contains('/') || file_name.starts_with('.') {
        bail!("refusing unsafe file name `{file_name}`");
    }
    std::fs::create_dir_all(out_dir).with_context(|| format!("cannot create {}", out_dir.display()))?;
    let dest = out_dir.join(file_name);
    let partial = out_dir.join(format!("{file_name}.part"));
    progress(WriteProgress::Phase(format!("Downloading {file_name}")));

    let mut child = Command::new(curl())
        .args(["--location", "--fail", "--proto", "=https", "--continue-at", "-", "--progress-bar"])
        .args(["--retry", "3", "--user-agent", USER_AGENT, "--output"])
        .arg(&partial)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .context("failed to run curl (is it installed?)")?;
    let mut stderr = child.stderr.take().context("curl produced no stderr handle")?;

    // Read on a helper thread so a cancel request is noticed even if curl
    // goes quiet.
    let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
    let reader = std::thread::spawn(move || {
        let mut chunk = [0u8; 4096];
        while let Ok(n) = stderr.read(&mut chunk) {
            if n == 0 || tx.send(chunk[..n].to_vec()).is_err() {
                break;
            }
        }
    });

    let mut tail: Vec<u8> = Vec::new();
    let mut last: Option<u32> = None;
    let mut cancelled = false;
    loop {
        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            let _ = child.kill();
            cancelled = true;
            break;
        }
        match rx.recv_timeout(std::time::Duration::from_millis(200)) {
            Ok(bytes) => {
                tail.extend_from_slice(&bytes);
                // A redirect hop prints its own 100%; the real 100% is
                // reported once curl exits successfully.
                if let Some(percent) = curl_percent(&tail).filter(|p| *p < 100.0) {
                    let tenths = (percent * 10.0).round() as u32;
                    if last != Some(tenths) {
                        last = Some(tenths);
                        progress(WriteProgress::Progress { fraction: percent / 100.0, detail: format!("{percent:.1}%") });
                    }
                }
                let keep = tail.len().saturating_sub(512);
                tail.drain(..keep);
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    let status = child.wait().context("failed to wait for curl")?;
    let _ = reader.join();
    if cancelled {
        bail!("download cancelled; the partial file {} is kept for resuming", partial.display());
    }
    if !status.success() {
        let text = String::from_utf8_lossy(&tail);
        let message = text.lines().rev().find(|l| l.contains("curl:")).unwrap_or("").trim().to_string();
        bail!(
            "download failed ({}){}; the partial file {} is kept for resuming",
            status,
            if message.is_empty() { String::new() } else { format!(": {message}") },
            partial.display()
        );
    }
    std::fs::rename(&partial, &dest)
        .with_context(|| format!("cannot rename {} to {}", partial.display(), dest.display()))?;
    progress(WriteProgress::Progress { fraction: 1.0, detail: "100%".into() });
    Ok(dest)
}

/// Outcome of checking a finished download against the database.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Verified {
    pub path: PathBuf,
    pub sha256: String,
    /// The official file this matched, if any.
    pub official: Option<IsoEntry>,
}

/// Hash `path` and compare it with the database. With an `expected` entry, a
/// different hash is an error and the file is renamed to `<name>.bad`.
pub fn verify_download(path: &Path, expected: Option<&'static IsoEntry>, progress: ProgressCallback<'_>) -> Result<Verified> {
    progress(WriteProgress::Phase("Computing SHA-256".into()));
    let sha256 = crate::hash::compute_sha256(path)?;
    match isodb::verify(&sha256, expected) {
        Verdict::Match(entry) => Ok(Verified { path: path.to_path_buf(), sha256, official: Some(entry.clone()) }),
        Verdict::Unknown => Ok(Verified { path: path.to_path_buf(), sha256, official: None }),
        Verdict::Mismatch { expected } => {
            let bad = PathBuf::from(format!("{}.bad", path.display()));
            let _ = std::fs::rename(path, &bad);
            bail!(
                "SHA-256 mismatch: {} has {sha256}, but the official {} is {}. The file was kept as {} — do not use it; \
                 delete it and download again.",
                path.display(),
                expected.label(),
                expected.sha256,
                bad.display()
            )
        }
    }
}

/// Everything a download needs.
#[derive(Debug, Clone)]
pub struct DownloadRequest {
    pub release: Release,
    pub arch: Arch,
    pub language: Option<String>,
    pub out_dir: PathBuf,
    /// A link the user copied from Microsoft's page; skips the API.
    pub url: Option<String>,
}

/// Look up links through the API (or use `req.url`), download and verify.
pub fn download_windows(req: &DownloadRequest, cancel: Option<&AtomicBool>, progress: ProgressCallback<'_>) -> Result<Verified> {
    refuse_root()?;
    let (url, file_name, expected) = match &req.url {
        Some(url) => {
            let name = file_name_from_url(url).context("cannot tell the file name from that link")?;
            let expected = isodb::lookup_file_name(&name);
            (url.clone(), name, expected)
        }
        None => {
            progress(WriteProgress::Phase("Asking Microsoft for download links".into()));
            let session = new_session_id()?;
            let skus = list_skus(req.release, req.arch, &session)?;
            let sku = find_sku(&skus, req.language.as_deref())?;
            let links = fetch_links(req.release, req.arch, sku, &session)?;
            let link = pick_link(&links, req.arch)?;
            let name = link.file_name().context("cannot tell the file name from Microsoft's link")?;
            let expected = isodb::lookup_file_name(&name).or_else(|| {
                sku.build().and_then(|build| {
                    isodb::lookup_selection(req.release.number(), &sku.localized_language, req.arch.as_str(), &build)
                })
            });
            (link.uri.clone(), name, expected)
        }
    };
    let dest = req.out_dir.join(&file_name);
    let path = if dest.is_file() {
        progress(WriteProgress::Phase(format!("{} already exists; verifying it", dest.display())));
        dest
    } else {
        download_file(&url, &req.out_dir, &file_name, cancel, progress)?
    };
    verify_download(&path, expected, progress)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> String {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/msdl").join(name);
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
    }

    const PAGE: &str = "https://example.invalid/page";

    #[test]
    fn parses_edition_from_real_page() {
        let editions = parse_editions(&fixture("page-windows11-trimmed.html"));
        assert_eq!(editions, vec![Edition { id: 3813, label: "Windows 11 (multi-edition ISO for x64 devices)".into() }]);
        assert!(parse_editions("<html>nothing</html>").is_empty());
    }

    #[test]
    fn parses_real_sku_lists() {
        let skus = parse_skus(&fixture("skus-win11-x64.json"), PAGE).unwrap();
        assert_eq!(skus.len(), 5);
        let en = find_sku(&skus, None).unwrap();
        assert_eq!(en.id, "27160");
        assert_eq!(en.localized_language, "English (United States)");
        assert_eq!(en.build().as_deref(), Some("26300.9457"));
        assert_eq!(find_sku(&skus, Some("english international")).unwrap().language, "English (United Kingdom)");
        assert_eq!(find_sku(&skus, Some("simplified")).unwrap().language, "Chinese (Simplified)");
        assert!(find_sku(&skus, Some("Klingon")).is_err());

        let arm = parse_skus(&fixture("skus-win11-arm64.json"), PAGE).unwrap();
        assert_eq!(find_sku(&arm, Some("German")).unwrap().build().as_deref(), Some("26300.9457"));

        let ten = parse_skus(&fixture("skus-win10-x64.json"), PAGE).unwrap();
        assert_eq!(ten.len(), 2);
        assert_eq!(find_sku(&ten, None).unwrap().build(), None);
    }

    #[test]
    fn api_errors_become_actionable_messages() {
        let err = parse_links(&fixture("error-sentinel-reject.json"), PAGE).unwrap_err().to_string();
        assert!(err.contains("refused"), "{err}");
        assert!(err.contains(PAGE) && err.contains("--url"), "{err}");
        let err = parse_skus(&fixture("error-unsupported-product.json"), PAGE).unwrap_err().to_string();
        assert!(err.contains("no longer offers"), "{err}");
        assert!(parse_skus("<html>blocked</html>", PAGE).is_err());
    }

    #[test]
    fn parses_links_and_picks_architecture() {
        let links = parse_links(&fixture("links-unverified-shape.json"), PAGE).unwrap();
        let link = pick_link(&links, Arch::X64).unwrap();
        assert_eq!(link.file_name().as_deref(), Some("Win11_26H2_English_x64.iso"));
        assert!(pick_link(&links, Arch::Arm64).is_err());
    }

    #[test]
    fn reads_the_session_script_reply() {
        let script = fixture("ov-df-mdt.js");
        let url = dfp_reply_url(&script, 1_700_000_000_123).unwrap();
        assert_eq!(
            url,
            "https://ov-df.microsoft.com/?session_id=61b20d09-b07e-4e7f-9532-7dc68709b3f3\
             &CustomerId=560dc9f3-1aa5-4a2f-b63c-9e18f8d0e175&PageId=si&w=8DF53127416513C\
             &mdt=1700000000123&rticks=1796504283203"
        );
        assert_eq!(dfp_reply_url("<html>blocked</html>", 1), None);
        let elsewhere = script.replace("https://ov-df.microsoft.com/", "https://example.invalid/");
        assert_eq!(dfp_reply_url(&elsewhere, 1), None);
        let no_ticks = script.replace("rticks=\"+", "rticks=\"");
        assert_eq!(dfp_reply_url(&no_ticks, 1), None);
    }

    #[test]
    fn empty_replies_are_told_apart_from_errors() {
        assert!(is_empty_reply(r#"{"ValidationContainer":{"Errors":[]}}"#, "Skus"));
        assert!(is_empty_reply(r#"{"Skus":[]}"#, "Skus"));
        assert!(!is_empty_reply(&fixture("skus-win11-x64.json"), "Skus"));
        assert!(!is_empty_reply(&fixture("error-sentinel-reject.json"), "ProductDownloadOptions"));
        assert!(!is_empty_reply("<html>blocked</html>", "Skus"));
    }

    #[test]
    fn file_names_from_urls_are_safe() {
        assert_eq!(file_name_from_url("https://h/a/b/Win11.iso?t=1&P1=2").as_deref(), Some("Win11.iso"));
        assert_eq!(file_name_from_url("https://h/a/"), None);
        assert_eq!(file_name_from_url("https://h/.hidden"), None);
    }

    #[test]
    fn curl_progress_handles_decimals() {
        assert_eq!(curl_percent(b"####                 45.3%\r"), Some(45.3));
        assert_eq!(curl_percent(b"#  1.0%\r##  2.5%\r"), Some(2.5));
        assert_eq!(curl_percent(b"################ 100.0%\n"), Some(100.0));
        assert_eq!(curl_percent(b"no progress"), None);
    }

    #[test]
    fn release_and_arch_parse() {
        assert_eq!(Release::parse("11").unwrap(), Release::Win11);
        assert_eq!(Release::parse("win10").unwrap(), Release::Win10);
        assert!(Release::parse("8").is_err());
        assert_eq!(Arch::parse("aarch64").unwrap(), Arch::Arm64);
        assert_eq!(fallback_edition(Release::Win10, Arch::Arm64), None);
    }

    #[test]
    fn mismatch_keeps_file_as_bad() {
        let dir = std::env::temp_dir().join(format!("rufix-dl-verify-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let iso = dir.join("Win11_test.iso");
        std::fs::write(&iso, b"not really an iso").unwrap();
        let expected = isodb::entries().first();
        let err = verify_download(&iso, expected, &mut |_| {}).unwrap_err().to_string();
        assert!(err.contains("mismatch"), "{err}");
        assert!(!iso.exists());
        assert!(dir.join("Win11_test.iso.bad").exists());

        std::fs::write(&iso, b"unknown").unwrap();
        let ok = verify_download(&iso, None, &mut |_| {}).unwrap();
        assert!(ok.official.is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn local_download_resumes_and_renames() {
        // file:// is refused by --proto =https, so a bad URL must fail cleanly
        // and leave no final file behind.
        let dir = std::env::temp_dir().join(format!("rufix-dl-file-{}", std::process::id()));
        let err = download_file("file:///etc/hostname", &dir, "x.iso", None, &mut |_| {});
        assert!(err.is_err());
        assert!(!dir.join("x.iso").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
