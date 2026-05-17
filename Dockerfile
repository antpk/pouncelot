FROM rust:1.95-slim-trixie

# Install system dependencies for building Rust crates and video processing
# Winit uses X11/Wayland for windowing (not GTK) — only include what winit needs
RUN apt-get update && apt-get install -y \
    pkg-config \
    libssl-dev \
    libavcodec-dev \
    libavformat-dev \
    libavutil-dev \
    libswscale-dev \
    libswresample-dev \
    libavfilter-dev \
    libavdevice-dev \
    libwayland-dev \
    libwayland-client0 \
    libx11-xcb1 \
    libxcb1 \
    libxcb-xfixes0 \
    libegl1-mesa-dev \
    libgles2-mesa-dev \
    libglib2.0-dev \
    libxkbcommon-dev \
    libxkbcommon-x11-0 \
    libasound2-dev \
    xvfb \
    clang \
    libclang-dev \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /app

# No COPY needed — source is always mounted via -v in Makefile
