#!/bin/bash
# Inside a disposable native runner only. Pass the offline worker root, a
# caller-owned empty temporary location to create and the expected architecture.
set -euo pipefail
umask 077
[[ $# == 3 && $(id -u) != 0 && $(id -g) != 0 ]]
here=$(cd -- "$(dirname -- "$0")" && pwd -P)
worker=$(realpath -e -- "$1")
[[ $2 == /* && ! -e $2 && ! -L $2 ]]
mkdir -m700 -- "$2"
work=$(realpath -e -- "$2")
target=$(dpkg --print-architecture)
[[ $target == "$3" ]]
case "$target/$(uname -m)" in
  amd64/x86_64) machine='Advanced Micro Devices X86-64' ;;
  arm64/aarch64) machine=AArch64 ;;
  *) exit 1 ;;
esac
export LC_ALL=C CARGO_NET_OFFLINE=true
export RUSTUP_TOOLCHAIN=1.88.0
unset LD_PRELOAD LD_LIBRARY_PATH LIBRARY_PATH CARGO_ENCODED_RUSTFLAGS LLVM_PROFILE_FILE
export RUSTFLAGS=-Dwarnings
export CARGO_TARGET_DIR="$work/target"
base=99c1867b09d128dabc4f537d0800fa6df7381622
(cd "$here"; sha256sum --strict --quiet -c SHA256SUMS)
cd "$worker"
cargo metadata --format-version 1 --locked --offline > "$work/metadata.json"
src=$(python3 - "$work/metadata.json" "$base" <<'PY'
import json
from pathlib import Path
import sys
meta, pin = sys.argv[1:]
source = f"git+https://github.com/cpeter1207/rpt_advanced?rev={pin}#{pin}"
station, = (p for p in json.loads(Path(meta).read_text())["packages"]
            if p["name"] == "rptadv-station-ipc" and p["source"] == source)
manifest = Path(station["manifest_path"]).resolve(strict=True)
root = manifest.parents[2]
if manifest.relative_to(root).as_posix() != "rust/station-ipc/Cargo.toml":
    raise ValueError("wrong station workspace")
print(root)
PY
)
mkdir -p "$work"/{links,src/rust/file-adapter,src/rust/media-support/src}
cd "$work/src"
while read -r _ leaf; do
   [[ $leaf == rust/* && $leaf != *..* && -f $src/$leaf && ! -L $src/$leaf ]]
   cp -- "$src/$leaf" "$leaf"
done < "$here/$base.sha256"
sha256sum --strict --quiet -c "$here/$base.sha256"
git apply --whitespace=error "$here/adapter.patch"
sha256sum --strict --quiet -c "$here/expected.sha256"
# The fixture builds only the library. The controller gate owns its whole
# workspace and the File adapter's separate integration tests.
{
    printf '[workspace]\nmembers = ["rust/file-adapter"]\nresolver = "3"\n\n'
    cat "$here/package.toml"
} > Cargo.toml
sed -i '/^\[dev-dependencies\]/,$d' rust/file-adapter/Cargo.toml
cp "$here/fixture.lock" Cargo.lock
cargo build --offline --locked --release -p rptadv-file-adapter --lib
cmp Cargo.lock "$here/fixture.lock"
lib="$work/target/release/librptadv_file_adapter.so"
readelf -h "$lib" | grep -F "$machine"
readelf -d "$lib" | grep -F 'Library soname: [librptadv_file_adapter.so.2]'
nm -D --defined-only "$lib" > "$work/symbols"
for symbol in rptadv_file_adapter_descriptor rptadv_file_adapter_open_readonly_fd_v1;do
    grep -Fx "$symbol" < <(awk '$2=="T" {print $3}' "$work/symbols")
done
system="/usr/lib/$(dpkg-architecture -qDEB_HOST_MULTIARCH)/rpt_advanced"
speech="$system/librptadv_speech_adapter.so.2"
[[ $speech -ef $system/librptadv_speech_adapter.so ]]
ln -s "$lib" "$work/links/librptadv_file_adapter.so.2"
ln -s "$speech" "$work/links/librptadv_speech_adapter.so.2"
for provider in file speech;do
    ln -s "librptadv_${provider}_adapter.so.2" "$work/links/librptadv_${provider}_adapter.so"
done
sha256sum "$lib" "$speech" "$worker/Cargo.lock" "$work/src/Cargo.lock" > "$work/fixture.sha256"
printf 'Fixture prepared for %s\n' "$target"
