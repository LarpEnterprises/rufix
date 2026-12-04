#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PACKAGING_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
REPO_ROOT="$(cd "$PACKAGING_DIR/.." && pwd)"
# shellcheck source=../lib/common.sh
source "$PACKAGING_DIR/lib/common.sh"

VERSION="$(resolve_rufix_version "$REPO_ROOT" "${1:-}")"

BUILD_TMP="$(mktemp -d)"
cleanup() {
    rm -rf "$BUILD_TMP"
}
trap cleanup EXIT

STAGE_DIR="$BUILD_TMP/stage"
if [ -n "${RUFIX_STAGE_DIR:-}" ]; then
    cp -a "$RUFIX_STAGE_DIR" "$STAGE_DIR"
else
    "$PACKAGING_DIR/stage-bundle.sh" "$STAGE_DIR" "$VERSION"
fi

PKG_NAME="rufix-${VERSION}-linux-x86_64"
TAR_ROOT="$BUILD_TMP/$PKG_NAME"
mkdir -p "$TAR_ROOT"
cp -a "$STAGE_DIR/usr/bin" "$TAR_ROOT/bin"
cp -a "$STAGE_DIR/usr/share" "$TAR_ROOT/share"
cp "$REPO_ROOT/README.md" "$TAR_ROOT/README.md"
if [ -f "$REPO_ROOT/LICENSE" ]; then
    cp "$REPO_ROOT/LICENSE" "$TAR_ROOT/LICENSE"
fi

DIST_DIR="$REPO_ROOT/dist"
mkdir -p "$DIST_DIR"
TARBALL_NAME="${PKG_NAME}.tar.gz"
OUT_TARBALL="$DIST_DIR/$TARBALL_NAME"

tar -C "$BUILD_TMP" --owner=0 --group=0 --numeric-owner -czf "$OUT_TARBALL" "$PKG_NAME"
write_sha256 "$DIST_DIR" "$TARBALL_NAME"

echo "Built: $OUT_TARBALL"
cat "$DIST_DIR/${TARBALL_NAME}.sha256"
