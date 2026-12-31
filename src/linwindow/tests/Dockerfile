# An X server, a small window manager and the tools the tests drive the window
# with. The release is new enough to run a program built on the host.
FROM ubuntu:26.04
RUN apt-get update && apt-get install -y --no-install-recommends \
    openbox python3 python3-xlib util-linux x11-apps x11-utils x11-xkb-utils \
    x11-xserver-utils xclip xdotool xfonts-base xauth xvfb \
    && rm -rf /var/lib/apt/lists/*
