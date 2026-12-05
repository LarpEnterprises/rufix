# Windows setup options

When the image is a Windows ISO, Rufix can write an answer file (`autounattend.xml`) onto the
stick so Windows Setup skips the annoying parts. In the app, they're under **Windows setup**. On the command line they are flags to `write`, `ventoy` and `wue`.

Nothing is turned on unless you choose it. There are no hidden presets.

| Option | Flag | What it does |
|---|---|---|
| Remove the hardware check | `--bypass-tpm-secureboot-ram` | Installs on PCs without TPM 2.0, Secure Boot or 4 GB of RAM (`LabConfig`) |
| No Microsoft account needed | `--bypass-online-account` | Lets you finish setup offline (`BypassNRO`) |
| Create a local account | `--create-local-account --username NAME` | Creates the account for you; names are checked against Windows' reserved names |
| Copy this PC's region | `--duplicate-regional-options` | Uses your Linux time zone, locale and keyboard; override with `--timezone`, `--locale`, `--keyboard` |
| Skip privacy questions | `--disable-data-collection` | Answers them with data collection off (`ProtectYourPC=3`) |
| No automatic BitLocker | `--disable-bitlocker` | Stops Windows encrypting the drive on its own |
| Silent install | `--silent-install --edition-index N` | Wipes **Disk 0** and installs with no questions. Needs three confirmations in the app or `--confirm-silent-wipe` on the command line |
| Quality-of-life tweaks | `--qol-enhancements` | Removes Copilot, OneDrive and Teams/Outlook leftovers, turns off Fast Startup, restores the classic context menu, and more |
| CA 2023 boot loaders | `--use-ms2023-bootloaders` | Uses the boot loaders signed with Microsoft's 2023 certificate (from `boot.wim`, build 26200+ media) |
| SkuSiPolicy | `--apply-skusipolicy` | Applies `SkuSiPolicy.p7b` (KB5042562) |
| Hide internal drives | `--offline-internal-drives` | For Windows To Go: keeps the PC's own disks offline (`SanPolicy=4`) |
| S Mode | `--force-s-mode` | Restricts Windows to S Mode. Expert mode only; can't be combined with the Microsoft-account bypass |

### Extras

- `--computer-name NAME` names the installed PC (15 characters: letters, digits, hyphens).
- `--setup-command CMD` runs a command as SYSTEM during setup. Repeatable.
- `--first-logon-command CMD` runs a command at the first sign-in. Repeatable.
- `--drivers DIR` copies a folder of extra drivers to `$WinPEDriver$`, so Setup loads them
  (handy for storage or network drivers the ISO lacks).

### Bring your own answer file

Made one elsewhere (for example with Christoph Schneegans'
[unattend generator](https://schneegans.de/windows/unattend-generator/))? Pass
`--unattend-file my.xml` or use the file picker in the app. Rufix checks it, then places it as
`autounattend.xml` when it has a `windowsPE` pass, or in `sources/$OEM$/$$/Panther/` otherwise.

### Just the XML

`rufix wue` writes the answer file without touching a drive:

```bash
rufix wue --bypass-tpm-secureboot-ram --bypass-online-account \
  --create-local-account --username Me --disable-data-collection \
  --summary -o autounattend.xml
```

### With Ventoy

The same options work in [Ventoy mode](ventoy.md) through Ventoy's `auto_install` plugin, except
silent install and the CA 2023 boot loaders. Rufix notes ISOs that already ship their own answer
file.
