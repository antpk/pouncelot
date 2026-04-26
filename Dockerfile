FROM rust:1.95-slim-bookworm

# Install system dependencies for building Rust crates and video processing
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
    clang \
    libclang-dev \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /app

# --- Stage 1: Copy manifests first to cache dependency downloads ---
COPY Cargo.toml Cargo.lock .
COPY core_pipeline/Cargo.toml core_pipeline/
COPY project-x-types/Cargo.toml project-x-types/
COPY cli_interface/Cargo.toml cli_interface/
COPY device_manager/Cargo.toml device_manager/

# Download dependencies while source code is still cached (invalidates this layer only on dep changes)
RUN cargo check --all-targets 2>&1 || true

# --- Stage 2: Copy source code and build ---
COPY . .

# Build the entire workspace
CMD ["cargo", "build", "--release"]
