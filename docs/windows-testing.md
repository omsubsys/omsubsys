# Windows testing

Windows changes are checked in two places: hosted GitHub Actions checks for
portable code, and self-hosted checks for tests that need a real desktop or
hypervisor.

## Hosted checks (`.github/workflows/windows.yml`)

The `Windows` workflow runs on every pull request, every push to `main`, and
manual dispatch (`gh workflow run windows.yml --ref BRANCH`).

| Matrix | Runner |
| --- | --- |
| x64 | `windows-2025` |
| arm64 | `windows-11-arm` |

`windows-11-arm` is the GitHub-hosted Windows 11 ARM64 runner label. Those
standard runners are available for public repositories; private repositories
need an ARM64 larger runner with the same label instead.

All jobs run on fresh GitHub-hosted runners with read-only `contents`
permission and use no repository secrets.

The Linux agent jobs run `scripts/build-guest-binaries` for x86_64 and aarch64
and upload the three programs with their `.sha256` files. The Blood jobs
download both, run `scripts/windows/provision-tools.ps1`, then:

- x64: `scripts/windows/test.ps1`, the tests of the packages the client uses,
  and `scripts/windows/build.ps1`.
- arm64: `scripts/windows/build.ps1 -Target windows-arm64` with the x64 Blood
  emulated and native ARM64 Clang. It runs no tests: `blood test` takes no
  `--target`. The launcher does not build yet, so the ARM64 upload has no
  `omsubsys.exe` although its step is allowed to fail: Blood 0.0.23 compiles the `ui`
  package's C with `-fno-gnu-inline-asm`, and Clang 22's ARM64 `intrin.h` needs
  inline assembly.

Each uploads its build folder as `omsubsys-blood-windows-<arch>` (7 days): the
programs, `icons.py`, `install-linux.sh` and `linux-agents.tar`, which the
launcher reads from beside itself. They are unsigned build outputs, not
releases.

No hosted job needs Docker Desktop, Hyper-V, an interactive desktop or elevation.

### Caching

The Blood jobs cache `C:\dev\tools`, keyed by the provisioning script, which
holds the versions and checksums. The Linux agents are cached by their pinned
revisions. The self-hosted hardware workflow gives each job its own Blood cache,
so build output cannot bleed between maintainer-selected refs. Never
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

`build.ps1` packs the Linux agents from `OMSUBSYS_LINUX_AGENTS`, or else from
`C:\dev\tools\linux-agents`, after checking their checksums. Without them the
launcher cannot set up a machine. For the development VM, run
`scripts/windows/linux-agents` on the Mac: it fetches the ones the workflow
built for the pinned revisions and build scripts, from a commit on `main` or the
current branch. After a pin changes, or a rebase, the workflow may have to run
first.

## Self-hosted hardware checks (`.github/workflows/windows-hardware.yml`)

These checks need an interactive desktop session or a hypervisor and therefore
never run on hosted runners. They are manual (`workflow_dispatch`) and target a
self-hosted runner labelled `[self-hosted, windows, x64]`: a Windows 11 Pro
machine with Hyper-V enabled and the Visual Studio C++ build tools installed.
Start the runner elevated in a logged-in desktop session. Maintainers should
dispatch this workflow only for reviewed code. The optional checkout override
accepts full repository branch and tag refs (`refs/heads/…` or `refs/tags/…`).

The workflow runs `scripts/windows/provision-tools.ps1` and
`scripts/windows/test.ps1`. These are the hosted x64 tests again, on a real
desktop with Hyper-V: a test that needs elevation checks for it as it runs. No
test drives a window yet, so that is still checked by hand. The one test that
creates a VM is skipped unless asked for; see below.

`winlocalvm`'s check of a host without Hyper-V skips where Hyper-V is present,
as it is on the hosted x64 runner.

### Hyper-V hardware test

`hardware: create, start, stop, reconcile and remove a real VM`, in
`src/winlocalvm/hardware_tests.blood`. Without `OMSUBSYS_HYPERV_TESTS=1` it
skips, and `blood test` counts it under `skipped`. It makes a VM named
`omsubsys-hardware-test` under `%LOCALAPPDATA%\omsubsys-hyperv-test` and removes
it again. It passed on real Hyper-V on 2027-01-02 at `9bb995c`, without the SSH
stop and restart.

It needs Hyper-V enabled, an account in Hyper-V Administrators (or an elevated
shell) and a bootable generation-2 VHDX, which is copied and not changed:

    $env:OMSUBSYS_HYPERV_TESTS = '1'
    $env:OMSUBSYS_HYPERV_TEST_IMAGE = 'C:\path\to\image.vhdx'
    . scripts\windows\env.ps1
    cd src
    & $env:BLOOD pkg fetch
    & $env:BLOOD test winlocalvm -k hardware --show-output

With any image it checks creation, start, the refusal to remove a running VM,
forced stop and removal. To check the SSH stop and restart too, use an Omarchy
image whose guest already trusts `%LOCALAPPDATA%\omsubsys\ssh\vm\client.pub`,
and set `OMSUBSYS_HYPERV_TEST_USER` to its user and
`OMSUBSYS_HYPERV_TEST_HOST_KEY` to its `ssh-ed25519 <base64>` host key.

### Proven on real Hyper-V

Run on 2027-01-02 at `9bb995c`, in nested Hyper-V: a Windows 11 Pro (build 26200)
virtual machine on an AMD host, with the x86-64 Omarchy image
`omarchy-2027.1.0-dev-x86_64.vhdx`. A small test program ran the launcher's own
jobs (`winclient.local_perform`), unelevated, as temporary accounts in Hyper-V
Administrators with a desktop-type logon but no visible desktop. No window of the
launcher was driven, and nothing has run on Hyper-V on physical hardware.

- Create, set up to Ready, list apps, start, stop, restart, force off and remove,
  also from saved, and resume from paused.
- The seed disk is attached, read by the guest and removed. The guest reports its
  address and its host key is pinned. `ssh` still connects after the address
  changed.
- A disk chosen larger at creation is what `df -h /` shows. A finished VM's disk
  enlarged by hand with `Resize-VHD` while off is grown by the guest too; the
  launcher offers no such action.
- Retry after Cancel during the copy and during first boot, after a power cut,
  and after the program was killed during setup.
- `Type` and `ParentPath` for fixed, dynamic, differencing and checkpoint disks.
- A profile path with characters outside ASCII.
- When the guest powers off, `ssh` exits 0 and prints nothing.
- An unelevated account outside Hyper-V Administrators gets `PermissionDenied`
  from reconciling, and changes nothing. Creating a VM is refused with the
  reason.
- Just after the host reboots, the first look, about 10 s after boot, already
  listed every VM.
- The file permissions after Hyper-V adds the VM's own identity let no other
  account in.
- The real viewer opened a window for a program in the guest. What it drew could
  not be seen.
- The helper's `--status` and `--enable-hyperv`, then a restart. That found the
  DISM restart code reported as a failure.

#### Fixes made from that run

What was run again on the same VM the same day, and with which version:

| Fix | Run again on real Hyper-V | Not run there |
| --- | --- | --- |
| DISM restart code (`5400aec`) | The helper built with it: Hyper-V disabled, restart, `--enable-hyperv` asked for a restart, and `--status` was ready after it. | Enabling with the later `Servicing` seam. With Hyper-V already on, that build's `--enable-hyperv` answered `already_enabled`, which does not reach `DismEnableFeature`. |
| Agents lost by a power cut just after Ready (`e61a500`, `sync -f`) | Two VMs cut off as soon as setup said Ready kept the agents; with the installer without the flush, two lost them. | The plain `sync` fallback added in `9816863`. |
| Removal with a VM in another account (`616f9d8`, which passed over any unreadable disk of another omsubsys VM) | One account removed its VM, with two checkpoints, while another account had VMs; before the fix this was refused. | The narrower rule of `a212208`, which passes over only that VM's `disk.vhdx` or `seed.vhdx`. |

The two messages (power cut in first boot, paused VM) and the Hyper-V access
check before the image copy have unit tests only.

### Still to prove

- Everything under "To check by hand" below.
- The helper's `--setup` from the UAC prompt: granting Hyper-V Administrators and
  signing out and in.
- Forced power off without confirmation being refused (unit tested only).
- Pixels and input in a viewer window onto a local VM.
- A signed image manifest, and the QEMU seed test on this image.
- Hyper-V on physical hardware, and ARM64.

If the hardware test is cut off, the VM stays: delete `omsubsys-hardware-test` in Hyper-V
Manager, then the scratch folder.

## The development VM

`scripts/windows/fixture` and `scripts/windows/linux-agents` run on the Mac and
need two variables, which this repository does not hold:

    export WINDEV_HOST=user@host       # the Linux machine that runs the Windows VM
    export WINDEV_VM=/path/to/vm.sh    # runs PowerShell in the VM: vm.sh ps CODE

`linux-agents` also uses `WINDEV_USER` (by default the VM's own user name),
`WINDEV_PORT` (12222) and `WINDEV_KEY` (`~/.ssh/id_ed25519`) to copy files.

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

## Local VMs in the launcher (development only)

Local VMs are off. The jobs behind these screens have run on real Hyper-V (see
[above](#proven-on-real-hyper-v)); the screens have not, and no signed hosted
image exists. Both of these are needed to turn them on:

1. The development program, which is never released or uploaded. Build the
   viewer and the Hyper-V helper first, then put the development launcher over
   the release one, in a folder only you can write:

       $dev = "$env:LOCALAPPDATA\omsubsys-dev"
       scripts\windows\build.ps1 -Out $dev
       scripts\windows\build.ps1 -Out $dev -Program winclient_dev.main=omsubsys.exe

   A folder made under `C:\` is usually writable by every signed-in account;
   from one of those the helper is not started. The development launcher also
   refuses to run as administrator.

2. `OMSUBSYS_LOCAL_VMS=1` in its environment.

The release program, `winclient.main`, passes `false` in code, so the variable
does nothing to it.

For the image, set either a local generation-2 VHDX and its hash, which is
checked before use:

| Variable | Value |
| --- | --- |
| `OMSUBSYS_LOCAL_VM_IMAGE` | The `.vhdx` file. |
| `OMSUBSYS_LOCAL_VM_IMAGE_SHA256` | Its SHA-256, 64 lowercase hexadecimal characters. |

or a signed manifest (untried, as no image is hosted):
`OMSUBSYS_LOCAL_VM_MANIFEST`, `OMSUBSYS_LOCAL_VM_KEY_ID` and
`OMSUBSYS_LOCAL_VM_KEY`.

Take the hash from the `*.provenance.json` the image build wrote
([vm-image-x64.md](vm-image-x64.md), on OMS-4), not from `Get-FileHash` of the
file you are about to check:

    $image = 'C:\path\to\omarchy-VERSION-x86_64.vhdx'
    $env:OMSUBSYS_LOCAL_VMS = '1'
    $env:OMSUBSYS_LOCAL_VM_IMAGE = $image
    $env:OMSUBSYS_LOCAL_VM_IMAGE_SHA256 = (Get-Content "$image.provenance.json" | ConvertFrom-Json).image.sha256
    & "$env:LOCALAPPDATA\omsubsys-dev\omsubsys.exe"

VM records and disks are under `%LOCALAPPDATA%\omsubsys\vms`, images under
`%LOCALAPPDATA%\omsubsys\images`.

The disk is offered from 64 GiB (shown as GB), the smallest the image supports,
and a disk is only ever enlarged, never shrunk. An image from OMS-4 at dfd2ecd
or later grows its partition and filesystem at boot to fill a larger disk, shown
in QEMU and on Hyper-V.

### To check by hand on real Hyper-V

None of these has been done by hand. Parts of 4, 5, 6, 10, 12 and 13 work
underneath, as listed above, but not through the launcher's windows. Use a test PC with Windows 11 Pro, Enterprise or
Education, signed in to its desktop, a throwaway VM, a shell that is **not**
elevated, and the folder above.

1. The release build with `OMSUBSYS_LOCAL_VMS=1` set shows no **On this
   computer** and no **+ Create VM**.
2. The development build run as administrator says why and stops.
3. With Hyper-V off: **On this computer** names the reason and the next step.
   **Set up Hyper-V** asks through UAC; declining it says so. From a folder
   others can write, it refuses before any prompt. No restart happens by
   itself. **Check again** follows the state after a restart or sign-out.
4. Create a VM. Each stage shows, and progress is still there after closing the
   window and reopening it from the tray. Create another with a larger disk and
   compare `df -h /` with the size chosen.
5. Cancel during the image copy and during first boot, then **Retry setup**.
   After a cancel during first boot, use **Turn off and retry…** if it is
   offered.
6. **Connect** opens apps; **Open terminal**, **Restart**, **Stop** and **Start**
   work. After a restart that changed the VM's address, **Connect** still works.
7. Make `ssh` fail in **Open terminal** (for example, restart the guest's sshd
   badly or block its port): the window stays open with the error.
8. **Show** gives the password `sudo` in the VM accepts, and it fits on the
   page. After **Copy**, Win+V does not list it; it pastes into that VM, and not
   into an app of another VM or SSH machine.
9. Double-click **Remove…**, **Force off…**, **Discard saved state…** and
   **Turn off and retry…**: each ends on its question with nothing done. With a
   question open, Space and Return answer no. **Cancel** does nothing else.
10. Pause the VM in Hyper-V Manager: it shows as paused, and **Resume VM**
    carries it on.
11. Quit during a setup: it asks first. Quit during **Stop**: the windows close,
    and the program ends when the VM is off. Start it again in each case and
    check the VM's state.
12. `%LOCALAPPDATA%\omsubsys\vms\ID\keys\client` is gone after **Stop**, after
    shutting the guest down from inside, and after restarting the PC (once the
    launcher has looked).
13. Delete the VM in Hyper-V Manager: the launcher says it is missing, and
    **Remove…** asks twice.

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

## First-boot seeding against a real guest

`winlocalvm`'s `qemu:` test runs `provision` with the real `ssh.exe`, DPAPI,
seed disk and agents against the x86-64 image under QEMU; only Hyper-V is
faked. It skips unless these are set:

| Variable | Value |
| --- | --- |
| `OMSUBSYS_SEED_E2E` | An empty scratch folder. |
| `OMSUBSYS_SEED_E2E_AGENTS` | A folder with `install-linux.sh` and `linux-agents.tar`. |
| `OMSUBSYS_SEED_E2E_PORT` | The guest's forwarded SSH port on the QEMU host. |
| `OMSUBSYS_SEED_E2E_ADDRESS` | That host as seen from Windows; by default `10.0.2.2`, for a Windows VM on QEMU user networking on the same host. |

The test expects the guest to lose power part way through its first boot, so the
overlay needs the injection `scripts/vm-image/test/boot-test` makes for its
`inside-provisioning` case (a test-only edit of a throwaway overlay that powers
off once). Then:

1. Once `vms\0123456789abcdef0123456789abcdef\seed.vhdx` appears in the scratch
   folder, copy it to the Linux host and run
   `scripts/vm-seed/boot-seed IMAGE seed.vhdx WORK PORT`, with the overlay
   already in `WORK/disk.qcow2`. The guest powers off.
2. Once a file `stopped` appears in the scratch folder, run `boot-seed` again
   with an unmodified copy of the seed.

`scripts/vm-seed/check-seed` reads the disk with other people's tools, and with
`--used` checks that a finished guest left no private key in any block.

Do not run the test from a shell reached over SSH into Windows. There `ssh.exe`
does not exit once it has written to a pipe, and does not forward a piped stdin.
Start it from the desktop, or from a scheduled task with an S4U logon.
