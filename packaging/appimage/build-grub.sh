#!/usr/bin/env bash
# Build GRUB for BIOS (i386-pc) from the pinned upstream release and bundle it
# into an AppDir, for BIOS boot of GRUB-based Linux ISOs (src/linux_boot.rs).
#
# Bundled: `grub-install` (runs on the user's machine) and the i386-pc
# platform files it installs (core image parts and modules, which run only on
# the PC being booted). Rufix always passes `--directory` to grub-install, so
# the two always come from the same build. GRUB is GPL-3.0-or-later; its
# licence and the exact source tarball ship next to it.
#
# Usage: build-grub.sh <AppDir>
# GRUB_TARBALL=/path/to/grub-<ver>.tar.xz skips the download (still
# hash-checked).
set -euo pipefail

GRUB_VERSION="2.14"
GRUB_URL="https://ftp.gnu.org/gnu/grub/grub-${GRUB_VERSION}.tar.xz"
# Signature checked against the GNU keyring (Daniel Kiper,
# BE5C23209ACDDACEB20DB0A28C8189F1988C2166) when pinned.
GRUB_SHA256="bc8d3c73535b8838d8c8e2654d73edc4e6ae8c8acdb45d5df5dc9a1547446d43"

APPDIR="${1:?usage: build-grub.sh <AppDir>}"
TARBALL_NAME="grub-${GRUB_VERSION}.tar.xz"

WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

if [ -n "${GRUB_TARBALL:-}" ]; then
    cp "$GRUB_TARBALL" "$WORK/$TARBALL_NAME"
else
    echo "Downloading GRUB ${GRUB_VERSION}..."
    curl -fsSL --retry 3 -o "$WORK/$TARBALL_NAME" "$GRUB_URL"
fi
echo "${GRUB_SHA256}  $WORK/$TARBALL_NAME" | sha256sum -c --quiet - || {
    echo "error: GRUB tarball does not match the pinned SHA-256" >&2
    exit 1
}

tar -xJf "$WORK/$TARBALL_NAME" -C "$WORK"
SRC="$WORK/grub-${GRUB_VERSION}"
STAGE="$WORK/stage"

(
    cd "$SRC"
    # Only what grub-install needs for BIOS: no translations, fonts, themes,
    # device-mapper, ZFS or FUSE, so the binary only needs libc.
    ./configure --prefix=/usr --with-platform=pc --target=i386 \
        --disable-nls --disable-werror --disable-device-mapper --disable-libzfs \
        --disable-liblzma --disable-grub-mkfont --disable-grub-themes \
        --disable-grub-mount --disable-efiemu --disable-cache-stats \
        --disable-boot-time --disable-grub-emu-sdl --disable-grub-emu-pci
    make -j"$(nproc)"
    make install DESTDIR="$STAGE"
) >"$WORK/build.log" 2>&1 || {
    tail -n 60 "$WORK/build.log" >&2
    echo "error: building GRUB failed" >&2
    exit 1
}

GRUB_INSTALL="$(find "$STAGE/usr/sbin" "$STAGE/usr/bin" -name grub-install -type f 2>/dev/null | head -n1)"
PLATFORM="$STAGE/usr/lib/grub/i386-pc"
test -x "$GRUB_INSTALL" || { echo "error: grub-install was not built" >&2; exit 1; }
for required in kernel.img boot.img normal.mod fat.mod part_msdos.mod biosdisk.mod moddep.lst; do
    test -f "$PLATFORM/$required" || { echo "error: GRUB i386-pc $required missing" >&2; exit 1; }
done
"$GRUB_INSTALL" --version >/dev/null

install -Dm0755 "$GRUB_INSTALL" "$APPDIR/usr/bin/grub-install"
if command -v strip >/dev/null 2>&1; then
    strip --strip-unneeded "$APPDIR/usr/bin/grub-install" || true
fi
DEST="$APPDIR/usr/share/rufix/grub/i386-pc"
mkdir -p "$DEST"
cp -a "$PLATFORM/." "$DEST/"

NOTICE_DIR="$APPDIR/usr/share/rufix/third-party/grub"
install -Dm0644 "$SRC/COPYING" "$NOTICE_DIR/COPYING"
install -Dm0644 "$WORK/$TARBALL_NAME" "$NOTICE_DIR/$TARBALL_NAME"
cat > "$NOTICE_DIR/README" <<EOF
GNU GRUB ${GRUB_VERSION} (https://www.gnu.org/software/grub/)
Licence: GNU GPL version 3 or later (see COPYING).

usr/bin/grub-install and usr/share/rufix/grub/i386-pc in this AppImage were
built, unmodified, from ${TARBALL_NAME} in this directory
(SHA-256 ${GRUB_SHA256}), downloaded from ${GRUB_URL}
and configured with --with-platform=pc --target=i386.
Rufix runs grub-install as a separate program to make Linux ISOs boot on BIOS.
EOF

echo "Bundled GRUB ${GRUB_VERSION} (i386-pc) into $APPDIR"
