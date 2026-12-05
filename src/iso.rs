//! ISO / raw-image inspection using `7z l -slt` and ISO9660 header parsing.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::process::Command;

use crate::hash::{compute_all_checksums, ImageChecksums};
use crate::options::{
    Architecture, FileSystem, ImageOption, PartitionScheme, TargetSystem, FAT32_MAX_FILE_SIZE,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IsoReport {
    pub path: String,
    pub size_bytes: u64,
    /// ISO9660 image that also carries a bootable MBR (hybrid ISO).
    pub is_isohybrid: bool,
    /// Raw `.img`/`.vhd`/`.raw` or a non-ISO archive: write in DD mode.
    pub is_dd_only: bool,
    pub is_windows_iso: bool,
    pub has_efi_boot: bool,
    pub has_bios_boot: bool,
    pub has_panther_unattend: bool,
    /// The image has `autounattend.xml` at its root, which Windows Setup
    /// picks up on its own and which can clash with Rufix's answer file.
    #[serde(default)]
    pub has_root_autounattend: bool,
    pub has_wintogo: bool,
    pub has_persistence: bool,
    pub uses_casper: bool,
    pub detected_arch: Architecture,
    pub volume_label: Option<String>,
    pub install_image_path: Option<String>,
    pub install_image_size: Option<u64>,
    pub has_4gb_file: bool,
    pub largest_file_path: Option<String>,
    pub largest_file_size: u64,
    pub recommended_scheme: PartitionScheme,
    pub recommended_target: TargetSystem,
    pub recommended_fs: FileSystem,
    pub needs_uefi_ntfs: bool,
    pub checksums: Option<ImageChecksums>,
}

impl IsoReport {
    /// Where the image keeps its own Windows answer file, if it has one.
    /// Windows Setup reads it on its own, so it can override or clash with
    /// the answer file Rufix writes.
    pub fn own_answer_file(&self) -> Option<&'static str> {
        if self.has_root_autounattend {
            Some("autounattend.xml")
        } else if self.has_panther_unattend {
            Some("sources/$OEM$/$$/Panther/unattend.xml")
        } else {
            None
        }
    }

    /// True when the image has a file over FAT32's 4 GiB limit and that file
    /// is the install image in splittable `.wim` form, so a FAT32 write can
    /// still work by splitting it into `.swm` parts. Solid `.esd` images
    /// cannot be split. (Only the largest file is tracked, so a second
    /// oversized file next to a bigger install.wim would go unnoticed.)
    pub fn fat32_needs_wim_split(&self) -> bool {
        self.has_4gb_file
            && self.install_image_path.is_some()
            && self.largest_file_path == self.install_image_path
            && self
                .install_image_path
                .as_deref()
                .is_some_and(|p| p.to_ascii_lowercase().ends_with(".wim"))
    }

    /// Image option Rufus proposes once the image is loaded (Rufus always
    /// defaults Windows media to Standard installation rather than Windows To Go).
    pub fn recommended_image_option(&self) -> ImageOption {
        if self.uses_casper || self.has_persistence {
            ImageOption::Persistence { size_mb: 0 }
        } else {
            ImageOption::StandardWindowsInstallation
        }
    }
}

#[derive(Debug, Clone)]
pub struct ArchiveEntry {
    pub path: String,
    pub size: u64,
}

/// Extensions that Rufus treats as raw disk images (DD-only, no ISO extraction).
const DD_EXTENSIONS: &[&str] = &["img", "vhd", "vhdx", "raw"];

fn is_raw_image_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| DD_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

/// Inspect an ISO or raw image. `compute_hash` requests MD5/SHA-1/SHA-256/SHA-512.
pub fn inspect_iso(path: &Path, compute_hash: bool) -> Result<IsoReport> {
    let meta = std::fs::metadata(path)
        .with_context(|| format!("cannot read image metadata: {}", path.display()))?;
    let size_bytes = meta.len();
    let path_str = path.display().to_string();

    // Raw images never go through 7z ISO extraction.
    if is_raw_image_path(path) {
        let mut report = raw_image_report(&path_str, size_bytes);
        if compute_hash {
            report.checksums = Some(compute_all_checksums(path)?);
        }
        return Ok(report);
    }

    let output = Command::new(crate::writer::find_binary("7z"))
        .args(["l", "-slt", "--"])
        .arg(path)
        .output();

    let output = match output {
        Ok(o) if o.status.success() => o,
        // 7z failing to recognise the container means "DD image" in Rufus.
        _ => {
            let mut report = raw_image_report(&path_str, size_bytes);
            if compute_hash {
                report.checksums = Some(compute_all_checksums(path)?);
            }
            return Ok(report);
        }
    };

    let stdout = String::from_utf8_lossy(&output.stdout);
    let entries = parse_7z_slt(&stdout);
    if entries.is_empty() {
        let mut report = raw_image_report(&path_str, size_bytes);
        if compute_hash {
            report.checksums = Some(compute_all_checksums(path)?);
        }
        return Ok(report);
    }

    let mut report = analyze_entries(&path_str, size_bytes, &entries);

    // ISO9660 primary volume descriptor: type 1 + "CD001" at 0x8001.
    let (isohybrid, volume_label) = read_iso_header(path).unwrap_or((false, None));
    report.is_isohybrid = isohybrid;
    report.volume_label = volume_label.or_else(|| {
        path.file_stem()
            .and_then(|s| s.to_str())
            .map(|s| s.to_string())
    });

    if compute_hash {
        report.checksums = Some(compute_all_checksums(path)?);
    }
    Ok(report)
}

pub(crate) fn raw_image_report(path: &str, size_bytes: u64) -> IsoReport {
    IsoReport {
        path: path.to_string(),
        size_bytes,
        is_isohybrid: false,
        is_dd_only: true,
        is_windows_iso: false,
        has_efi_boot: false,
        has_bios_boot: false,
        has_panther_unattend: false,
        has_root_autounattend: false,
        has_wintogo: false,
        has_persistence: false,
        uses_casper: false,
        detected_arch: Architecture::Amd64,
        volume_label: None,
        install_image_path: None,
        install_image_size: None,
        has_4gb_file: false,
        largest_file_path: None,
        largest_file_size: 0,
        recommended_scheme: PartitionScheme::Mbr,
        recommended_target: TargetSystem::BiosOrUefiCsm,
        recommended_fs: FileSystem::Fat32,
        needs_uefi_ntfs: false,
        checksums: None,
    }
}

/// Read the MBR signature (bytes 510..512) and ISO9660 Primary Volume
/// Descriptor (at offset 0x8000) using small stack buffers.
pub fn read_iso_header(path: &Path) -> Result<(bool, Option<String>)> {
    let mut file = File::open(path)
        .with_context(|| format!("cannot open {}", path.display()))?;
    let mut mbr = [0u8; 512];
    if file.read(&mut mbr)? < 512 {
        return Ok((false, None));
    }
    let has_mbr = mbr[510] == 0x55 && mbr[511] == 0xaa;

    if file.seek(SeekFrom::Start(0x8000)).is_err() {
        return Ok((false, None));
    }
    let mut pvd = [0u8; 72];
    let mut read_total = 0;
    while read_total < pvd.len() {
        let n = file.read(&mut pvd[read_total..])?;
        if n == 0 {
            return Ok((false, None));
        }
        read_total += n;
    }

    // ISO9660 Primary Volume Descriptor: type=1 at 0x8000, "CD001" at 0x8001..0x8006,
    // Volume Identifier (32 bytes) at 0x8028..0x8048 (indices 40..72).
    let has_pvd = &pvd[1..6] == b"CD001";
    let label = if has_pvd {
        let raw = &pvd[40..72];
        let text = String::from_utf8_lossy(raw);
        let trimmed = text.trim_end_matches(|c: char| c == ' ' || c == '\0');
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    } else {
        None
    };
    Ok((has_pvd && has_mbr, label))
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

/// Analyze archive entries using Rufus-equivalent heuristics.
pub fn analyze_entries(path: &str, size_bytes: u64, entries: &[ArchiveEntry]) -> IsoReport {
    let mut has_boot_wim = false;
    let mut has_efi_boot = false;
    let mut has_efi_x64 = false;
    let mut has_efi_aa64 = false;
    let mut has_efi_ia32 = false;
    let mut has_bios_boot = false;
    let mut has_panther_unattend = false;
    let mut has_root_autounattend = false;
    let mut has_persistence = false;
    let mut uses_casper = false;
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
            if lower.ends_with("bootx64.efi") {
                has_efi_x64 = true;
            } else if lower.ends_with("bootaa64.efi") {
                has_efi_aa64 = true;
            } else if lower.ends_with("bootia32.efi") {
                has_efi_ia32 = true;
            }
        }
        if lower == "bootmgr" || lower == "boot/etfsboot.com" {
            has_bios_boot = true;
        }
        if lower.ends_with("panther/unattend.xml") || lower.ends_with("panther\\unattend.xml") {
            has_panther_unattend = true;
        }
        if lower == "autounattend.xml" {
            has_root_autounattend = true;
        }
        if lower.contains("persistence.conf") || lower.contains("casper-rw") {
            has_persistence = true;
        }
        if lower.contains("casper/") || lower.contains("casper\\") {
            uses_casper = true;
        }
    }

    let is_windows_iso = has_boot_wim || install_image_path.is_some();
    // Linux ISOs boot on BIOS through ISOLINUX or a GRUB El Torito image,
    // which Rufix replaces with Syslinux or GRUB on the stick.
    if !is_windows_iso && crate::linux_boot::detect_loader(entries).is_some() {
        has_bios_boot = true;
    }
    let has_wintogo = (has_bios_boot || has_efi_boot) && has_efi_boot && install_image_path.is_some();
    let detected_arch = if has_efi_aa64 && !has_efi_x64 {
        Architecture::Arm64
    } else if has_efi_ia32 && !has_efi_x64 {
        Architecture::X86
    } else {
        Architecture::Amd64
    };
    let has_4gb_file = largest_file_size > FAT32_MAX_FILE_SIZE;

    // A Linux ISO that boots both ways gets MBR, so it can keep booting on
    // BIOS ("BIOS or UEFI" needs MBR), as Rufus does.
    let recommended_scheme = if has_efi_boot && !(has_bios_boot && !is_windows_iso) {
        PartitionScheme::Gpt
    } else {
        PartitionScheme::Mbr
    };
    let recommended_target = if has_efi_boot && has_bios_boot && !is_windows_iso {
        TargetSystem::BiosOrUefi
    } else if has_efi_boot {
        TargetSystem::UefiNonCsm
    } else {
        TargetSystem::BiosOrUefiCsm
    };
    let (recommended_fs, needs_uefi_ntfs) = if has_4gb_file {
        (FileSystem::Ntfs, has_efi_boot)
    } else {
        (FileSystem::Fat32, false)
    };

    IsoReport {
        path: path.to_string(),
        size_bytes,
        is_isohybrid: false,
        is_dd_only: false,
        is_windows_iso,
        has_efi_boot,
        has_bios_boot,
        has_panther_unattend,
        has_root_autounattend,
        has_wintogo,
        has_persistence,
        uses_casper,
        detected_arch,
        volume_label: None,
        install_image_path,
        install_image_size,
        has_4gb_file,
        largest_file_path,
        largest_file_size,
        recommended_scheme,
        recommended_target,
        recommended_fs,
        needs_uefi_ntfs,
        checksums: None,
    }
}

pub use crate::hash::compute_sha256;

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
        let report = analyze_entries("Win11_24H2.iso", 6_100_000_000, &parse_7z_slt(slt));
        assert!(report.is_windows_iso);
        assert_eq!(report.recommended_scheme, PartitionScheme::Gpt);
        assert_eq!(report.recommended_target, TargetSystem::UefiNonCsm);
        assert_eq!(report.recommended_fs, FileSystem::Ntfs);
        assert!(report.needs_uefi_ntfs);
    }

    #[test]
    fn small_iso_recommends_fat32_without_uefi_ntfs() {
        let entries = vec![
            ArchiveEntry { path: "efi/boot/bootx64.efi".into(), size: 1_500_000 },
            ArchiveEntry { path: "sources/boot.wim".into(), size: 500_000_000 },
            ArchiveEntry { path: "sources/install.esd".into(), size: 3_500_000_000 },
        ];
        let report = analyze_entries("Win11_ESD.iso", 4_100_000_000, &entries);
        assert!(report.is_windows_iso);
        assert!(!report.has_4gb_file);
        assert_eq!(report.recommended_fs, FileSystem::Fat32);
        assert!(!report.needs_uefi_ntfs);
        assert_eq!(report.recommended_image_option(), ImageOption::StandardWindowsInstallation);
    }

    #[test]
    fn detects_root_autounattend_only_at_the_root() {
        let entries = vec![
            ArchiveEntry { path: "sources/boot.wim".into(), size: 10 },
            ArchiveEntry { path: "AutoUnattend.xml".into(), size: 10 },
        ];
        let report = analyze_entries("custom.iso", 100, &entries);
        assert!(report.has_root_autounattend);
        assert_eq!(report.own_answer_file(), Some("autounattend.xml"));

        let nested = vec![
            ArchiveEntry { path: "sources/boot.wim".into(), size: 10 },
            ArchiveEntry { path: "support/samples/autounattend.xml".into(), size: 10 },
        ];
        let report = analyze_entries("plain.iso", 100, &nested);
        assert!(!report.has_root_autounattend);
        assert_eq!(report.own_answer_file(), None);
    }

    #[test]
    fn detects_casper_and_panther_media() {
        let entries = vec![
            ArchiveEntry { path: "casper/vmlinuz".into(), size: 10 },
            ArchiveEntry { path: "sources/Panther/unattend.xml".into(), size: 10 },
            ArchiveEntry { path: "Windows/System32/winutil.exe".into(), size: 10 },
        ];
        let report = analyze_entries("live.iso", 100, &entries);
        assert!(report.uses_casper);
        assert!(report.has_panther_unattend);
        assert!(!report.has_root_autounattend);
        assert_eq!(report.own_answer_file(), Some("sources/$OEM$/$$/Panther/unattend.xml"));
        assert_eq!(
            report.recommended_image_option(),
            ImageOption::Persistence { size_mb: 0 }
        );
    }
}
