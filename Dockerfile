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
    libgtk-4-dev \
    libsoup-3.0-dev \
    libudev-dev \
    libv4l-dev \
    libx11-dev \
    && rm -rf /var/lib/apt/lists/*

# Install clippy and rustfmt for CI linting and formatting checks
RUN rustup component add clippy rustfmt

WORKDIR /app

# Persistent volumes for Cargo dependency cache.
# Mounted from named volumes (managed via the Makefile) to avoid
# re-downloading dependencies on every run.
# Note: /app/target is NOT a volume — it lives on the host filesystem
# via the $(PWD):/app bind mount in the Makefile.
VOLUME ["/usr/local/cargo/registry", "/usr/local/cargo/git"]

# No COPY needed — source is always mounted via -v in Makefile
