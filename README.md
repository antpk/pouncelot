<img src="assets/pouncelot.svg" alt="" width="96" align="right">

# Pouncelot

*Every machine, one window.*

Pouncelot — say "pounce a lot" — is a Linux viewer for capture cards and remote streams, with keyboard and mouse control.

Capture from V4L2 devices (capture cards, webcams), process frames via FFmpeg with zero-copy buffers, and render through WGPU with a target end-to-end latency of 15ms. Switch between feeds instantly using keyboard shortcuts or mouse edge detection.

Pouncelot was called Project X until December 2026.

## Table of Contents

- [Quick Start](#quick-start)
- [Downloads](#downloads)
- [What It Does](#what-it-does)
- [Architecture](#architecture)
- [Installation & Building](#installation--building)
- [Running as a Systemd Service](#running-as-a-systemd-service)
- [Configuration](#configuration)
- [Usage](#usage)
- [Hardware Compatibility](#hardware-compatibility)
- [Known Issues](#known-issues)
- [Development](#development)
- [Project Structure](#project-structure)
- [Troubleshooting](#troubleshooting)

---

## Quick Start

```bash
# 1. Build the container image (one-time)
make build

# 2. Run — starts without a config file (the container cannot see ~/.config on the host)
podman run --rm -v "$PWD":/app:Z pouncelot-build cargo run --bin pouncelot

# 3. Build the AppImage distribution
make dist
```

That's it. You're running. See [Configuration](#configuration) to connect your capture devices.

---

## Downloads

GitHub builds a download for each system: open the repository's **Actions** page, choose **Build downloads**, open the newest run and take the file under **Artifacts**. GitHub puts each one inside another zip.

| System | File | How to start it |
|---|---|---|
| Linux (Ubuntu 22.04, Debian 12, Fedora or newer; SteamOS) | `pouncelot-*-x86_64.AppImage` | `chmod +x` the file, then open it |
| Windows 10 and 11 | `pouncelot-*-windows-x86_64.zip` | Unpack the whole folder, then open `pouncelot.exe` |
| macOS 13 or newer, Apple processor | `pouncelot-*-macos-arm64.zip` | Unpack it and move Pouncelot to Applications, then see below |

The downloads are not signed, so Windows and macOS warn the first time:

- **Windows:** choose **More info**, then **Run anyway**.
- **macOS:** open Pouncelot once and close the warning. Then go to **System Settings > Privacy & Security**, scroll down and choose **Open Anyway**. macOS also asks whether Pouncelot may find devices on the local network: allow it, or no VNC or GameStream computer can be reached.

So far, capture cards work only on Linux. SPICE and Incus are left out on macOS and not tested on Windows.

If something goes wrong, `pouncelot.log` helps. Each start replaces it, so copy it first. It is in `%LOCALAPPDATA%\Pouncelot` on Windows and in `~/Library/Application Support/pouncelot` on macOS.

---

## What It Does

Pouncelot monitors multiple video sources simultaneously with minimal latency. It's designed for scenarios where you need to:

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

Pouncelot is a Rust workspace with nine crates. The application runs on a two-thread model:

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
| `cli_interface` | Binary entry point (`pouncelot`). Orchestrates all components, runs the winit event loop. |
| `core_pipeline` | FFmpeg-based video capture, YUV→RGB conversion, zero-copy buffer pool, frame pipeline. |
| `device_manager` | V4L2 device discovery, hot-plug monitoring, configuration loading and validation. |
| `gamestream_client` | Safe Rust GameStream client for Sunshine: persistent identity, mTLS HTTP with certificate pinning, pairing, host API. |
| `input_forwarder` | CH9329 USB-HID-to-KVM input forwarding — keyboard and mouse to the captured target. |
| `moonlight_sys` | Raw FFI bindings to the vendored moonlight-common-c library. |
| `pouncelot-config` | Canonical configuration types shared across all crates. |
| `pouncelot-types` | Shared types for the zero-copy video pipeline (`BufferPool`, `FrameHandle`). |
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
make build          # Build the container image (podman build -t pouncelot-build .)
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

This produces `pouncelot-0.1.0-x86_64.AppImage` in the project root. The build uses `linuxdeploy` and `appimagetool` from the `tools/` directory.

### Running as a Systemd Service

For unattended monitoring scenarios, Pouncelot can run as a system service managed by systemd. A ready-to-use unit file is provided at `scripts/pouncelot.service`.

#### Installation Steps

```bash
# 1. Copy the binary and config to the installation directory
sudo mkdir -p /opt/pouncelot
cp target/release/pouncelot /opt/pouncelot/
cp sample_config.yaml /opt/pouncelot/config.yaml

# 2. Copy the systemd unit file
sudo cp scripts/pouncelot.service /etc/systemd/system/pouncelot@.service
# Note the @ — this is a template unit for multi-instance support

# 3. Reload systemd to pick up the new unit
sudo systemctl daemon-reload
```

#### Starting the Service

```bash
# Start as the current user (uses %i = username from the instance name)
sudo systemctl start pouncelot-$(whoami).service

# Enable auto-start on boot
sudo systemctl enable pouncelot-$(whoami).service

# Check status
sudo systemctl status pouncelot-$(whoami).service
```

#### Configuration

The unit file uses these key parameters (edit `/etc/systemd/system/pouncelot@.service` to change):

| Parameter | Default | Description |
|---|---|---|
| `Restart` | `on-failure` | Restart on non-zero exit or signal termination |
| `RestartSec` | `5s` | Delay before restart |
| `StartLimitBurst` | `5` | Max restarts in the interval window |
| `StartLimitIntervalSec` | `60s` | Time window for burst limit |

**Preventing infinite restart loops:** `StartLimitBurst=5` with `StartLimitIntervalSec=60` means systemd gives up after 5 restart attempts within 60 seconds. Adjust these values based on your needs:
- Increase `RestartSec` for longer delays between retries (e.g., `30s`)
- Decrease `StartLimitBurst` to fail faster
- Set `Restart=always` for unconditional restarts (not recommended — use `on-failure` instead)

#### Log Access

```bash
# View live logs
sudo journalctl -u pouncelot-$(whoami).service -f

# View last 100 lines
sudo journalctl -u pouncelot-$(whoami).service -n 100

# View since a specific time
sudo journalctl -u pouncelot-$(whoami).service --since "1 hour ago"
```

#### Alternative Supervisors

If you're not using systemd, Pouncelot works with any process supervisor:

**supervisord** (Python-based):
```ini
[program:pouncelot]
command=/opt/pouncelot/pouncelot
directory=/opt/pouncelot
autostart=true
autorestart=true
startretries=5
stderr_logfile=/var/log/pouncelot/err.log
stdout_logfile=/var/log/pouncelot/out.log
```

**s6-overlay:**
```bash
# Add a s6-service directory with:
# s6-svscan → s6-fdholder→ pouncelot (with appropriate timeouts and restart policies)
```

> **Note:** For multi-instance setups (monitoring different device sets), use the template unit with different instance names: `pouncelot-user1.service`, `pouncelot-user2.service`, etc. Each instance uses its own config file under `/opt/pouncelot/`.

---

## Configuration

Configuration is loaded from `~/.config/pouncelot/config.yaml` at startup. Changes take effect on the next launch — no recompilation needed.

All fields have sensible defaults. Only override what you need. Missing fields fall back to defaults automatically.

### Upgrading from Project X

- On first start, if only the old `~/.config/project-x/` folder exists, Pouncelot copies `config.yaml`, `state.yaml`, and `gamestream/` (the Sunshine pairings) into `~/.config/pouncelot/`.
- The old folder is not changed, so an old Project X AppImage keeps working. Afterwards the two folders are independent — later changes in one do not reach the other.
- If the copy fails, Pouncelot stops with an error instead of starting without the pairings.
- The old `PROJECT_X_*` environment variables still work, but the `POUNCELOT_*` names win.
- Old and new copies can run side by side: they still share the same device-lock folder, so each copy sees which capture card or serial port the other one is using.

### Configuration Reference

#### `devices` — Device Mappings

Map human-readable names to V4L2 capture devices. Uses `/dev/v4l/by-id/` symlinks for robustness across reboots.

```yaml
devices:
  - name: "Elgato HD60 X"
    by_id: "/dev/v4l/by-id/usb-Elgato_Game_Capture_HD60_X_00000001-video-index0"
    video_node: "/dev/video0"           # Optional — if omitted, by_id is used directly
    preferred_format: nv12              # nv12 | yuyv | mjpeg (default: nv12)
    target_resolution: { width: 2560, height: 1440 }  # Or "2560x1440" (default: 1920x1080)
    target_fps: 60                      # Valid range: 1–120 (default: 60)
    yuv_color_range: limited            # full | limited (default: full)
    brightness_offset: 0.0              # Video brightness tweak, -1.0 to 1.0 (default: 0.0)
    contrast: 1.0                       # Video contrast multiplier, 0.0–4.0 (default: 1.0)
    audio_enabled: true                 # Enable per-device audio capture (default: true)
    # audio_input_device: "hw:3,0"     # ALSA device name — auto-detected if omitted
    controls:                           # V4L2 hardware control overrides (device native range, typically 0–255)
      brightness: null                  # Set to null or omit to skip
      contrast: null
      saturation: null
      hue: null
```

| Field | Type | Required | Description |
|---|---|---|---|
| `name` | string | Yes | Human-readable device name |
| `by_id` | string | Yes | V4L2 by-id symlink path (preferred over raw `/dev/videoN`) |
| `video_node` | string | No | Direct video node path (fallback — rarely needed) |
| `preferred_format` | enum | No | Capture format: `nv12` (lowest CPU), `yuyv`, or `mjpeg` (default: nv12) |
| `target_resolution` | string/object | No | Resolution in "WxH" format or map `{ width, height }` (default: 1920×1080) |
| `target_fps` | int | No | Target frames per second, 1–120 (default: 60) |
| `yuv_color_range` | enum | No | Color range for GPU shader conversion: `full` (default) or `limited` (BT.709) |
| `brightness_offset` | float | No | Video brightness adjustment in YUV→RGB conversion, -1.0 to 1.0 (default: 0.0) |
| `contrast` | float | No | Video contrast multiplier for YUV→RGB conversion, 0.0–4.0 (default: 1.0) |
| `audio_enabled` | bool | No | Enable audio capture from this device's ALSA interface (default: true) |
| `audio_input_device` | string | No | ALSA device name for audio capture — auto-detected if omitted |
| `controls` | object | No | V4L2 hardware control overrides (`brightness`, `contrast`, `saturation`, `hue`). Set to null/omit to skip. Applied before streaming starts.

#### `window` — Window Configuration

```yaml
window:
  title: ""                    # Window title (empty = Pouncelot)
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

#### `audio` — Global Audio Settings (optional)

Audio capture is per-device (see `audio_enabled` in devices). This section controls global audio behavior.

```yaml
audio:
  enabled: true             # Enable audio globally (default: true)
  output_device: "default"  # ALSA output device name
  volume: 1.0               # Master volume multiplier, 0.0–2.0 (default: 1.0)
```

### Getting Started with Configuration

Start Pouncelot without a config file and it shows a welcome screen: tick the
detected capture cards, add remote PCs, and "Save and start" writes
`~/.config/pouncelot/config.yaml` and restarts. Everything can be changed later
in the settings panel (F12). To edit YAML by hand instead:

```bash
# Write the commented sample (never overwrites an existing config)
pouncelot --generate-config

# Or: 1. Copy the sample config
cp sample_config.yaml ~/.config/pouncelot/config.yaml

# 2. Edit it — update device paths, window size, etc.
#    Only change what you need; everything else uses defaults.
```

---

## Hardware Compatibility

### Supported Devices

The table below covers all capture devices formally tested with pouncelot. "Verified" means the device was tested end-to-end (capture → decode → convert → render) and confirmed working at the listed specifications.

| Device | Connection | Best Format | 1440p @ 60fps | 1080p @ 60fps | Audio Support |
|---|---|---|---|---|---|
| **Elgato HD60 X** | USB 3.0 (HDMI capture card) | **NV12** ✅ | 1440p@60 (NV12) | 1080p@120 (NV12) | Yes (ALSA) |
| **MacroSilicon USB3 Camera #1** | USB 3.0 (webcam) | YUYV / MJPG | 1440p@30 (YUYV) | 1080p@60 (YUYV) | Yes (ALSA) |
| **MacroSilicon USB3 Camera #2** | USB 3.0 (webcam) | YUYV / MJPG | 1440p@30 (YUYV) | 1080p@60 (YUYV) | Yes (ALSA) |
| **Elgato Game Key** | USB 3.0 (HDMI capture card) | YUYV / MJPG | See note below | See note below | Yes (ALSA) |

### Format Guide

The `preferred_format` config field controls how the device is opened and decoded:

| Format | CPU Cost | Quality | Best For |
|---|---|---|---|
| **NV12** | Lowest | Excellent | Elgato HD60 X, devices that natively output NV12 |
| **YUYV** | Medium | Good | MacroSilicon cameras at standard resolutions |
| **MJPEG** | Highest (per-frame decode) | Best (lossy source) | When YUYV is unavailable or quality is insufficient |

**Recommendation:** Always prefer `nv12` when the device supports it — it produces a single raw frame with minimal CPU overhead. Use `mjpeg` only as a fallback when the device doesn't offer NV12 or YUYV at the desired resolution/framerate.

### Known Limitations

| Device | Limitation | Details |
|---|---|---|
| **Elgato HD60 X** | None reported | Fully verified across all tested resolutions and framerates. |
| **MacroSilicon Cameras** | NV12 unavailable at 1440p | These cameras only output YUYV or MJPEG at 1440p — they do not support NV12 at this resolution. Use `preferred_format: yuyv` or `mjpeg`. |
| **MacroSilicon Cameras** | Resolution/framerate tradeoff | At 1080p, up to 60fps is achievable with YUYV. Above 60fps, MJPEG decode cost increases noticeably. |
| **Elgato Game Key** | Format varies by mode | Supports both YUYV and MJPEG — the best format depends on whether you're capturing at 1080p/60 or higher framerates. If MJPG fallback triggers per-frame decoding overhead, prefer YUYV at lower framerates. |

All MacroSilicon-based devices may benefit from MJPEG fallback if YUYV negotiation fails. The pipeline automatically falls back to the next supported format when the preferred format is unavailable.

### How to Find Your Device

1. **List V4L2 devices:**
   ```bash
   pouncelot --list-devices
   ```
   This prints all detected V4L2 video nodes with their `/dev/v4l/by-id/` symlink paths, names, and supported formats.

2. **Check available video nodes manually:**
   ```bash
   ls -la /dev/v4l/by-id/
   ```
   Use these `by-id` symlinks in your config — they stay consistent across reboots even when raw `/dev/videoN` nodes reorder (common with hot-plugged USB devices).

3. **Configure the device:** Copy its `by_id` path into `~/.config/pouncelot/config.yaml` under `devices[].by_id` and set `preferred_format` to your choice from the table above.

> **Tip:** If your capture card doesn't appear in the list, verify:
> - The device is connected and powered (HDMI source is active)
> - You're in the `video` group: `sudo usermod -aG video $USER`
> - The `/dev/v4l/by-id/` symlink exists for your device

---

## Usage

### Running the Application

```bash
# Starts without a config — the container does not see ~/.config on the host
podman run --rm -v "$PWD":/app:Z pouncelot-build cargo run --bin pouncelot

# With a custom config path (the file must live inside the repo folder —
# the repo is mounted at /app in the container)
podman run --rm -v "$PWD":/app:Z -e POUNCELOT_CONFIG=/app/my-config.yaml pouncelot-build cargo run --bin pouncelot

# With mock capture mode (no hardware device needed — for testing)
podman run --rm -v "$PWD":/app:Z -e POUNCELOT_MOCK=1 pouncelot-build cargo run --bin pouncelot
```

### Environment Variables

| Variable | Description | Example |
|---|---|---|
| `POUNCELOT_CONFIG` | Path to custom config file | `POUNCELOT_CONFIG=./my-config.yaml` |
| `POUNCELOT_MOCK` | Enable mock capture (no hardware) | `POUNCELOT_MOCK=1` |
| `POUNCELOT_LIVE_SOURCES` | Set to `0` so that source changes saved in the settings panel need a restart | `POUNCELOT_LIVE_SOURCES=0` |
| `POUNCELOT_STARTUP_BENCHMARK` | Set to `1` to run conversion benchmarks at startup | `POUNCELOT_STARTUP_BENCHMARK=1` |

### Benchmark Mode

Run a latency benchmark to measure pipeline throughput. The benchmark runs in either mock mode (`POUNCELOT_MOCK=1`) or real hardware mode, collecting end-to-end latency samples and reporting P50/P95/P99 percentiles.

```bash
# Mock capture (headless — no hardware needed)
podman run --rm -v "$PWD":/app:Z -e POUNCELOT_MOCK=1 pouncelot-build cargo run --bin pouncelot -- --benchmark

# With custom FPS and duration
podman run --rm -v "$PWD":/app:Z -e POUNCELOT_MOCK=1 pouncelot-build cargo run --bin pouncelot -- --benchmark --fps 60 --duration 5.0

# Real hardware capture (requires /dev/video0 mounted)
podman run --rm -v "$PWD":/app:Z -v /dev/v4l:/dev/v4l:Z pouncelot-build cargo run --bin pouncelot -- --benchmark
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
| Hold `Esc` or `Q` | Quit. Hold for one second (`input.kvm_hold_seconds`) while a countdown shows, then let go. A tap only says so, or leaves full screen (`Esc`) |
| `F` | Full screen on/off (`input.fullscreen_key`); also a button and a double click on the top bar |
| `Ctrl+C` | Quit at once; also the Quit button on the top bar |

---

## Known Issues

The following issues are known at the time of this release. Fixes are tracked as stories in Epic 12.

### Device Disconnect Detection

**Status:** In progress (tracked in Epic 12)

The system does not always reliably detect sudden device disconnects (e.g., unplugging a capture card mid-stream). This can cause the pipeline to hang or drop into an error state. The application will continue running but may show blank frames.

**Workaround:** Monitor the OSD latency indicator — if it turns yellow (frame instability), reconnect the device manually. Future work includes automatic reconnection and graceful degradation.

### Wayland Raw Pointer Risk

**Status:** In progress (Story 12.1)

The renderer stores `frame_texture` as a raw pointer (`*mut wgpu::Texture`). On Wayland compositors, when the device is lost and recreated (e.g., compositor switch), the Drop implementation may recreate the allocator from a dangling pointer — this is undefined behavior.

**Impact:** Rare on X11; only occurs when switching away from and back to a Wayland compositor. No reported crashes in testing but the risk exists.

**Workaround:** Stay on one compositor session (do not switch between X11/Wayland or between Wayland compositors without restarting the app).

### Audio Module `.unwrap()` Count

**Status:** In progress (Story 12.2)

The audio module contains 26 `.unwrap()` calls. A panic in the audio callback (e.g., from a mutex poison) can crash the entire application, since the main thread uses `unwrap_or_else(|e| e.into_inner())` pattern but some paths still unwrap.

**Impact:** If the audio hardware becomes unavailable or unresponsive mid-stream, the app may crash. The `audio` feature is optional — you can run without audio by disabling it at build time.

**Workaround:** Run without audio: disable the `audio` feature during compilation (`--no-default-features`), or ensure all capture cards have a working ALSA audio interface.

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
podman run --rm -v "$PWD":/app:Z pouncelot-build cargo run --bin pouncelot --features telemetry
```

### AppImage Building

The AppImage build script (`scripts/build-appimage.sh`) uses:
- `tools/linuxdeploy` — Linux deployment toolkit
- `tools/appimagetool` — AppImage creation tool

```bash
make appimage    # or: make dist
```

Output: `pouncelot-0.1.0-x86_64.AppImage`

---

## Project Structure

```
project-x-capture/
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
├── gamestream_client/          # GameStream (Sunshine) client
│   ├── Cargo.toml
│   └── src/
│       └── lib.rs
│
├── input_forwarder/            # CH9329 KVM input forwarding
│   ├── Cargo.toml
│   └── src/
│       └── lib.rs
│
├── moonlight_sys/              # FFI bindings to moonlight-common-c (submodule)
│   ├── Cargo.toml
│   ├── build.rs
│   └── src/
│       └── lib.rs
│
├── pouncelot-config/           # Canonical config types
│   ├── Cargo.toml
│   └── src/
│       └── lib.rs
│
├── pouncelot-types/            # Zero-copy pipeline types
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
│   ├── install-appimage-tools.sh
│   └── pouncelot.service       # systemd template unit
│
├── tools/                      # AppImage build tools — downloaded by
│                               # scripts/install-appimage-tools.sh, not in git
│   ├── appimagetool
│   └── linuxdeploy
│
├── _bmad/                      # BMad framework config
└── _bmad-output/               # Generated artifacts (PRDs, architecture, etc.)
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

Set the environment variable: `POUNCELOT_MOCK=1` before running. This disables hardware capture and generates synthetic frames for testing.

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
