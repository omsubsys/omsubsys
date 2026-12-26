# X11 and sshd fixture for scripts/test-native. It builds no bridge code.
# Same Debian release as the agent's build image. The script compiles
# fixture.c here. The agent launches entries with gio (libglib2.0-bin), and the
# guest server check restarts the server with pkill (procps).
FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends \
    gcc libc6-dev libglib2.0-bin libx11-dev openssh-client openssh-server procps python3 \
    x11-apps xauth xfonts-base xvfb \
    && rm -rf /var/lib/apt/lists/* /etc/ssh/ssh_host_* \
    && useradd --create-home --shell /bin/sh bridge
