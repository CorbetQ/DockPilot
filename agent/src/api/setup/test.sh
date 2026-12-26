#!/bin/sh
# Exercise the exact installer control flow with a disposable, unprivileged
# filesystem and mocked account/systemd commands. Never invoke it as root.
set -eu
[ "$(id -u)" != 0 ] || { echo "Test réservé à un compte sans privilèges." >&2; exit 1; }
umask 077
installer=$(dirname "$0")/install.sh
sh -n "$installer"
base=$(mktemp -d)
export base
trap 'rm -rf -- "$base"' EXIT
cd_path=$base/usr/local/lib/dockpilot-api
units=$base/etc/systemd/system
state=$base/var/lib/dockpilot-api
mkdir -p "$base/run/systemd/system" "$base/var/lib" "$base/usr/local/lib" "$units"
chmod 0755 "$units" "$base/run" "$base/usr/local/lib" "$base/var/lib"
cat > "$base/mock-install" <<'STUBS'
set -eu
id() {
    case "$*" in
        -u) echo 0 ;;
        '-u dockpilot-api') command id -u ;;
        '-g dockpilot-api') command id -g ;;
        '-G dockpilot-api') command id -g; if [ -e "$base/extra-group" ]; then echo 109; fi ;;
        '-gn dockpilot-api') echo dockpilot-api ;;
        *) exit 98 ;;
    esac
}
stat() {
    if [ "$2" = %u ]; then echo 0; else command stat "$@"; fi
}
getent() {
    [ -f "$base/user" ] || return 2
    echo 'dockpilot-api:x:999:999::/nonexistent:/usr/sbin/nologin'
}
useradd() { touch "$base/user"; }
userdel() { rm -f -- "$base/user"; }
install() {
    if [ "$1 $2 $3" = "-d -m 0700" ]; then
        command install -d -m 0700 -- "$9"
    else
        command install "$@"
    fi
}
runuser() { shift 3; "$@"; }
sleep() { :; }
systemctl() {
    printf '%s\n' "$*" >> "$base/calls"
    case "$1" in
        start) [ ! -e "$base/fail-start" ] || { rm -f "$base/fail-start"; return 1; }
               touch "$base/active" ;;
        is-active) [ -e "$base/active" ] ;;
        stop) rm -f "$base/active" ;;
        daemon-reload|enable|disable) : ;;
        *) exit 97 ;;
    esac
}
STUBS
sed -e 's|^code=/|code=$base/|' -e 's|^identity=/|identity=$base/|' \
    -e 's|^units=/|units=$base/|' -e 's|^runtime=/|runtime=$base/|' \
    "$installer" >> "$base/mock-install"
cat > "$base/agent" <<'AGENT'
#!/bin/sh
set -eu
d=$base/var/lib/dockpilot-api
case "$1" in
    api-init) test ! -e "$d/auth.json"; echo "salted verifier" > "$d/auth.json"
              touch "$d/cert.der" "$d/key.der"
              echo '{"user":"admin","pin":"sample","password":"fixture-only"}' ;;
    api-info) test -f "$d/auth.json"; echo '{"user":"admin","pin":"sample","password":null}' ;;
    *) exit 96 ;;
esac
AGENT
run() {
    /bin/sh -eu -s -- "$base/agent" "$1" < "$base/mock-install" > "$base/response" 2> "$base/errors"
}
denied() {
    if run "$1"; then echo "Refus attendu." >&2; exit 1; fi
    test ! -s "$base/response"
}
addr=192.168.3.25:9443
denied "$addr;false"
mkdir "$units/dockpilot-api.service.d"
denied "$addr"
rmdir "$units/dockpilot-api.service.d"
touch "$base/fail-start"
denied "$addr"
test ! -e "$state"
test ! -e "$base/user"
test ! -e "$cd_path"
test ! -e "$units/dockpilot-api.service"
run "$addr" || { cat "$base/errors" >&2; exit 1; }
grep -q 'fixture-only' "$base/response"
if grep -rq 'fixture-only' "$base/errors" "$units" "$state"; then exit 1; fi
test "$(stat -c %a "$cd_path/dockpilot-agent")" = 755
grep -q '^User=dockpilot-api$' "$units/dockpilot-api.service"
grep -q "^ExecStart=.* api-serve $addr$" "$units/dockpilot-api.service"
grep -q '^SocketMode=0600$' "$units/dockpilot-api-observer.socket"
grep -q '^Accept=yes$' "$units/dockpilot-api-observer.socket"
grep -q '^StandardInput=socket$' "$units/dockpilot-api-observer@.service"
grep -q '^StandardOutput=socket$' "$units/dockpilot-api-observer@.service"
grep -q '^ExecStart=.* --api-observe$' "$units/dockpilot-api-observer@.service"
echo 'new verifier' > "$state/auth.json"
echo '# next build' >> "$base/agent"
touch "$base/fail-start"
denied '[fd12::a]:9444'
test -e "$base/active"
grep -q "^ExecStart=.* api-serve $addr$" "$units/dockpilot-api.service"
run '[fd12::a]:9444' || { cat "$base/errors" >&2; exit 1; }
grep -q '"password":null' "$base/response"
grep -Fq 'api-serve [fd12::a]:9444' "$units/dockpilot-api.service"
test "$(cat "$state/auth.json")" = 'new verifier'
if command -v systemd-analyze >/dev/null; then
    mkdir "$base/verify"
    for unit in "$units"/*; do
        sed "s|^ExecStart=/usr/local/lib/|ExecStart=$base/usr/local/lib/|" "$unit" > "$base/verify/${unit##*/}"
    done
    XDG_RUNTIME_DIR="$base" systemd-analyze --user verify --man=no "$base/verify"/*
fi
touch "$base/extra-group"
denied "$addr"
rm "$base/extra-group"
echo '# local edit' >> "$units/dockpilot-api.service"
denied "$addr"
grep -q '^# local edit' "$units/dockpilot-api.service"
test -e "$base/active"
echo 'Installation isolée, restriction du compte, unités, retour arrière et mise à niveau vérifiés.'
