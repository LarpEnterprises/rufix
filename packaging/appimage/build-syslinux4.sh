#!/usr/bin/env bash
# Bundle the Syslinux 4.x installer into an AppDir, as `syslinux4`, for the
# "Syslinux 4.x" boot selection (src/standalone_boot.rs).
#
# Only the Linux installer is compiled, from the pinned upstream release; the
# boot sector and ldlinux.sys embedded in it are the release's own prebuilt
# files (as upstream's `make installer` target uses them). The release's own
# prebuilt installer is a 32-bit binary, which needs 32-bit glibc. Syslinux
# 4's MBR is the same as Syslinux 6's (bundled by build-syslinux.sh), so only
# the installer ships. Syslinux is GPL-2.0-or-later; its licence and the exact
# source tarball ship next to it.
#
# Usage: build-syslinux4.sh <AppDir>
# SYSLINUX4_TARBALL=/path/to/syslinux-4.07.tar.xz skips the download (still
# hash-checked).
set -euo pipefail

SYSLINUX_VERSION="4.07"
SYSLINUX_URL="https://www.kernel.org/pub/linux/utils/boot/syslinux/4.xx/syslinux-${SYSLINUX_VERSION}.tar.xz"
# Matches kernel.org's signed sha256sums.asc for this release.
SYSLINUX_SHA256="8e228c34b8a98166a4d42bf0c8ad0ff767ea9ff38dc03b6543248944be6e1887"

APPDIR="${1:?usage: build-syslinux4.sh <AppDir>}"
TARBALL_NAME="syslinux-${SYSLINUX_VERSION}.tar.xz"

WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

if [ -n "${SYSLINUX4_TARBALL:-}" ]; then
    cp "$SYSLINUX4_TARBALL" "$WORK/$TARBALL_NAME"
else
    echo "Downloading Syslinux ${SYSLINUX_VERSION}..."
    curl -fsSL --retry 3 -o "$WORK/$TARBALL_NAME" "$SYSLINUX_URL"
fi
echo "${SYSLINUX_SHA256}  $WORK/$TARBALL_NAME" | sha256sum -c --quiet - || {
    echo "error: Syslinux ${SYSLINUX_VERSION} tarball does not match the pinned SHA-256" >&2
    exit 1
}

tar -xJf "$WORK/$TARBALL_NAME" -C "$WORK"
SRC="$WORK/syslinux-${SYSLINUX_VERSION}"

# Rebuild the Linux installer from source. Same toolchain fixes as for 6.03
# (GCC 10's -fno-common default; glibc 2.28's <sys/sysmacros.h>).
rm -f "$SRC/linux/syslinux" "$SRC/linux/syslinux-nomtools" "$SRC"/linux/*.o "$SRC"/libinstaller/*.o
make -C "$SRC" --no-print-directory installer \
    CC="${CC:-gcc} -fcommon -include sys/sysmacros.h" >"$WORK/build.log" 2>&1 || {
    tail -n 40 "$WORK/build.log" >&2
    echo "error: building the Syslinux ${SYSLINUX_VERSION} installer failed" >&2
    exit 1
}
"$SRC/linux/syslinux" --version 2>&1 | grep -q "syslinux ${SYSLINUX_VERSION}" || {
    echo "error: the built Syslinux ${SYSLINUX_VERSION} installer does not run" >&2
    exit 1
}

install -Dm0755 "$SRC/linux/syslinux" "$APPDIR/usr/bin/syslinux4"
if command -v strip >/dev/null 2>&1; then
    strip --strip-unneeded "$APPDIR/usr/bin/syslinux4" || true
fi

NOTICE_DIR="$APPDIR/usr/share/rufix/third-party/syslinux4"
install -Dm0644 "$SRC/COPYING" "$NOTICE_DIR/COPYING"
install -Dm0644 "$WORK/$TARBALL_NAME" "$NOTICE_DIR/$TARBALL_NAME"
cat > "$NOTICE_DIR/README" <<EOF
Syslinux ${SYSLINUX_VERSION} (https://www.syslinux.org/)
Licence: GNU GPL version 2 or later (see COPYING).

usr/bin/syslinux4 in this AppImage is the Linux installer built, unmodified,
from ${TARBALL_NAME} in this directory (SHA-256 ${SYSLINUX_SHA256}),
downloaded from ${SYSLINUX_URL}
It embeds the release's prebuilt boot sector and ldlinux.sys.
Rufix runs it as a separate program for the "Syslinux 4.x" boot selection.
EOF

echo "Bundled Syslinux ${SYSLINUX_VERSION} (syslinux4) into $APPDIR"
