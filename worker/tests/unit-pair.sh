#!/bin/sh
# Inspect only staged files. Never launch a partial or enabled worker pair.
set -eu
root=$1
for path in usr usr/lib usr/libexec usr/lib/systemd usr/lib/systemd/system; do
    test -d "$root/$path"
    test ! -L "$root/$path"
done
test ! -L "$root/etc"
for stem in rpt-advanced-media rpt-advanced-speech; do
    binary="$root/usr/libexec/$stem"
    unit="$root/usr/lib/systemd/system/$stem.service"
    test -f "$binary"
    test -x "$binary"
    test ! -L "$binary"
    test "$(stat -c %a "$binary")" = 755
    test -f "$unit"
    test ! -L "$unit"
    test "$(stat -c %a "$unit")" = 644
done
# These trees are private to this binary package. Refuse unexpected units,
# drop-ins, aliases and enablement links even when the pair itself is intact.
test "$(find "$root/usr/lib/systemd" -mindepth 1 -printf '%P\n' | LC_ALL=C sort)" = \
"system
system/rpt-advanced-media.service
system/rpt-advanced-speech.service"
test "$(find "$root/usr/libexec" -mindepth 1 -printf '%P\n' | LC_ALL=C sort)" = \
"rpt-advanced-media
rpt-advanced-speech"
name=rpt-advanced-media
multiarch=$(dpkg-architecture -qDEB_HOST_MULTIARCH)
unit=$root/usr/lib/systemd/system/$name.service
sed "s|@MULTIARCH@|$multiarch|g" "systemd/$name.service" | cmp - "$unit"
grep -Fx "Environment=LD_LIBRARY_PATH=/usr/lib/$multiarch/rpt_advanced" "$unit"
grep -Fx "ExecStart=/usr/libexec/$name rpt-advanced /run/$name/prepare.sock /usr/share/rpt-advanced/voices/amy-low/amy-low.sherpa.onnx" "$unit"
for setting in Type=notify "User=$name" "Group=$name" "SupplementaryGroups=$name-socket" \
        RuntimeDirectoryMode=0710 ProtectSystem=strict UMask=0007 \
        Restart=on-failure RestrictAddressFamilies=AF_UNIX CapabilityBoundingSet=; do
    grep -Fx "$setting" "$unit"
done
grep -F 'ExecStartPost=' "$unit" | grep -F 'chgrp --no-dereference -- rpt-advanced-media-socket'
if grep -Eq '^\[Install\]|^(Wants|Requires|PartOf|Conflicts|BindsTo|StateDirectory(Mode)?|CacheDirectory(Mode)?|ReadWritePaths)=' "$unit"; then
    exit 1
fi
test ! -e "$root/etc"
test -z "$(find "$root" -name '*.so' -o -name '*.so.[0-9]*' -o -name 'rpt-advanced.service*' -o -name '*.wants')"
# The companion shares the non-root station UID. Its role is verified by
# the IPC layer via the exact PID1 unit, MainPID and invocation.
speech="$root/usr/lib/systemd/system/rpt-advanced-speech.service"
cmp systemd/rpt-advanced-speech.service "$speech"
for setting in Type=notify NotifyAccess=main User=rpt-advanced Group=rpt-advanced \
        UMask=0077 RuntimeDirectory=rpt-advanced-speech RuntimeDirectoryMode=0700 \
        NoNewPrivileges=yes CapabilityBoundingSet= PrivateTmp=yes PrivateDevices=yes \
        ProtectHome=yes ProtectSystem=strict ProtectKernelTunables=yes \
        ProtectKernelModules=yes ProtectControlGroups=yes RestrictSUIDSGID=yes \
        LockPersonality=yes SystemCallArchitectures=native RestrictAddressFamilies=AF_UNIX \
        Restart=on-failure KillMode=control-group LimitCORE=0 \
        "ExecStart=/usr/libexec/rpt-advanced-speech rpt-advanced /run/rpt-advanced-speech/prepare.sock /usr/share/rpt-advanced/voices/amy-low/amy-low.sherpa.onnx"; do
    test "$(grep -Fxc "$setting" "$speech")" = 1
    test "$(grep -c "^${setting%%=*}=" "$speech")" = 1
done
# No automatic pairing, copied station settings or implicit disk access.
if grep -Eq '^\[Install\]|^(Wants|Requires|PartOf|Conflicts|BindsTo|SupplementaryGroups|Environment(File)?|PassEnvironment|WorkingDirectory|ImportCredential|LoadCredential(Encrypted)?|SetCredential(Encrypted)?|AmbientCapabilities|JoinsNamespaceOf|Bind(ReadOnly)?Paths|StateDirectory(Mode)?|CacheDirectory(Mode)?|ReadWritePaths|ExecStartPre|ExecStartPost|ExecCondition|RootDirectory|RootImage)=' "$speech"; then
    exit 1
fi
