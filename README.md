# Project X

Low-latency multi-source video capture and display application built in Rust.

Capture from V4L2 devices (capture cards, webcams), process frames via FFmpeg with zero-copy buffers, and render through WGPU with a target end-to-end latency of 15ms. Switch between feeds instantly using keyboard shortcuts or mouse edge detection.

## Table of Contents

- [Quick Start](#quick-start)
- [What It Does](#what-it-does)
- [Architecture](#architecture)
- [Installation & Building](#installation--building)
- [Configuration](#configuration)
- [Usage](#usage)
- [Development](#development)
- [Project Structure](#project-structure)
- [Troubleshooting](#troubleshooting)

---

## Quick Start

```bash
# 1. Build the container image (one-time)
make build

# 2. Run with default configuration
podman run --rm -v $(PWD):/app:Z project-x-build cargo run --bin project-x

# 3. Build the AppImage distribution
make dist
```

That's it. You're running. See [Configuration](#configuration) to connect your capture devices.

---

## What It Does

Project X monitors multiple video sources simultaneously with minimal latency. It's designed for scenarios where you need to:

- **Watch multiple camera feeds** — capture cards, webcams, or any V4L2 device
- **Switch between sources instantly** — numeric keys (0–9), Tab/Shift+Tab cycling, or mouse hover at screen edges
- **Run unattended** — decorationless windows, auto-rebind on device reconnect, zero-copy frame pipeline
- **Achieve sub-20ms latency** — configurable pipeline with targeted 15ms end-to-end delay

### Key Differentiators

| Feature | Detail |
|---|---|
| **Low latency** | Configurable pipeline targeting 15ms end-to-end |
| **Zero-copy buffers** | Pooled buffer system (1–64 buffers) to minimize allocation overhead |
| **Hot-plug support** | Automatic device rebind on reconnect |
| **Configurable input** | Custom key mappings, edge detection sensitivity, pulse confirmation |
| **Containerized build** | Reproducible builds via Podman — no host dependency issues |

---

## Architecture

Project X is a Rust workspace with five crates. The application runs on a two-thread model:

```
┌──────────────────────────────────────────────────────────────────┐
│                     Main Thread (winit event loop)               │
│                                                                  │
│  ┌──────────────┐    ┌──────────────┐    ┌──────────────┐       │
│  │Receiver      │───→│handle_frame  │───→│wgpu          │       │
│  │(crossbeam)   │    │(queue)       │    │render+present│       │
│  └──────────────┘    └──────────────┘    └──────────────┘       │
│                                                                  │
│  ┌──────────────────────────────────────────────────────┐        │
│  │ Input handling: numeric keys, Tab cycling,           │        │
│  │ mouse edge detection, pulse confirmation             │        │
│  └──────────────────────────────────────────────────────┘        │
└──────────────────────────────────────────────────────────────────┘
          ▲
          │ channel.send(IncomingFrame)
          │
┌──────────────────────────────────────────────────────────────────┐
│                     Capture Thread                               │
│                                                                  │
│  VideoCapture::next_frame() → extract_yuv420p →                  │
│  convert_yuv420_to_rgb24() → channel.send()                      │
│                                                                  │
│  DeviceMonitor polls for hot-plug events and auto-rebinds        │
└──────────────────────────────────────────────────────────────────┘
```

### Workspace Members

| Crate | Description |
|---|---|
| `cli_interface` | Binary entry point (`project-x`). Orchestrates all components, runs the winit event loop. |
| `core_pipeline` | FFmpeg-based video capture, YUV→RGB conversion, zero-copy buffer pool, frame pipeline. |
| `device_manager` | V4L2 device discovery, hot-plug monitoring, configuration loading and validation. |
| `project-x-types` | Shared types, enums, and configuration structures used across all crates. |
| `windowing` | WGPU rendering pipeline, decorationless window management, mouse edge detection. |

### Data Flow

1. **Device Manager** discovers V4L2 devices from `/dev/v4l/by-id/` symlinks
2. **Capture Thread** reads raw YUV420P frames via FFmpeg, converts to RGB24
3. Frames are sent across a **crossbeam channel** to the main thread
4. **Windowing** renders frames via WGPU and presents to the display
5. **Input Handler** processes keyboard/mouse events for feed switching and UI interaction

---

## Installation & Building

### Prerequisites

| Requirement | Details |
|---|---|
| **Rust toolchain** | Used inside the container (see Dockerfile for exact version) |
| **Podman** | Required for building and running — host `cargo` will fail due to linker issues |
| **FFmpeg libraries** | `libavcodec`, `libavformat`, `libavutil`, `libswscale`, `libavfilter`, `libavdevice`, `libswresample` |
| **Winit dependencies** | `libwayland-dev`, `libx11-xcb1`, `libxcb1`, `libxcb-xfixes0`, `libegl1-mesa-dev`, `libgles2-mesa-dev` |
| **Xvfb** | Required for running tests (headless display server) |

System-level dependencies are pre-installed in the container image. On the host, you only need Podman and the runtime libraries for FFmpeg/Winit.

### Makefile Targets

```bash
make build          # Build the container image (podman build -t project-x-build .)
make check          # Run cargo check inside the container (fast, no test execution)
make test           # Run all tests inside the container (with Xvfb)
make dev-test ARGS="test_name"  # Run tests with host device mounts (/dev/video0)
make appimage       # Build the AppImage distribution
make dist           # Alias for appimage (same as make appimage)
make clean          # Remove container image, target/, and .AppImage files
make clean-appimage # Remove AppImage build artifacts only
```

> **Important:** Never run `cargo` directly on the host. The local development environment has linker issues (`cannot find crtbeginS.o`). Always use the containerized targets via `make`.

### Building the AppImage

```bash
make dist
```

This produces `project-x-0.1.0-x86_64.AppImage` in the project root. The build uses `linuxdeploy` and `appimagetool` from the `tools/` directory.

---

## Configuration

Configuration is loaded from `~/.config/project-x/config.yaml` at startup. Changes take effect on the next launch — no recompilation needed.

All fields have sensible defaults. Only override what you need. Missing fields fall back to defaults automatically.

### Configuration Reference

#### `devices` — Device Mappings

Map human-readable names to V4L2 capture devices. Uses `/dev/v4l/by-id/` symlinks for robustness across reboots.

```yaml
devices:
  - name: "Main Capture Card"
    by_id: "/dev/v4l/by-id/usb-Elgato_Game_Key_12345678-video-if00"
    video_node: "/dev/video0"       # Optional — if omitted, by_id is used directly
  - name: "Secondary Camera"
    by_id: "/dev/v4l/by-id/usb-Logitech_Webcam_87654321-video-if00"
    video_node: "/dev/video1"
```

| Field | Type | Required | Description |
|---|---|---|---|
| `name` | string | Yes | Human-readable device name |
| `by_id` | string | Yes | V4L2 by-id symlink path |
| `video_node` | string | No | Direct video node path (fallback) |

#### `window` — Window Configuration

```yaml
window:
  title: ""                    # Window title (empty = no visible title)
  width: 1920                  # Window width in pixels
  height: 1080                 # Window height in pixels
  x: 0                         # X position in screen coordinates
  y: 0                         # Y position in screen coordinates
  monitor_index: null          # Monitor index (null = primary monitor)
  decorationless: true         # Strip title bar and borders
  transparent: false           # Fully opaque background
  resizable: false             # Fixed size
```

#### `input` — Input / Navigation Configuration

```yaml
input:
  numeric_keys:
    enabled: true
    mapping:
      "0": 0
      "1": 1
      "2": 2
      "3": 3
      "4": 4
      "5": 5
      "6": 6
      "7": 7
      "8": 8
      "9": 9

  cycling:
    enabled: true
    next_key: "Tab"
    prev_key: "Shift+Tab"

  edge_detection:
    enabled: true
    sensitivity: 20              # Pixels from edge to trigger
    edges: [top, bottom, left, right]
    trigger_action: "sidebar"

  pulse_confirmation:
    enabled: true
    duration_ms: 300
    color: "cyan"
```

| Section | Key Options |
|---|---|
| `numeric_keys` | `enabled`, `mapping` (key → feed index) |
| `cycling` | `enabled`, `next_key`, `prev_key` |
| `edge_detection` | `enabled`, `sensitivity`, `edges`, `trigger_action` |
| `pulse_confirmation` | `enabled`, `duration_ms`, `color` |

#### `pipeline` — Video Pipeline Configuration

```yaml
pipeline:
  fps: 60                 # Target frames per second (1–120)
  buffer_count: 4         # Zero-copy buffer pool size (1–64)
  latency_target_ms: 15   # Target end-to-end latency (1–100)
```

#### `monitor` — Device Monitor Configuration

```yaml
monitor:
  poll_interval_ms: 2000    # How often to poll device states
  reconnect_wait_ms: 500    # Minimum wait before re-scanning a reconnected device
  auto_rebind: true         # Automatically update device paths on reconnect
```

### Getting Started with Configuration

```bash
# 1. Copy the sample config
cp sample_config.yaml ~/.config/project-x/config.yaml

# 2. Edit it — update device paths, window size, etc.
#    Only change what you need; everything else uses defaults.
```

---

## Usage

### Running the Application

```bash
# With default config (~/.config/project-x/config.yaml)
podman run --rm -v $(PWD):/app:Z project-x-build cargo run --bin project-x

# With a custom config path
PROJECT_X_CONFIG=/path/to/config.yaml podman run --rm -v $(PWD):/app:Z project-x-build cargo run --bin project-x

# With mock capture mode (no hardware device needed — for testing)
PROJECT_X_MOCK=1 podman run --rm -v $(PWD):/app:Z project-x-build cargo run --bin project-x
```

### Environment Variables

| Variable | Description | Example |
|---|---|---|
| `PROJECT_X_CONFIG` | Path to custom config file | `PROJECT_X_CONFIG=./my-config.yaml` |
| `PROJECT_X_MOCK` | Enable mock capture (no hardware) | `PROJECT_X_MOCK=1` |

### Benchmark Mode

Run a latency benchmark to measure pipeline throughput. The benchmark runs in either mock mode (`PROJECT_X_MOCK=1`) or real hardware mode, collecting end-to-end latency samples and reporting P50/P95/P99 percentiles.

```bash
# Mock capture (headless — no hardware needed)
PROJECT_X_MOCK=1 podman run --rm -v $(PWD):/app:Z project-x-build cargo run --bin project-x -- --benchmark

# With custom FPS and duration
PROJECT_X_MOCK=1 podman run --rm -v $(PWD):/app:Z project-x-build cargo run --bin project-x -- --benchmark --fps 60 --duration 5.0

# Real hardware capture (requires /dev/video0 mounted)
podman run --rm -v $(PWD):/app:Z -v /dev/v4l:/dev/v4l:Z project-x-build cargo run --bin project-x -- --benchmark
```

| Flag | Default | Description |
|---|---|---|
| `--benchmark` | — | Run benchmark mode (exits after results) |
| `--fps <N>` | `30` | Target frame rate for frame budget |
| `--duration <s>` | `5.0` | Total benchmark duration in seconds |

**Output:**
- **stdout:** Human-readable table with percentile statistics
- **stderr:** Machine-parseable JSON for CI automation (contains `min_ms`, `max_ms`, `mean_ms`, `p50_ms`, `p95_ms`, `p99_ms`, `target_met`)

**Exit codes:** `0` = target met (p99 ≤ 15ms), `1` = target not met or benchmark failed.

### Keyboard Controls

| Key | Action |
|---|---|
| `0`–`9` | Switch to feed by index |
| `Tab` | Cycle to next feed |
| `Shift+Tab` | Cycle to previous feed |
| Mouse at screen edge | Trigger edge detection action (sidebar) |

---

## Development

### Project Setup

```bash
# Build the container image (required first step)
make build

# Check compilation (fast)
make check

# Run the full test suite
make test
```

### Running Specific Tests

```bash
# Run a single test
make dev-test ARGS="test_name"

# Run with hardware device access (e.g., /dev/video0)
make dev-test ARGS="test_name"
```

### Running Tests for Windowing Crate Only

```bash
make test-windowing
```

### Features

| Feature | Description |
|---|---|
| `telemetry` | Enable telemetry in `core_pipeline` and `cli_interface` |
| `benchmark` (default) | Enable the `--benchmark` CLI flag for latency measurement |

```bash
# Build with telemetry enabled
podman run --rm -v $(PWD):/app:Z project-x-build cargo run --bin project-x --features telemetry
```

### AppImage Building

The AppImage build script (`scripts/build-appimage.sh`) uses:
- `tools/linuxdeploy` — Linux deployment toolkit
- `tools/appimagetool` — AppImage creation tool

```bash
make appimage    # or: make dist
```

Output: `project-x-0.1.0-x86_64.AppImage`

---

## Project Structure

```
project-x/
├── Cargo.toml                  # Workspace root
├── Cargo.lock
├── Dockerfile                  # Container build definition
├── Makefile                    # Build, test, and dist targets
├── sample_config.yaml          # Configuration template
├── README.md                   # This file
│
├── cli_interface/              # Binary entry point + winit event loop
│   ├── Cargo.toml
│   └── src/
│       ├── main.rs             # Application entry point
│       └── lib.rs
│
├── core_pipeline/              # FFmpeg capture + frame pipeline
│   ├── Cargo.toml
│   └── src/
│       └── lib.rs
│
├── device_manager/             # V4L2 device management
│   ├── Cargo.toml
│   └── src/
│       └── lib.rs
│
├── project-x-types/            # Shared types
│   ├── Cargo.toml
│   └── src/
│       └── lib.rs
│
├── windowing/                  # WGPU rendering + window management
│   ├── Cargo.toml
│   └── src/
│       └── lib.rs
│
├── scripts/                    # Build & CI scripts
│   ├── build-appimage.sh
│   ├── ci-build-appimage.sh
│   └── install-appimage-tools.sh
│
├── tools/                      # AppImage build tools
│   ├── appimagetool
│   └── linuxdeploy
│
├── _bmad/                      # BMad framework config
├── _bmad-output/               # Generated artifacts (PRDs, architecture, etc.)
└── _bmad_venv/                 # Python venv for BMad tools
```

---

## Troubleshooting

### Linker errors on host (`cannot find crtbeginS.o`)

**Cause:** The host environment has incomplete C runtime libraries for static linking.

**Fix:** Always use the containerized build: `make build` then `make check` or `make test`. Never run `cargo` directly on the host.

### No devices showing up in config

1. Check that `/dev/v4l/by-id/` symlinks exist:
   ```bash
   ls -la /dev/v4l/by-id/
   ```
2. Verify your user is in the `video` group:
   ```bash
   sudo usermod -aG video $USER
   ```
   (log out and back in for the change to take effect)
3. Confirm device paths in `config.yaml` match the actual symlinks.

### Window not appearing

Ensure a display server is running (X11 or Wayland). The application uses winit which requires a display.

### Mock mode not working

Set the environment variable: `PROJECT_X_MOCK=1` before running. This disables hardware capture and generates synthetic frames for testing.

### AppImage build fails

Ensure the build tools are present and executable:
```bash
ls -la tools/linuxdeploy tools/appimagetool
```
If missing, run: `bash scripts/install-appimage-tools.sh`

### High latency

Check your `pipeline` configuration in `config.yaml`:
- Increase `buffer_count` if you're seeing frame drops
- Lower `latency_target_ms` if you need snappier response (at the cost of more CPU)
- Verify your capture device's native FPS matches the `fps` setting
