#!/bin/sh
# Embedded by the Linux runner. The caller validates and normalizes a private
# SocketAddr before invoking /bin/sh -eu -s -- BINARY ADDRESS with a clean env.
set -eu
set +x
umask 077
export PATH=/usr/sbin:/usr/bin:/sbin:/bin LC_ALL=C
source_bin=$1
address=$2
account=dockpilot-api
code=/usr/local/lib/dockpilot-api
identity=/var/lib/dockpilot-api
units=/etc/systemd/system
runtime=/run
bin=$code/dockpilot-agent
manifest=$code/managed.sha256
api=dockpilot-api.service
socket=dockpilot-api-observer.socket
observer=dockpilot-api-observer@.service
fail() { echo "$1" >&2; exit 1; }
absent() { [ ! -e "$1" ] && [ ! -L "$1" ]; }
root_path() {
    [ "$(realpath -e -- "$1")" = "$1" ] && [ "$(stat -c %u "$1")" = 0 ] &&
        [ -z "$(find "$1" -maxdepth 0 -perm /022 -print)" ] ||
        fail "Chemin non protégé : $1"
}

render() {
    cat > "$work/$socket" <<'SOCKET'
[Unit]
Description=DockPilot private observation socket

[Socket]
ListenStream=/run/dockpilot-api-observer.sock
SocketUser=dockpilot-api
SocketGroup=dockpilot-api
SocketMode=0600
Accept=yes
MaxConnections=10
RemoveOnStop=yes

[Install]
WantedBy=sockets.target
SOCKET
    cat > "$work/$observer" <<'OBSERVER'
[Unit]
Description=DockPilot single read-only request
After=docker.service

[Service]
Type=exec
User=root
ExecStart=/usr/local/lib/dockpilot-api/dockpilot-agent --api-observe
StandardInput=socket
StandardOutput=socket
StandardError=journal
RuntimeMaxSec=120s
TimeoutStopSec=3s
MemoryMax=512M
TasksMax=96
InaccessiblePaths=-/var/lib/dockpilot-api
OBSERVER
    cat > "$work/$api" <<SERVER
[Unit]
Description=DockPilot read-only TLS API
Requires=dockpilot-api-observer.socket
Wants=network-online.target
After=dockpilot-api-observer.socket network-online.target

[Service]
Type=exec
User=dockpilot-api
Group=dockpilot-api
ExecStart=/usr/local/lib/dockpilot-api/dockpilot-agent api-serve $address
Restart=on-failure
RestartSec=5s
TimeoutStopSec=10s
MemoryMax=384M
TasksMax=24
ReadWritePaths=/var/lib/dockpilot-api
ReadOnlyPaths=/var/lib/dockpilot-api/key.der /var/lib/dockpilot-api/cert.der
InaccessiblePaths=-/run/docker.sock -/run/systemd/private -/run/dbus/system_bus_socket
SERVER
    for service in "$api" "$observer"; do
        cat >> "$work/$service" <<'HARDEN'
UMask=0077
NoNewPrivileges=yes
CapabilityBoundingSet=
ProtectSystem=strict
ProtectHome=yes
PrivateTmp=yes
PrivateDevices=yes
ProtectKernelTunables=yes
ProtectKernelModules=yes
ProtectControlGroups=yes
RestrictAddressFamilies=AF_UNIX AF_NETLINK AF_INET AF_INET6
RestrictNamespaces=yes
RestrictRealtime=yes
RestrictSUIDSGID=yes
LockPersonality=yes
MemoryDenyWriteExecute=yes
LimitCORE=0
HARDEN
    done
    printf '\n[Install]\nWantedBy=multi-user.target\n' >> "$work/$api"
}

verify_account() {
    uid=$(id -u "$account")
    gid=$(id -g "$account")
    [ "$uid" -ne 0 ] && [ "$gid" -ne 0 ] && [ "$(id -G "$account")" = "$gid" ] &&
        [ "$(id -gn "$account")" = "$account" ] &&
        [ "$(getent passwd "$account" | cut -d: -f6-7)" = "/nonexistent:/usr/sbin/nologin" ] ||
        fail "Compte système inattendu ou groupes supplémentaires."
    [ -d "$identity" ] && [ "$(realpath -e -- "$identity")" = "$identity" ] &&
        [ "$(stat -c '%u:%g:%a' "$identity")" = "$uid:$gid:700" ] ||
        fail "Identité de l’API non protégée."
}

# Replace each destination by rename in its own protected directory, including
# when the binary being upgraded is itself the running installer.
replace() {
    pending=$(mktemp "$2.new.XXXXXXXX")
    install -m "$3" -- "$1" "$pending"
    mv -Tf -- "$pending" "$2"
    pending=
}

finish() {
    rc=$?
    trap - EXIT INT TERM HUP
    set +e
    if [ "$rc" -ne 0 ]; then
        if [ "$changed" = yes ]; then
            systemctl stop "$api" "$socket"
            if [ "$fresh" = yes ]; then
                systemctl disable "$api" "$socket"
                rm -f -- "$bin" "$manifest" "$units/$api" "$units/$observer" "$units/$socket"
            else
                for target in "$bin" "$manifest" "$units/$api" "$units/$observer" "$units/$socket"; do
                    cp -p --remove-destination -- "$work/old/${target##*/}" "$target"
                done
            fi
            systemctl daemon-reload
        fi
        if [ "$stopped" = yes ]; then
            if [ "$socket_active" = yes ]; then systemctl start "$socket"; fi
            if [ "$api_active" = yes ]; then systemctl start "$api"; fi
        fi
        if [ "$state_created" = yes ]; then
            rm -f -- "$identity/auth.json" "$identity/key.der" "$identity/cert.der"
            rmdir -- "$identity"
        fi
        if [ "$user_created" = yes ]; then userdel "$account"; fi
        if [ "$code_created" = yes ]; then rmdir -- "$code"; fi
    fi
    if [ -n "$pending" ]; then rm -f -- "$pending"; fi
    rm -rf -- "$work"
    exit "$rc"
}

main() {
    [ "$(id -u)" = 0 ] && [ -d "$runtime/systemd/system" ] || fail "Installation réservée à root avec systemd."
    case "$source_bin" in /*) [ -f "$source_bin" ] || fail "Binaire introuvable." ;; *) fail "Chemin absolu requis." ;; esac
    case "$address" in ''|*[!0-9a-fA-F.:\[\]]*) fail "Adresse invalide." ;; esac
    for unit in "$api" "$socket" "$observer"; do
        absent "$units/$unit.d" || fail "Surcharge systemd locale à vérifier : $unit.d"
    done
    for dir in "$runtime" "$units" "$(dirname "$code")" "$(dirname "$identity")"; do
        [ -d "$dir" ] || fail "Répertoire requis absent : $dir"
        root_path "$dir"
    done
    exec 9<"$units"
    flock -n 9 || fail "Une installation est déjà en cours."
    fresh=yes changed=no stopped=no code_created=no user_created=no state_created=no pending=
    work=$(mktemp -d "$runtime/dockpilot-install.XXXXXXXX")
    trap finish EXIT
    trap 'exit 1' INT TERM HUP
    install -m 0755 -- "$source_bin" "$work/dockpilot-agent"
    render
    set -- "$bin" "$units/$api" "$units/$observer" "$units/$socket"
    if absent "$code"; then
        for path in "$identity" "$runtime/dockpilot-api-observer.sock" "$units/$api" "$units/$observer" "$units/$socket"; do
            absent "$path" || fail "Fichier préexistant : $path"
        done
        if getent passwd "$account" >/dev/null || getent group "$account" >/dev/null; then fail "Nom de compte déjà utilisé."; fi
        install -d -m 0755 -- "$code"
        code_created=yes
        useradd --system --user-group --no-create-home --home-dir /nonexistent --shell /usr/sbin/nologin "$account"
        user_created=yes
        install -d -m 0700 -o "$account" -g "$account" -- "$identity"
        state_created=yes
        verify_account
    else
        fresh=no
        root_path "$code"
        for path in "$manifest" "$@"; do
            [ -f "$path" ] || fail "Installation incomplète."
            root_path "$path"
        done
        sha256sum -- "$@" > "$work/current"
        cmp -s "$work/current" "$manifest" || fail "Fichiers modifiés, remplacement refusé."
        verify_account
        mkdir "$work/old"
        cp -p -- "$manifest" "$@" "$work/old/"
        api_active=no socket_active=no
        if systemctl is-active --quiet "$api"; then api_active=yes; fi
        if systemctl is-active --quiet "$socket"; then socket_active=yes; fi
        stopped=yes
        systemctl stop "$api" "$socket"
    fi
    changed=yes
    replace "$work/dockpilot-agent" "$bin" 0755
    for unit in "$api" "$observer" "$socket"; do replace "$work/$unit" "$units/$unit" 0644; done
    sha256sum -- "$@" > "$work/new"
    replace "$work/new" "$manifest" 0600
    operation=api-info
    if [ "$fresh" = yes ]; then operation=api-init; fi
    # The temporary password never enters a file, an environment variable or argv.
    response=$(runuser -u "$account" -- "$bin" "$operation")
    systemctl daemon-reload
    systemctl start "$socket" "$api"
    sleep 1
    systemctl is-active --quiet "$socket"
    systemctl is-active --quiet "$api"
    systemctl enable "$socket" "$api"
    printf '%s\n' "$response" >&3
}

main 3>&1 >&2 </dev/null
