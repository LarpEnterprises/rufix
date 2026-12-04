#!/bin/sh
set -eu

# Rufix user-local installer.
#
# Written in POSIX sh so the same file runs under sh, dash, bash and zsh.
# Two modes, selected automatically:
#   source   - the script sits in a repository checkout (scripts/install.sh), or
#              no published GitHub Release exists yet (downloads the GitHub
#              source tarball): build the workspace with cargo and install.
#   appimage - the script is piped into a shell (curl ... | bash) or no
#              checkout is around and a release is published (or --version is
#              given): download the prebuilt release AppImage, verify its
#              checksum, extract it and install stable wrappers.
#
# The script never writes outside the install prefix (default: ~/.local) and
# refuses to run as root.

# When the script is piped into a shell, $0 is the shell name (bash, zsh, sh)
# because the shebang is not used. Only treat $0 as a script path otherwise.
SCRIPT_DIR=""
case "${0##*/}" in
    sh|dash|ash|bash|zsh|ksh|mksh|posh|yash) ;;
    *)
        if [ -n "${0:-}" ] && [ -f "$0" ]; then
            SCRIPT_DIR=$(cd "$(dirname "$0")" && pwd)
        fi
        ;;
esac

# The script may live in <repo>/scripts or directly in <repo>.
REPO_ROOT=""
if [ -n "$SCRIPT_DIR" ]; then
    for candidate in "$SCRIPT_DIR" "$SCRIPT_DIR/.."; do
        if [ -f "$candidate/Cargo.toml" ] && [ -f "$candidate/src/main.rs" ]; then
            REPO_ROOT=$(cd "$candidate" && pwd)
            break
        fi
    done
fi

REPO_SLUG="${RUFIX_REPO:-LarpEnterprises/rufix}"
RELEASE_BASE_URL="${RUFIX_RELEASE_BASE_URL:-https://github.com/$REPO_SLUG/releases}"
SOURCE_REF="${RUFIX_SOURCE_REF:-main}"
SOURCE_TARBALL_URL="${RUFIX_SOURCE_TARBALL_URL:-https://github.com/$REPO_SLUG/archive/refs/heads/$SOURCE_REF.tar.gz}"

PREFIX="${PREFIX:-$HOME/.local}"
BIN_DIR="$PREFIX/bin"
LIB_DIR="$PREFIX/lib/rufix"
DATA_HOME="${XDG_DATA_HOME:-$HOME/.local/share}"
APP_DIR="$DATA_HOME/applications"
ICON_ROOT_DIR="$DATA_HOME/icons/hicolor"
LEGACY_ICON_FILE="$ICON_ROOT_DIR/scalable/apps/rufix.svg"

MODE="${RUFIX_INSTALL_MODE:-auto}"
VERSION="${RUFIX_VERSION:-}"
RESOLVED_VERSION=""
SOURCE_FALLBACK=0
SKIP_DEPS=0
INSTALL_DESKTOP=1
SKIP_CHECKSUM=0
UNINSTALL=0
WORKDIR=""
INSTALLED=""

WRAPPER_MARKER="# rufix-installer: managed wrapper - do not edit"
GUI_RUNTIME_HINT="libxkbcommon0, libwayland-client0, libxcb1, libfontconfig1, libfreetype6, libssl3, libzstd1, libasound2, libglib2.0-0, libvulkan1"

usage() {
    cat <<'EOF'
Usage: ./scripts/install.sh [OPTIONS]
       curl -fsSL <installer-url> | bash -s -- [OPTIONS]
       curl -fsSL <installer-url> | zsh -s -- [OPTIONS]

Install Rufix for the current user. When run from a repository checkout the
workspace is built from source. When piped into a shell, the prebuilt release
AppImage is downloaded, verified and extracted if a release is published;
otherwise the GitHub main source archive is downloaded and built with cargo.

The script only needs a POSIX sh and runs under sh, dash, bash and zsh.

Mode `appimage` installs:
  PREFIX/bin/rufix, PREFIX/bin/rufix-gui      stable wrappers
  PREFIX/lib/rufix/Rufix-<version>/           extracted AppDir
  PREFIX/lib/rufix/current -> Rufix-<version> active version

Mode `source` builds `rufix` and `rufix-gui` and installs them into PREFIX/bin.
The desktop entry and icon are installed unless --no-desktop is given. No sudo
and no writes outside the install prefix are required.

Options:
  --version VERSION   Release to install, e.g. 0.2.0 (default: latest release)
  --prefix DIR        Install prefix (default: ~/.local)
  --mode MODE         auto, appimage or source (default: auto)
  --no-desktop        Do not install the .desktop entry or the application icon
  --skip-deps         Skip dependency checks
  --skip-checksum     Do not verify the AppImage SHA-256 checksum (insecure)
  --uninstall         Remove a previous user-local installation
  -h, --help          Show this help and exit

Environment:
  PREFIX                    Install prefix (default: ~/.local)
  XDG_DATA_HOME             Data directory for desktop entry and icon
  RUFIX_VERSION             Release to install (same as --version)
  RUFIX_INSTALL_MODE        auto, appimage or source (same as --mode)
  RUFIX_REPO                GitHub repository slug (default: LarpEnterprises/rufix)
  RUFIX_RELEASE_BASE_URL    Base URL of the release downloads
                            (default: https://github.com/<repo>/releases)
  RUFIX_SOURCE_REF          Branch to build when installing from GitHub source
                            (default: main)
  RUFIX_SOURCE_TARBALL_URL  Override URL of the source .tar.gz archive

Examples:
  curl -fsSL https://raw.githubusercontent.com/LarpEnterprises/rufix/main/scripts/install.sh | bash
  curl -fsSL https://raw.githubusercontent.com/LarpEnterprises/rufix/main/scripts/install.sh | zsh
  curl -fsSL https://raw.githubusercontent.com/LarpEnterprises/rufix/main/scripts/install.sh \
      | bash -s -- --version 0.2.0
  curl -fsSL https://raw.githubusercontent.com/LarpEnterprises/rufix/main/scripts/install.sh \
      | bash -s -- --uninstall
  ./scripts/install.sh
  PREFIX="$HOME/.local" ./scripts/install.sh --no-desktop
EOF
}

# --- Argument parsing -------------------------------------------------------

require_value() {
    if [ $# -lt 2 ]; then
        printf 'error: %s requires a value\n' "$1" >&2
        printf "Try './scripts/install.sh --help' for usage.\n" >&2
        exit 2
    fi
}

while [ $# -gt 0 ]; do
    case "$1" in
        --skip-deps) SKIP_DEPS=1 ;;
        --no-desktop) INSTALL_DESKTOP=0 ;;
        --skip-checksum) SKIP_CHECKSUM=1 ;;
        --uninstall) UNINSTALL=1 ;;
        --version)
            require_value "$@"
            VERSION="$2"
            shift
            ;;
        --version=*) VERSION="${1#*=}" ;;
        --prefix)
            require_value "$@"
            PREFIX="$2"
            shift
            ;;
        --prefix=*) PREFIX="${1#*=}" ;;
        --mode)
            require_value "$@"
            MODE="$2"
            shift
            ;;
        --mode=*) MODE="${1#*=}" ;;
        -h|--help) usage; exit 0 ;;
        *)
            printf 'error: unknown option: %s\n' "$1" >&2
            printf "Try './scripts/install.sh --help' for usage.\n" >&2
            exit 2
            ;;
    esac
    shift
done

# Keep wrapper and desktop Exec paths absolute even for relative --prefix values.
case "$PREFIX" in
    /*) ;;
    *) PREFIX="$PWD/$PREFIX" ;;
esac
BIN_DIR="$PREFIX/bin"
LIB_DIR="$PREFIX/lib/rufix"

# --- Helpers ----------------------------------------------------------------

append_line() {
    if [ -n "$1" ]; then
        printf '%s\n%s\n' "$1" "$2"
    else
        printf '%s\n' "$2"
    fi
}

add_installed() {
    INSTALLED=$(append_line "$INSTALLED" "$1")
}

cmd_hint() {
    case "$1" in
        cargo)
            if command -v cargo >/dev/null 2>&1 && command -v rustup >/dev/null 2>&1; then
                printf '%s\n' "rustup default stable (rustup is installed with no default toolchain)"
            else
                printf '%s\n' 'rustup / rust (cargo)'
            fi
            ;;
        rustc)
            if command -v rustc >/dev/null 2>&1 && command -v rustup >/dev/null 2>&1; then
                printf '%s\n' "rustup default stable (rustup is installed with no default toolchain)"
            else
                printf '%s\n' 'rustup / rust (rustc)'
            fi
            ;;
        pkg-config) printf '%s\n' 'pkg-config' ;;
        7z) printf '%s\n' 'p7zip-full (Fedora: p7zip)' ;;
        lsblk) printf '%s\n' 'util-linux' ;;
        sfdisk) printf '%s\n' 'util-linux' ;;
        wipefs) printf '%s\n' 'util-linux' ;;
        partprobe) printf '%s\n' 'parted' ;;
        udevadm) printf '%s\n' 'systemd / udev' ;;
        pkexec) printf '%s\n' 'polkit (polkitd, Fedora: polkit)' ;;
        mkfs.fat) printf '%s\n' 'dosfstools' ;;
        mkfs.ntfs) printf '%s\n' 'ntfs-3g' ;;
        fsck.fat) printf '%s\n' 'dosfstools' ;;
        ntfsfix) printf '%s\n' 'ntfs-3g' ;;
        mkfs.exfat) printf '%s\n' 'exfatprogs (or exfat-utils)' ;;
        fsck.exfat) printf '%s\n' 'exfatprogs (or exfat-utils)' ;;
        mkfs.ext4) printf '%s\n' 'e2fsprogs' ;;
        e2fsck) printf '%s\n' 'e2fsprogs' ;;
        badblocks) printf '%s\n' 'e2fsprogs' ;;
        *) printf '%s\n' 'unknown' ;;
    esac
}

pkg_hint() {
    case "$1" in
        xkbcommon) printf '%s\n' 'libxkbcommon-dev (Fedora: libxkbcommon-devel)' ;;
        wayland-client) printf '%s\n' 'libwayland-dev (Fedora: wayland-devel)' ;;
        xcb) printf '%s\n' 'libxcb1-dev (Fedora: libxcb-devel)' ;;
        fontconfig) printf '%s\n' 'libfontconfig1-dev (Fedora: fontconfig-devel)' ;;
        freetype2) printf '%s\n' 'libfreetype6-dev (Fedora: freetype-devel)' ;;
        openssl) printf '%s\n' 'libssl-dev (Fedora: openssl-devel)' ;;
        libzstd) printf '%s\n' 'libzstd-dev (Fedora: libzstd-devel)' ;;
        alsa) printf '%s\n' 'libasound2-dev (Fedora: alsa-lib-devel)' ;;
        glib-2.0) printf '%s\n' 'libglib2.0-dev (Fedora: glib2-devel)' ;;
        *) printf '%s\n' 'unknown' ;;
    esac
}

print_missing_commands() {
    [ -n "$1" ] || return 0
    printf '%s\n' "$1" | while IFS= read -r cmd; do
        [ -n "$cmd" ] || continue
        printf '  - %s  (install: %s)\n' "$cmd" "$(cmd_hint "$cmd")" >&2
    done
}

is_version() {
    printf '%s\n' "$1" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?$'
}

# --- Mode detection ---------------------------------------------------------

detect_mode() {
    case "$MODE" in
        auto)
            if [ -n "$REPO_ROOT" ]; then
                MODE=source
            elif [ -n "$VERSION" ]; then
                MODE=appimage
            else
                RESOLVED_VERSION=$(resolve_latest_version || true)
                if [ -n "$RESOLVED_VERSION" ]; then
                    MODE=appimage
                else
                    SOURCE_FALLBACK=1
                    MODE=source
                fi
            fi
            ;;
        source|appimage) ;;
        *)
            printf 'error: unknown mode: %s (expected auto, appimage or source)\n' "$MODE" >&2
            exit 2
            ;;
    esac
}

if [ "$(id -u)" -eq 0 ]; then
    cat >&2 <<'EOF'
error: do not run this installer as root.

Rufix installs into the current user's home directory (default: ~/.local),
so root is neither needed nor wanted. Run it as your normal user instead.
EOF
    exit 1
fi

# --- Cleanup ----------------------------------------------------------------

cleanup() {
    if [ -n "$WORKDIR" ] && [ -d "$WORKDIR" ]; then
        rm -rf "$WORKDIR"
    fi
}
trap cleanup EXIT

# --- Dependency checks ------------------------------------------------------

check_runtime_tools() {
    local missing_runtime="" cmd
    for cmd in 7z lsblk sfdisk wipefs partprobe udevadm pkexec \
        mkfs.fat mkfs.ntfs mkfs.exfat mkfs.ext4 \
        fsck.fat ntfsfix fsck.exfat e2fsck badblocks; do
        command -v "$cmd" >/dev/null 2>&1 || missing_runtime=$(append_line "$missing_runtime" "$cmd")
    done

    if [ -n "$missing_runtime" ]; then
        printf 'warning: missing runtime filesystem tool(s) — needed only when writing/verifying drives:\n' >&2
        print_missing_commands "$missing_runtime"
    fi
}

check_build_deps() {
    local missing_build="" missing_pkgs="" cmd module

    for cmd in cargo rustc pkg-config; do
        if ! command -v "$cmd" >/dev/null 2>&1; then
            missing_build=$(append_line "$missing_build" "$cmd")
        elif [ "$cmd" = "cargo" ] || [ "$cmd" = "rustc" ]; then
            "$cmd" --version >/dev/null 2>&1 || missing_build=$(append_line "$missing_build" "$cmd")
        fi
    done

    if command -v pkg-config >/dev/null 2>&1; then
        for module in xkbcommon wayland-client xcb fontconfig freetype2 openssl libzstd alsa glib-2.0; do
            pkg-config --exists "$module" 2>/dev/null || missing_pkgs=$(append_line "$missing_pkgs" "$module")
        done
    else
        for module in xkbcommon wayland-client xcb fontconfig freetype2 openssl libzstd alsa glib-2.0; do
            missing_pkgs=$(append_line "$missing_pkgs" "$module")
        done
    fi

    if [ -z "$missing_build" ] && [ -z "$missing_pkgs" ]; then
        printf 'Dependencies: build requirements present.\n'
        check_runtime_tools
        return 0
    fi

    printf '\n' >&2
    printf 'error: missing build requirements:\n' >&2
    print_missing_commands "$missing_build"
    if [ -n "$missing_pkgs" ]; then
        printf '%s\n' "$missing_pkgs" | while IFS= read -r module; do
            [ -n "$module" ] || continue
            printf '  - pkg-config: %s  (install: %s)\n' "$module" "$(pkg_hint "$module")" >&2
        done
    fi
    printf '\n' >&2
    printf 'Install the packages above (or rerun with --skip-deps to bypass these checks).\n' >&2
    return 1
}

check_appimage_deps() {
    local gui_bin="$1"
    local missing_libs="" soname

    check_runtime_tools

    if [ -x "$gui_bin" ] && command -v ldd >/dev/null 2>&1; then
        missing_libs=$(ldd "$gui_bin" 2>/dev/null | awk '/not found/ { print $1 }' || true)
        if [ -n "$missing_libs" ]; then
            printf 'warning: rufix-gui is missing shared libraries on this system (the CLI still works):\n' >&2
            printf '%s\n' "$missing_libs" | while IFS= read -r soname; do
                [ -n "$soname" ] || continue
                printf '  - %s\n' "$soname" >&2
            done
            printf '  typical packages: %s\n' "$GUI_RUNTIME_HINT" >&2
        fi
    fi

    return 0
}

# --- Shared install helpers -------------------------------------------------

sha256_of() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | awk '{ print $1; exit }'
    elif command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$1" | awk '{ print $1; exit }'
    else
        printf 'error: neither sha256sum nor shasum found; rerun with --skip-checksum to bypass.\n' >&2
        return 1
    fi
}

normalize_version() {
    local value
    value=${1#v}
    if ! is_version "$value"; then
        printf "error: invalid version '%s' (expected MAJOR.MINOR.PATCH[-PRERELEASE])\n" "$1" >&2
        exit 2
    fi
    printf '%s\n' "$value"
}

workspace_version() {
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

write_wrappers() {
    local runprefix="$1"

    install -d "$BIN_DIR"

    cat > "$BIN_DIR/rufix" <<EOF
#!/bin/sh
$WRAPPER_MARKER
exec "$runprefix" --cli "\$@"
EOF

    cat > "$BIN_DIR/rufix-gui" <<EOF
#!/bin/sh
$WRAPPER_MARKER
exec "$runprefix" "\$@"
EOF

    chmod 0755 "$BIN_DIR/rufix" "$BIN_DIR/rufix-gui"
}

install_desktop_entry() {
    local desktop_src="$1" icon_root="$2" exec_path size src target installed_any=0

    if [ ! -f "$desktop_src" ]; then
        printf 'warning: desktop entry not found at %s; skipping desktop integration.\n' "$desktop_src" >&2
        return 0
    fi

    install -d "$APP_DIR"
    # Use an absolute Exec path: rofi/launchers may inherit a PATH that does
    # not contain ~/.local/bin even when the interactive shell does.
    exec_path=$(printf '%s\n' "$BIN_DIR/rufix-gui" | sed -e 's/[\\&|]/\\&/g')
    sed -e "s|^Exec=.*|Exec=$exec_path|" "$desktop_src" > "$APP_DIR/rufix.desktop"
    chmod 0644 "$APP_DIR/rufix.desktop"
    add_installed "$APP_DIR/rufix.desktop"

    # Icons are shipped as PNGs at the standard hicolor sizes. Source builds
    # keep them in packaging/appimage/icons/, an extracted AppImage in
    # usr/share/icons/hicolor/<size>x<size>/apps/.
    for size in 512 256 128 64 48 32; do
        src="$icon_root/rufix-$size.png"
        if [ ! -f "$src" ]; then
            src="$icon_root/${size}x${size}/apps/rufix.png"
        fi
        if [ ! -f "$src" ]; then
            continue
        fi
        target="$ICON_ROOT_DIR/${size}x${size}/apps"
        install -d "$target"
        install -m 644 "$src" "$target/rufix.png"
        add_installed "$target/rufix.png"
        installed_any=1
    done

    if [ "$installed_any" -eq 0 ]; then
        printf 'warning: no application icons found under %s; skipping icon install.\n' "$icon_root" >&2
    fi

    # Drop the SVG icon older versions installed; it would win over the PNGs.
    rm -f "$LEGACY_ICON_FILE"
    if command -v gtk-update-icon-cache >/dev/null 2>&1; then
        gtk-update-icon-cache -f -t "$ICON_ROOT_DIR" >/dev/null 2>&1 || true
    fi

    if command -v desktop-file-validate >/dev/null 2>&1; then
        desktop-file-validate "$APP_DIR/rufix.desktop" || true
    fi
    if command -v update-desktop-database >/dev/null 2>&1; then
        update-desktop-database "$APP_DIR" >/dev/null 2>&1 || true
    fi
}

# --- Source mode ------------------------------------------------------------

fetch_source_tarball() {
    local tarball unpack_dir candidate found=""

    if ! command -v curl >/dev/null 2>&1; then
        printf 'error: curl is required to download the source archive.\n' >&2
        exit 1
    fi
    if ! command -v tar >/dev/null 2>&1; then
        printf 'error: tar is required to extract the source archive.\n' >&2
        exit 1
    fi

    WORKDIR=$(mktemp -d)
    tarball="$WORKDIR/source.tar.gz"
    unpack_dir="$WORKDIR/src"
    mkdir -p "$unpack_dir"

    printf 'Downloading source archive from %s ...\n' "$SOURCE_TARBALL_URL"
    if ! download_asset "$SOURCE_TARBALL_URL" "$tarball"; then
        printf 'error: failed to download source archive from %s\n' "$SOURCE_TARBALL_URL" >&2
        exit 1
    fi

    if ! tar -xzf "$tarball" -C "$unpack_dir"; then
        printf 'error: failed to extract source archive %s\n' "$tarball" >&2
        exit 1
    fi

    for candidate in "$unpack_dir" "$unpack_dir"/*; do
        if [ -f "$candidate/Cargo.toml" ] && [ -f "$candidate/src/main.rs" ]; then
            found="$candidate"
            break
        fi
    done

    if [ -z "$found" ]; then
        printf 'error: extracted archive from %s does not look like a Rufix source tree.\n' "$SOURCE_TARBALL_URL" >&2
        exit 1
    fi

    REPO_ROOT="$found"
}

install_from_source() {
    local version bin

    if [ -n "$REPO_ROOT" ]; then
        printf 'Mode: source (building from %s)\n' "$REPO_ROOT"
    elif [ "$SOURCE_FALLBACK" -eq 1 ]; then
        printf 'Mode: source (no published release found; building from %s)\n' "$SOURCE_REF"
    else
        printf 'Mode: source (building from %s)\n' "$SOURCE_REF"
    fi

    if [ "$SKIP_DEPS" -eq 1 ]; then
        printf 'Dependencies: checks skipped (--skip-deps).\n'
    else
        check_build_deps || exit 1
    fi

    if [ -z "$REPO_ROOT" ]; then
        fetch_source_tarball
    fi

    printf 'Building release binaries in %s ...\n' "$REPO_ROOT"
    (
        cd "$REPO_ROOT"
        cargo build --release --workspace
    )

    for bin in rufix rufix-gui; do
        if [ ! -x "$REPO_ROOT/target/release/$bin" ]; then
            printf 'error: expected build artifact not found: target/release/%s\n' "$bin" >&2
            exit 1
        fi
    done

    install -d "$BIN_DIR"
    install -m 755 "$REPO_ROOT/target/release/rufix" "$BIN_DIR/rufix"
    install -m 755 "$REPO_ROOT/target/release/rufix-gui" "$BIN_DIR/rufix-gui"

    add_installed "$BIN_DIR/rufix"
    add_installed "$BIN_DIR/rufix-gui"

    if [ "$INSTALL_DESKTOP" -eq 1 ]; then
        install_desktop_entry \
            "$REPO_ROOT/packaging/appimage/rufix.desktop" \
            "$REPO_ROOT/packaging/appimage/icons"
    fi

    version=$(workspace_version || true)
    printf '\nInstalled:\n'
    printf '%s\n' "$INSTALLED" | while IFS= read -r installed_path; do
        [ -n "$installed_path" ] || continue
        printf '  %s\n' "$installed_path"
    done
    if [ -n "$version" ]; then
        printf '\nVersion: %s (built from source)\n' "$version"
    fi
}

# --- AppImage mode ----------------------------------------------------------

resolve_latest_version() {
    local latest_url="$RELEASE_BASE_URL/latest" effective tag

    case "$latest_url" in
        https://*)
            effective=$(curl --proto '=https' -fsSL -o /dev/null \
                -w '%{url_effective}' "$latest_url" 2>/dev/null || true)
            ;;
        *)
            effective=$(curl -fsSL -o /dev/null \
                -w '%{url_effective}' "$latest_url" 2>/dev/null || true)
            ;;
    esac
    effective=${effective%/}
    tag=${effective##*/}

    is_version "${tag#v}" || return 1
    printf '%s\n' "${tag#v}"
}

download_asset() {
    case "$1" in
        https://*)
            curl --proto '=https' -fsSL --retry 3 --connect-timeout 15 -o "$2" "$1"
            ;;
        *)
            curl -fsSL --retry 3 --connect-timeout 15 -o "$2" "$1"
            ;;
    esac
}

install_from_appimage() {
    local version tag asset base expected actual version_dir
    local desktop_src

    printf 'Mode: appimage (prebuilt release)\n'

    if ! command -v curl >/dev/null 2>&1; then
        printf 'error: curl is required to download the AppImage.\n' >&2
        exit 1
    fi

    if [ -n "$VERSION" ]; then
        version=$(normalize_version "$VERSION")
    elif [ -n "$RESOLVED_VERSION" ]; then
        version="$RESOLVED_VERSION"
    else
        version=$(resolve_latest_version || true)
        if [ -z "$version" ]; then
            cat >&2 <<'EOF'
error: could not determine the latest Rufix release.

Either no release has been published yet, or the release server could not be
reached. Pass a version explicitly, for example:

    curl -fsSL <installer-url> | bash -s -- --version 0.2.0

Or omit --mode appimage (or pass --mode source) to build from the main branch.
EOF
            exit 1
        fi
    fi

    tag="v$version"
    asset="Rufix-$version-x86_64.AppImage"
    base="$RELEASE_BASE_URL/download/$tag"

    WORKDIR=$(mktemp -d)
    printf 'Downloading %s from %s ...\n' "$asset" "$base"
    if ! download_asset "$base/$asset" "$WORKDIR/$asset"; then
        printf 'error: failed to download %s\n' "$base/$asset" >&2
        printf 'Check that release %s exists and ships %s.\n' "$tag" "$asset" >&2
        exit 1
    fi

    if [ "$SKIP_CHECKSUM" -eq 1 ]; then
        printf 'warning: skipping SHA-256 verification (--skip-checksum).\n' >&2
    else
        if ! download_asset "$base/$asset.sha256" "$WORKDIR/$asset.sha256"; then
            printf 'error: failed to download checksum %s\n' "$base/$asset.sha256" >&2
            printf 'Rerun with --skip-checksum only if you trust the download.\n' >&2
            exit 1
        fi
        expected=$(awk 'NR == 1 { print $1 }' "$WORKDIR/$asset.sha256")
        actual=$(sha256_of "$WORKDIR/$asset")
        if [ -z "$expected" ] || [ "$expected" != "$actual" ]; then
            printf 'error: SHA-256 mismatch for %s\n' "$asset" >&2
            printf '  expected: %s\n' "${expected:-<empty>}" >&2
            printf '  actual:   %s\n' "$actual" >&2
            exit 1
        fi
        printf 'Checksum: OK (%s)\n' "$actual"
    fi

    chmod 0755 "$WORKDIR/$asset"
    (
        cd "$WORKDIR"
        "./$asset" --appimage-extract >/dev/null
    )

    if [ ! -x "$WORKDIR/squashfs-root/AppRun" ] \
        || [ ! -x "$WORKDIR/squashfs-root/usr/bin/rufix" ] \
        || [ ! -x "$WORKDIR/squashfs-root/usr/bin/rufix-gui" ]; then
        printf 'error: extracted AppImage does not look like a Rufix build (missing AppRun or binaries).\n' >&2
        exit 1
    fi

    if [ "$SKIP_DEPS" -eq 1 ]; then
        printf 'Dependencies: checks skipped (--skip-deps).\n'
    else
        check_appimage_deps "$WORKDIR/squashfs-root/usr/bin/rufix-gui" || exit 1
    fi

    version_dir="$LIB_DIR/Rufix-$version"
    install -d "$LIB_DIR"
    rm -rf "$LIB_DIR/.staging"
    mv "$WORKDIR/squashfs-root" "$LIB_DIR/.staging"
    rm -rf "$version_dir"
    mv "$LIB_DIR/.staging" "$version_dir"

    if [ -d "$LIB_DIR/current" ] && [ ! -L "$LIB_DIR/current" ]; then
        rm -rf "$LIB_DIR/current"
    fi
    ln -sfn "Rufix-$version" "$LIB_DIR/current"

    # Drop older extracted versions once the switch is complete.
    find "$LIB_DIR" -mindepth 1 -maxdepth 1 -type d -name 'Rufix-*' \
        ! -name "Rufix-$version" -exec rm -rf {} + 2>/dev/null || true

    write_wrappers "$LIB_DIR/current/AppRun"

    add_installed "$BIN_DIR/rufix"
    add_installed "$BIN_DIR/rufix-gui"
    add_installed "$LIB_DIR/current"

    if [ "$INSTALL_DESKTOP" -eq 1 ]; then
        desktop_src="$version_dir/usr/share/applications/rufix.desktop"
        [ -f "$desktop_src" ] || desktop_src="$version_dir/rufix.desktop"
        install_desktop_entry "$desktop_src" "$version_dir/usr/share/icons/hicolor"
    fi

    printf '\nInstalled:\n'
    printf '%s\n' "$INSTALLED" | while IFS= read -r installed_path; do
        [ -n "$installed_path" ] || continue
        printf '  %s\n' "$installed_path"
    done
    printf '\nVersion: %s (prebuilt AppImage)\n' "$version"
}

# --- Uninstall --------------------------------------------------------------

is_managed_path() {
    # AppImage mode installs wrappers carrying the marker line.
    if [ -f "$1" ] && grep -qF "$WRAPPER_MARKER" "$1" 2>/dev/null; then
        return 0
    fi

    # Source mode installs the ELF binaries directly.
    if [ -f "$1" ] && [ ! -L "$1" ]; then
        if [ "$(head -c 4 "$1" 2>/dev/null | od -An -tx1 | tr -d ' \n')" = "7f454c46" ]; then
            return 0
        fi
    fi

    return 1
}

remove_managed_path() {
    if is_managed_path "$1"; then
        rm -f "$1"
        printf 'removed: %s\n' "$1"
    elif [ -e "$1" ]; then
        printf 'skipped (not managed by rufix-installer): %s\n' "$1" >&2
    fi
}

uninstall_rufix() {
    local size icon_file
    printf 'Uninstalling Rufix from %s ...\n' "$PREFIX"

    remove_managed_path "$BIN_DIR/rufix"
    remove_managed_path "$BIN_DIR/rufix-gui"

    if [ -d "$LIB_DIR" ]; then
        rm -rf "$LIB_DIR"
        printf 'removed: %s\n' "$LIB_DIR"
    fi

    if [ -f "$APP_DIR/rufix.desktop" ]; then
        rm -f "$APP_DIR/rufix.desktop"
        printf 'removed: %s\n' "$APP_DIR/rufix.desktop"
    fi

    for size in 512 256 128 64 48 32; do
        icon_file="$ICON_ROOT_DIR/${size}x${size}/apps/rufix.png"
        if [ -f "$icon_file" ]; then
            rm -f "$icon_file"
            printf 'removed: %s\n' "$icon_file"
        fi
    done
    if [ -f "$LEGACY_ICON_FILE" ]; then
        rm -f "$LEGACY_ICON_FILE"
        printf 'removed: %s\n' "$LEGACY_ICON_FILE"
    fi
    if command -v gtk-update-icon-cache >/dev/null 2>&1; then
        gtk-update-icon-cache -f -t "$ICON_ROOT_DIR" >/dev/null 2>&1 || true
    fi

    if command -v update-desktop-database >/dev/null 2>&1; then
        update-desktop-database "$APP_DIR" >/dev/null 2>&1 || true
    fi

    printf '\nRufix has been removed.\n'
}

# --- Main -------------------------------------------------------------------

if [ "$UNINSTALL" -eq 1 ]; then
    uninstall_rufix
    exit 0
fi

detect_mode

case "$MODE" in
    source)
        if [ -n "$VERSION" ]; then
            printf 'note: --version is ignored in source mode; the source tree version is used.\n' >&2
        fi
        install_from_source
        ;;
    appimage)
        install_from_appimage
        ;;
esac

if [ -n "$WORKDIR" ] && [ -d "$WORKDIR" ]; then
    rm -rf "$WORKDIR"
    WORKDIR=""
fi

printf '\n'
case ":$PATH:" in
    *":$BIN_DIR:"*) ;;
    *)
        printf 'note: %s is not in your PATH. Add it with:\n' "$BIN_DIR"
        printf '  export PATH="%s:$PATH"\n' "$BIN_DIR"
        printf '\n'
        ;;
esac

printf "Run 'rufix --help' for the CLI or launch 'rufix-gui' from your app menu.\n"
