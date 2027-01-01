
set -eu
revision=$1
case "$revision" in
    .|..|*[!a-zA-Z0-9._-]*) echo 'Invalid guest server revision.' >&2; exit 1 ;;
esac
case "$(uname -m)" in
    aarch64|x86_64) arch=$(uname -m) ;;
    *) echo 'Bundled launch agents support ARM64 and x86-64 Linux.' >&2; exit 1 ;;
esac
agent="x11-bridge-agent-$arch"
dir="$HOME/.local/bin"
mkdir -p "$dir"
work=$(mktemp -d "$dir/.launchpad-install.XXXXXX")
trap 'rm -rf -- "$work"' EXIT
cat > "$work/bundle.tar"
tar -xOf "$work/bundle.tar" "$agent" > "$work/agent"
test -s "$work/agent"
chmod 755 "$work/agent"
# The Wayland agent is verified before anything is replaced. A bundle built
# without it still installs the rest.
wayland="wayland-bridge-agent-$arch"
tar -tf "$work/bundle.tar" > "$work/names"
if grep -qxF "$wayland" "$work/names"; then
    tar -xOf "$work/bundle.tar" "$wayland" > "$work/$wayland"
    tar -xOf "$work/bundle.tar" "$wayland.sha256" > "$work/$wayland.sha256"
    (cd "$work" && sha256sum --strict --check "$wayland.sha256")
    chmod 755 "$work/$wayland"
fi
if [ -n "$revision" ]; then
    server="omsubsys-server-$arch"
    tar -xOf "$work/bundle.tar" "$server" > "$work/$server"
    tar -xOf "$work/bundle.tar" "$server.sha256" > "$work/$server.sha256"
    (cd "$work" && sha256sum --strict --check "$server.sha256")
    chmod 755 "$work/$server"
    mv -f "$work/$server" "$dir/launchpad-server-$revision"
fi
# Before the X11 agent, which runs it.
if [ -f "$work/$wayland" ]; then mv -f "$work/$wayland" "$dir/wayland-bridge-agent"; fi
mv -f "$work/agent" "$dir/x11-bridge-agent"
# A VM may lose power right after setup says it is ready: without this the
# filesystem may still hold the agents only in memory.
sync -f "$dir" || sync
