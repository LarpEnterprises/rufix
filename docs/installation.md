# Installing Rufix

Rufix runs on 64-bit (x86_64) Linux. Pick whichever of these suits you.

- [One-line install (recommended)](#one-line-install-recommended)
- [Prebuilt packages](#prebuilt-packages-appimage-tarball-deb-rpm)
- [Install from a checkout](#install-from-a-checkout)
- [Build from source](#build-from-source)
- [Uninstalling](#uninstalling)

## One-line install (recommended)

```bash
curl -fsSL https://raw.githubusercontent.com/LarpEnterprises/rufix/main/scripts/install.sh | bash
```

This installs the latest release for your user only: no `sudo`, no Rust toolchain, no build
dependencies. The installer:

1. downloads the latest AppImage from GitHub Releases and checks its SHA-256,
2. extracts it to `${PREFIX:-$HOME/.local}/lib/rufix` (so `libfuse2` isn't needed),
3. creates `rufix` and `rufix-gui` in `${PREFIX:-$HOME/.local}/bin`, plus a desktop entry and icon.

It's a plain POSIX `sh` script, so `sh`, `dash`, `bash` and `zsh` all work. Options:

```bash
INSTALL_URL=https://raw.githubusercontent.com/LarpEnterprises/rufix/main/scripts/install.sh

curl -fsSL "$INSTALL_URL" | bash -s -- --version 0.3.0   # pin a release
curl -fsSL "$INSTALL_URL" | bash -s -- --no-desktop      # no desktop entry / icon
curl -fsSL "$INSTALL_URL" | bash -s -- --uninstall       # remove it again
```

Rather read the script before running it?

```bash
curl -fsSL -o rufix-install.sh https://raw.githubusercontent.com/LarpEnterprises/rufix/main/scripts/install.sh
less rufix-install.sh
bash rufix-install.sh
```

> If no release has been published yet, the installer falls back to building the `main`
> source archive, which needs the [build dependencies](#build-from-source). Force either
> path with `--mode appimage` or `--mode source`.

## Prebuilt packages (AppImage, tarball, `.deb`, `.rpm`)

Every [release](https://github.com/LarpEnterprises/rufix/releases) ships:

| File | For |
|---|---|
| `Rufix-<version>-x86_64.AppImage` | Any distro; run it directly |
| `rufix-<version>-linux-x86_64.tar.gz` | Any distro; unpack anywhere |
| `rufix_<version>_amd64.deb` | Debian, Ubuntu, Mint, … |
| `rufix-<version>-1.x86_64.rpm` | Fedora, openSUSE, … |

Each has a matching `.sha256` file. The AppImage contains both the app and the command-line tool:

```bash
chmod +x Rufix-*.AppImage
./Rufix-*.AppImage                    # the desktop app
./Rufix-*.AppImage --cli devices      # the command-line tool
```

The AppImage also bundles `ms-sys`, Syslinux and GRUB for BIOS, so legacy-BIOS sticks work
without installing anything else.

## Arch Linux (AUR)

Community members maintain [`rufix`](https://aur.archlinux.org/packages/rufix),
[`rufix-bin`](https://aur.archlinux.org/packages/rufix-bin) and
[`rufix-git`](https://aur.archlinux.org/packages/rufix-git).

## Nix

```bash
nix run github:LarpEnterprises/rufix
```

The flake doesn't include the BIOS boot tools (`ms-sys`, Syslinux, GRUB); add them to your system
if you need legacy-BIOS sticks.

## Checking a download

Each release file has a `.sha256` next to it. Releases after 0.3.1 also carry a signed build
record, which the GitHub CLI can check:

```bash
gh attestation verify Rufix-*.AppImage --repo LarpEnterprises/rufix
```

## Install from a checkout

Builds Rufix in release mode and installs it for your user, without `sudo`:

```bash
git clone https://github.com/LarpEnterprises/rufix.git
cd rufix
./scripts/install.sh
```

It checks build and runtime dependencies first, then installs `rufix` and `rufix-gui` to
`${PREFIX:-$HOME/.local}/bin` and the desktop entry under `${XDG_DATA_HOME:-$HOME/.local/share}`.

```bash
PREFIX=/custom ./scripts/install.sh   # install into /custom/bin
./scripts/install.sh --skip-deps      # skip the dependency checks
./scripts/install.sh --no-desktop     # skip the desktop entry and icon
./scripts/install.sh --uninstall      # remove the user-local install
./scripts/install.sh --help           # all options
```

## Build from source

You need a Rust toolchain (`cargo`) and these native libraries for the desktop app:
`libxkbcommon`, `libxcb`, `libwayland`, `vulkan`, `fontconfig`, `freetype`, `openssl`, `zstd`,
`alsa`, `glib`.

```bash
cargo build --workspace --release
./target/release/rufix-gui            # desktop app
./target/release/rufix --help         # command-line tool
```

### Runtime tools

Rufix drives standard Linux tools for the actual disk work. Most distros have them already;
install whatever is missing:

| Needed for | Tools |
|---|---|
| Finding and partitioning drives | `lsblk`, `sfdisk`, `wipefs`, `partprobe`, `udevadm` |
| Formatting | `mkfs.fat`, `mkfs.ntfs`, `mkfs.exfat`, `mkfs.ext4` |
| Verifying | `fsck.fat`, `ntfsfix`, `fsck.exfat`, `e2fsck` |
| Bad-block checks | `badblocks` |
| Reading ISOs | `7z`, `mkisofs` (or `genisoimage`) |
| Windows ISOs on FAT32, CA 2023 boot loaders | `wimlib-imagex` (package `wimtools`) |
| Downloads, UEFI:NTFS payload | `curl` |
| BIOS boot for Windows sticks | `ms-sys` ([ms-sys.sourceforge.net](https://ms-sys.sourceforge.net/); in the AUR, Gentoo and NixOS, build from source elsewhere) |
| BIOS boot for Linux sticks | `syslinux`, GRUB with `i386-pc` files (`grub` on Arch, `grub-pc-bin` on Debian/Ubuntu, `grub2-pc-modules` on Fedora) |

`ms-sys`, Syslinux and GRUB are bundled in the AppImage. `/usr/local/bin` is searched even
under `pkexec`.

## Uninstalling

If you used either install script, run it again with `--uninstall`. Packages are removed with
your package manager (`apt remove rufix`, `dnf remove rufix`).
