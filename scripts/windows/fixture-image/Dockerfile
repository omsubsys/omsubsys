# The throwaway Linux host of scripts/windows/fixture: sshd, Xvfb with a window
# manager, the pinned agents and a few applications. Same Debian release as the
# agents' build image. It holds no keys: up adds one, sshd makes its own.
FROM debian:bookworm-slim AS smoke
RUN apt-get update && apt-get install -y --no-install-recommends gcc libc6-dev libx11-dev \
    && rm -rf /var/lib/apt/lists/*
COPY fixture.c /tmp/
# The window manager gives focus. Asking before the window is mapped is fatal here.
RUN sed -i '/XSetInputFocus/d' /tmp/fixture.c \
    && cc /tmp/fixture.c -o /omsubsys-fixture -lX11

FROM debian:bookworm-slim
# libgtk-3, gdk-pixbuf, librsvg and Adwaita are what remote/icons.py loads.
RUN apt-get update && apt-get install -y --no-install-recommends \
    adwaita-icon-theme dbus dbus-x11 fonts-dejavu-core libglib2.0-bin librsvg2-common \
    mousepad netsurf-gtk openbox openssh-server procps python3 x11-apps x11-utils xauth \
    xfonts-base xterm xvfb \
    && rm -rf /var/lib/apt/lists/* /etc/ssh/ssh_host_* \
    && useradd --create-home --shell /bin/sh bridge \
    && usermod -p '*' bridge
# NetSurf names its icon as a file, which the icon theme does not resolve.
RUN sed -i 's|^Icon=netsurf.png$|Icon=/usr/share/pixmaps/netsurf.png|' /usr/share/applications/netsurf-gtk.desktop
COPY --from=smoke /omsubsys-fixture /usr/local/bin/
COPY --chmod=644 xeyes.desktop omsubsys-fixture.desktop /usr/share/applications/
COPY --chown=bridge:bridge --chmod=755 x11-bridge-agent wayland-bridge-agent /home/bridge/.local/bin/
COPY --chmod=755 entry /usr/local/sbin/fixture-entry
ENTRYPOINT ["/usr/local/sbin/fixture-entry"]
