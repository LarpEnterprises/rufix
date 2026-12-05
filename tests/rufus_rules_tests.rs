//! Rufus 4.17 compatibility matrix, cluster size tables, advanced checkbox
//! rules, config reconciliation and checksum test vectors.

use std::io::Write;

use rufix::devices::BlockDevice;
use rufix::hash::compute_all_checksums;
use rufix::iso::IsoReport;
use rufix::options::{
    AdvancedDriveProperties, BootSelection, ClusterSize, FileSystem, ImageOption, PartitionScheme,
    RufusJobConfig, TargetSystem, GIB, KIB, MIB, TIB,
};
use rufix::rules::{
    allowed_boot_selections, allowed_cluster_sizes, allowed_filesystems, allowed_partition_schemes,
    allowed_target_systems, can_enable_old_bios_fixes, can_enable_uefi_validation,
    reconcile_config, recommend_config_defaults,
};

const ADV_DEFAULT: AdvancedDriveProperties = AdvancedDriveProperties {
    list_usb_hard_drives: false,
    add_old_bios_fixes: false,
    enable_uefi_media_validation: false,
    allow_dual_uefi_bios: false,
    expert_mode: false,
};

fn iso(has_efi: bool, has_bios: bool, windows: bool, big: bool, dd_only: bool) -> IsoReport {
    IsoReport {
        path: "mock.iso".into(),
        size_bytes: 6 * GIB,
        is_isohybrid: !dd_only,
        is_dd_only: dd_only,
        is_windows_iso: windows,
        has_efi_boot: has_efi,
        has_bios_boot: has_bios,
        has_panther_unattend: false,
        has_root_autounattend: false,
        has_wintogo: false,
        has_persistence: false,
        uses_casper: false,
        detected_arch: rufix::options::Architecture::Amd64,
        volume_label: Some("WINDOWS".into()),
        install_image_path: Some("sources/install.wim".into()),
        install_image_size: Some(if big { 5 * GIB } else { 4 * GIB / 2 }),
        has_4gb_file: big,
        largest_file_path: Some("sources/install.wim".into()),
        largest_file_size: if big { 5 * GIB } else { 2 * GIB },
        recommended_scheme: if has_efi { PartitionScheme::Gpt } else { PartitionScheme::Mbr },
        recommended_target: if has_efi {
            TargetSystem::UefiNonCsm
        } else {
            TargetSystem::BiosOrUefiCsm
        },
        recommended_fs: if big { FileSystem::Ntfs } else { FileSystem::Fat32 },
        needs_uefi_ntfs: big && has_efi,
        checksums: None,
    }
}

fn disk(size: u64, sector: u32) -> BlockDevice {
    BlockDevice {
        name: "sdb".into(),
        path: "/dev/sdb".into(),
        size_bytes: size,
        model: "Mock".into(),
        vendor: "Rufix".into(),
        transport: "usb".into(),
        removable: true,
        is_usb: true,
        sector_size: sector,
        label: None,
        read_only: false,
        has_system_mount: false,
        partitions: Vec::new(),
    }
}

#[test]
fn boot_selection_visibility_and_labels_match_rufus() {
    let standard = allowed_boot_selections(false);
    assert_eq!(
        standard,
        vec![
            BootSelection::NonBootable,
            BootSelection::DiskOrIsoImage,
            BootSelection::MsDos,
            BootSelection::FreeDos,
            BootSelection::Ventoy,
        ]
    );
    let advanced = allowed_boot_selections(true);
    assert_eq!(advanced.len(), 11);
    for boot in &advanced {
        assert_eq!(boot.is_advanced(), !standard.contains(boot));
        assert!(!boot.display_name().is_empty());
    }
    assert_eq!(BootSelection::UefiNtfs.display_name(), "UEFI:NTFS");
    assert_eq!(BootSelection::Ventoy.display_name(), "Ventoy");
    assert_eq!(
        BootSelection::DiskOrIsoImage.display_name(),
        "Disk or ISO image (Please select)"
    );
}

#[test]
fn partition_scheme_matrix() {
    use BootSelection::*;
    use PartitionScheme::*;
    assert_eq!(
        allowed_partition_schemes(NonBootable, None, &ADV_DEFAULT, &ImageOption::default()),
        vec![Mbr, Gpt, SuperFloppyDisk]
    );
    assert_eq!(
        allowed_partition_schemes(DiskOrIsoImage, None, &ADV_DEFAULT, &ImageOption::default()),
        vec![Mbr, Gpt]
    );
    assert_eq!(
        allowed_partition_schemes(
            DiskOrIsoImage,
            Some(&iso(false, true, false, false, false)),
            &ADV_DEFAULT,
            &ImageOption::default()
        ),
        vec![Mbr]
    );
    assert_eq!(
        allowed_partition_schemes(
            DiskOrIsoImage,
            Some(&iso(true, false, false, false, false)),
            &ADV_DEFAULT,
            &ImageOption::default()
        ),
        vec![Gpt, Mbr]
    );
    assert_eq!(
        allowed_partition_schemes(
            DiskOrIsoImage,
            Some(&iso(true, true, true, false, false)),
            &ADV_DEFAULT,
            &ImageOption::default()
        ),
        vec![Gpt, Mbr]
    );
    assert_eq!(
        allowed_partition_schemes(MsDos, None, &ADV_DEFAULT, &ImageOption::default()),
        vec![Mbr]
    );
    assert_eq!(
        allowed_partition_schemes(UefiNtfs, None, &ADV_DEFAULT, &ImageOption::default()),
        vec![Gpt, Mbr]
    );
}

#[test]
fn target_system_matrix() {
    use PartitionScheme::*;
    use TargetSystem::*;
    assert_eq!(
        allowed_target_systems(
            BootSelection::NonBootable,
            Gpt,
            None,
            &ADV_DEFAULT,
            &ImageOption::default()
        ),
        vec![BiosOrUefi]
    );
    assert_eq!(
        allowed_target_systems(
            BootSelection::DiskOrIsoImage,
            Mbr,
            None,
            &ADV_DEFAULT,
            &ImageOption::default()
        ),
        vec![BiosOrUefiCsm, UefiNonCsm]
    );

    let win_both = iso(true, true, true, false, false);
    assert_eq!(
        allowed_target_systems(
            BootSelection::DiskOrIsoImage,
            Mbr,
            Some(&win_both),
            &ADV_DEFAULT,
            &ImageOption::default()
        ),
        vec![BiosOrUefiCsm, UefiNonCsm]
    );
    let dual = AdvancedDriveProperties {
        allow_dual_uefi_bios: true,
        ..ADV_DEFAULT
    };
    assert_eq!(
        allowed_target_systems(
            BootSelection::DiskOrIsoImage,
            Mbr,
            Some(&win_both),
            &dual,
            &ImageOption::default()
        ),
        vec![BiosOrUefiCsm, UefiNonCsm, BiosOrUefi]
    );
    assert_eq!(
        allowed_target_systems(
            BootSelection::DiskOrIsoImage,
            Gpt,
            Some(&win_both),
            &ADV_DEFAULT,
            &ImageOption::default()
        ),
        vec![UefiNonCsm]
    );
    assert_eq!(
        allowed_target_systems(
            BootSelection::UefiNtfs,
            Gpt,
            None,
            &ADV_DEFAULT,
            &ImageOption::default()
        ),
        vec![UefiNonCsm]
    );
}

#[test]
fn filesystem_matrix_covers_all_eight_types() {
    use FileSystem::*;
    assert_eq!(
        allowed_filesystems(
            BootSelection::NonBootable,
            2 * GIB,
            TargetSystem::BiosOrUefi,
            None,
            &ADV_DEFAULT,
            &ImageOption::default()
        ),
        vec![Fat16, Fat32, Ntfs, Udf, Exfat, Ext2, Ext3, Ext4]
    );
    assert_eq!(
        allowed_filesystems(
            BootSelection::MsDos,
            2 * GIB,
            TargetSystem::BiosOrUefiCsm,
            None,
            &ADV_DEFAULT,
            &ImageOption::default()
        ),
        vec![Fat16, Fat32]
    );
    assert_eq!(
        allowed_filesystems(
            BootSelection::Grub2,
            2 * GIB,
            TargetSystem::BiosOrUefiCsm,
            None,
            &ADV_DEFAULT,
            &ImageOption::default()
        ),
        vec![Fat16, Fat32, Ext2, Ext3, Ext4]
    );
    assert_eq!(
        allowed_filesystems(
            BootSelection::UefiNtfs,
            64 * GIB,
            TargetSystem::UefiNonCsm,
            None,
            &ADV_DEFAULT,
            &ImageOption::default()
        ),
        vec![Ntfs, Exfat]
    );

    // A >4 GiB install.wim keeps NTFS first, but FAT32 stays available
    // because the writer splits the WIM into .swm parts.
    let big = iso(true, true, true, true, false);
    assert_eq!(
        allowed_filesystems(
            BootSelection::DiskOrIsoImage,
            64 * GIB,
            TargetSystem::UefiNonCsm,
            Some(&big),
            &ADV_DEFAULT,
            &ImageOption::default()
        ),
        vec![Ntfs, Fat32]
    );

    // A >4 GiB solid install.esd cannot be split: NTFS is forced.
    let mut big_esd = iso(true, true, true, true, false);
    big_esd.install_image_path = Some("sources/install.esd".into());
    big_esd.largest_file_path = Some("sources/install.esd".into());
    assert_eq!(
        allowed_filesystems(
            BootSelection::DiskOrIsoImage,
            64 * GIB,
            TargetSystem::UefiNonCsm,
            Some(&big_esd),
            &ADV_DEFAULT,
            &ImageOption::default()
        ),
        vec![Ntfs]
    );

    // Any other oversized file (not the install image) also forces NTFS.
    let mut big_other = iso(true, true, true, true, false);
    big_other.largest_file_path = Some("sources/huge.bin".into());
    assert_eq!(
        allowed_filesystems(
            BootSelection::DiskOrIsoImage,
            64 * GIB,
            TargetSystem::UefiNonCsm,
            Some(&big_other),
            &ADV_DEFAULT,
            &ImageOption::default()
        ),
        vec![Ntfs]
    );

    // Windows To Go forces NTFS, while dual-UEFI makes exFAT available in image mode.
    let small = iso(true, true, true, false, false);
    assert_eq!(
        allowed_filesystems(
            BootSelection::DiskOrIsoImage,
            64 * GIB,
            TargetSystem::UefiNonCsm,
            Some(&small),
            &ADV_DEFAULT,
            &ImageOption::WindowsToGo,
        ),
        vec![Ntfs]
    );
    let dual = AdvancedDriveProperties {
        allow_dual_uefi_bios: true,
        ..ADV_DEFAULT
    };
    let fs = allowed_filesystems(
        BootSelection::DiskOrIsoImage,
        64 * GIB,
        TargetSystem::UefiNonCsm,
        Some(&small),
        &dual,
        &ImageOption::StandardWindowsInstallation,
    );
    assert!(fs.contains(&Exfat));
}

#[test]
fn fat_and_exfat_cluster_thresholds_across_drive_sizes() {
    let sizes = [16 * MIB, 512 * MIB, 8 * GIB, 64 * GIB, 4 * TIB];
    let fat16_defaults = [512, 16 * KIB as u32, 64 * KIB as u32, 64 * KIB as u32, 64 * KIB as u32];
    let fat32_defaults = [
        512,
        4 * KIB as u32,
        8 * KIB as u32,
        32 * KIB as u32,
        32 * KIB as u32,
    ];
    let exfat_defaults = [
        4 * KIB as u32,
        32 * KIB as u32,
        32 * KIB as u32,
        128 * KIB as u32,
        128 * KIB as u32,
    ];
    for (i, size) in sizes.iter().enumerate() {
        assert_eq!(
            allowed_cluster_sizes(FileSystem::Fat16, *size, 512).1,
            ClusterSize::Bytes(fat16_defaults[i]),
            "FAT16 default at {size}"
        );
        assert_eq!(
            allowed_cluster_sizes(FileSystem::Fat32, *size, 512).1,
            ClusterSize::Bytes(fat32_defaults[i]),
            "FAT32 default at {size}"
        );
        assert_eq!(
            allowed_cluster_sizes(FileSystem::Exfat, *size, 512).1,
            ClusterSize::Bytes(exfat_defaults[i]),
            "exFAT default at {size}"
        );
        assert_eq!(
            allowed_cluster_sizes(FileSystem::Ntfs, *size, 512).1,
            ClusterSize::Bytes(4 * KIB as u32)
        );
    }
}

#[test]
fn cluster_sizes_are_masked_against_sector_size() {
    let (allowed, default) = allowed_cluster_sizes(FileSystem::Fat32, 512 * MIB, 4096);
    assert!(allowed.iter().all(|c| c.bytes().unwrap_or(0) >= 4096));
    assert_eq!(default, ClusterSize::Bytes(4 * KIB as u32));

    // When even the largest FAT32 cluster is smaller than the sector size,
    // Rufus falls back to the filesystem's automatic (Default) cluster size.
    let (allowed, default) = allowed_cluster_sizes(FileSystem::Fat32, 512 * MIB, 64 * KIB as u32);
    assert_eq!(allowed, vec![ClusterSize::Default]);
    assert_eq!(default, ClusterSize::Default);

    let (allowed, default) = allowed_cluster_sizes(FileSystem::Udf, 64 * GIB, 512);
    assert_eq!(allowed, vec![ClusterSize::Default]);
    assert_eq!(default, ClusterSize::Default);

    let (allowed, default) = allowed_cluster_sizes(FileSystem::Ext4, 64 * GIB, 512);
    assert_eq!(default, ClusterSize::Default);
    assert!(allowed.contains(&ClusterSize::Bytes(1024)));
    assert!(allowed.contains(&ClusterSize::Bytes(4096)));
}

#[test]
fn large_fat32_display_name_and_cluster_display_names() {
    assert_eq!(FileSystem::Fat32.display_name(32 * GIB), "FAT32");
    assert_eq!(FileSystem::Fat32.display_name(32 * GIB + 1), "Large FAT32");
    assert_eq!(ClusterSize::Default.display_name(), "(Default)");
    assert_eq!(ClusterSize::Bytes(512).display_name(), "512 B");
    assert_eq!(ClusterSize::Bytes(4096).display_name(), "4 KB");
}

#[test]
fn old_bios_fixes_and_uefi_media_validation_visibility() {
    assert!(can_enable_old_bios_fixes(
        BootSelection::MsDos,
        PartitionScheme::Mbr,
        TargetSystem::BiosOrUefiCsm,
        None
    ));
    assert!(!can_enable_old_bios_fixes(
        BootSelection::NonBootable,
        PartitionScheme::Mbr,
        TargetSystem::BiosOrUefiCsm,
        None
    ));
    assert!(!can_enable_old_bios_fixes(
        BootSelection::MsDos,
        PartitionScheme::Gpt,
        TargetSystem::BiosOrUefiCsm,
        None
    ));
    assert!(!can_enable_old_bios_fixes(
        BootSelection::MsDos,
        PartitionScheme::Mbr,
        TargetSystem::BiosOrUefiCsm,
        Some(&iso(false, true, false, false, true))
    ));

    let efi = iso(true, true, true, false, false);
    assert!(can_enable_uefi_validation(
        BootSelection::DiskOrIsoImage,
        TargetSystem::UefiNonCsm,
        Some(&efi),
        &ADV_DEFAULT,
        &ImageOption::default()
    ));
    assert!(!can_enable_uefi_validation(
        BootSelection::DiskOrIsoImage,
        TargetSystem::BiosOrUefiCsm,
        Some(&efi),
        &ADV_DEFAULT,
        &ImageOption::default()
    ));
    let dual = AdvancedDriveProperties {
        allow_dual_uefi_bios: true,
        ..ADV_DEFAULT
    };
    assert!(can_enable_uefi_validation(
        BootSelection::DiskOrIsoImage,
        TargetSystem::BiosOrUefiCsm,
        Some(&efi),
        &dual,
        &ImageOption::default()
    ));
    assert!(!can_enable_uefi_validation(
        BootSelection::DiskOrIsoImage,
        TargetSystem::UefiNonCsm,
        Some(&efi),
        &ADV_DEFAULT,
        &ImageOption::WindowsToGo
    ));
    assert!(!can_enable_uefi_validation(
        BootSelection::MsDos,
        TargetSystem::UefiNonCsm,
        Some(&efi),
        &ADV_DEFAULT,
        &ImageOption::default()
    ));
}

#[test]
fn recommendations_follow_image_and_force_gpt_over_two_tib() {
    let small = iso(true, true, true, false, false);
    let rec = recommend_config_defaults(
        BootSelection::DiskOrIsoImage,
        Some(&disk(32 * GIB, 512)),
        Some(&small),
        &ADV_DEFAULT,
        &ImageOption::default(),
    );
    assert_eq!(rec.scheme, PartitionScheme::Gpt);
    assert_eq!(rec.target, TargetSystem::UefiNonCsm);
    assert_eq!(rec.filesystem, FileSystem::Fat32);
    assert!(!rec.needs_uefi_ntfs);

    let huge = disk(3 * TIB, 4096);
    let rec = recommend_config_defaults(
        BootSelection::NonBootable,
        Some(&huge),
        None,
        &ADV_DEFAULT,
        &ImageOption::default(),
    );
    assert_eq!(rec.scheme, PartitionScheme::Gpt);
    assert_eq!(rec.filesystem, FileSystem::Fat32);
    assert_eq!(rec.cluster_size, ClusterSize::Bytes(32 * KIB as u32));
}

#[test]
fn reconcile_config_clamps_every_incompatible_selection() {
    let huge = disk(3 * TIB, 512);
    let big = iso(true, true, true, true, false);
    let mut cfg = RufusJobConfig {
        boot_selection: BootSelection::DiskOrIsoImage,
        partition_scheme: PartitionScheme::Mbr,
        target_system: TargetSystem::BiosOrUefi,
        file_system: FileSystem::Fat32,
        cluster_size: ClusterSize::Bytes(512),
        image_option: ImageOption::WindowsToGo,
        advanced_drive: AdvancedDriveProperties {
            add_old_bios_fixes: true,
            enable_uefi_media_validation: true,
            expert_mode: true,
            ..ADV_DEFAULT
        },
        wue: rufix::options::WindowsUserExperience {
            force_s_mode: true,
            bypass_online_account: true,
            ..Default::default()
        },
        ..Default::default()
    };
    reconcile_config(&mut cfg, Some(&huge), Some(&big));

    assert_eq!(cfg.partition_scheme, PartitionScheme::Gpt);
    assert_eq!(cfg.target_system, TargetSystem::UefiNonCsm);
    assert_eq!(cfg.file_system, FileSystem::Ntfs);
    assert_eq!(cfg.cluster_size, ClusterSize::Bytes(4 * KIB as u32));
    assert_eq!(cfg.image_option, ImageOption::StandardWindowsInstallation);
    assert!(!cfg.advanced_drive.add_old_bios_fixes);
    assert!(cfg.wue.force_s_mode); // expert mode exposes S-Mode
    assert!(!cfg.wue.bypass_online_account); // S-Mode clears BypassNRO
}

#[test]
fn reconcile_config_proposes_iso_label_when_user_has_not_edited_it() {
    let mut cfg = RufusJobConfig {
        volume_label: String::new(),
        user_edited_label: false,
        ..Default::default()
    };
    reconcile_config(&mut cfg, None, Some(&iso(true, true, false, false, false)));
    assert_eq!(cfg.volume_label, "WINDOWS");

    let mut edited = RufusJobConfig {
        volume_label: "MYLABEL".into(),
        user_edited_label: true,
        ..Default::default()
    };
    reconcile_config(&mut edited, None, Some(&iso(true, true, false, false, false)));
    assert_eq!(edited.volume_label, "MYLABEL");

    // Reconcile preserves selected bad_blocks_passes even when check_bad_blocks is false.
    edited.advanced_format.check_bad_blocks = false;
    edited.advanced_format.bad_blocks_passes = rufix::options::BadBlocksPasses::FourPassesTlc;
    reconcile_config(&mut edited, None, None);
    assert_eq!(
        edited.advanced_format.bad_blocks_passes,
        rufix::options::BadBlocksPasses::FourPassesTlc
    );
}

#[test]
fn checksum_vectors_cover_md5_sha1_sha256_sha512() {
    let dir = std::env::temp_dir().join(format!("rufix-vectors-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("abc.bin");
    let mut f = std::fs::File::create(&path).unwrap();
    f.write_all(b"abc").unwrap();
    drop(f);

    let sums = compute_all_checksums(&path).unwrap();
    assert_eq!(sums.size_bytes, 3);
    assert_eq!(sums.md5, "900150983cd24fb0d6963f7d28e17f72");
    assert_eq!(sums.sha1, "a9993e364706816aba3e25717850c26c9cd0d89d");
    assert_eq!(
        sums.sha256,
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert!(sums.sha512.starts_with("ddaf35a193617abacc417349ae204131"));
    assert_eq!(sums.sha512.len(), 128);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn reconcile_keeps_fat32_for_splittable_install_wim() {
    let stick = disk(64 * GIB, 512);
    let big = iso(true, true, true, true, false);
    let mut cfg = RufusJobConfig {
        boot_selection: BootSelection::DiskOrIsoImage,
        partition_scheme: PartitionScheme::Gpt,
        target_system: TargetSystem::UefiNonCsm,
        file_system: FileSystem::Fat32,
        ..Default::default()
    };
    reconcile_config(&mut cfg, Some(&stick), Some(&big));
    assert_eq!(cfg.file_system, FileSystem::Fat32);

    // The recommendation for such an image is still NTFS + UEFI:NTFS.
    let rec = recommend_config_defaults(
        BootSelection::DiskOrIsoImage,
        Some(&stick),
        Some(&big),
        &ADV_DEFAULT,
        &ImageOption::default(),
    );
    assert_eq!(rec.filesystem, FileSystem::Ntfs);
    assert!(rec.needs_uefi_ntfs);
}
