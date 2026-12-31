# Omarchy Subsystem

Run Omarchy Linux apps in native macOS windows from a local VM or a remote machine over SSH. Omarchy Subsystem is `omsubsys` for short.

![Omarchy Subsystem with a remote ChatGPT window on macOS](screenshot.png)

## Goal

The main goal for this project is to meld an Omarchy machine with your current host. This means using applications installed on Omarchy as if it were native to MacOS or Windows

I want to create the ability to use remote machines and VMs in a way that is indistinguishable from your native applications, allowing you to get the best of both worlds with as little friction as possible

![Demo of Omarchy Subsystem opening Linux apps in native macOS windows](omsubsys-demo.gif)

## Limitations

Currently the only supported *client* is OSX with 2 modes of running

- Remote: A preconfigured SSH enabled Omarchy instance (and sufficient access)
- Virtual Machine: An Omarchy instance running locally on your Mac

## Install

With [Homebrew](https://brew.sh):

```sh
brew install --cask omsubsys/tap/omsubsys
```

Or download it by hand:

1. Download the `omsubsys-*-macos.dmg` from [Releases](https://github.com/omsubsys/omsubsys/releases).
2. Open it and drag `omsubsys` to your Applications folder.

Then open `omsubsys` from Applications. macOS blocks it the first time: allow it under System Settings → Privacy & Security → Open Anyway.

Releases need an Apple silicon Mac with macOS 14.4 or later. Stable releases are tagged `v*`. The `nightly` and `bleeding-edge` releases track `main`.

Upgrading from Omarchy Remote Launchpad? Quit the old app before opening `omsubsys.app`. The new app uses the same saved machines, VM disks, and SSH settings. Once you've opened the new app, you can remove the old app from Applications.

## Getting started

Choose **Set up Omarchy** on first launch. Start Docker Desktop and review the suggested VM settings. You can change the guest account and resources under **Customize settings…**. Choose **Create and start VM**. omsubsys prepares the disk, starts Omarchy in the background, installs the bridge agent, and opens your app catalogue without a guest sign-in on first boot.

If you already have an Omarchy machine, choose **Use SSH…**. Enter an SSH alias or `user@host` that works with key-based login in Terminal, then save it and choose **Connect**. To add another machine or start a saved VM, open **Manage Machines**.

X11 and Xwayland apps open in individual macOS windows. omsubsys gives Google Chrome and Omarchy web apps that use Chrome separate X11 profiles. Omarchy Terminal opens the guest shell in macOS Terminal over SSH. Apps that require native Wayland still need Wayland window streaming.

On a connected VM, choose **Install apps…** to open Omarchy Terminal. After installing an app with a desktop launcher, return to omsubsys and choose **Refresh**.

You can supply a guest password for later sign-ins and `sudo`. If you leave it blank, omsubsys generates one and saves it in the owner-only file `~/Library/Application Support/omarchy-launchpad/VMs/<workspace-id>/shell/guest-password`.

In **Manage Machines**, **Remove** stops the selected VM and deletes its disk files. If that VM was active, it also clears the current selection.

## Build from source

The macOS app is written in [Blood](https://github.com/anomalyco/blood) and needs macOS 14.4 or later. To build it you need an Apple silicon Mac, the Xcode command line tools and [Blood 0.0.23](https://github.com/anomalyco/blood/releases/tag/v0.0.23).

```sh
git clone https://github.com/omsubsys/omsubsys.git
cd omsubsys
make run     # build dist/omsubsys.app and open it
make check   # blood check and lint
make test
make dmg     # build dist/omsubsys.dmg; needs Python 3.11 or later
```

A source build does not bundle the Linux bridge agent. To build the agent, or to run `make dev` and `scripts/test-native`, clone [x11-bridge](https://github.com/omsubsys/x11-bridge) next to this repository as `../x11-bridge`. `make dev` needs that checkout on current x11-bridge `main`, and [wayland-bridge](https://github.com/omsubsys/wayland-bridge) at its current `main` as `../wayland-bridge` to show native Wayland windows. `scripts/test-blood e2e` (also run by `scripts/test-native`) builds the pinned agent and server in Docker itself. The client's protocol revision is pinned in `src/omcore/package.blood`. The app's version is in `VERSION`; a release tag is `v` followed by it.

## On the Horizon

- Windows Support
- File Shares
- Audio / Video streaming
- Broader Window Manager (Wayland)

## Development

`src/` holds the Blood packages: `omcore` (platform-neutral logic), `appkit`
and `client` (the macOS app), `win`, `wininput`, `winclient`, `winviewer`,
`winhyperv` and `winhyperv_helper` (the Windows app), `vmcontract` and `winvm`
(local VM contracts and image delivery), `smoke` (end-to-end scenarios, never
packaged) and `proof` (AppKit feasibility checks).
See [package boundaries](docs/architecture.md) and
[Windows testing](docs/windows-testing.md).

With Blood 0.0.23, the Xcode command line tools and Python 3, run
`./scripts/agent-setup` once per checkout or after dependency changes. It
fetches the locked Blood packages and clones `../x11-bridge` if it is
absent. An existing checkout is left alone. `scripts/blood-env` says where the
Blood toolchain is expected.

| Command | What it checks |
| --- | --- |
| `make check` | `blood check` and lint |
| `make test-fast` | Python and Blood unit tests |
| `make test-ui` | End-to-end scenarios in a disposable Docker guest (`scripts/test-blood e2e`). Needs a logged-in, unlocked Mac, and takes focus |
| `scripts/test-blood-proof` | AppKit checks in a signed bundle |

Run one `test-ui` at a time: desktop tests share focus, and Docker builds are
memory hungry. A run that skips a scenario exits 3 unless
`OMSUBSYS_ALLOW_SKIP=1`. `OMSUBSYS_TEST_BRIDGE_BINARY` and
`OMSUBSYS_TEST_GUEST_SERVER` replace the pinned Linux programs with other static
binaries, given as absolute paths.

To try the UI by hand, `./scripts/agent-ui-blood catalogue` (or `fresh` for
first run) opens a separate omsubsys Lab app with disposable state and
simulated SSH and launches. It prints its private directory, where
`touch offline` takes the simulated host offline and `touch quit` closes the app.

Do not use `make dev` as a test: it installs an agent on the selected host and
restarts the app. A development build starts only with `OMSUBSYS_CONFIG` set and
a `HOME` containing `.omsubsys-test-home`; the scripts above set both up.

Every push to `main` publishes the **Bleeding edge** pre-release. A shipping
build (`make build`) needs the client's x11-bridge pin to be that repository's
current `main`; `OMSUBSYS_ALLOW_STALE_BRIDGE=<pinned commit>` overrides this.

## Guest server preview

Release builds bundle a pinned [Linux guest server](https://github.com/omsubsys/server) for ARM64 and x86-64. The
preview is opt-in. Create an empty guest-server marker beside the active target
file, then restart omsubsys. For the default profile:

```sh
touch "$HOME/Library/Application Support/omarchy-launchpad/omarchy-launchpad.guest-server"
```

Use **Install Agent** for SSH machines. For a managed VM, connect and select
**Retry agent setup** if omsubsys reports the server is missing. omsubsys checks the bundled server checksum on the guest and installs it at a versioned
path under the SSH user's `~/.local/bin`. The control connection uses the
existing SSH login. The viewer still uses x11-bridge for frames and input.

**Window → Close Remote Window** asks the guest app to close its window. The
ordinary close button detaches the viewer. Preview mode opens the first window
identified by the server for a launch. After an interrupted stream, the viewer
tries the existing handle. After a server restart it asks the bridge to find
or reopen the app and resolves its new handle. If the bridge cannot identify
the existing window, it can open a new one.

Remove the marker and reopen omsubsys and its remote viewers to return to the
direct bridge path. Installed versioned server binaries can stay on the guest.
