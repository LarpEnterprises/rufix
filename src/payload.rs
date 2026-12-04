//! Pinned upstream files Rufix downloads instead of shipping: the UEFI:NTFS
//! partition ([`crate::uefi_ntfs`]) and the boot files of the ISO-less boot
//! selections ([`crate::standalone_boot`]).
//!
//! Every file is pinned by URL and SHA-256 and checked each time it is used,
//! so a cache that the invoking user owns is safe to read as root. A file can
//! also come out of an upstream archive: then the archive's own hash is
//! checked after download, the file is extracted with `7z` (through nested
//! archives, e.g. an ISO inside a zip), and only the extracted file is kept.

use anyhow::{bail, Context, Result};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// An upstream archive a payload file is extracted from.
#[derive(Debug, Clone, Copy)]
pub struct Archive {
    /// SHA-256 of the downloaded archive.
    pub sha256: &'static str,
    /// Member path in the archive; more than one entry walks nested archives.
    pub members: &'static [&'static str],
}

/// One pinned upstream file.
#[derive(Debug, Clone, Copy)]
pub struct PayloadFile {
    /// File name in the cache (for a direct download, the release asset name).
    pub asset: &'static str,
    pub url: &'static str,
    /// SHA-256 of the file itself (after extraction, for archived files).
    pub sha256: &'static str,
    /// Where the file goes on the target (inside an image, or on the drive).
    pub image_path: &'static str,
    /// Set when the file is extracted from an archive at `url`.
    pub archive: Option<Archive>,
}

/// A set of pinned files that is fetched, cached and looked up together.
#[derive(Debug, Clone)]
pub struct PayloadSet {
    /// Cache sub-directory name; must change whenever a pinned file changes.
    pub id: String,
    /// Human-readable description for plans and logs.
    pub description: String,
    /// Environment variable naming an extra directory to look in first.
    pub env_dir: &'static str,
    /// Sub-directory of `<prefix>/share/rufix/` where packagers may ship it.
    pub share_dir: &'static str,
    pub files: &'static [PayloadFile],
}

pub fn sha256_hex(data: &[u8]) -> String {
    Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect()
}

fn sha256_file(path: &Path) -> Result<String> {
    let mut f = std::fs::File::open(path).with_context(|| format!("cannot open {}", path.display()))?;
    let mut hasher = Sha256::new();
    std::io::copy(&mut f, &mut hasher).with_context(|| format!("cannot read {}", path.display()))?;
    Ok(hasher.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Home directory of the user who ran `sudo`/`pkexec` (both reset `HOME`).
fn invoking_user_home() -> Option<PathBuf> {
    let uid = std::env::var("PKEXEC_UID").or_else(|_| std::env::var("SUDO_UID")).ok()?;
    let uid: u32 = uid.trim().parse().ok()?;
    let out = Command::new("getent").args(["passwd", &uid.to_string()]).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let line = String::from_utf8(out.stdout).ok()?;
    let home = line.trim().split(':').nth(5).filter(|h| !h.is_empty())?;
    Some(PathBuf::from(home))
}

/// Running as root on behalf of another user (`sudo`/`pkexec`).
pub fn elevated_for_another_user() -> bool {
    use std::os::unix::fs::MetadataExt;
    let root = std::fs::metadata("/proc/self").is_ok_and(|m| m.uid() == 0);
    root && (std::env::var_os("SUDO_UID").is_some() || std::env::var_os("PKEXEC_UID").is_some())
}

impl PayloadSet {
    /// Read every file from `dir`, checking each against its pinned hash.
    /// Returns `(image_path, contents)` pairs in table order.
    pub fn load(&self, dir: &Path) -> Result<Vec<(&'static str, Vec<u8>)>> {
        self.files
            .iter()
            .map(|f| {
                let path = dir.join(f.asset);
                let data = std::fs::read(&path).with_context(|| format!("missing {}", path.display()))?;
                let got = sha256_hex(&data);
                if got != f.sha256 {
                    bail!("{} has SHA-256 {got}, expected {}", path.display(), f.sha256);
                }
                Ok((f.image_path, data))
            })
            .collect()
    }

    pub fn is_complete(&self, dir: &Path) -> bool {
        self.load(dir).is_ok()
    }

    /// Cache directory for the current user (`$XDG_CACHE_HOME` or `~/.cache`).
    pub fn user_cache_dir(&self) -> Option<PathBuf> {
        let base = std::env::var_os("XDG_CACHE_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))?;
        Some(base.join("rufix").join(&self.id))
    }

    /// Under `pkexec`/`sudo`, the cache of the user who ran it.
    fn invoking_user_cache_dir(&self) -> Option<PathBuf> {
        Some(invoking_user_home()?.join(".cache").join("rufix").join(&self.id))
    }

    /// Places the set is looked for, in order.
    pub fn search_dirs(&self) -> Vec<PathBuf> {
        let mut dirs = Vec::new();
        if let Some(dir) = std::env::var_os(self.env_dir).filter(|v| !v.is_empty()) {
            dirs.push(PathBuf::from(dir));
        }
        // Packaged next to the binary: <prefix>/bin/rufix → <prefix>/share/rufix/<share_dir>.
        if let Some(prefix) = std::env::current_exe().ok().and_then(|exe| exe.parent()?.parent().map(Path::to_path_buf)) {
            dirs.push(prefix.join("share/rufix").join(self.share_dir));
        }
        dirs.push(PathBuf::from("/usr/share/rufix").join(self.share_dir));
        dirs.extend(self.user_cache_dir());
        dirs.extend(self.invoking_user_cache_dir());
        dirs
    }

    /// The first search directory holding a complete, hash-correct set.
    pub fn find(&self) -> Option<PathBuf> {
        self.search_dirs().into_iter().find(|d| self.is_complete(d))
    }

    /// Download the set into `dir` with `curl`, keeping files that are
    /// already there and correct. Every download is hash-checked before it
    /// is used, so a failed or tampered download leaves nothing behind.
    pub fn fetch(&self, dir: &Path, log: &mut dyn FnMut(&str)) -> Result<()> {
        std::fs::create_dir_all(dir).with_context(|| format!("failed to create {}", dir.display()))?;
        for f in self.files {
            let dest = dir.join(f.asset);
            if std::fs::read(&dest).is_ok_and(|d| sha256_hex(&d) == f.sha256) {
                continue;
            }
            log(&format!("Downloading {}", f.url));
            let partial = dir.join(format!("{}.part", f.asset));
            let download = match f.archive {
                Some(_) => dir.join(format!("{}.download", f.asset)),
                None => partial.clone(),
            };
            let result = (|| {
                download_file(f.url, &download)?;
                let expected = f.archive.map_or(f.sha256, |a| a.sha256);
                let got = sha256_file(&download)?;
                if got != expected {
                    bail!("{} has SHA-256 {got}, expected {expected}", f.url);
                }
                if let Some(archive) = f.archive {
                    log(&format!("Extracting {} from {}", f.asset, f.url));
                    extract_nested(&download, archive.members, &partial, dir)?;
                    let got = sha256_file(&partial)?;
                    if got != f.sha256 {
                        bail!("{} extracted from {} has SHA-256 {got}, expected {}", f.asset, f.url, f.sha256);
                    }
                }
                std::fs::rename(&partial, &dest)?;
                Ok(())
            })();
            let _ = std::fs::remove_file(&partial);
            if f.archive.is_some() {
                let _ = std::fs::remove_file(&download);
            }
            result?;
        }
        Ok(())
    }

    /// A directory holding the complete set: one already on disk, or one it
    /// was just downloaded into. Call before touching the target disk, so a
    /// network failure cannot leave a half-written drive behind. Running as
    /// root for another user, a download goes to `scratch` (which the caller
    /// removes) instead of leaving root-owned files in that user's cache.
    pub fn ensure(&self, scratch: &Path, log: &mut dyn FnMut(&str)) -> Result<PathBuf> {
        if let Some(dir) = self.find() {
            return Ok(dir);
        }
        let dir = if elevated_for_another_user() {
            scratch.join(&self.id)
        } else {
            self.user_cache_dir().context("no cache directory (HOME is not set)")?
        };
        log(&format!("Fetching {} into {}", self.description, dir.display()));
        self.fetch(&dir, log)?;
        Ok(dir)
    }
}

fn download_file(url: &str, out: &Path) -> Result<()> {
    let status = Command::new("curl")
        .args(["--fail", "--silent", "--show-error", "--location", "--proto", "=https"])
        .args(["--retry", "3", "--max-time", "1800", "--output"])
        .arg(out)
        .arg(url)
        .status()
        .context("failed to run curl (is it installed?)")?;
    if !status.success() {
        bail!("download failed: {url}");
    }
    Ok(())
}

/// Extract `members` (walking nested archives) from `archive` into `out`.
fn extract_nested(archive: &Path, members: &[&str], out: &Path, work: &Path) -> Result<()> {
    let mut current = archive.to_path_buf();
    let mut temps: Vec<PathBuf> = Vec::new();
    let result = (|| {
        for (i, member) in members.iter().enumerate() {
            let target = if i + 1 == members.len() {
                out.to_path_buf()
            } else {
                let t = work.join(format!(".rufix-extract-{}-{i}", std::process::id()));
                temps.push(t.clone());
                t
            };
            let file = std::fs::File::create(&target).with_context(|| format!("cannot create {}", target.display()))?;
            let status = Command::new(crate::writer::find_binary("7z"))
                .args(["e", "-so", "--"])
                .arg(&current)
                .arg(member)
                .stdout(file)
                .stderr(Stdio::null())
                .status()
                .context("failed to run 7z (is it installed?)")?;
            if !status.success() || std::fs::metadata(&target).map_or(0, |m| m.len()) == 0 {
                bail!("could not extract {member} from {}", current.display());
            }
            current = target;
        }
        Ok(())
    })();
    for t in temps {
        let _ = std::fs::remove_file(t);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIRECT: &[PayloadFile] = &[PayloadFile {
        asset: "a.bin",
        url: "https://example.invalid/a.bin",
        // SHA-256 of "hello"
        sha256: "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824",
        image_path: "A.BIN",
        archive: None,
    }];

    fn set() -> PayloadSet {
        PayloadSet {
            id: "test".into(),
            description: "test set".into(),
            env_dir: "RUFIX_TEST_PAYLOAD_DIR_UNUSED",
            share_dir: "test",
            files: DIRECT,
        }
    }

    #[test]
    fn load_checks_hashes() {
        let dir = std::env::temp_dir().join(format!("rufix-payload-set-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.bin"), b"hello").unwrap();
        assert_eq!(set().load(&dir).unwrap(), vec![("A.BIN", b"hello".to_vec())]);
        std::fs::write(dir.join("a.bin"), b"tampered").unwrap();
        assert!(set().load(&dir).unwrap_err().to_string().contains("SHA-256"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn fetch_keeps_files_that_are_already_correct() {
        let dir = std::env::temp_dir().join(format!("rufix-payload-keep-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.bin"), b"hello").unwrap();
        // The URL is unreachable: success proves nothing was downloaded.
        set().fetch(&dir, &mut |_| {}).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn nested_extraction_walks_archives() {
        let work = std::env::temp_dir().join(format!("rufix-payload-nested-{}", std::process::id()));
        std::fs::create_dir_all(work.join("in")).unwrap();
        std::fs::write(work.join("in/kernel.sys"), b"KERNEL").unwrap();
        let sevenz = crate::writer::find_binary("7z");
        let ok = Command::new(&sevenz)
            .current_dir(work.join("in"))
            .args(["a", "-tzip", "../inner.zip", "kernel.sys"])
            .output()
            .is_ok_and(|o| o.status.success())
            && Command::new(&sevenz)
                .current_dir(&work)
                .args(["a", "-tzip", "outer.zip", "inner.zip"])
                .output()
                .is_ok_and(|o| o.status.success());
        if !ok {
            eprintln!("7z not available; skipping");
            std::fs::remove_dir_all(&work).unwrap();
            return;
        }
        let out = work.join("kernel.out");
        extract_nested(&work.join("outer.zip"), &["inner.zip", "kernel.sys"], &out, &work).unwrap();
        assert_eq!(std::fs::read(&out).unwrap(), b"KERNEL");
        assert!(extract_nested(&work.join("outer.zip"), &["missing.sys"], &out, &work).is_err());
        std::fs::remove_dir_all(&work).unwrap();
    }
}
