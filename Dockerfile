# Arch Linux base: SteamOS (the target machine) is Arch-based, and Arch ships
# the same FFmpeg 9.x (libavcodec.so.63) that ffmpeg-next 9.1 binds against.
# The previous Debian trixie image only had FFmpeg 7.1.
# Pinned: the AppImage does not bundle glibc, so the build must never link a
# newer glibc than the SteamOS target ships. Both the base image (digest) and
# the package set (Arch Linux Archive snapshot) are frozen; bump them together,
# deliberately, after checking the target's glibc (`ldd --version`).
# Snapshot 2026-12-16: glibc 2.44, FFmpeg 9.1 (libavcodec.so.63).
FROM docker.io/library/archlinux:base-devel@sha256:3dde0fca7dc76d464db92f9efeeb5a2d0559719c94b7dbb646b52f73fc1bff5e
ARG ARCH_SNAPSHOT=2026/12/16
RUN echo "Server = https://archive.archlinux.org/repos/${ARCH_SNAPSHOT}/\$repo/os/\$arch" > /etc/pacman.d/mirrorlist

# System dependencies for building Rust crates and video processing.
# Winit uses X11/Wayland for windowing (not GTK) — only include what winit needs.
RUN pacman -Syu --noconfirm --needed \
    pkgconf \
    cmake \
    git \
    openssl \
    expat \
    opus \
    ffmpeg \
    wayland \
    libx11 \
    libxcb \
    mesa \
    glib2 \
    libxkbcommon \
    libxkbcommon-x11 \
    alsa-lib \
    xorg-server-xvfb \
    clang \
    gtk4 \
    libsoup3 \
    systemd-libs \
    v4l-utils \
    rustup \
    patchelf \
    file \
    && pacman -Scc --noconfirm

# Rust toolchain pinned to the version the Debian image used (rust:1.95).
# CARGO_HOME stays at /usr/local/cargo so the Makefile's registry/git volume
# mounts keep working unchanged.
ENV RUSTUP_HOME=/usr/local/rustup \
    CARGO_HOME=/usr/local/cargo \
    PATH=/usr/local/cargo/bin:$PATH
RUN rustup default 1.95 \
    && rustup component add clippy rustfmt

WORKDIR /app

# Persistent volumes for Cargo dependency cache.
# Mounted from named volumes (managed via the Makefile) to avoid
# re-downloading dependencies on every run.
# Note: /app/target is NOT a volume — it lives on the host filesystem
# via the $(PWD):/app bind mount in the Makefile.
VOLUME ["/usr/local/cargo/registry", "/usr/local/cargo/git"]

# No COPY needed — source is always mounted via -v in Makefile
