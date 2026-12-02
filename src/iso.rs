use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;
use std::process::Command;

pub const FAT32_MAX_FILE_SIZE: u64 = 4_294_967_295; // 4 GiB - 1

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PartitionScheme {
    Gpt,
    Mbr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TargetFilesystem {
    Fat32,
    Ntfs,
    Exfat,
    Ext4,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IsoReport {
    pub path: String,
    pub size_bytes: u64,
    pub is_windows_iso: bool,
    pub has_efi_boot: bool,
    pub has_bios_boot: bool,
    pub install_image_path: Option<String>,
    pub install_image_size: Option<u64>,
    pub has_file_over_4gb: bool,
    pub largest_file_path: Option<String>,
    pub largest_file_size: u64,
    pub recommended_scheme: PartitionScheme,
    pub recommended_fs: TargetFilesystem,
    pub needs_uefi_ntfs: bool,
    pub sha256: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ArchiveEntry {
    pub path: String,
    pub size: u64,
}

/// Inspect an ISO file using `7z l -slt` (standard on Linux) and optional SHA-256 hashing.
pub fn inspect_iso(path: &Path, compute_hash: bool) -> Result<IsoReport> {
    let meta = std::fs::metadata(path)
        .with_context(|| format!("cannot read ISO metadata: {}", path.display()))?;
    let size_bytes = meta.len();

    let output = Command::new(crate::writer::find_binary("7z"))
        .args(["l", "-slt", "--"])
        .arg(path)
        .output()
        .context("failed to execute `7z` — install p7zip/7zip to inspect ISOs")?;

    if !output.status.success() {
        anyhow::bail!(
            "`7z` failed to inspect {}: {}",
            path.display(),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    let entries = parse_7z_slt(&String::from_utf8_lossy(&output.stdout));
    let mut report = analyze_entries(&path.display().to_string(), size_bytes, &entries);

    if compute_hash {
        report.sha256 = Some(compute_sha256(path)?);
    }

    Ok(report)
}

pub fn parse_7z_slt(stdout: &str) -> Vec<ArchiveEntry> {
    let mut entries = Vec::new();
    let mut current_path: Option<String> = None;
    let mut current_size: Option<u64> = None;
    let mut in_entries = false;

    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed == "----------" {
            in_entries = true;
            continue;
        }
        if !in_entries {
            continue;
        }
        if trimmed.is_empty() {
            if let Some(p) = current_path.take() {
                entries.push(ArchiveEntry {
                    path: p.replace('\\', "/"),
                    size: current_size.take().unwrap_or(0),
                });
            }
            current_size = None;
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("Path = ") {
            current_path = Some(rest.to_string());
        } else if let Some(rest) = trimmed.strip_prefix("Size = ") {
            current_size = rest.parse::<u64>().ok();
        }
    }

    if let Some(p) = current_path {
        entries.push(ArchiveEntry {
            path: p.replace('\\', "/"),
            size: current_size.unwrap_or(0),
        });
    }

    entries
}

/// Analyze ISO entries using Rufus-equivalent heuristics:
/// - Detect Windows installer (`sources/boot.wim` + `sources/install.wim|esd|swm`)
/// - Detect UEFI (`efi/boot/bootx64.efi` or `bootaa64.efi`) and BIOS (`bootmgr`) bootloaders
/// - Detect files > 4 GiB (FAT32 ceiling) and recommend NTFS + UEFI:NTFS accordingly
pub fn analyze_entries(path: &str, size_bytes: u64, entries: &[ArchiveEntry]) -> IsoReport {
    let mut has_boot_wim = false;
    let mut has_efi_boot = false;
    let mut has_bios_boot = false;
    let mut install_image_path: Option<String> = None;
    let mut install_image_size: Option<u64> = None;
    let mut largest_file_path: Option<String> = None;
    let mut largest_file_size: u64 = 0;

    for entry in entries {
        let lower = entry.path.to_ascii_lowercase();
        if entry.size > largest_file_size {
            largest_file_size = entry.size;
            largest_file_path = Some(entry.path.clone());
        }
        if lower == "sources/boot.wim" {
            has_boot_wim = true;
        }
        if lower == "sources/install.wim"
            || lower == "sources/install.esd"
            || lower == "sources/install.swm"
        {
            install_image_path = Some(entry.path.clone());
            install_image_size = Some(entry.size);
        }
        if lower.starts_with("efi/boot/boot") && lower.ends_with(".efi") {
            has_efi_boot = true;
        }
        if lower == "bootmgr" || lower == "boot/etfsboot.com" {
            has_bios_boot = true;
        }
    }

    let is_windows_iso = has_boot_wim || install_image_path.is_some();
    let has_file_over_4gb = largest_file_size > FAT32_MAX_FILE_SIZE;

    let recommended_scheme = if has_efi_boot {
        PartitionScheme::Gpt
    } else {
        PartitionScheme::Mbr
    };

    let (recommended_fs, needs_uefi_ntfs) = if has_file_over_4gb {
        (TargetFilesystem::Ntfs, has_efi_boot)
    } else {
        (TargetFilesystem::Fat32, false)
    };

    IsoReport {
        path: path.to_string(),
        size_bytes,
        is_windows_iso,
        has_efi_boot,
        has_bios_boot,
        install_image_path,
        install_image_size,
        has_file_over_4gb,
        largest_file_path,
        largest_file_size,
        recommended_scheme,
        recommended_fs,
        needs_uefi_ntfs,
        sha256: None,
    }
}

pub fn compute_sha256(path: &Path) -> Result<String> {
    let file = File::open(path).with_context(|| format!("cannot open {}", path.display()))?;
    let mut reader = BufReader::with_capacity(1024 * 1024, file);
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1024 * 1024];

    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }

    let digest = hasher.finalize();
    Ok(digest.iter().map(|b| format!("{:02x}", b)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_win11_over_4gb_and_recommends_uefi_ntfs() {
        let slt = "\
7-Zip 24.08
----------
Path = bootmgr
Size = 423626

Path = efi/boot/bootx64.efi
Size = 1581056

Path = sources/boot.wim
Size = 620000000

Path = sources/install.wim
Size = 5400000000
";
        let entries = parse_7z_slt(slt);
        let report = analyze_entries("Win11_24H2.iso", 6_100_000_000, &entries);
        assert!(report.is_windows_iso);
        assert!(report.has_efi_boot);
        assert!(report.has_bios_boot);
        assert!(report.has_file_over_4gb);
        assert_eq!(report.recommended_scheme, PartitionScheme::Gpt);
        assert_eq!(report.recommended_fs, TargetFilesystem::Ntfs);
        assert!(report.needs_uefi_ntfs);
    }

    #[test]
    fn small_iso_recommends_fat32_without_uefi_ntfs() {
        let entries = vec![
            ArchiveEntry {
                path: "efi/boot/bootx64.efi".into(),
                size: 1_500_000,
            },
            ArchiveEntry {
                path: "sources/boot.wim".into(),
                size: 500_000_000,
            },
            ArchiveEntry {
                path: "sources/install.esd".into(),
                size: 3_500_000_000,
            },
        ];
        let report = analyze_entries("Win11_ESD.iso", 4_100_000_000, &entries);
        assert!(report.is_windows_iso);
        assert!(!report.has_file_over_4gb);
        assert_eq!(report.recommended_fs, TargetFilesystem::Fat32);
        assert!(!report.needs_uefi_ntfs);
    }
}
