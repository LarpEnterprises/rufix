#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PACKAGING_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
REPO_ROOT="$(cd "$PACKAGING_DIR/.." && pwd)"
# shellcheck source=../lib/common.sh
source "$PACKAGING_DIR/lib/common.sh"

VERSION="$(resolve_rufix_version "$REPO_ROOT" "${1:-}")"
RPM_VERSION="${VERSION//-/\~}"

if ! command -v rpmbuild >/dev/null 2>&1; then
    echo "error: rpmbuild not found (install rpm)" >&2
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

RPM_TOPDIR="$BUILD_TMP/rpmbuild"
mkdir -p "$RPM_TOPDIR"/{BUILD,RPMS,SOURCES,SPECS,SRPMS}

SPEC_FILE="$RPM_TOPDIR/SPECS/rufix.spec"
cat > "$SPEC_FILE" <<EOF
%global debug_package %{nil}
%define _build_id_links none

Name:           rufix
Version:        $RPM_VERSION
Release:        1
Summary:        Bootable Windows USB creator with built-in unattended setup
License:        MIT AND GPL-2.0-or-later AND GPL-3.0-or-later
URL:            https://github.com/LarpEnterprises/rufix
BuildArch:      x86_64
AutoReq:        yes
AutoProv:       no
Requires:       util-linux, dosfstools, e2fsprogs, parted, systemd-udev, polkit
Recommends:     ntfs-3g, exfatprogs, genisoimage, wimlib-utils, p7zip, curl

%description
Rufix is a clean-room Linux Rufus-like bootable Windows USB creator with a
built-in Windows User Experience (WUE) unattended XML studio, shipping both
the rufix CLI and the rufix-gui GPUI desktop application.

%install
install -d %{buildroot}/usr/bin
install -d %{buildroot}/usr/lib/rufix/bin
install -d %{buildroot}/usr/lib/rufix/share
install -d %{buildroot}/usr/share/applications
install -d %{buildroot}/usr/share/doc/rufix

cp -a "$STAGE_DIR/usr/bin/." %{buildroot}/usr/lib/rufix/bin/
cp -a "$STAGE_DIR/usr/share/rufix" %{buildroot}/usr/lib/rufix/share/rufix
ln -s ../lib/rufix/bin/rufix %{buildroot}/usr/bin/rufix
ln -s ../lib/rufix/bin/rufix-gui %{buildroot}/usr/bin/rufix-gui

install -m 0644 "$STAGE_DIR/usr/share/applications/rufix.desktop" %{buildroot}/usr/share/applications/rufix.desktop
cp -a "$STAGE_DIR/usr/share/icons" %{buildroot}/usr/share/icons
install -m 0644 "$REPO_ROOT/README.md" %{buildroot}/usr/share/doc/rufix/README.md

%files
%defattr(-,root,root,-)
/usr/bin/rufix
/usr/bin/rufix-gui
/usr/lib/rufix
/usr/share/applications/rufix.desktop
/usr/share/icons/hicolor/*/apps/rufix.png
%dir /usr/share/doc/rufix
%doc /usr/share/doc/rufix/README.md
EOF

rpmbuild -bb --target x86_64 --define "_topdir $RPM_TOPDIR" "$SPEC_FILE"

BUILT_RPM="$RPM_TOPDIR/RPMS/x86_64/rufix-${RPM_VERSION}-1.x86_64.rpm"
if [ ! -f "$BUILT_RPM" ]; then
    echo "error: expected RPM not found at $BUILT_RPM" >&2
    exit 1
fi

DIST_DIR="$REPO_ROOT/dist"
mkdir -p "$DIST_DIR"
RPM_NAME="rufix-${VERSION}-1.x86_64.rpm"
OUT_RPM="$DIST_DIR/$RPM_NAME"

cp "$BUILT_RPM" "$OUT_RPM"
write_sha256 "$DIST_DIR" "$RPM_NAME"

echo "Built: $OUT_RPM"
cat "$DIST_DIR/${RPM_NAME}.sha256"
