#!/usr/bin/env bash
# Build the pinned ms-sys release from source and install it into an AppDir.
#
# ms-sys writes the Windows MBR and partition boot records Rufix uses for
# legacy BIOS boot (src/bios_boot.rs). Debian, Ubuntu and Fedora don't
# package it, so the AppImage carries its own copy. ms-sys is GPL-2.0-or-later
# and runs as a separate program; the AppImage ships its licence and the exact
# source tarball it was built from next to it.
#
# Usage: build-ms-sys.sh <AppDir>
# MS_SYS_TARBALL=/path/to/ms-sys-<ver>.tar.gz skips the download (still
# hash-checked).
set -euo pipefail

MS_SYS_VERSION="2.8.0"
MS_SYS_URL="https://downloads.sourceforge.net/project/ms-sys/ms-sys%20stable/${MS_SYS_VERSION}/ms-sys-${MS_SYS_VERSION}.tar.gz"
# Matches the AUR package's BLAKE2b checksum for the same tarball.
MS_SYS_SHA256="a902ee3ebd0cb7038ed077e3aa8a8c8335a6c472f5056d7e08af33d7e783f157"

APPDIR="${1:?usage: build-ms-sys.sh <AppDir>}"
TARBALL_NAME="ms-sys-${MS_SYS_VERSION}.tar.gz"

WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

if [ -n "${MS_SYS_TARBALL:-}" ]; then
    cp "$MS_SYS_TARBALL" "$WORK/$TARBALL_NAME"
else
    echo "Downloading ms-sys ${MS_SYS_VERSION}..."
    curl -fsSL --retry 3 -o "$WORK/$TARBALL_NAME" "$MS_SYS_URL"
fi
echo "${MS_SYS_SHA256}  $WORK/$TARBALL_NAME" | sha256sum -c --quiet - || {
    echo "error: ms-sys tarball does not match the pinned SHA-256" >&2
    exit 1
}

tar -xzf "$WORK/$TARBALL_NAME" -C "$WORK"
SRC="$WORK/ms-sys-${MS_SYS_VERSION}"
# Only the program: translations need msgfmt and aren't used by Rufix.
make -C "$SRC" --no-print-directory -j"$(nproc)" build/bin/ms-sys >/dev/null
"$SRC/build/bin/ms-sys" --version >/dev/null

install -Dm0755 "$SRC/build/bin/ms-sys" "$APPDIR/usr/bin/ms-sys"
if command -v strip >/dev/null 2>&1; then
    strip --strip-unneeded "$APPDIR/usr/bin/ms-sys" || true
fi

NOTICE_DIR="$APPDIR/usr/share/rufix/third-party/ms-sys"
install -Dm0644 "$SRC/COPYING" "$NOTICE_DIR/COPYING"
install -Dm0644 "$WORK/$TARBALL_NAME" "$NOTICE_DIR/$TARBALL_NAME"
cat > "$NOTICE_DIR/README" <<EOF
ms-sys ${MS_SYS_VERSION} (https://ms-sys.sourceforge.net/)
Licence: GNU GPL version 2 or later (see COPYING).

usr/bin/ms-sys in this AppImage was built, unmodified, from
${TARBALL_NAME} in this directory (SHA-256 ${MS_SYS_SHA256}),
downloaded from ${MS_SYS_URL}
Rufix runs it as a separate program to write BIOS boot records.
EOF

echo "Bundled ms-sys ${MS_SYS_VERSION} into $APPDIR"
