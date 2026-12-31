#!/bin/sh
# The Linux viewer's serving loop, end to end: system SSH to a disposable Docker
# guest with Xvfb, the pinned x11-bridge agent and a fixture app. The window
# layer is the fake, so nothing appears on this desktop.
#
#   tests/linux-viewer/run.sh [AGENT]
#
# AGENT is a static x11-bridge-agent for Docker's architecture; without one it is
# built by scripts/build-guest-binaries. OMS_E2E_NAME prefixes the container and
# image (default oms-68).
set -eu
cd "$(dirname "$0")/../.."
root=$PWD
. scripts/blood-env
export BLOOD_CC="$root/scripts/linux-cc"
# Nor a notification: nothing here may reach the desktop.
unset DISPLAY WAYLAND_DISPLAY DBUS_SESSION_BUS_ADDRESS
name=${OMS_E2E_NAME:-oms-68}
umask 077
# Short, for the control socket's path.
work=$(mktemp -d "${OMS_E2E_TMPDIR:-${TMPDIR:-/tmp}}/e2e.XXXXXX")
container="$name-guest-$$"
runner=
cleanup() {
    status=$?
    if [ -n "$runner" ]; then kill "$runner" 2>/dev/null || true; fi
    ssh -S "$work/config.sock" -O exit guest 2>/dev/null || true
    docker rm -f "$container" >/dev/null 2>&1 || true
    rm -rf "$work"
    exit $status
}
trap cleanup EXIT
trap 'exit 1' INT TERM

agent=${1:-}
if [ -z "$agent" ]; then
    scripts/build-guest-binaries "$work/guest"
    agent="$work/guest/x11-bridge-agent"
fi
docker build -q -t "$name-fixture" tests/linux-viewer >/dev/null
ssh-keygen -q -t ed25519 -N '' -f "$work/client"
docker run -d --name "$container" -p 127.0.0.1::2222 --entrypoint sleep "$name-fixture" 900 >/dev/null
docker cp "$work/client.pub" "$container:/tmp/client.pub"
docker cp tests/linux-viewer/fixture.c "$container:/tmp/fixture.c"
docker cp "$agent" "$container:/tmp/x11-bridge-agent"
docker exec -i "$container" sh -eu <<'LINUX'
cc /tmp/fixture.c -o /usr/local/bin/oms68-fixture -lX11
install -m755 /tmp/x11-bridge-agent /usr/local/bin/x11-bridge-agent
install -d -o bridge -g bridge -m700 /home/bridge/.ssh
install -o bridge -g bridge -m600 /tmp/client.pub /home/bridge/.ssh/authorized_keys
install -d /usr/share/applications /run/sshd
passwd -d bridge >/dev/null
ssh-keygen -q -t ed25519 -N '' -f /tmp/host
cookie=$(od -An -N16 -tx1 /dev/urandom | tr -d ' \n')
su bridge -c "touch ~/.Xauthority && chmod 600 ~/.Xauthority && xauth add :9 . $cookie"
su bridge -c 'Xvfb :9 -auth "$HOME/.Xauthority" -nolisten tcp -screen 0 1024x768x24' >/tmp/xvfb.log 2>&1 &
cat > /usr/share/applications/oms68-fixture.desktop <<'ENTRY'
[Desktop Entry]
Type=Application
Name=oms68 fixture
StartupWMClass=oms68-fixture
Exec=/usr/local/bin/oms68-fixture
ENTRY
/usr/sbin/sshd -p 2222 -h /tmp/host -o UsePAM=no -o PasswordAuthentication=no -o KbdInteractiveAuthentication=no -o AuthenticationMethods=publickey -o AllowUsers=bridge -o PermitRootLogin=no -o DisableForwarding=yes -o 'SetEnv=DISPLAY=:9'
LINUX
port=$(docker port "$container" 2222/tcp | cut -d: -f2)
printf '[127.0.0.1]:%s ' "$port" > "$work/known_hosts"
docker exec "$container" cat /tmp/host.pub >> "$work/known_hosts"
cat > "$work/config" <<CONFIG
Host guest
    HostName 127.0.0.1
    User bridge
    Port $port
    IdentityFile "$work/client"
    IdentitiesOnly yes
    IdentityAgent none
    UserKnownHostsFile "$work/known_hosts"
    GlobalKnownHostsFile /dev/null
    ProxyCommand /bin/sh -c 'test ! -e "$work/offline" && exec socat - TCP:%h:%p'
CONFIG
printf 'guest\n' > "$work/target.local"
export OMSUBSYS_CONFIG="$work/target.local" OMSUBSYS_FIXTURE_SSH_CONFIG="$work/config"
export OMSUBSYS_VIEWER_E2E="$container" OMSUBSYS_VIEWER_E2E_DIR="$work"
# The viewer's lock, socket and desktop entry stay out of the user's folders.
export XDG_RUNTIME_DIR="$work/run" XDG_DATA_HOME="$work/data" XDG_CACHE_HOME="$work/cache"
mkdir "$XDG_RUNTIME_DIR" "$XDG_DATA_HOME" "$XDG_CACHE_HOME"

cd src
# The program itself, for a second launch.
# The cache is a new one, so it has no packages yet.
"$BLOOD" pkg fetch >/dev/null
"$BLOOD" build linviewer.main -o "$work/omsubsys-viewer" >/dev/null
export OMSUBSYS_VIEWER_E2E_BIN="$work/omsubsys-viewer"
echo '== scenarios'
"$BLOOD" test linviewer -k 'end to end' --show-output --timeout 180

echo '== replaced windows and lost watches'
"$BLOOD" test linviewer -k 'guest scenarios' --show-output --timeout 180

echo '== killed viewer'
: > "$work/hold"
"$BLOOD" test linviewer -k 'a viewer held open' --show-output --timeout 180 >"$work/held.log" 2>&1 &
runner=$!
for _ in $(seq 1 600); do
    [ -e "$work/ready" ] && break
    kill -0 "$runner" 2>/dev/null || break
    sleep 0.2
done
[ -e "$work/ready" ] || { cat "$work/held.log"; echo 'The viewer never opened its windows.' >&2; exit 1; }
# The viewer is the parent of the ssh clients that are not the control master.
clients() { pgrep -f -- "-F $work/config .*(attach-app|desktop)" || true; }
before=$(clients | wc -l)
viewer=$(ps -o ppid= -p "$(clients | head -1)" | tr -d ' ')
# Not `--keep`: the agent leaves that one with the app for as long as it runs.
agents() { docker exec "$container" pgrep -c -f 'x11-bridge-agent --[^k]' || true; }
echo "before: $before ssh clients here, $(agents) agents in the guest"
[ "$before" -ge 3 ]
kill -KILL "$viewer"
for _ in $(seq 1 50); do
    [ -z "$(clients)" ] && [ "$(agents)" = 0 ] && break
    sleep 0.2
done
echo "after: $(clients | wc -l) ssh clients here, $(agents) agents in the guest"
echo "left of this run: $(pgrep -af -- "$work" | grep -v 'run.sh' | sed 's/ -o.*//' || true)"
[ -z "$(clients)" ] && [ "$(agents)" = 0 ]
docker exec "$container" pgrep -f /usr/local/bin/oms68-fixture >/dev/null
echo 'ok: nothing left behind, and the guest app still runs'
