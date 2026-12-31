# Linux testing

The Linux client is checked by the hosted `Linux` workflow. It is not finished.

## A developer's Linux machine

CI uses Ubuntu 26.04 on x86-64 with an x86-64-v3 processor, and so do these
steps. The programs need that release's glibc.

From a checkout:

    .github/scripts/install-linux-deps
    .github/scripts/install-blood

These are what CI runs.

- `install-linux-deps` installs Clang, the development packages, Mesa's software
  Vulkan driver and a virtual X server with `apt`, using `sudo`. It also copies
  wgpu-native's headers and library into `/usr/local`, the only place outside
  `/usr/include` where Blood accepts headers. The version and SHA-256 are pinned
  in `packaging/linux/fetch-wgpu`.
- `install-blood` puts Blood 0.0.23, checked against a pinned SHA-256, in
  `~/.blood/toolchains/v0.0.23`, where `scripts/blood-env` looks. `BLOOD` names
  another copy.

Clang and the other `apt` packages are whatever Ubuntu ships; Ubuntu's own
signatures are their only check. Clang must be 19 or newer.

Then:

| Command | What it does |
| --- | --- |
| `make check` | `blood check` and lint, for every platform's packages |
| `make test-linux-shared` | Tests of `omcore`, `wininput` and `vmcontract` |
| `make test-linux-ui` | Tests of `panels` and the Linux packages |
| `make test-linux-window` | The real X11 window against Xvfb and a window manager. Needs Docker |
| `make test-linux` | All three sets of tests |
| `make build-linux` | Builds `dist/linux`, with wgpu-native beside the programs |
| `make run-linux` | Builds, then starts `dist/linux/omsubsys` with a scratch `HOME` |
| `make deb` | Builds `dist/omsubsys.deb`; see [the package](../packaging/linux/README.md) |
| `make test-deb` | Checks the package in clean containers. Needs Docker |

`make build`, `run`, `test` and `dmg` are for the Mac.

Run the tests as an ordinary user: some check file permissions, which `root`
ignores. Without a display, run `xvfb-run -a make test-linux-ui`.

A program run from anywhere but `/usr/lib/omsubsys` is a development build: it
refuses to start without a target file of its own in `OMSUBSYS_CONFIG` and a
scratch `HOME`. `make run-linux` gives it `./omarchy-launchpad.local`, unless
`OMSUBSYS_CONFIG` is already set, and `dist/linux-home`. This goes for the
programs CI uploads too.

`ui` compiles only through the `scripts/linux-cc` wrapper. The Make targets and
`scripts/build-linux` set it; for a `blood` command of your own, set
`BLOOD_CC="$PWD/scripts/linux-cc"` from the root of the checkout.

The serving loop's end-to-end test against a Docker guest,
`tests/linux-viewer/run.sh`, is run by hand. CI does not run it.

## Hosted checks (`.github/workflows/linux.yml`)

The `Linux` workflow runs on every pull request, every push to `main`, and
manual dispatch (`gh workflow run linux.yml --ref BRANCH`), on a GitHub-hosted
`ubuntu-26.04` runner with read-only `contents` permission and no secrets.

It runs the two scripts above, then `make check`, `make test-linux-shared`,
`xvfb-run -a make test-linux-ui`, `make test-linux-window`, `make build-linux` and
`scripts/test-deb dist/linux`. It uploads `omsubsys-linux-x86_64` (7 days), a
`.tar.gz` of `dist/linux` that keeps the programs executable. These are unsigned
build outputs, not releases. It has no Linux agents, so its launcher cannot set
up a machine.

`make test-linux-window` is the only step that opens real windows.

## Releases

`.github/workflows/release.yml` builds `omsubsys-<version>-linux-amd64.deb` in an
`ubuntu:26.04` container and publishes it beside the Mac's disk image. If the
package fails to build, a tag's release publishes nothing, for the Mac either.
The bleeding-edge and nightly releases go out without it: their notes say so, and
an earlier build's `.deb` is removed from the release.

## The Ubuntu VM

A VM for trying the programs on a desktop is being set up in `~/VMs/ubuntu-dev`.
How to use it is still to be written here.
