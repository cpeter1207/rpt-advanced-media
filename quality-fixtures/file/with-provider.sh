#!/bin/bash
# Use the additional File operation in the worker tests only. The following
# package build runs outside this process against the installed providers.
set -euo pipefail
umask 077
arch=$1
shift
test "$#" -gt 0
test "${RPTADV_TEST_OFFLINE_PUBLIC_AMY_ONLY:-}" = approved
test "$(ls /sys/class/net)" = lo
test ! -S /run/dbus/system_bus_socket
test "$(id -u)" -ne 0 && test "$(id -g)" -ne 0
fixture=$(mktemp -d)
trap 'rm -rf -- "$fixture"' EXIT
bash quality-fixtures/file/prepare.sh "$PWD/worker" "$fixture/adapter" "$arch"
export RPTADV_ADAPTER_DIR="$fixture/adapter/links"
export LD_LIBRARY_PATH="$RPTADV_ADAPTER_DIR"
export RPTADV_CHECK_WORKER_LIBRARIES=1
"$@"
sha256sum --strict --quiet -c "$fixture/adapter/fixture.sha256"
# Record portable identities and keep no reference to a disposable host path.
mkdir -p build/coverage
awk '
    BEGIN {
        name[1]="file.so"
        name[2]="speech.so"
        name[3]="worker/Cargo.lock"
        name[4]="file/Cargo.lock"
    }
    { print $1 "  " name[NR] }
    END { if (NR != 4) exit 1 }
' "$fixture/adapter/fixture.sha256" > build/coverage/fixture-digests.txt
