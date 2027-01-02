# omsubsys on macOS

Releases need an Apple silicon Mac with macOS 14.4 or later. Stable releases are tagged `v*`. The `nightly` and `bleeding-edge` releases track `main`.

Upgrading from Omarchy Remote Launchpad? Quit the old app before opening `omsubsys.app`. The new app uses the same saved machines, VM disks, and SSH settings. Once you've opened the new app, you can remove the old app from Applications.

## First use

Choose **Set up Omarchy** on first launch. Start Docker Desktop and review the suggested VM settings. You can change the guest account and resources under **Customize settings…**. Choose **Create and start VM**. omsubsys prepares the disk, starts Omarchy in the background, installs the bridge agent, and opens your app catalogue without a guest sign-in on first boot.

If you already have an Omarchy machine, choose **Use SSH…**. Enter an SSH alias or `user@host` that works with key-based login in Terminal, then save it and choose **Connect**. To add another machine or start a saved VM, open **Manage Machines**.

X11 and Xwayland apps open in individual macOS windows. omsubsys gives Google Chrome and Omarchy web apps that use Chrome separate X11 profiles. Omarchy Terminal opens the guest shell in macOS Terminal over SSH. Apps that require native Wayland still need Wayland window streaming.

On a connected VM, choose **Install apps…** to open Omarchy Terminal. After installing an app with a desktop launcher, return to omsubsys and choose **Refresh**.

You can supply a guest password for later sign-ins and `sudo`. If you leave it blank, omsubsys generates one and saves it in the owner-only file `~/Library/Application Support/omarchy-launchpad/VMs/<workspace-id>/shell/guest-password`.

In **Manage Machines**, **Remove** stops the selected VM and deletes its disk files. If that VM was active, it also clears the current selection.
