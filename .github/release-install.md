## Install on macOS

1. Download `omsubsys-…-macos.dmg` below and open it.
2. Drag `omsubsys` to Applications.
3. Open it from Applications. macOS blocks it the first time: allow it under System Settings → Privacy & Security → Open Anyway.

Needs an Apple silicon Mac with macOS 14.4 or later.

## Install on Linux

1. Download `omsubsys-…-linux-amd64.deb` below.
2. In the folder you saved it to, run `sudo apt install ./omsubsys-*.deb`.

Needs Ubuntu 26.04 on x86-64, with an x86-64-v3 processor (most since 2013 to 2015). The package refuses to install on an older one. It connects to SSH machines only, with no local VMs yet. See [known limits](https://github.com/omsubsys/omsubsys/blob/main/docs/linux.md#known-limits).
