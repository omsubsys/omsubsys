# The Linux package

```sh
make deb                      # builds and packages dist/omsubsys.deb
make test-deb                 # builds, packages and checks in ubuntu:26.04
```

Both need Blood (see `scripts/blood-env`) and wgpu-native under `/usr/local`
(see [Linux testing](../../docs/linux-testing.md)). `make deb` packages with
Docker unless run on Ubuntu; `make test-deb` always needs Docker.
`scripts/make-deb` explains its settings.

Install a downloaded package with `apt install ./omsubsys-*.deb`. It needs
Ubuntu 26.04 and an x86-64-v3 processor; on an older processor the package
refuses to install and says why.

## Where things are

| Path | What |
| --- | --- |
| `/usr/lib/omsubsys/` | Both programs, `icons.py`, `install-linux.sh`, `VERSION`, `linux-agents.tar` and `libwgpu_native.so` |
| `/usr/bin/omsubsys` | Link to the launcher |
| `~/.local/share/omsubsys/` | Saved machines and settings (`$XDG_DATA_HOME/omsubsys` if set) |
| `~/.local/share/applications/`, `~/.local/share/icons/hicolor/` | An entry and icon for each remote app opened, named `io.github.omsubsys.app_*` (under `$XDG_DATA_HOME` if set) |

Upgrading, removing and purging the package change nothing in a home folder. To
forget your machines and settings too, delete `~/.local/share/omsubsys` and the
`io.github.omsubsys.app_*` files.

## Versions

A stable build is `VERSION`. A rolling build is `VERSION~gitTIME.COMMIT`, which
sorts below `VERSION`, so **`VERSION` must be raised after a package of it is
released as stable**. Otherwise later rolling builds look older than it.

## Building with wgpu-native

The window toolkit draws with wgpu-native v29, which Ubuntu does not package.
`fetch-wgpu` downloads the pinned release. The package ships its library in
`/usr/lib/omsubsys`, and the programs find it by a `$ORIGIN` run path. Blood only
accepts headers under `/usr/include` or `/usr/local/include`, so a build machine
has to copy them there.

After changing the wgpu-native version, run `wgpu-notices`, and put notices for the
gaps it lists in `licenses/wgpu-native-more.txt`. `licenses/rust-library.html` is
`COPYRIGHT-library.html` from the Rust release wgpu-native is built with. The
notices for the Linux agents come from `scripts/agent-notices`, which the release
runs on the images that built them. `agents-LICENSE.txt` is the MIT license of those agents' own repositories. The other files in `licenses/` are copies from the Blood 0.0.23 toolchain
and from the generated Wayland code in Blood's `ui` package; replace them when
the toolchain changes.
