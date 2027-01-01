# shellcheck shell=bash
# Shared by the QEMU tests. The caller sets `out` (the build output directory)
# and `work` (a scratch directory under it).
fail() { echo "vm-image test: $*" >&2; exit 1; }
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
. "$here/../pins"
ovmf_code=${OVMF_CODE:-/usr/share/edk2/x64/OVMF_CODE.4m.fd}
ovmf_vars=${OVMF_VARS:-/usr/share/edk2/x64/OVMF_VARS.4m.fd}
port=${VM_TEST_PORT:-12322}

# mtools, from the host or from a container.
mtool() {
    if command -v "$1" >/dev/null; then
        MTOOLS_SKIP_CHECK=1 "$@"
        return
    fi
    printf 'FROM debian:bookworm-slim\nRUN apt-get update && apt-get install -y --no-install-recommends mtools\n' |
        docker build -q -t omsubsys-vm-test-mtools - >/dev/null
    docker run --rm --network none --user "$(id -u):$(id -g)" -v "$work:$work" \
        -e MTOOLS_SKIP_CHECK=1 omsubsys-vm-test-mtools "$@"
}

# make_media VHDX DIRECTORY: a one-partition FAT disk labelled OMSSEED holding
# DIRECTORY's files, as the Hyper-V backend would attach it.
make_media() {
    local media=$1 dir=$2 raw=$1.raw
    truncate -s 16M "$raw"
    printf 'label: dos\nstart=2048, type=c\n' | sfdisk -q "$raw" >/dev/null
    mkfs.vfat --offset 2048 -n OMSSEED "$raw" $((15 * 1024)) >/dev/null
    mtool mcopy -i "$raw@@1M" "$dir"/* ::/
    qemu-img convert -f raw -O vhdx "$raw" "$media"
    rm -f "$raw"
}

# media_files VHDX: the names left on the seed media.
media_files() {
    local raw=$1.raw
    qemu-img convert -f vhdx -O raw "$1" "$raw"
    mtool mdir -b -i "$raw@@1M" ::/
    rm -f "$raw"
}

# make_seed DIRECTORY USER: a throwaway seed, its client key and its pin.
make_seed() {
    local dir=$1 user=$2 hash
    mkdir -p "$dir/media"
    ssh-keygen -q -t ed25519 -N '' -C vm-test-client -f "$dir/client"
    ssh-keygen -q -t ed25519 -N '' -C vm-test-host -f "$dir/media/ssh_host_ed25519_key"
    mv "$dir/media/ssh_host_ed25519_key.pub" "$dir/host.pub"
    openssl rand -hex 16 >"$dir/password"
    hash=$(openssl passwd -6 -stdin <"$dir/password")
    # The hash goes on stdin, not on a command line.
    python3 -I -c '
import json, pathlib, sys, uuid
dir, user, digest = pathlib.Path(sys.argv[1]), sys.argv[2], sys.stdin.read().strip()
line = lambda name: " ".join((dir / name).read_text().split()[:2])
seed = {"schema_version": 1, "provisioning_id": str(uuid.uuid4()),
        "guest": {"username": user, "hostname": "oms-test", "authorized_ssh_public_key": line("client.pub")},
        "sudo": {"scheme": "sha512-crypt", "password_hash": digest},
        "sshd": {"enabled": True, "password_authentication": False, "permit_root_login": False},
        "guest_host_key": {"algorithm": "ssh-ed25519", "public_key": line("host.pub"),
                           "private_key_file": "ssh_host_ed25519_key"}}
(dir / "media" / "seed.json").write_text(json.dumps(seed, indent=2) + "\n")
' "$dir" "$user" <<<"$hash"
    cp "$dir/media/seed.json" "$dir/seed.json"
    printf '[127.0.0.1]:%s %s\n' "$port" "$(cut -d' ' -f1,2 "$dir/host.pub")" >"$dir/known_hosts"
}

# overlay FILE: a scratch disk over the built VHDX, which stays untouched.
overlay() { qemu-img create -q -f qcow2 -F vhdx -b "$image" "$1"; }

# make_iso ISO DIRECTORY: the same files on read-only media, which is refused.
make_iso() { bsdtar -cf "$1" --format=iso9660 --options volume-id=OMSSEED -C "$2" .; }

# media_holds VHDX FILE: any line of FILE is somewhere on the raw disk, in a file
# or not. 0 yes, 1 no.
media_holds() {
    local raw=$1.raw status=0
    [[ -s $2 ]] || fail "nothing to look for in $2"
    qemu-img convert -f vhdx -O raw "$1" "$raw" || fail "cannot read $1"
    grep -aqF -f "$2" "$raw" || status=$?
    rm -f "$raw"
    [[ $status -le 1 ]] || fail "cannot search $1"
    return "$status"
}

# start_vm DIRECTORY DISK [SEED_VHDX_OR_ISO]: UEFI without Secure Boot and with empty
# variables (so the disk boots by the fallback path, as in a new Hyper-V VM), a
# display with no 3D, no window, SSH on loopback only.
start_vm() {
    local dir=$1 disk=$2 seed=${3:-}
    local -a extra=()
    local format=vhdx
    [[ $seed != *.iso ]] || format=raw
    [[ -z $seed ]] || extra=(-drive "file=$seed,format=$format,if=none,id=seed" -device virtio-blk-pci,drive=seed)
    # Other disks, attached ahead of the system disk so that it is not the first.
    local -a before=()
    local other i=0
    for other in ${VM_OTHER_DISKS:-}; do
        before+=(-drive "file=$other,format=raw,if=none,id=other$i" -device "virtio-blk-pci,drive=other$i")
        i=$((i + 1))
    done
    [[ -f $dir/vars.fd ]] || cp "$ovmf_vars" "$dir/vars.fd"
    [[ -z $(ss -ltnH "sport = :$port") ]] || fail "port $port is in use"
    qemu-system-x86_64 -name omsubsys-vm-test -machine q35,accel=kvm -cpu host -smp 4 -m 6G \
        -drive "if=pflash,format=raw,readonly=on,file=$ovmf_code" \
        -drive "if=pflash,format=raw,file=$dir/vars.fd" \
        "${before[@]}" \
        -drive "file=$disk,format=qcow2,if=none,id=os" -device virtio-blk-pci,drive=os,bootindex=1 \
        "${extra[@]}" \
        -vga none -device bochs-display \
        -netdev "user,id=net0,hostfwd=tcp:127.0.0.1:$port-:22" -device virtio-net-pci,netdev=net0 \
        -device virtio-rng-pci -display none -parallel none \
        -serial "file:$dir/serial.log" -monitor "unix:$dir/monitor.sock,server=on,wait=off" \
        -daemonize -pidfile "$dir/vm.pid"
}

vm_running() { [[ -f $1/vm.pid ]] && kill -0 "$(cat "$1/vm.pid")" 2>/dev/null; }

# wait_off DIRECTORY SECONDS
wait_off() {
    local i
    for ((i = 0; i < $2; i++)); do
        vm_running "$1" || return 0
        sleep 1
    done
    return 1
}

# monitor DIRECTORY COMMAND
monitor() {
    python3 -I -c 'import socket,sys,time
s=socket.socket(socket.AF_UNIX); s.connect(sys.argv[1]); time.sleep(0.2); s.sendall((sys.argv[2] + "\n").encode()); time.sleep(0.5)' \
        "$1/monitor.sock" "$2"
}

stop_vm() {
    local dir=$1
    vm_running "$dir" || return 0
    # The ACPI power button. Omarchy ignores it until someone is logged in, and
    # Hyper-V's shutdown service is a different path, which no test here covers.
    monitor "$dir" system_powerdown || true
    wait_off "$dir" 60 && return 0
    echo "vm-image test: guest ignored the power button; stopping QEMU" >&2
    kill "$(cat "$dir/vm.pid")"
    wait_off "$dir" 10
}

# cut_power DIRECTORY: have the guest sync what it has written, then stop QEMU.
cut_power() {
    monitor "$1" 'sendkey alt-sysrq-s' || fail 'cannot reach the QEMU monitor'
    sleep 5
    kill "$(cat "$1/vm.pid")"
    wait_off "$1" 10
}

# guest_refuses_ssh: the guest is answering the network and nothing listens on
# port 22. A hung guest, or one with the port still firewalled, stays silent.
guest_refuses_ssh() {
    python3 -I -c 'import socket, sys
s = socket.create_connection(("127.0.0.1", int(sys.argv[1])), timeout=10)
try:
    sys.exit(0 if s.recv(1) == b"" else 1)
except ConnectionResetError:
    sys.exit(0)
except TimeoutError:
    sys.exit(2)' "$port"
}

# vm_ssh SEED_DIRECTORY USER COMMAND: exactly the contract's connection options.
vm_ssh() {
    local dir=$1 user=$2
    shift 2
    ssh -F /dev/null -p "$port" -o StrictHostKeyChecking=yes -o "UserKnownHostsFile=$dir/known_hosts" \
        -o GlobalKnownHostsFile=/dev/null -o HostKeyAlgorithms=ssh-ed25519 -o UpdateHostKeys=no \
        -o IdentityAgent=none -o IdentitiesOnly=yes -o BatchMode=yes -o ConnectTimeout=8 \
        -i "$dir/client" "$user@127.0.0.1" "$@"
}

wait_ssh() {
    local dir=$1 user=$2 i
    for ((i = 0; i < 90; i++)); do
        vm_ssh "$dir" "$user" true 2>/dev/null </dev/null && return 0
        sleep 2
    done
    return 1
}

# inspect DIRECTORY DISK FORMAT SCRIPT [writable]: run SCRIPT as root in the
# ISO's live system, with DISK attached, read-only unless "writable"; what it
# writes to /run/report is left in DIRECTORY/report.
inspect() {
    local dir=$1 disk=$2 format=$3 script=$4 iso=$out/inputs/$iso_name readonly=on
    [[ ${5:-} != writable ]] || readonly=off
    mkdir -p "$dir/drive" "$dir/report"
    cp "$script" "$dir/drive/run"
    bsdtar -cf "$dir/drive.iso" --format=iso9660 --options volume-id=OMSBUILD -C "$dir/drive" .
    bsdtar -xOf "$iso" arch/boot/x86_64/vmlinuz-linux-omarchy >"$dir/vmlinuz"
    bsdtar -xOf "$iso" arch/boot/x86_64/initramfs-linux-omarchy.img >"$dir/initrd"
    truncate -s 32M "$dir/report.tar"
    timeout 240 qemu-system-x86_64 -machine q35,accel=kvm -cpu host -smp 4 -m 6G -display none -monitor none -nic none \
        -drive "file=$disk,format=$format,if=none,id=os,readonly=$readonly" -device virtio-blk-pci,drive=os,serial=omsimage \
        -drive "file=$dir/report.tar,format=raw,if=none,id=rep" -device virtio-blk-pci,drive=rep,serial=omsreport \
        -drive "file=$iso,media=cdrom,readonly=on,format=raw" -drive "file=$dir/drive.iso,media=cdrom,readonly=on,format=raw" \
        -serial "file:$dir/serial.log" -kernel "$dir/vmlinuz" -initrd "$dir/initrd" \
        -append "archisobasedir=arch archisosearchuuid=$iso_uuid copytoram=n console=ttyS0 systemd.run=\"/usr/bin/bash -c 'mkdir -p /run/oms /run/report && mount -o ro /dev/disk/by-label/OMSBUILD /run/oms && bash /run/oms/run; tar -C /run/report -cf /dev/disk/by-id/virtio-omsreport .'\" systemd.run_success_action=poweroff systemd.run_failure_action=poweroff"
    tar -xf "$dir/report.tar" -C "$dir/report"
}
