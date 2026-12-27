#!/bin/bash
# Adapt the pinned runtime launcher while leaving its signed bundle intact.
set -euo pipefail

export LAUNCHPAD_RUNTIME_SCRIPTS="$1"
launcher="$1/run-qemu-gpu.sh"
source_line='script_dir=$(cd "$(dirname "$0")" && pwd -P)'
gpu='virtio-gpu-gl-pci,id=omarchy-gpu'
display='  -display "cocoa,gl=on,show-cursor=on,zoom-to-fit=on,full-screen=$full_screen,full-grab=on,immersive=$immersive,swap-opt-cmd=off"'
for required in "$source_line" "$gpu" "$display"; do
    if [[ $(grep -Fc -- "$required" "$launcher") != 1 ]]; then
        echo 'run-qemu-gpu: The installed Omarchy runtime does not match the headless launcher.' >&2
        exit 1
    fi
done
patched=$(sed \
    -e '/^script_dir=/c\
script_dir=$LAUNCHPAD_RUNTIME_SCRIPTS
' \
    -e 's/virtio-gpu-gl-pci,id=omarchy-gpu/virtio-gpu-pci,id=omarchy-gpu/' \
    -e '/^  -display "cocoa,/c\
  -display none
' \
    "$launcher")

/bin/bash -c "$patched" "$launcher" &
vm=$!
# Keep ownership tied to omsubsys's stdin pipe, including when it exits
# unexpectedly. The upstream launcher traps TERM and reaps QEMU and its bridges.
owner=$$
trap 'kill "$vm" 2>/dev/null || true; wait "$vm" || true; exit 0' TERM
(
    IFS= read -r || true
    kill -TERM "$owner" 2>/dev/null || true
) <&0 &
watcher=$!
trap 'kill "$watcher" 2>/dev/null || true' EXIT
wait "$vm"
