# The Linux side of scripts/try-blood. It is sent over SSH and run by sh as
# `try-host ACTION [TRIAL_ID [take-over]]`. Everything it writes is in one folder
# of the home, ~/.omsubsys-try; nothing outside it is created, changed or
# removed, and in it only the names listed here.
set -eu
umask 077
root="$HOME/.omsubsys-try"
marker="$root/.omsubsys-try-owner"
# What the trial puts there, and what its own server creates at run time.
files="bin/x11-bridge-agent bin/wayland-bridge-agent bin/agent-for-server bin/omsubsys-server libexec/omsubsys-server
h/.local/state/launchpad-server/control.sock h/.local/state/launchpad-server/server.lock versions"
folders="incoming bin libexec h/.local/state/launchpad-server h/.local/state h/.local h"

die() { echo "$*" >&2; exit 1; }
# The last line of an action that changed something. Without it the Mac does not
# take the action as done.
finished() { echo 'omsubsys-try: done'; }

# True if a folder on the way to NAME is a link: it could lead anywhere, such as
# to ~/.local/bin, so nothing is written or removed through it.
through_link() {
    rest=$1 path=$root
    while :; do
        case $rest in */*) ;; *) return 1 ;; esac
        path=$path/${rest%%/*}
        rest=${rest#*/}
        [ ! -L "$path" ] || return 0
    done
}

# An install writes through all of these, so none of them may be a link: a rename
# onto a link to a folder puts the file into that folder.
no_links() {
    for name in .omsubsys-try-owner incoming incoming/bin incoming/libexec incoming/h $folders $files; do
        [ ! -L "$root/$name" ] || die "$root/$name is a link; nothing was installed."
    done
}

# An empty folder holds nothing to lose: an install stopped before its marker.
ours() {
    [ ! -L "$root" ] || die "$root is a link. The trial does not use or remove it."
    [ ! -e "$root" ] || [ -f "$marker" ] || { [ -d "$root" ] && [ -z "$(ls -A "$root")" ]; } ||
        die "$root exists and the trial did not make it."
}

# The marker names the Mac trial folder that installed it.
owner() { cat "$marker" 2>/dev/null || true; }

claimed_by() { # id, "take-over" or nothing
    ours
    found=$(owner)
    [ -z "$found" ] || [ "$found" = "${1:-}" ] || [ "${2:-}" = take-over ] ||
        die 'A trial in another Mac folder installed this. Use that folder (--dir), or --take-over.'
}

# A half-finished upload holds only the trial's names and the checksums.
clean_incoming() {
    for name in $files checksums; do
        through_link "incoming/$name" || rm -f "$root/incoming/$name"
    done
    for name in incoming/bin incoming/libexec incoming/h incoming; do
        through_link "$name" || rmdir "$root/$name" 2>/dev/null || true
    done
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

action=${1:-}
[ $# -eq 0 ] || shift
case $action in
preflight)
    # Reads only.
    echo "arch=$(uname -m)"
    echo "shell=${SHELL##*/}"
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
    for tool in sha256sum tar base64 gio dbus-run-session systemd-run hyprctl gliff-server omarchy-system-lock; do
        command -v "$tool" >/dev/null 2>&1 || echo "missing=$tool"
    done
    installed | while read -r _ path; do echo "installed=$path"; done
    echo "owner=$(owner)"
    ;;
fingerprint)
    installed
    ;;
install)
    # The files come as a tar on standard input.
    claimed_by "$@"
    no_links
    mkdir -p "$root"
    chmod 700 "$root"
    # First, so that undo recognises whatever an interrupted install leaves.
    printf '%s\n' "${1:-}" > "$marker"
    clean_incoming
    [ ! -e "$root/incoming" ] || die "$root/incoming holds something that is not the trial's; nothing was installed."
    mkdir -p "$root/incoming" "$root/bin" "$root/libexec" "$root/h"
    tar -xf - -C "$root/incoming"
    (cd "$root/incoming" && sha256sum --strict --check --quiet checksums) ||
        die 'The upload is incomplete or damaged; nothing was installed. Run it again.'
    for name in $files; do
        if [ -f "$root/incoming/$name" ]; then
            chmod 700 "$root/incoming/$name"
            # A rename: a program that is running keeps its old file. -T: never
            # into a folder, also not one that a link in this place leads to.
            mv -fT "$root/incoming/$name" "$root/$name"
        fi
    done
    clean_incoming
    cat "$root/versions"
    finished
    ;;
stop)
    claimed_by "$@"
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
    claimed_by "$@"
    [ -e "$root" ] || { echo 'Nothing of the trial is on this host.'; exit 0; }
    echo "In $root:"
    (cd "$root" && find . ! -name . | sed 's|^\./|  |')
    trial_processes | while read -r pid program; do echo "  running: $program ($pid)"; done
    ;;
remove)
    claimed_by "$@"
    [ -e "$root" ] || { finished; exit 0; }
    [ -z "$(trial_processes)" ] || die 'Trial programs are still running; nothing was removed.'
    clean_incoming
    for name in $files; do through_link "$name" || rm -f "$root/$name"; done
    # h is the trial server's HOME. What runs there makes folders of its own, such
    # as a cache; the empty ones go with it. Files stay, and are listed.
    [ -L "$root/h" ] || [ ! -d "$root/h" ] || find "$root/h" -mindepth 1 -depth -type d -empty -exec rmdir {} \;
    for name in $folders; do through_link "$name" || rmdir "$root/$name" 2>/dev/null || true; done
    left=$(cd "$root" && find . ! -name . ! -name .omsubsys-try-owner)
    if [ -n "$left" ]; then
        echo "These are not the trial's, so $root stays:" >&2
        echo "$left" >&2
        exit 1
    fi
    rm -f "$marker"
    rmdir "$root"
    echo "Removed $root."
    finished
    ;;
wayland)
    ours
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
