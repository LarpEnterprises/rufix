# Developing Rufix

Start with [AGENTS.md](../AGENTS.md): it holds the rules for versioning, branches, claiming work
with a draft PR, and the clean-room boundary with Rufus.

## Layout

| Path | What's there |
|---|---|
| `src/` | The `rufix` crate: core library and CLI (`main.rs`) |
| `crates/rufix-gui` | The desktop app, built with [GPUI](https://gpui.rs) |
| `crates/rufix-iso-checksums` | Refreshes the bundled Windows ISO checksum table |
| `crates/rufix-logo` | Small CPU ray tracer that renders the logo and icons |
| `data/` | Bundled data: Windows checksums, Ventoy theme |
| `packaging/` | AppImage, tarball, `.deb` and `.rpm` builds, bundled third-party tools |
| `scripts/` | Installer, version bump, RAM-disk test runner |
| `tests/` | Integration, RAM-disk and hardware test suites |

```
┌──────────────────────────────────────────────────────────┐
│                       Presentation                       │
│        rufix-gui (GPUI)   ◄──►   rufix (CLI, wizard)     │
└──────────────┬──────────────────────────────┬────────────┘
               │ RufusJobConfig + rules.rs    │ dry-run / pkexec
┌──────────────▼──────────────┐  ┌────────────▼────────────┐
│      Unattend engine        │  │   Linux disk & verify   │
│         wue.rs              │  │ devices.rs, iso.rs,     │
│ (windowsPE / specialize /   │  │ hash.rs, badblocks.rs,  │
│  oobeSystem / offlineServ.) │  │ writer.rs, verify.rs    │
└──────────────┬──────────────┘  └────────────┬────────────┘
               └──────────────► USB drive ◄───┘
```

`src/options.rs` and `src/rules.rs` model Rufus 4.17's options and how they depend on each other.
See [rufus-parity-spec.md](rufus-parity-spec.md) for the control-by-control spec and
[rufus-architecture.md](rufus-architecture.md) for how Rufus's Windows subsystems map onto
Linux. For prerequisites, see [Build from source](installation.md#build-from-source).

## Build and test

```bash
cargo build --workspace
cargo test --workspace
cargo run -p rufix-gui
```

Never run `cargo` as root. When a command needs root, build first and run the binary:

```bash
cargo build
sudo ./target/debug/rufix wizard
```

The boot tests also want `qemu-system-x86_64` (SeaBIOS is built in) and OVMF (`edk2-ovmf` /
`ovmf`) for UEFI.

### RAM-disk test suite (no hardware)

`tests/ramdisk_tests.rs` runs real partition/format/write/verify jobs against loop devices backed
by sparse files in RAM (`/dev/shm`). It covers everything a USB stick would except USB detection
and flash-media quirks. Prefer it for day-to-day testing.

```bash
./scripts/ramdisk-tests.sh            # builds as you, runs the test binary under sudo
./scripts/ramdisk-tests.sh wim        # only tests whose name contains "wim"
./scripts/ramdisk-tests.sh uefi_ntfs  # NTFS + UEFI:NTFS writes, including a QEMU/OVMF boot
./scripts/ramdisk-tests.sh bios       # BIOS boot (Windows, Syslinux, GRUB) in QEMU/SeaBIOS
```

The boot tests write a tiny marker program in place of the real OS loader and pass only if QEMU
reaches it through the whole boot chain (MBR, boot record, UEFI:NTFS, ISOLINUX or GRUB menus).

To try real Linux ISOs, and keep screenshots of each boot:

```bash
RUFIX_TEST_LINUX_ISO=~/Downloads/void.iso:~/Downloads/fedora.iso \
RUFIX_TEST_SCREENSHOT_DIR=/tmp/shots ./scripts/ramdisk-tests.sh real_linux
```

Each test attaches its own loop device, refuses any device not backed by its own RAM file, and
cleans up afterwards, even on failure. `RUFIX_RAMDISK_DIR` overrides the backing directory, which
must be tmpfs.

### Hardware USB test suite (destructive, opt-in)

`tests/usb_hardware_tests.rs` formats and verifies a real USB stick across several layouts. It is
`#[ignore]`d by default and refuses non-USB or system-mounted drives:

```bash
cargo test --test usb_hardware_tests --no-run
sudo RUFIX_TEST_USB_DEVICE=/dev/sdX ./target/debug/deps/usb_hardware_tests-* --ignored --nocapture --test-threads=1
```

## Packaging

```bash
./packaging/appimage/build-appimage.sh   # needs appimagetool (in PATH or APPIMAGETOOL=…)
./packaging/tarball/build-tarball.sh
./packaging/deb/build-deb.sh
./packaging/rpm/build-rpm.sh
```

Outputs land in `dist/`. Versions come from `[workspace.package].version` in `Cargo.toml`. CI
(`.github/workflows/appimage.yml`) builds all four on every push and PR to `main`; the Release
workflow publishes them. See [AGENTS.md](../AGENTS.md#1-versioning-system-semver-200).

## Logo and icons

`packaging/logo/rufix-logo.png` and the icons in `packaging/appimage/icons/` are rendered by
`crates/rufix-logo`, no Blender or Python needed:

```bash
cargo run --release -p rufix-logo -- \
    --out packaging/logo/rufix-logo.png --icons packaging/appimage/icons
```

`--samples`, `--length`, `--fill` and `--exposure` tune the render. The defaults reproduce the
committed assets; a full run takes about half a minute.

## Update check

When the app starts it asks GitHub once, in the background, for the latest release. If it's newer,
the top bar shows *Update available*, linking to the release page. Nothing is downloaded or
installed. `rufix check-update` does the same from a terminal; `RUFIX_NO_UPDATE_CHECK=1` turns it
off.

## Translations

The app's fixed labels are translated in `crates/rufix-gui/locales/`: German, Spanish, French,
Italian, Japanese, Portuguese (Brazil), Russian and Chinese (Simplified). The language follows
`LANG`; set `RUFIX_LANG=de` (or `en`) to override it. Messages containing names or numbers, logs,
engine errors and the CLI stay in English.

The translations are machine-made. Corrections from native speakers are welcome, above all for the
warnings about erasing disks.

To change a label, update it in `keys.json` and in every language file; `cargo test` fails if they
disagree. A new label not listed in `keys.json` is shown in English.
