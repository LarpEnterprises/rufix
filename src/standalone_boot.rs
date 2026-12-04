//! Bootable drives without an image: the FreeDOS, Syslinux, GRUB, Grub4DOS
//! and ReactOS boot selections.
//!
//! Like Rufus, these make a freshly formatted MBR drive boot into the chosen
//! loader (a DOS prompt, or a boot loader waiting for its configuration);
//! the user adds their own files afterwards. Each one runs after `mkfs`:
//!
//! | Selection  | MBR                        | Partition boot record           | Files                         |
//! |------------|----------------------------|---------------------------------|-------------------------------|
//! | FreeDOS    | `ms-sys --mbr`             | `ms-sys --fat16free/--fat32free`| `KERNEL.SYS`, `COMMAND.COM`   |
//! | ReactOS    | `ms-sys --mbrreactos`      | `ms-sys --fat16ros/--fat32ros`  | `FREELDR.SYS`, `freeldr.ini`  |
//! | Grub4DOS   | Grub4DOS `grldr.mbr`       | —                               | `grldr`, `menu.lst`           |
//! | GRUB 2     | `grub-install` (i386-pc)   | —                               | `/boot/grub`                  |
//! | Syslinux 6 | Syslinux `mbr.bin`         | `syslinux --install`            | `ldlinux.sys`, `ldlinux.c32`  |
//! | Syslinux 4 | Syslinux `mbr.bin`         | `syslinux4 --install`           | `ldlinux.sys`                 |
//!
//! The DOS and ReactOS files and `grldr` are GPL, built by their upstream
//! projects: Rufix doesn't ship them but downloads pinned releases (see
//! [`crate::payload`]) and checks their SHA-256 every time they are used.
//! MS-DOS is not offered: its files are Microsoft's.

use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::bios_boot::{fix_partition_info, ms_sys_available, run_ms_sys, PbrFs, MS_SYS};
use crate::linux_boot::{self, LinuxLoader};
use crate::options::{BootSelection, FileSystem};
use crate::payload::{Archive, PayloadFile, PayloadSet};
use crate::writer::find_binary;

/// The Syslinux 4.x installer, as bundled in the AppImage or found on `PATH`.
pub const SYSLINUX4: &str = "syslinux4";

/// A boot loader installed by an ISO-less boot selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Loader {
    FreeDos,
    Syslinux4,
    Syslinux6,
    Grub2,
    Grub4Dos,
    ReactOs,
}

impl Loader {
    pub const ALL: [Loader; 6] =
        [Self::FreeDos, Self::Syslinux4, Self::Syslinux6, Self::Grub2, Self::Grub4Dos, Self::ReactOs];

    /// The loader a boot selection installs, if it is an ISO-less bootable one.
    pub fn for_selection(sel: BootSelection) -> Option<Self> {
        match sel {
            BootSelection::FreeDos => Some(Self::FreeDos),
            BootSelection::Syslinux4 => Some(Self::Syslinux4),
            BootSelection::Syslinux6 => Some(Self::Syslinux6),
            BootSelection::Grub2 => Some(Self::Grub2),
            BootSelection::Grub4Dos => Some(Self::Grub4Dos),
            BootSelection::ReactOs => Some(Self::ReactOs),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::FreeDos => "FreeDOS",
            Self::Syslinux4 => "Syslinux 4",
            Self::Syslinux6 => "Syslinux 6",
            Self::Grub2 => "GRUB 2",
            Self::Grub4Dos => "Grub4DOS",
            Self::ReactOs => "ReactOS",
        }
    }

    /// File systems the loader can boot from (the same as the boot
    /// selection's file system list in [`crate::rules`]).
    pub fn supports(self, fs: FileSystem) -> bool {
        use FileSystem::*;
        match self {
            // Syslinux 6.03/6.04 boots from NTFS but its NTFS reader can't
            // find files on volumes made by current mkntfs ("No MFT record
            // found"), so it is offered on FAT only.
            Self::FreeDos | Self::Syslinux4 | Self::Syslinux6 | Self::ReactOs => matches!(fs, Fat16 | Fat32),
            Self::Grub4Dos => matches!(fs, Fat16 | Fat32 | Ntfs),
            // GRUB 2.14 (the AppImage's) boots from NTFS but can't autoload
            // its commands there, so it stops at a prompt that can't even
            // `echo`. Not offered on NTFS until that's fixed.
            Self::Grub2 => matches!(fs, Fat16 | Fat32 | Ext2 | Ext3 | Ext4),
        }
    }

    /// The pinned upstream files this loader needs, if any.
    pub fn payload(self) -> Option<PayloadSet> {
        let (files, version) = match self {
            Self::FreeDos => (FREEDOS_FILES, "kernel 2046 + FreeCOM 0.86"),
            Self::Grub4Dos => (GRUB4DOS_FILES, "0.4.6a (2020-08-09)"),
            Self::ReactOs => (REACTOS_FILES, "0.4.15 FreeLoader"),
            _ => return None,
        };
        let slug = match self {
            Self::FreeDos => "freedos-ke2046-com086",
            Self::Grub4Dos => "grub4dos-0.4.6a-2020-08-09",
            _ => "reactos-0.4.15-freeldr",
        };
        Some(PayloadSet {
            id: slug.to_string(),
            description: format!("{} {version}", self.name()),
            env_dir: match self {
                Self::FreeDos => "RUFIX_FREEDOS_DIR",
                Self::Grub4Dos => "RUFIX_GRUB4DOS_DIR",
                _ => "RUFIX_REACTOS_DIR",
            },
            share_dir: slug,
            files,
        })
    }
}

/// FreeDOS: kernel (FAT32-capable 8086 build) and the FreeCOM shell.
const FREEDOS_FILES: &[PayloadFile] = &[
    PayloadFile {
        asset: "KERNEL.SYS",
        url: "https://github.com/FDOS/kernel/releases/download/ke2046/ke2046_86f32.zip",
        sha256: "caef77bb181de0a055ab4d88894867db022fd360713fe6b7da944b7d8d56f46d",
        image_path: "KERNEL.SYS",
        archive: Some(Archive {
            sha256: "72bc3cf6a075cb2d91679687be3e726eff6f4dcbdd768faf958dd1b9f865c294",
            members: &["bin/kernel.sys"],
        }),
    },
    PayloadFile {
        asset: "COMMAND.COM",
        url: "https://github.com/FDOS/freecom/releases/download/com086/command.zip",
        sha256: "d33d3e0a3a0c02ef74d9b9e6d72a3adc7969630bacb7ec8e4e6a7cb197dcefb2",
        image_path: "COMMAND.COM",
        archive: Some(Archive {
            sha256: "b0cbfc65f58a2f0f2b88f172bf2a99a306b761ed5b10edcc668f9f047cf42f68",
            members: &["BIN/COMMAND.COM"],
        }),
    },
];

/// Grub4DOS: the last BIOS build published on GitHub. `grldr.mbr` is its
/// 8 KiB MBR: boot code for sector 0 plus a helper for the 15 sectors after
/// it (ms-sys only writes the first sector, which then stops at "Missing
/// helper"). It is also copied to the drive, as `bootlace` would use it.
const GRUB4DOS_URL: &str =
    "https://github.com/chenall/grub4dos/releases/download/2020-08-09-0da21fe/grub4dos-0.4.6a-2020-08-09.7z";
const GRUB4DOS_SHA256: &str = "73fd88d7eb231bf0321f6159e0f40e7d4dd18529d8b6f6dde2a0f1b2555c571f";
const GRUB4DOS_FILES: &[PayloadFile] = &[
    PayloadFile {
        asset: "grldr",
        url: GRUB4DOS_URL,
        sha256: "dece3f8d20f84ae0d0fb892b5c3a2d19e7233d0d8885b0027a6f43d77239128d",
        image_path: "grldr",
        archive: Some(Archive { sha256: GRUB4DOS_SHA256, members: &["grub4dos-0.4.6a/grldr"] }),
    },
    PayloadFile {
        asset: "grldr.mbr",
        url: GRUB4DOS_URL,
        sha256: "f5c6e8e2c1eb7380285fa9cb1c9168e92d5b3b55cde052c043ba81ed17b9acef",
        image_path: "grldr.mbr",
        archive: Some(Archive { sha256: GRUB4DOS_SHA256, members: &["grub4dos-0.4.6a/grldr.mbr"] }),
    },
];

/// ReactOS: FreeLoader from the 0.4.15 boot CD (a ~117 MB download, of which
/// only the 400 KiB `freeldr.sys` is kept).
const REACTOS_FILES: &[PayloadFile] = &[PayloadFile {
    asset: "freeldr.sys",
    url: "https://github.com/reactos/reactos/releases/download/0.4.15-release/ReactOS-0.4.15-release-1-gdbb43bbaeb2-x86-iso.zip",
    sha256: "021712a19fc74cfdcf78016fe225ee3519838cfa33f447571e1f6913dc381888",
    image_path: "FREELDR.SYS",
    archive: Some(Archive {
        sha256: "2be97d87fd43c93185aa841c1742fe9265c58aba0e517e20122df19d9add1935",
        members: &["ReactOS-0.4.15-release-1-gdbb43bbaeb2-x86.iso", "loader/freeldr.sys"],
    }),
}];

const GRUB4DOS_MENU: &str = "\
# Written by Rufix. Add your own entries; see the Grub4DOS documentation.
timeout 30
default 0

title Grub4DOS command line
commandline

title Reboot
reboot

title Power off
halt
";

const FREELDR_INI: &str = "\
; Written by Rufix. Copy a ReactOS installation to \\ReactOS, or edit the entries.
[FREELOADER]
DefaultOS=ReactOS
TimeOut=10

[Display]
TitleText=ReactOS boot drive

[Operating Systems]
ReactOS=\"ReactOS\"

[ReactOS]
BootType=Windows2003
SystemPath=\\ReactOS
";

/// FreeCOM asks for the date and time when there is no AUTOEXEC.BAT.
const AUTOEXEC_BAT: &str = "@ECHO OFF\r\n";

fn runs(program: &Path, arg: &str) -> bool {
    Command::new(program).arg(arg).output().is_ok_and(|o| o.status.success())
}

/// The Syslinux 4 installer, if one runs.
pub fn syslinux4() -> Option<PathBuf> {
    let p = find_binary(SYSLINUX4);
    runs(&p, "--version").then_some(p)
}

/// (loader, file system) pairs found ready. The GUI asks on every redraw,
/// and checking runs several programs; only "ready" is remembered, so a tool
/// installed while Rufix runs is noticed at once.
static READY: std::sync::Mutex<Vec<(Loader, FileSystem)>> = std::sync::Mutex::new(Vec::new());

/// What is missing to install `loader` on `fs`: tools now, and the tools to
/// fetch the payload when it isn't on disk yet.
pub fn missing(loader: Loader, fs: FileSystem) -> Vec<String> {
    if READY.lock().is_ok_and(|r| r.contains(&(loader, fs))) {
        return Vec::new();
    }
    let missing = check_missing(loader, fs);
    if missing.is_empty() {
        if let Ok(mut r) = READY.lock() {
            r.push((loader, fs));
        }
    }
    missing
}

fn check_missing(loader: Loader, fs: FileSystem) -> Vec<String> {
    let mut missing = Vec::new();
    if !loader.supports(fs) {
        missing.push(format!("{} can't boot from {fs:?}", loader.name()));
        return missing;
    }
    match loader {
        Loader::Grub4Dos => {}
        Loader::FreeDos | Loader::ReactOs => {
            if !ms_sys_available() {
                missing.push(format!(
                    "the `{MS_SYS}` tool (https://ms-sys.sourceforge.net/; bundled in the AppImage)"
                ));
            }
        }
        Loader::Grub2 => missing.extend(linux_boot::missing_for(&LinuxLoader::Grub { config: String::new() })),
        Loader::Syslinux6 => {
            missing.extend(linux_boot::missing_for(&LinuxLoader::Syslinux { dir: String::new() }))
        }
        Loader::Syslinux4 => {
            if syslinux4().is_none() {
                missing.push(format!(
                    "the Syslinux 4 installer (`{SYSLINUX4}`; bundled in the AppImage, otherwise build \
                     `linux/syslinux` from syslinux-4.07 and install it as `{SYSLINUX4}`)"
                ));
            }
            if linux_boot::syslinux_mbr().is_none() {
                missing.push("Syslinux's mbr.bin (install the `syslinux` package)".into());
            }
        }
    }
    if let Some(set) = loader.payload() {
        if set.find().is_none() {
            for tool in ["curl", "7z"] {
                if !runs(&find_binary(tool), if tool == "7z" { "i" } else { "--version" }) {
                    missing.push(format!("`{tool}`, to download {}", set.description));
                }
            }
        }
    }
    missing
}

/// Fail before the disk is touched if something `loader` needs is missing.
pub fn preflight(loader: Loader, fs: FileSystem) -> Result<()> {
    let missing = missing(loader, fs);
    if !missing.is_empty() {
        bail!("{} boot needs {}", loader.name(), missing.join("; "));
    }
    Ok(())
}

/// One-line description for plans; starts with `ERROR:` when the write
/// would be refused.
pub fn describe(loader: Loader, fs: FileSystem) -> String {
    if let Err(e) = preflight(loader, fs) {
        return format!("ERROR: {e}");
    }
    let source = |set: Option<PayloadSet>| match set {
        Some(set) => match set.find() {
            Some(dir) => format!(" from {} (in {})", set.description, dir.display()),
            None => format!(" from {} (downloaded first)", set.description),
        },
        None => String::new(),
    };
    match loader {
        Loader::FreeDos => format!(
            "DOS MBR + FreeDOS {} boot record via {MS_SYS}; KERNEL.SYS and COMMAND.COM{}",
            PbrFs::for_fs(fs).map_or("", PbrFs::name),
            source(loader.payload())
        ),
        Loader::ReactOs => format!(
            "ReactOS MBR + {} boot record via {MS_SYS}; FREELDR.SYS{} and a starter freeldr.ini",
            PbrFs::for_fs(fs).map_or("", PbrFs::name),
            source(loader.payload())
        ),
        Loader::Grub4Dos => format!(
            "Grub4DOS MBR (grldr.mbr); grldr{} and a starter menu.lst",
            source(loader.payload())
        ),
        Loader::Grub2 => "GRUB 2 for BIOS (grub-install --target=i386-pc), starts at the GRUB prompt".into(),
        Loader::Syslinux6 => "Syslinux 6 (syslinux --install + mbr.bin), starts at the boot: prompt".into(),
        Loader::Syslinux4 => format!("Syslinux 4 ({SYSLINUX4} --install + mbr.bin), starts at the boot: prompt"),
    }
}

/// Files fetched (or found) before the disk is touched. Removes any scratch
/// download directory when dropped.
pub struct Prepared {
    pub loader: Loader,
    payload_dir: Option<PathBuf>,
    scratch: PathBuf,
}

impl Drop for Prepared {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.scratch);
    }
}

/// Check tools and get the pinned files onto disk (downloading them if
/// needed). Call before touching the target disk.
pub fn prepare(loader: Loader, fs: FileSystem, log: &mut dyn FnMut(&str)) -> Result<Prepared> {
    preflight(loader, fs)?;
    let scratch = std::env::temp_dir().join(format!("rufix-boot-files-{}", std::process::id()));
    let mut prepared = Prepared { loader, payload_dir: None, scratch };
    if let Some(set) = loader.payload() {
        let dir = set.ensure(&prepared.scratch, log)?;
        set.load(&dir)?;
        prepared.payload_dir = Some(dir);
    }
    Ok(prepared)
}

/// Copy the pinned files into the mounted partition at `root`.
fn copy_payload(prepared: &Prepared, root: &Path) -> Result<()> {
    let (Some(set), Some(dir)) = (prepared.loader.payload(), &prepared.payload_dir) else {
        return Ok(());
    };
    for (dest, data) in set.load(dir)? {
        let path = root.join(dest);
        std::fs::write(&path, data).with_context(|| format!("cannot write {}", path.display()))?;
    }
    Ok(())
}

/// Install the loader. `disk` is the whole drive, `part` its first (MBR)
/// partition starting at `part_start_lba` 512-byte sectors, freshly
/// formatted as `fs` and not mounted. `with_mounted` mounts `part`, runs
/// the closure on the mount point and unmounts it again.
pub fn install(
    prepared: &Prepared,
    disk: &str,
    part: &str,
    part_start_lba: u64,
    fs: FileSystem,
    with_mounted: &mut dyn FnMut(&mut dyn FnMut(&Path) -> Result<()>) -> Result<()>,
) -> Result<()> {
    let loader = prepared.loader;
    if !loader.supports(fs) {
        bail!("{} can't boot from {fs:?}", loader.name());
    }
    let pbr = PbrFs::for_fs(fs);
    if fs == FileSystem::Ntfs {
        // Real partition start, drive number and CHS geometry in the NTFS
        // boot sector: Grub4DOS reads NTFS through them, and `mkntfs` can't
        // always fill them in.
        fix_partition_info(part, part_start_lba, PbrFs::Ntfs)?;
    }
    match loader {
        Loader::FreeDos | Loader::ReactOs => {
            let pbr = pbr.context("no boot record for this file system")?;
            let (mbr, flag) = match (loader, pbr) {
                (Loader::FreeDos, PbrFs::Fat16) => ("--mbr", "--fat16free"),
                (Loader::FreeDos, _) => ("--mbr", "--fat32free"),
                (_, PbrFs::Fat16) => ("--mbrreactos", "--fat16ros"),
                (_, _) => ("--mbrreactos", "--fat32ros"),
            };
            run_ms_sys(&["--force", mbr, disk])?;
            run_ms_sys(&["--force", flag, part])?;
            fix_partition_info(part, part_start_lba, pbr)?;
            with_mounted(&mut |root| {
                copy_payload(prepared, root)?;
                if loader == Loader::FreeDos {
                    std::fs::write(root.join("AUTOEXEC.BAT"), AUTOEXEC_BAT).context("cannot write AUTOEXEC.BAT")?;
                } else {
                    std::fs::write(root.join("freeldr.ini"), FREELDR_INI).context("cannot write freeldr.ini")?;
                }
                Ok(())
            })
        }
        Loader::Grub4Dos => {
            let set = loader.payload().context("Grub4DOS payload")?;
            let dir = prepared.payload_dir.as_ref().context("Grub4DOS files were not prepared")?;
            let files = set.load(dir)?;
            let mbr = &files.iter().find(|(p, _)| *p == "grldr.mbr").context("grldr.mbr")?.1;
            write_grub4dos_mbr(disk, mbr)?;
            with_mounted(&mut |root| {
                copy_payload(prepared, root)?;
                std::fs::write(root.join("menu.lst"), GRUB4DOS_MENU).context("cannot write menu.lst")
            })
        }
        Loader::Grub2 => with_mounted(&mut |root| linux_boot::install_grub(disk, root, None)),
        Loader::Syslinux6 => {
            // ldlinux.sys loads the rest of Syslinux 6 from ldlinux.c32 in the same directory.
            let modules = linux_boot::syslinux_module_dir()
                .context("Syslinux's BIOS modules (ldlinux.c32) were not found")?;
            with_mounted(&mut |root| {
                std::fs::copy(modules.join("ldlinux.c32"), root.join("ldlinux.c32"))
                    .context("cannot copy ldlinux.c32")
                    .map(|_| ())
            })?;
            retry_busy(part, || linux_boot::install_syslinux(disk, part, ""))
        }
        Loader::Syslinux4 => {
            let installer = syslinux4().context("the Syslinux 4 installer was not found")?;
            retry_busy(part, || run(&installer, &["--install", part]))?;
            let mbr = linux_boot::syslinux_mbr().context("Syslinux's mbr.bin was not found")?;
            linux_boot::write_mbr_code(disk, &std::fs::read(&mbr).with_context(|| format!("cannot read {}", mbr.display()))?)
        }
    }
}

/// Grub4DOS's MBR is 16 sectors: its first 440 bytes replace the MBR boot
/// code (keeping the disk signature and partition table), the rest goes in
/// the gap before partition 1, which starts at 1 MiB.
pub fn write_grub4dos_mbr(disk: &str, grldr_mbr: &[u8]) -> Result<()> {
    use std::io::{Seek, SeekFrom, Write};
    if grldr_mbr.len() != 8192 || grldr_mbr[510..512] != [0x55, 0xAA] {
        bail!("grldr.mbr is not a 16-sector Grub4DOS MBR");
    }
    linux_boot::write_mbr_code(disk, &grldr_mbr[..440])?;
    let mut dev = std::fs::OpenOptions::new().write(true).open(disk).with_context(|| format!("cannot open {disk}"))?;
    dev.seek(SeekFrom::Start(512))?;
    dev.write_all(&grldr_mbr[512..]).with_context(|| format!("cannot write the Grub4DOS MBR helper to {disk}"))?;
    dev.sync_all().with_context(|| format!("cannot flush {disk}"))
}

/// The Syslinux installers mount the partition themselves, and fail when
/// their own unmount finds it busy (a desktop's disk monitor looking at the
/// new file system), leaving that mount behind. Wait for udev first; on a
/// "busy" failure, cleanly unmount what the installer left and try again.
fn retry_busy(part: &str, mut f: impl FnMut() -> Result<()>) -> Result<()> {
    let settle = || {
        let _ = Command::new(find_binary("udevadm")).args(["settle", "--timeout=10"]).status();
    };
    settle();
    let mut attempt = 0;
    loop {
        match f() {
            Err(e) if attempt < 4 && e.to_string().contains("busy") => {
                attempt += 1;
                std::thread::sleep(std::time::Duration::from_secs(1));
                unmount_leftovers(part)?;
                settle();
            }
            other => return other,
        }
    }
}

/// Unmount every mount of `part` (retrying for up to 10 s while busy), so a
/// file system an installer left mounted is closed cleanly, dirty bit cleared.
fn unmount_leftovers(part: &str) -> Result<()> {
    let real = std::fs::canonicalize(part).unwrap_or_else(|_| PathBuf::from(part));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let mounts = std::fs::read_to_string("/proc/mounts").unwrap_or_default();
        let targets: Vec<String> = mounts
            .lines()
            .filter_map(|l| {
                let mut f = l.split_whitespace();
                let (src, dst) = (f.next()?, f.next()?);
                (Path::new(src) == real || src == part).then(|| dst.replace("\\040", " "))
            })
            .collect();
        if targets.is_empty() {
            return Ok(());
        }
        for t in &targets {
            let _ = Command::new(find_binary("umount")).arg(t).output();
        }
        if std::time::Instant::now() > deadline {
            bail!("{part} is still mounted at {} after a failed Syslinux install", targets.join(", "));
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
}

fn run(program: &Path, args: &[&str]) -> Result<()> {
    let out = Command::new(program)
        .args(args)
        .output()
        .with_context(|| format!("failed to run {}", program.display()))?;
    if !out.status.success() {
        bail!(
            "`{} {}` failed ({}): {}{}",
            program.display(),
            args.join(" "),
            out.status,
            String::from_utf8_lossy(&out.stdout).trim(),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules::allowed_filesystems;
    use crate::options::{AdvancedDriveProperties, ImageOption, TargetSystem};

    #[test]
    fn every_bootable_selection_but_ms_dos_has_a_loader() {
        for sel in crate::rules::allowed_boot_selections(true) {
            let expected = !matches!(
                sel,
                BootSelection::NonBootable
                    | BootSelection::DiskOrIsoImage
                    | BootSelection::UefiNtfs
                    | BootSelection::MsDos
                    | BootSelection::Ventoy
            );
            assert_eq!(Loader::for_selection(sel).is_some(), expected, "{sel:?}");
        }
    }

    #[test]
    fn supported_file_systems_match_the_rules() {
        const GIB: u64 = 1024 * 1024 * 1024;
        let adv = AdvancedDriveProperties::default();
        for sel in crate::rules::allowed_boot_selections(true) {
            let Some(loader) = Loader::for_selection(sel) else { continue };
            for size in [2 * GIB, 16 * GIB] {
                let allowed = allowed_filesystems(sel, size, TargetSystem::BiosOrUefiCsm, None, &adv, &ImageOption::default());
                assert!(!allowed.is_empty(), "{sel:?}");
                for fs in allowed {
                    assert!(loader.supports(fs), "{sel:?} offers {fs:?}");
                }
            }
        }
    }

    #[test]
    fn payload_tables_are_pinned_and_consistent() {
        for loader in Loader::ALL {
            let Some(set) = loader.payload() else { continue };
            assert!(!set.files.is_empty());
            for f in set.files {
                assert!(f.url.starts_with("https://github.com/"), "{}", f.url);
                assert!(!f.url.to_ascii_lowercase().contains("rufus"), "never fetch Rufus's own files: {}", f.url);
                assert_eq!(f.sha256.len(), 64);
                let a = f.archive.expect("all boot payloads come from upstream archives");
                assert_eq!(a.sha256.len(), 64);
                assert!(!a.members.is_empty());
                assert!(!f.image_path.contains('/'), "boot files go in the root directory");
            }
        }
        assert!(Loader::Grub2.payload().is_none());
    }

    #[test]
    fn unsupported_file_systems_are_refused_up_front() {
        assert!(describe(Loader::FreeDos, FileSystem::Ntfs).starts_with("ERROR:"));
        assert!(preflight(Loader::Syslinux4, FileSystem::Ntfs).unwrap_err().to_string().contains("can't boot"));
        assert!(preflight(Loader::ReactOs, FileSystem::Exfat).is_err());
    }

    #[test]
    fn starter_configs_are_plain_text() {
        assert!(GRUB4DOS_MENU.contains("commandline"));
        assert!(FREELDR_INI.contains("[FREELOADER]"));
        assert!(AUTOEXEC_BAT.ends_with("\r\n"));
    }
}
