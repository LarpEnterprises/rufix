# Downloading ISOs

Rufix can fetch the operating system for you and check that the download is genuine. In the app,
click **Download…** next to *Choose ISO / IMG…*, pick an OS, and optionally **Change…** the folder
it is saved to. Nothing is looked up until you pick one.

Downloads use `curl`, resume if interrupted (run the same command again), and run as your
normal user: the downloader refuses to run as root. A file whose checksum doesn't match is
renamed to `<name>.bad` and the command fails.

## Windows

```bash
rufix download windows --list                      # languages for Windows 11 x64
rufix download windows --lang "English International" --arch x64 --out ~/Downloads
rufix download windows --release 10 --list          # Windows 10 22H2 languages
```

Windows 11 (x64 and Arm64) and Windows 10 22H2 come straight from Microsoft's public download
service. The finished file is checked against the SHA-256 values Microsoft publishes, which ship
inside Rufix (`data/windows-iso-sha256.json`).

### When Microsoft says no

Microsoft rate-limits networks that make too many lookups, and some VPNs and proxies are
refused outright (a `Sentinel` rejection, message code 715-123130), browsers included. Rufix
doesn't retry. Instead, download from
[Microsoft's page](https://www.microsoft.com/software-download/windows11) in your browser and
then either:

- hand the link to Rufix to get resume and verification: `rufix download windows --url '<link>'`, or
- check the finished file with `rufix inspect --hash` (or the **#** button in the app), which
  reports `matches official …` or `not in database`.

The Windows 10 page no longer publishes hashes, so Windows 10 downloads report
`not in database`.

### Updating the checksum database

A weekly workflow (`.github/workflows/upkeep.yml`) does this and proposes the change. To do it by
hand:

The table is Microsoft's own *Verify your download* list from the
[Windows 11](https://www.microsoft.com/en-us/software-download/windows11) and
[Windows 11 Arm64](https://www.microsoft.com/en-us/software-download/windows11arm64) pages. When
Microsoft publishes a new release:

```bash
cargo run -p rufix-iso-checksums > data/windows-iso-sha256.json
git diff data/windows-iso-sha256.json   # review, then commit with `feat:` or `fix:`
cargo test -p rufix isodb
```

## Linux

```bash
rufix download linux --list                        # distros and editions
rufix download linux fedora --edition kde --out ~/Downloads
```

Supported: **Fedora, Ubuntu, Debian, Arch Linux, CachyOS, PikaOS, Linux Mint** and
**openSUSE Tumbleweed**.

Rufix looks up the newest release each time from the project's own listing, so version numbers
never go stale. The ISO may come from any mirror, but the checksum always comes from the project
itself (MD5 for PikaOS, which publishes nothing stronger).

Some projects refuse automated requests for a while after a few lookups; the error then names
the project's download page.

## Straight into Ventoy

In [Ventoy mode](ventoy.md), **Download ISOs…** lets you tick several; they download one after
another and join the drive's images.
