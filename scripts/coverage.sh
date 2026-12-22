#!/bin/sh
# Run one instrumented AMD64 suite; verify the report separately without rerunning it.
set -eu
test "$(dpkg --print-architecture)" = amd64
toolchain=${COVERAGE_TOOLCHAIN:-nightly-2025-06-24}
root=$(pwd -P)
report="$root/build/coverage"
action=$1
shift
test "$#" -gt 0
for input in "$@"; do test -e "$input"; done
metadata=$(find "$@" -type f ! -path "*/__pycache__/*" -print0 | LC_ALL=C sort -z | xargs -0 sha256sum)
identity=$(printf "%s\n" "$toolchain" "$metadata" | sha256sum | cut -d" " -f1)
if [ "$action" = --run ]; then
    mkdir -p "$report"
    rm -f -- "$report/source.sha256" "$report/verified.sha256"
    work=$(mktemp -d "$report/work.XXXXXXXX")
    trap 'rm -rf -- "$work"' EXIT
    tools="$(rustc "+$toolchain" --print sysroot)/lib/rustlib/x86_64-unknown-linux-gnu/bin"
    export CARGO_TARGET_DIR="$work/target" LLVM_PROFILE_FILE="$work/%m-%p.profraw"
    export RUSTFLAGS="${RUSTFLAGS:-} -Cinstrument-coverage -Zcoverage-options=branch"
    cargo "+$toolchain" test --locked --offline --all-targets
    cargo "+$toolchain" build --locked --offline
    "${CC:-cc}" -std=c11 -Wall -Wextra -Werror -Iinclude tests/abi_smoke.c -ldl -o "$work/abi_smoke"
    lib="$CARGO_TARGET_DIR/debug/librptadv_audio_crosspoint.so"
    "$work/abi_smoke" "$lib"
    "$tools/llvm-profdata" merge -sparse "$work"/*.profraw -o "$work/coverage.profdata"

    set --
    for test in crosspoint realtime signaling; do
        for executable in "$CARGO_TARGET_DIR/debug/deps/$test"-*; do
            if [ -f "$executable" ] && [ -x "$executable" ]; then
                set -- "$@" -object "$executable"
            fi
        done
    done
    for source in src/*.rs; do set -- "$@" "$root/$source"; done
    "$tools/llvm-cov" report "$lib" "$@" -instr-profile="$work/coverage.profdata" > "$report/production.txt"
    "$tools/llvm-cov" export "$lib" "$@" -summary-only -instr-profile="$work/coverage.profdata" > "$report/production.json"
    printf '%s\n' "$identity" > "$report/source.sha256"
elif [ "$action" = --verify ]; then
    sha256sum --strict --quiet -c "$report/verified.sha256"
else
    exit 2
fi
test -f "$report/source.sha256"
test "$(cat "$report/source.sha256")" = "$identity"
python3 - "$report/production.json" <<'PY'
import json
import sys
from pathlib import Path

with open(sys.argv[1], encoding="utf-8") as handle:
    payload = json.load(handle)["data"][0]
root = Path.cwd()
recorded = {Path(file["filename"]).resolve() for file in payload["files"]}
required = {source.resolve() for source in (root / "src").rglob("*.rs")}
if not required or required != recorded:
    raise SystemExit("production file inventory does not match coverage report")
for key in ("lines", "branches"):
    row = payload["totals"][key]
    print(f'{key}: {row["covered"]}/{row["count"]}')
    if not row["count"] or row["covered"] != row["count"]:
        raise SystemExit(f"Require 100% production {key} coverage")
PY
cat "$report/production.txt"
if [ "$action" = --run ]; then
    sha256sum build/coverage/source.sha256 build/coverage/production.txt \
        build/coverage/production.json > "$report/verified.sha256"
fi
