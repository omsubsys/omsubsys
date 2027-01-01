# x86-64 Omarchy VM image for Hyper-V

The x64 half of OMS-4: a dynamic VHDX meant to boot as a Hyper-V generation 2
guest. It has been booted under QEMU/KVM only. It has **not** been booted on
Hyper-V, and nothing here covers ARM64.

## Build

On an x86-64 Linux host with KVM: `qemu-system-x86_64`, `qemu-img`, OVMF
(`edk2-ovmf`), `bsdtar`, `gpg`, `curl` and Python 3. No root on the host. The
build needs about 30 GB of disk.

```sh
scripts/vm-image/build OUTPUT_DIRECTORY
scripts/vm-image/test/boot-test OUTPUT_DIRECTORY --keep   # also needs docker or mtools
scripts/vm-image/test/bridge-test OUTPUT_DIRECTORY        # needs docker and network access
scripts/vm-image/test/grow-test OUTPUT_DIRECTORY          # also needs docker or mtools
python3 scripts/vm-image/test/test_first_boot.py          # anywhere; CI runs it
```

`--keep` leaves the seeded VM running on `127.0.0.1:12322` for the bridge test.
Stop it afterwards with `kill "$(cat OUTPUT_DIRECTORY/test/seeded/vm.pid)"`.

`scripts/vm-image/pins` fixes every input. The ISO is checked against its
SHA-256 and the Omarchy signing key; the two extra packages (`hyperv` and
`xorg-xdpyinfo`) against their SHA-256 and the Arch signatures. The installer
runs in a QEMU guest with no network, from the ISO's own package mirror.

Next to the image the build writes `*.provenance.json` (inputs, script hashes,
source commit, tool versions, image hash), `*.packages.txt` and
`*.licenses.tsv`.

Builds are repeatable, with the same inputs and package list, but not
bit-identical: filesystem identifiers and timestamps differ.

## What Hyper-V needs

| Setting | Value |
| --- | --- |
| Generation | 2 (UEFI) |
| Secure Boot | **Off.** The boot loader and kernel image are unsigned. |
| Disk | The VHDX on the SCSI controller. It is 64 GiB virtual, about 5 GB on disk. 64 GiB is the smallest disk it supports; make it larger and the guest fills it. |
| Seed media | A second VHDX, see below. |
| Memory | Tested with 6 GiB and 4 virtual CPUs. The minimum was not measured. |
| Network | Any switch the host can reach the guest on. The guest uses DHCP. |
| Integration services | Data Exchange, Shutdown, Time Synchronization and Backup. The client is expected to read the IPv4 address through Data Exchange; none of this has been tried on Hyper-V. |

Graphics are software rendered (llvmpipe) on a single virtual display, so no
GPU is needed.

## Disk size

The image's virtual disk is 64 GiB, which is also the smallest disk it supports:
the host must not shrink it. The host may enlarge the VHDX while the VM is off,
before the first boot or at any later time. At boot, before first boot seeding
and whether or not there is a seed, the guest moves the backup GPT to the new
end, grows the root partition and grows btrfs to match. With nothing to grow it
writes nothing.

- Only the disk that `/` is mounted from is touched.
- Power lost at any point is recovered on a later boot. If it tears the primary
  GPT, the firmware restores it from the backup. That was seen with OVMF; it has
  not been tried with Hyper-V's firmware.
- A failure is logged as `grow-root: failed …` (`journalctl -u
  omsubsys-grow-root`) and stops neither boot nor provisioning. It is not
  signalled to the host.

## Seed media

[The first boot contract](contracts/first-boot-seed.md) names the two files but
not what carries them. This guest reads:

- a FAT filesystem labelled `OMSSEED`, holding `seed.json` and
  `ssh_host_ed25519_key` at its root;
- attached as a **VHDX** (`seed.vhdx`), which is what the tests do. An ISO is
  refused: the contract requires the guest to delete the seed files, which it
  cannot do on read-only media.

The Windows client has to create that VHDX. Creating it is not part of this
change.

After provisioning the guest deletes both files. Deleting does not erase the
blocks, so the host should still detach and destroy the seed disk.

## What the guest does

First boot validates the seed, installs the pinned host key, creates the
account, authorizes the SSH key, sets the sudo password, enables key-only sshd
and writes `complete.json` or `error.json` under
`/var/lib/omsubsys/first-boot/`. Without seed media it provisions nothing and
tries again on the next boot.

sshd and the login screen start only once `complete.json` exists, so an SSH
connection that succeeds means provisioning finished, and a partly made account
is never logged in. Until then the console shows no login screen, and nor does a
VM that was never seeded.

### Interruption and retry

The host side can rely on this:

- A first boot that loses power or is stopped writes no signal. Boot the VM
  again **with the same seed media attached** and it carries on. The seed files
  stay on the media until every step has finished. Leave the media attached,
  unmodified, until there is a signal or SSH answers.
- "Same seed" means every field of `seed.json` is unchanged. Whitespace and key
  comments do not count.
- `ufw` or `systemctl` failing to open the port or to start sshd is retried
  three times. If it still fails, `error.json` has code `firewall-failed` or
  `sshd-start-failed`, which is **not** final: boot again with the same media
  attached.
- A `seed.json` that cannot be read or parsed on a partly provisioned disk gets
  an error signal and is left on the media. This is not final either. Nor is a
  host key file that cannot be read (code `seed-unreadable`), or one that has
  gone missing since an earlier attempt.
- A different seed on a partly provisioned disk is refused: `error.json` carries
  the new seed's `provisioning_id`, code `other-seed-in-progress`, and that
  seed's files are deleted. The disk still waits for the original seed, and
  booting with it replaces the error with `complete.json`.
- Booting a partly provisioned disk without seed media writes `error.json` with
  code `seed-missing`. This one is not final either. The exception: if only the
  signal was still to be written, it completes without the media.
- Any other step that **fails** is final: `error.json`, the seed files deleted, sshd
  off. Later seeds do not retry it. Discard the disk.
- After completion or a final error, a seed with files on it has them deleted and
  no new signal is written.
- Media that is not FAT is refused with code `seed-media-unsupported` if its
  `seed.json` can be read. It is final on a fresh disk. On a partly provisioned
  one it is not: attaching the original seed still completes. Media that cannot
  be mounted, or on a fresh disk a `seed.json` with no readable
  `provisioning_id`, gets no signal.

`error.json` does not say whether it is final. These codes are not:
`seed-missing`, `other-seed-in-progress`, `firewall-failed` and
`sshd-start-failed` and `seed-unreadable`, and on a partly provisioned disk `invalid-seed`,
`internal-error` from an unreadable seed, and `seed-media-unsupported`.

There is at most one signal file at any time. While sshd is off the host cannot
read it: from outside, an error and a boot still in progress look the same, so
the host needs a time limit.

Choices a reader might not expect:

- The root filesystem is not encrypted. Omarchy normally uses LUKS, which needs
  a passphrase at every boot.
- The seeded user is logged in to Hyprland automatically on every boot, because
  the session must exist with nobody at the console. The Hyper-V console
  therefore shows an unlocked desktop. The idle lock is off and sleep is masked.
- The seeded user may run `sudo -n /usr/bin/systemctl poweroff` and `reboot`
  without a password, for a graceful stop over SSH. Everything else this adds
  needs the seeded password. Omarchy ships its own narrow `NOPASSWD` rules for
  `wheel` (theme, DNS, locale, time zone and similar); they are unchanged.
- Omarchy's factory reset does not work: its factory snapshot is removed.
- Omarchy ignores the power button. Hyper-V's Shutdown service does not use it,
  but that path has not been tested.
- Only SSH answers from outside the guest. See below.

## Network

The firewall stays on and admits SSH (added at first boot). The image removes
what Omarchy otherwise admits, with these effects:

| Closed | What stops working |
| --- | --- |
| LocalSend, port 53317 | Receiving files, and being discovered by other devices. |
| mDNS, port 5353, and avahi (masked) | `.local` host names and discovery of network printers. |
| SSDP, port 1900 | Replies to UPnP device discovery. |
| DNS on Docker's bridge address from any private network | Nothing intended: containers on `docker0` and `br-*` still reach it. |

A container port published with `docker run -p` is Docker's own opening, which
this does not change. An Omarchy update may restore rules; only the image as
built is tested.

## What has been proven, and only in QEMU

`boot-test` and `bridge-test` check these on a VM with UEFI, virtio disks and
network, no GPU and no window:

- The shipped image has GPT and an EFI system partition and no account,
  password, SSH host key, authorized key, machine-id, random seed, log or
  pacman private key. The initramfs holds the Hyper-V drivers.
- Seeded first boot, SSH with the pinned host key, public key as the only
  authentication method offered, the signals, reboot and power-off.
- Refusal of a missing seed, a mismatched host key and ISO media, each shown by
  the guest's own journal.
- Power cut at five points of first boot, followed by a boot that completes.
- The private key's bytes are gone from the raw seed disk afterwards.
- A disk enlarged to 128 GiB, then 160 GiB, is filled; an unchanged one is left
  alone; power cuts during growth and a torn primary GPT recover; the seed disk
  and another attached disk keep their partitions.
- From a network namespace inside the guest, which passes the same firewall as
  another machine, only SSH answers.
- Hyprland with Xwayland and the Composite, DAMAGE, X-Resource and XTEST
  extensions.
- The x86-64 bridge agents install, list apps, and stream an X11 window and a
  native Wayland terminal to `omsubsys-viewer` (Linux build, on a virtual
  display), with typed input arriving in both.

Not proven by anything here:

- Any boot on Hyper-V, including the synthetic disk, network, keyboard and
  display drivers actually binding.
- IP address reporting. `hv_kvp_daemon` is enabled, skipped while
  `/dev/vmbus/hv_kvp` is absent, and starts once something exists at that path.
  The test uses a stand-in, not a KVP channel.
- The Shutdown, Time Synchronization and Backup services.
- The Windows viewer and client against this guest.

## Before an image can be published

- Boot it on Hyper-V.
- Have the client create the seed VHDX.
- Decide about Secure Boot: signing, or requiring it off.
- Settle redistribution. `*.licenses.tsv` lists every package. These need a
  decision:
  - proprietary: `google-chrome`, `obsidian`, `superwhisper-bin`;
  - `libfdk-aac` (Fraunhofer licence, no patent grant);
  - `intel-ucode`, `amd-ucode` and `linux-firmware-*`: redistributable on
    conditions, and of no use in a VM;
  - patent-encumbered codecs (`x264`, `x265`, FFmpeg);
  - the GPL and LGPL packages, Qt among them, which bring a source offer and
    other duties;
  - the Omarchy name and artwork.

Publishing also needs the manifest and hosting of
[the image manifest contract](contracts/vm-image-manifest.md), which this change
does not do.
