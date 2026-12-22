#!/bin/bash
# Must run only as the pre-existing test supervisor in the pinned disposable no-NIC guest.
set -euo pipefail
set -E
evidence() {
  local line=$1 rc=$2
  trap - ERR
  printf 'SPEECH_MEMORY_DIAG_FAIL_L%d_RC%d\n' "$line" "$rc"
  exit "$rc"
}
trap 'evidence "$LINENO" "$?"' ERR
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
readonly profile_case=memory
test "$(LC_ALL=C stat -c '%F:%u:%g:%a:%h' "$p/profiles.sh")" = 'regular file:0:0:444:1'
test "$(grep -Exc '[0-9a-f]{64}  profiles[.]sh' "$p/payload.sha256")" = 1
# shellcheck source=profiles.sh
source "$p/profiles.sh"
count() { journalctl -b -u "$prod" -o cat --quiet --no-pager | grep -Fxc "$1" || true; }
wait_for() {
  local marker=$1 wanted=$2
  # Both replacement checks share the existing poll budget.
  for ((wait_poll=${3:-0};wait_poll<200;wait_poll++)); do
    if (($(count "$marker") >= wanted)); then return 0; fi
    sleep .1
  done
  echo SPEECH_MEMORY_DIAG_MISSING_EVENT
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
# This variant has no state directory. The same fixture binary also acts
# as an ordinary custom helper for the companion, with no unit changes at run time.
echo SPEECH_MEMORY_DIAG_UNITS
runtime=/run/rpt-advanced-speech
real=/usr/lib/x86_64-linux-gnu/rpt_advanced/sherpa/sherpa-speech
test -x "$real"
test ! -L "$real"
for u in "$prod" "$speech"; do
  test "$(systemctl show -p Restart --value "$u")" = no
  test -z "$(systemctl show -p StateDirectory --value "$u")"
  test -z "$(systemctl show -p DropInPaths --value "$u")"
  grep -Fxq "Environment=RPTADV_SHERPA_WORKER=$p/client" "$p/$u"
done
test "$(systemctl show -p KillMode --value "$speech")" = control-group
# Verify the installed helper bytes against the pinned signed speech package
# already inside the checked payload. Keep any extraction on a pipe only.
echo SPEECH_MEMORY_DIAG_ARCHIVE
archive=
while IFS= read -r package; do
  [[ "$package" =~ ^dep-[0-9]{2}[.]deb$ ]]
  if test "$(dpkg-deb -f "$p/$package" Package)" = librptadv-speech-adapter2; then
    test -z "$archive"
    archive="$p/$package"
  fi
done < "$p/deps.list"
test -n "$archive"
printf '0b07727ee3ae4aa4a119cac2bec46cd68762378d095d8a0166e1e807f99af800  %s\n' "$archive" | sha256sum --strict -c
dpkg-deb --fsys-tarfile "$archive" | tar -xOf - ".$real" | cmp -- "$real" -
echo SPEECH_MEMORY_DIAG_SIGNED_HELPER
no_disk() {
  for path in /var/lib/rpt-speech-proof /run/rpt-speech-matched-client/speech-cache "$runtime/speech-cache"; do
    test ! -e "$path"
    test ! -L "$path"
  done
}
no_disk
companion
echo SPEECH_MEMORY_DIAG_STARTED
old=$(systemctl show -p InvocationID --value "$speech")
oldpid=$(systemctl show -p MainPID --value "$speech")
[[ "$old" =~ ^[0-9a-f]{32}$ && "$oldpid" =~ ^[1-9][0-9]*$ ]]
test "$(readlink "/proc/$oldpid/exe")" = "$p/companion"
phase 4 "$old" -
systemctl start --no-block "$prod"
echo SPEECH_MEMORY_DIAG_WAIT_AUDIO
wait_for SPEECH_MEMORY_CHECKED_AUDIBLE_PREFIX_HELD 1
clientpid=$(systemctl show -p MainPID --value "$prod")
station=$(systemctl show -p InvocationID --value "$prod")
[[ "$station" =~ ^[0-9a-f]{32}$ && "$clientpid" =~ ^[1-9][0-9]*$ ]]
test "$(readlink "/proc/$clientpid/exe")" = "$p/client"
test "$(systemctl show -p ActiveState --value "$speech")" = active
test "$(systemctl show -p MainPID --value "$speech")" = "$oldpid"
test "$(systemctl show -p InvocationID --value "$speech")" = "$old"
test "$(readlink "/proc/$oldpid/exe")" = "$p/companion"
gate="$runtime/held.proof"
warm_proxy() {
  local service helper child frames extra
  test "$(LC_ALL=C stat -c '%F:%u:%g:%a' "$runtime/warm.proof")" = "regular file:$uid:$gid:600"
  read -r service helper child frames extra < "$runtime/warm.proof"
  [[ $service == "$1" && $frames == 0 && -z $extra ]]
  [[ $helper =~ ^[1-9][0-9]{0,8}$ && $child =~ ^[1-9][0-9]{0,8}$ ]]
  printf '%s\n' "$helper"
}
check_prefix() {
  local marker=$1 invocation=$2 companion_pid=$3 limit=$4
  local owner engine frames extra
  test "$(LC_ALL=C stat -c '%F:%u:%g:%a' "$marker")" = "regular file:$uid:$gid:600"
  read -r owner verified_proxy engine frames extra < "$marker"
  test -z "$extra"
  test "$owner" = "$invocation"
  [[ "$verified_proxy" =~ ^[1-9][0-9]*$ && "$engine" =~ ^[1-9][0-9]*$ && "$frames" =~ ^[1-9][0-9]*$ ]]
  test "$frames" -le "$limit"
  test "$(readlink "/proc/$verified_proxy/exe")" = "$p/client"
  test "$(readlink "/proc/$engine/exe")" = "$real"
  test "$(awk '/^PPid:/ {print $2}' "/proc/$verified_proxy/status")" = "$companion_pid"
  test "$(awk '/^PPid:/ {print $2}' "/proc/$engine/status")" = "$verified_proxy"
  cmp "/proc/$companion_pid/cgroup" "/proc/$verified_proxy/cgroup"
  cmp "/proc/$companion_pid/cgroup" "/proc/$engine/cgroup"
}
warm_old=$(warm_proxy "$old")
check_prefix "$gate" "$old" "$oldpid" 1024
proxy=$verified_proxy
no_disk
echo SPEECH_MEMORY_LIVE_SIGNED_PROVIDER_HELD
# Only the exact verified, disposable fixture companion unit is interrupted.
systemctl kill --signal=SIGKILL "$speech"
wait_for SPEECH_MEMORY_LIVE_JOB_PEER_LOST 1
for ((attempt=0; attempt<60; attempt++)); do
  if test "$(systemctl show -p ActiveState --value "$speech")" = failed; then break; fi
  sleep .05
done
test "$(systemctl show -p ActiveState --value "$speech")" = failed
test "$(systemctl show -p MainPID --value "$speech")" = 0
test "$(systemctl show -p Result --value "$speech")" = signal
test "$(systemctl show -p ExecMainStatus --value "$speech")" = 9
test "$(systemctl show -p MainPID --value "$prod")" = "$clientpid"
test "$(systemctl show -p InvocationID --value "$prod")" = "$station"
no_disk
companion
fresh=$(systemctl show -p InvocationID --value "$speech")
freshpid=$(systemctl show -p MainPID --value "$speech")
[[ "$fresh" =~ ^[0-9a-f]{32}$ && "$fresh" != "$old" && "$freshpid" =~ ^[1-9][0-9]*$ && "$freshpid" != "$oldpid" ]]
test "$(readlink "/proc/$freshpid/exe")" = "$p/companion"
phase 5 "$fresh" "$old"
wait_for SPEECH_MEMORY_LIVE_SCOPE_HELD 1
test "$(count SPEECH_MEMORY_FRESH_GRANT_FULL_LITERAL)" = 1
test "$(systemctl show -p MainPID --value "$prod")" = "$clientpid"
test "$(systemctl show -p InvocationID --value "$prod")" = "$station"
test "$(systemctl show -p MainPID --value "$speech")" = "$freshpid"
test "$(systemctl show -p InvocationID --value "$speech")" = "$fresh"
test ! -e "$gate"
# The new marker counts samples forwarded before the held second audible span.
check_prefix "$runtime/lease.proof" "$fresh" "$freshpid" 160000
lease_proxy=$verified_proxy
no_disk
phase 6 "$fresh" "$old"
wait_for SPEECH_MEMORY_STATION_DONE 1 "$wait_poll"
for receipt in SPEECH_MEMORY_CHECKED_AUDIBLE_PREFIX_HELD SPEECH_MEMORY_LIVE_JOB_PEER_LOST \
  SPEECH_MEMORY_PRIOR_GRANT_RETIRED SPEECH_MEMORY_FRESH_GRANT_FULL_LITERAL \
  SPEECH_MEMORY_LIVE_SCOPE_HELD SPEECH_MEMORY_LIVE_SCOPE_RETIRED SPEECH_MEMORY_STATION_DONE; do
  test "$(count "$receipt")" = 1
done
test "$(count SPEECH_MEMORY_WARM_HIT_NO_DISK)" = 2
test "$(systemctl show -p ActiveState --value "$speech")" = active
test "$(systemctl show -p MainPID --value "$speech")" = "$freshpid"
test "$(systemctl show -p InvocationID --value "$speech")" = "$fresh"
test ! -e "$gate"
test "$(LC_ALL=C stat -c '%F:%u:%g:%a' "$runtime/warm.proof")" = "regular file:$uid:$gid:600"
warm_fresh=$(warm_proxy "$fresh")
no_disk
for ((attempt=0; attempt<60; attempt++)); do
  if test "$(systemctl show -p ActiveState --value "$prod")" = inactive; then break; fi
  sleep .05
done
test "$(systemctl show -p ActiveState --value "$prod")" = inactive
test "$(systemctl show -p Result --value "$prod")" = success
systemctl stop "$prod" "$speech"
test "$(systemctl show -p Result --value "$speech")" = success
test ! -e "$runtime"
test ! -e /run/rpt-speech-matched-client
no_disk

begin_profile_receipts
read_exits client "$prod" 1
read_exits companion "$speech" 2
record_role client 1 "$clientpid" "$station" SPEECH_MEMORY_STATION_DONE
record_role companion 1 "$oldpid" "$old" -
record_role companion 2 "$freshpid" "$fresh" -
# Each invocation may reuse its own warm helper for a gated request.
# Register processes once, keeping the replacement distinct.
helpers=("$proxy" "$warm_fresh")
if [[ $warm_old != "$proxy" ]]; then
  helpers+=("$warm_old")
fi
if [[ $lease_proxy != "$warm_fresh" ]]; then
  helpers+=("$lease_proxy")
fi
for helper_pid in "${helpers[@]}"; do
  [[ ! -v owners[$helper_pid] ]]
  owners[$helper_pid]=companion-helper
done
archive_profiles 2
echo SPEECH_MEMORY_INTERRUPT_RECOVERY_PASS
