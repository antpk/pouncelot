# Ubuntu 22.04 base: the AppImage does not bundle glibc, so it runs only where
# glibc is at least as new as here (2.35). An old base makes one AppImage run
# on Ubuntu 22.04, Debian 12, Fedora, SteamOS and everything newer. Do not move
# to a newer base without a reason: scripts/build-appimage.sh fails when a
# bundled file needs a newer glibc than GLIBC_LIMIT there.
# What Ubuntu has too old (FFmpeg, dav1d, spice-gtk) is built from source.
FROM docker.io/library/ubuntu:22.04@sha256:9040fa528ca1bf83869d9572c53fa2047335e980ac5606774b369d3363d97591 AS base
ENV DEBIAN_FRONTEND=noninteractive
# glib to zlib is what the SPICE library and FFmpeg need; the X11 and Mesa
# packages are for the tests that open windows.
RUN printf 'Acquire::Retries "5";\n' > /etc/apt/apt.conf.d/80-retries \
    && apt-get update && apt-get install -y --no-install-recommends \
    build-essential ca-certificates clang cmake curl file git libclang-dev patchelf \
    pkg-config python3 xz-utils \
    libasound2-dev libexpat1-dev libssl-dev libudev-dev \
    libglib2.0-dev libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev \
    libjpeg-turbo8-dev libjson-glib-dev liblz4-dev libpixman-1-dev \
    zlib1g-dev \
    libwayland-dev libxkbcommon-dev libxkbcommon-x11-dev \
    libx11-dev libx11-xcb-dev libxcb1-dev libxcursor-dev libxi-dev libxrandr-dev \
    libegl1 libgl1-mesa-dri libvulkan1 mesa-vulkan-drivers xauth xvfb \
    && rm -rf /var/lib/apt/lists/*

# FFmpeg and the SPICE client library, built without the parts Pouncelot does
# not use. A stage of its own, so their build tools stay out of the image.
FROM base AS libraries
RUN apt-get update && apt-get install -y --no-install-recommends \
    meson nasm ninja-build perl python3-pyparsing python3-six \
    && rm -rf /var/lib/apt/lists/*
COPY scripts/build-ffmpeg.sh /tmp/
RUN bash /tmp/build-ffmpeg.sh /opt/ffmpeg
COPY scripts/build-spice-gtk.sh /tmp/
RUN bash /tmp/build-spice-gtk.sh /opt/spice-gtk

FROM base
COPY --from=libraries /opt/ffmpeg /opt/ffmpeg
COPY --from=libraries /opt/spice-gtk /opt/spice-gtk
# pkg-config finds them for cargo, and the loader finds them for the tests and
# for linuxdeploy.
ENV PKG_CONFIG_PATH=/opt/ffmpeg/lib/pkgconfig:/opt/spice-gtk/lib/pkgconfig:/opt/spice-gtk/share/pkgconfig \
    LD_LIBRARY_PATH=/opt/ffmpeg/lib:/opt/spice-gtk/lib

# The target folder is the container's own: programs that a native build left
# in target/ need this computer's newer glibc and would not start in here.
# CARGO_HOME stays at /usr/local/cargo so the Makefile's registry/git volume
# mounts keep working unchanged.
ENV RUSTUP_HOME=/usr/local/rustup \
    CARGO_HOME=/usr/local/cargo \
    PATH=/usr/local/cargo/bin:$PATH \
    CARGO_TARGET_DIR=/app/target/container
ARG RUSTUP=1.28.2
ARG RUSTUP_SHA256=20a06e644b0d9bd2fbdbfd52d42540bdde820ea7df86e92e533c073da0cdd43c
RUN curl -fsSL --retry 3 -o /tmp/rustup-init "https://static.rust-lang.org/rustup/archive/${RUSTUP}/x86_64-unknown-linux-gnu/rustup-init" \
    && echo "${RUSTUP_SHA256}  /tmp/rustup-init" | sha256sum -c - \
    && chmod +x /tmp/rustup-init \
    && /tmp/rustup-init -y --no-modify-path --profile minimal --default-toolchain 1.101.0 --component clippy --component rustfmt \
    && rm /tmp/rustup-init

WORKDIR /app

# Persistent volumes for Cargo dependency cache.
# Mounted from named volumes (managed via the Makefile) to avoid
# re-downloading dependencies on every run.
# Note: /app/target is NOT a volume — it lives on the host filesystem
# via the $(PWD):/app bind mount in the Makefile.
VOLUME ["/usr/local/cargo/registry", "/usr/local/cargo/git"]

# No COPY needed — source is always mounted via -v in Makefile
