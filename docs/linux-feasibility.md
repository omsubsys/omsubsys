# Linux client on Ubuntu: what was proven (OMS-64)

Checked on 2026-12-31 on Ubuntu 26.04.1, GNOME Shell and Mutter 50.1, Wayland
session with Xwayland, clang 21, Blood 0.0.23, in a virtual machine that renders
in software (llvmpipe). Input was sent as virtual hardware, through QEMU.

## Verdict

* **Launcher (`ui`): go, run on Xwayland.** On Wayland it works but has no title
  bar; it moves and resizes only with Super and drag. With `WAYLAND_DISPLAY`
  unset it has a GNOME title bar, moves and resizes normally, and looks as sharp
  at 100%, 150% and 200%. `Exec=env -u WAYLAND_DISPLAY omsubsys` in the desktop
  entry does this.
* **Viewer (`linwindow`, pure Blood X11): go.** GNOME frames the window, the
  picture is pixel-exact at 100%, and keys, three buttons, the vertical wheel,
  move, resize, minimise, close, raise with an activation token and clipboard
  text in both directions work.
* **Inline assembly: keep the wrapper** (`scripts/linux-cc`). It works with
  clang 21. The lasting fix belongs upstream in Blood or `ui`.

## Scaling

GNOME 50 never enlarges an Xwayland window. Xwayland runs at the monitor scale
rounded up, and GNOME shrinks the result at fractional scales, so `scale_percent`
is right in X pixels and nothing is scaled twice. A window of 800 x 600 X pixels
on a 3840 x 2160 monitor:

| GNOME scale | `scale_percent` | X screen    | Size on the monitor |
| ----------- | --------------- | ----------- | ------------------- |
| 100%        | 100             | 3840 x 2160 | 800 x 600           |
| 125%        | 200             | 6144 x 3456 | 500 x 375           |
| 150%        | 200             | 5120 x 2880 | 600 x 450           |
| 200%        | 200             | 3840 x 2160 | 800 x 600           |

The `xwayland-native-scaling` setting that Ubuntu ships no longer exists in
Mutter 50; changing it made no difference. Fractional output is resampled.

## Drawing time

One `linwindow.Desktop.draw` call: copy the picture, fit it if the sizes differ,
copy it into shared memory, and wait for the X server to read it. It does not
include making the picture or GNOME putting it on screen. Software-rendered VM.

| Picture into window                     | Frames | Median ms | p95 ms | Max ms |
| --------------------------------------- | ------ | --------- | ------ | ------ |
| 1080p into 1920 x 1080 (two runs)       | 2 x 300 | 2.5, 3.4 | 5.2, 7.0 | 8.3, 19.2 |
| 1080p into 1853 x 1011                  | 100    | 9.3       | 10.7   | 12.9   |
| 4K into 3840 x 2160 (two runs)          | 2 x 200 | 13.7, 13.3 | 20.1, 16.9 | 28.3, 33.0 |
| 1080p into 3840 x 2160 (two runs)       | 2 x 100 | 16.4, 16.3 | 20.5, 20.3 | 23.2, 24.7 |
| 4K into 1920 x 1080 (two runs)          | 2 x 100 | 23.7, 25.3 | 35.5, 32.9 | 39.9, 40.1 |

## Gaps in Blood's `ui`

* It never completes startup notification: the busy cursor stays about 15 s and
  the dock icon appears late. Sending the X11 `remove:` message for
  `DESKTOP_STARTUP_ID` ends it, on Wayland too.
* It cannot raise its window. The launcher hides and shows it, which brings it
  to the front with focus but loses its position.
* On Wayland it uses whole-number buffer scales only.

## Not tested

Real graphics hardware, more than one monitor, the horizontal wheel (QEMU sent
none), and the viewer showing a remote application.
