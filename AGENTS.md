# Rufix Agent & Contributor Guide

This repository hosts **Rufix**, a clean-room Linux Rufus-like bootable Windows USB creator with a built-in unattended XML studio (`rufix` CLI/core + `rufix-gui` GPUI desktop app).

---

## 1. Versioning System (SemVer 2.0.0)

Rufix follows **Semantic Versioning 2.0.0** (`MAJOR.MINOR.PATCH[-PRERELEASE]`):

| Channel / Branch | Version Format | Example | When Used |
|---|---|---|---|
| Active development (`dev`) | `0.MINOR.PATCH-dev.N` | `0.1.0-dev.1` | Ongoing prototype and feature work on `dev` |
| Release candidate (`main`) | `0.MINOR.PATCH-rc.N` | `0.2.0-rc.1` | Stabilization before tagging a milestone |
| Milestone / Stable release (`main` + tag `vX.Y.Z`) | `MAJOR.MINOR.PATCH` | `0.2.0`, `1.0.0` | Tagged releases built & published via GitHub Actions |

### Single Source of Truth

- **`[workspace.package].version` in `Cargo.toml`** is the **single authoritative version** for the entire repository.
- Both workspace crates (`rufix` in `Cargo.toml` and `rufix-gui` in `crates/rufix-gui/Cargo.toml`) inherit `version.workspace = true`.
- `packaging/appimage/build-appimage.sh` reads `[workspace.package].version` dynamically from `Cargo.toml` (unless explicitly overridden by a CLI argument/tag), producing `Rufix-<version>-x86_64.AppImage`.
- **Never hardcode or duplicate version numbers** in Rust source files, shell scripts, or workflows.

### Milestone Track & Bump Rules

- **`0.1.x`**: Core Rust library, CLI (`devices`, `inspect`, `presets`, `wizard`, `generate`, `write`, `format`, `verify`), hardware USB verification.
- **`0.2.x`**: GPUI desktop application (`rufix-gui`) + AppImage packaging & GitHub Actions CI.
- **`0.3.x`**: Full Rufus parity (UEFI:NTFS asset generation/packaging, `wimlib` splitting for FAT32 >4 GiB WIMs, bad blocks check, ISO checksum/Fido-style downloader, BIOS MBR/PBR bootloaders).
- **`0.4.x`**: Full Schneegans unattended parity (35+ sections, `.rufix.json` import/export, Schneegans bookmark import, driver injection UI, raw XML escape hatch).
- **`1.0.0`**: Feature-complete stable release.

**How to bump:**
1. Increment `-dev.N` (e.g. `0.1.0-dev.1` → `0.1.0-dev.2`) when landing notable dev-branch increments before a milestone release.
2. Bump `MINOR` (`0.1.x` → `0.2.0-dev.1`) when starting the next roadmap milestone.
3. Bump `PATCH` (`0.2.0` → `0.2.1`) for bug fixes after a tagged release.
4. Strip `-dev.N` / `-rc.N` in `[workspace.package].version`, merge `dev` → `main`, and push an annotated tag `vX.Y.Z` to trigger the GitHub Release AppImage artifact upload.

### Conventional Commits

Use concise Conventional Commit headers so release notes and changelogs remain clean:
- `feat:` — new user-facing capability or UI/CLI feature
- `fix:` — bug fix in core logic, hardware handling, or GUI
- `ci:` — GitHub Actions workflow changes
- `build:` — Cargo workspace, dependencies, or AppImage packaging changes
- `test:` — unit, integration, or hardware test additions
- `docs:` — `README.md`, `AGENTS.md`, or `docs/` updates
- `refactor:` / `chore:` — internal cleanup without behavior change

---

## 2. Branch & Release Workflow

- **`dev`**: Default integration branch for all new work. Every push to `dev` runs `cargo test --workspace` and compiles a fresh x86_64 AppImage artifact in GitHub Actions.
- **`main`**: Protected/stable branch receiving verified merges from `dev`.
- **Tags (`v*`)**: Cut only from `main` after verifying CI passes and `[workspace.package].version` matches the tag without the `v` prefix (e.g. tag `v0.2.0` ↔ `version = "0.2.0"`).

---

## 3. Clean-Room & Safety Rules

1. **GPLv3 Clean-Room Boundary**: `/rufus/` (if present locally) is a read-only reference clone and is ignored by `.gitignore`. **Never** copy source code, icons, or binary blobs from `/rufus/` into Rufix.
2. **Hardware Safety Guards**:
   - Never run destructive disk writes unless explicitly confirmed by the user or gated behind `#[ignore]` + `RUFIX_TEST_USB_DEVICE` in `tests/usb_hardware_tests.rs`.
   - Always assert `transport == "usb" || removable` and `!has_system_mount` before writing to any block device.
3. **Never Run `cargo` as Root**: Build binaries as a normal user first (`cargo test --no-run` / `cargo build`), then run only the compiled executable under `sudo` or `pkexec` if privileged disk access is needed.
4. **Clear Build Cache**: Run `cargo clean` after finishing local verification so multi-gigabyte `target/` artifacts do not linger on disk.

---

## 4. Pre-Push Verification Checklist

Before committing and pushing to `dev`:
1. `cargo test --workspace` passes with zero errors.
2. Any modified shell scripts pass `bash -n`.
3. `packaging/appimage/rufix.desktop` passes `desktop-file-validate` (if available).
4. `cargo clean` has been run so `target/` is cleared.
