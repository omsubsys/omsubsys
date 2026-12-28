# Windows testing

Windows changes are checked in two places: hosted GitHub Actions checks for
portable code, and self-hosted checks for tests that need a real desktop or
hypervisor.

## Hosted checks (`.github/workflows/windows.yml`)

The `Windows` workflow runs on every pull request, every push to `main`, and
manual dispatch (`gh workflow run windows.yml --ref BRANCH`). Each architecture
has a Blood job, for the client in `src/`, and a Rust job, for the crates in
`crates/` that it replaces.

| Matrix | Runner | Rust target |
| --- | --- | --- |
| x64 | `windows-2025` | `x86_64-pc-windows-msvc` |
| arm64 | `windows-11-arm` | `aarch64-pc-windows-msvc` |

`windows-11-arm` is the GitHub-hosted Windows 11 ARM64 runner label. Those
standard runners are available for public repositories; private repositories
need an ARM64 larger runner with the same label instead.

All jobs run on fresh GitHub-hosted runners with read-only `contents`
permission and use no repository secrets.

The Blood jobs run `scripts/windows/provision-tools.ps1`, then:

- x64: `scripts/windows/test.ps1`, the tests of the packages the client uses,
  and `scripts/windows/build.ps1`.
- arm64: `scripts/windows/build.ps1 -Target windows-arm64` with the x64 Blood
  emulated and native ARM64 Clang. It runs no tests: `blood test` takes no
  `--target`. The launcher step may fail: Blood 0.0.23 compiles the `ui`
  package's C with `-fno-gnu-inline-asm`, and Clang 22's ARM64 `intrin.h` needs
  inline assembly. That was seen cross-building on x64.

Every run that builds uploads `omsubsys.exe`, `omsubsys-viewer.exe`,
`omsubsys-hyperv-helper.exe` and the `icons.py` beside them as
`omsubsys-blood-windows-<arch>` (7 days). They are unsigned build outputs, not
releases.

The Rust jobs run `cargo fmt --all -- --check`, then `cargo check`,
`clippy -D warnings`, `build` and `test` across the workspace. The portable
x11-bridge backend tests in `crates/omsubsys-viewer/tests/direct_backend.rs`
use an in-process fake, so they run here; `tests/windows_direct.rs` skips unless
the Linux SSH/X11 fixture variables are present.

No hosted job needs Docker Desktop, Hyper-V, an interactive desktop or elevation.

### Caching

The Blood jobs cache `C:\dev\tools`, keyed by the provisioning script, which
holds the versions and checksums. The Rust jobs use `Swatinem/rust-cache` for
Cargo's registry and target output. The self-hosted hardware workflow uses no
cache, so build output cannot bleed between maintainer-selected refs. Never
cache credentials, tokens, VM images, seed material or signed artifacts.

## A machine for the Blood client

Install the Visual Studio 2022 Build Tools (C++ tools and Windows SDK), then:

    scripts\windows\provision-tools.ps1
    scripts\windows\test.ps1
    scripts\windows\build.ps1

The first puts Blood 0.0.23, Clang 22.1.8 and MinGit in `C:\dev\tools`
(`OMSUBSYS_TOOLS` names another folder), each checked against a pinned SHA-256.
`env.ps1` finds them there. Blood's cache remembers Clang's header paths, so
moving or deleting a tools folder that was used breaks later builds until the
cache (`%LOCALAPPDATA%\blood\cache`) is cleared.

## Self-hosted hardware checks (`.github/workflows/windows-hardware.yml`)

These checks need an interactive desktop session or a hypervisor and therefore
never run on hosted runners. They are manual (`workflow_dispatch`) and target a
self-hosted runner labelled `[self-hosted, windows, x64]`: a Windows 11 Pro
machine with Hyper-V enabled, Rust and the Windows SDK/linker installed.
Start the runner elevated in a logged-in desktop session. Maintainers should
dispatch this workflow only for reviewed code. The optional checkout override
accepts full repository branch and tag refs (`refs/heads/…` or `refs/tags/…`).

Checks that belong here:

- Hyper-V VM lifecycle tests: image preparation, VM creation, start/stop,
  unlock/first-boot seeds and guest installation.
- Interactive desktop tests: Win32 viewer host/Reactor windows, DPI changes,
  keyboard and pointer input, focus, clipboard and tray/desktop integration.
- ACL, named-pipe or DPAPI tests that need a real interactive user profile,
  elevation or machine-level setup that hosted runners cannot provide. Tests
  that work as a standard non-interactive user can stay in the hosted jobs.

Convention: hardware-only and interactive tests must be marked `#[ignore]` (or
gated behind a feature/environment check) so hosted `cargo test` skips them.
The hardware workflow runs the remaining workspace crate tests normally, then
runs `omsubsys-hyperv-setup` and `omsubsys-viewer` with `--include-ignored
--test-threads=1` on the self-hosted machine. If a test can run hosted, keep it
in the normal test suite instead.

## Linux fixture (`scripts/windows/fixture`)

A throwaway Linux host for trying the Windows client against, run from the Mac
with `up`, `down` or `status`. It is one container, `omsubsys-win-fixture`, on
the VM's Linux host: published on that host's `127.0.0.1:12322` only, limited to
2 CPUs and 2 GB, with no mounts. The VM reaches it at `10.0.2.2:12322`. It runs
sshd, Xvfb with openbox, the agents pinned in `scripts/try-pins` and a few
applications (XTerm, Mousepad, NetSurf, XEyes and the smoke fixture). `down`
removes the container, its image and `C:\dev\fixture`; Docker keeps its build
cache and base images.

`up` makes the client key in the VM (`C:\dev\fixture`, owner only) and pins the
host key read from inside the container. In the VM:

    ssh -F C:\dev\fixture\ssh_config omsubsys-fixture

To point a client at it, set both:

    OMSUBSYS_CONFIG=C:\dev\fixture\target.local
    OMSUBSYS_FIXTURE_SSH_CONFIG=C:\dev\fixture\ssh_config

The first names the host alias, the second is passed to ssh as `-F`
(`omcore.Paths.fixture_ssh_config`). Windows OpenSSH has no connection sharing:
with `-oControlMaster=auto` it prints `getsockname failed: Not a socket` and
hangs, so a Windows client must leave the control options out.

A window stays attached only while `open`'s standard input stays open.

## Where release evidence is recorded

Hosted Windows results are the GitHub Actions run logs on the pull request or
commit; they are not release artifacts.

Release workflow artifacts today are produced by `.github/workflows/release.yml`
and attached to the workflow run (for example `omsubsys-<version>-macos`,
30-day retention). There is no committed Windows release-evidence directory in
this repository yet. Proposed convention until one is added:

- Run the manual hardware workflow on the release commit and attach its log or
  a short transcript (commit SHA, runner labels, Windows build, commands run,
  pass/fail results and timestamps) to the tracked release as a workflow
  artifact or release attachment named `windows-evidence-<version-or-sha>`.
- Link that run or artifact from the release notes, and if a durable in-repo
  record is needed later, add it under `docs/release-evidence/windows/`. Do
  not store generated credentials, VM images or seeds, or signed binaries as
  evidence; store only the results and hashes.
