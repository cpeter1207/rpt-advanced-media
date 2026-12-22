#!/bin/bash
# Prepare the real speech pair for a disposable PID1 trial. Run under the
# worker's current branch-coverage environment, before the one report export.
set -euo pipefail
test "$(dpkg --print-architecture)" = amd64
test "$(id -u)" -ne 0 && test "$(id -g)" -ne 0
test "${RPTADV_TEST_OFFLINE_PUBLIC_AMY_ONLY:-}" = approved
test "$(ls /sys/class/net)" = lo && test ! -e /run/dbus/system_bus_socket
test "$CARGO_LLVM_COV_TARGET_DIR" = "$CARGO_TARGET_DIR"
test "${LLVM_PROFILE_FILE%/*}" = "$CARGO_TARGET_DIR"
test "$CARGO_LLVM_COV" = 1 && test "$CARGO_LLVM_COV_SHOW_ENV" = 1
test "$RUSTUP_TOOLCHAIN" = nightly-2025-06-24
case "$RUSTFLAGS" in *instrument-coverage*coverage-options=branch*) ;; *) exit 1 ;; esac
test "$#" = 1
out=$1
[[ $out == /* && ! -e $out && ! -L $out ]]
umask 077
mkdir -- "$out"
cargo build --locked --offline -p rpt-advanced-media --example checked_speech --bin rpt-advanced-speech
for role in companion client; do
    case $role in
        client) binary=$CARGO_TARGET_DIR/debug/examples/checked_speech ;;
        companion) binary=$CARGO_TARGET_DIR/debug/rpt-advanced-speech ;;
    esac
    test -x "$binary" && test ! -L "$binary"
    readelf -h "$binary" | grep -F 'Advanced Micro Devices X86-64'
    readelf -SW "$binary" | grep -E ' __llvm_prf_data +PROGBITS '
    readelf -SW "$binary" | grep -E ' __llvm_covmap +PROGBITS '
    readelf -d "$binary" | grep -F '[libsystemd.so.0]'
    readelf -d "$binary" | grep -F '(RUNPATH)' | grep -F '/usr/lib/x86_64-linux-gnu/rpt_advanced'
    id=$(readelf -n "$binary" | sed -n 's/^ *Build ID: //p')
    [[ $id =~ ^[0-9a-f]{40}$ ]]
    resolved=$(/lib64/ld-linux-x86-64.so.2 --list "$binary")
    [[ $resolved != *'not found'* ]]
    if [[ $role == companion ]]; then
        for name in librptadv_file_adapter.so.2 librptadv_speech_adapter.so.2 librptadvmedia.so.1; do
            path=$(awk -v name="$name" '$1 == name && $2 == "=>" {print $3}' <<< "$resolved")
            case $name in
                librptadvmedia.so.1) expected=/usr/lib/x86_64-linux-gnu/$name ;;
                *) expected=$RPTADV_ADAPTER_DIR/$name ;;
            esac
            [[ -n $path && $path -ef $expected ]]
            sha256sum "$path"
        done
    fi
    printf '%s\t%s\t%s\n' "$role" "$id" "$(sha256sum "$binary" | cut -d' ' -f1)" >> "$out/objects.tsv"
    # Preserve the original full objects and all coverage mappings.
    gzip -1n -c "$binary" > "$out/$role.gz"
    gzip -cd "$out/$role.gz" | cmp - "$binary"
done
gzip -1n -c "$RPTADV_ADAPTER_DIR/librptadv_file_adapter.so.2" > "$out/file.gz"
gzip -cd "$out/file.gz" | cmp - "$RPTADV_ADAPTER_DIR/librptadv_file_adapter.so.2"
cat "$out/objects.tsv"
native=/usr/lib/x86_64-linux-gnu
sha256sum "$native/librptadvmedia.so.1" "$native/rpt_advanced/librptadv_speech_adapter.so.2" \
    "$native/libsystemd.so.0" Cargo.lock > "$out/providers.sha256"
(cd "$out" && sha256sum client.gz companion.gz file.gz objects.tsv providers.sha256 > pair.sha256)
