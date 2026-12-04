#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PACKAGING_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
REPO_ROOT="$(cd "$PACKAGING_DIR/.." && pwd)"
# shellcheck source=../lib/common.sh
source "$PACKAGING_DIR/lib/common.sh"

VERSION="$(resolve_rufix_version "$REPO_ROOT" "${1:-}")"
DEB_VERSION="${VERSION//-/\~}"

if ! command -v dpkg-deb >/dev/null 2>&1; then
    echo "error: dpkg-deb not found (install dpkg)" >&2
    exit 1
fi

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

PKG_ROOT="$BUILD_TMP/pkg"
install -d \
    "$PKG_ROOT/DEBIAN" \
    "$PKG_ROOT/usr/bin" \
    "$PKG_ROOT/usr/lib/rufix/bin" \
    "$PKG_ROOT/usr/lib/rufix/share" \
    "$PKG_ROOT/usr/share/applications" \
    "$PKG_ROOT/usr/share/doc/rufix"

cp -a "$STAGE_DIR/usr/bin/." "$PKG_ROOT/usr/lib/rufix/bin/"
cp -a "$STAGE_DIR/usr/share/rufix" "$PKG_ROOT/usr/lib/rufix/share/rufix"
ln -s "../lib/rufix/bin/rufix" "$PKG_ROOT/usr/bin/rufix"
ln -s "../lib/rufix/bin/rufix-gui" "$PKG_ROOT/usr/bin/rufix-gui"

cp "$STAGE_DIR/usr/share/applications/rufix.desktop" "$PKG_ROOT/usr/share/applications/rufix.desktop"
cp -a "$STAGE_DIR/usr/share/icons" "$PKG_ROOT/usr/share/icons"

cat > "$PKG_ROOT/usr/share/doc/rufix/copyright" <<'EOF'
Format: https://www.debian.org/doc/packaging-manuals/copyright-format/1.0/
Upstream-Name: Rufix
Source: https://github.com/LarpEnterprises/rufix

Files: *
Copyright: LarpEnterprises / Rufix contributors
License: MIT
 Permission is hereby granted, free of charge, to any person obtaining a copy
 of this software and associated documentation files (the "Software"), to deal
 in the Software without restriction, including without limitation the rights
 to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
 copies of the Software, and to permit persons to whom the Software is
 furnished to do so, subject to the following conditions:
 .
 The above copyright notice and this permission notice shall be included in all
 copies or substantial portions of the Software.
 .
 THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
 IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
 FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
 AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
 LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
 OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
 SOFTWARE.

Files: usr/lib/rufix/bin/ms-sys usr/lib/rufix/bin/syslinux* usr/lib/rufix/bin/grub-install usr/lib/rufix/share/rufix/*
License: GPL-2+ and GPL-3+
 Bundled standalone BIOS boot utilities (ms-sys, Syslinux 4/6, GRUB 2).
 Complete corresponding source archives and license texts are included under
 /usr/lib/rufix/share/rufix/third-party/.
EOF

SHLIB_DEPS=""
if command -v dpkg-shlibdeps >/dev/null 2>&1; then
    SHLIBS_WORK="$BUILD_TMP/shlibs"
    mkdir -p "$SHLIBS_WORK/debian"
    cat > "$SHLIBS_WORK/debian/control" <<'EOF'
Source: rufix
Section: utils
Priority: optional
Maintainer: LarpEnterprises <https://github.com/LarpEnterprises/rufix>

Package: rufix
Architecture: amd64
EOF
    SHLIB_OUT="$(cd "$SHLIBS_WORK" && dpkg-shlibdeps -O "$PKG_ROOT"/usr/lib/rufix/bin/*)"
    SHLIB_DEPS="${SHLIB_OUT#shlibs:Depends=}"
fi

RUNTIME_DEPS="util-linux, dosfstools, e2fsprogs, parted, udev, policykit-1 | pkexec, p7zip-full | 7zip"
if [ -n "$SHLIB_DEPS" ]; then
    DEPENDS="$SHLIB_DEPS, $RUNTIME_DEPS"
else
    DEPENDS="libc6, libxkbcommon0, libwayland-client0, libxcb1, libfontconfig1, libfreetype6, libssl3, libzstd1, libasound2, libglib2.0-0, $RUNTIME_DEPS"
fi

INSTALLED_SIZE="$(du -sk "$PKG_ROOT" | awk '{print $1}')"

cat > "$PKG_ROOT/DEBIAN/control" <<EOF
Package: rufix
Version: $DEB_VERSION
Section: utils
Priority: optional
Architecture: amd64
Installed-Size: $INSTALLED_SIZE
Maintainer: LarpEnterprises <https://github.com/LarpEnterprises/rufix>
Homepage: https://github.com/LarpEnterprises/rufix
Depends: $DEPENDS
Recommends: libvulkan1, ntfs-3g, exfatprogs, genisoimage, wimtools, curl
Description: Bootable Windows USB creator with built-in unattended setup
 Rufix is a clean-room Linux Rufus-like bootable Windows USB creator with a
 built-in Windows User Experience (WUE) unattended XML studio, shipping both
 the rufix CLI and the rufix-gui GPUI desktop application.
EOF
chmod 0644 "$PKG_ROOT/DEBIAN/control" "$PKG_ROOT/usr/share/doc/rufix/copyright"

DIST_DIR="$REPO_ROOT/dist"
mkdir -p "$DIST_DIR"
DEB_NAME="rufix_${VERSION}_amd64.deb"
OUT_DEB="$DIST_DIR/$DEB_NAME"

dpkg-deb --build --root-owner-group "$PKG_ROOT" "$OUT_DEB"
write_sha256 "$DIST_DIR" "$DEB_NAME"

echo "Built: $OUT_DEB"
cat "$DIST_DIR/${DEB_NAME}.sha256"
