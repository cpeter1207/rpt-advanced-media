#!/bin/sh
# Ordinary Debian build and a separate exact extracted SDK/runtime smoke.
set -eu
root=$(pwd -P)
arch=$(dpkg --print-architecture)
multiarch=$(dpkg-architecture -qDEB_HOST_MULTIARCH)
package_dir="$root/build/debian-source"
mkdir -p "$package_dir"
work=$(mktemp -d "$package_dir/work.XXXXXXXX")
trap 'rm -rf -- "$work"' EXIT
mkdir "$work/runtime" "$work/sdk"
tar -xzf "$1" -C "$work"
# platform-verify has already tested these exact inputs. Keep the package
# build's normal dependency checks and verify the result from both split .debs.
(
    cd "$work/$2"
    export DEB_BUILD_OPTIONS=nocheck
    dpkg-buildpackage -b -us -uc
)
test "$(find "$work" -maxdepth 1 -type f -name "*.deb" | wc -l)" = 3
set -- "$work"/librptadv-audio-crosspoint1_*_"$arch".deb
test "$#" = 1 && test -f "$1"
runtime="$1"
set -- "$work"/librptadv-audio-crosspoint-dev_*_"$arch".deb
test "$#" = 1 && test -f "$1"
dev="$1"
set -- "$work"/librptadv-audio-crosspoint1-dbgsym_*_"$arch".deb
test "$#" = 1 && test -f "$1"
debug="$1"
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
build_id=$(readelf -n "$lib" | sed -n 's/.*Build ID: //p')
test -n "$build_id"
dpkg-deb -x "$debug" "$work/debug"
first=$(printf "%s" "$build_id" | cut -c1-2)
rest=$(printf "%s" "$build_id" | cut -c3-)
test -f "$work/debug/usr/lib/debug/.build-id/$first/$rest.debug"
test ! -e "$work/runtime/$path/librptadv_audio_crosspoint.so"
test "$(readlink "$work/sdk/$path/librptadv_audio_crosspoint.so")" = librptadv_audio_crosspoint.so.1
readelf -d "$lib" | grep -F 'Library soname: [librptadv_audio_crosspoint.so.1]'
test "$(nm -D --defined-only "$lib" | awk '$2 == "T" {print $3}')" = rptadv_audio_crosspoint_v1
export PKG_CONFIG_PATH="$work/sdk/$path/pkgconfig"
test "$(pkg-config --variable=abi_version rptadv_audio_crosspoint)" = 1
test "$(pkg-config --modversion rptadv_audio_crosspoint)" = "$version"
"${CC:-cc}" -std=c11 -Wall -Wextra -Werror -I"$work/sdk/usr/include" tests/abi_smoke.c -ldl -o "$work/abi_smoke"
"$work/abi_smoke" "$lib"
cp "$runtime" "$dev" "$debug" "$package_dir/"
sha256sum "$package_dir/${runtime##*/}" "$package_dir/${dev##*/}" "$package_dir/${debug##*/}"
