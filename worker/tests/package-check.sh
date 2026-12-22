#!/bin/sh
# Run from the single Debian source root with the worker and debug packages.
set -eu
name=rpt-advanced-media
package=$1
debug=$2
staged=$3
version=$(dpkg-parsechangelog -S Version)
arch=$(dpkg --print-architecture)
test "$(dpkg-deb -f "$package" Package)" = "$name"
test "$(dpkg-deb -f "$debug" Package)" = "$name-dbgsym"
for artifact in "$package" "$debug"; do
    test "$(dpkg-deb -f "$artifact" Version)" = "$version"
    test "$(dpkg-deb -f "$artifact" Architecture)" = "$arch"
done
dpkg-deb -f "$debug" Depends | grep -F "$name (= $version)"
deps=$(dpkg-deb -f "$package" Depends)
grep -Fx " librptadvmedia-dev (>= 0.1.0~alpha3-1)," debian/control
grep -Fx " librptadvmedia1 (>= 0.1.0~alpha3-1)," debian/control
for dependency in "librptadvmedia1 (>= 0.1.0~alpha3-1)" librptadv-file-adapter2 librptadv-speech-adapter2 \
        librate-adjusting-pcm-ring3 libopus0 ffmpeg; do
    printf '%s\n' "$deps" | grep -Fq "$dependency"
done
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
dpkg-deb -x "$package" "$stage/runtime"
dpkg-deb -x "$debug" "$stage/debug"
# Compare the actual debhelper install tree before exercising the bytes
# extracted from the package. Neither check calls Cargo or rebuilds them.
test ! -e "$staged/etc"
diff -r --no-dereference "$staged/usr" "$stage/runtime/usr"
for binary in "$name" rpt-advanced-speech; do
    test -x "$staged/usr/libexec/$binary"
    test "$(stat -c %a "$staged/usr/libexec/$binary")" = 755
    test "$(stat -c %a "$stage/runtime/usr/libexec/$binary")" = 755
    test "$(stat -c %a "$staged/usr/lib/systemd/system/$binary.service")" = 644
    test "$(stat -c %a "$stage/runtime/usr/lib/systemd/system/$binary.service")" = 644
    sh scripts/check-rust-debug.sh "$stage/runtime/usr/libexec/$binary" "$stage/debug"
done
sysusers="$stage/runtime/usr/lib/sysusers.d/$name.conf"
test -f "$sysusers"
test ! -L "$sysusers"
test "$(stat -c %a "$sysusers")" = 644
cmp "debian/$name.sysusers" "$sysusers"
grep -Fx "u $name - \"RPT Advanced media worker\" /nonexistent" "$sysusers"
grep -Fx "g $name-socket -" "$sysusers"
dpkg-deb -e "$package" "$stage/DEBIAN"
grep -F 'systemd-sysusers ' "$stage/DEBIAN/postinst" | grep -F "$name.conf"
if grep -E '(deb-systemd-invoke|deb-systemd-helper|systemctl|invoke-rc.d)[[:space:]].*\<(start|restart|try-restart|enable|preset)\>' "$stage/DEBIAN/postinst"; then
    exit 1
fi
sh worker/tests/package-hooks.sh "$stage/DEBIAN"
(cd worker && sh tests/installed.sh "$stage/runtime" --package-smoke)
