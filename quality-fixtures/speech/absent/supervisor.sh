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
 printf '%s\n' '8275b02c37c4ce6483b26a91704807e6de0c3f0bf8068e5d3b3598ab0da4253e  amy-low.sherpa.onnx' '42d1a69ed2b91a51928a711aa228ed9f3dc021c6d359a3e9c4f37eb1d20f80bd  tokens.txt' | sha256sum -c
)
cleanup() { systemctl stop "$prod" "$speech" >/dev/null 2>&1 || true; }
trap cleanup EXIT
readonly profile_case=absent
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
# A fresh snapshot only. Keep packaged Amy in place and verified. Only the
# selected synthetic model and substitute helper are deliberately absent.
for path in "$p/absent-sherpa" "$p/absent-voice.onnx" /var/lib/rpt-speech-proof; do
  test ! -e "$path"
  test ! -L "$path"
done
for unit in "$prod" "$speech"; do
  grep -Fxq "Environment=RPTADV_SHERPA_WORKER=$p/absent-sherpa" "$p/$unit"
done
companion
invocation=$(systemctl show -p InvocationID --value "$speech")
mainpid=$(systemctl show -p MainPID --value "$speech")
[[ "$invocation" =~ ^[0-9a-f]{32}$ && "$mainpid" =~ ^[1-9][0-9]*$ ]]
test "$(readlink "/proc/$mainpid/exe")" = "$p/companion"
phase 3 "$invocation" -
systemctl start "$prod"
wait_for 'SPEECH_MATCHED_FIXED_CLIENT_DONE phase=3' 1
for receipt in SPEECH_POSITIVE_ABSENT_EXACT_HIT SPEECH_POSITIVE_ABSENT_EXACT_UNAVAILABLE SPEECH_POSITIVE_ABSENT_HIT_AFTER_MISS; do
  wait_for "$receipt" 1
  test "$(count "$receipt")" = 1
done
test "$(systemctl show -p ActiveState --value "$speech")" = active
test "$(systemctl show -p MainPID --value "$speech")" = "$mainpid"
test "$(systemctl show -p InvocationID --value "$speech")" = "$invocation"
data=/var/lib/rpt-speech-proof/speech-cache
test "$(LC_ALL=C stat -c '%F:%u:%g:%a' "$data")" = "directory:$uid:$gid:700"
test "$(find "$data" -maxdepth 1 -type f -name '*.opus' |wc -l)" -eq 1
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
read_exits client "$prod" 1
read_exits companion "$speech" 1
record_role client 1 - - 'SPEECH_MATCHED_FIXED_CLIENT_DONE phase=3'
record_role companion 1 "$mainpid" "$invocation" -
archive_profiles 2
echo SPEECH_POSITIVE_CACHE_ONLY_PID1_PASS
