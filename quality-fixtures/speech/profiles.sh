# shellcheck shell=bash
# Sourced once by the sealed, disposable checked-speech guest supervisor.
[[ ${BASH_SOURCE[0]} != "$0" ]] || exit 1
case "$profile_case" in
  amy|absent|memory) ;;
  *) exit 1 ;;
esac

# Disposable profile output is separate from the runtime and cache assertions.
readonly profiles=/run/fixture-profiles
readonly profile_archive=/speech-profiles.tar
profile_nonce=$(cat "$p/nonce")
[[ $profile_nonce =~ ^[0-9a-f]{32}$ && $gid -gt 0 ]]
[[ $profile_nonce != 00000000000000000000000000000000 ]]
for path in "$profiles" "$profile_archive" "$profile_archive.next"; do
  [[ ! -e $path && ! -L $path ]]
done
mkdir -m0711 "$profiles"
mkdir -m0700 "$profiles/out"
for role in client companion; do
  install -d -m0700 -o "$uid" -g "$gid" "$profiles/$profile_case-$role"
done

declare -A exits owners invocations
begin_profile_receipts() {
  # Export only after the original end-state checks. No process may still be
  # writing. Keep terminal attribution even for already collected oneshots.
  umask 077
  for unit in "$prod" "$speech"; do
    test "$(systemctl show -p MainPID --value "$unit")" = 0
    test "$(systemctl show -p ActiveState --value "$unit")" = inactive
  done
  journalctl --sync
}

read_exits() {
  local role=$1 unit=$2 expected=$3 lines
  local -a rows
  lines=$(journalctl -b -u "$unit" -o cat --quiet --no-pager |
    awk '/LLVM Profile (Error|Warning):/ {exit 1} $1 == "SP_PID1_EXIT" {print}')
  mapfile -t rows <<< "$lines"
  test "${#rows[@]}" = "$expected"
  local i
  for ((i=0; i<expected; i++)); do
    exits[$role-$((i+1))]=${rows[i]}
  done
}
record_role() {
  local role=$1 ordinal=$2 expected_pid=$3 expected_id=$4 marker=$5
  local tag unit pid id result code status extra terminal=clean digest
  read -r tag unit pid id result code status extra <<< "${exits[$role-$ordinal]}"
  [[ $tag == SP_PID1_EXIT && -z $extra ]]
  [[ $pid =~ ^[1-9][0-9]{0,8}$ && $pid -gt 1 ]]
  [[ $id =~ ^[0-9a-f]{32}$ && $id != 00000000000000000000000000000000 ]]
  [[ ! -v owners[$pid] && ! -v invocations[$id] ]]
  if [[ $expected_pid != - ]]; then
    [[ $pid == "$expected_pid" && $id == "$expected_id" ]]
  fi
  if [[ $role == client ]]; then
    [[ $unit == "$prod" ]]
    test "$(journalctl -b --quiet --no-pager -o cat "_PID=$pid" "MESSAGE=$marker")" = "$marker"
  else
    [[ $role == companion && $unit == "$speech" ]]
  fi
  if [[ $profile_case-$role-$ordinal == memory-companion-1 ]]; then
    [[ $result:$code:$status == signal:killed:KILL ]]
    terminal=killed
  else
    [[ $result:$code:$status == success:exited:0 ]]
  fi
  owners[$pid]=$role-$terminal
  invocations[$id]=$pid
  digest=$(sha256sum "$p/$role" | cut -d' ' -f1)
  [[ $digest =~ ^[a-f0-9]{64}$ ]]
  printf '%s\t%s\t%s\t%s\t%s\t%s\t%s\n' \
    "$profile_case" "$role" "$ordinal" "$pid" "$id" "$terminal" "$digest" >> "$profiles/receipts.tsv"
  printf 'SP_PROFILE_ROLE %s %s %s %s %s %s %s\n' \
    "$profile_case" "$role" "$ordinal" "$pid" "$id" "$terminal" "$digest"
}

archive_profiles() {
  local expected_count=$1
  # The memory fixture also executes the client as a helper in the companion
  # cgroup. Only proven helper PIDs can leave a non-service profile in scratch.
  shopt -s nullglob dotglob
  for role in client companion; do
    leaf=$profiles/$profile_case-$role
    test "$(LC_ALL=C stat -c '%F:%u:%g:%a' "$leaf")" = "directory:$uid:$gid:700"
    for file in "$leaf"/*; do
      name=${file##*/}
      [[ $name =~ ^$profile_case-$role-([1-9][0-9]{0,8})-[0-9]{1,20}_0[.]profraw$ ]]
      pid=${BASH_REMATCH[1]}
      [[ -f $file && ! -L $file ]]
      test "$(stat -c '%u:%g:%a:%h' "$file")" = "$uid:$gid:600:1"
      test "$(stat -c %s "$file")" -le 33554432
      case ${owners[$pid]-} in
        "$role-clean")
          test -s "$file"
          install -m0600 -- "$file" "$profiles/out/$name"
          cmp -- "$file" "$profiles/out/$name"
          owners[$pid]=collected ;;
        "$role-killed")
          test ! -s "$file"
          owners[$pid]=empty ;;
        companion-helper)
          [[ $profile_case == memory && $role == companion ]]
          owners[$pid]=empty ;;
        *) exit 1 ;;
      esac
    done
  done
  for owner in "${owners[@]}"; do
    case $owner in
      collected|companion-killed|companion-helper|empty) ;;
      *) exit 1 ;;
    esac
  done
  (
    cd "$profiles/out"
    files=(*.profraw)
    test "${#files[@]}" = "$expected_count"
    install -m0600 -- "$profiles/receipts.tsv" receipts.tsv
    tar --format=ustar --numeric-owner --owner=0 --group=0 --mode=0600 \
        --no-recursion -cf "$profile_archive.next" receipts.tsv "${files[@]}"
  )
  mv -T "$profile_archive.next" "$profile_archive"
  sync "$profile_archive"
  archive_sha=$(sha256sum "$profile_archive" | cut -d' ' -f1)
  printf 'SP_PROFILE_ARCHIVE %s %s %s\n' "$profile_case" "$profile_nonce" "$archive_sha"
}
