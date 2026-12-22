#!/bin/sh
# Validate the complete inactive pair before loading either program.
set -eu
root=$1
shift
sh tests/unit-pair.sh "$root"
name=rpt-advanced-media
multiarch=$(dpkg-architecture -qDEB_HOST_MULTIARCH)
# The direct binary must locate its private DSOs without passing a loader
# search path on to custom helpers.
speech_binary="$root/usr/libexec/rpt-advanced-speech"
readelf -d "$speech_binary" | grep -F '(RUNPATH)' | grep -F "[/usr/lib/$multiarch/rpt_advanced]"
native=/usr/lib/$multiarch
export RPTADV_ADAPTER_DIR="$native/rpt_advanced"
export LD_LIBRARY_PATH="$RPTADV_ADAPTER_DIR"
for binary in "$root/usr/libexec/$name" "$root/usr/libexec/rpt-advanced-speech"; do
    test -x "$binary"
    test ! -L "$binary"
    if [ "$binary" = "$speech_binary" ]; then
        loaded=$(env -u LD_LIBRARY_PATH LD_TRACE_LOADED_OBJECTS=1 "$binary")
    else
        loaded=$(LD_TRACE_LOADED_OBJECTS=1 "$binary")
    fi
    for library in librptadvmedia.so.1 librptadv_file_adapter.so.2 librptadv_speech_adapter.so.2; do
        readelf -d "$binary" | grep -F "[$library]"
        case "$library" in
            librptadvmedia.so.1) expected="$native/$library" ;;
            *) expected="$RPTADV_ADAPTER_DIR/$library" ;;
        esac
        chosen=$(printf '%s\n' "$loaded" | awk -v lib="$library" '$1 == lib && $2 == "=>" {print $3}')
        test -f "$chosen"
        test -f "$expected"
        test "$(realpath -e "$chosen")" = "$(realpath -e "$expected")"
    done
    # Missing arguments return 1. A loader failure must not pass this check.
    status=0
    if [ "$binary" = "$speech_binary" ]; then
        env -u LD_LIBRARY_PATH "$binary" </dev/null || status=$?
    else
        "$binary" </dev/null || status=$?
    fi
    test "$status" = 1
done
readelf -d "$root/usr/libexec/rpt-advanced-speech" | grep -F '[libsystemd.so.0]'
case " ${DEB_BUILD_OPTIONS:-} " in
    *' nocheck '*) ;;
    *) RPTADV_CHECK_WORKER_LIBRARIES=1 python3 tests/worker.py "$root/usr/libexec/$name" "$@" ;;
esac
