# Architecture

[Back to the README](../README.md)

![Pictures go from your other computers through the capture thread to the window. Keyboard and mouse go from the window back to the other computer.](../assets/diagram-overview.svg)

Two rules shape everything here:

- **The window never waits.** Anything slow (network, disk, USB) runs on another thread.
- **Only the newest picture counts.** If the window is busy, an unread picture is replaced, not queued, so the delay cannot build up.

## Threads

![The source drivers, the capture thread and the main thread run side by side, with helpers for everything slow.](../assets/diagram-threads.svg)

The capture thread and the main thread are joined by a channel with room for one picture. With `POUNCELOT_MOCK` set, the capture thread makes up its own pictures, so everything can be tried without hardware.

## The path of a picture

![GameStream, NV12 and YUYV become separate brightness and colour and a shader turns them into RGB. VNC, SPICE, Incus, RDP and other card formats arrive as RGBA.](../assets/diagram-picture.svg)

- **VNC, SPICE, Incus and RDP** deliver RGBA8 pictures directly (`next_frame_rgba`).
- **GameStream and NV12 cards** deliver Y and UV planes. **YUYV cards** are split into the same planes without `swscale`. The WGSL fragment shader turns both into RGB.
- **Other card formats** are converted on the processor with `swscale`.

## The path of a key press

![Input goes from the window to an input sink and from there, depending on the source, to the other computer.](../assets/diagram-control.svg)

The window talks to every kind of target through one trait, `InputSink` (`crates/windowing/src/input/input_sink.rs`). None of its calls wait. VNC, SPICE and RDP share the queue in `remote_input`.

## Crates

The fourteen crates live in `crates/`.

![Five layers of crates: program, window, sources, shared parts, foundation.](../assets/diagram-crates.svg)

| Crate | Description |
|---|---|
| `cli_interface` | Binary entry point (`pouncelot`). CLI flags, config loading, capture thread, network/driver feed wiring. |
| `core_pipeline` | V4L2/FFmpeg capture, frame splitting and fallback conversion, buffer pool wrapper, audio (`cpal`) and benchmark. |
| `device_manager` | V4L2 discovery, hot-plug monitor, config loading, app paths, secret store, device claims (locks), Project X carry-over. |
| `gamestream_client` | GameStream client for Sunshine: identity, mTLS HTTP with certificate pinning, pairing, host API, video/audio/input. |
| `incus_client` | Reads Incus client config, lists VMs over the Incus API, and bridges console websockets over a local socket (on Windows over ready pairs of sockets that nobody else can join). |
| `input_forwarder` | CH9329 USB-HID serial protocol and worker thread for forwarding keyboard/mouse input to a capture-card target. |
| `moonlight_sys` | Raw FFI bindings to the vendored `moonlight-common-c` submodule (built via CMake). |
| `pouncelot-config` | Shared configuration structs, defaults and validation rules. |
| `pouncelot-types` | Shared `BufferPool`, `FrameHandle` and `PoolBuffer` types. |
| `remote_input` | Window-to-driver input channel registry that never waits, shared by VNC, SPICE and RDP sources. |
| `spice_client` | SPICE source driver built on `spice-client-glib` (runs GLib on its own thread). |
| `rdp_client` | RDP source driver built on the IronRDP crates, one connection per thread. |
| `vnc_client` | VNC source driver (uses `vnc-rs`) running one connection per thread. |
| `windowing` | `winit` window, `wgpu` renderer (GPU YUV shader + `Rgba8Unorm`), `egui` overlay, settings panel, welcome screen, hotkeys and gestures. |

## Project Structure

```
pouncelot/
├── Cargo.toml                  # Workspace root (14 crates)
├── Cargo.lock
├── Dockerfile                  # Ubuntu 22.04 + Rust 1.101 + FFmpeg 9.1 + dav1d + spice-gtk
├── Makefile                    # Container, native, Windows, macOS and AppImage targets
├── LICENSE                     # GPL-3.0-or-later
├── assets/                     # Icons, cats, diagrams (drawn by scripts/draw-diagrams.py) and the sample YAML config
├── licenses/                   # Notices for bundled libraries
├── docs/                       # The guides this page belongs to
├── .github/workflows/          # ci.yml (clippy + tests), build.yml (AppImage, zip, macOS app)
├── crates/                     # The workspace crates
│   ├── cli_interface/          # pouncelot binary; src/: startup, feeds, tests
│   ├── core_pipeline/          # Capture, conversion, pool, audio, benchmark
│   ├── device_manager/         # Discovery, monitor, config, paths, secrets, claims
│   ├── gamestream_client/      # Sunshine / GameStream client
│   ├── incus_client/           # Incus API and console bridge
│   ├── input_forwarder/        # CH9329 serial HID forwarder
│   ├── moonlight_sys/          # FFI bindings + moonlight-common-c submodule
│   ├── pouncelot-config/       # Canonical config schema and validation
│   ├── pouncelot-types/        # BufferPool, FrameHandle, PoolBuffer
│   ├── remote_input/           # Window-to-driver input registry
│   ├── spice_client/           # SPICE driver (spice-client-glib)
│   ├── rdp_client/             # RDP driver (IronRDP)
│   ├── vnc_client/             # VNC driver (vnc-rs)
│   └── windowing/              # UI; src/: window, settings, menus, input, render, platform
├── scripts/                    # Packaging, cross-build and SSH test scripts
├── tools/                      # linuxdeploy & appimagetool (not in git)
├── _bmad/                      # BMad config
└── _bmad-output/               # Plans, reviews and decisions
```
