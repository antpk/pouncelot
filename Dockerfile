FROM rust:1.82-slim-bookworm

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

# Copy everything at once to ensure a consistent environment
COPY . .

# Build the entire workspace
CMD ["cargo", "build", "--release"]
