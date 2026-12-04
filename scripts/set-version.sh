#!/usr/bin/env bash
# Set the Rufix version everywhere it is written down.
#
#   scripts/set-version.sh 0.2.0
#
# [workspace.package].version in Cargo.toml is the source of truth; this also
# updates the matching Cargo.lock entries and the README status line so they
# never drift. The Release workflow runs it before tagging.
set -euo pipefail

usage() { printf 'usage: %s VERSION   (for example 0.2.0 or 0.3.0-dev.1)\n' "$0" >&2; exit 2; }
[ $# -eq 1 ] || usage
version="${1#v}"
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]] || usage

cd "$(dirname "$0")/.."

# Cargo.toml: only the version under [workspace.package].
awk -v v="$version" '
  /^\[/ { in_ws = ($0 == "[workspace.package]") }
  in_ws && /^version[[:space:]]*=/ && !done { print "version = \"" v "\""; done = 1; next }
  { print }
  END { if (!done) exit 1 }
' Cargo.toml > Cargo.toml.new || { rm -f Cargo.toml.new; echo "error: no version in [workspace.package] of Cargo.toml" >&2; exit 1; }
mv Cargo.toml.new Cargo.toml

# Cargo.lock: the version line right after every workspace crate's name.
# The crate list comes from [workspace] members and their manifests, so a new
# workspace crate needs no change here.
member_paths=$(awk '
  /^members = \[/ { inside = 1 }
  inside {
    line = $0
    while (match(line, /"[^"]*"/)) {
      print substr(line, RSTART + 1, RLENGTH - 2)
      line = substr(line, RSTART + RLENGTH)
    }
    if ($0 ~ /\]/) inside = 0
  }
' Cargo.toml)
[ -n "$member_paths" ] || { echo "error: no [workspace] members in Cargo.toml" >&2; exit 1; }

member_names=""
member_count=0
for member in $member_paths; do
  manifest="$member/Cargo.toml"
  [ "$member" = "." ] && manifest="Cargo.toml"
  name=$(awk -F'"' '/^\[package\]/ { seen = 1 } seen && /^name[[:space:]]*=/ { print $2; exit }' "$manifest")
  [ -n "$name" ] || { echo "error: no package name in $manifest" >&2; exit 1; }
  member_names="$member_names $name"
  member_count=$((member_count + 1))
done
member_names=${member_names# }

awk -v v="$version" -v names="$member_names" -v expected="$member_count" '
  BEGIN {
    split(names, list, " ")
    for (i = 1; i <= expected; i++) wanted[list[i]] = 1
  }
  {
    update = 0
    if ($0 ~ /^name = "/) {
      name = $0
      sub(/^name = "/, "", name)
      sub(/"$/, "", name)
      if (name in wanted) { update = 1; delete wanted[name] }
    }
    if (update) {
      print
      if ((getline) > 0) {
        if ($0 ~ /^version = /) { n++; print "version = \"" v "\"" } else { print }
      }
      next
    }
    print
  }
  END {
    if (n != expected) {
      printf "error: updated %d of %d workspace crates in Cargo.lock\n", n, expected > "/dev/stderr"
      exit 1
    }
  }
' Cargo.lock > Cargo.lock.new || { rm -f Cargo.lock.new; echo "error: could not update every workspace crate in Cargo.lock" >&2; exit 1; }
mv Cargo.lock.new Cargo.lock

# README: the "Current status (`vX.Y.Z`)" line.
grep -q 'Current status (`v[^`]*`)' README.md || { echo "error: no status line in README.md" >&2; exit 1; }
sed -i "s/Current status (\`v[^\`]*\`)/Current status (\`v$version\`)/" README.md

echo "Rufix version set to $version"
