# The tools scripts/make-deb needs where the host is not Ubuntu, and the
# libraries the programs link, which dpkg-shlibdeps reads to name the
# dependencies. A new library in the programs has to be added here.
FROM ubuntu:26.04
RUN apt-get update && apt-get install -y --no-install-recommends \
    binutils chrpath dpkg-dev imagemagick xz-utils \
    libfontconfig1 libfreetype6 libharfbuzz0b libvulkan1 libwayland-client0 \
    libxcb-randr0 libxcb1 libxkbcommon0 \
    && rm -rf /var/lib/apt/lists/*
