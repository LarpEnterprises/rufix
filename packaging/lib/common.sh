#!/usr/bin/env bash
# Shared helpers for Rufix packaging scripts.

extract_workspace_version() {
    local cargo_toml="$1"
    awk '
        /^\[workspace\.package\]/ { in_ws=1; next }
        /^\[/ && in_ws { exit }
        in_ws && /^version[[:space:]]*=/ {
            gsub(/.*=[[:space:]]*"/, "")
            gsub(/".*/, "")
            print
            exit
        }
    ' "$cargo_toml"
}

resolve_rufix_version() {
    local repo_root="$1"
    local raw="${2:-$(extract_workspace_version "$repo_root/Cargo.toml")}"
    local version="${raw#v}"
    if [ -z "$version" ]; then
        echo "error: could not determine Rufix version from Cargo.toml" >&2
        return 1
    fi
    printf '%s\n' "$version"
}

write_sha256() {
    local dist_dir="$1"
    local filename="$2"
    (
        cd "$dist_dir"
        sha256sum "$filename" > "${filename}.sha256"
    )
}
