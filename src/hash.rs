//! Single-pass streaming checksums for disk images.
//!
//! Rufus exposes MD5, SHA-1, SHA-256 and SHA-512 for a selected image. Rufix
//! computes all four in one 4 MiB-buffered read so a large ISO is only read once.

use anyhow::{Context, Result};
use md5::Md5;
use serde::{Deserialize, Serialize};
use sha1::Sha1;
use sha2::{Digest, Sha256, Sha512};
use std::fs::File;
use std::io::Read;
use std::path::Path;

pub const HASH_CHUNK: usize = 4 * 1024 * 1024;

pub(crate) fn hex_encode(bytes: impl AsRef<[u8]>) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let src = bytes.as_ref();
    let mut out = String::with_capacity(src.len() * 2);
    for &b in src {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageChecksums {
    pub md5: String,
    pub sha1: String,
    pub sha256: String,
    pub sha512: String,
    pub size_bytes: u64,
}

/// Compute MD5, SHA-1, SHA-256 and SHA-512 of `path` in a single 4 MiB pass.
pub fn compute_all_checksums(path: &Path) -> Result<ImageChecksums> {
    let mut file = File::open(path)
        .with_context(|| format!("cannot open image {}", path.display()))?;
    let mut md5 = Md5::new();
    let mut sha1 = Sha1::new();
    let mut sha256 = Sha256::new();
    let mut sha512 = Sha512::new();
    let mut buf = vec![0u8; HASH_CHUNK];
    let mut size_bytes = 0u64;

    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        let chunk = &buf[..n];
        md5.update(chunk);
        sha1.update(chunk);
        sha256.update(chunk);
        sha512.update(chunk);
        size_bytes += n as u64;
    }

    Ok(ImageChecksums {
        md5: hex_encode(md5.finalize()),
        sha1: hex_encode(sha1.finalize()),
        sha256: hex_encode(sha256.finalize()),
        sha512: hex_encode(sha512.finalize()),
        size_bytes,
    })
}

/// Compute only SHA-256 of `path` using a 4 MiB buffer (avoids unnecessary
/// MD5/SHA-1/SHA-512 work when only SHA-256 is requested).
pub fn compute_sha256(path: &Path) -> Result<String> {
    let mut file = File::open(path)
        .with_context(|| format!("cannot open image {}", path.display()))?;
    let mut sha256 = Sha256::new();
    let mut buf = vec![0u8; HASH_CHUNK];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        sha256.update(&buf[..n]);
    }
    Ok(hex_encode(sha256.finalize()))
}

/// Compute only MD5 of `path` (for downloads whose publisher only lists MD5).
pub fn compute_md5(path: &Path) -> Result<String> {
    let mut file = File::open(path)
        .with_context(|| format!("cannot open image {}", path.display()))?;
    let mut md5 = Md5::new();
    let mut buf = vec![0u8; HASH_CHUNK];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        md5.update(&buf[..n]);
    }
    Ok(hex_encode(md5.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    struct TempFile {
        path: std::path::PathBuf,
    }
    impl TempFile {
        fn new(bytes: &[u8]) -> Self {
            let path = std::env::temp_dir().join(format!(
                "rufix-hash-{}-{}.bin",
                std::process::id(),
                bytes.len()
            ));
            let mut f = File::create(&path).unwrap();
            f.write_all(bytes).unwrap();
            f.sync_all().unwrap();
            Self { path }
        }
    }
    impl Drop for TempFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
        }
    }

    #[test]
    fn known_test_vectors_for_empty_input() {
        let f = TempFile::new(b"");
        let c = compute_all_checksums(&f.path).unwrap();
        assert_eq!(c.size_bytes, 0);
        assert_eq!(c.md5, "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(c.sha1, "da39a3ee5e6b4b0d3255bfef95601890afd80709");
        assert_eq!(
            c.sha256,
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            c.sha512,
            "cf83e1357eefb8bdf1542850d66d8007d620e4050b5715dc83f4a921d36ce9ce\
             47d0d13c5d85f2b0ff8318d2877eec2f63b931bd47417a81a538327af927da3e"
        );
        assert_eq!(compute_sha256(&f.path).unwrap(), c.sha256);
    }

    #[test]
    fn known_test_vectors_for_abc() {
        let f = TempFile::new(b"abc");
        let c = compute_all_checksums(&f.path).unwrap();
        assert_eq!(c.size_bytes, 3);
        assert_eq!(c.md5, "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(c.sha1, "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(
            c.sha256,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert!(c.sha512.starts_with("ddaf35a193617abacc417349ae204131"));
        assert_eq!(compute_sha256(&f.path).unwrap(), c.sha256);
    }
}
