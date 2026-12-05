# Command-line guide

Everything the desktop app does is also available from the `rufix` command. Run
`rufix --help` or `rufix <command> --help` for the full list of options.

> **Safety first.** Commands that write to a drive accept `--dry-run`, which prints the full
> plan and touches nothing. Rufix also refuses drives that aren't USB/removable and drives
> holding a mounted system path (`/`, `/boot`, `/home`, …).
>
> Writing to a drive needs root. Run the installed `rufix` binary under `sudo` or `pkexec`;
> if you build from source, build as your normal user first and never run `cargo` as root.

## Commands at a glance

| Command | What it does |
|---|---|
| `wizard` | Interactive step-by-step flow with progress bars. The easiest way in. |
| `devices` | List USB drives (`--usb-hard-drives` or `--all` to include more) |
| `inspect` | Show what an ISO/image contains and how it can boot (`--hash` for checksums) |
| `hash` | MD5, SHA-1, SHA-256 and SHA-512 in a single pass |
| `download` | Download a Windows or Linux ISO and verify it |
| `write` | Make a bootable drive from an ISO or disk image |
| `ventoy` | Install Ventoy and copy several ISOs onto one drive |
| `format` | Partition and format only; with `--boot`, make it boot FreeDOS, GRUB, etc. |
| `wue` | Generate a Windows answer file (`autounattend.xml`) |
| `verify` | Check a partition's file system or a raw image's checksum |
| `save-image` | Back up a whole drive to an `.img` file |
| `apply` / `config` | Re-run or inspect a saved `.rufix.json` job |
| `uefi-ntfs`, `boot-files` | Pre-fetch or inspect the boot files Rufix downloads |
| `check-update` | See whether a newer Rufix release exists |

## Common tasks

### Walk through it interactively

```bash
rufix wizard --dry-run     # explore without writing anything
sudo rufix wizard          # the real thing
```

### Make a Windows 11 installer

```bash
rufix devices                                  # find your stick, e.g. /dev/sdX
rufix download windows --lang "English International" --arch x64 --out ~/Downloads

sudo rufix write \
  --iso ~/Downloads/Win11_*.iso \
  --device /dev/sdX \
  --scheme gpt --target uefi-non-csm --fs ntfs \
  --bypass-tpm-secureboot-ram \
  --bypass-online-account \
  --create-local-account --username Me
```

Add `--dry-run` first to see the plan. See [Windows setup options](windows-setup.md) for every
flag.

### Write a Linux ISO

```bash
rufix download linux --list
rufix download linux fedora --edition kde --out ~/Downloads
sudo rufix write --iso ~/Downloads/Fedora-*.iso --device /dev/sdX
```

Hybrid ISOs can be written file-by-file (`--write-mode iso`, the default) or as a raw copy
(`--write-mode dd`).

### Put several ISOs on one stick with Ventoy

```bash
sudo rufix ventoy --device /dev/sdX \
  --image ~/Downloads/Win11.iso \
  --image ~/Downloads/fedora.iso
```

See [Ventoy](ventoy.md).

### Format a drive

```bash
sudo rufix format --device /dev/sdX --scheme gpt --fs exfat --label DATA --verify

# Make it boot FreeDOS (also: syslinux4, syslinux6, grub2, grub4-dos, react-os; MBR only)
sudo rufix format --device /dev/sdX --boot free-dos --scheme mbr --fs fat32 --label FREEDOS
```

### Check an ISO

```bash
rufix inspect ~/Downloads/Win11.iso --hash
```

For Windows ISOs this also says whether the SHA-256 matches one Microsoft published.

### Back up or verify a drive

```bash
sudo rufix save-image --device /dev/sdX --output usb-backup.img
sudo rufix verify --part /dev/sdX1 --fs fat32
```

## Saved settings (`.rufix.json`)

Any job can be saved and replayed: **Save settings** / **Load settings** in the app, or on the
command line:

```bash
rufix write --iso Win11.iso --device /dev/sdX --create-local-account --username Me \
  --bypass-online-account --dry-run --save-config win11.rufix.json

rufix config show win11.rufix.json
sudo rufix apply --config win11.rufix.json --device /dev/sdY
```

A settings file stores the boot selection, image(s), layout, label, advanced options, drivers
folder and Windows setup options. It **never** stores the target drive, dry-run, or the
silent-install wipe confirmation, so a file someone sends you can't pick a drive or pre-approve
erasing a disk: `rufix apply` asks for `--device` (and `--confirm-silent-wipe` when needed)
every time.

```json
{ "rufix-config": 1, "written-by": "rufix 0.4.0",
  "config": { "boot-selection": "ventoy", "ventoy-images": ["/isos/Win11.iso"],
              "wue": { "create-local-account": true, "local-username": "Me" } } }
```

Options missing from a file take their defaults, so older and hand-written files still load. A
file from a newer Rufix with a higher `rufix-config` format number is refused.
