#!/bin/sh
# Ordinary Debian build and a separate exact extracted SDK/runtime smoke.
set -eu
root=$(pwd -P)
arch=$(dpkg --print-architecture)
multiarch=$(dpkg-architecture -qDEB_HOST_MULTIARCH)
# The package and its extracted smoke must use the installed provider pairs.
# Keep fixture search paths confined to the separately exercised Rust workspace.
unset RPTADV_ADAPTER_DIR RPTADV_INCLUDE_DIR RPTADV_CHECK_WORKER_LIBRARIES LD_LIBRARY_PATH LIBRARY_PATH
if tar -tf "$1" | grep -Eq '/(quality-fixtures|worker/examples)/'; then
    echo 'Test fixture present in source package' >&2
    exit 1
fi
package_dir="$root/build/debian-source"
mkdir -p "$package_dir"
work=$(mktemp -d "$package_dir/work.XXXXXXXX")
trap 'rm -rf -- "$work"' EXIT
mkdir "$work/runtime" "$work/sdk"
tar -xzf "$1" -C "$work"
staged="$work/$2/debian/rpt-advanced-media"
# platform-verify has already tested these exact inputs. Keep the package
# build's normal dependency checks and verify the result from the extracted packages.
(
    cd "$work/$2"
    export DEB_BUILD_OPTIONS=nocheck
    dpkg-buildpackage -b -us -uc
)
test "$(find "$work" -maxdepth 1 -type f -name "*.deb" | wc -l)" = 5
set -- "$work"/librptadv-audio-crosspoint1_*_"$arch".deb
test "$#" = 1 && test -f "$1"
runtime="$1"
set -- "$work"/librptadv-audio-crosspoint-dev_*_"$arch".deb
test "$#" = 1 && test -f "$1"
dev="$1"
set -- "$work"/librptadv-audio-crosspoint1-dbgsym_*_"$arch".deb
test "$#" = 1 && test -f "$1"
debug="$1"
set -- "$work"/rpt-advanced-media_*_"$arch".deb
test "$#" = 1 && test -f "$1"
worker="$1"
set -- "$work"/rpt-advanced-media-dbgsym_*_"$arch".deb
test "$#" = 1 && test -f "$1"
worker_debug="$1"
version=$(dpkg-parsechangelog -S Version)
for spec in librptadv-audio-crosspoint1 librptadv-audio-crosspoint-dev librptadv-audio-crosspoint1-dbgsym; do
    case "$spec" in
        *-dev) package="$dev" ;;
        *-dbgsym) package="$debug" ;;
        *) package="$runtime" ;;
    esac
    test "$(dpkg-deb -f "$package" Package)" = "$spec"
    test "$(dpkg-deb -f "$package" Version)" = "$version"
    test "$(dpkg-deb -f "$package" Architecture)" = "$arch"
done
dpkg-deb -f "$dev" Depends | grep -F "librptadv-audio-crosspoint1 (= $version)"
dpkg-deb -f "$debug" Depends | grep -F "librptadv-audio-crosspoint1 (= $version)"
dpkg-deb -x "$runtime" "$work/runtime"
dpkg-deb -x "$runtime" "$work/sdk"
dpkg-deb -x "$dev" "$work/sdk"
path="usr/lib/$multiarch"
lib="$work/sdk/$path/librptadv_audio_crosspoint.so.1"
test -f "$lib" && test ! -L "$lib"
dpkg-deb -x "$debug" "$work/debug"
sh scripts/check-rust-debug.sh "$lib" "$work/debug"
test ! -e "$work/runtime/$path/librptadv_audio_crosspoint.so"
test "$(readlink "$work/sdk/$path/librptadv_audio_crosspoint.so")" = librptadv_audio_crosspoint.so.1
readelf -d "$lib" | grep -F 'Library soname: [librptadv_audio_crosspoint.so.1]'
test "$(nm -D --defined-only "$lib" | awk '$2 == "T" {print $3}')" = rptadv_audio_crosspoint_v1
export PKG_CONFIG_PATH="$work/sdk/$path/pkgconfig"
test "$(pkg-config --variable=abi_version rptadv_audio_crosspoint)" = 1
test "$(pkg-config --modversion rptadv_audio_crosspoint)" = "$version"
"${CC:-cc}" -std=c11 -Wall -Wextra -Werror -I"$work/sdk/usr/include" tests/abi_smoke.c -ldl -o "$work/abi_smoke"
"$work/abi_smoke" "$lib"
sh worker/tests/package-check.sh "$worker" "$worker_debug" "$staged"
cp "$runtime" "$dev" "$debug" "$worker" "$worker_debug" "$package_dir/"
sha256sum "$package_dir/${runtime##*/}" "$package_dir/${dev##*/}" "$package_dir/${debug##*/}" \
    "$package_dir/${worker##*/}" "$package_dir/${worker_debug##*/}"
