# The Linux package

```sh
scripts/build-linux
scripts/make-deb dist/linux dist/omsubsys.deb
scripts/test-deb              # builds, packages and checks in ubuntu:26.04
```

Both scripts need Docker unless run on Ubuntu; `scripts/make-deb` explains its
settings. `test-deb` also needs Blood (see `scripts/blood-env`).

Install a downloaded package with `apt install ./omsubsys-*.deb`. It needs
Ubuntu 26.04 and an x86-64-v3 processor; on an older processor the package
refuses to install and says why.

## Where things are

| Path | What |
| --- | --- |
| `/usr/lib/omsubsys/` | Both programs, `icons.py`, `install-linux.sh`, `VERSION`, `linux-agents.tar` and `libwgpu_native.so` |
| `/usr/bin/omsubsys` | Link to the launcher |
| `~/.local/share/omsubsys/` | Saved machines, settings and VM SSH keys (`$XDG_DATA_HOME/omsubsys` if set) |

Upgrading, removing and purging the package change nothing in a home folder. To
forget your machines and settings too, delete `~/.local/share/omsubsys`.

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

After changing the wgpu-native version, run `wgpu-notices` and check the gaps it
lists. The other files in `licenses/` are copies from the Blood 0.0.23 toolchain
and from the generated Wayland code in Blood's `ui` package; replace them when
the toolchain changes.
