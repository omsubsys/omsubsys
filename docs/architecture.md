# Workspace and package boundaries

Everything is written in Blood and lives in the workspace under `src/`
(`src/workspace.blood`); see the
[README](../README.md#build-from-source).

| Package | Owns | Used by |
| --- | --- | --- |
| `omcore` | Platform-neutral logic, without UI or FFI: host destinations, saved machines, the system SSH command line, the application catalogue, icons, the window stream, the guest server protocol, clipboard and geometry rules | macOS, Windows and Linux |
| `appkit` | AppKit bindings | macOS |
| `client` | The macOS app: launcher, viewer, Manage Machines, local VM and agent installation | macOS |
| `win` | Win32 bindings: windows, Direct2D, clipboard, tray and taskbar, and the security primitives (owner-only files, DPAPI, named pipes, Job Objects) | Windows |
| `wininput` | Pure key and pointer mapping | Windows |
| `winclient` | `omsubsys.exe`, the launcher | Windows |
| `winviewer` | `omsubsys-viewer.exe`, one process per remote app | Windows |
| `winhyperv` | Probes the host and, elevated, sets up Hyper-V | Windows |
| `winhyperv_helper` | `omsubsys-hyperv-helper.exe`, the elevated program around `winhyperv` | Windows |
| `linwindow` | The viewer's window interface, naming no display system, a fake of it for tests, and the real backend (not yet written) | Linux |
| `lininput` | Pure key and pointer rules | Linux |
| `linclient` | `omsubsys`, the launcher (not yet ready) | Linux |
| `linviewer` | `omsubsys-viewer`, one process per remote app (not yet ready) | Linux |
| `winvm` | Delivers the signed VM base image: resumable download, verification, cache and registry | No program yet |
| `vmcontract` | The signed VM image manifest, disk, first-boot seed, host key pin and guest signal contracts | No program yet; see [contracts](contracts/) |
| `smoke`, `proof` | End-to-end scenarios and AppKit checks, never packaged | macOS tests |

`src/remote/` holds what the clients send to the Linux machine: `icons.py`,
`vm_apps.py` and `install-linux.sh`. Blood cannot embed files, so the build
scripts ship them beside the programs.

`scripts/build-linux` builds the Linux programs into `dist/linux`.

`omcore`, `vmcontract`, the Linux packages and the pure parts of the Windows
packages have headless tests. Tests that need Windows are marked `@target(os: "windows")`; see
[Windows testing](windows-testing.md).

## Adding shared behaviour

Logic that both clients need goes in `omcore`, not in a copy. It takes what
differs between platforms as data (`omcore.paths()`, the SSH argument vector)
and leaves windows, pasteboards and process lifetime to `client` or the Windows
packages.

## Saved machines

Both clients store saved machines as JSON beside the selected target
(`omcore/machine.blood`). Users have files written by earlier releases, so the
layout is kept byte for byte, unknown fields survive a save, and a file that
cannot be read in full is never written over. `src/omcore/machine_fixtures`
holds the golden copies the tests check.

## Windows client

The launcher draws with Blood's `ui` packages and runs `ssh.exe` on worker
threads. It starts `omsubsys-viewer.exe --host TARGET --app DESKTOP_ID` for
each application, and a second launcher shows the running one instead. It
connects to SSH machines only; saved VMs are kept but not opened.

SSH is Windows OpenSSH with the user's own configuration, in batch mode with
strict host key checking. For an unknown host the launcher shows the
fingerprints and adds the key to `known_hosts` only when the user accepts them.
State lives in `%LOCALAPPDATA%\omsubsys`, which is made private to the user.

The viewer asks the direct agent to open the application, then holds one SSH
stream per window, up to 32. Frames, resizing and input rules are the ones in
`omcore/window_stream.blood`, which follow the macOS client's.
