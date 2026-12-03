#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"

extract_workspace_version() {
    awk '
        /^\[workspace\.package\]/ { in_ws=1; next }
        /^\[/ && in_ws { exit }
        in_ws && /^version[[:space:]]*=/ {
            gsub(/.*=[[:space:]]*"/, "")
            gsub(/".*/, "")
            print
            exit
        }
    ' "$REPO_ROOT/Cargo.toml"
}

RAW_VERSION="${1:-$(extract_workspace_version)}"
VERSION="${RAW_VERSION#v}"
if [ -z "$VERSION" ]; then
    echo "error: could not determine Rufix version from Cargo.toml" >&2
    exit 1
fi

RELEASE_DIR="$REPO_ROOT/target/release"
if [ ! -x "$RELEASE_DIR/rufix" ] || [ ! -x "$RELEASE_DIR/rufix-gui" ]; then
    echo "Building release binaries (version $VERSION)..."
    cargo build --release --workspace --manifest-path "$REPO_ROOT/Cargo.toml"
fi

APPIMAGETOOL_BIN="${APPIMAGETOOL:-}"
if [ -z "$APPIMAGETOOL_BIN" ]; then
    if command -v appimagetool >/dev/null 2>&1; then
        APPIMAGETOOL_BIN="$(command -v appimagetool)"
    else
        echo "error: appimagetool not found (set APPIMAGETOOL or add appimagetool to PATH)" >&2
        exit 1
    fi
fi

BUILD_TMP="$(mktemp -d)"
cleanup() {
    rm -rf "$BUILD_TMP"
}
trap cleanup EXIT

APPDIR="$BUILD_TMP/Rufix.AppDir"
mkdir -p \
    "$APPDIR/usr/bin" \
    "$APPDIR/usr/share/applications"

cp "$SCRIPT_DIR/AppRun" "$APPDIR/AppRun"
chmod 0755 "$APPDIR/AppRun"

cp "$SCRIPT_DIR/rufix.desktop" "$APPDIR/rufix.desktop"
cp "$SCRIPT_DIR/rufix.desktop" "$APPDIR/usr/share/applications/rufix.desktop"

# App icon: rendered PNGs (packaging/logo/rufix-logo.py --icons) at the
# standard hicolor sizes; 256 px is the AppImage's own icon.
for size in 512 256 128 64 48 32; do
    icon_dir="$APPDIR/usr/share/icons/hicolor/${size}x${size}/apps"
    mkdir -p "$icon_dir"
    cp "$SCRIPT_DIR/icons/rufix-${size}.png" "$icon_dir/rufix.png"
done
cp "$SCRIPT_DIR/icons/rufix-256.png" "$APPDIR/rufix.png"
cp "$SCRIPT_DIR/icons/rufix-256.png" "$APPDIR/.DirIcon"

cp "$RELEASE_DIR/rufix" "$APPDIR/usr/bin/rufix"
cp "$RELEASE_DIR/rufix-gui" "$APPDIR/usr/bin/rufix-gui"
chmod 0755 "$APPDIR/usr/bin/rufix" "$APPDIR/usr/bin/rufix-gui"

if command -v strip >/dev/null 2>&1; then
    strip --strip-unneeded "$APPDIR/usr/bin/rufix" "$APPDIR/usr/bin/rufix-gui" || true
fi

# BIOS boot: Windows boot records (ms-sys, not packaged by Debian/Ubuntu/
# Fedora), and Syslinux and GRUB for Linux ISOs (often not installed, and
# GRUB's BIOS files rarely are). All from pinned, hash-checked upstream source.
"$SCRIPT_DIR/build-ms-sys.sh" "$APPDIR"
"$SCRIPT_DIR/build-syslinux.sh" "$APPDIR"
"$SCRIPT_DIR/build-syslinux4.sh" "$APPDIR"
"$SCRIPT_DIR/build-grub.sh" "$APPDIR"

if command -v desktop-file-validate >/dev/null 2>&1; then
    desktop-file-validate "$APPDIR/rufix.desktop"
fi

echo "--- Dynamic library dependencies for rufix-gui ---"
ldd "$APPDIR/usr/bin/rufix-gui" || true

DIST_DIR="$REPO_ROOT/dist"
mkdir -p "$DIST_DIR"
APPIMAGE_NAME="Rufix-${VERSION}-x86_64.AppImage"
OUT_APPIMAGE="$DIST_DIR/$APPIMAGE_NAME"

ARCH=x86_64 APPIMAGE_EXTRACT_AND_RUN=1 "$APPIMAGETOOL_BIN" --no-appstream "$APPDIR" "$OUT_APPIMAGE"
chmod 0755 "$OUT_APPIMAGE"

(
    cd "$DIST_DIR"
    sha256sum "$APPIMAGE_NAME" > "${APPIMAGE_NAME}.sha256"
)

echo "Built: $OUT_APPIMAGE"
cat "$DIST_DIR/${APPIMAGE_NAME}.sha256"
