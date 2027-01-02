# omsubsys on Linux

The Linux client shows apps from an SSH machine in their own windows. It does not run local VMs yet.

It needs:

- Ubuntu 26.04 on x86-64, with its GNOME desktop
- an x86-64-v3 processor (most since 2013 to 2015)
- an Omarchy machine you can sign in to with an SSH key

## Install on Ubuntu

1. Download `omsubsys-*-linux-amd64.deb` from [Releases](https://github.com/omsubsys/omsubsys/releases).
2. In the folder you saved it to, run `sudo apt install ./omsubsys-*.deb`.
3. Open `omsubsys` from the app grid.

## First use

1. Make sure the machine accepts your SSH key, for example with `ssh-copy-id user@host`.
2. In omsubsys, choose **Use SSH…**, enter an SSH alias or `user@host`, then choose **Save Machine** and **Connect**.
3. For a machine that is not in `known_hosts`, compare the fingerprint with the machine's own, then choose **Trust and connect**.
4. If the machine has no bridge agent, choose **Install agent**. It goes in `~/.local/bin` there.
5. Pick an app and choose **Open App**.

Each app has its own dock entry, named after the app and the machine, and you can pin it. Closing the launcher leaves app windows open. **Lock** locks the Omarchy session.

## Upgrade and uninstall

To upgrade, close omsubsys and its windows, download the newer `.deb` and install it the same way. Saved machines are kept. **Install agent**, on a machine's page under **Machines…**, replaces the agents there with the ones from your version.

To uninstall, run `sudo apt remove omsubsys`. This leaves your saved machines, the dock entries and icons made for remote apps, the keys you accepted in `~/.ssh/known_hosts`, and the agents on your Omarchy machines. To delete the local data too:

```sh
rm -rf ~/.local/share/omsubsys
rm -f ~/.local/share/applications/io.github.omsubsys.app_*.desktop
rm -f ~/.local/share/icons/hicolor/128x128/apps/io.github.omsubsys.app_*.png
```

If you set `XDG_DATA_HOME`, these are under it instead. Removing a machine in omsubsys deletes that machine's dock entries and icons. Close its windows first.

## Troubleshooting

- **Your SSH key was refused.** omsubsys cannot ask for a password or passphrase. If your key has a passphrase, run `ssh-add` and choose **Try again**. If the machine only accepts passwords, turn on public key login there and run `ssh-copy-id user@host`.
- **The host key has changed.** Someone may be intercepting the connection. Only if you know why it changed, for example you reinstalled the machine, remove the old key with `ssh-keygen -R HOST` (`ssh-keygen -R '[HOST]:PORT'` for a port other than 22). `HOST` is the name in `known_hosts`, which for an SSH alias is usually its `HostName`. Then choose **Try again**.
- **No window opens.** Run `omsubsys` in a terminal. If it says it needs a display and a Vulkan driver, run `sudo apt install mesa-vulkan-drivers`, or install your graphics card's Vulkan driver.
- **The package refuses to install.** The processor is older than x86-64-v3. In a virtual machine, choose a processor model that passes the host's features through, such as `host`.

## Known limits

- The picture is slightly soft at 125% and 150% display scaling.
- Shortcuts that GNOME keeps, such as those with Super, never reach the remote app.
- There is no horizontal scrolling.
- Input methods such as IBus are untested.
- Some punctuation is wrong when the Omarchy machine uses a keyboard layout other than US.
- Closing a window only detaches from it. The app keeps running.
- Reopening an app that has several windows brings back only one.
- Pressing on a window, dragging onto a menu item and releasing does not select it.
- Only plain text is copied, up to 1 MiB. Larger text copied in a remote app is not sent, and a message says so if the app runs under X11.
- A popup that a remote browser opens, such as a sign-in window, may not appear if the Omarchy desktop or another viewer was used in the 6 seconds before it.
- Text copied from a remote app is lost when that app's viewer exits, such as when you close its last window.
- Locking a machine closes its windows on this computer. The apps keep running.
