# The Linux side of scripts/try-blood. It is sent over SSH and run as
# `sh -c "$(this file)" try-host ACTION`. Everything it writes is in one folder
# of the home, ~/.omsubsys-try; nothing outside it is created, changed or
# removed.
set -eu
umask 077
root="$HOME/.omsubsys-try"
marker="$root/.omsubsys-try-owner"
# What the trial puts there, and what its own server creates at run time.
files="bin/x11-bridge-agent bin/wayland-bridge-agent bin/agent-for-server bin/omsubsys-server libexec/omsubsys-server
h/.local/state/launchpad-server/control.sock h/.local/state/launchpad-server/server.lock versions"
folders="incoming bin libexec h/.local/state/launchpad-server h/.local/state h/.local h"

die() { echo "$*" >&2; exit 1; }

ours() {
    [ ! -L "$root" ] || die "$root is a link. The trial does not use or remove it."
    [ ! -e "$root" ] || [ -f "$marker" ] || die "$root exists and the trial did not make it."
}

# The processes running a program from the trial folder.
trial_processes() {
    real=$(cd "$root" 2>/dev/null && pwd -P) || return 0
    for process in /proc/[0-9]*; do
        program=$(readlink "$process/exe" 2>/dev/null) || continue
        case $program in "$real"/*) echo "${process#/proc/} ${program% (deleted)}" ;; esac
    done
}

desktop_variable() {
    systemctl --user show-environment 2>/dev/null | sed -n "s/^$1=//p" | head -1
}

# A fingerprint of the installed setup, to show that the trial leaves it alone.
installed() {
    for program in "$HOME"/.local/bin/x11-bridge-agent "$HOME"/.local/bin/wayland-bridge-agent \
        "$HOME"/.local/bin/launchpad-server-* "$HOME"/.local/bin/omsubsys-server*; do
        [ -f "$program" ] && sha256sum "$program"
    done
    return 0
}

version_of() { # package, command...
    package=$1
    shift
    found=$(pacman -Q "$package" 2>/dev/null | awk '{print $2}') || found=
    if [ -z "$found" ] && command -v "$1" >/dev/null 2>&1; then
        found=$("$@" 2>&1 | grep -Eo '[0-9]+\.[0-9]+(\.[0-9]+)*' | head -1) || found=
    fi
    printf '%s\n' "$found"
}

case ${1:-} in
preflight)
    # Reads only.
    echo "arch=$(uname -m)"
    xwayland=$(version_of xorg-xwayland Xwayland -version)
    hyprland=$(version_of hyprland Hyprland --version)
    echo "xwayland=$xwayland"
    echo "hyprland=$hyprland"
    signature=$(desktop_variable HYPRLAND_INSTANCE_SIGNATURE)
    if [ -n "$signature" ]; then
        enforced=$(HYPRLAND_INSTANCE_SIGNATURE=$signature hyprctl getoption ecosystem:enforce_permissions 2>/dev/null |
            sed -n 's/^int: //p') || enforced=
        echo "session=hyprland"
        echo "enforce_permissions=${enforced:-0}"
    else
        echo "session=none"
    fi
    for tool in sha256sum tar gio dbus-run-session systemd-run hyprctl gliff-server omarchy-system-lock; do
        command -v "$tool" >/dev/null 2>&1 || echo "missing=$tool"
    done
    installed | while read -r _ path; do echo "installed=$path"; done
    if [ -f "$marker" ]; then echo "trial=present"; else echo "trial=absent"; fi
    ;;
fingerprint)
    installed
    ;;
install)
    # The files come as a tar on standard input.
    ours
    mkdir -p "$root"
    chmod 700 "$root"
    # First, so that undo recognises whatever an interrupted install leaves.
    : > "$marker"
    rm -rf "$root/incoming"
    mkdir -p "$root/incoming" "$root/bin" "$root/libexec" "$root/h"
    tar -xf - -C "$root/incoming"
    (cd "$root/incoming" && sha256sum --strict --check --quiet checksums) ||
        die 'The upload is incomplete or damaged; nothing was installed. Run it again.'
    for name in $files; do
        if [ -f "$root/incoming/$name" ]; then
            chmod 700 "$root/incoming/$name"
            # A rename: a program that is running keeps its old file.
            mv -f "$root/incoming/$name" "$root/$name"
        fi
    done
    rm -rf "$root/incoming"
    cat "$root/versions"
    ;;
stop)
    ours
    for signal in TERM KILL; do
        found=$(trial_processes)
        [ -n "$found" ] || break
        echo "$found" | while read -r pid program; do
            echo "Stopping $program ($pid) with $signal"
            kill -s "$signal" "$pid" 2>/dev/null || true
        done
        sleep 2
    done
    ;;
list)
    ours
    [ -e "$root" ] || { echo 'Nothing of the trial is on this host.'; exit 0; }
    echo "In $root:"
    (cd "$root" && find . ! -name . | sed 's|^\./|  |')
    trial_processes | while read -r pid program; do echo "  running: $program ($pid)"; done
    ;;
remove)
    ours
    [ -e "$root" ] || exit 0
    [ -z "$(trial_processes)" ] || die 'Trial programs are still running; nothing was removed.'
    # A half-finished upload holds only the names above and the checksums.
    for name in $files checksums; do rm -f "$root/incoming/$name"; done
    for name in incoming/bin incoming/libexec incoming/h; do rmdir "$root/$name" 2>/dev/null || true; done
    for name in $files; do rm -f "$root/$name"; done
    for name in $folders; do rmdir "$root/$name" 2>/dev/null || true; done
    left=$(cd "$root" && find . ! -name . ! -name .omsubsys-try-owner)
    if [ -n "$left" ]; then
        echo "These are not the trial's, so $root stays:" >&2
        echo "$left" >&2
        exit 1
    fi
    rm -f "$marker"
    rmdir "$root"
    echo "Removed $root."
    ;;
wayland)
    ours
    shift
    agent="$root/bin/wayland-bridge-agent"
    [ -x "$agent" ] || die 'The trial is not installed on this host.'
    export XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"
    display=$(desktop_variable WAYLAND_DISPLAY)
    signature=$(desktop_variable HYPRLAND_INSTANCE_SIGNATURE)
    [ -n "$display" ] && [ -n "$signature" ] || die 'No Hyprland session was found on this host.'
    # Without --allow-input the agent only reads.
    exec "$agent" --wayland-display "$display" --instance "$signature" "$@"
    ;;
*)
    die 'Unknown action.'
    ;;
esac
