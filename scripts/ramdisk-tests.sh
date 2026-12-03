#!/usr/bin/env bash
# Run the RAM-disk "virtual USB" tests (tests/ramdisk_tests.rs).
#
# Builds the test binary as your normal user (never run cargo as root), then
# runs only that binary under sudo, because loop devices and mount need root.
# Every write lands in a sparse loop-device file in /dev/shm (RAM); nothing
# touches a physical drive.
#
# Usage: ./scripts/ramdisk-tests.sh [test-name-filter] [extra libtest args]
set -euo pipefail
cd "$(dirname "$0")/.."

if [[ ${EUID} -eq 0 ]]; then
    echo "Run this as your normal user; it calls sudo only for the test binary." >&2
    exit 1
fi

build_log=$(cargo test --test ramdisk_tests --no-run 2>&1) || {
    echo "$build_log" >&2
    exit 1
}
bin=$(sed -n 's/.*Executable tests\/ramdisk_tests\.rs (\(.*\))/\1/p' <<<"$build_log" | tail -n1)
if [[ -z ${bin} || ! -x ${bin} ]]; then
    echo "Could not find the ramdisk_tests binary in cargo output:" >&2
    echo "$build_log" >&2
    exit 1
fi

exec sudo --preserve-env=RUFIX_RAMDISK_DIR,RUFIX_TEST_ISO "$bin" --ignored --test-threads=1 --nocapture "$@"
