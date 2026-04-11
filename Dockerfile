FROM rust:1.75-slim-bookworm

RUN apt-get update && apt-get install -y \
    pkg-config \
    libssl-dev \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /app

# Copy configuration
COPY Cargo.toml ./
COPY core_pipeline/Cargo.toml ./core_pipeline/
COPY cli_interface/Cargo.toml ./cli_interface/
COPY device_manager/Cargo.toml ./device_manager/
COPY project-x-types/Cargo.toml ./project-x-types/

# Create dummy source files
RUN mkdir -p core_pipeline/src cli_interface/src device_manager/src project-x-types/src \
    && touch core_pipeline/src/lib.rs cli_interface/src/lib.rs device_manager/src/lib.rs project-x-types/src/lib.rs

# Build dependencies without copying existing lock file to avoid version mismatch
RUN cargo build --release && cargo clean

# Copy actual source code
COPY . .

# Re-run build to ensure everything is fresh and compatible with this container's Cargo version
CMD ["cargo", "build", "--release"]
