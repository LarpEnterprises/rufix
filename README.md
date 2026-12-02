# Rufix

**Make a bootable Windows USB that installs itself exactly the way you want, without writing any XML.**

Rufix is a USB creation tool that aims to match [Rufus](https://rufus.ie) feature for feature. It also builds in a friendly front end for the
[Schneegans unattend generator](https://schneegans.de/windows/unattend-generator/). Pick an ISO, pick a drive, answer a few plain-language questions, and Rufix writes the
USB with a ready-made `autounattend.xml` on it. Then you plug it in, boot, and walk away.

> **Status:** early Linux prototype on the `dev` branch — Rust core & CLI (`rufix`), verification tools, hardware USB tests, and initial GPUI desktop app (`crates/rufix-gui`). See [docs/rufus-architecture.md](docs/rufus-architecture.md) for the Rufus-to-Linux architectural analysis.

---

## Why?

Rufus is great at writing USBs. Its "Windows User Experience" dialog covers a few common tweaks: skip the TPM/Secure Boot checks, skip the online account, make a local
account, turn off data collection. That's about it.

The Schneegans generator goes much further. It has 35+ sections covering partitioning, accounts, bloatware removal, privacy, taskbar layout, Wi-Fi, scripts and more. But
it's a long web form, and you still have to copy the XML file to the USB yourself.

Rufix puts the two together:

| | Rufus | Schneegans generator | **Rufix** |
|---|---|---|---|
| Writes bootable USBs | ✅ | ❌ | ✅ |
| Basic Win11 bypasses | ✅ | ✅ | ✅ |
| Full unattended setup (partitions, apps, tweaks, scripts) | ❌ | ✅ | ✅ |
| Puts the answer file on the USB for you | partial | ❌ | ✅ |
| Beginner-friendly presets | ❌ | some | ✅ |
| Saves and reuses profiles | ❌ | via bookmark URL | ✅ |

---

## How it should feel

A three-step flow, with an **Advanced** switch for power users:

1. **Source.** Choose a Windows ISO, or download one (like Rufus's Fido integration). Rufix detects the version, the editions and the architecture.
2. **Drive.** Pick the USB stick. Rufix picks sensible defaults (GPT + UEFI for Windows 11), and you can still change them.
3. **Make it yours.** Pick a preset, or answer a short wizard:
   - *Who's using this PC?* → account name, password (or none), auto-logon
   - *How clean do you want it?* → Stock / Debloated / Minimal
   - *Privacy?* → Default / Strict
   - *Wipe the whole disk?* → Yes (auto-partition) / No, let me choose during install

Press **Start**. A summary screen shows every change in plain English before anything is written, plus a big red warning that names the drive about to be erased.

### Presets (initial set)

- **Just works.** Skips the Windows 11 checks, creates a local account, no online sign-in. Otherwise stock Windows.
- **Clean & private.** Everything above, plus bloatware removal, telemetry off and the ads/suggestions turned off.
- **Gaming rig.** Clean & private, plus Fast Startup off, best-performance visual effects and no Widgets or Copilot.
- **Virtual machine.** Installs guest tools (VirtIO, VMware, VirtualBox), turns off core isolation and uses a small or no paging file.
- **Hands-off reinstall.** Fully automatic: wipes the disk, creates accounts and runs your first-logon scripts.

Users can save their own profiles as files and share them.

---

## Feature scope

### Part 1: USB creation (Rufus parity)

- [ ] Device detection and listing (with an option to show USB hard drives)
- [ ] Write Windows ISOs (UEFI and legacy BIOS)
- [ ] Partition schemes: GPT and MBR. Target systems: UEFI, BIOS, UEFI-CSM
- [ ] File systems: FAT32, NTFS, exFAT (plus UEFI:NTFS so NTFS works on UEFI)
- [ ] Split `install.wim` larger than 4 GB, or use NTFS
- [ ] Write raw images (`.img`, `.vhd`, compressed `.gz`/`.xz`/`.zip`) in DD mode
- [ ] Linux ISOs (ISOHybrid / DD mode) as a stretch goal
- [ ] Bad block check
- [ ] Quick and full format, volume label, cluster size
- [ ] Download Windows ISOs from inside the app
- [ ] ISO hash display/verification (MD5/SHA-1/SHA-256)
- [ ] Persistent partition for Linux live USBs (stretch)
- [ ] Windows To Go (stretch)
- [ ] Save the drive back to an image (VHD/VHDX)

### Part 2: Unattended setup (Schneegans parity)

Each item maps to a section of the generator:

- [ ] **Region & language.** Display language, keyboard layouts, home location
- [ ] **Setup behaviour.** Windows 11 requirement bypass (TPM, Secure Boot, RAM), offline install, no online account
- [ ] **Edition & product key.** Pick the edition, use the firmware (BIOS/UEFI) key, or use a generic key
- [ ] **Image selection.** Choose the `.wim` index/edition
- [ ] **Partitioning.** Interactive, or automatic GPT/MBR with a set system partition size and Recovery partition handling
- [ ] **Computer name.** Random, fixed, ask during setup, or from a script
- [ ] **Time zone.** Automatic or fixed
- [ ] **User accounts.** Local accounts, groups, passwords, first-logon account, built-in Administrator
- [ ] **Password expiry & account lockout policy**
- [ ] **Paging file.** Managed, custom size or none
- [ ] **File Explorer tweaks.** Show file extensions, show hidden files, etc.
- [ ] **Start menu & taskbar.** Alignment, search box, Widgets, Task View, pinned apps (Win10 and Win11 layouts)
- [ ] **System tweaks.** UAC, Windows Update behaviour, Fast Startup, Smart App Control, RDP, and more
- [ ] **Visual effects, desktop icons, Start folders**
- [ ] **Personalization.** Accent colour, wallpaper, lock screen
- [ ] **Lock keys & Sticky Keys**
- [ ] **Express settings / privacy.** Diagnostic data, location, ads ID
- [ ] **Wi-Fi.** Skip, enter details, or import a profile
- [ ] **VM support.** Guest tools, core isolation toggle
- [ ] **Bloatware removal.** A checklist of preinstalled apps
- [ ] **Custom scripts.** System, DefaultUser, FirstLogon and UserOnce slots
- [ ] **AppLocker policy**
- [ ] **Raw XML escape hatch.** Add your own markup to any component/pass

### Part 3: Rufix-only extras

- [ ] Plain-English review screen before writing
- [ ] Save, load and share profiles (`.rufix.json`)
- [ ] Import an existing `autounattend.xml`, or a Schneegans bookmark URL
- [ ] Export the XML on its own (no USB needed), or as an ISO for VMs
- [ ] Optional `notautounattend.xml` mode, so the USB won't wipe a PC by accident if it's left plugged in
- [ ] Drivers folder: put extra drivers (for example storage/NVMe or network) on the USB and load them during setup
- [ ] Clear warnings for destructive options (auto-wipe disk)

---

## Architecture (proposed)

```
┌───────────────────────────────────────────────┐
│                    UI layer                   │
│   Simple wizard  ◄──────►  Advanced editor    │
└───────────────┬───────────────────────────────┘
                │ Profile (JSON)
┌───────────────▼──────────────┐  ┌──────────────────────────┐
│     Unattend engine          │  │      USB writer          │
│  wraps cschneegans/          │  │  device enum, partition, │
│  unattend-generator (.NET)   │  │  format, ISO extract,    │
│  Profile → autounattend.xml  │  │  DD write, verify        │
└───────────────┬──────────────┘  └────────────┬─────────────┘
                └──────────► USB drive ◄───────┘
```

- **Unattend engine.** The Schneegans generator is published as an **MIT-licensed .NET library**
  ([cschneegans/unattend-generator](https://github.com/cschneegans/unattend-generator)). Rufix can call it directly instead of re-implementing it, so it stays current
  as new Windows versions ship.
- **Profile.** One JSON document is the single source of truth. Both the wizard and the advanced editor edit it. Presets are just profiles that ship with the app.
- **USB writer.** Talks to Windows disk APIs (`DeviceIoControl`, VDS/`IOCTL_DISK_*`). It needs admin rights.

### Tech stack (proposed, not decided)

- **Language:** C# / .NET 8+. This matches the unattend library, so no interop is needed.
- **UI:** WinUI 3 or WPF for a Windows-only app. Avalonia if we later want Linux/macOS support, at least for building USBs and generating XML.
- **Packaging:** a single portable `.exe`, like Rufus, plus a winget package.

---

## Roadmap

1. **v0.1: XML studio.** Wizard plus presets that generate `autounattend.xml` and save it to a folder. No USB writing yet. This proves the UX.
2. **v0.2: Basic writer.** Write a Windows ISO to USB (GPT/UEFI, FAT32 with WIM splitting, or NTFS) and drop the XML on it.
3. **v0.3: Rufus parity.** MBR/BIOS, UEFI:NTFS, DD mode, bad blocks, ISO download.
4. **v1.0:** Profiles, import/export, driver injection, polish, signed releases.

---

## Building (Linux prototype on `dev`)

Cargo workspace layout:
- `.` (`rufix`) — core library, Linux USB formatter/writer, integrity verification, and CLI
- `crates/rufix-gui` (`rufix-gui`) — clean minimal desktop GUI built with [GPUI](https://gpui.rs) (`0.2.2`)

Requires Rust (`cargo`), Linux disk/ISO utilities (`lsblk`, `sfdisk`, `wipefs`, `partprobe`, `mkfs.fat`, `mkfs.ntfs`, `mkfs.exfat`, `mkfs.ext4`, `fsck.fat`, `ntfsfix`, `fsck.exfat`, `e2fsck`, `7z`), and Wayland/X11 + Vulkan/Fontconfig libraries for the GPUI frontend.

```bash
# Build both CLI and GPUI desktop app
cargo build --workspace

# Run unit & integration tests
cargo test --workspace

# Launch the GPUI desktop app
cargo run -p rufix-gui
```

### Quick start (CLI)

```bash
# List candidate USB drives (system disks are protected and hidden by default)
cargo run -- devices

# Inspect a Windows ISO (checks bootloaders, >4 GiB install.wim, recommended GPT/NTFS + UEFI:NTFS)
cargo run -- inspect /path/to/Win11.iso --hash

# List built-in presets or run the interactive plain-language wizard
cargo run -- presets
cargo run -- wizard --save-profile my.rufix.json --output-xml autounattend.xml

# Generate autounattend.xml directly from a preset with a plain-English summary
cargo run -- generate --preset clean-private --username Alex --summary -o autounattend.xml

# Format a USB drive (FAT32 / NTFS / exFAT / ext4) and run a filesystem check
cargo run -- format --device /dev/sdX --fs fat32 --scheme gpt --label RUFIX --dry-run
sudo ./target/debug/rufix format --device /dev/sdX --fs ntfs --scheme gpt --label RUFIX_WIN --verify

# Verify filesystem integrity or raw DD-mode SHA-256 prefix
sudo ./target/debug/rufix verify --part /dev/sdX1 --fs fat32
sudo ./target/debug/rufix verify --device /dev/sdX --bytes 16777216 --expected-sha256 <hex>

# Preview a full Rufus-style USB write plan without touching the disk
cargo run -- write --iso /path/to/Win11.iso --device /dev/sdX --preset clean-private --dry-run
```

### Hardware USB test suite (destructive — opt-in)

`tests/usb_hardware_tests.rs` formats and writes test payloads/images across GPT/MBR, FAT32, NTFS (+ UEFI:NTFS), exFAT, ext4, and DD raw mode, verifying filesystem health (`fsck.*`/`ntfsfix`/`e2fsck`) and SHA-256 integrity. It is `#[ignore]`d by default and refuses non-USB or system-mounted drives:

```bash
cargo test --test usb_hardware_tests --no-run
sudo RUFIX_TEST_USB_DEVICE=/dev/sdX ./target/debug/deps/usb_hardware_tests-* --ignored --nocapture --test-threads=1
```

## Contributing

Ideas and issues are welcome. Open an issue describing the feature or the Rufus/Schneegans option you'd like covered.

## Credits & licensing

- [Rufus](https://github.com/pbatard/rufus) by Pete Batard. Rufix is an independent project inspired by its feature set. It does not use Rufus code (Rufus is GPLv3).
- [Unattend generator](https://github.com/cschneegans/unattend-generator) by Christoph Schneegans, MIT licensed.
- Rufix license: _TBD_.

Rufix is not affiliated with Microsoft, Rufus or schneegans.de.
