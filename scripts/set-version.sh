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

# Cargo.lock: the version line right after each workspace crate's name.
awk -v v="$version" '
  /^name = "(rufix|rufix-gui)"$/ { print; getline; if ($0 ~ /^version = /) { $0 = "version = \"" v "\""; n++ } }
  { print }
  END { if (n != 2) exit 1 }
' Cargo.lock > Cargo.lock.new || { rm -f Cargo.lock.new; echo "error: expected rufix and rufix-gui in Cargo.lock" >&2; exit 1; }
mv Cargo.lock.new Cargo.lock

# README: the "Current status (`vX.Y.Z`)" line.
grep -q 'Current status (`v[^`]*`)' README.md || { echo "error: no status line in README.md" >&2; exit 1; }
sed -i "s/Current status (\`v[^\`]*\`)/Current status (\`v$version\`)/" README.md

echo "Rufix version set to $version"
