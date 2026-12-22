#!/bin/bash
# Must run only as the pre-existing test supervisor in the pinned disposable no-NIC guest.
set -euo pipefail
test "$(id -u)" = 0
test "$(ls /sys/class/net)" = lo
test "$(ps -p 1 -o comm=)" = systemd
test "$(dpkg --print-architecture)" = amd64
test "$(uname -r)" = 6.12.117+deb13-amd64
test "$(dpkg-query -W systemd | awk '{print $2}')" = 257.13-1~deb13u1
p=/opt/trial/rpt-speech-matched
phase_file=/run/rpt-speech-matched-fixture-phase
prod=rpt-advanced.service
speech=rpt-advanced-speech.service
(cd "$p"; sha256sum --strict -c payload.sha256)
for parent in / /run /run/dbus /opt /opt/trial "$p"; do
  test ! -L "$parent"
  read -r owner mode < <(stat -c '%u %a' "$parent")
  [[ $owner = 0 && $mode =~ ^[0-7]{3,4}$ ]]
  (( (8#$mode & 0022) == 0 && (8#$mode & 1) == 1 ))
done
test ! -L /run/dbus/system_bus_socket && test -S /run/dbus/system_bus_socket
test ! -e "$phase_file"
for u in "$prod" "$speech"; do
  test "$(systemctl is-enabled "$u")" = static
  test "$(systemctl show -p ActiveState --value "$u")" = inactive
  cmp -- "$p/$u" "/etc/systemd/system/$u"
  test "$(stat -c '%u:%g:%a' "/etc/systemd/system/$u")" = 0:0:444
done
uid=$(id -u rpt-advanced); gid=$(id -g rpt-advanced)
test "$uid" -gt 0
for file in client companion; do
  test ! -L "$p/$file"
  test "$(LC_ALL=C stat -c '%F:%u:%g:%a' "$p/$file")" = 'regular file:0:0:555'
  env -i PATH=/usr/bin:/bin /usr/sbin/runuser -u rpt-advanced -g rpt-advanced -- /usr/bin/test -x "$p/$file"
done
echo 'c59f9015342de9c2dcb2decccb3d83218849fe3e4388c723a6528254fd7606f0  /usr/lib/x86_64-linux-gnu/libsystemd.so.0.40.0' | sha256sum -c
voice=/usr/share/rpt-advanced/voices/amy-low
(
 cd "$voice"
 printf '%s\n' '8275b02c37c4ce6483b26a91704807e6de0c3f0bf8068e5d3b3598ab0da4253e  amy-low.sherpa.onnx' '2250a9a605b8dc35a116717fadc5056695dd809e34a15d02f72a0f52d53d3ebb  amy-low.sherpa.onnx.json' '42d1a69ed2b91a51928a711aa228ed9f3dc021c6d359a3e9c4f37eb1d20f80bd  tokens.txt' | sha256sum -c
)
cleanup() { systemctl stop "$prod" "$speech" >/dev/null 2>&1 || true; }
trap cleanup EXIT
readonly profile_case=amy
test "$(LC_ALL=C stat -c '%F:%u:%g:%a:%h' "$p/profiles.sh")" = 'regular file:0:0:444:1'
test "$(grep -Exc '[0-9a-f]{64}  profiles[.]sh' "$p/payload.sha256")" = 1
# shellcheck source=profiles.sh
source "$p/profiles.sh"
count() { journalctl -b -u "$prod" -o cat --quiet --no-pager | grep -Fxc "$1" || true; }
wait_for() {
  local marker=$1 wanted=$2 n
  for ((n=0;n<200;n++)); do
    if (($(count "$marker") >= wanted)); then return 0; fi
    sleep .1
  done
  echo "SPEECH_MATCHED_MISSING_RECEIPT $marker" >&2
  return 1
}
companion() {
  systemctl start "$speech"
  test "$(systemctl show -p ActiveState --value "$speech")" = active
  test "$(LC_ALL=C stat -c '%F:%u:%g:%a' /run/rpt-advanced-speech)" = "directory:$uid:$gid:700"
  test "$(LC_ALL=C stat -c '%F:%u:%g:%a' /run/rpt-advanced-speech/prepare.sock)" = "socket:$uid:$gid:660"
  test "$(find /run/rpt-advanced-speech -mindepth 1 -maxdepth 1 -printf '%f\n')" = prepare.sock
}
phase() {
  umask 022
  printf '%s %s %s\n' "$1" "$2" "$3" > "$phase_file.next"
  test "$(stat -c '%u:%g:%a' "$phase_file.next")" = 0:0:644
  mv -- "$phase_file.next" "$phase_file"
}
companion
old=$(systemctl show -p InvocationID --value "$speech")
oldpid=$(systemctl show -p MainPID --value "$speech")
[[ "$old" =~ ^[0-9a-f]{32}$ && "$oldpid" =~ ^[1-9][0-9]*$ ]]
test "$(readlink "/proc/$oldpid/exe")" = "$p/companion"
phase 1 "$old" -
systemctl start --no-block "$prod"
wait_for SPEECH_MATCHED_CLIENT_HOLDS_LIVE_OLD_PEER 1
test "$(systemctl show -p MainPID --value "$speech")" = "$oldpid"
test "$(systemctl show -p InvocationID --value "$speech")" = "$old"
test "$(count SPEECH_CHECKED_UPLOAD_BUSY_THEN_CANCELLED)" = 1
test "$(count SPEECH_POSITIVE_CHECKED_UPLOAD_VALID)" = 1
test "$(LC_ALL=C stat -c '%F:%u:%g:%a' /run/rpt-speech-matched-client)" = "directory:$uid:$gid:700"
test -z "$(find /run/rpt-speech-matched-client -mindepth 1 -maxdepth 1 -print -quit)"
test "$(find /run/rpt-advanced-speech -mindepth 1 -maxdepth 1 -printf '%f\n')" = prepare.sock
test ! -e /run/rpt-speech-matched-client/speech-cache
wait_for SPEECH_MATCHED_DISK_PUBLISHED 1
data=/var/lib/rpt-speech-proof/speech-cache
test "$(LC_ALL=C stat -c '%F:%u:%g:%a' "$data")" = "directory:$uid:$gid:700"
(( $(find "$data" -maxdepth 1 -type f -name '*.opus' |wc -l) > 0 ))
sha256sum "$data"/*.opus > /run/rpt-speech-records.sha256
stat -c '%i %u %g %a' "$data"/*.opus > /run/rpt-speech-inodes
systemctl stop "$speech"
test "$(systemctl show -p MainPID --value "$speech")" = 0
wait_for SPEECH_MATCHED_OLD_PEER_RETIRED 1
wait_for 'SPEECH_MATCHED_FIXED_CLIENT_DONE phase=1' 1
for ((attempt=0; attempt<60; attempt++)); do
  if test "$(systemctl show -p ActiveState --value "$prod")" = inactive; then break; fi
  sleep .05
done
test "$(systemctl show -p ActiveState --value "$prod")" = inactive
test "$(systemctl show -p Result --value "$prod")" = success
systemctl stop "$prod"
companion
fresh=$(systemctl show -p InvocationID --value "$speech")
freshpid=$(systemctl show -p MainPID --value "$speech")
[[ "$fresh" =~ ^[0-9a-f]{32}$ && "$fresh" != "$old" && "$freshpid" =~ ^[1-9][0-9]*$ && "$freshpid" != "$oldpid" ]]
test "$(readlink "/proc/$freshpid/exe")" = "$p/companion"
phase 2 "$fresh" "$old"
systemctl start "$prod"
wait_for 'SPEECH_MATCHED_FIXED_CLIENT_DONE phase=2' 1
for receipt in SPEECH_MATCHED_AMY_16000_PCM_FINITE_EOF SPEECH_MATCHED_COMPOSED_PREWARM_TERMINAL SPEECH_MATCHED_WHOLE_AMY_16000_AND_SCOPED_DISK SPEECH_MATCHED_WRONG_CATALOG_REFUSED_BEFORE_JOB SPEECH_MATCHED_REPLACED_GENERATION_REFUSED_BEFORE_JOB; do
  test "$(count "$receipt")" = 2
done
wait_for SPEECH_MATCHED_REAL_COMPANION_INVOCATION_CHANGED 1
wait_for SPEECH_MATCHED_FRESH_PROVIDER_SCOPE_AFTER_RESTART 1
wait_for SPEECH_MATCHED_DISK_EXACT_DECODED_PCM 1
for receipt in SPEECH_MATCHED_CANCEL_AND_WRONG_JOB_CLOSED SPEECH_POSITIVE_AMY_WARM_GAIN SPEECH_POSITIVE_LITERAL_WHOLE SPEECH_POSITIVE_RESTART_EXACT_STATION SPEECH_POSITIVE_RESTART_EXACT_CHANGED; do
  wait_for "$receipt" 1
  test "$(count "$receipt")" = 1
done
sha256sum --strict --quiet -c /run/rpt-speech-records.sha256
stat -c '%i %u %g %a' "$data"/*.opus |cmp - /run/rpt-speech-inodes
echo SPEECH_MATCHED_DISK_RECORDS_UNCHANGED
test "$(find /run/rpt-advanced-speech -mindepth 1 -maxdepth 1 -printf '%f\n')" = prepare.sock
systemctl stop "$prod" "$speech"
for ((attempt=0; attempt<60; attempt++)); do
  if test "$(systemctl show -p ActiveState --value "$prod")" = inactive; then break; fi
  sleep .05
done
test "$(systemctl show -p ActiveState --value "$prod")" = inactive
test "$(systemctl show -p Result --value "$prod")" = success
test "$(systemctl show -p Result --value "$speech")" = success
test ! -e /run/rpt-advanced-speech && test ! -e /run/rpt-speech-matched-client

begin_profile_receipts
read_exits client "$prod" 2
read_exits companion "$speech" 2
record_role client 1 - - 'SPEECH_MATCHED_FIXED_CLIENT_DONE phase=1'
record_role companion 1 "$oldpid" "$old" -
record_role client 2 - - 'SPEECH_MATCHED_FIXED_CLIENT_DONE phase=2'
record_role companion 2 "$freshpid" "$fresh" -
archive_profiles 4
echo MATCHED_FIXED_SPEECH_PID1_LIFECYCLE_PASS
