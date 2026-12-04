#!/usr/bin/env bash
# Run the RAM-disk "virtual USB" tests (tests/ramdisk_tests.rs).
#
# Builds the test binary as your normal user (never run cargo as root), then
# runs only that binary under sudo, because loop devices and mount need root.
# Every write lands in a sparse loop-device file in /dev/shm (RAM); nothing
# touches a physical drive. The UEFI:NTFS boot test also needs
# qemu-system-x86_64 and OVMF firmware.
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

# The UEFI:NTFS tests need the pinned boot payload. Fetch it as your user (it
# is hash-checked and cached in ~/.cache/rufix); the tests find it under sudo.
if ! cargo run --quiet --bin rufix -- uefi-ntfs fetch >/dev/null; then
    echo "warning: could not fetch the UEFI:NTFS payload; the UEFI:NTFS tests will fail" >&2
fi

exec sudo --preserve-env=RUFIX_RAMDISK_DIR,RUFIX_TEST_ISO,RUFIX_TEST_LINUX_ISO,RUFIX_TEST_SCREENSHOT_DIR,RUFIX_TEST_KEEP_FAILED "$bin" --ignored --test-threads=1 --nocapture "$@"
