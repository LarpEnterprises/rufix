#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PACKAGING_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
REPO_ROOT="$(cd "$PACKAGING_DIR/.." && pwd)"
# shellcheck source=../lib/common.sh
source "$PACKAGING_DIR/lib/common.sh"

VERSION="$(resolve_rufix_version "$REPO_ROOT" "${1:-}")"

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
if [ -n "${RUFIX_STAGE_DIR:-}" ]; then
    mkdir -p "$APPDIR"
    cp -a "$RUFIX_STAGE_DIR/usr" "$APPDIR/usr"
else
    "$PACKAGING_DIR/stage-bundle.sh" "$APPDIR" "$VERSION"
fi

cp "$SCRIPT_DIR/AppRun" "$APPDIR/AppRun"
chmod 0755 "$APPDIR/AppRun"
cp "$SCRIPT_DIR/rufix.desktop" "$APPDIR/rufix.desktop"
cp "$SCRIPT_DIR/icons/rufix-256.png" "$APPDIR/rufix.png"
cp "$SCRIPT_DIR/icons/rufix-256.png" "$APPDIR/.DirIcon"

echo "--- Dynamic library dependencies for rufix-gui ---"
ldd "$APPDIR/usr/bin/rufix-gui" || true

DIST_DIR="$REPO_ROOT/dist"
mkdir -p "$DIST_DIR"
APPIMAGE_NAME="Rufix-${VERSION}-x86_64.AppImage"
OUT_APPIMAGE="$DIST_DIR/$APPIMAGE_NAME"

ARCH=x86_64 APPIMAGE_EXTRACT_AND_RUN=1 "$APPIMAGETOOL_BIN" --no-appstream "$APPDIR" "$OUT_APPIMAGE"
chmod 0755 "$OUT_APPIMAGE"

write_sha256 "$DIST_DIR" "$APPIMAGE_NAME"

echo "Built: $OUT_APPIMAGE"
cat "$DIST_DIR/${APPIMAGE_NAME}.sha256"
