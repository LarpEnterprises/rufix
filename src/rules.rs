//! Rufus 4.17 dynamic compatibility & defaults engine.
//!
//! Every dropdown in Rufus is a *cascade*: changing the boot selection or the
//! loaded image recomputes which partition schemes, target systems, file
//! systems and cluster sizes are legal, and clamps incompatible choices. This
//! module reproduces that behaviour without any synthetic presets.

use crate::devices::BlockDevice;
use crate::iso::IsoReport;
use crate::options::{
    AdvancedDriveProperties, BootSelection, ClusterSize, FileSystem, ImageOption, PartitionScheme,
    RufusJobConfig, TargetSystem, GIB, KIB, MIB, TIB,
};

const STANDARD_BOOT: &[BootSelection] = &[
    BootSelection::NonBootable,
    BootSelection::DiskOrIsoImage,
    BootSelection::MsDos,
    BootSelection::FreeDos,
];
const ADVANCED_BOOT: &[BootSelection] = &[
    BootSelection::Syslinux4,
    BootSelection::Syslinux6,
    BootSelection::ReactOs,
    BootSelection::Grub2,
    BootSelection::Grub4Dos,
    BootSelection::UefiNtfs,
];

fn powers(from: u32, to: u32) -> Vec<u32> {
    let mut v = Vec::new();
    let mut x = from;
    while x <= to {
        v.push(x);
        match x.checked_mul(2) {
            Some(n) => x = n,
            None => break,
        }
    }
    v
}

// ---------------------------------------------------------------------------
// Boot selection
// ---------------------------------------------------------------------------

pub fn allowed_boot_selections(show_advanced: bool) -> Vec<BootSelection> {
    let mut out = STANDARD_BOOT.to_vec();
    if show_advanced {
        out.extend_from_slice(ADVANCED_BOOT);
    }
    out
}

// ---------------------------------------------------------------------------
// Partition schemes & target systems
// ---------------------------------------------------------------------------

pub fn allowed_partition_schemes(
    boot: BootSelection,
    iso: Option<&IsoReport>,
    adv: &AdvancedDriveProperties,
    image_option: &ImageOption,
) -> Vec<PartitionScheme> {
    use BootSelection::*;
    match boot {
        NonBootable => vec![
            PartitionScheme::Mbr,
            PartitionScheme::Gpt,
            PartitionScheme::SuperFloppyDisk,
        ],
        DiskOrIsoImage => match iso {
            None => vec![PartitionScheme::Mbr, PartitionScheme::Gpt],
            Some(r) if r.is_dd_only => vec![PartitionScheme::Mbr, PartitionScheme::Gpt],
            Some(r) => {
                if !r.has_efi_boot {
                    vec![PartitionScheme::Mbr]
                } else if !r.has_bios_boot {
                    // EFI only — GPT recommended, MBR still permitted.
                    vec![PartitionScheme::Gpt, PartitionScheme::Mbr]
                } else if r.is_windows_iso
                    && !adv.allow_dual_uefi_bios
                    && !image_option.is_windows_to_go()
                {
                    vec![PartitionScheme::Gpt, PartitionScheme::Mbr]
                } else {
                    vec![PartitionScheme::Mbr, PartitionScheme::Gpt]
                }
            }
        },
        UefiNtfs => vec![PartitionScheme::Gpt, PartitionScheme::Mbr],
        MsDos | FreeDos | Syslinux4 | Syslinux6 | ReactOs | Grub2 | Grub4Dos => {
            vec![PartitionScheme::Mbr]
        }
    }
}

pub fn allowed_target_systems(
    boot: BootSelection,
    scheme: PartitionScheme,
    iso: Option<&IsoReport>,
    adv: &AdvancedDriveProperties,
    image_option: &ImageOption,
) -> Vec<TargetSystem> {
    use BootSelection::*;
    match boot {
        NonBootable => vec![TargetSystem::BiosOrUefi],
        MsDos | FreeDos | Syslinux4 | Syslinux6 | ReactOs | Grub2 | Grub4Dos => {
            vec![TargetSystem::BiosOrUefiCsm]
        }
        UefiNtfs => vec![TargetSystem::UefiNonCsm],
        DiskOrIsoImage => match iso {
            None => vec![TargetSystem::BiosOrUefiCsm, TargetSystem::UefiNonCsm],
            Some(r) if r.is_dd_only => vec![TargetSystem::BiosOrUefiCsm],
            Some(r) => {
                if scheme == PartitionScheme::Gpt {
                    vec![TargetSystem::UefiNonCsm]
                } else if !r.has_efi_boot {
                    vec![TargetSystem::BiosOrUefiCsm]
                } else if !r.has_bios_boot {
                    vec![TargetSystem::UefiNonCsm]
                } else if r.is_windows_iso
                    && !adv.allow_dual_uefi_bios
                    && !image_option.is_windows_to_go()
                {
                    vec![TargetSystem::BiosOrUefiCsm, TargetSystem::UefiNonCsm]
                } else {
                    vec![
                        TargetSystem::BiosOrUefiCsm,
                        TargetSystem::UefiNonCsm,
                        TargetSystem::BiosOrUefi,
                    ]
                }
            }
        },
    }
}

// ---------------------------------------------------------------------------
// File systems
// ---------------------------------------------------------------------------

pub fn allowed_filesystems(
    boot: BootSelection,
    disk_size: u64,
    target: TargetSystem,
    iso: Option<&IsoReport>,
    adv: &AdvancedDriveProperties,
    image_option: &ImageOption,
) -> Vec<FileSystem> {
    use BootSelection::*;
    use FileSystem::*;

    let mut fs = match boot {
        NonBootable => vec![Fat16, Fat32, Ntfs, Udf, Exfat, Ext2, Ext3, Ext4],
        MsDos | FreeDos => {
            let mut v = Vec::new();
            if disk_size < 4 * GIB {
                v.push(Fat16);
            }
            if (32 * MIB..2 * TIB).contains(&disk_size) {
                v.push(Fat32);
            }
            v
        }
        // Rufus also offers NTFS for GRUB 2, but the bundled GRUB 2.14 can't
        // autoload its commands from NTFS (see `standalone_boot`).
        Grub2 => vec![Fat16, Fat32, Ext2, Ext3, Ext4],
        // Rufus also offers NTFS for Syslinux 6, but Syslinux 6.03/6.04
        // can't read its own files from current mkntfs volumes.
        Grub4Dos => vec![Fat16, Fat32, Ntfs],
        Syslinux4 | Syslinux6 | ReactOs => vec![Fat16, Fat32],
        UefiNtfs => vec![Ntfs, Exfat],
        DiskOrIsoImage => {
            let has_4gb = iso.map(|r| r.has_4gb_file).unwrap_or(false);
            if image_option.is_windows_to_go() {
                return vec![Ntfs];
            }
            let mut v = Vec::new();
            if has_4gb {
                // FAT32 cannot hold a >4 GiB file: NTFS + UEFI:NTFS stays the
                // default, but FAT32 remains possible when the oversized file
                // is an install.wim that the writer can split into .swm parts.
                v.push(Ntfs);
                if iso.is_some_and(|r| r.fat32_needs_wim_split())
                    && (32 * MIB..2 * TIB).contains(&disk_size)
                {
                    v.push(Fat32);
                }
            } else if target == TargetSystem::UefiNonCsm {
                v.push(Fat32); // default for UEFI Windows without a 4 GiB file
                v.push(Ntfs);
            } else {
                v.push(Ntfs);
                v.push(Fat32);
            }
            if disk_size < 4 * GIB && !has_4gb {
                v.push(Fat16);
            }
            let exfat_ok = adv.allow_dual_uefi_bios
                || adv.expert_mode
                || matches!(boot, NonBootable | UefiNtfs);
            if exfat_ok && !v.contains(&Exfat) {
                v.push(Exfat);
            }
            v
        }
    };

    fs.retain(|f| match f {
        Fat16 => disk_size < 4 * GIB,
        Fat32 => (32 * MIB..2 * TIB).contains(&disk_size),
        _ => true,
    });
    fs
}

// ---------------------------------------------------------------------------
// Cluster size tables
// ---------------------------------------------------------------------------

fn fat16_table(disk_size: u64) -> (Vec<u32>, u32) {
    let k = KIB as u32;
    if disk_size < 32 * MIB {
        (powers(512, 4 * k), 512)
    } else if disk_size < 64 * MIB {
        (powers(k, 8 * k), k)
    } else if disk_size < 128 * MIB {
        (powers(2 * k, 16 * k), 2 * k)
    } else if disk_size < 256 * MIB {
        (powers(4 * k, 32 * k), 4 * k)
    } else if disk_size < 512 * MIB {
        (powers(8 * k, 64 * k), 8 * k)
    } else if disk_size < GIB {
        (powers(16 * k, 64 * k), 16 * k)
    } else if disk_size < 2 * GIB {
        (powers(32 * k, 64 * k), 32 * k)
    } else {
        (vec![64 * k], 64 * k)
    }
}

fn fat32_table(disk_size: u64) -> (Vec<u32>, u32) {
    let k = KIB as u32;
    if disk_size < 64 * MIB {
        (vec![512], 512)
    } else if disk_size < 128 * MIB {
        (vec![512, k], k)
    } else if disk_size < 256 * MIB {
        (vec![512, k, 2 * k], 2 * k)
    } else if disk_size < 512 * MIB {
        (powers(512, 4 * k), 4 * k)
    } else if disk_size < GIB {
        (powers(512, 8 * k), 4 * k)
    } else if disk_size < 2 * GIB {
        (powers(512, 16 * k), 4 * k)
    } else if disk_size < 4 * GIB {
        (powers(k, 32 * k), 4 * k)
    } else if disk_size < 8 * GIB {
        (powers(2 * k, 64 * k), 4 * k)
    } else if disk_size < 16 * GIB {
        (powers(4 * k, 64 * k), 8 * k)
    } else if disk_size < 32 * GIB {
        (powers(8 * k, 64 * k), 16 * k)
    } else {
        (powers(16 * k, 64 * k), 32 * k)
    }
}

fn ntfs_table(disk_size: u64) -> (Vec<u32>, u32) {
    let k = KIB as u32;
    let allowed = powers(4 * k, 64 * k);
    let default = if disk_size < 16 * TIB { 4 * k } else { 64 * k };
    (allowed, default)
}

fn exfat_table(disk_size: u64) -> (Vec<u32>, u32) {
    let m = MIB as u32;
    let allowed = powers(512, 32 * m);
    let default = if disk_size < 256 * MIB {
        4 * KIB as u32
    } else if disk_size < 32 * GIB {
        32 * KIB as u32
    } else {
        128 * KIB as u32
    };
    (allowed, default)
}

/// Full Rufus `SetFileSystemAndClusterSize` table, masked against `sector_size`.
///
/// Returns `(allowed sizes, default size)`; the first tuple entry is ordered
/// smallest-first and the default is always contained in it.
pub fn allowed_cluster_sizes(
    fs: FileSystem,
    disk_size: u64,
    sector_size: u32,
) -> (Vec<ClusterSize>, ClusterSize) {
    let (allowed, default): (Vec<u32>, u32) = match fs {
        FileSystem::Fat16 => fat16_table(disk_size),
        FileSystem::Fat32 => fat32_table(disk_size),
        FileSystem::Ntfs => ntfs_table(disk_size),
        FileSystem::Exfat => exfat_table(disk_size),
        FileSystem::Udf => return (vec![ClusterSize::Default], ClusterSize::Default),
        FileSystem::Ext2 | FileSystem::Ext3 | FileSystem::Ext4 => {
            return (
                vec![
                    ClusterSize::Default,
                    ClusterSize::Bytes(KIB as u32),
                    ClusterSize::Bytes(2 * KIB as u32),
                    ClusterSize::Bytes(4 * KIB as u32),
                ],
                ClusterSize::Default,
            )
        }
    };

    let mut allowed: Vec<ClusterSize> = allowed
        .into_iter()
        .filter(|b| *b >= sector_size)
        .map(ClusterSize::Bytes)
        .collect();
    if allowed.is_empty() {
        allowed.push(ClusterSize::Default);
        return (allowed, ClusterSize::Default);
    }
    let default = if default >= sector_size {
        ClusterSize::Bytes(default)
    } else {
        allowed[0]
    };
    if !allowed.contains(&default) {
        allowed.push(default);
        allowed.sort_by_key(|c| c.bytes().unwrap_or(0));
    }
    (allowed, default)
}

// ---------------------------------------------------------------------------
// Dynamic advanced checkboxes
// ---------------------------------------------------------------------------

pub fn can_enable_old_bios_fixes(
    boot: BootSelection,
    scheme: PartitionScheme,
    target: TargetSystem,
    iso: Option<&IsoReport>,
) -> bool {
    scheme == PartitionScheme::Mbr
        && target == TargetSystem::BiosOrUefiCsm
        && boot != BootSelection::NonBootable
        && !iso.map(|r| r.is_dd_only).unwrap_or(false)
}

pub fn can_enable_uefi_validation(
    boot: BootSelection,
    target: TargetSystem,
    iso: Option<&IsoReport>,
    adv: &AdvancedDriveProperties,
    image_option: &ImageOption,
) -> bool {
    let Some(r) = iso else { return false };
    boot == BootSelection::DiskOrIsoImage
        && r.has_efi_boot
        && !r.is_dd_only
        && !image_option.is_windows_to_go()
        && !(target == TargetSystem::BiosOrUefiCsm
            && r.is_windows_iso
            && !adv.allow_dual_uefi_bios)
}

// ---------------------------------------------------------------------------
// Recommendations & cascade reconciliation
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecommendedLayout {
    pub scheme: PartitionScheme,
    pub target: TargetSystem,
    pub filesystem: FileSystem,
    pub cluster_size: ClusterSize,
    pub needs_uefi_ntfs: bool,
    pub image_option: ImageOption,
}

pub fn recommend_config_defaults(
    boot: BootSelection,
    device: Option<&BlockDevice>,
    iso: Option<&IsoReport>,
    adv: &AdvancedDriveProperties,
    image_option: &ImageOption,
) -> RecommendedLayout {
    let disk_size = device.map(|d| d.size_bytes).unwrap_or(32 * GIB);
    let sector_size = device.map(|d| d.sector_size).unwrap_or(512);
    let force_gpt = device.map(|d| d.size_bytes > 2 * TIB).unwrap_or(false);

    let (scheme, target, filesystem, needs_uefi_ntfs, proposed_option) = match boot {
        BootSelection::NonBootable => (
            PartitionScheme::Gpt,
            TargetSystem::BiosOrUefi,
            FileSystem::Fat32,
            false,
            *image_option,
        ),
        BootSelection::DiskOrIsoImage => match iso {
            None => (
                PartitionScheme::Mbr,
                TargetSystem::BiosOrUefiCsm,
                FileSystem::Fat32,
                false,
                *image_option,
            ),
            Some(r) => {
                let scheme = if force_gpt {
                    PartitionScheme::Gpt
                } else {
                    r.recommended_scheme
                };
                let target = if r.is_windows_iso
                    && !adv.allow_dual_uefi_bios
                    && !image_option.is_windows_to_go()
                {
                    if scheme == PartitionScheme::Gpt {
                        TargetSystem::UefiNonCsm
                    } else {
                        TargetSystem::BiosOrUefiCsm
                    }
                } else {
                    r.recommended_target
                };
                (
                    scheme,
                    target,
                    r.recommended_fs,
                    r.needs_uefi_ntfs,
                    r.recommended_image_option(),
                )
            }
        },
        BootSelection::UefiNtfs => (
            PartitionScheme::Gpt,
            TargetSystem::UefiNonCsm,
            FileSystem::Ntfs,
            true,
            *image_option,
        ),
        _ => (
            PartitionScheme::Mbr,
            TargetSystem::BiosOrUefiCsm,
            if disk_size < 4 * GIB {
                FileSystem::Fat16
            } else {
                FileSystem::Fat32
            },
            false,
            *image_option,
        ),
    };

    let (_, cluster_size) = allowed_cluster_sizes(filesystem, disk_size, sector_size);
    RecommendedLayout {
        scheme,
        target,
        filesystem,
        cluster_size,
        needs_uefi_ntfs,
        image_option: proposed_option,
    }
}

/// Apply every Rufus dropdown cascade to `cfg` in place.
pub fn reconcile_config(cfg: &mut RufusJobConfig, device: Option<&BlockDevice>, iso: Option<&IsoReport>) {
    let disk_size = device.map(|d| d.size_bytes).unwrap_or(32 * GIB);
    let sector_size = device.map(|d| d.sector_size).unwrap_or(512);

    // Partition scheme: >2 TiB forces GPT wherever GPT is legal.
    let schemes = allowed_partition_schemes(
        cfg.boot_selection,
        iso,
        &cfg.advanced_drive,
        &cfg.image_option,
    );
    if device.map(|d| d.size_bytes > 2 * TIB).unwrap_or(false)
        && schemes.contains(&PartitionScheme::Gpt)
    {
        cfg.partition_scheme = PartitionScheme::Gpt;
    } else if !schemes.contains(&cfg.partition_scheme) {
        cfg.partition_scheme = recommend_config_defaults(
            cfg.boot_selection,
            device,
            iso,
            &cfg.advanced_drive,
            &cfg.image_option,
        )
        .scheme;
    }

    // Target system.
    let targets = allowed_target_systems(
        cfg.boot_selection,
        cfg.partition_scheme,
        iso,
        &cfg.advanced_drive,
        &cfg.image_option,
    );
    if !targets.contains(&cfg.target_system) {
        cfg.target_system = targets
            .first()
            .copied()
            .unwrap_or(TargetSystem::BiosOrUefiCsm);
    }

    // File system & cluster size.
    let filesystems = allowed_filesystems(
        cfg.boot_selection,
        disk_size,
        cfg.target_system,
        iso,
        &cfg.advanced_drive,
        &cfg.image_option,
    );
    if !filesystems.contains(&cfg.file_system) {
        cfg.file_system = recommend_config_defaults(
            cfg.boot_selection,
            device,
            iso,
            &cfg.advanced_drive,
            &cfg.image_option,
        )
        .filesystem;
        if !filesystems.contains(&cfg.file_system) {
            cfg.file_system = filesystems.first().copied().unwrap_or(FileSystem::Fat32);
        }
    }
    let (clusters, default_cluster) = allowed_cluster_sizes(cfg.file_system, disk_size, sector_size);
    if cfg
        .cluster_size
        .bytes()
        .map(|b| !clusters.contains(&ClusterSize::Bytes(b)))
        .unwrap_or(false)
    {
        cfg.cluster_size = default_cluster;
    }

    // Image option: clamp choices that do not fit the loaded image.
    if let Some(r) = iso {
        if cfg.image_option.is_windows_to_go() && !r.has_wintogo {
            cfg.image_option = ImageOption::StandardWindowsInstallation;
        }
        if matches!(cfg.image_option, ImageOption::Persistence { size_mb } if size_mb > 0)
            && !(r.uses_casper || r.has_persistence)
        {
            cfg.image_option = ImageOption::StandardWindowsInstallation;
        }
        if !cfg.user_edited_label {
            if let Some(label) = &r.volume_label {
                cfg.volume_label = label.chars().take(cfg.file_system.max_label_len()).collect();
            }
        }
    }
    if !cfg.user_edited_label && cfg.volume_label.is_empty() {
        if let Some(label) = device.and_then(|d| d.label.clone()) {
            cfg.volume_label = label.chars().take(cfg.file_system.max_label_len()).collect();
        }
    }

    // Advanced checkboxes disabled by the current layout.
    cfg.advanced_drive.add_old_bios_fixes &= can_enable_old_bios_fixes(
        cfg.boot_selection,
        cfg.partition_scheme,
        cfg.target_system,
        iso,
    );
    cfg.advanced_drive.enable_uefi_media_validation &= can_enable_uefi_validation(
        cfg.boot_selection,
        cfg.target_system,
        iso,
        &cfg.advanced_drive,
        &cfg.image_option,
    );

    // WUE constraints: S-Mode requires expert mode and forbids BypassNRO.
    if !cfg.advanced_drive.expert_mode {
        cfg.wue.force_s_mode = false;
    }
    if cfg.wue.force_s_mode {
        cfg.wue.bypass_online_account = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn advanced_boot_toggle_controls_visibility() {
        assert_eq!(allowed_boot_selections(false).len(), 4);
        assert_eq!(allowed_boot_selections(true).len(), 10);
        assert!(BootSelection::UefiNtfs.is_advanced());
        assert!(!BootSelection::FreeDos.is_advanced());
    }

    #[test]
    fn cluster_tables_cover_rufus_size_thresholds() {
        let (allowed, default) = allowed_cluster_sizes(FileSystem::Fat32, 512 * MIB, 512);
        assert_eq!(default, ClusterSize::Bytes(4 * KIB as u32));
        assert!(allowed.contains(&ClusterSize::Bytes(512)));
        assert!(allowed.contains(&ClusterSize::Bytes(8 * KIB as u32)));
        assert!(!allowed.contains(&ClusterSize::Bytes(16 * KIB as u32)));

        let (allowed_1g, _) = allowed_cluster_sizes(FileSystem::Fat32, GIB, 512);
        assert!(allowed_1g.contains(&ClusterSize::Bytes(16 * KIB as u32)));

        let (_, default) = allowed_cluster_sizes(FileSystem::Fat32, 64 * GIB, 512);
        assert_eq!(default, ClusterSize::Bytes(32 * KIB as u32));

        let (_, default) = allowed_cluster_sizes(FileSystem::Exfat, 64 * GIB, 512);
        assert_eq!(default, ClusterSize::Bytes(128 * KIB as u32));
    }
}
