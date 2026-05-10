FROM rust:1.95-slim-trixie

# Install system dependencies for building Rust crates and video processing
# GTK4 dev packages for the windowing crate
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
    libgtk-4-dev \
    libwayland-dev \
    libwayland-client0 \
    libx11-xcb1 \
    libxcb1 \
    libxcb-xfixes0 \
    libegl1-mesa-dev \
    libgles2-mesa-dev \
    xvfb \
    clang \
    libclang-dev \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /app

# No COPY needed — source is always mounted via -v in Makefile

