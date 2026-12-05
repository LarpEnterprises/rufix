# How Rufix makes drives boot

This page explains what Rufix puts on a stick so it starts on both modern UEFI PCs and older
BIOS machines. You don't need any of it to use Rufix; it's here for the curious and for
contributors.

- [UEFI:NTFS boot partition](#uefintfs-boot-partition)
- [Large Windows images on FAT32](#large-windows-images-on-fat32)
- [Legacy BIOS boot for Windows](#legacy-bios-boot-for-windows)
- [Legacy BIOS boot for Linux](#legacy-bios-boot-for-linux)
- [Boot selections without an image](#boot-selections-without-an-image)

## UEFI:NTFS boot partition

UEFI firmware usually reads only FAT, so an NTFS or exFAT stick gets a 1 MiB FAT partition at its
end holding the [UEFI:NTFS](https://github.com/pbatard/uefi-ntfs) loader and NTFS/exFAT UEFI
drivers. Rufix builds that partition itself (a pure-Rust FAT12 writer, `src/fat12.rs`) from
pinned upstream releases, checking every file's SHA-256 each time it is used:

| File in partition | Source | License | Secure Boot |
|---|---|---|---|
| `efi/boot/boot{x64,ia32,aa64}.efi` | [pbatard/uefi-ntfs](https://github.com/pbatard/uefi-ntfs) v2.8 (`*_signed.efi`) | GPLv2 | Microsoft UEFI CA 2011 |
| `efi/rufus/ntfs_{x64,ia32,aa64}.efi` | [pbatard/ntfs-3g](https://github.com/pbatard/ntfs-3g) 1.9 (`*_signed.efi`) | GPLv2 | Microsoft UEFI CA 2011 |
| `efi/rufus/exfat_{x64,ia32,aa64}.efi` | [pbatard/efifs](https://github.com/pbatard/efifs) v1.13 | GPLv3 | **Not signed**: exFAT + UEFI:NTFS needs Secure Boot off |

The loader is pinned to v2.8 rather than v2.9 on purpose: v2.9's signed loaders carry only a UEFI
CA 2023 signature while the signed NTFS driver is 2011-signed, so that pair would need both CAs
trusted by the firmware. Boot is tested in QEMU with Secure Boot off.

Rufix doesn't ship these binaries. They are downloaded once into `~/.cache/rufix/` (found there
even when the write runs under `sudo`/`pkexec`), automatically and before the drive is touched.

```bash
rufix uefi-ntfs status                 # pinned versions, hashes, search path, cache state
rufix uefi-ntfs fetch                  # pre-download as your user
rufix uefi-ntfs build -o uefi-ntfs.img # write the 1 MiB partition image
```

`--uefi-ntfs-img`, `RUFIX_UEFI_NTFS_DIR` or `<prefix>/share/rufix/uefi-ntfs` can supply the
payload instead (same hash check).

## Large Windows images on FAT32

FAT32 can't hold files over 4 GiB, and recent Windows `install.wim` files are bigger. On FAT32
Rufix splits `install.wim` into `.swm` parts with `wimlib-imagex`, which Windows Setup reads
natively.

## Legacy BIOS boot for Windows

`mkfs` leaves a "This is not a bootable disk" stub in each new file system, and a fresh partition
table has no MBR boot code, so on its own an MBR stick only boots on UEFI. For ISO-mode Windows
writes on MBR, Rufix runs [`ms-sys`](https://ms-sys.sourceforge.net/) after formatting to write:

- a Windows 7 MBR, which starts the active partition, and
- a Windows NT6 boot record for that partition (NTFS or FAT32), which starts `\bootmgr`.

Rufix then writes the partition's real start sector and BIOS drive number into the boot record
(loop devices and some USB bridges don't report them to `mkfs`), and copies FAT32's boot sector
to its backup. The AppImage carries its own `ms-sys` 2.8.0, built from pinned, hash-checked
source by `packaging/appimage/build-ms-sys.sh`.

When the target system is `BIOS (or UEFI-CSM)` or `BIOS or UEFI`, a missing `ms-sys` stops the
write before the drive is touched. exFAT has no Windows boot record Rufix can write: a BIOS-only
target refuses it, and `BIOS or UEFI` writes it UEFI-only (via UEFI:NTFS). With `UEFI (non CSM)`
the boot code is added when `ms-sys` is installed and skipped otherwise. GPT, super floppy and
DD-mode writes are left alone.

## Legacy BIOS boot for Linux

Rufix picks the loader from the ISO itself, the same way a BIOS boots it from a CD:

| The ISO boots on BIOS with | e.g. | Rufix installs on the stick |
|---|---|---|
| ISOLINUX (`isolinux.bin` + `isolinux.cfg`) | Mint, Debian, Arch, CachyOS, Void | Syslinux: `ldlinux.sys`, a `syslinux.cfg` copied from `isolinux.cfg`, and Syslinux's MBR |
| a GRUB El Torito image (`eltorito.img`) | Fedora, Proxmox | GRUB for BIOS via `grub-install`, plus a one-line `/boot/grub/grub.cfg` handing over to the ISO's own menu |

Syslinux's `.c32` modules only work with the `ldlinux.sys` of the same release, so the ISO's
modules are replaced with the installer's own where names match, and missing `lib*.c32` libraries
are added. GRUB's modules are installed fresh for the same reason.

Live ISOs find their files by volume label (`root=live:CDLABEL=…`, `archisolabel=…`,
`search --label …`), but a FAT label holds only 11 upper-case characters: `Fedora-KDE-Live-42`
becomes `FEDORA-KDE-`. For every Linux ISO-mode write, Rufix points those references at the
drive's real label.

With the default `BIOS or UEFI` target, a missing `syslinux` or GRUB only means no BIOS boot (the
plan says so); a `BIOS (or UEFI-CSM)` target stops the write. Syslinux and GRUB are installed on
FAT only. ISOs that rely on symbolic links (Proxmox VE) can't be copied to FAT at all: write those
in DD mode, as their makers recommend.

The AppImage bundles Syslinux 6.03 (`packaging/appimage/build-syslinux.sh`) and GRUB 2.14 for BIOS
(`packaging/appimage/build-grub.sh`), both from pinned, hash-checked upstream releases. CI boots
both from the extracted AppImage on a RAM disk in QEMU.

## Boot selections without an image

Like Rufus, `rufix format --boot …` (or *Boot selection* in the app and wizard) makes a freshly
formatted MBR drive boot a loader with no image: a DOS prompt or a boot loader waiting for your own
files.

| Boot selection | File systems | MBR | Partition boot record | Files Rufix puts on the drive |
|---|---|---|---|---|
| FreeDOS | FAT16, FAT32 | `ms-sys --mbr` | `ms-sys` FreeDOS boot record | `KERNEL.SYS` (kernel 2046), `COMMAND.COM` (FreeCOM 0.86), an empty `AUTOEXEC.BAT` |
| ReactOS | FAT16, FAT32 | `ms-sys` ReactOS MBR | `ms-sys` ReactOS boot record | `FREELDR.SYS` (0.4.15) and a starter `freeldr.ini` |
| Grub4DOS | FAT16, FAT32, NTFS | Grub4DOS `grldr.mbr` | — | `grldr` (0.4.6a) and a starter `menu.lst` |
| Grub 2 | FAT16, FAT32, ext2/3/4 | `grub-install --target=i386-pc` | — | `/boot/grub` (starts at the GRUB prompt) |
| Syslinux 6.x | FAT16, FAT32 | Syslinux `mbr.bin` | `syslinux --install` | `ldlinux.sys`, `ldlinux.c32` |
| Syslinux 4.x | FAT16, FAT32 | Syslinux `mbr.bin` | `syslinux4 --install` | `ldlinux.sys` |

`MS-DOS` is refused: Rufus takes it from Microsoft's own files.

The FreeDOS, ReactOS and Grub4DOS files are GPL and built by their upstream projects. Rufix
downloads pinned GitHub releases and checks each file's SHA-256 every time it is used:

```bash
rufix boot-files status   # what each selection needs and what's cached
rufix boot-files fetch    # download into ~/.cache/rufix/ ahead of time
```

`RUFIX_FREEDOS_DIR`, `RUFIX_GRUB4DOS_DIR`, `RUFIX_REACTOS_DIR` or `<prefix>/share/rufix/<id>` can
supply them instead (same hash check). Syslinux 4.07's installer is built into the AppImage as
`syslinux4` (`packaging/appimage/build-syslinux4.sh`); elsewhere, install one under that name.

Differences from Rufus:

- Syslinux 6.x is FAT-only: its NTFS reader can't find its own files on volumes made by current
  `mkntfs`.
- GRUB 2 isn't offered on NTFS: the bundled GRUB 2.14 starts from NTFS but can't autoload its
  commands there.

On NTFS, Rufix also writes the partition's real start sector and a standard geometry into the
boot sector, which `mkntfs` leaves at 0 on some devices. The RAM-disk test suite boots each
selection in QEMU (SeaBIOS) on FAT16 and FAT32, plus NTFS for Grub4DOS and ext4 for GRUB 2.
