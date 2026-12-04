# Rufix — Rufus 4.17 Feature & Option Parity Specification (Clean-Room Linux)

> **Policy: No Presets.**  
> Rufix follows **Rufus 4.17** directly. All synthetic presets (`just-works`, `clean-private`, `gaming-rig`, `virtual-machine`, `hands-off`) are removed across the core library, CLI, GPUI desktop app, tests, and documentation. Users get the exact same controls, dynamic compatibility rules, and Windows User Experience (WUE) dialog options as Rufus.

> **Clean-Room Rule.**  
> No GPLv3 source code, binary blobs, icons, or resource files may be copied from `/rufus/`. Everything in Rufix is an independent MIT-licensed Rust implementation matching Rufus's documented behavior on Linux.

---

## 1. Main Window Options — Drive Properties

| Rufus Control | Rust Model (`src/options.rs`) | Values & Behavior |
|---|---|---|
| **Device** | `BlockDevice` (`src/devices.rs`) | Lists USB removable drives (`tran == "usb" && rm == true`) by default. When `list_usb_hard_drives` is enabled, also includes non-removable USB drives (`tran == "usb"`). Never allows selecting a device with `has_system_mount == true` (`/`, `/boot`, `/boot/efi`, `/home`, etc.). Also captures `sector_size` (default `512`). |
| **Save Drive to Image (`...`)** | `save_drive_to_image(device, out_path)` | Streams the raw block device to a `.img` / `.vhd` raw disk image file with `fsync`. |
| **Boot selection** | `BootSelection` | **Standard (always visible):**<br>• `NonBootable` — *Non bootable*<br>• `DiskOrIsoImage` — *Disk or ISO image (Please select)*<br>• `MsDos` — *MS-DOS*<br>• `FreeDos` — *FreeDOS*<br>**Advanced (`show_advanced_drive_properties == true`):**<br>• `Syslinux4` — *Syslinux 4.x*<br>• `Syslinux6` — *Syslinux 6.x*<br>• `ReactOs` — *ReactOS*<br>• `Grub2` — *Grub 2*<br>• `Grub4Dos` — *Grub4DOS*<br>• `UefiNtfs` — *UEFI:NTFS* |
| **SELECT** | `iso_path: Option<PathBuf>` | Opens native file picker for `.iso`, `.img`, `.vhd`, `.vhdx`, `.raw`. Triggers `inspect_iso()` and updates allowed/recommended Partition Scheme, Target System, File System, Cluster Size, Image Option, and proposed Volume Label. |
| **Checksums (`#`)** | `ImageChecksums` (`src/hash.rs`) | Single-pass streaming computation of **MD5**, **SHA-1**, **SHA-256**, and **SHA-512** of the selected image. The SHA-256 is looked up in the bundled official table (`src/isodb.rs`, `data/windows-iso-sha256.json`): *matches official …* / *not in database*. |
| **Download (Fido)** | `download::download_windows` (`src/download.rs`) | Rufus downloads ISOs through the Fido script; Rufix talks to the same public Microsoft software-download service via `curl` (edition → language SKUs → per-arch links), downloads resumably into `<name>.part`, and verifies the result against the official table (mismatch → `<name>.bad` + error). A Sentinel (bot-screening) refusal is reported with a browser fallback (`--url <link>`); Rufix does not try to bypass it. |
| **Image option** | `ImageOption` | Displayed contextually:<br>• For Windows ISOs (`has_wintogo`): `StandardWindowsInstallation` (*Standard Windows installation*) vs `WindowsToGo` (*Windows To Go*).<br>• For Linux ISOs with persistence (`uses_casper` or `has_persistence`): `Persistence { size_mb: u64 }` (`0` = No persistence, slider/numeric value in MB or GB). |
| **Partition scheme** | `PartitionScheme` | • `Mbr` — *MBR*<br>• `Gpt` — *GPT*<br>• `SuperFloppyDisk` — *Super Floppy Disk* (allowed only when `BootSelection::NonBootable`) |
| **Target system** | `TargetSystem` | • `BiosOrUefiCsm` — *BIOS (or UEFI-CSM)*<br>• `UefiNonCsm` — *UEFI (non CSM)*<br>• `BiosOrUefi` — *BIOS or UEFI* (shown when `BootSelection::NonBootable` or dual-bootable ISOHybrid/non-Windows media) |
| **Show advanced drive properties** (`▾`) | `AdvancedDriveProperties` | Collapsible toggle revealing:<br>• `list_usb_hard_drives: bool` (*List USB Hard Drives*)<br>• `add_old_bios_fixes: bool` (*Add fixes for old BIOSes (extra partition, align, etc.)*)<br>• `enable_uefi_media_validation: bool` (*Enable runtime UEFI media validation*)<br>• `allow_dual_uefi_bios: bool` (*Allow dual UEFI + BIOS mode*, Rufus `Alt+E`)<br>• `expert_mode: bool` (*Expert mode* — reveals `Restrict Windows to S-Mode` in WUE and advanced warnings) |

---

## 2. Main Window Options — Format Options

| Rufus Control | Rust Model (`src/options.rs`) | Values & Behavior |
|---|---|---|
| **Volume label** | `volume_label: String` + `user_edited_label: bool` | Automatically proposed from ISO volume label (or device label / size) unless manually edited by the user. Sanitized per target FS:<br>• `Fat16`, `Fat32`, `Exfat`: ASCII alphanumeric/`_`/`-`/` `, max **11** chars, uppercase on FAT.<br>• `Ext2`, `Ext3`, `Ext4`: max **16** chars.<br>• `Ntfs`, `Udf`: max **32** chars. |
| **File system** | `FileSystem` | `Fat16`, `Fat32`, `Ntfs`, `Udf`, `Exfat`, `Ext2`, `Ext3`, `Ext4`.<br>When `FileSystem::Fat32` is selected on drives `> 32 GiB` (`32 * 1024^3` bytes), UI label displays **`Large FAT32`**. |
| **Cluster size** | `ClusterSize` | `Default` or exact bytes (`512`, `1024`, `2048`, `4096`, `8192`, `16384`, `32768`, `65536`, `131072`, `262144`, `524288`, `1048576`, `2097152`, `4194304`, `8388608`, `16777216`, `33554432`). Allowed set and `(Default)` are computed dynamically by `src/rules.rs` matching Rufus's disk-size tables and filtered against `sector_size`. |
| **Show advanced format options** (`▾`) | `AdvancedFormatOptions` | Collapsible toggle revealing:<br>• `quick_format: bool` (default `true`)<br>• `create_extended_label_and_icon: bool` (default `true` — writes `autorun.inf` with `label=...` when formatted media is mounted)<br>• `check_bad_blocks: bool` (default `false`) + `bad_blocks_passes: BadBlocksPasses` |
| **Bad blocks passes** | `BadBlocksPasses` | • `OnePass` — *1 pass*<br>• `TwoPasses` — *2 passes*<br>• `FourPassesSlc` — *4 passes (SLC)*<br>• `FourPassesMlc` — *4 passes (MLC)*<br>• `FourPassesTlc` — *4 passes (TLC)* |

---

## 3. ISOHybrid Write Mode Dialog

When `BootSelection::DiskOrIsoImage` has `iso_report.is_isohybrid == true` (and is not DD-only), pressing **START** offers Rufus's exact choice:
- `WriteMode::IsoImage` — **Write in ISO Image mode (Recommended)** (partitions, formats, extracts files, optionally appends persistence / WUE XML).
- `WriteMode::DdImage` — **Write in DD Image mode** (raw block-for-block stream to physical disk).

When `iso_report.is_dd_only == true` (raw `.img`/`.vhd`/non-ISO bootable image), `WriteMode::DdImage` is used directly without ISO extraction.

---

## 4. Windows User Experience (WUE) Dialog (`src/wue.rs`)

Shown on **START** when writing a Windows installation image (unless `has_panther_unattend == true` on the ISO). Every flag maps 1:1 to Rufus 4.17 (`wue.c` / `rufus.h` / `rufus.c`), with **no presets**:

| # | Flag (`WindowsUserExperience`) | Exact Rufus Label | Generated `autounattend.xml` / Action | Conditions & Constraints |
|---|---|---|---|---|
| 1 | `bypass_tpm_secureboot_ram` | Remove requirement for 4GB+ RAM, Secure Boot and TPM 2.0 | `windowsPE` → `Microsoft-Windows-Setup` → `<RunSynchronous>`: `reg add HKLM\SYSTEM\Setup\LabConfig` for `BypassTPMCheck`, `BypassSecureBootCheck`, `BypassRAMCheck` (`REG_DWORD = 1`). | Windows 11 images (user-toggleable). |
| 2 | `bypass_online_account` | Remove requirement for an online Microsoft account | `specialize` → `Microsoft-Windows-Deployment` → `<RunSynchronous>`: `reg add HKLM\Software\Microsoft\Windows\CurrentVersion\OOBE /v BypassNRO /t REG_DWORD /d 1 /f`. | Windows 11 >= 22500. **Incompatible** with `force_s_mode`. |
| 3 | `create_local_account` + `local_username` | Create a local account with username: | `oobeSystem` → `Microsoft-Windows-Shell-Setup` → `<UserAccounts><LocalAccounts><LocalAccount wcm:action="add">` with `Administrators;Power Users` group, blank password (`UABhAHMAcwB3AG8AcgBkAA==`, `PlainText=false`) + `FirstLogonCommands`: `net user "<user>" /logonpasswordchg:yes` & `net accounts /maxpwage:unlimited`. | Rejects reserved names (`Administrator`, `Guest`, `DefaultAccount`, `WDAGUtilityAccount`, `HelpAssistant`, `KRBTGT`, `Local`, `NONE`, `SYSTEM`, etc.); replaces `/\ []:;|=,+*?<>%@&"` with `_`. |
| 4 | `duplicate_regional_options` | Set regional options to the same values as this user's | `oobeSystem` → `<TimeZone>` + `Microsoft-Windows-International-Core` (`InputLocale`, `SystemLocale`, `UserLocale`, `UILanguage`, `UILanguageFallback`), auto-detected from Linux host (`TZ` / `/etc/localtime` + `LANG`). | Optional explicit locale/timezone overrides in CLI/API. |
| 5 | `disable_data_collection` | Disable data collection (Skip privacy questions) | `oobeSystem` → `Microsoft-Windows-Shell-Setup` → `<OOBE>`: `<HideEULAPage>true</HideEULAPage>` and `<ProtectYourPC>3</ProtectYourPC>`. | Also implicitly emitted when `silent_install` is true. |
| 6 | `disable_bitlocker` | Disable BitLocker automatic device encryption | `oobeSystem` → `Microsoft-Windows-SecureStartup-FilterDriver` (`PreventDeviceEncryption=true`) + `Microsoft-Windows-EnhancedStorage-Adm` (`TCGSecurityActivationDisabled=1`). If `silent_install`, also `<DisableEncryptedDiskProvisioning>true</DisableEncryptedDiskProvisioning>` in `windowsPE`. | Standard Windows installation. |
| 7 | `silent_install` + `silent_edition_index` | ⚠SILENTLY⚠ erase disk and install: | `windowsPE` → `DiskConfiguration` (`DiskID=1` label `RUFIX_BOOT` guard + `DiskID=0` `WillWipeDisk=true` EFI 260 MB + MSR 16 MB + Primary NTFS `C:`) + `ImageInstall` (`/IMAGE/INDEX` = `silent_edition_index`) + `Microsoft-Windows-International-Core-WinPE` `<UILanguage>` + `<HideOnlineAccountScreens>true</HideOnlineAccountScreens>` + `<HideWirelessSetupInOOBE>true</HideWirelessSetupInOOBE>`. | **Mandatory safety guard**: GUI requires checking all 3 Rufus acknowledgement checkboxes before enabling OK; CLI requires `--confirm-silent-wipe`. |
| 8 | `qol_enhancements` | QoL improvements (Don't force Copilot, OneDrive, Outlook, Fast Startup, etc.) | `specialize`: disables OneDrive (`DisableFileSyncNGSC=1`, deletes `OneDriveSetup.exe`), removes provisioned/installed `*Outlook*` and `*Teams*`. `oobeSystem` `FirstLogonCommands`: disables Fast Startup (`HiberbootEnabled=0`), Copilot (`ShowCopilotButton=0`, `TurnOffWindowsCopilot=1`), search bar icon (`SearchboxTaskbarMode=1`), Bing Search, Consumer Features/Ads, Network Device Metadata, News/Feeds, Chat auto-install, Edge first run; enables Start pins (`Start_Layout=1`) and classic Win10 context menu (`{86ca1aa0-34aa-4e8b-a509-50c905bae2a2}`). | Win11 / general QoL. |
| 9 | `use_ms2023_bootloaders` | Use 'Windows CA 2023' signed bootloaders (Requires a compatible target PC) | Before the wipe, loop-mounts the ISO read-only and requires install image build >= 26200, a standard install (not Windows To Go), x64/ARM64, and `\Windows\Boot\EFI_EX\bootmgfw_EX.efi` + `bootmgr_EX.efi` in `sources/boot.wim`'s boot image (`wimlib-imagex`); anything else is an actionable error. After extraction copies them over `efi/boot/boot{x64,aa64}.efi` and `/bootmgr.efi`, and `FONTS_EX\*_EX.ttf` over matching `efi/microsoft/boot/fonts/*.ttf`. NTFS/exFAT plans note that the UEFI:NTFS v2.8 loader is CA 2011 signed. | Win11 >= 26200 (not Windows To Go). |
| 10 | `apply_skusipolicy` | Apply SkuSiPolicy.p7b on installation (See KB5042562) | `oobeSystem` → `FirstLogonCommands`: `cmd /c mountvol S: /S &amp;&amp; copy %WINDIR%\system32\SecureBootUpdates\SkuSiPolicy.p7b S:\EFI\Microsoft\Boot &amp;&amp; mountvol S: /D`. | Win11 >= 26200. |
| 11 | `offline_internal_drives` | Prevent Windows To Go from accessing internal disks | `offlineServicing` → `Microsoft-Windows-PartitionManager` → `<SanPolicy>4</SanPolicy>`. | Enabled when `ImageOption::WindowsToGo`. |
| 12 | `force_s_mode` | Restrict Windows to S-Mode (INCOMPATIBLE with online account bypass) | `offlineServicing` → `Microsoft-Windows-CodeIntegrity` → `<SkuPolicyRequired>1</SkuPolicyRequired>`. | Shown when `expert_mode == true`. Enabling clears `bypass_online_account`. |

XML placement on target USB:
- If `windowsPE` pass is generated (`silent_install` or `bypass_tpm_secureboot_ram`): written to `/autounattend.xml` on the USB root so Windows Setup executes it in WinPE.
- If no `windowsPE` pass is needed: written to `/sources/$OEM$/$$/Panther/unattend.xml` (and also `/autounattend.xml` if requested) so Setup copies it to `%WINDIR%\Panther\unattend.xml`.

---

## 5. Dynamic Compatibility Matrix (`src/rules.rs`)

### 5.1 Allowed Partition Schemes & Target Systems
- `NonBootable`:
  - Schemes: `MBR`, `GPT`, `SuperFloppyDisk`.
  - Target Systems: `BIOS or UEFI`.
- `DiskOrIsoImage` (no image loaded yet):
  - Schemes: `MBR`, `GPT`; Target: `BIOS (or UEFI-CSM)`, `UEFI (non CSM)`.
- `DiskOrIsoImage` (image loaded):
  - Not EFI-bootable: `MBR` only, `BIOS (or UEFI-CSM)` only.
  - EFI-bootable & BIOS-bootable:
    - If `Windows` & not `allow_dual_uefi_bios` & not `WindowsToGo`: `MBR` (`BIOS (or UEFI-CSM)` / `UEFI (non CSM)`) and `GPT` (`UEFI (non CSM)`), defaulting to `GPT` + `UEFI (non CSM)` (or `MBR` when `allow_dual_uefi_bios`).
    - If non-Windows (or `allow_dual_uefi_bios` / `WindowsToGo`): `MBR` and `GPT`; if `MBR` + BIOS-bootable + EFI-bootable, target allows `BIOS or UEFI`.
  - EFI-bootable only: `GPT` and `MBR` (recommended `GPT`), target `UEFI (non CSM)` only.
  - Drives `> 2 TiB` force `GPT` unless overridden where supported.
- `MsDos`, `FreeDos`, `Syslinux4`, `Syslinux6`, `ReactOs`, `Grub4Dos`, `Grub2`:
  - `MBR` only, `BIOS (or UEFI-CSM)` only.
- `UefiNtfs`:
  - `MBR` or `GPT` (default `GPT`), `UEFI (non CSM)` only.

### 5.2 Allowed File Systems
- `NonBootable`: all 8 (`Fat16`, `Fat32`, `Ntfs`, `Udf`, `Exfat`, `Ext2`, `Ext3`, `Ext4`).
- `MsDos` / `FreeDos`: `Fat16` (if drive `< 4 GiB`), `Fat32` (up to `2 TiB`).
- `DiskOrIsoImage`:
  - `Ntfs` allowed unless Grub2 lacks NTFS support.
  - `Fat16` (`< 4 GiB`) and `Fat32` (`>= 32 MiB`, `< 2 TiB`) allowed when `!has_4gb_file` and compatible with boot mode (on UEFI Windows without `4 GiB` file, `Fat32` is allowed and default; when `has_4gb_file`, `Ntfs` is forced default + `UEFI:NTFS`).
  - `Exfat` allowed when `BootSelection::UefiNtfs` or non-bootable (and allowed if user forces dual/UEFI:NTFS).
- `Grub2`: `Fat16`, `Fat32`, `Ext2`, `Ext3`, `Ext4`. (Rufus also offers `Ntfs`; Rufix doesn't, because the bundled GRUB 2.14 starts from NTFS but can't autoload its commands there and stops at a prompt.)
- `Grub4Dos`: `Fat16`, `Fat32`, `Ntfs`.
- `Syslinux4`, `Syslinux6`, `ReactOs`: `Fat16`, `Fat32`. (Rufus also offers `Ntfs` for `Syslinux6`; Rufix doesn't, because Syslinux 6.03/6.04 boots from NTFS but its NTFS reader can't find its own files on volumes made by current `mkntfs` — "No MFT record found".)
- `UefiNtfs`: `Ntfs`, `Exfat`.

### 5.3 Cluster Size Tables (Rufus `SetFileSystemAndClusterSize`)
- **FAT16** (`disk < 4 GiB`): allowed `512 B` – `64 KiB` scaled by disk size; defaults: `<32M: 512`, `<64M: 1K`, `<128M: 2K`, `<256M: 4K`, `<512M: 8K`, `<1G: 16K`, `<2G: 32K`, `<4G: 64K`.
- **FAT32** (`32 MiB <= disk < 2 TiB`):
  - `32M..64M`: `512` (default `512`)
  - `64M..128M`: `512..1K` (`1K`)
  - `128M..256M`: `512..2K` (`2K`)
  - `256M..8G`: `512..16K/32K` (`4K`)
  - `8G..16G`: `2K..64K` (`8K`)
  - `16G..32G`: `4K..64K` (`16K`)
  - `>= 32G`: `16K..64K` (`32K`)
- **NTFS** (`disk < 256 TiB`): allowed `4K, 8K, 16K, 32K, 64K`; default `4K` (`<16 TiB`).
- **exFAT** (`disk < 256 TiB`): allowed `512 B .. 32 MiB`; defaults: `<256M: 4K`, `<32G: 32K`, `>=32G: 128K`.
- **UDF**, **Ext2**, **Ext3**, **Ext4**: `Default` (ext2/3/4 additionally support `1K`, `2K`, `4K` on Linux `mkfs.ext* -b`).
- Any cluster size `< device.sector_size` is masked out.

### 5.4 Dynamic Advanced Checkboxes
- **`add_old_bios_fixes`**: Enabled only when `partition_scheme == Mbr && target_system == BiosOrUefiCsm && boot_selection != NonBootable && !dd_only`.
- **`enable_uefi_media_validation`**: Enabled only when `boot_selection == DiskOrIsoImage && iso.has_efi_boot && !dd_only && image_option != WindowsToGo && !(target_system == BiosOrUefiCsm && iso.is_windows && !allow_dual_uefi_bios)`.

---

## 6. Linux Backend Mapping

- **Formatting**:
  - `Fat16`: `mkfs.fat -F 16 [-s <sectors_per_cluster>] -n <LABEL> <target>`
  - `Fat32`: `mkfs.fat -F 32 [-s <sectors_per_cluster>] -n <LABEL> <target>`
  - `Ntfs`: `mkfs.ntfs [-Q] -F [-c <cluster_bytes>] -L <LABEL> <target>` (`-Q` iff `quick_format`)
  - `Exfat`: `mkfs.exfat [-c <cluster_bytes>] -L <LABEL> <target>`
  - `Ext2` / `Ext3` / `Ext4`: `mkfs.ext2|ext3|ext4 -F [-b <block_bytes>] -L <LABEL> <target>`
  - `Udf`: `mkudffs` / `mkfs.udf` when installed (returns clear error if `udf` tools are absent on host)
- **Extended Label (`create_extended_label_and_icon`)**: writes `[autorun]\r\nlabel=<raw_label>\r\n` to `autorun.inf` on the mounted target partition when the sanitized label differs or option is enabled.
- **Bad Blocks (`check_bad_blocks`)**: invokes `badblocks -w -s -v` (or native multi-pass pattern write+verify with `0x55`, `0xAA`, `0xFF`, `0x00` matching Rufus's 1/2/4 pass modes) on the unmounted physical device prior to partitioning.
- **Persistence Partition**: for Linux ISOs when `ImageOption::Persistence { size_mb } > 0`, adds a trailing `ext4` partition labeled `casper-rw` (Ubuntu) or `persistence` (Debian/generic, with `persistence.conf` containing `/ union`).
- **Boot selections without an image** (`src/standalone_boot.rs`): after formatting partition 1, `FreeDos`/`ReactOs` write an `ms-sys` MBR and FreeDOS/ReactOS FAT boot record (hidden sectors and drive number patched) plus pinned `KERNEL.SYS`+`COMMAND.COM` / `FREELDR.SYS`; `Grub4Dos` writes the 16-sector `grldr.mbr` plus `grldr`; `Grub2` runs `grub-install --target=i386-pc`; `Syslinux6`/`Syslinux4` run `syslinux`/`syslinux4 --install` plus Syslinux's `mbr.bin`. Upstream files are downloaded from pinned releases and SHA-256-checked on every use; `MsDos` stays refused.
- **Windows-Only Subsystems on Linux**: `MsDos` / `WindowsToGo` validate cleanly in the option model & plan; when an operation requires Windows-only tools (`dism`/`bcdboot`/MS-DOS files), Rufix reports an explicit, actionable diagnostic rather than silently doing the wrong thing.
