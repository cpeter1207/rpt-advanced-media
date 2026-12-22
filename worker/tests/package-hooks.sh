#!/bin/sh
# Exercise the generated Debian scripts without access to a service manager.
set -eu
hooks=$1
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
mkdir "$work/bin"
for hook in preinst prerm postinst postrm; do
    file="$hooks/$hook"
    test -f "$file" || continue
    test -x "$file"
    if grep -F 'rpt-advanced.service' "$file"; then
        exit 1
    fi
    sed 's|/run/systemd/system|.|g' "$file" >"$work/$hook"
done
test -s "$work/postinst"
cat >"$work/bin/action" <<'STUB'
#!/bin/sh
set -eu
case "${0##*/} $*" in
    'systemd-sysusers '*) exit 0 ;;
    'systemctl --system daemon-reload') echo reload >>"$trace"; exit 0 ;;
    'systemctl --system show --all '*)
        case "$5" in
            rpt-advanced-speech.service|rpt-advanced-media.service) ;;
            *) echo unknown >>"$trace"; exit 1 ;;
        esac
        echo "$5" >>"$trace"
        load=loaded active=inactive pid=0 job= result=success
        if [ "$5" = "$subject" ]; then
            case "$state" in
                masked) load=masked ;;
                busy) active=active; pid=73 ;;
                queued) job=84 ;;
                failed) result=timeout ;;
                masked-failed) load=masked; result=exit-code ;;
                query-error) exit 1 ;;
            esac
        fi
        printf '%s\n' "LoadState=$load" "ActiveState=$active" "MainPID=$pid" \
            "ControlPID=0" "Job=$job" "Result=$result" ;;
    *) echo "unexpected $*" >>"$trace"; exit 1 ;;
esac
STUB
chmod 755 "$work/bin/action"
for name in systemctl deb-systemd-invoke deb-systemd-helper invoke-rc.d systemd-sysusers; do
    ln -s action "$work/bin/$name"
done
check() {
    : >"$work/actions"
    result=0
    env -i PATH="$work/bin" trace="$work/actions" state="$state" subject="$subject" \
        DPKG_ROOT="${image:-}" DPKG_MAINTSCRIPT_NAME="$1" /bin/sh "$work/$1" "$2" "${5:-}" \
        >"$work/output" 2>&1 || result=$?
    if [ "$result" != "$3" ] || [ "$(cat "$work/actions")" != "$4" ]; then
        echo "Unexpected $1 $2 result $result for $subject ($state)" >&2
        cat "$work/actions" "$work/output" >&2
        exit 1
    fi
}
speech=rpt-advanced-speech.service
media=rpt-advanced-media.service
both="$speech
$media"
subject=$speech
state=busy
for hook in preinst postrm; do
    if [ -f "$work/$hook" ]; then
        check "$hook" upgrade 0 '' 0.1.2
    fi
done
test -s "$work/prerm"
for subject in "$speech" "$media"; do
    expected=$both
    if [ "$subject" = "$speech" ]; then expected=$speech; fi
    for state in busy queued failed masked-failed query-error; do
        check prerm upgrade 0 '' 0.1.3
        check prerm remove 1 "$expected"
        check prerm deconfigure 1 "$expected"
    done
    for state in inactive masked; do
        check prerm remove 0 "$both"
        check prerm deconfigure 0 "$both"
    done
done
state=busy
check prerm failed-upgrade 1 ''
image=/offline check prerm remove 0 ''
image=/offline check postinst configure 0 '' 0.1.1
check postinst configure 0 reload
test ! -s "$work/output"
check postinst configure 0 reload 0.1.1
grep -Fq "updated executables take effect at each worker's next start" "$work/output"
check postinst abort-upgrade 0 '' 0.1.1
echo 'Worker maintenance hooks verified'
