//! UEFI:NTFS boot partition: pinned payload, download cache and image builder.
//!
//! UEFI firmware usually only reads FAT. To UEFI-boot an NTFS or exFAT drive,
//! a small FAT partition at the end of the disk carries the UEFI:NTFS loader
//! plus NTFS/exFAT UEFI drivers. The loader loads the driver, finds the
//! NTFS/exFAT partition on the same disk and chain-loads its
//! `\efi\boot\boot<arch>.efi`.
//!
//! Rufix does not ship these binaries (they are GPL, built by their upstream
//! projects). It downloads pinned releases from upstream, checks each file's
//! SHA-256 every time it is used, and builds the FAT partition image itself
//! with [`crate::fat12`]. The files are placed where the loader looks for them:
//!
//! * `\efi\boot\boot<arch>.efi` — UEFI:NTFS loader (GPLv2, Microsoft UEFI CA 2011 signed)
//! * `\efi\rufus\ntfs_<arch>.efi` — ntfs-3g UEFI driver (GPLv2, Microsoft UEFI CA 2011 signed)
//! * `\efi\rufus\exfat_<arch>.efi` — EfiFs exFAT driver (GPLv3, **not** signed,
//!   so exFAT + UEFI:NTFS needs Secure Boot disabled)

use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};

use crate::fat12::build_fat12_image;

/// Size of the UEFI:NTFS partition and of the image written to it.
pub const IMAGE_BYTES: u64 = 1024 * 1024;
pub const IMAGE_LABEL: &str = "UEFI_NTFS";

/// v2.8, not v2.9: v2.9's signed loaders carry only a Microsoft UEFI CA 2023
/// signature, while the signed ntfs-3g driver carries a UEFI CA 2011 one.
/// Under Secure Boot that pair needs both CAs in the firmware's db; v2.8 is
/// 2011-signed like the driver, so it boots wherever the 2011 CA is trusted
/// (nearly every Secure Boot PC). Move to a 2023-signed loader once a
/// 2023-signed NTFS driver is available too.
pub const LOADER_VERSION: &str = "v2.8";
pub const NTFS_DRIVER_VERSION: &str = "1.9";
pub const EXFAT_DRIVER_VERSION: &str = "v1.13";

pub use crate::payload::PayloadFile;
use crate::payload::PayloadSet;

macro_rules! payload {
    ($asset:literal, $base:literal, $sha:literal, $dest:literal) => {
        PayloadFile { asset: $asset, url: concat!($base, $asset), sha256: $sha, image_path: $dest, archive: None }
    };
}

/// Every file in the UEFI:NTFS partition, pinned by URL and SHA-256.
pub const PAYLOAD: &[PayloadFile] = &[
    payload!("bootx64_signed.efi", "https://github.com/pbatard/uefi-ntfs/releases/download/v2.8/",
        "5e22e6209ea557fce49cdbab7d06be4fc99e65d45c4fba01da928e763776bb94", "efi/boot/bootx64.efi"),
    payload!("bootia32_signed.efi", "https://github.com/pbatard/uefi-ntfs/releases/download/v2.8/",
        "32f7c8cb505ce7b32f560a9c51fe6abe14361823a46cb1541039cb52164769c1", "efi/boot/bootia32.efi"),
    payload!("bootaa64_signed.efi", "https://github.com/pbatard/uefi-ntfs/releases/download/v2.8/",
        "2a991a37ddfccd8152b043c3cc507bf578708ffb9f8f4c84c72a919d6c4457e3", "efi/boot/bootaa64.efi"),
    payload!("ntfs_x64_signed.efi", "https://github.com/pbatard/ntfs-3g/releases/download/1.9/",
        "d77e7f1c317a42467d3f7ade7b3e0a20996b9bf541492fbc15d6245d8d46dcac", "efi/rufus/ntfs_x64.efi"),
    payload!("ntfs_ia32_signed.efi", "https://github.com/pbatard/ntfs-3g/releases/download/1.9/",
        "a5c02c3774c71620f4d6582495ee2d1c4df4f3cd6bd9986209f4b1f5a90933cf", "efi/rufus/ntfs_ia32.efi"),
    payload!("ntfs_aa64_signed.efi", "https://github.com/pbatard/ntfs-3g/releases/download/1.9/",
        "887a7c62414fc1584e199fe43e12d134829a56f8d3a91db67cdddd5b98864b85", "efi/rufus/ntfs_aa64.efi"),
    payload!("exfat_x64.efi", "https://github.com/pbatard/efifs/releases/download/v1.13/",
        "3f16a8b72ea81a6e7f9dea0fe92a108cd9b980e29c21f058ddb2f2730027ec81", "efi/rufus/exfat_x64.efi"),
    payload!("exfat_ia32.efi", "https://github.com/pbatard/efifs/releases/download/v1.13/",
        "503e7af95cfd22d5287e0538dbd00f688e4fae7ffa35d02df8073935fe7e71e2", "efi/rufus/exfat_ia32.efi"),
    payload!("exfat_aa64.efi", "https://github.com/pbatard/efifs/releases/download/v1.13/",
        "6cfaf01972cc5e43c2f2804c569023d7400dce3abb0866d9ec1bcbcfb0928e1b", "efi/rufus/exfat_aa64.efi"),
];

/// Human-readable description of the pinned payload, for plans and logs.
pub fn payload_description() -> String {
    format!(
        "UEFI:NTFS {LOADER_VERSION} + ntfs-3g {NTFS_DRIVER_VERSION} + EfiFs exFAT {EXFAT_DRIVER_VERSION}"
    )
}

/// Cache sub-directory name; changes whenever a pinned version changes.
pub fn payload_id() -> String {
    format!("uefi-ntfs-{LOADER_VERSION}_ntfs-3g-{NTFS_DRIVER_VERSION}_efifs-{EXFAT_DRIVER_VERSION}")
}

/// The pinned payload as a [`PayloadSet`] (searched, cached and fetched
/// like the other pinned boot files).
pub fn payload_set() -> PayloadSet {
    PayloadSet {
        id: payload_id(),
        description: payload_description(),
        env_dir: "RUFIX_UEFI_NTFS_DIR",
        share_dir: "uefi-ntfs",
        files: PAYLOAD,
    }
}

/// Read every payload file from `dir`, checking each against its pinned hash.
pub fn load_payload(dir: &Path) -> Result<Vec<(&'static str, Vec<u8>)>> {
    payload_set().load(dir)
}

/// Cache directory for the current user (`$XDG_CACHE_HOME` or `~/.cache`).
pub fn user_cache_dir() -> Option<PathBuf> {
    payload_set().user_cache_dir()
}

/// Places a payload is looked for, in order. Every one is hash-checked, so
/// reading a user-owned cache while running as root is safe.
pub fn payload_search_dirs() -> Vec<PathBuf> {
    payload_set().search_dirs()
}

/// The first search directory holding a complete, hash-correct payload.
pub fn find_payload() -> Option<PathBuf> {
    payload_set().find()
}

/// Download the pinned payload into `dir` with `curl`, keeping files that
/// are already there and correct.
pub fn fetch_payload(dir: &Path, log: &mut dyn FnMut(&str)) -> Result<()> {
    payload_set().fetch(dir, log)
}

/// Build the UEFI:NTFS partition image from arbitrary files. Exposed so tests
/// and callers with their own payload can use the same layout.
pub fn build_image_from_files(files: &[(&str, &[u8])]) -> Result<Vec<u8>> {
    build_fat12_image(IMAGE_BYTES, IMAGE_LABEL, 0x5546_4E54, files)
        .context("failed to build the UEFI:NTFS partition image")
}

/// Build the UEFI:NTFS partition image from a verified payload directory.
pub fn build_image(payload_dir: &Path) -> Result<Vec<u8>> {
    let payload = load_payload(payload_dir)?;
    let files: Vec<(&str, &[u8])> = payload.iter().map(|(p, d)| (*p, d.as_slice())).collect();
    build_image_from_files(&files)
}

/// Where the image for a write will come from, decided without side effects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageSource {
    /// A user-supplied image file (`--uefi-ntfs-img`).
    Supplied(PathBuf),
    /// Built from a verified payload already on disk.
    Payload(PathBuf),
    /// Payload must be downloaded first.
    Download,
}

pub fn resolve_source(supplied: Option<&Path>) -> ImageSource {
    match supplied {
        Some(p) => ImageSource::Supplied(p.to_path_buf()),
        None => find_payload().map_or(ImageSource::Download, ImageSource::Payload),
    }
}

impl ImageSource {
    pub fn describe(&self) -> String {
        match self {
            Self::Supplied(p) => p.display().to_string(),
            Self::Payload(dir) => format!("image built from {} (in {})", payload_description(), dir.display()),
            Self::Download => format!("image built from {} (downloaded from GitHub first)", payload_description()),
        }
    }
}

/// An image ready to be written; removes its temporary file when dropped.
pub struct PreparedImage {
    pub path: PathBuf,
    temp: bool,
}

impl Drop for PreparedImage {
    fn drop(&mut self) {
        if self.temp {
            if let Some(dir) = self.path.parent() {
                let _ = std::fs::remove_dir_all(dir);
            }
        }
    }
}

/// Produce the image to write, downloading the payload if nothing usable is
/// on disk. Call this before touching the target disk, so a network failure
/// cannot leave a half-written drive behind.
pub fn prepare_image(supplied: Option<&Path>, log: &mut dyn FnMut(&str)) -> Result<PreparedImage> {
    let source = resolve_source(supplied);
    let work = std::env::temp_dir().join(format!("rufix-uefi-ntfs-{}", std::process::id()));
    // Removes `work` (and any payload downloaded into it) on every exit path.
    let prepared = PreparedImage { path: work.join("uefi-ntfs.img"), temp: true };
    let payload_dir = match &source {
        ImageSource::Supplied(p) => {
            let len = std::fs::metadata(p).with_context(|| format!("cannot read {}", p.display()))?.len();
            if len > IMAGE_BYTES {
                bail!("{} is {len} bytes, larger than the {IMAGE_BYTES}-byte UEFI:NTFS partition", p.display());
            }
            return Ok(PreparedImage { path: p.clone(), temp: false });
        }
        ImageSource::Payload(dir) => dir.clone(),
        ImageSource::Download => payload_set().ensure(&work, log)?,
    };
    let image = build_image(&payload_dir)?;
    std::fs::create_dir_all(&work)?;
    std::fs::write(&prepared.path, image)?;
    Ok(prepared)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_is_consistent() {
        let mut paths: Vec<_> = PAYLOAD.iter().map(|f| f.image_path).collect();
        paths.sort();
        paths.dedup();
        assert_eq!(paths.len(), PAYLOAD.len());
        for f in PAYLOAD {
            assert!(f.url.starts_with("https://github.com/pbatard/"), "{}", f.url);
            assert!(f.url.ends_with(f.asset));
            assert_eq!(f.sha256.len(), 64);
            assert!(!f.url.contains("/rufus/"), "never fetch Rufus's own image");
        }
        for arch in ["x64", "ia32", "aa64"] {
            assert!(paths.contains(&format!("efi/boot/boot{arch}.efi").as_str()));
            assert!(paths.contains(&format!("efi/rufus/ntfs_{arch}.efi").as_str()));
            assert!(paths.contains(&format!("efi/rufus/exfat_{arch}.efi").as_str()));
        }
    }

    #[test]
    fn full_sized_payload_fits_in_the_partition() {
        // Real payload is ~776 KiB; leave headroom for upstream growth.
        let blob = vec![0xA5u8; 100 * 1024];
        let files: Vec<(&str, &[u8])> = PAYLOAD.iter().map(|f| (f.image_path, blob.as_slice())).collect();
        let img = build_image_from_files(&files).unwrap();
        assert_eq!(img.len() as u64, IMAGE_BYTES);
    }

    #[test]
    fn load_payload_rejects_wrong_hash() {
        let dir = std::env::temp_dir().join(format!("rufix-payload-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for f in PAYLOAD {
            std::fs::write(dir.join(f.asset), b"not the real file").unwrap();
        }
        let err = load_payload(&dir).unwrap_err().to_string();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(err.contains("SHA-256"), "{err}");
    }

    #[test]
    fn supplied_image_wins_and_is_not_deleted() {
        let dir = std::env::temp_dir().join(format!("rufix-supplied-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let img = dir.join("mine.img");
        std::fs::write(&img, vec![0u8; 4096]).unwrap();
        assert_eq!(resolve_source(Some(&img)), ImageSource::Supplied(img.clone()));
        let prepared = prepare_image(Some(&img), &mut |_| {}).unwrap();
        assert_eq!(prepared.path, img);
        drop(prepared);
        assert!(img.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
