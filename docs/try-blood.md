# Trying the Blood client on a real machine

Run the Blood client, X11 agent, Wayland agent and server against your Omarchy
machine while the installed setup stays as it is.

    scripts/try-blood HOST

`HOST` is the SSH name you already use. It has to work without a password or a
new host key (`ssh HOST true`), and your login shell there has to read POSIX
shell commands: with fish neither the installed client nor this one connects. The pinned commits of the Linux programs are in
`scripts/try-pins`. The Mac needs Docker (to build the Linux
programs, several minutes the first time) and the Blood toolchain
(`scripts/blood-env` says where).

| Command | What it does |
| --- | --- |
| `scripts/try-blood --check HOST` | Looks at the host and prints versions and warnings. Changes nothing. |
| `scripts/try-blood HOST` | Says what it will change, asks, installs the trial and runs the client. |
| `scripts/try-blood --wayland HOST` | Lists Wayland windows and saves a picture of one. Sends no input. |
| `scripts/try-blood --undo` | Stops the trial client, lists what the trial installed, asks, and removes it. |

Options:

- `--dir DIR` uses another Mac folder. Give it to `--undo` too.
- `--yes` does not ask. With `--undo` it keeps the logs and pictures.
- `--no-run` installs without starting the client.
- `--take-over` is for a host that a trial in another Mac folder installed to,
  for example one that was deleted by hand: it replaces that install, or with
  `--undo HOST` removes it.
- With `--undo`: `--remove-logs` deletes the logs and pictures without asking,
  and `--mac-only` removes the Mac side and leaves the hosts for later.

## What undo removes

- Logs and pictures stay unless you say yes or give `--remove-logs`.
- On the host, anything it does not know in `~/.omsubsys-try`, or a link put in
  place of one of its folders, stays and is listed. The trial is then not fully
  removed, and the Mac folder stays too: move the thing away and run `--undo`
  again.
- On the Mac, anything it does not know in the trial folder stays and is listed.
  But some folders belong to the trial whole, and files you add to them go with
  them: the app (`app/omsubsys-blood.app`), `home/.ssh/seams-vm`, and under
  `home/Library`: `Application Support/omarchy-launchpad`, `Caches`,
  `HTTPStorages`, `Preferences` and `Saved Application State`.

## What it keeps apart

- On the host everything is in `~/.omsubsys-try`. `~/.local/bin`, the installed
  server and its socket, and running applications are not touched.
- On the Mac the app, its profile, its Dock apps and the logs are in
  `~/omsubsys-try` (`--dir` changes it). Outside it are `dist/` and `blood/dist/`
  in this checkout, Docker images and build cache, possibly the preferences file
  `dev.omarchy.omsubsys.try`, and a short-lived SSH socket in `~/.ssh`. The
  installed omsubsys app keeps its own.

## What is shared

- **The Mac clipboard**, by design: there is one, and the installed app uses it
  too. A trial window gets the Mac's text when you switch to it, and what you
  copied in it reaches the Mac when you switch away.
- **Your desktop session.** Applications opened in the trial are real ones. The
  Mac window's close button only detaches; "Close Remote Window" closes the real
  window. Opening or resizing a window in the trial can float, resize or raise
  the real window under Hyprland.
- **Chromium and web apps use the omsubsys browser profile**, under
  `~/.local/share/omarchy-launchpad`, not your everyday one. A browser that the
  installed setup already has open there is the one the trial shows. A custom
  Chromium entry or another default browser uses its usual profile.
- **Locking and unlocking** use the host's own lock screen.

## What the trial cannot check

- **Clipboard contents other than plain text**, such as pictures and files.
  They are not exchanged.
- **Installing agents from the app.** "Set up access" and the command line
  install write to `~/.local/bin`, so the trial refuses them on your hosts.
- **Local VM setup.** Use `scripts/trial-vm`, which keeps a VM in a folder of
  its own; its first lines say how.
- **Starting from a pinned Dock icon.** A Dock app pinned from the trial does not
  start by itself: open applications from the trial's launcher.

## Known faults in this build

Fixes for these are written but not yet merged here, or are on their way. Note
them only if you see something worse than described.

- If the network drops again just as the launcher is reading the application
  list, the list can stay empty until you press Refresh.
- Text copied in a remote window is lost if the connection drops before you
  switch away from that window.
- A Dock application whose session ends while its menu is open stays until the
  menu is closed.
- A large window that animates, such as a video at 4K, can be slow to draw.

## Checklist

Most important first. Note the step number for anything that fails. Steps marked
**[Second monitor]**, **[Laptop lid]** or **[Flaky Wi-Fi]** need that; skip them
if you cannot make it happen.

### Start

| # | Do | Expect | If not, write down |
| --- | --- | --- | --- |
| 1 | `scripts/try-blood --check HOST`, then `scripts/try-blood HOST` and answer `y` | Versions and warnings; the install ends with "The installed programs there are unchanged"; the launcher lists the host's applications with names and icons. | The warnings, the last lines in the terminal, `report.txt`. |
| 2 | Open a terminal. In its first moment, type a letter. Then hold Shift for a whole sentence, try `!@#$ {}`, Caps Lock, Ctrl-C, Ctrl-L, Ctrl-R and Alt-B | The first key arrives. Capitals, symbols and shortcuts are right, in your own keyboard layout. | The exact keys, what appeared, your layout, XWayland version. |
| 3 | Type on the Omarchy machine's own keyboard, then again in the Mac window | Shift, Ctrl and Caps Lock still behave; nothing stays held. | Which key stuck or was ignored. |
| 4 | Type in a GTK application and in Firefox, with a capital and a Ctrl shortcut in each | The same as in the terminal. | Application, key, result. |

### Mouse and clipboard

| # | Do | Expect | If not, write down |
| --- | --- | --- | --- |
| 5 | Click into a covered window and an unfocused one; click near the right edge and just above the Dock, once with a notification showing on the host and once without | Each click lands where the pointer is. | Where you clicked, where it landed, whether a notification was up. |
| 6 | Drag to select text, scroll with the trackpad both ways; if you have one, use an application that locks the pointer | Selection follows the pointer; scrolling is smooth and the right way; a locked pointer stays usable and comes back. | Application and what the pointer did. |
| 7 | Text copied on the Mac, including a password from a password manager, goes to the host when you switch to a trial window, the same as in the installed app. Copy on the Mac, switch to a remote window and paste; copy there, switch to a Mac application and paste. Include several lines and non-ASCII text. Do it again after a window has reconnected (step 17 or 19) | The text arrives unchanged both ways, also after the reconnect. | Direction and what arrived; not any private text. |

### Windows and picture

| # | Do | Expect | If not, write down |
| --- | --- | --- | --- |
| 8 | Resize a window quickly, also while it plays a video or animation | The picture follows, without freezing, garbage or the window closing. | Application, size, how long it stayed wrong, `client.log`. |
| 9 | Make it fullscreen and back; open a second window of the same application | Both work and keep their own content. | What happened to which window. |
| 10 | Set the host's scale to 1, 1.5 and 2 in turn, opening a window at each | Sharp, correctly sized, and clicks land right. | Scale, window size, where a click landed. |
| 11 | **[Second monitor]** Move windows between two monitors with different scales | They stay sharp and clicks stay accurate. | Both monitors' sizes and scales. |
| 12 | Play a video, then open the menu bar menu over it and resize the window | Video keeps moving; the menu opens at once. | What stalled and for how long. |

### Applications

| # | Do | Expect | If not, write down |
| --- | --- | --- | --- |
| 13 | With Chromium already open natively on the host, open Chromium and a web app in the trial, close their windows and open them again | They show and take input; reopening works. The omsubsys profile is shared, as above. | Which one failed, and whether the host's own windows changed. |
| 14 | Open ChatGPT or another AppImage | It opens once and takes input. | Application name and `client.log`. |
| 15 | Open an application that survives a disconnect, close the Mac window with its close button, open it again; then quit the app on the host while its window is open | The same session comes back; after the quit the Mac window closes and says so at most once. | What reappeared or stayed behind. |
| 16 | A Dock application: check its icon and name, its menus, and Quit | Its own icon and name; Quit closes only that application. | What the Dock and menu showed. A pinned icon cannot start a trial app. |

### Connection

| # | Do | Expect | If not, write down |
| --- | --- | --- | --- |
| 17 | **[Flaky Wi-Fi]** Turn Wi-Fi off and on twice, then make five short drops | Each time the window says "Reconnecting" and carries on without opening duplicates. | Which drop failed, the window title, `client.log`. |
| 18 | **[Flaky Wi-Fi]** Hold Shift while the network drops; while a window reconnects, type in another Mac application | Shift is not stuck afterwards; the reconnecting window does not steal your typing. | Which key stuck, or where the typing went. |
| 19 | **[Laptop lid]** Close the lid for over 5 minutes, then open it | Windows reconnect, or say plainly that the session ended. | How long it was closed and what each window showed. |

### Mac side

| # | Do | Expect | If not, write down |
| --- | --- | --- | --- |
| 20 | Use the menu bar icon and menu; open Manage Machines and add, edit and remove a second entry using only the keyboard | Every control is reachable and labelled. An added host has no trial on it, so it is reported as not ready; nothing is installed there. | The control you could not reach, and the message shown. |
| 21 | Quit with the menu open, start again with `scripts/try-blood HOST`, then quit from the Dock | The client quits cleanly both times; applications on the host keep running. | What stayed open; the last lines of `client.log`. |
| 22 | Lock the host, choose "Unlock Omarchy…", give a wrong password, then the right one; lock again and press Esc in the dialog | The wrong one is reported; the right one unlocks; Esc cancels. The password is stored and logged nowhere. | The message and the host's state; never the password. |
| 23 | `scripts/try-blood --wayland HOST` with a native Wayland window open | A list of windows and a correct picture of the one you choose. | The error line and the Hyprland version. |

### Afterwards

| # | Do | Expect | If not, write down |
| --- | --- | --- | --- |
| 24 | `scripts/try-blood --undo`, answering `y`; then use the installed omsubsys app | It lists what it removes on the host and the Mac and removes it; the installed app works as before. | What it listed, what stayed, what the installed app does now. |

Local virtual machines are not part of this trial: run `scripts/trial-vm --check`
on a built agent and follow what `scripts/trial-vm` prints.

## Reporting a problem

Each run has a folder under `~/omsubsys-try/logs/`: `report.txt` (versions, host
facts, warnings), the build logs and `client.log`. Attach the folder, with the
step number and what you saw. It holds no passwords, typed text, pictures or
window titles; it does name the host. `--undo` keeps the folder unless you say
otherwise.
Pictures from `--wayland` are in `~/omsubsys-try/pictures` and show window
contents.
