# Ventoy mode

[Ventoy](https://www.ventoy.net/) turns a stick into a boot menu: copy as many ISOs onto it as
you like and pick one at boot. Rufix can set that up for you.

In the app, choose **Ventoy** as the boot selection, add images (or use **Download ISOs…** to
fetch several at once), and press **Flash**. On the command line:

```bash
sudo rufix ventoy --device /dev/sdX \
  --image ~/Downloads/Win11.iso \
  --image ~/Downloads/fedora.iso
```

Rufix installs the latest Ventoy, then copies each image and verifies it after copying.

| Option | Default | |
|---|---|---|
| `--scheme` | `mbr` | `gpt` also works |
| `--fs` | `exfat` | File system of the data partition |
| `--label` | `Ventoy` | Volume label |
| `--no-secure-boot` | Secure Boot support on | |
| `--no-theme` | Rufix theme on | Keep Ventoy's own boot menu look |
| `--drivers DIR` | | Extra Windows drivers for `$WinPEDriver$` |

## Windows answer files

Any of the [Windows setup options](windows-setup.md) can be applied to Windows ISOs on a Ventoy
stick. Rufix writes them through Ventoy's `auto_install` plugin. Silent install and the CA 2023
boot loaders aren't available in Ventoy mode.

## Boot menu theme

By default Rufix also writes its own boot menu theme to `ventoy/theme/rufix/` and points
`ventoy/ventoy.json` at it: a light grey canvas, a sunken white list and a black selection bar,
matching the app. Untick **Rufix boot menu theme** (or pass `--no-theme`) to keep Ventoy's look.
