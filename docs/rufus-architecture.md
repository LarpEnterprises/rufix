# How Rufus Works — Architectural Analysis & Linux Porting Blueprint

This document summarizes a clean-room architectural analysis of [Rufus](https://github.com/pbatard/rufus) (v4.16) and maps each subsystem to its Linux equivalent for **Rufix**.

> **Clean-room note:** Rufus is GPLv3. Rufix does **not** copy Rufus source code; this document records high-level design patterns, disk layouts, and Windows installer requirements so Rufix can reimplement equivalent behavior natively on Linux.

---

## 1. Rufus Core Pipeline (`FormatThread`)

At its core, Rufus executes a deterministic pipeline when writing a bootable USB drive:

1. **Pre-flight & Layout Planning**
   - Inspects the selected image (`RUFUS_IMG_REPORT`) to determine bootability (`bootmgr`, `bootmgr.efi`, `efi/boot/boot*.efi`, Syslinux, GRUB2), Windows installer presence, `has_4GB_file` (`sources/install.wim` > 4 GiB), and ISOHybrid capability.
   - Determines required extra partitions:
     - `XP_UEFI_NTFS`: added whenever a UEFI-bootable image targets NTFS or exFAT (so UEFI firmware that only speaks FAT can still boot NTFS/exFAT).
     - `XP_PERSISTENCE`: optional Linux live persistence partition (`casper-rw` / `persistence`, ext3/ext4).
     - `XP_ESP | XP_MSR`: for Windows To Go on GPT.
2. **Drive Lock & Unmount**
   - Opens the raw physical disk handle, removes assigned drive letters, deletes existing partitions via VDS, and unmounts logical volumes.
3. **Clear Partition Tables (`ClearMBRGPT`)**
   - Zeroes both the beginning of the disk (MBR + primary GPT header/entries) and the end of the disk (backup GPT header/entries). Skipping the backup GPT causes stale partition tables to reappear on reboot.
4. **Optional Bad Blocks / Fake Flash Check (`BadBlocks`)**
   - Writes deterministic test patterns across blocks and reads them back to detect faulty sectors or counterfeit flash capacity.
5. **Mode Branch: DD Raw Write vs. ISO File-Mode**
   - **DD mode (`WriteDrive`)**: streams raw or decompressed (`.gz`, `.xz`, `.bz2`, `.zst`, `.zip`) bytes directly to the block device, then flushes and exits.
   - **ISO file-mode**:
     1. **Partitioning (`CreatePartition`)**: creates 1 MiB-aligned GPT or MBR partitions. When `XP_UEFI_NTFS` is active:
        - Partition 1 (Main Data Partition): spans from 1 MiB to `(disk_end - uefi_ntfs_size)`, formatted NTFS or exFAT.
        - Partition 2 (`UEFI:NTFS`, ~1 MiB at end of disk): raw-written with `uefi-ntfs.img` (a tiny FAT12/16 filesystem containing the open-source UEFI NTFS/exFAT driver + chainloader).
     2. **Formatting (`FormatPartition`)**: formats the main partition with sanitized volume label and cluster size.
     3. **Bootstrapping (`WriteMBR` / `WritePBR`)**: for BIOS/MBR targets, writes bootable MBR and Partition Boot Record (Windows NT6 boot sector or Syslinux).
     4. **Extraction (`ExtractISO`)**: extracts ISO9660/UDF contents into the mounted main partition.
     5. **Windows User Experience (`CreateUnattendXml`)**: generates an `autounattend.xml` (covering `windowsPE`, `specialize`, and `oobeSystem` passes) and places it on the USB root (plus optional offline registry patching for Win11 `LabConfig` bypasses).
6. **Finalize & Sync**
   - Flushes OS caches, unmounts temporary mountpoints, and reports completion.

---

## 2. Rufus → Linux Subsystem Mapping

| Subsystem | Rufus (Windows) | Rufix (Linux) |
|---|---|---|
| **Device Enumeration** | SetupAPI / `CM_*` / `IOCTL_STORAGE_QUERY_PROPERTY` (`drive.c`, `dev.c`) | `/sys/block/*` + `lsblk --json -b -o ...` (filters `tran == "usb"` or `rm == true`, protects root/system disks) |
| **Privilege Escalation** | UAC manifest (`rufus.manifest`) | `pkexec` / `sudo` / Polkit helper for destructive block operations |
| **Volume Unmount** | `FSCTL_LOCK_VOLUME` / `FSCTL_DISMOUNT_VOLUME` / VDS | `umount` / `udisksctl unmount` on all mounted child partitions + `wipefs -a` |
| **Clear MBR & Backup GPT** | `ClearMBRGPT` via `WriteFile` on `\\.\PhysicalDriveN` | Zero first 2 MiB and last 2 MiB of `/dev/sdX` (or `sgdisk --zap-all`) + `BLKRRPART` ioctl / `partprobe` |
| **Partitioning (GPT / MBR)** | `IOCTL_DISK_SET_DRIVE_LAYOUT_EX` (`CreatePartition`) | `sfdisk` / `sgdisk` with explicit 1 MiB alignment and partition type GUIDs (`EBD0A0A2-...` Basic Data, `C12A7328-...` ESP) |
| **>4 GiB `install.wim` on UEFI** | Dual-partition **NTFS + `UEFI:NTFS`** (or FAT32 + WIM split) | Same two strategies: (1) **NTFS + UEFI:NTFS** (~1 MiB FAT boot partition at end of disk), or (2) **FAT32 + `wimsplit`** (`wimlib-imagex split`) |
| **Formatting** | `fmifs.dll` `FormatEx` / VDS / custom FAT32 & ext2fs | `mkfs.fat -F 32`, `mkfs.ntfs -Q`, `mkfs.exfat`, `mkfs.ext4` |
| **BIOS Boot Sector (MBR)** | Bundled `ms-sys` + custom `mbr.S` | `ms-sys` (when installed) or GRUB2 / Syslinux for BIOS-CSM fallback |
| **ISO Inspection & Extraction** | Embedded `libcdio` (`iso.c`) + `wimlib` | `7z` / `xorriso` / native ISO9660+UDF parser + `wimlib-imagex` (when available) |
| **DD Mode / Compressed Images** | Embedded `bled` (gz/xz/zst/bz2/zip) + `WriteDrive` | Direct `O_DIRECT` / buffered streaming write to `/dev/sdX` with `fsync` and progress reporting |
| **ISO Hashing** | Custom SHA-1/256/512/MD5 (`hash.c`) | Native Rust SHA-256 streaming hasher |
| **Unattended Setup** | Basic `wue.c` (`CreateUnattendXml`) | Full **Rufix Profile (`.rufix.json`) → `autounattend.xml`** engine (Schneegans-inspired presets + wizard + raw XML escape hatch) |

---

## 3. Why Windows ISOs Are Tricky on Linux

Creating a bootable Linux USB on Linux is usually just `dd`. Creating a bootable **Windows 10/11** USB is significantly harder because:

1. **Windows ISOs are NOT ISOHybrid**: `dd`ing a Windows ISO to a USB stick produces an unbootable drive. It must be partitioned, formatted, and extracted.
2. **The 4 GiB FAT32 wall**: Modern Windows 10/11 ISOs contain `sources/install.wim` > 4 GiB (often 4.5–6.5 GiB), which cannot be written to FAT32 without either:
   - Using **NTFS + UEFI:NTFS** (Rufus's signature approach, works on any UEFI firmware even without native NTFS support), or
   - Using **FAT32 + splitting `install.wim`** into `< 4 GiB` `install.swm`, `install2.swm`, ... chunks via `wimlib-imagex split`.
3. **Unattended Setup (`autounattend.xml`)**:
   - Windows Setup automatically reads `\autounattend.xml` from the root of any removable media during `windowsPE`, `specialize`, and `oobeSystem`.
   - Windows 11 hardware checks (TPM 2.0, Secure Boot, 4 GB RAM, CPU) can be bypassed cleanly in `windowsPE` via `HKLM\SYSTEM\Setup\LabConfig`.
   - Microsoft Account (MSA) enforcement can be bypassed via `BypassNRO` / local account creation in `oobeSystem`.
   - **Safety hazard**: leaving a USB with an auto-wipe `autounattend.xml` plugged in can wipe a machine on reboot. Rufix addresses this with an explicit confirmation screen and optional `notautounattend.xml` mode.

---

## 4. Rufix Prototype Architecture (v0.1-dev)

The Linux prototype is structured as a modular Rust crate (`rufix`) with zero heavy runtime dependencies so it compiles into a single fast static-friendly native binary:

```
src/
├── main.rs        # CLI entrypoint & subcommands (devices, inspect, presets, wizard, generate, write)
├── devices.rs     # Linux block device discovery via lsblk JSON + /sys/block safety filtering
├── iso.rs         # ISO inspection (7z listing / Windows detection / >4 GiB check / SHA-256)
├── profile.rs     # .rufix.json schema, built-in presets, plain-English summary generator
├── unattend.rs    # autounattend.xml generator (windowsPE, specialize, oobeSystem, tweaks, scripts)
├── writer.rs      # Linux USB writer pipeline (dry-run planner + unmount, GPT/MBR, mkfs, extract, XML, DD)
└── wizard.rs      # Interactive plain-language CLI wizard ("Who's using this PC?", etc.)
```
