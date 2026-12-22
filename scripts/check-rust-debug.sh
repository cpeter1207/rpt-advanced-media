#!/bin/sh
# A build ID can survive stripping even when the compiler emitted no DWARF.
set -eu
export LC_ALL=C
binary=$1
debug_root=$2
build_id=$(readelf -n "$binary" | sed -n 's/.*Build ID: //p')
case "$build_id" in ''|*[!0-9a-f]*) exit 1 ;; esac
first=$(printf '%s' "$build_id" | cut -c1-2)
rest=$(printf '%s' "$build_id" | cut -c3-)
symbols="$debug_root/usr/lib/debug/.build-id/$first/$rest.debug"
test -f "$symbols"
test ! -L "$symbols"
test "$(readelf -n "$symbols" | sed -n 's/.*Build ID: //p')" = "$build_id"
readelf -W -S "$symbols" | awk '
    { for (i=1; i<=NF; i++) {
        if ($i == ".debug_info" && $(i+1) == "PROGBITS" && $(i+4) ~ /[1-9a-f]/) info=1
    } }
    END { exit !info }
'
readelf -W --debug-dump=decodedline "$symbols" | awk '
    /\.rs[[:space:]]+[1-9][0-9]*[[:space:]]+0x[0-9a-f]+/ { line=1 }
    END { exit !line }
'
printf 'Verified Rust source lines for %s (%s)\n' "${binary##*/}" "$build_id"
