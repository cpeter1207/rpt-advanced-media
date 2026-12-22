#!/bin/sh
# Exercise the layout validator only. No service or executable is run.
set -eu
root=$(mktemp -d)
trap 'rm -rf -- "$root"' EXIT
units="$root/usr/lib/systemd/system"
bin="$root/usr/libexec"
mkdir -p "$units" "$bin"
multiarch=$(dpkg-architecture -qDEB_HOST_MULTIARCH)
for stem in rpt-advanced-media rpt-advanced-speech; do
    install -m755 /dev/null "$bin/$stem"
    sed "s|@MULTIARCH@|$multiarch|g" "systemd/$stem.service" > "$units/$stem.service"
    chmod 0644 "$units/$stem.service"
done
check_pair() {
    sh tests/unit-pair.sh "$root" >/dev/null
}
reject_pair() {
    if check_pair 2>/dev/null; then
        echo "accepted invalid worker package ($1)" >&2
        exit 1
    fi
}
check_pair
for stem in rpt-advanced-media rpt-advanced-speech; do
    for item in "$bin/$stem" "$units/$stem.service"; do
        mv "$item" "$root/removed"
        reject_pair "missing $item"
        ln -s "$root/removed" "$item"
        reject_pair "symlink $item"
        rm "$item"
        mv "$root/removed" "$item"
    done
    chmod 0755 "$units/$stem.service"
    reject_pair "unit permissions $stem"
    chmod 0644 "$units/$stem.service"
    chmod 0775 "$bin/$stem"
    reject_pair "binary permissions $stem"
    chmod 0755 "$bin/$stem"
done
mkdir "$units/multi-user.target.wants"
ln -s ../rpt-advanced-media.service "$units/multi-user.target.wants/rpt-advanced-media.service"
reject_pair "automatic activation"
rm "$units/multi-user.target.wants/rpt-advanced-media.service"
rmdir "$units/multi-user.target.wants"
check_pair
# Check the policy even if a source edit adds the same unwanted grant as
# the installed file. Run the comparison against disposable template copies.
checker=$PWD/tests/unit-pair.sh
mkdir -p "$root/fixture/systemd"
cp systemd/*.service "$root/fixture/systemd/"
for directive in StateDirectory=rpt-advanced-media CacheDirectory=rpt-advanced-media \
        ReadWritePaths=/var/lib/rpt-advanced-media; do
    for stem in rpt-advanced-media rpt-advanced-speech; do
        template=$root/fixture/systemd/$stem.service
        printf '%s\n' "$directive" >> "$template"
        sed "s|@MULTIARCH@|$multiarch|g" "$template" > "$units/$stem.service"
        if (cd "$root/fixture" && sh "$checker" "$root") >/dev/null 2>&1; then
            echo "accepted persistent storage grant on $stem" >&2
            exit 1
        fi
        cp "systemd/$stem.service" "$template"
        sed "s|@MULTIARCH@|$multiarch|g" "$template" > "$units/$stem.service"
    done
done
(cd "$root/fixture" && sh "$checker" "$root") >/dev/null
