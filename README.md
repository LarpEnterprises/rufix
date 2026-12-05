<p align="center">
  <img src="packaging/logo/rufix-logo.png" width="240" alt="Rufix logo: a white USB stick with an ASCII-art Tux printed on it">
</p>

# Rufix

[![AppImage Build & Test](https://github.com/LarpEnterprises/rufix/actions/workflows/appimage.yml/badge.svg?branch=main)](https://github.com/LarpEnterprises/rufix/actions/workflows/appimage.yml)

**Clean-room Linux bootable USB creator with Rufus 4.17 option parity and a built-in Windows User Experience (WUE) unattended setup studio.**

Rufix reproduces the exact **Rufus 4.17** drive, format, write-mode, checksum, bad-blocks, and Windows User Experience controls directly on Linux using an independent MIT-licensed Rust codebase (`rufix` CLI/core + `rufix-gui` GPUI desktop app) — with **zero synthetic presets**. Pick your ISO and USB drive, inspect dynamic partition/filesystem rules, configure any of the 12 explicit WUE checkboxes if installing Windows, review the generated execution plan, and write safely.

> **Current status (`v0.3.1-dev.1`):** Rufus 4.17 parity option & cascade engine, single-pass MD5/SHA-1/SHA-256/SHA-512 hashing, hardware-tested multi-filesystem Linux writer & verifier (with automatic `install.wim` splitting for FAT32, a built-in UEFI:NTFS partition, and BIOS boot code for MBR Windows sticks), 12-option WUE `autounattend.xml` / `unattend.xml` generator, [GPUI](https://gpui.rs) desktop app (`rufix-gui`), and automated x86_64 AppImage CI builds.

### Install (Linux x86_64)

```bash
curl -fsSL https://raw.githubusercontent.com/LarpEnterprises/rufix/main/scripts/install.sh | bash
```

Installs the latest release AppImage for the current user into `~/.local/bin` — no `sudo`, no Rust toolchain, no build dependencies. Works with `zsh` too (`| zsh`), and accepts `--version`, `--no-desktop` and `--uninstall`. See [Getting Started](#getting-started) for all options.

---

## Rufus 4.17 Parity Overview

See [docs/rufus-parity-spec.md](docs/rufus-parity-spec.md) for the complete control-by-control specification and [docs/rufus-architecture.md](docs/rufus-architecture.md) for how Windows/Rufus subsystems map onto Linux.

| Area | Implemented Capabilities |
|---|---|
| **Drive Properties** | Removable USB discovery (`lsblk --json -b`), *List USB Hard Drives* toggle, sector-size tracking, automatic system-mount refusal (`/`, `/boot`, `/home`, etc.), *Save Drive to Image* (raw `.img` backup with `fsync`), *Boot selection* (`Non bootable`, `Disk or ISO image`, `MS-DOS`, `FreeDOS`, and advanced `Syslinux 4.x`/`6.x`, `ReactOS`, `Grub 2`, `Grub4DOS`, `UEFI:NTFS`), contextual *Image option* (`Standard Windows installation`, `Windows To Go`, Linux `Persistence` in MB), *Partition scheme* (`MBR`, `GPT`, `Super Floppy Disk`), *Target system* (`BIOS (or UEFI-CSM)`, `UEFI (non CSM)`, `BIOS or UEFI`). |
| **Advanced Drive Properties** | *List USB Hard Drives*, *Add fixes for old BIOSes*, *Enable UEFI media validation*, *Allow dual UEFI/BIOS (Alt-E)*, *Expert mode* (unlocks S-Mode in WUE), UEFI:NTFS boot partition built automatically (optional `uefi-ntfs.img` override), extra drivers folder (`$WinPEDriver$`). |
| **Format Options** | *File system* (`FAT16`, `FAT32` / `Large FAT32` >32 GiB, `NTFS`, `UDF`, `exFAT`, `ext2`, `ext3`, `ext4`), Rufus-exact *Cluster size* tables masked by device sector size, FS-aware *Volume label* sanitization, *Quick format*, *Create extended label and icon files* (`autorun.inf`), *Check device for bad blocks* (`badblocks -w -s -v`: 1 pass, 2 passes, 4 passes SLC/MLC/TLC). |
| **Image Inspection & Checksums (`#`)** | Detects UEFI/BIOS bootability, `ISOHybrid`, raw DD-only `.img`/`.vhd`/`.raw`, Windows install WIM/ESD files `>4 GiB`, Linux `casper`/Debian persistence layouts, architecture (`amd64`/`arm64`/`x86`); computes **MD5**, **SHA-1**, **SHA-256**, and **SHA-512** in a single streaming pass (`src/hash.rs`), and says whether the SHA-256 matches an official Microsoft ISO from the bundled checksum database (`src/isodb.rs`). |
| **ISO Download** | Fido-style downloader (`src/download.rs`, `rufix download windows`, GUI *Download…*) for Windows 11 x64/Arm64 and Windows 10 22H2 straight from Microsoft, verified against the bundled official SHA-256 table; plus the latest Fedora, Ubuntu, Debian, Arch Linux, CachyOS, PikaOS, Linux Mint and openSUSE Tumbleweed ISOs (`src/distros.rs`, `rufix download linux`), verified against each project's published checksum. Resumable via `curl`; several ISOs can be queued straight into a Ventoy drive. |
| **ISOHybrid Dialog** | Offers *Write in ISO Image mode (Recommended)* vs *Write in DD Image mode* before writing hybrid images (auto-selects DD mode for raw images). |
| **Windows User Experience (12 Flags)** | 1. Bypass 4 GB+ RAM / Secure Boot / TPM 2.0 (`LabConfig`)<br>2. Bypass Microsoft online account requirement (`BypassNRO`)<br>3. Create local account (sanitized + reserved-name checked)<br>4. Duplicate host timezone / locale / keyboard (plus explicit overrides)<br>5. Disable data collection / skip privacy questions (`ProtectYourPC=3`)<br>6. Disable BitLocker automatic device encryption<br>7. Silent unattended Disk 0 wipe & Edition Index install (guarded by 3 mandatory ack checkboxes in GUI / `--confirm-silent-wipe` in CLI)<br>8. Quality-of-Life enhancements (Copilot, OneDrive, Fast Startup, Teams/Outlook cleanup, classic context menu, etc.)<br>9. Use Windows CA 2023 signed bootloaders (swapped in from `boot.wim`'s `EFI_EX` on build 26200+ media)<br>10. Apply `SkuSiPolicy.p7b` (KB5042562)<br>11. Offline internal drives for Windows To Go (`SanPolicy=4`)<br>12. Restrict Windows to S-Mode (Expert mode; mutually exclusive with BypassNRO) |
| **Integrity Verification** | Read-only filesystem checks (`fsck.fat -n`, `ntfsfix -n`, `fsck.exfat -n`, `e2fsck -fn`, `udfinfo`), raw prefix SHA-256 check, write/sync/re-read payload test, and structural validation of generated XML across `windowsPE`, `specialize`, `oobeSystem`, and `offlineServicing`. |
| **Interactive Terminal Wizard** | `rufix wizard` walks through target-drive selection (with USB hard-drive toggle), local image discovery, boot/image/write-mode options, partition scheme, target system, file system, cluster size, label, advanced drive/format properties, all 12 WUE flags, a destructive confirmation, and a live progress bar during partitioning, formatting, DD writing and ISO extraction. |

> **Note:** ISO-mode writes on MBR get BIOS boot code: Windows ISOs a Windows MBR and boot record, Linux ISOs Syslinux or GRUB to match the ISO (see *Legacy BIOS Boot* below). The boot *selections* that need no image (`FreeDOS`, `Syslinux 4.x`/`6.x`, `ReactOS`, `Grub 2`, `Grub4DOS`) make a freshly formatted drive boot that loader (see *Boot Selections Without an Image* below); `MS-DOS` is refused permanently (Rufus takes it from Microsoft's own files).

---

## Architecture

```
┌──────────────────────────────────────────────────────────┐
│                       Presentation                       │
│   rufix-gui (GPUI 0.2.2)   ◄──►   rufix (9-subcmd CLI)   │
└──────────────┬──────────────────────────────┬────────────┘
               │ RufusJobConfig + rules.rs    │ Dry-Run / pkexec
┌──────────────▼──────────────┐  ┌────────────▼────────────┐
│      Unattend Engine        │  │   Linux Disk & Verify   │
│         wue.rs              │  │ devices.rs, iso.rs,     │
│ (windowsPE / specialize /   │  │ hash.rs, badblocks.rs,  │
│  oobeSystem / offlineServ.) │  │ writer.rs, verify.rs    │
└──────────────┬──────────────┘  └────────────┬────────────┘
               └──────────────► USB Drive ◄───┘
```

---

## Getting Started

### Option 1: One-line install (Linux x86_64, no build tools)

Install the latest release AppImage for the current user — no `sudo`, no Rust toolchain, no build dependencies:

```bash
curl -fsSL https://raw.githubusercontent.com/LarpEnterprises/rufix/main/scripts/install.sh | bash
```

The installer is a single POSIX `sh` script, so it runs under `sh`, `dash`, `bash` and `zsh`. It downloads the AppImage from GitHub Releases, verifies its SHA-256 checksum, extracts it to `${PREFIX:-$HOME/.local}/lib/rufix` (so no `libfuse2` is needed), and creates the stable wrappers `rufix` and `rufix-gui` in `${PREFIX:-$HOME/.local}/bin` plus the desktop entry and icon.

```bash
INSTALL_URL=https://raw.githubusercontent.com/LarpEnterprises/rufix/main/scripts/install.sh

# Latest release (bash, zsh, sh and dash all work)
curl -fsSL "$INSTALL_URL" | bash
curl -fsSL "$INSTALL_URL" | zsh

# Pin a specific release
curl -fsSL "$INSTALL_URL" | bash -s -- --version 0.2.0

# Install without the desktop entry and icon
curl -fsSL "$INSTALL_URL" | bash -s -- --no-desktop

# Remove a previous user-local installation
curl -fsSL "$INSTALL_URL" | bash -s -- --uninstall
```

> **Note:** when no GitHub Release (`v*` tag) has been published yet, the installer automatically falls back to downloading and building the `main` source archive (requiring the Rust toolchain and build dependencies listed in Option 3). Once a release is published, `curl ... | bash` uses the prebuilt AppImage with no build tools required.

Prefer not to pipe a script into bash? Download it first and inspect it:

```bash
curl -fsSL -o rufix-install.sh https://raw.githubusercontent.com/LarpEnterprises/rufix/main/scripts/install.sh
less rufix-install.sh
bash rufix-install.sh
```

### Option 2: Install from a checkout (build from source)

Build and install Rufix for the current user from a repository clone, without `sudo` and without writing outside your home directory:

```bash
git clone https://github.com/LarpEnterprises/rufix.git
cd rufix
./scripts/install.sh
```

The script verifies build and runtime dependencies (Rust toolchain, `pkg-config` modules, USB/filesystem tools), builds the workspace in release mode, installs `rufix` and `rufix-gui` to `${PREFIX:-$HOME/.local}/bin`, and adds the desktop entry and icon under `${XDG_DATA_HOME:-$HOME/.local/share}`.

```bash
PREFIX=/custom ./scripts/install.sh   # install binaries into /custom/bin
./scripts/install.sh --skip-deps      # skip the dependency checks
./scripts/install.sh --no-desktop     # skip the .desktop entry and icon
./scripts/install.sh --uninstall      # remove the user-local installation
./scripts/install.sh --help           # show all options
```

Running the same script through a pipe (`curl ... | bash`) selects the prebuilt AppImage path when a release exists, or falls back to building from the `main` source archive; force either with `--mode appimage` or `--mode source`.

### Option 3: Prebuilt packages (AppImage, tarball, `.deb`, `.rpm`)

Automated x86_64 builds (`Rufix-<version>-x86_64.AppImage`, `rufix-<version>-linux-x86_64.tar.gz`, `rufix_<version>_amd64.deb`, and `rufix-<version>-1.x86_64.rpm`, plus `.sha256` checksums) are produced by [GitHub Actions](.github/workflows/appimage.yml) on pushes to `dev` and `main` (workflow artifacts) and published to GitHub Releases on `main` `v*` tags.

```bash
chmod +x Rufix-*.AppImage

# Launch the GPUI desktop app
./Rufix-*.AppImage

# Or invoke the bundled CLI directly
./Rufix-*.AppImage --cli devices
./Rufix-*.AppImage --cli inspect /path/to/Win11.iso --hash
```

### Option 3: Build from Source

Workspace layout:
- `.` (`rufix`) — core Rust library (`src/{options,rules,devices,iso,hash,wue,badblocks,writer,verify,wizard,uefi_ntfs,fat12,bios_boot,linux_boot}.rs`) and CLI (`src/main.rs`)
- `crates/rufix-gui` (`rufix-gui`) — clean dark-neutral GPUI desktop frontend (`src/{app,state,theme,main}.rs`)

Prerequisites:
- Rust toolchain (`cargo`)
- Runtime/test tools: `lsblk`, `sfdisk`, `wipefs`, `partprobe`, `udevadm`, `mkfs.fat`, `mkfs.ntfs`, `mkfs.exfat`, `mkfs.ext4`, `fsck.fat`, `ntfsfix`, `fsck.exfat`, `e2fsck`, `badblocks`, `7z`, `mkisofs` (or `genisoimage`), `wimlib-imagex` (`wimtools`, to split >4 GiB `install.wim` for FAT32 and to take the CA 2023 boot loaders from `boot.wim`), `curl` (to fetch the UEFI:NTFS payload), `ms-sys` (BIOS boot code for MBR Windows sticks; bundled in the AppImage, otherwise from [ms-sys.sourceforge.net](https://ms-sys.sourceforge.net/): packaged in the AUR, Gentoo and NixOS but not Debian/Ubuntu/Fedora, so build it from source there; `/usr/local/bin` is searched even under `pkexec`), `syslinux` and GRUB with BIOS support (`grub-install` plus its `i386-pc` files) for BIOS boot of Linux ISOs (both bundled in the AppImage)
- Optional, for the boot tests: `qemu-system-x86_64` (SeaBIOS is built in) and OVMF (`edk2-ovmf` / `ovmf`) for UEFI
- Native libs for `gpui`: `libxkbcommon`, `libxcb`, `libwayland`, `vulkan`, `fontconfig`, `freetype`, `openssl`, `zstd`, `alsa`, `glib`

```bash
# Build CLI and GPUI desktop app
cargo build --workspace

# Run unit & integration tests
cargo test --workspace

# Launch the GPUI desktop app
cargo run -p rufix-gui
```

### CLI Quick Start

```bash
# 0. Interactive step-by-step flashing wizard (drive + image + all options + progress bar)
#    Use --dry-run to review the plan without writing; run the compiled binary under
#    sudo/pkexec for the real flash (never run `cargo` itself as root).
cargo run -- wizard --dry-run
sudo ./target/debug/rufix wizard

# 1. List removable USB drives (add --usb-hard-drives or --all to view fixed/USB HDDs)
cargo run -- devices

# 2. Inspect an ISO/image and optionally compute MD5 / SHA-1 / SHA-256 / SHA-512
cargo run -- inspect /path/to/Win11.iso --hash

# 3. Compute all four cryptographic hashes in one streaming pass
cargo run -- hash /path/to/Win11.iso

# 3b. Download an official Windows ISO (runs as your normal user; resumes; verifies SHA-256)
cargo run -- download windows --list                       # languages for Windows 11 x64
cargo run -- download windows --lang "English International" --arch x64 --out ~/Downloads
cargo run -- download windows --url '<link copied from Microsoft's page>' --out ~/Downloads
cargo run -- download linux --list                         # distros and editions
cargo run -- download linux fedora --edition kde --out ~/Downloads

# 4. Generate autounattend.xml from explicit WUE flags (no presets). To use an
#    answer file you made elsewhere instead, pass --unattend-file my.xml to write,
#    ventoy or wue: it is checked, then placed as autounattend.xml when it has a
#    windowsPE pass and in sources/$OEM$/$$/Panther/ otherwise.
#    --computer-name NAME, --setup-command CMD (as SYSTEM, during setup) and
#    --first-logon-command CMD (at the first sign-in) can be combined with the flags below.
cargo run -- wue \
  --bypass-tpm-secureboot-ram \
  --bypass-online-account \
  --create-local-account --username Admin \
  --disable-data-collection \
  --summary -o autounattend.xml

# 5. Preview or format a USB drive only (scheme: gpt | mbr | sfd)
cargo run -- format --device /dev/sdX --scheme gpt --fs fat32 --label RUFIX --dry-run
sudo ./target/debug/rufix format --device /dev/sdX --scheme gpt --fs ntfs --label RUFIX_WIN --verify

# 5b. Make a drive boot FreeDOS / Syslinux / GRUB / Grub4DOS / ReactOS without an image
#     (--boot free-dos | syslinux4 | syslinux6 | grub2 | grub4-dos | react-os; MBR only)
cargo run -- boot-files status
sudo ./target/debug/rufix format --device /dev/sdX --boot free-dos --scheme mbr --fs fat32 --label FREEDOS

# 6. Preview or write an ISO/raw image to USB (write-mode: iso | dd)
cargo run -- write \
  --iso /path/to/Win11.iso \
  --device /dev/sdX \
  --boot disk-or-iso-image \
  --scheme gpt \
  --target uefi-non-csm \
  --fs ntfs \
  --bypass-tpm-secureboot-ram \
  --bypass-online-account \
  --dry-run

# 7. Verify an existing partition or raw DD prefix SHA-256
sudo ./target/debug/rufix verify --part /dev/sdX1 --fs fat32

# 8. Save a USB drive to a raw .img backup with fsync
sudo ./target/debug/rufix save-image --device /dev/sdX --output usb-backup.img

# 9. Save a job's settings to a .rufix.json file, then repeat it on any drive
cargo run -- write --iso /path/to/Win11.iso --device /dev/sdX --create-local-account \
  --username Admin --bypass-online-account --dry-run --save-config win11.rufix.json
cargo run -- config show win11.rufix.json
sudo ./target/debug/rufix apply --config win11.rufix.json --device /dev/sdY
```

### Saved Settings (`.rufix.json`)

Every option of a job (boot selection, image or Ventoy images, layout, label, advanced options, drivers folder and Windows setup options) can be saved to a `.rufix.json` file and loaded again: **Save settings** / **Load settings** in the app, or `--save-config`, `rufix apply --config` and `rufix wue --config` on the command line. A file never stores the target drive, dry-run, or the silent-install wipe confirmation, so a file someone sends you can't choose a drive or pre-approve erasing a disk; `rufix apply` asks for `--device` (and `--confirm-silent-wipe` when needed) every time. Options missing from a file take their defaults, so older and hand-written files still load; a file from a newer Rufix with a higher `rufix-config` format number is refused.

```json
{ "rufix-config": 1, "written-by": "rufix 0.4.0", "config": { "boot-selection": "ventoy", "ventoy-images": ["/isos/Win11.iso"], "wue": { "create-local-account": true, "local-username": "Admin" } } }
```

### Windows ISO Download & Checksum Database

`rufix download windows [--release 11|10] [--lang ...] [--arch x64|arm64] [--list] [--out DIR]`
(and the GUI's *Download…* button next to *Choose ISO / IMG…*) gets the language list and
download links from Microsoft's public software-download service, then downloads with
`curl -L --fail -C -` into `<name>.part`. If you interrupt it, run the same command again to resume. The
finished file is hashed and checked against `data/windows-iso-sha256.json`. If the
release, language, arch and build match a bundled entry and the hash differs, the file
is renamed to `<name>.bad` and the command fails. The downloader refuses to run as root.

Before asking for links, Rufix registers its session with Microsoft's screening the
same way the download page's script does, and it sends the page as `Referer` on the
link request. Microsoft still scores each network: one that made too many lookups
(or some VPNs and proxies) is refused for a while, browsers included (`Sentinel`
rejection, message code 715-123130). Rufix doesn't retry a refusal. It says so, and
you can download from the page in your browser. Either copy the link into
`rufix download windows --url <link>` (resume + verification), or select the ISO and use
`rufix inspect --hash` or the GUI's `#` button, which report
`matches official …` / `not in database`.

#### Updating the checksum database

The table is Microsoft's own *Verify your download* list from the
[Windows 11](https://www.microsoft.com/en-us/software-download/windows11) and
[Windows 11 Arm64](https://www.microsoft.com/en-us/software-download/windows11arm64)
pages, joined to the public SKU list for the build number and language names. When
Microsoft publishes a new release:

```bash
cargo run -p rufix-iso-checksums > data/windows-iso-sha256.json
git diff data/windows-iso-sha256.json   # review, then commit with `feat:` or `fix:`
cargo test -p rufix isodb
```

The updater fetches the pages with `curl`.

The Windows 10 page no longer publishes hashes, so Windows 10 downloads report
`not in database` (compare manually if you have a trusted value).

### Linux ISO Download

`rufix download linux <distro> [--edition ...] [--resolve] [--out DIR]` looks up the
newest release when you run it, from each project's own listing, so no version
numbers go stale in Rufix: Fedora's `releases.json` (Beta and test builds skipped),
Ubuntu's newest supported LTS, Debian's `current` SHA256SUMS, Arch's monthly
`sha256sums.txt`, the ISO links on cachyos.org and pika-os.com, the newest folder on
the kernel.org Linux Mint mirror, and openSUSE's `Current` snapshot. The ISO may come
from any mirror; the finished file is checked against the hash from the project's
listing (MD5 for PikaOS, which publishes nothing stronger) and renamed to `<name>.bad`
on a mismatch. Some projects refuse automated requests for a while (PikaOS's CDN
does after a few lookups); the error then names the project's download page.

In the app, *Download…* opens a list of every OS. Nothing is looked up until you pick
one, and *Change…* picks the folder ISOs are saved in. In Ventoy mode, *Download
ISOs…* in the image list lets you tick several; they download one after another and
join the drive's images.

### Ventoy Boot Menu Theme

In Ventoy mode Rufix also writes its own boot menu theme to `ventoy/theme/rufix/` on
the data partition and points `ventoy/ventoy.json`'s `theme` plugin at it (merged with
the `auto_install` entries when Windows setup options are used): a light grey canvas,
a sunken white list and a black selection bar, like the app. It uses only the font
Ventoy already loads. Untick *Rufix boot menu theme* (or pass `rufix ventoy --no-theme`)
to keep Ventoy's own look.

### Update Check

When the app starts it asks GitHub once, in the background, for the latest Rufix
release. If it's newer than the running build, the top bar shows *Update available*,
which opens the release page. Nothing is downloaded or installed. `rufix check-update`
does the same from a terminal. Set `RUFIX_NO_UPDATE_CHECK=1` to turn the check off.
The top bar and Rufix's Ventoy theme also show the project site,
[larpenterprises.github.io](https://larpenterprises.github.io).

### Build an AppImage Locally

Requires `appimagetool` (in `PATH` or via `APPIMAGETOOL=/path/to/appimagetool`):

```bash
./packaging/appimage/build-appimage.sh
```

Outputs `dist/Rufix-<version>-x86_64.AppImage` and `.sha256`.

### Regenerate the Logo and App Icons

`packaging/logo/rufix-logo.png` and the hicolor icons in `packaging/appimage/icons/` are rendered by the small CPU ray tracer in `crates/rufix-logo`; no Blender or Python is needed:

```bash
cargo run --release -p rufix-logo -- \
    --out packaging/logo/rufix-logo.png --icons packaging/appimage/icons
```

`--samples`, `--length`, `--fill` and `--exposure` tune the render. The defaults reproduce the committed assets; a full run takes about half a minute.

### UEFI:NTFS Boot Partition

UEFI firmware usually reads only FAT, so an NTFS or exFAT stick gets a 1 MiB FAT partition at its end holding the [UEFI:NTFS](https://github.com/pbatard/uefi-ntfs) loader and NTFS/exFAT UEFI drivers. Rufix builds that partition itself (pure-Rust FAT12 writer, `src/fat12.rs`) from pinned upstream releases, checking every file's SHA-256 each time it is used:

| File in partition | Source | License | Secure Boot |
|---|---|---|---|
| `efi/boot/boot{x64,ia32,aa64}.efi` | [pbatard/uefi-ntfs](https://github.com/pbatard/uefi-ntfs) v2.8 (`*_signed.efi`) | GPLv2 | Microsoft UEFI CA 2011 |
| `efi/rufus/ntfs_{x64,ia32,aa64}.efi` | [pbatard/ntfs-3g](https://github.com/pbatard/ntfs-3g) 1.9 (`*_signed.efi`) | GPLv2 | Microsoft UEFI CA 2011 |
| `efi/rufus/exfat_{x64,ia32,aa64}.efi` | [pbatard/efifs](https://github.com/pbatard/efifs) v1.13 | GPLv3 | **Not signed**: exFAT + UEFI:NTFS needs Secure Boot off |

The loader is pinned to v2.8 rather than v2.9 on purpose: v2.9's signed loaders carry only a UEFI CA 2023 signature, while the signed NTFS driver is 2011-signed, so that pair would need both CAs trusted by the firmware. The signatures are upstream's (checked with `sbverify --list`); boot is tested in QEMU with Secure Boot off, not under Secure Boot.

Rufix does not ship these binaries. They are downloaded once into `~/.cache/rufix/` and found there even when the write runs under `sudo`/`pkexec`. Writes download them automatically if needed, before the drive is touched. `--uefi-ntfs-img` still overrides everything.

```bash
rufix uefi-ntfs status                 # pinned versions, hashes, search path, cache state
rufix uefi-ntfs fetch                  # pre-download as your user (no root)
rufix uefi-ntfs build -o uefi-ntfs.img # write the 1 MiB partition image
```

`RUFIX_UEFI_NTFS_DIR` or `<prefix>/share/rufix/uefi-ntfs` can also supply the payload (same hash check).

### Legacy BIOS Boot

`mkfs` leaves a "This is not a bootable disk" stub in each new file system, and a fresh partition table has no MBR boot code, so on its own an MBR stick only boots on UEFI. For ISO-mode Windows writes on MBR, Rufix runs [`ms-sys`](https://ms-sys.sourceforge.net/) after formatting to write the boot code below. The AppImage carries its own `ms-sys` (2.8.0, built from the pinned, hash-checked upstream source by `packaging/appimage/build-ms-sys.sh`); other installs use the system's.

- a Windows 7 MBR, which starts the active partition, and
- a Windows NT6 boot record for that partition (NTFS or FAT32), which starts `\bootmgr`.

Rufix then writes the partition's real start sector and BIOS drive number into the boot record (loop devices and some USB bridges don't report them to `mkfs`), and copies FAT32's boot sector to its backup.

When the target system is `BIOS (or UEFI-CSM)` or `BIOS or UEFI`, a missing `ms-sys` stops the write before the drive is touched (the plan shows it as an `ERROR:` step). exFAT has no Windows boot record Rufix can write: a BIOS-only target refuses it, and `BIOS or UEFI` writes it without BIOS boot code (UEFI only, via UEFI:NTFS). With `UEFI (non CSM)` the boot code is added when `ms-sys` is installed and skipped otherwise. GPT, super floppy and DD-mode writes are left alone.

#### Linux ISOs

Rufix picks the loader from the ISO itself, the same way the BIOS boots it from a CD:

| The ISO boots on BIOS with | e.g. | Rufix installs on the stick |
|---|---|---|
| ISOLINUX (`isolinux.bin` + `isolinux.cfg`) | Mint, Debian, Arch, CachyOS, Void | Syslinux: `ldlinux.sys` next to `isolinux.bin`, a `syslinux.cfg` copied from `isolinux.cfg` (kept if the ISO has one), and Syslinux's MBR |
| a GRUB El Torito image (`eltorito.img`) | Fedora, Proxmox | GRUB for BIOS via `grub-install`: `core.img` before partition 1, modules in `/boot/grub`, and a one-line `/boot/grub/grub.cfg` handing over to the ISO's own menu when that lives elsewhere (Fedora: `/boot/grub2`) |

Syslinux's `.c32` modules only work with the `ldlinux.sys` of the same release, so the ISO's modules are replaced with the installer's own where it has one of the same name, and the installer's `lib*.c32` libraries are added where the ISO lacks them. GRUB's modules are installed fresh for the same reason.

Live ISOs find their files again by volume label (`root=live:CDLABEL=…`, `archisolabel=…`, `search --label …`), but a FAT label holds only 11 upper-case characters: `Fedora-KDE-Live-42` becomes `FEDORA-KDE-`. For every Linux ISO-mode write (BIOS or UEFI), Rufix points those references in the boot configs at the drive's label. Menu titles are left alone.

With the default `BIOS or UEFI` target, a missing `syslinux` or GRUB only means no BIOS boot (the plan says so and the drive boots on UEFI); a `BIOS (or UEFI-CSM)` target stops the write before the drive is touched. Syslinux and GRUB are installed on FAT only; the same `ERROR:`/UEFI-only rules as exFAT above apply to other file systems. ISOs that rely on symbolic links (Proxmox VE) can't be copied to FAT at all: write those in DD mode, as their makers say. The AppImage carries both, built from pinned, hash-checked upstream releases: Syslinux 6.03 (`packaging/appimage/build-syslinux.sh`: the installer is compiled from source, the BIOS boot files are the release's own) and GRUB 2.14 for BIOS (`packaging/appimage/build-grub.sh`). CI boots both from the extracted AppImage on a RAM disk in QEMU. Other installs use the system's `syslinux`, and GRUB with BIOS support (`grub` on Arch, `grub-pc-bin` on Debian/Ubuntu, `grub2-pc-modules` on Fedora).

#### Boot Selections Without an Image

Like Rufus, `rufix format --boot …` (or the *Boot selection* list in the GUI and wizard) makes a freshly formatted MBR drive boot a loader with no image: you get a DOS prompt or a boot loader waiting for your own files and configuration.

| Boot selection | File systems | MBR | Partition boot record | Files Rufix puts on the drive |
|---|---|---|---|---|
| FreeDOS | FAT16, FAT32 | `ms-sys --mbr` | `ms-sys` FreeDOS boot record | `KERNEL.SYS` (kernel 2046), `COMMAND.COM` (FreeCOM 0.86), an empty `AUTOEXEC.BAT` |
| ReactOS | FAT16, FAT32 | `ms-sys` ReactOS MBR | `ms-sys` ReactOS boot record | `FREELDR.SYS` (0.4.15) and a starter `freeldr.ini` |
| Grub4DOS | FAT16, FAT32, NTFS | Grub4DOS `grldr.mbr` (16 sectors) | — | `grldr` (0.4.6a) and a starter `menu.lst` |
| Grub 2 | FAT16, FAT32, NTFS, ext2/3/4 | `grub-install --target=i386-pc` | — | `/boot/grub` (starts at the GRUB prompt) |
| Syslinux 6.x | FAT16, FAT32 | Syslinux `mbr.bin` | `syslinux --install` | `ldlinux.sys`, `ldlinux.c32` (starts at `boot:`) |
| Syslinux 4.x | FAT16, FAT32 | Syslinux `mbr.bin` | `syslinux4 --install` | `ldlinux.sys` (starts at `boot:`) |

The FreeDOS, ReactOS and Grub4DOS files are GPL and built by their upstream projects; Rufix doesn't ship them but downloads pinned GitHub releases and checks the SHA-256 of each file every time it is used (`rufix boot-files status` lists them and what each selection still needs; `rufix boot-files fetch` downloads them ahead of time into `~/.cache/rufix/`, or they are fetched before the drive is touched). The ReactOS file comes out of the 0.4.15 boot CD, a ~117 MB download of which only the 400 KiB `freeldr.sys` is kept. `RUFIX_FREEDOS_DIR`, `RUFIX_GRUB4DOS_DIR`, `RUFIX_REACTOS_DIR` or `<prefix>/share/rufix/<id>` can supply them instead (same hash check). Syslinux 4.07's installer is built from source into the AppImage as `syslinux4` (`packaging/appimage/build-syslinux4.sh`); elsewhere, install one under that name. A missing tool stops the format before the drive is touched. Unlike Rufus, Syslinux 6.x is FAT-only: Syslinux 6.03/6.04 boots from NTFS, but its NTFS reader can't find its own files on volumes made by current `mkntfs`. GRUB 2 isn't offered on NTFS either: the bundled GRUB 2.14 starts from NTFS but can't autoload its commands there, so it stops at a prompt where even `echo` is missing. On NTFS, Rufix also writes the partition's real start sector and a standard geometry into the boot sector, which `mkntfs` leaves at 0 on some devices (Grub4DOS can't read the drive without them). The RAM-disk suite boots each selection in QEMU (SeaBIOS) on FAT16 and FAT32, plus NTFS for Grub4DOS and ext4 for GRUB 2 (GRUB 2 on ext2/ext3 is offered but not boot-tested).

### RAM-Disk "Virtual USB" Test Suite (Root — Opt-In, No Hardware)

`tests/ramdisk_tests.rs` runs real partition/format/write/verify jobs against a loop device backed by a sparse file in RAM (`/dev/shm`, tmpfs). It covers everything a USB stick would except USB detection and flash-media quirks, without wearing out real hardware. Prefer it over the hardware suite for day-to-day testing.

```bash
./scripts/ramdisk-tests.sh            # builds as you, runs the test binary under sudo
./scripts/ramdisk-tests.sh wim        # only tests whose name contains "wim"
./scripts/ramdisk-tests.sh uefi_ntfs  # NTFS + UEFI:NTFS writes, including a QEMU/OVMF boot
./scripts/ramdisk-tests.sh bios       # BIOS boot (Windows, Syslinux, GRUB), including QEMU/SeaBIOS boots
```

The UEFI:NTFS boot test writes an NTFS stick whose `efi/boot/bootx64.efi` is a tiny marker app, then boots the RAM disk in QEMU with OVMF (no NTFS driver in firmware). It passes only if UEFI:NTFS starts from partition 2, loads the NTFS driver, and launches the marker from partition 1.

The BIOS boot test does the same on legacy BIOS: `bootmgr` is a 16-bit marker program that writes to COM1, and QEMU's SeaBIOS must reach it through the MBR and the NTFS or FAT32 boot record. The Linux BIOS tests build small ISOLINUX and GRUB ISOs whose menus print to COM1: the Syslinux one only shows its menu once a stale `menu.c32` has been replaced, and the GRUB one (laid out like Fedora's) only prints its marker if `search --label` finds the stick under its shortened FAT label.

To try real Linux ISOs, set `RUFIX_TEST_LINUX_ISO` (several separated by `:`) and, to keep screenshots of each boot, `RUFIX_TEST_SCREENSHOT_DIR`:

```bash
RUFIX_TEST_LINUX_ISO=~/Downloads/void.iso:~/Downloads/fedora.iso RUFIX_TEST_SCREENSHOT_DIR=/tmp/shots ./scripts/ramdisk-tests.sh real_linux
```

Each test attaches its own loop device, refuses any device not backed by its own RAM file, and detaches and deletes it afterwards (even on failure). `RUFIX_RAMDISK_DIR` overrides the backing directory, which must be tmpfs.

### Hardware USB Test Suite (Destructive — Opt-In)

`tests/usb_hardware_tests.rs` formats and verifies a real USB drive across GPT+FAT32, GPT+NTFS+UEFI:NTFS, MBR+exFAT, GPT+ext4, DD raw mode, and `save-image` round-trips (`fsck.*`/`ntfsfix`/`e2fsck` + SHA-256 verification). It is `#[ignore]`d by default and refuses non-USB or system-mounted drives:

```bash
cargo test --test usb_hardware_tests --no-run
sudo RUFIX_TEST_USB_DEVICE=/dev/sdX ./target/debug/deps/usb_hardware_tests-* --ignored --nocapture --test-threads=1
```

---

## Roadmap

Rufix follows SemVer (`0.MINOR.PATCH[-dev.N]`) defined in [AGENTS.md](AGENTS.md):

- **`v0.1` — Core Engine & Initial Hardware Tests** ✅
  - Linux USB discovery with system-disk guards, GPT/MBR formatting (FAT32/NTFS/exFAT/ext4), DD mode, filesystem/SHA-256 verification, hardware USB test suite.
- **`v0.2` — Rufus 4.17 Parity Engine, GPUI App & AppImage CI** 🚧 *(in progress on `main`)*
  - Rufus 4.17 option model & dynamic cascade rules (`src/options.rs`, `src/rules.rs`, **zero presets**), single-pass 4-hash calculator (`src/hash.rs`), `badblocks` integration, Linux persistence partition formatting, `save-image`, 12-option WUE XML engine (`src/wue.rs`), interactive terminal wizard (`src/wizard.rs`) with live write/extraction progress, clean dark-neutral GPUI desktop app (`crates/rufix-gui`) with WUE / Checksums `#` / ISOHybrid / Confirm modals, portable x86_64 AppImage CI.
- **`v0.3` — Bundled Bootloaders, WIM Splitting & ISO Downloader**
  - ✅ UEFI:NTFS partition builder (pinned, hash-checked upstream payload), ✅ automatic `install.wim` splitting for FAT32 (`wimlib`), ✅ Fido-style Windows ISO downloader + official checksum database checks, ✅ BIOS boot code for MBR Windows sticks, ✅ Syslinux / GRUB BIOS boot for Linux ISOs in ISO mode, ✅ FreeDOS, Syslinux 4/6, GRUB 2, Grub4DOS and ReactOS boot selections, ✅ CA 2023 `boot.wim` patching.
- **`v0.4` — Extended Unattend Customization & Config Import/Export**
  - Portable `.rufix.json` config import/export in GUI, extra unattended customization panels, Wi-Fi profiles, custom script hooks, raw XML escape hatch, and hardware-test polish.
- **`v1.0` — Stable Release**
  - Polished UI, localized strings, signed AppImage & distro packages (Flatpak / AUR / COPR / Nix), end-to-end VM boot verification.

---

## Versioning & Contributing

See [AGENTS.md](AGENTS.md) for the single-source versioning policy (`[workspace.package].version` in `Cargo.toml`), Conventional Commit guidelines, branch/release rules, and clean-room boundaries.

Ideas, bug reports, and pull requests against `main` are welcome! **Before starting on something, check the open PRs and assigned issues. When you start, push a `wip/<you>/<topic>` branch and open a draft PR right away**, so everyone can see what's taken ([AGENTS.md §3](AGENTS.md#3-claiming-work-push-early-open-a-draft-pr)).

---

## Credits & Licensing

- [Rufus](https://github.com/pbatard/rufus) by Pete Batard — Rufix is an independent clean-room implementation inspired by Rufus's feature set and does **not** include Rufus GPLv3 code or binaries.
- [Unattend generator](https://github.com/cschneegans/unattend-generator) by Christoph Schneegans (MIT licensed) for unattended Windows XML reference concepts.
- Rufix is licensed under the **MIT License**.
- The AppImage bundles [ms-sys](https://ms-sys.sourceforge.net/) (GPL-2.0-or-later) as a separate, unmodified program; its licence and exact source tarball are in `usr/share/rufix/third-party/ms-sys/` inside the AppImage.
- The AppImage also bundles [Syslinux](https://www.syslinux.org/) 6.03 (GPL-2.0-or-later) and [GNU GRUB](https://www.gnu.org/software/grub/) 2.14 for BIOS (GPL-3.0-or-later), likewise as separate, unmodified programs, with their licences and source tarballs in `usr/share/rufix/third-party/{syslinux,grub}/`.

Rufix is not affiliated with Microsoft or Rufus.
