# Rufix Agent & Contributor Guide

This repository hosts **Rufix**, a clean-room Linux Rufus-like bootable Windows USB creator with a built-in unattended XML studio (`rufix` CLI/core + `rufix-gui` GPUI desktop app).

> **Mandatory Rule:** Every contributor and agent **must always follow** the **CI instructions** (`.github/workflows/`), **versioning instructions** (Section 1), and **branch & release instructions** (Sections 2–3) in this file. Never bypass CI checks, hardcode versions, or cut releases outside `main`.

---

## 1. Versioning System (SemVer 2.0.0)

Rufix follows **Semantic Versioning 2.0.0** (`MAJOR.MINOR.PATCH[-PRERELEASE]`):

| Channel / Branch | Version Format | Example | When Used |
|---|---|---|---|
| In progress (`wip/…` branch + PR) | inherits from base (`dev` / `main`) | – | Work that isn't merged yet |
| Working, unreleased (`dev` / `main`) | `0.MINOR.PATCH-dev.N` | `0.2.0-dev.4` | Merged, working code that hasn't been released yet |
| Release (`main` + tag `vX.Y.Z`) | `MAJOR.MINOR.PATCH` | `0.2.0`, `1.0.0` | Fully working; built & published to GitHub Releases by GitHub Actions |

Only releases are tagged, and only from `main`. `-dev.N` versions are never tagged.

### Single Source of Truth

- **`[workspace.package].version` in `Cargo.toml`** is the **single authoritative version** for the entire repository.
- All workspace crates (`rufix` in `Cargo.toml`, plus `rufix-gui`, `rufix-iso-checksums` and `rufix-logo` under `crates/`) inherit `version.workspace = true`.
- `packaging/lib/common.sh` (`packaging/stage-bundle.sh`, `packaging/appimage/build-appimage.sh`, `packaging/tarball/build-tarball.sh`, `packaging/deb/build-deb.sh`, `packaging/rpm/build-rpm.sh`) reads `[workspace.package].version` dynamically from `Cargo.toml` (unless explicitly overridden by a CLI argument/tag), producing:
  - `Rufix-<version>-x86_64.AppImage`
  - `rufix-<version>-linux-x86_64.tar.gz`
  - `rufix_<version>_amd64.deb`
  - `rufix-<version>-1.x86_64.rpm`
  (plus matching `.sha256` checksum files).
- **Never hardcode or duplicate version numbers** in Rust source files, shell scripts, or workflows.

### Milestone Track & Bump Rules

- **`0.1.x`**: Core Rust library, CLI (`devices`, `inspect`, `presets`, `wizard`, `generate`, `write`, `format`, `verify`), hardware USB verification.
- **`0.2.x`**: GPUI desktop application (`rufix-gui`) + AppImage packaging & GitHub Actions CI.
- **`0.3.x`**: Full Rufus parity (UEFI:NTFS asset generation/packaging, `wimlib` splitting for FAT32 >4 GiB WIMs, bad blocks check, ISO checksum/Fido-style downloader, BIOS MBR/PBR bootloaders).
- **`0.4.x`**: Full Schneegans unattended parity (35+ sections, `.rufix.json` import/export, Schneegans bookmark import, driver injection UI, raw XML escape hatch).
- **`1.0.0`**: Feature-complete stable release.

**How to bump:**
1. Increment `-dev.N` (e.g. `0.1.0-dev.1` → `0.1.0-dev.2`) when landing notable increments on `main` before a milestone release.
2. Bump `MINOR` (`0.1.x` → `0.2.0-dev.1`) when starting the next roadmap milestone.
3. Bump `PATCH` (`0.2.0` → `0.2.1`) for bug fixes after a tagged release.
4. To release, merge `dev` into `main` (ensuring CI passes) and run the **Release** workflow (`.github/workflows/release.yml`) from the Actions tab on `main` with the version (e.g. `0.2.0`). It runs `scripts/set-version.sh` (`Cargo.toml`, `Cargo.lock`, README status line), commits `chore: release vX.Y.Z` to `main`, pushes the annotated tag `vX.Y.Z`, then tests, builds and publishes the AppImage, tarball, `.deb`, `.rpm`, and their `.sha256` checksums to a GitHub Release.
   If the build fails after the tag is pushed: for a flaky failure, use *Re-run failed jobs* on the same run. If it needs a code fix, delete the tag (`git push origin :refs/tags/vX.Y.Z`), land the fix on `main`, and run Release again with the same version; it sees the version is already set and tags the fixed `main`.
   Pushing a tag by hand still works, but the build fails unless the tag matches `[workspace.package].version`; run `scripts/set-version.sh X.Y.Z` and commit on `main` first.
5. After a release, start the next cycle with `scripts/set-version.sh 0.2.1-dev.1` (or the next milestone's `-dev.1`).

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

- **`dev`**: Active integration/development branch. Feature and fix work merges into `dev` first. Every push or PR to `dev` runs `cargo test --workspace` and builds all release packages (`AppImage`, `.tar.gz`, `.deb`, `.rpm`) in GitHub Actions (`.github/workflows/appimage.yml`).
- **`main`**: Stable release branch. Changes promote from `dev` into `main` via PR once CI passes. Releases (`v*` tags and GitHub Releases) are **only** created from `main` following the versioning rules in Section 1.
- **Work branches (`wip/<github-user>/<short-topic>`)**: Short-lived branches off `dev` (or `main` for urgent fixes). GitHub deletes them automatically once their PR is merged.
- **Tags (`v*`)**: Cut **only** from `main` after verifying CI passes and `[workspace.package].version` matches the tag without the `v` prefix (e.g. tag `v0.2.0` ↔ `version = "0.2.0"`).

---

## 3. Claiming Work: Push Early, Open a Draft PR

Work that only exists on your machine is invisible. Others can't tell it's taken, so they either duplicate it or hold off. To avoid both, every piece of work is visible on GitHub from the start.

**Before you start:**
1. Check what's already taken: open PRs (drafts included) and assigned issues.
   ```bash
   gh pr list --state open
   gh issue list --assignee "*"
   ```
2. If there's an issue for it, assign yourself (`gh issue edit <N> --add-assignee @me`). If there isn't, the draft PR below is your claim.

**When you start (before writing much code):**
1. Branch off `dev` as `wip/<github-user>/<short-topic>`, e.g. `wip/piske/wim-split`.
2. Push it and open a **draft PR** against `dev` (or `main` when promoting/hotfixing). An empty commit is fine:
   ```bash
   git switch -c wip/<github-user>/<short-topic> origin/dev
   git commit --allow-empty -m "feat: start <short-topic>"
   git push -u origin HEAD
   gh pr create --draft --base dev --fill
   ```
3. Use a Conventional Commit title, and put `Closes #N` in the description if there's an issue. In a sentence or two, say what you're doing and what's out of scope, so others know where the edges are.

**While you work:**
- Push at the end of every session, even if it doesn't build yet. Draft PRs don't have to pass the checklist in section 5.
- If you stop or change direction, say so in the PR and close it, so the work is free again.

**Stale claims:** A draft PR or assigned issue with no push or comment for **14 days** is stale. Anyone may ask in the PR to take it over. If there's no reply within 3 days, they can take it, building on the existing branch where that makes sense.

**When it's ready:** Run the checklist in section 5, then mark the PR ready for review (`gh pr ready`).

---

## 4. Clean-Room & Safety Rules

1. **GPLv3 Clean-Room Boundary**: `/rufus/` (if present locally) is a read-only reference clone and is ignored by `.gitignore`. **Never** copy source code, icons, or binary blobs from `/rufus/` into Rufix.
2. **Hardware Safety Guards**:
   - Never run destructive disk writes unless explicitly confirmed by the user or gated behind `#[ignore]` + `RUFIX_TEST_USB_DEVICE` in `tests/usb_hardware_tests.rs`.
   - Always assert `transport == "usb" || removable` and `!has_system_mount` before writing to any block device.
   - Prefer the RAM-disk suite (`tests/ramdisk_tests.rs`, run with `./scripts/ramdisk-tests.sh`) for testing real writes: it uses tmpfs-backed loop devices that each test creates and destroys itself, so no physical drive is touched. Add new write/format/verify paths there first; save real USB runs for release checks and USB-specific behaviour.
3. **Never Run `cargo` as Root**: Build binaries as a normal user first (`cargo test --no-run` / `cargo build`), then run only the compiled executable under `sudo` or `pkexec` if privileged disk access is needed.
4. **Clear Build Cache**: Run `cargo clean` after finishing local verification so multi-gigabyte `target/` artifacts do not linger on disk.

---

## 5. Pre-Push & CI Verification Checklist

Before pushing to `dev`/`main` or marking a PR ready for review (`wip/` branches with draft PRs are exempt):
1. `cargo test --workspace` passes with zero errors.
2. Any modified shell scripts (`scripts/*.sh`, `packaging/**/*.sh`) pass `bash -n`.
3. `packaging/appimage/rufix.desktop` passes `desktop-file-validate` (if available).
4. `cargo clean` has been run so `target/` is cleared.
5. After pushing, confirm the GitHub Actions CI run (`.github/workflows/appimage.yml`) passes for tests and all release package builds (AppImage, tarball, `.deb`, `.rpm`).
