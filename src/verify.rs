use crate::iso::TargetFilesystem;
use crate::writer::find_binary;
use anyhow::{Context, Result};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone)]
pub struct FsCheckResult {
    pub passed: bool,
    pub tool: String,
    pub exit_code: i32,
    pub output: String,
}

#[derive(Debug, Clone)]
pub struct PayloadVerifyResult {
    pub files_checked: usize,
    pub total_bytes: u64,
    pub all_matched: bool,
    pub details: Vec<String>,
}

fn hex_encode(data: impl AsRef<[u8]>) -> String {
    data.as_ref()
        .iter()
        .map(|b| format!("{:02x}", b))
        .collect()
}

fn sha256_hex(data: impl AsRef<[u8]>) -> String {
    hex_encode(Sha256::digest(data.as_ref()))
}

/// Read-only filesystem check of a target partition. Checker tools are located
/// with `find_binary` so they work even when `/sbin` is absent from `$PATH`.
pub fn verify_partition_fs(part_path: &str, fs: TargetFilesystem) -> Result<FsCheckResult> {
    let (tool, args): (&str, &[&str]) = match fs {
        TargetFilesystem::Fat32 => ("fsck.fat", &["-n", part_path]),
        TargetFilesystem::Ntfs => ("ntfsfix", &["-n", part_path]),
        TargetFilesystem::Exfat => ("fsck.exfat", &["-n", part_path]),
        TargetFilesystem::Ext4 => ("e2fsck", &["-fn", part_path]),
    };

    let exe = find_binary(tool);
    let output = Command::new(&exe)
        .args(args)
        .output()
        .with_context(|| format!("failed to execute `{}` ({})", tool, exe.display()))?;

    let mut combined = String::from_utf8_lossy(&output.stdout).into_owned();
    combined.push_str(&String::from_utf8_lossy(&output.stderr));

    Ok(FsCheckResult {
        passed: output.status.success(),
        tool: tool.to_string(),
        exit_code: output.status.code().unwrap_or(-1),
        output: combined,
    })
}

/// Hash the first `byte_len` bytes of a raw device (or image file) and compare
/// them with an expected SHA-256 digest, ignoring case.
pub fn verify_raw_prefix_sha256(
    device_path: &str,
    byte_len: u64,
    expected_sha256: &str,
) -> Result<bool> {
    let mut file = File::open(device_path)
        .with_context(|| format!("failed to open {} for verification", device_path))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 4 * 1024 * 1024];
    let mut remaining = byte_len;

    while remaining > 0 {
        let want = remaining.min(buf.len() as u64) as usize;
        let n = file.read(&mut buf[..want])?;
        if n == 0 {
            anyhow::bail!(
                "{} ended after {} of {} requested bytes",
                device_path,
                byte_len - remaining,
                byte_len
            );
        }
        hasher.update(&buf[..n]);
        remaining -= n as u64;
    }

    let actual = hex_encode(hasher.finalize());
    Ok(actual.eq_ignore_ascii_case(expected_sha256.trim()))
}

/// Deterministic byte pattern for a payload file: each file uses its own
/// offset so the generated test data is reproducible and distinguishable.
fn payload_bytes(file_index: usize, len: usize) -> Vec<u8> {
    let seed = (file_index * 37) as u8;
    (0..len)
        .map(|i| ((i % 251) as u8).wrapping_add(seed))
        .collect()
}

struct CleanupGuard(PathBuf);

impl Drop for CleanupGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Write a deterministic test payload below `mount_dir/.rufix_verify`, sync
/// the filesystem, re-read every file and verify SHA-256, then clean up.
pub fn write_and_verify_payload(mount_dir: &Path, size_mb: usize) -> Result<PayloadVerifyResult> {
    let dir = mount_dir.join(".rufix_verify");
    std::fs::create_dir_all(&dir)
        .with_context(|| format!("failed to create {}", dir.display()))?;
    let _cleanup = CleanupGuard(dir.clone());

    const MIB: usize = 1024 * 1024;
    let total_bytes = size_mb * MIB;
    let mut expected: Vec<(String, usize, String)> = Vec::new();
    let mut offset = 0usize;
    let mut index = 0usize;

    while offset < total_bytes {
        let len = MIB.min(total_bytes - offset);
        let data = payload_bytes(index, len);
        let name = format!("payload_{index:04}.bin");
        std::fs::write(dir.join(&name), &data)
            .with_context(|| format!("failed to write test payload {}", name))?;
        expected.push((name, len, sha256_hex(&data)));
        offset += len;
        index += 1;
    }

    let sync_status = Command::new(find_binary("sync"))
        .status()
        .context("failed to run `sync`")?;
    if !sync_status.success() {
        anyhow::bail!("`sync` exited with {}", sync_status);
    }

    let mut details = Vec::with_capacity(expected.len());
    let mut all_matched = true;
    for (name, expected_len, expected_hash) in &expected {
        let path = dir.join(name);
        let actual = std::fs::read(&path)
            .with_context(|| format!("failed to re-read test payload {}", path.display()))?;
        let actual_hash = sha256_hex(&actual);
        let ok = actual.len() == *expected_len && actual_hash.eq_ignore_ascii_case(expected_hash);
        if !ok {
            all_matched = false;
        }
        details.push(format!(
            "{}: {} bytes, sha256={} {}",
            name,
            actual.len(),
            actual_hash,
            if ok { "OK" } else { "MISMATCH" }
        ));
    }

    Ok(PayloadVerifyResult {
        files_checked: expected.len(),
        total_bytes: total_bytes as u64,
        all_matched,
        details,
    })
}

/// Verify that an answer file exists, is UTF-8, and contains the expected
/// unattended XML structure.
pub fn verify_unattend_file(mount_dir: &Path, expected_filename: &str) -> Result<bool> {
    let path = mount_dir.join(expected_filename);
    let raw = match std::fs::read(&path) {
        Ok(raw) => raw,
        Err(_) => return Ok(false),
    };
    let text = match String::from_utf8(raw) {
        Ok(text) => text,
        Err(_) => return Ok(false),
    };

    Ok(text.contains("<unattend")
        && text.contains("</unattend>")
        && text.contains("<settings pass="))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir {
        path: std::path::PathBuf,
    }

    impl TempDir {
        fn new(tag: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "rufix-verify-{}-{}-{}",
                tag,
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self { path }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn payload_round_trip_verifies_all_files_and_cleans_up() {
        let dir = TempDir::new("payload");
        let res = write_and_verify_payload(&dir.path, 3).unwrap();
        assert!(res.all_matched);
        assert_eq!(res.files_checked, 3);
        assert_eq!(res.total_bytes, 3 * 1024 * 1024);
        assert_eq!(res.details.len(), 3);
        assert!(!dir.path.join(".rufix_verify").exists());
    }

    #[test]
    fn zero_size_payload_is_success() {
        let dir = TempDir::new("payload-zero");
        let res = write_and_verify_payload(&dir.path, 0).unwrap();
        assert!(res.all_matched);
        assert_eq!(res.files_checked, 0);
        assert_eq!(res.total_bytes, 0);
    }

    #[test]
    fn raw_prefix_hash_matches_and_detects_mismatch() {
        let dir = TempDir::new("raw");
        let file = dir.path.join("image.bin");
        let data: Vec<u8> = (0..(5 * 1024 * 1024 + 123)).map(|i| (i % 253) as u8).collect();
        std::fs::write(&file, &data).unwrap();

        let expected = sha256_hex(&data[..4 * 1024 * 1024]);
        assert!(verify_raw_prefix_sha256(
            file.to_str().unwrap(),
            4 * 1024 * 1024,
            &expected.to_ascii_uppercase()
        )
        .unwrap());
        assert!(!verify_raw_prefix_sha256(
            file.to_str().unwrap(),
            4 * 1024 * 1024,
            &"00".repeat(32)
        )
        .unwrap());
        assert!(verify_raw_prefix_sha256(file.to_str().unwrap(), 6 * 1024 * 1024, &expected).is_err());
    }

    #[test]
    fn unattend_file_checks_content_and_utf8() {
        let dir = TempDir::new("unattend");
        assert!(!verify_unattend_file(&dir.path, "autounattend.xml").unwrap());

        let good = "<?xml version=\"1.0\"?>\n<unattend>\n<settings pass=\"windowsPE\"></settings>\n</unattend>\n";
        std::fs::write(dir.path.join("autounattend.xml"), good).unwrap();
        assert!(verify_unattend_file(&dir.path, "autounattend.xml").unwrap());
        assert!(!verify_unattend_file(&dir.path, "notautounattend.xml").unwrap());

        std::fs::write(dir.path.join("notautounattend.xml"), [0xff, 0xfe, 0x00]).unwrap();
        assert!(!verify_unattend_file(&dir.path, "notautounattend.xml").unwrap());
    }
}
