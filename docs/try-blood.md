# Trying the Blood client on a real machine

Run the Blood client, X11 agent, Wayland agent and server against your Omarchy
machine while the installed setup stays as it is.

    scripts/try-blood HOST

`HOST` is the SSH name you already use. It has to work without a password or a
new host key (`ssh HOST true`). The pinned commits of the Linux programs are in
`scripts/try-pins`. The Mac needs Docker (to build the Linux
programs, several minutes the first time) and the Blood toolchain
(`scripts/blood-env` says where).

| Command | What it does |
| --- | --- |
| `scripts/try-blood --check HOST` | Looks at the host and prints versions and warnings. Changes nothing. |
| `scripts/try-blood HOST` | Says what it will change, asks, installs the trial and runs the client. |
| `scripts/try-blood --wayland HOST` | Lists Wayland windows and saves a picture of one. Sends no input. |
| `scripts/try-blood --undo` | Lists what the trial installed, asks, and removes it. |

## What it keeps apart

- On the host everything is in `~/.omsubsys-try`. `~/.local/bin`, the installed
  server and its socket, and running applications are not touched.
- On the Mac everything is in `~/omsubsys-try` (`--dir` changes it): the app, its
  profile, its Dock apps and the logs. The installed omsubsys app keeps its own.

## What is shared

- **The Mac clipboard**, by design.
- **Your desktop session.** Applications opened in the trial are real ones.
  Closing a window in the trial closes it.
- **Chromium and web apps use the same browser profile.** A browser that the
  installed setup already has open is the one the trial shows. The profile
  cannot be separated without also moving the applications' other data.
- **Locking and unlocking** use the host's own lock screen.

## What the trial cannot check

- **Installing agents from the app.** "Set up access" and the command line
  install write to `~/.local/bin`, so the trial refuses them on your hosts.
- **Local VM setup.** Use `scripts/trial-vm`, which keeps a VM in a folder of
  its own; its first lines say how.
- **Starting from a pinned Dock icon.** A Dock app pinned from the trial does not
  start by itself: open applications from the trial's launcher.

## Checklist

Most important first. Stop and report at the first failure that matters to you.

| # | Do | Expect |
| --- | --- | --- |
| 1 | `scripts/try-blood --check HOST` | Architecture, XWayland and Hyprland versions, and any warnings. |
| 2 | `scripts/try-blood HOST`, answer `y` | Versions are printed, the install ends with "The installed programs there are unchanged", and the launcher window opens. |
| 3 | Look at the launcher | The host's applications with names and icons. |
| 4 | Open a terminal from the launcher | A Mac window with that terminal, sharp and responsive. |
| 5 | Type `abc ABC !@#$ {}` | Exactly those characters. |
| 6 | Press Ctrl-C, Ctrl-L and Alt-B in the terminal | Interrupt, clear, back one word. |
| 7 | Click, drag to select, scroll | Each lands where the pointer is and scrolls the right way. |
| 8 | Resize the Mac window | The remote window follows. |
| 9 | Open a second application | Both windows work at once. |
| 10 | Close the trial window with the Mac's close button, reopen the application | It comes back as you left it. |
| 11 | Turn Wi-Fi off for 20 seconds, then on | The window says it is reconnecting and carries on without reopening. |
| 12 | Open Chromium or a web app | It shows; typing and links work. See the shared profile above. |
| 13 | Quit the client, run `scripts/try-blood HOST` again | Same applications; a running one is shown, not started twice. |
| 14 | Copy text on the Mac and paste it in a remote window, then copy there and paste on the Mac | The text arrives unchanged both ways. |
| 15 | Lock the host, then choose "Unlock Omarchy…" from the menu bar item | The host unlocks after your password; nothing is stored or logged. |
| 16 | `scripts/try-blood --wayland HOST` with a native Wayland window open | A list of windows and a correct picture of the one you choose. |
| 17 | Choose "Manage Machines" from the menu bar item | The window lists the trial's host and shows it as reachable. |
| 18 | Use the installed omsubsys app | It works as before the trial. |
| 19 | `scripts/try-blood --undo`, answer `y` to both | It lists the host and Mac files, removes them, and the installed app still works. |

<!-- Items collected from the work packages go here, in order of importance. -->

## Reporting a problem

Each run has a folder under `~/omsubsys-try/logs/`: `report.txt` (versions, host
facts, warnings), the build logs and `client.log`. Attach the folder, with the
step number and what you saw. It holds no passwords, typed text, pictures or
window titles; it does name the host. Copy it before `--undo`, which removes it.
Pictures from `--wayland` are in `~/omsubsys-try/pictures` and show window
contents.
