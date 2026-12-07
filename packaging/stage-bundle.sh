#!/usr/bin/env bash
# Stage Rufix binaries, icons, desktop entry and bundled BIOS boot tools into
# <stage-dir>/usr/ so AppImage, tarball, .deb and .rpm builders can share one
# build.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
APPIMAGE_DIR="$SCRIPT_DIR/appimage"
# shellcheck source=lib/common.sh
source "$SCRIPT_DIR/lib/common.sh"

STAGE_DIR="${1:?usage: stage-bundle.sh <stage-dir> [version]}"
VERSION="$(resolve_rufix_version "$REPO_ROOT" "${2:-}")"

RELEASE_DIR="$REPO_ROOT/target/release"
if [ ! -x "$RELEASE_DIR/rufix" ] || [ ! -x "$RELEASE_DIR/rufix-gui" ]; then
    echo "Building release binaries (version $VERSION)..."
    cargo build --release --workspace --manifest-path "$REPO_ROOT/Cargo.toml"
fi

mkdir -p \
    "$STAGE_DIR/usr/bin" \
    "$STAGE_DIR/usr/share/applications"

cp "$APPIMAGE_DIR/rufix.desktop" "$STAGE_DIR/usr/share/applications/rufix.desktop"

for size in 512 256 128 64 48 32; do
    icon_dir="$STAGE_DIR/usr/share/icons/hicolor/${size}x${size}/apps"
    mkdir -p "$icon_dir"
    cp "$APPIMAGE_DIR/icons/rufix-${size}.png" "$icon_dir/rufix.png"
done

cp "$RELEASE_DIR/rufix" "$STAGE_DIR/usr/bin/rufix"
cp "$RELEASE_DIR/rufix-gui" "$STAGE_DIR/usr/bin/rufix-gui"
chmod 0755 "$STAGE_DIR/usr/bin/rufix" "$STAGE_DIR/usr/bin/rufix-gui"

if command -v strip >/dev/null 2>&1; then
    strip --strip-unneeded "$STAGE_DIR/usr/bin/rufix" "$STAGE_DIR/usr/bin/rufix-gui" || true
fi

# MIT requires the notice to travel with binaries. Under usr/share/rufix, every
# package format picks it up.
mkdir -p "$STAGE_DIR/usr/share/rufix"
cp "$REPO_ROOT/LICENSE" "$STAGE_DIR/usr/share/rufix/LICENSE"

# BIOS boot: Windows boot records (ms-sys) and Syslinux/GRUB for Linux ISOs,
# all built from pinned, hash-checked upstream source with GPL notices/sources.
"$APPIMAGE_DIR/build-ms-sys.sh" "$STAGE_DIR"
"$APPIMAGE_DIR/build-syslinux.sh" "$STAGE_DIR"
"$APPIMAGE_DIR/build-syslinux4.sh" "$STAGE_DIR"
"$APPIMAGE_DIR/build-grub.sh" "$STAGE_DIR"

if command -v desktop-file-validate >/dev/null 2>&1; then
    desktop-file-validate "$STAGE_DIR/usr/share/applications/rufix.desktop"
fi

echo "Staged Rufix $VERSION bundle in $STAGE_DIR"
