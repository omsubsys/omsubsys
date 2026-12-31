# X11 and sshd fixture for tests/linux-viewer/run.sh. It builds no bridge code.
FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends \
    gcc libc6-dev libglib2.0-bin libx11-dev openssh-server procps xauth xvfb \
    && rm -rf /var/lib/apt/lists/* /etc/ssh/ssh_host_* \
    && useradd --create-home --shell /bin/sh bridge
