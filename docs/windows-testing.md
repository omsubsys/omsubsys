# Windows testing

Windows changes are checked in two places: hosted GitHub Actions checks for
portable code, and self-hosted checks for tests that need a real desktop or
hypervisor.

## Hosted checks (`.github/workflows/windows.yml`)

The `Windows` workflow runs on every pull request, every push to `main`, and
manual dispatch. Each run has two jobs from one matrix:

| Job | Runner | Rust target |
| --- | --- | --- |
| Windows x64 | `windows-2025` | `x86_64-pc-windows-msvc` |
| Windows arm64 | `windows-11-arm` | `aarch64-pc-windows-msvc` |

`windows-11-arm` is the GitHub-hosted Windows 11 ARM64 runner label. Those
standard runners are available for public repositories; private repositories
need an ARM64 larger runner with the same label instead.

Each job runs on a fresh GitHub-hosted runner with read-only `contents`
permission and performs:

1. `cargo fmt --all -- --check` across the workspace, including the root
   `omsubsys` package and every crate in `crates/`.
2. `cargo check`, `cargo clippy ... -D warnings` and `cargo test` for the
   portable root `omsubsys` library, which re-exports `x11-bridge-protocol`.
   The root integration targets are also compile-checked on both Windows targets.
3. Once the Cargo workspace contains crates besides the macOS root package,
   `cargo check --workspace --exclude omsubsys --all-targets`,
   `cargo clippy --workspace --exclude omsubsys --all-targets -- -D warnings`,
   `cargo build --workspace --exclude omsubsys` and
   `cargo test --workspace --exclude omsubsys` for all of them. That covers the
   shared core (`omsubsys-core`), Windows security primitives
   (`omsubsys-windows`), Windows viewer host (`omsubsys-viewer`) and VM
   contract (`omsubsys-vm-contract`) crates as they land in the workspace.

The root `omsubsys` package is the macOS application and is the only package
excluded from the workspace crate checks. Everything under `crates/` is
expected to be platform-neutral or Windows-specific and is therefore covered
on Windows automatically.

Until the workspace crates are present, the jobs still compile, lint and test
the portable root library and protocol, and skip the workspace-crate steps
with a log message. Once crates exist, formatting, lint, build and test errors
in them fail both Windows jobs.

These hosted jobs do not require Docker Desktop, Hyper-V, a logged-in
interactive desktop or elevated privileges. They run as a standard
non-interactive runner user against an ephemeral VM. The portable direct
x11-bridge backend tests in `crates/omsubsys-viewer/tests/direct_backend.rs`
use an in-process fake `Platform` and synthetic bridge agent, so they run here
on both Windows targets; `tests/windows_direct.rs` compiles but skips cleanly
unless the Linux SSH/X11 fixture environment variables are present.

### Caching

The hosted workflow uses `Swatinem/rust-cache`, which caches only Cargo's
registry/git/bin caches and Rust target output (keyed by target triple). The
self-hosted hardware workflow intentionally does not use a Rust cache so build
artifacts cannot bleed between maintainer-selected refs. Never cache generated
credentials or tokens, VM images or seed material, or signed artifacts.
Workflows use `permissions: { contents: read }` and do not upload artifacts or
use repository secrets on pull requests.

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
