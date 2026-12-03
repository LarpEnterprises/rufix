#!/usr/bin/env bash
# Bundle Syslinux into an AppDir, for BIOS boot of ISOLINUX-based Linux ISOs
# (src/linux_boot.rs).
#
# Only the Linux installer (`syslinux`, which runs on the user's machine) is
# compiled here, from the pinned upstream release. The boot-time files it
# installs (ldlinux.sys, embedded in the installer, the BIOS .c32 modules and
# mbr.bin) run only on the PC being booted; they are taken prebuilt from the
# same signed release, as upstream's own `make installer` target does, because
# building them needs an old nasm/gcc toolchain. Syslinux is GPL-2.0-or-later;
# its licence and the exact source tarball ship next to it.
#
# Usage: build-syslinux.sh <AppDir>
# SYSLINUX_TARBALL=/path/to/syslinux-<ver>.tar.xz skips the download (still
# hash-checked).
set -euo pipefail

SYSLINUX_VERSION="6.03"
SYSLINUX_URL="https://www.kernel.org/pub/linux/utils/boot/syslinux/syslinux-${SYSLINUX_VERSION}.tar.xz"
# Matches kernel.org's signed sha256sums.asc for this release.
SYSLINUX_SHA256="26d3986d2bea109d5dc0e4f8c4822a459276cf021125e8c9f23c3cca5d8c850e"

APPDIR="${1:?usage: build-syslinux.sh <AppDir>}"
TARBALL_NAME="syslinux-${SYSLINUX_VERSION}.tar.xz"

WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

if [ -n "${SYSLINUX_TARBALL:-}" ]; then
    cp "$SYSLINUX_TARBALL" "$WORK/$TARBALL_NAME"
else
    echo "Downloading Syslinux ${SYSLINUX_VERSION}..."
    curl -fsSL --retry 3 -o "$WORK/$TARBALL_NAME" "$SYSLINUX_URL"
fi
echo "${SYSLINUX_SHA256}  $WORK/$TARBALL_NAME" | sha256sum -c --quiet - || {
    echo "error: Syslinux tarball does not match the pinned SHA-256" >&2
    exit 1
}

tar -xJf "$WORK/$TARBALL_NAME" -C "$WORK"
SRC="$WORK/syslinux-${SYSLINUX_VERSION}"
BIOS="$SRC/bios"

# Rebuild the Linux installer from source. Its embedded ldlinux.sys and boot
# sector come from the release's prebuilt bios/core.
rm -f "$BIOS/linux/syslinux" "$BIOS"/linux/*.o "$BIOS"/libinstaller/*.o
# This release predates two toolchain changes: GCC 10's -fno-common default,
# and glibc 2.28 moving major()/minor() to <sys/sysmacros.h> (extlinux, built
# alongside, uses them). Distributions patch both the same way.
make -C "$SRC" --no-print-directory bios installer \
    CC="${CC:-gcc} -fcommon -include sys/sysmacros.h" >"$WORK/build.log" 2>&1 || {
    tail -n 40 "$WORK/build.log" >&2
    echo "error: building the Syslinux installer failed" >&2
    exit 1
}
"$BIOS/linux/syslinux" --version >/dev/null 2>&1 || {
    echo "error: the built syslinux installer does not run" >&2
    exit 1
}

install -Dm0755 "$BIOS/linux/syslinux" "$APPDIR/usr/bin/syslinux"
if command -v strip >/dev/null 2>&1; then
    strip --strip-unneeded "$APPDIR/usr/bin/syslinux" || true
fi

# Boot-time files, flat in one directory like distributions install them.
MODULES="$APPDIR/usr/share/rufix/syslinux"
mkdir -p "$MODULES"
find "$BIOS/com32" -name '*.c32' -exec install -m0644 {} "$MODULES/" \;
install -m0644 "$BIOS/mbr/mbr.bin" "$MODULES/mbr.bin"
for required in ldlinux.c32 libcom32.c32 libutil.c32 menu.c32 vesamenu.c32 mbr.bin; do
    test -f "$MODULES/$required" || {
        echo "error: Syslinux $required missing from the release" >&2
        exit 1
    }
done

NOTICE_DIR="$APPDIR/usr/share/rufix/third-party/syslinux"
install -Dm0644 "$SRC/COPYING" "$NOTICE_DIR/COPYING"
install -Dm0644 "$WORK/$TARBALL_NAME" "$NOTICE_DIR/$TARBALL_NAME"
cat > "$NOTICE_DIR/README" <<EOF
Syslinux ${SYSLINUX_VERSION} (https://www.syslinux.org/)
Licence: GNU GPL version 2 or later (see COPYING).

usr/bin/syslinux in this AppImage was built, unmodified, from
${TARBALL_NAME} in this directory (SHA-256 ${SYSLINUX_SHA256}),
downloaded from ${SYSLINUX_URL}
The boot files in usr/share/rufix/syslinux (ldlinux.c32, the other .c32
modules and mbr.bin) are the prebuilt BIOS files from the same release.
Rufix runs syslinux as a separate program to make Linux ISOs boot on BIOS.
EOF

echo "Bundled Syslinux ${SYSLINUX_VERSION} into $APPDIR"
