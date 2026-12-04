//! Legacy BIOS boot code for ISO-mode writes on MBR drives: the plan for
//! Windows and Linux ISOs, and the Windows boot code itself (Linux gets
//! Syslinux or GRUB, see [`crate::linux_boot`]).
//!
//! `mkfs.ntfs` and `mkfs.fat` leave a "This is not a bootable disk" stub in the
//! partition boot record (PBR), and a freshly partitioned disk has no MBR boot
//! code at all, so without this step an MBR Windows stick only boots on UEFI.
//!
//! Rufix writes two pieces of boot code, both with the external `ms-sys` tool
//! (GPL, run as a separate program like `wimlib-imagex` or `7z`):
//!
//! 1. A Windows 7 MBR: chain-loads the active partition's boot record.
//! 2. A Windows NT6 boot record for the partition (NTFS or FAT32): finds and
//!    starts `\bootmgr`.
//!
//! The boot record then gets the partition's real start sector ("hidden
//! sectors") and BIOS drive number written into its BPB. Without that the
//! boot code can't find itself on disk, and `mkfs` can't always fill it in:
//! for example, loop devices don't answer the geometry ioctl that `mkfs` uses.

use anyhow::{bail, Context, Result};
use std::fs::OpenOptions;
use std::io::{Read, Seek, SeekFrom, Write};
use std::process::Command;

use crate::iso::IsoReport;
use crate::options::{BootSelection, FileSystem, PartitionScheme, TargetSystem, WriteMode};
use crate::writer::find_binary;

/// The external tool that writes the boot code.
pub const MS_SYS: &str = "ms-sys";

const SECTOR: usize = 512;
/// BPB offset of the 32-bit "hidden sectors" field (NTFS and FAT32 alike).
const HIDDEN_SECTORS_OFFSET: usize = 0x1C;
/// BPB offsets of the CHS geometry (sectors per track, number of heads).
const SECTORS_PER_TRACK_OFFSET: usize = 0x18;
const HEADS_OFFSET: usize = 0x1A;
/// BIOS number of the first hard disk, which a booted USB stick is.
const BIOS_DRIVE_HDD0: u8 = 0x80;

/// Which Windows boot record a partition gets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowsPbr {
    Ntfs,
    Fat32,
}

impl WindowsPbr {
    pub fn for_fs(fs: FileSystem) -> Option<Self> {
        match fs {
            FileSystem::Ntfs => Some(Self::Ntfs),
            FileSystem::Fat32 => Some(Self::Fat32),
            _ => None,
        }
    }

    fn ms_sys_flag(self) -> &'static str {
        match self {
            Self::Ntfs => "--ntfs",
            Self::Fat32 => "--fat32nt6",
        }
    }

    /// The file system of the boot record, for patching it.
    pub fn pbr_fs(self) -> PbrFs {
        match self {
            Self::Ntfs => PbrFs::Ntfs,
            Self::Fat32 => PbrFs::Fat32,
        }
    }

    fn name(self) -> &'static str {
        self.pbr_fs().name()
    }
}

/// File system of a partition boot record whose BPB Rufix patches with the
/// partition's position (Windows, FreeDOS and ReactOS boot records alike).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PbrFs {
    Fat16,
    Fat32,
    Ntfs,
}

impl PbrFs {
    pub fn for_fs(fs: FileSystem) -> Option<Self> {
        match fs {
            FileSystem::Fat16 => Some(Self::Fat16),
            FileSystem::Fat32 => Some(Self::Fat32),
            FileSystem::Ntfs => Some(Self::Ntfs),
            _ => None,
        }
    }

    /// BPB offset of the BIOS drive number.
    fn drive_number_offset(self) -> usize {
        match self {
            Self::Ntfs | Self::Fat16 => 0x24,
            Self::Fat32 => 0x40,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Fat16 => "FAT16",
            Self::Fat32 => "FAT32",
            Self::Ntfs => "NTFS",
        }
    }

    fn matches(self, sector: &[u8; SECTOR]) -> bool {
        match self {
            Self::Ntfs => &sector[3..11] == b"NTFS    ",
            Self::Fat32 => &sector[82..90] == b"FAT32   ",
            Self::Fat16 => &sector[54..62] == b"FAT16   ",
        }
    }
}

/// Which kind of ISO a BIOS boot plan is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BootOs {
    Windows,
    Linux,
}

/// What a write does about BIOS boot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BiosBootPlan {
    /// Not applicable: DD mode, GPT, super floppy, or an image without a
    /// BIOS boot loader.
    None,
    /// Write the Windows MBR and this boot record. `required` is false when
    /// the target is UEFI only: then the boot code is a bonus, written when
    /// `ms-sys` is installed and skipped (with a note) when it isn't.
    Windows { pbr: WindowsPbr, required: bool },
    /// Install Syslinux or GRUB, whichever the ISO uses for BIOS (decided at
    /// write time from the ISO's files). `required` only for a BIOS-only
    /// target; otherwise a missing loader is skipped with a note.
    Linux { required: bool },
    /// The target is BIOS only, but Rufix can't make this file system boot
    /// on BIOS for this kind of ISO: the write is refused.
    UnsupportedFs(FileSystem, BootOs),
    /// The target is "BIOS or UEFI" on such a file system: the drive gets no
    /// BIOS boot code and boots on UEFI only.
    SkippedFs(FileSystem, BootOs),
}

/// File systems the Linux loaders are installed on (Syslinux needs FAT).
fn linux_bios_fs(fs: FileSystem) -> bool {
    fs.is_fat()
}

/// Decide what BIOS boot code an ISO-mode write gets.
pub fn plan_for_write(
    write_mode: WriteMode,
    scheme: PartitionScheme,
    target: TargetSystem,
    fs: FileSystem,
    iso: Option<&IsoReport>,
) -> BiosBootPlan {
    let Some(iso) = iso.filter(|r| r.has_bios_boot && !r.is_dd_only) else {
        return BiosBootPlan::None;
    };
    if write_mode == WriteMode::DdImage || scheme != PartitionScheme::Mbr {
        return BiosBootPlan::None;
    }
    let (os, supported) = if iso.is_windows_iso {
        let required = target != TargetSystem::UefiNonCsm;
        (BootOs::Windows, WindowsPbr::for_fs(fs).map(|pbr| BiosBootPlan::Windows { pbr, required }))
    } else {
        // "BIOS or UEFI" is the default for Linux ISOs, and Syslinux/GRUB
        // aren't bundled: there a missing loader means a UEFI-only stick
        // (as before Rufix had BIOS boot for Linux), not a refused write.
        let required = target == TargetSystem::BiosOrUefiCsm;
        (BootOs::Linux, linux_bios_fs(fs).then_some(BiosBootPlan::Linux { required }))
    };
    match (supported, target) {
        (Some(plan), _) => plan,
        (None, TargetSystem::BiosOrUefiCsm) => BiosBootPlan::UnsupportedFs(fs, os),
        (None, TargetSystem::BiosOrUefi) => BiosBootPlan::SkippedFs(fs, os),
        (None, TargetSystem::UefiNonCsm) => BiosBootPlan::None,
    }
}

/// True when `ms-sys` can be run.
pub fn ms_sys_available() -> bool {
    Command::new(find_binary(MS_SYS))
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

/// Fail before the disk is touched if a required piece is missing.
pub fn preflight(plan: BiosBootPlan) -> Result<()> {
    match plan {
        BiosBootPlan::Windows { required: true, .. } if !ms_sys_available() => bail!(
            "BIOS boot needs the `{MS_SYS}` tool, which was not found. Install it \
             (https://ms-sys.sourceforge.net/; packaged in the AUR, Gentoo and NixOS, \
             otherwise build it from source), or choose \"UEFI (non CSM)\" as the target system."
        ),
        BiosBootPlan::Linux { required: true } if !crate::linux_boot::any_loader_available() => bail!(
            "BIOS boot of a Linux ISO needs Syslinux or GRUB, and neither was found. Install \
             the `syslinux` package (and GRUB with BIOS support for GRUB-based ISOs), choose \
             \"UEFI (non CSM)\" as the target system, or write in DD mode."
        ),
        BiosBootPlan::UnsupportedFs(fs, BootOs::Windows) => bail!(
            "BIOS boot of Windows needs NTFS or FAT32; {fs:?} has no Windows boot record \
             Rufix can write. Choose NTFS or FAT32, or a target system that includes UEFI."
        ),
        BiosBootPlan::UnsupportedFs(fs, BootOs::Linux) => bail!(
            "BIOS boot of a Linux ISO needs FAT32 (Syslinux only installs on FAT); {fs:?} can't \
             boot it. Choose FAT32, a target system that includes UEFI, or DD mode."
        ),
        _ => Ok(()),
    }
}

/// Short description for write plans, or `None` when there is nothing to
/// say. Problems that will stop the write start with `ERROR:`.
pub fn describe(plan: BiosBootPlan) -> Option<String> {
    match plan {
        BiosBootPlan::Windows { required: true, .. }
        | BiosBootPlan::Linux { required: true }
        | BiosBootPlan::UnsupportedFs(..)
            if preflight(plan).is_err() =>
        {
            Some(format!("ERROR: {}", preflight(plan).unwrap_err()))
        }
        BiosBootPlan::Windows { pbr, required } => Some(format!(
            "Windows 7 MBR + {} NT6 boot record (bootmgr) via {MS_SYS}{}",
            pbr.name(),
            if required { "" } else { ", if installed" }
        )),
        BiosBootPlan::Linux { required } => Some(format!(
            "Syslinux or GRUB, matching the ISO's own BIOS boot loader{}",
            if required { "" } else { ", if installed (otherwise the drive boots on UEFI only)" }
        )),
        BiosBootPlan::SkippedFs(fs, BootOs::Windows) => Some(format!(
            "None: {fs:?} has no Windows boot record, so the drive boots on UEFI only"
        )),
        BiosBootPlan::SkippedFs(fs, BootOs::Linux) => Some(format!(
            "None: Syslinux and GRUB are only installed on FAT, so on {fs:?} the drive boots on UEFI only"
        )),
        BiosBootPlan::UnsupportedFs(..) | BiosBootPlan::None => None,
    }
}

/// Write the Windows MBR to `disk` and the boot record to `part` (partition
/// 1, starting at `part_start_lba` 512-byte sectors). Run after `mkfs` and
/// before anything mounts the partition.
pub fn install_windows_boot_code(disk: &str, part: &str, part_start_lba: u64, pbr: WindowsPbr) -> Result<()> {
    run_ms_sys(&["--force", "--mbr7", disk])?;
    run_ms_sys(&["--force", pbr.ms_sys_flag(), part])?;
    fix_partition_info(part, part_start_lba, pbr.pbr_fs())
}

/// Run `ms-sys` with `args`, failing with its output if it fails.
pub fn run_ms_sys(args: &[&str]) -> Result<()> {
    let exe = find_binary(MS_SYS);
    let out = Command::new(&exe)
        .args(args)
        .output()
        .with_context(|| format!("failed to run {}", exe.display()))?;
    if !out.status.success() {
        bail!(
            "`{MS_SYS} {}` failed ({}): {}{}",
            args.join(" "),
            out.status,
            String::from_utf8_lossy(&out.stdout).trim(),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(())
}

/// Write hidden sectors and the BIOS drive number into the boot record, and
/// keep the backup boot sector (FAT32 and NTFS both have one) in step with it.
pub fn fix_partition_info(part: &str, part_start_lba: u64, pbr: PbrFs) -> Result<()> {
    let mut dev = OpenOptions::new()
        .read(true)
        .write(true)
        .open(part)
        .with_context(|| format!("cannot open {part}"))?;
    let mut sector = [0u8; SECTOR];
    dev.read_exact(&mut sector).with_context(|| format!("cannot read the boot record of {part}"))?;
    let backup = patch_boot_sector_for(&mut sector, part_start_lba, pbr)?;
    for lba in std::iter::once(0).chain(backup) {
        dev.seek(SeekFrom::Start(lba * SECTOR as u64))?;
        dev.write_all(&sector)?;
    }
    dev.sync_all().with_context(|| format!("cannot flush {part}"))?;
    Ok(())
}

/// Patch a boot sector in place. Returns the backup boot sector (as a
/// 512-byte sector number within the partition) to rewrite as well, if any.
pub fn patch_boot_sector(sector: &mut [u8; SECTOR], part_start_lba: u64, pbr: WindowsPbr) -> Result<Option<u64>> {
    patch_boot_sector_for(sector, part_start_lba, pbr.pbr_fs())
}

/// [`patch_boot_sector`] for any [`PbrFs`].
pub fn patch_boot_sector_for(sector: &mut [u8; SECTOR], part_start_lba: u64, pbr: PbrFs) -> Result<Option<u64>> {
    if sector[510..512] != [0x55, 0xAA] {
        bail!("the partition has no boot sector signature");
    }
    if !pbr.matches(sector) {
        bail!("the partition is not {} after formatting", pbr.name());
    }
    let bytes_per_sector = u16::from_le_bytes([sector[11], sector[12]]) as u64;
    if bytes_per_sector < 512 || !bytes_per_sector.is_power_of_two() {
        bail!("implausible bytes-per-sector {bytes_per_sector} in the boot record");
    }
    let hidden = u32::try_from(part_start_lba * 512 / bytes_per_sector)
        .context("partition starts beyond what the boot record can address")?;
    sector[HIDDEN_SECTORS_OFFSET..HIDDEN_SECTORS_OFFSET + 4].copy_from_slice(&hidden.to_le_bytes());
    sector[pbr.drive_number_offset()] = BIOS_DRIVE_HDD0;
    // `mkntfs` leaves the CHS geometry at 0 when it can't ask the device
    // (loop devices, some USB bridges); boot code that converts sectors to
    // CHS (Grub4DOS on NTFS) then fails. Use the usual LBA-mapped geometry.
    for (offset, value) in [(SECTORS_PER_TRACK_OFFSET, 63u16), (HEADS_OFFSET, 255u16)] {
        if sector[offset..offset + 2] == [0, 0] {
            sector[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
        }
    }
    Ok(match pbr {
        PbrFs::Fat16 => None,
        PbrFs::Fat32 => match u16::from_le_bytes([sector[50], sector[51]]) {
            0 | 0xFFFF => None,
            bk => Some(bk as u64 * bytes_per_sector / SECTOR as u64),
        },
        // NTFS keeps its backup boot sector just past the volume, in the
        // partition's last sector; `ntfsfix` checks that it matches.
        PbrFs::Ntfs => {
            let total = u64::from_le_bytes(sector[0x28..0x30].try_into().unwrap());
            (total > 0).then(|| total * bytes_per_sector / SECTOR as u64)
        }
    })
}

/// Refuse boot selections Rufix can't produce, instead of quietly making a
/// drive that doesn't boot.
pub fn check_boot_selection_supported(sel: BootSelection) -> Result<()> {
    match sel {
        BootSelection::MsDos => bail!(
            "MS-DOS boot is not available: Rufus takes MS-DOS from Microsoft's own Windows \
             files, which Rufix can't legally ship. Use FreeDOS instead."
        ),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn windows_iso() -> IsoReport {
        let mut r = crate::iso::raw_image_report("test.iso", 0);
        r.is_dd_only = false;
        r.is_windows_iso = true;
        r.has_bios_boot = true;
        r
    }

    #[test]
    fn plan_only_applies_to_iso_mode_mbr_windows_writes() {
        use FileSystem::*;
        use PartitionScheme::*;
        use TargetSystem::*;
        let w = windows_iso();
        let iso = WriteMode::IsoImage;
        assert_eq!(
            plan_for_write(iso, Mbr, BiosOrUefiCsm, Ntfs, Some(&w)),
            BiosBootPlan::Windows { pbr: WindowsPbr::Ntfs, required: true }
        );
        assert_eq!(
            plan_for_write(iso, Mbr, UefiNonCsm, Fat32, Some(&w)),
            BiosBootPlan::Windows { pbr: WindowsPbr::Fat32, required: false }
        );
        assert_eq!(plan_for_write(iso, Gpt, BiosOrUefiCsm, Ntfs, Some(&w)), BiosBootPlan::None);
        assert_eq!(plan_for_write(iso, SuperFloppyDisk, BiosOrUefiCsm, Ntfs, Some(&w)), BiosBootPlan::None);
        assert_eq!(plan_for_write(WriteMode::DdImage, Mbr, BiosOrUefiCsm, Ntfs, Some(&w)), BiosBootPlan::None);
        assert_eq!(plan_for_write(iso, Mbr, BiosOrUefiCsm, Ntfs, None), BiosBootPlan::None);
        let mut uefi_only = windows_iso();
        uefi_only.has_bios_boot = false;
        assert_eq!(plan_for_write(iso, Mbr, BiosOrUefiCsm, Fat32, Some(&uefi_only)), BiosBootPlan::None);
        let win = BootOs::Windows;
        assert_eq!(plan_for_write(iso, Mbr, BiosOrUefiCsm, Exfat, Some(&w)), BiosBootPlan::UnsupportedFs(Exfat, win));
        assert_eq!(plan_for_write(iso, Mbr, BiosOrUefi, Exfat, Some(&w)), BiosBootPlan::SkippedFs(Exfat, win));
        assert!(preflight(BiosBootPlan::SkippedFs(Exfat, win)).is_ok());
        assert!(describe(BiosBootPlan::UnsupportedFs(Exfat, win)).unwrap().starts_with("ERROR:"));
        assert_eq!(plan_for_write(iso, Mbr, UefiNonCsm, Exfat, Some(&w)), BiosBootPlan::None);
        assert!(preflight(BiosBootPlan::UnsupportedFs(Exfat, win)).is_err());
    }

    #[test]
    fn linux_isos_get_a_linux_plan_on_fat_only() {
        use FileSystem::*;
        use PartitionScheme::*;
        use TargetSystem::*;
        let mut l = windows_iso();
        l.is_windows_iso = false;
        let iso = WriteMode::IsoImage;
        let lin = BootOs::Linux;
        assert_eq!(plan_for_write(iso, Mbr, BiosOrUefiCsm, Fat32, Some(&l)), BiosBootPlan::Linux { required: true });
        // The default target: never refused for a missing loader.
        assert_eq!(plan_for_write(iso, Mbr, BiosOrUefi, Fat32, Some(&l)), BiosBootPlan::Linux { required: false });
        assert!(preflight(BiosBootPlan::Linux { required: false }).is_ok());
        assert_eq!(plan_for_write(iso, Mbr, UefiNonCsm, Fat32, Some(&l)), BiosBootPlan::Linux { required: false });
        assert_eq!(plan_for_write(iso, Gpt, UefiNonCsm, Fat32, Some(&l)), BiosBootPlan::None);
        assert_eq!(plan_for_write(iso, Mbr, BiosOrUefiCsm, Ntfs, Some(&l)), BiosBootPlan::UnsupportedFs(Ntfs, lin));
        assert_eq!(plan_for_write(iso, Mbr, BiosOrUefi, Ext4, Some(&l)), BiosBootPlan::SkippedFs(Ext4, lin));
        assert!(preflight(BiosBootPlan::UnsupportedFs(Ntfs, lin)).unwrap_err().to_string().contains("FAT32"));
        assert!(describe(BiosBootPlan::SkippedFs(Ext4, lin)).unwrap().contains("UEFI only"));
    }

    fn sector(oem: &[u8; 8], fs_type_at_82: Option<&[u8; 8]>) -> [u8; SECTOR] {
        let mut s = [0u8; SECTOR];
        s[3..11].copy_from_slice(oem);
        s[11..13].copy_from_slice(&512u16.to_le_bytes());
        if let Some(t) = fs_type_at_82 {
            s[82..90].copy_from_slice(t);
            s[50..52].copy_from_slice(&6u16.to_le_bytes());
        }
        s[510] = 0x55;
        s[511] = 0xAA;
        s
    }

    #[test]
    fn patch_writes_hidden_sectors_and_drive_number() {
        let mut ntfs = sector(b"NTFS    ", None);
        ntfs[0x28..0x30].copy_from_slice(&409_599u64.to_le_bytes());
        assert_eq!(patch_boot_sector(&mut ntfs, 2048, WindowsPbr::Ntfs).unwrap(), Some(409_599));
        assert_eq!(&ntfs[0x1C..0x20], &2048u32.to_le_bytes());
        assert_eq!(ntfs[0x24], 0x80);
        assert_eq!(&ntfs[0x18..0x1C], &[63, 0, 255, 0], "zero geometry gets the LBA default");

        let mut fat = sector(b"mkfs.fat", Some(b"FAT32   "));
        fat[0x18..0x1C].copy_from_slice(&[32, 0, 64, 0]);
        assert_eq!(patch_boot_sector(&mut fat, 2048, WindowsPbr::Fat32).unwrap(), Some(6));
        assert_eq!(&fat[0x18..0x1C], &[32, 0, 64, 0], "a real geometry is kept");
        assert_eq!(&fat[0x1C..0x20], &2048u32.to_le_bytes());
        assert_eq!(fat[0x40], 0x80);
    }

    #[test]
    fn patch_refuses_the_wrong_file_system() {
        let mut fat = sector(b"mkfs.fat", Some(b"FAT32   "));
        assert!(patch_boot_sector(&mut fat, 2048, WindowsPbr::Ntfs).is_err());
        let mut blank = [0u8; SECTOR];
        assert!(patch_boot_sector(&mut blank, 2048, WindowsPbr::Fat32).is_err());
    }

    #[test]
    fn only_ms_dos_is_refused() {
        use BootSelection::*;
        for ok in [NonBootable, DiskOrIsoImage, UefiNtfs, FreeDos, Syslinux4, Syslinux6, ReactOs, Grub2, Grub4Dos] {
            assert!(check_boot_selection_supported(ok).is_ok(), "{ok:?}");
        }
        assert!(check_boot_selection_supported(MsDos).unwrap_err().to_string().contains("FreeDOS"));
    }

    #[test]
    fn patch_handles_fat16() {
        let mut fat16 = sector(b"mkfs.fat", None);
        fat16[54..62].copy_from_slice(b"FAT16   ");
        assert_eq!(patch_boot_sector_for(&mut fat16, 2048, PbrFs::Fat16).unwrap(), None);
        assert_eq!(&fat16[0x1C..0x20], &2048u32.to_le_bytes());
        assert_eq!(fat16[0x24], 0x80);
        assert!(patch_boot_sector_for(&mut fat16, 2048, PbrFs::Fat32).is_err());
    }
}
