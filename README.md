# Rufix

[![AppImage Build & Test](https://github.com/LarpEnterprises/rufix/actions/workflows/appimage.yml/badge.svg?branch=dev)](https://github.com/LarpEnterprises/rufix/actions/workflows/appimage.yml)

**Make a bootable Windows USB on Linux that installs itself exactly the way you want — without writing any XML.**

Rufix is a clean-room Linux USB creation tool inspired by [Rufus](https://rufus.ie) with a built-in, plain-language unattended setup studio inspired by the [Schneegans unattend generator](https://schneegans.de/windows/unattend-generator/). Pick an ISO, pick a USB drive, choose a preset or customize tweaks, and Rufix writes the drive with a ready-made `autounattend.xml`.

> **Current status (`v0.1.0-dev.1` on `dev`):** Working Linux Rust CLI (`rufix`), hardware-verified multi-filesystem USB formatter/writer + integrity checker, unattended XML generator, initial [GPUI](https://gpui.rs) desktop app (`rufix-gui`), and automated x86_64 AppImage CI builds.

---

## Why Rufix?

| Capability | Rufus (Windows) | Schneegans Web Generator | **Rufix (Linux)** |
|---|---|---|---|
| Native Linux USB creation (GPT/MBR, FAT32/NTFS/exFAT/ext4) | ❌ (Windows only) | ❌ | ✅ |
| `UEFI:NTFS` dual-partition support for >4 GiB `install.wim` | ✅ | ❌ | ✅ |
| DD raw image mode & SHA-256 verification | ✅ | ❌ | ✅ |
| Windows 11 bypasses (TPM, Secure Boot, RAM, CPU, BypassNRO) | ✅ | ✅ | ✅ |
| Presets, bloatware removal, privacy & system tweaks | partial | ✅ | ✅ |
| Writes `autounattend.xml` directly onto USB + safety review | partial | ❌ | ✅ |
| Reusable `.rufix.json` profiles & `notautounattend.xml` mode | ❌ | bookmark URL | ✅ |

---

## Implemented Features (Today)

- **USB Drive Discovery & Protection** (`src/devices.rs`): Enumerates removable USB block devices via `lsblk --json -b`, automatically hiding and refusing writes to mounted system disks (`/`, `/boot`, `/home`, etc.).
- **ISO Inspection & Hashing** (`src/iso.rs`): Inspects Windows/Linux ISOs with `7z`, detects UEFI/BIOS bootloaders and >4 GiB `install.wim` files, recommends `GPT + NTFS + UEFI:NTFS` or `FAT32`, and computes SHA-256 checksums.
- **Linux USB Formatter & Writer** (`src/writer.rs`):
  - Wipes stale signatures (`wipefs -a` + primary/backup GPT/MBR zeroing) and waits reliably for kernel partition nodes (`partprobe` + `udevadm settle`).
  - Creates 1 MiB-aligned **GPT** or **MBR** layouts supporting **FAT32**, **NTFS** (with optional 1 MiB **UEFI:NTFS** FAT partition), **exFAT**, and **ext4**.
  - Extracts ISOs, writes `autounattend.xml` (or `notautounattend.xml`), copies `$WinPEDriver$` drivers, or streams raw **DD** images.
- **Integrity Verification** (`src/verify.rs`): Read-only filesystem health checks (`fsck.fat -n`, `ntfsfix -n`, `fsck.exfat -n`, `e2fsck -fn`), deterministic write/sync/SHA-256 read-back verification, and raw DD prefix SHA-256 verification.
- **Unattended Setup Studio** (`src/profile.rs`, `src/unattend.rs`, `src/wizard.rs`): Generates valid `windowsPE`, `specialize`, and `oobeSystem` XML from 5 built-in presets (`just-works`, `clean-private`, `gaming-rig`, `virtual-machine`, `hands-off`) or custom `.rufix.json` profiles, with plain-English pre-write summaries.
- **GPUI Desktop App (`crates/rufix-gui`)**: Clean minimal dark-themed GPU-accelerated UI using `gpui 0.2.2` with Simple/Advanced toggle, native ISO file picker, USB drive cards, presets, live plain-English summary & write plan, XML preview/export, dry-run mode, and a red confirmation modal invoking `pkexec`.
- **Portable Linux AppImage (`packaging/appimage` + GitHub Actions)**: Single `Rufix-<version>-x86_64.AppImage` bundle containing both `rufix-gui` and `rufix --cli`.

---

## Architecture

```
┌────────────────────────────────────────────────────────┐
│                      Presentation                      │
│   rufix-gui (GPUI 0.2.2)   ◄──►   rufix (CLI & Wizard) │
└──────────────┬─────────────────────────────┬───────────┘
               │ .rufix.json Profile         │ Dry-Run / pkexec
┌──────────────▼──────────────┐  ┌───────────▼───────────┐
│      Unattend Engine        │  │  Linux Disk & Verify  │
│  profile.rs + unattend.rs   │  │  devices.rs, iso.rs,  │
│  (windowsPE / specialize /  │  │  writer.rs, verify.rs │
│   oobeSystem XML builder)   │  │  (sfdisk/mkfs/7z/dd)  │
└──────────────┬──────────────┘  └───────────┬───────────┘
               └──────────────► USB Drive ◄──┘
```

See [docs/rufus-architecture.md](docs/rufus-architecture.md) for a detailed breakdown of how Rufus internals map onto Linux subsystems.

---

## User Flow & Built-in Presets

1. **Source** — Pick a Windows (or Linux) ISO; Rufix detects EFI/BIOS bootability and >4 GiB `install.wim` files.
2. **Drive** — Pick the USB stick; Rufix selects sensible defaults (`GPT + NTFS + UEFI:NTFS` when needed) and protects OS disks.
3. **Make it yours** — Choose a preset or customize account, debloat level, privacy, auto-wipe safety, and optional extra drivers. Press **Start** after reviewing the plain-English summary.

| Preset | Purpose |
|---|---|
| `just-works` | Skips Windows 11 hardware checks (TPM/Secure Boot/RAM/CPU), creates a local account, skips Microsoft Account (`BypassNRO`). Otherwise stock. |
| `clean-private` | `just-works` + bloatware removal, strict telemetry/ads disabled, File Explorer extensions shown, Widgets & Copilot off. |
| `gaming-rig` | `clean-private` + Fast Startup off and best-performance visual effects. |
| `virtual-machine` | Minimal bloatware + Core Isolation (HVCI) off + auto-logon for fast VM testing. |
| `hands-off` | Fully automatic reinstall: **auto-wipes Disk 0 (GPT)**, sets up local admin with auto-logon, and applies `clean-private` tweaks. |

---

## Getting Started

### Option 1: AppImage (Linux x86_64)

Automated x86_64 AppImage builds are produced by [GitHub Actions](.github/workflows/appimage.yml) on pushes to `dev`/`main` (workflow artifacts) and published to GitHub Releases on `v*` tags.

```bash
chmod +x Rufix-*.AppImage

# Launch the GPUI desktop app
./Rufix-*.AppImage

# Or invoke the bundled CLI directly
./Rufix-*.AppImage --cli devices
./Rufix-*.AppImage --cli inspect /path/to/Win11.iso --hash
```

### Option 2: Build from Source

Workspace layout:
- `.` (`rufix`) — core Rust library, USB writer, verification engine, and CLI
- `crates/rufix-gui` (`rufix-gui`) — GPUI desktop frontend

Prerequisites:
- Rust toolchain (`cargo`)
- Runtime/test tools: `lsblk`, `sfdisk`, `wipefs`, `partprobe`, `mkfs.fat`, `mkfs.ntfs`, `mkfs.exfat`, `mkfs.ext4`, `fsck.fat`, `ntfsfix`, `fsck.exfat`, `e2fsck`, `7z`, `mkisofs` (or `genisoimage`)
- Native libs for `gpui`: Wayland/X11 (`libxkbcommon`, `libxcb`, `libwayland`), `vulkan`, `fontconfig`, `freetype`, `openssl`, `zstd`, `alsa`, `glib`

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
# List removable USB drives (system disks are protected and hidden by default)
cargo run -- devices

# Inspect an ISO image and compute SHA-256
cargo run -- inspect /path/to/Win11.iso --hash

# Run the interactive plain-language wizard
cargo run -- wizard --save-profile my.rufix.json --output-xml autounattend.xml

# Generate autounattend.xml from a preset with a plain-English review
cargo run -- generate --preset clean-private --username Alex --summary -o autounattend.xml

# Format a USB drive and verify filesystem integrity
cargo run -- format --device /dev/sdX --fs fat32 --scheme gpt --label RUFIX --dry-run
sudo ./target/debug/rufix format --device /dev/sdX --fs ntfs --scheme gpt --label RUFIX_WIN --verify

# Preview or execute a full USB write (ISO + autounattend.xml)
cargo run -- write --iso /path/to/Win11.iso --device /dev/sdX --preset clean-private --dry-run
```

### Build an AppImage Locally

Requires `appimagetool` (in `PATH` or via `APPIMAGETOOL=/path/to/appimagetool`):

```bash
./packaging/appimage/build-appimage.sh
```

Outputs `dist/Rufix-<version>-x86_64.AppImage` and `.sha256`.

### Hardware USB Test Suite (Destructive — Opt-In)

`tests/usb_hardware_tests.rs` formats and verifies a real USB drive across GPT+FAT32, GPT+NTFS+UEFI:NTFS, MBR+exFAT, GPT+ext4, and DD raw mode (`fsck.*`/`ntfsfix`/`e2fsck` + SHA-256 verification). It is `#[ignore]`d by default and refuses non-USB or system-mounted drives:

```bash
cargo test --test usb_hardware_tests --no-run
sudo RUFIX_TEST_USB_DEVICE=/dev/sdX ./target/debug/deps/usb_hardware_tests-* --ignored --nocapture --test-threads=1
```

---

## Roadmap

Rufix follows SemVer (`0.MINOR.PATCH[-dev.N]`) defined in [AGENTS.md](AGENTS.md):

- **`v0.1` — Core Engine, CLI & XML Studio** ✅
  - Linux USB discovery with system-disk guards, ISO inspection (`>4 GiB` detection), GPT/MBR formatting (FAT32/NTFS/exFAT/ext4), `UEFI:NTFS` layout, DD mode, filesystem/SHA-256 verification, 5 presets, interactive CLI wizard, hardware USB tests.
- **`v0.2` — GPUI Desktop App & AppImage Distribution** 🚧 *(in progress on `dev`)*
  - Minimal two-pane GPUI desktop app (`rufix-gui`), Simple/Advanced switch, live plain-English review & write plan, `pkexec` confirmation modal, portable x86_64 AppImage packaging, GitHub Actions CI & tag-based Releases.
- **`v0.3` — Full Rufus Feature Parity**
  - Bundled open-source `uefi-ntfs.img` builder/payload, automatic `install.wim` splitting for FAT32 (`wimlib`), bad-blocks / counterfeit flash detector, Windows ISO downloader (Fido-style), legacy BIOS MBR/Syslinux bootstrapping, Linux persistent partitions, drive-to-image backup.
- **`v0.4` — Full Schneegans Unattend Parity**
  - Complete coverage of Schneegans sections (region/keyboards, edition index selection, Wi-Fi profiles, Start/Taskbar layouts, AppLocker, lock keys, custom `System`/`DefaultUser`/`UserOnce` scripts, raw XML escape hatch), Schneegans bookmark URL & XML import, driver-folder UI.
- **`v1.0` — Stable Release**
  - Polished UI, localized strings, signed AppImage & distro packages (Flatpak / AUR / COPR / Nix), end-to-end VM boot verification.

---

## Versioning & Contributing

See [AGENTS.md](AGENTS.md) for the single-source versioning policy (`[workspace.package].version` in `Cargo.toml`), Conventional Commit guidelines, branch/release rules, and clean-room boundaries.

Ideas, bug reports, and pull requests against `dev` are welcome!

---

## Credits & Licensing

- [Rufus](https://github.com/pbatard/rufus) by Pete Batard — Rufix is an independent clean-room implementation inspired by Rufus's feature set and does **not** include Rufus GPLv3 code or binaries.
- [Unattend generator](https://github.com/cschneegans/unattend-generator) by Christoph Schneegans (MIT licensed).
- Rufix is licensed under the **MIT License**.

Rufix is not affiliated with Microsoft, Rufus, or schneegans.de.
