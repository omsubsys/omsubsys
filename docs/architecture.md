# Workspace and package boundaries

Everything is written in Blood and lives in the workspace under `src/`
(`src/workspace.blood`); see the
[development guide](development.md#build-from-source).

| Package | Owns | Used by |
| --- | --- | --- |
| `omcore` | Platform-neutral logic, without UI or FFI: host destinations, saved machines, the system SSH command line, the application catalogue, icons, the window stream, the guest server protocol, clipboard and geometry rules | macOS, Windows and Linux |
| `appkit` | AppKit bindings | macOS |
| `client` | The macOS app: launcher, viewer, Manage Machines, local VM and agent installation | macOS |
| `win` | Win32 bindings: windows, Direct2D, clipboard, tray and taskbar, and the security primitives (owner-only files, DPAPI, named pipes, Job Objects) | Windows |
| `wininput` | Pure key and pointer mapping | Windows |
| `winclient` | `omsubsys.exe`, the launcher | Windows |
| `winclient_dev` | The launcher with the local-VM development switch; never released | Windows |
| `winviewer` | `omsubsys-viewer.exe`, one process per remote app | Windows |
| `winhyperv` | Probes the host and, elevated, sets up Hyper-V | Windows |
| `winhyperv_helper` | `omsubsys-hyperv-helper.exe`, the elevated program around `winhyperv` | Windows |
| `winlocalvm` | The Hyper-V VM lifecycle: records, state, removal, recovery and the guest's address; first-boot provisioning | `winclient` |
| `panels` | The launcher and Manage Machines, drawn with Blood's `ui` packages, without a platform | Windows and Linux |
| `linwindow` | The viewer's window interface, naming no display system, its X11 backend and a fake of it for tests | Linux |
| `lininput` | Pure key and pointer rules | Linux |
| `linclient` | `omsubsys`, the launcher | Linux |
| `linviewer` | `omsubsys-viewer`, one process per remote app | Linux |
| `winvm` | Delivers the signed VM base image: resumable download, verification, cache and registry | `winlocalvm` |
| `vmseed` | A new VM's identity and secrets, and the first-boot seed disk, written byte by byte | `winlocalvm` |
| `vmcontract` | The signed VM image manifest, disk, first-boot seed, host key pin and guest signal contracts | No program yet; see [contracts](contracts/) |
| `smoke`, `proof` | End-to-end scenarios and AppKit checks, never packaged | macOS tests |

`src/remote/` holds what the clients send to the Linux machine: `icons.py`,
`vm_apps.py` and `install-linux.sh`. Blood cannot embed files, so the build
scripts ship them beside the programs.

`scripts/build-linux` builds the Linux programs into `dist/linux`.

`omcore`, `vmcontract`, `vmseed`, the Linux packages and the pure parts of the Windows
packages have headless tests. Tests that need Windows are marked `@target(os: "windows")`; see
[Windows testing](windows-testing.md).

## Adding shared behaviour

Logic that both clients need goes in `omcore`, not in a copy. It takes what
differs between platforms as data (`omcore.paths()`, the SSH argument vector)
and leaves windows, pasteboards and process lifetime to `client` or the Windows
packages.

## Saved machines

Every client stores saved machines as JSON beside the selected target
(`omcore/machine.blood`). Users have files written by earlier releases, so the
layout is kept byte for byte, unknown fields survive a save, and a file that
cannot be read in full is never written over. `src/omcore/machine_fixtures`
holds the golden copies the tests check.

## Windows client

The launcher draws with Blood's `ui` packages and runs `ssh.exe` on worker
threads. It starts `omsubsys-viewer.exe --host TARGET --app DESKTOP_ID` for
each application, and a second launcher shows the running one instead. As
released it connects to SSH machines only; saved VMs are kept but not opened.

SSH is Windows OpenSSH with the user's own configuration, in batch mode with
strict host key checking. For an unknown host the launcher shows the
fingerprints and adds the key to `known_hosts` only when the user accepts them.
State lives in `%LOCALAPPDATA%\omsubsys`, which is made private to the user.

The viewer asks the direct agent to open the application, then holds one SSH
stream per window, up to 32. Frames, resizing and input rules are the ones in
`omcore/window_stream.blood`, which follow the macOS client's.

## Local VMs on Windows

`winlocalvm` drives Hyper-V through WMI (`root\virtualization\v2`, in
`win/wmi.blood`). The operations ask the `HyperV` service, which `HyperV.Wmi`
answers from Windows and `HyperV.Fake` from memory in tests.

Each VM has a folder, `<store>\<workspace id>`, with `vm.json`, `disk.vhdx`,
`seed.iso` or `seed.vhdx`, `known_hosts` and, during a guest command, `ssh.log`. The VM's notes carry
`omsubsys-vm:<id>`, and only a VM with that marker is changed. Removal deletes
those fixed names and is refused while another VM has one attached. `reconcile`
finishes or undoes what a crash interrupted and only reports what it cannot
prove is its own.

Hyper-V leaves VMs out of its answers, without an error, for an account that may
not manage them. So nothing is concluded from those answers until the process
token is an administrator's, elevated, or a Hyper-V Administrators member's;
otherwise the state is `PermissionDenied`.

- A removal that fails to destroy the VM is cancelled. `reconcile` deletes a
  finished VM's files only if the record says the destroy succeeded, and never
  destroys a finished VM.
- Nothing shows that Hyper-V has loaded all its VMs, so a finished VM that it
  does not list keeps its disk unless `remove` is given `.RemoveAnyway`.
- A record whose VM Hyper-V may still be making stays in the `defining` phase,
  reported as `Unfinished`, until the VM appears or `remove` clears it.
- The VM saves its state when the host shuts down. `start` resumes it; a saved
  VM cannot be removed.
- Removal takes the `disk_*.avhdx` checkpoint disks in the VM's folder. It is
  refused while another VM has a child of one of its files attached, or has a
  disk whose parents cannot be read. A child that no VM has attached cannot be
  found.

The guest is on the Default Switch, where its address changes. `resolve_endpoint`
asks Hyper-V for it before each connection, and `omcore.vm_endpoint_argv` checks
the host key under the alias `omsubsys-<id>`, so the pin holds at any address.
Secure boot is off, because the guest's boot loader is unsigned.

The guest image must run the Hyper-V KVP daemon, which reports its addresses,
and let its user power it off without a password.

### In the launcher (development only)

The screens and decisions are in `panels` (`local.blood`, `local_view.blood`)
and show only when the platform sets `Caps.local_vms`. The release program,
`winclient.main`, never does: only `winclient_dev.main` can, and only with
[the development switch](windows-testing.md#local-vms-in-the-launcher-development-only).
Linux does not set it.

`panels` asks with `LocalCommand`s and is told what happened; `winclient`
(`local.blood`) carries them out on worker threads with `winhyperv`,
`winlocalvm` and `winvm`. The launcher never runs elevated: Hyper-V setup starts
`omsubsys-hyperv-helper.exe` through UAC, and it never restarts Windows.
`reconcile` runs when the launcher starts, when Manage Machines opens and after
an operation.

A VM's apps open in `omsubsys-viewer.exe --host vm://USER:22 --vm ID --address IP
--app DESKTOP_ID`. The launcher resolves the address and writes the VM's client
key first; the viewer uses that key and the VM's pinned host key, and asks
Hyper-V nothing. The key stays on disk while the VM may be connected and is
removed on Stop or forced off, whenever the VM is next found off, and with the
VM. A copied guest password is kept out of clipboard history and marked so that
only that VM's viewers paste it.

## Linux client

The launcher draws `panels` with `ui`. It starts
`omsubsys-viewer --host TARGET --app DESKTOP_ID` for each application, in a
session of its own, so app windows stay open when the launcher quits. A second
launcher shows the running one instead. It connects to SSH machines only; saved
VMs are kept but not opened.

SSH is `/usr/bin/ssh` with the user's own configuration, in batch mode with
strict host key checking and no askpass program. For an unknown host the
launcher shows the fingerprints and adds the key to `known_hosts` only when the
user accepts them. **Install agent** uploads the agents shipped beside the
program and checks their checksums. **Lock** locks the session, closes that
machine's viewers and ends the shared SSH connections.

### Windows go through X11

Both programs use X11, which is Xwayland in a Wayland session:

- On GNOME Wayland a `ui` window has no title bar, so the launcher unsets
  `WAYLAND_DISPLAY` when the X display answers.
- On Linux `ui` delivers only left clicks, and the viewer needs right clicks and
  the wheel, so `linwindow` speaks X11 itself with x11-bridge's `x11` package.
- The protocol numbers keys as X11 keysyms, which X11 gives directly.

GNOME draws the title bars.

### Viewer

There is one viewer per machine and app. A second launch hands its activation
token to the first, which raises its windows. The viewer asks the direct agent
to open the application, then holds one SSH stream per window, up to 32, and
reconnects a dropped one. Frames follow `omcore/window_stream.blood`, as in the
other clients. Closing a window detaches from the guest's window.

A menu or tooltip that the agent reports is an X11 override-redirect window,
placed from its parent's content. It never takes focus, so the viewer sends an
open menu the keys typed at its parent. A menu is sent Escape when its parent
loses focus or is minimised.

`lininput` turns window events into the agent's keys and pointer input. ASCII
goes as the US key and Shift. Dead keys are composed here. A shortcut typed on a
non-Latin layout uses the US key in the same place. Nothing talks to an input
method. Only the vertical wheel is sent.

Only the focused window moves clipboard text, in either direction, and only
plain text. Text from the guest is written as soon as its window has focus,
not on losing it as on the other clients, because Xwayland may not pass a later
write on to Wayland apps.

The scale comes from XSETTINGS, else `Xft.dpi`. The guest is asked for the
window's size in logical pixels and its picture is scaled up to physical ones.
At fractional scales GNOME then shrinks the Xwayland window, which softens it.
See [what was measured](linux-feasibility.md#scaling).

Each app and machine has its own window class, desktop entry and icon, so it
groups separately in the dock and can be pinned. An entry runs the viewer
directly. Files made this way are marked, and no unmarked file is changed or
removed.

### Files

| Path | What |
| --- | --- |
| `~/.local/share/omsubsys/` | Saved machines, the selected target and temporary host key scans |
| `~/.local/share/applications/io.github.omsubsys.app_*.desktop` | A remote app's desktop entry |
| `~/.local/share/icons/hicolor/128x128/apps/io.github.omsubsys.app_*.png` | Its icon |
| `$XDG_RUNTIME_DIR/omsubsys/` | Locks and sockets that keep one launcher and one viewer per app, the launcher's SSH sockets and viewers' error logs |
| `~/.omarchy-launchpad-z-*` | The viewers' shared SSH sockets, kept for 2 minutes |

`$XDG_DATA_HOME` replaces `~/.local/share` when set. Without a runtime folder the
launcher uses `~/.local/share/omsubsys`, and viewers use `~/.cache/omsubsys/run`.
Removing a saved machine removes its desktop entries and icons. Removing the
package leaves all of these.
