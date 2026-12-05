<p align="center">
  <img src="packaging/logo/rufix-logo.png" width="200" alt="Rufix logo: a white USB stick with an ASCII-art Tux printed on it">
</p>

<h1 align="center">Rufix</h1>

<p align="center">
  <strong>Make bootable USB drives on Linux. Windows, Linux, or a whole stack of ISOs on one stick.</strong>
</p>

<p align="center">
  <a href="https://github.com/LarpEnterprises/rufix/releases/latest"><img src="https://img.shields.io/github/v/release/LarpEnterprises/rufix?label=download" alt="Latest release"></a>
  <a href="https://github.com/LarpEnterprises/rufix/actions/workflows/appimage.yml"><img src="https://github.com/LarpEnterprises/rufix/actions/workflows/appimage.yml/badge.svg?branch=main" alt="Build status"></a>
  <img src="https://img.shields.io/badge/license-MIT-blue" alt="MIT license">
</p>

---

If you've ever needed a Windows installer stick and only had a Linux machine, Rufix is for you.
It does what [Rufus](https://rufus.ie) does on Windows, natively on Linux, with a desktop app and a
command-line tool.

Pick an ISO, pick a USB drive, press **Flash**.

## Features

- 🪟 **Windows installers that just work.** Boots on UEFI and old BIOS PCs, handles NTFS and
  images over 4 GB, and can skip the TPM / Secure Boot check and the Microsoft account
  requirement. [Setup options →](docs/windows-setup.md)
- 🐧 **Any Linux ISO.** Copies the files or writes the image raw, keeps live ISOs bootable on
  BIOS and UEFI, and can add a persistence partition.
- ⬇️ **Downloads built in.** Get Windows 10/11 straight from Microsoft, or the latest Fedora,
  Ubuntu, Debian, Arch, CachyOS, PikaOS, Mint or openSUSE. Every download is checked against the
  official checksum. [Downloads →](docs/downloads.md)
- 📦 **Many ISOs, one stick.** Set up [Ventoy](https://www.ventoy.net/) and copy as many ISOs as
  you like, with a matching boot menu theme. [Ventoy →](docs/ventoy.md)
- 🛡️ **Hard to wipe the wrong disk.** Only USB/removable drives are offered, your system disk is
  refused, and every write can be previewed with a dry run first.
- 🧰 **The rest of the Rufus toolbox.** Bad-block checks, MD5/SHA-1/SHA-256/SHA-512 checksums,
  drive backups to `.img`, FreeDOS / GRUB / Syslinux boot drives, and saved settings you can
  replay on the next stick.

## Install

On any 64-bit Linux:

```bash
curl -fsSL https://raw.githubusercontent.com/LarpEnterprises/rufix/main/scripts/install.sh | bash
```

That installs Rufix for your user, with no `sudo` and nothing to compile. Then open **Rufix**
from your app menu, or run `rufix-gui`.

Prefer an AppImage, `.deb`, `.rpm` or tarball? Grab one from the
[latest release](https://github.com/LarpEnterprises/rufix/releases/latest). Want to build it
yourself? See [Installation](docs/installation.md).

## Quick start

### In the app

1. Plug in a USB stick and select it in the drive list.
2. Click **Choose ISO / IMG…**, or **Download…** to fetch one.
3. For Windows, tick any options you want under **Windows setup**.
4. Press **Preview** to see exactly what will happen, then **Flash**.

### From a terminal

```bash
rufix devices                                     # find your stick
rufix download linux fedora --out ~/Downloads     # grab an ISO
sudo rufix write --iso ~/Downloads/Fedora-*.iso --device /dev/sdX --dry-run   # preview
sudo rufix write --iso ~/Downloads/Fedora-*.iso --device /dev/sdX             # do it
```

Or let `sudo rufix wizard` walk you through every step. See the [command-line guide](docs/cli.md).

> ⚠️ Writing to a drive erases it. Double-check the device before you press Flash.

## Documentation

| | |
|---|---|
| [Installation](docs/installation.md) | All install options, packages, building from source |
| [Command-line guide](docs/cli.md) | Every command, common recipes, saved settings |
| [Windows setup options](docs/windows-setup.md) | Answer-file options, drivers, your own `autounattend.xml` |
| [Downloading ISOs](docs/downloads.md) | Windows and Linux downloads and checksum checks |
| [Ventoy mode](docs/ventoy.md) | Multi-ISO sticks |
| [How booting works](docs/how-booting-works.md) | UEFI:NTFS, BIOS boot code, Syslinux / GRUB details |
| [Developing Rufix](docs/development.md) | Code layout, tests, packaging |

## Status

> **Current status (`v0.3.1-dev.1`):** Rufus 4.17 drive and format options, Windows and Linux
> writes that boot on UEFI and BIOS, built-in ISO downloads, Ventoy mode, Windows setup options,
> and the desktop app all work today. Next up: more Windows setup customization.

| Version | |
|---|---|
| ✅ 0.1 | Core engine, CLI, drive safety checks, hardware tests |
| ✅ 0.2 | Desktop app, AppImage / `.deb` / `.rpm` / tarball releases |
| ✅ 0.3 | UEFI:NTFS, BIOS boot, large WIM splitting, ISO downloader, Ventoy |
| 🚧 0.4 | Full Windows unattend customization, `.rufix.json` settings, raw XML |
| 🔜 1.0 | Polished, localized, signed packages (Flatpak, AUR, COPR, Nix) |

## Contributing

Bug reports, ideas and pull requests are welcome. Before you start, please read
[AGENTS.md](AGENTS.md): check the open PRs, then claim your work early with a `wip/<you>/<topic>`
branch and a draft PR. [Developing Rufix](docs/development.md) covers building and testing.

## Credits

- [Rufus](https://github.com/pbatard/rufus) by Pete Batard, whose feature set Rufix follows. Rufix
  is an independent clean-room implementation and contains no Rufus code or binaries.
- Christoph Schneegans' [unattend generator](https://github.com/cschneegans/unattend-generator)
  (MIT) for answer-file concepts.
- [UEFI:NTFS](https://github.com/pbatard/uefi-ntfs), [ms-sys](https://ms-sys.sourceforge.net/),
  [Syslinux](https://www.syslinux.org/), [GNU GRUB](https://www.gnu.org/software/grub/),
  [Ventoy](https://www.ventoy.net/), [wimlib](https://wimlib.net/) and
  [GPUI](https://gpui.rs), which Rufix builds on.

## License

Rufix is released under the MIT License. The AppImage also carries `ms-sys` (GPL-2.0-or-later),
Syslinux 6.03 (GPL-2.0-or-later) and GRUB 2.14 for BIOS (GPL-3.0-or-later) as separate,
unmodified programs; their licenses and source tarballs are in
`usr/share/rufix/third-party/` inside the AppImage.

Rufix isn't affiliated with Microsoft, Rufus or Ventoy.

Project site: [larpenterprises.github.io](https://larpenterprises.github.io)
