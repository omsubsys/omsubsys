# Development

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

To build the Linux client, on Ubuntu 26.04 (x86-64) run this from the checkout. See [Linux testing](linux-testing.md).

```sh
.github/scripts/install-linux-deps   # uses sudo
.github/scripts/install-blood
make check
make test-linux                      # needs Docker
make deb                             # build dist/omsubsys.deb
```

For Windows, see [Windows testing](windows-testing.md#a-machine-for-the-blood-client).

## Packages and tests

`src/` holds the Blood packages: `omcore` (platform-neutral logic), `appkit`
and `client` (the macOS app), `win`, `wininput`, `winclient`, `winviewer`,
`winhyperv` and `winhyperv_helper` (the Windows app), `linclient`, `linviewer`,
`linwindow` and `lininput` (the Linux app), `panels` (the launcher the Windows
and Linux apps share), `vmcontract` and `winvm`
(local VM contracts and image delivery), `smoke` (end-to-end scenarios, never
packaged) and `proof` (AppKit feasibility checks).
See [package boundaries](architecture.md),
[Windows testing](windows-testing.md) and
[Linux testing](linux-testing.md).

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
