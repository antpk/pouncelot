# Building and developing

[Back to the README](../README.md)

Always clone with submodules so `crates/moonlight_sys/moonlight-common-c` is present:

```bash
git clone --recurse-submodules https://github.com/antpk/pouncelot.git
# Or in an existing checkout:
make submodules
```

## Prerequisites

| Target | What you need |
|---|---|
| **Linux (container)** | Podman. The `Dockerfile` uses Ubuntu 22.04 with Rust 1.101 and builds FFmpeg 9.1, `dav1d` 1.6.0 and `spice-gtk` 0.43 from source. |
| **Linux (native)** | Rust (`rustup`), `cmake`, `clang`, `pkg-config`, **system FFmpeg 9.x** (`libavcodec.so.63`), plus the C/system dev libraries listed in the `Dockerfile` (GLib, GStreamer, `spice-gtk`, Wayland/X11, ALSA, udev, OpenSSL, etc.). Native builds write to `target/host/`. |
| **Windows from Linux** | `git`, `curl`, `tar`, `pkg-config`, `clang`, `lld`, `llvm`, `cmake`, `nasm`, `perl`, `python3`, `zstd`, and `rustup target add x86_64-pc-windows-gnullvm`. First run downloads about 250 MB of MSYS2 libraries into `~/.cache/pouncelot-dev/windows-libs` (override with `WINDOWS_LIBS_DIR`). |
| **macOS (on a Mac)** | Apple's command line tools and Rust (`rustup`). `scripts/build-macos-app.sh` builds static C libraries (FFmpeg without AV1, GLib, SPICE) inside `~/pouncelot-dev` (override with `POUNCELOT_DEV`). |
| **macOS check from Linux** | `rustup target add x86_64-apple-darwin aarch64-apple-darwin`. Only checks the four crates without C libraries (`pouncelot-config`, `remote_input`, `input_forwarder`, `device_manager`). |
| **AppImage packaging** | `wget` and `7z` for `scripts/install-appimage-tools.sh`, which downloads `linuxdeploy` and `appimagetool` into `tools/`. Also `make`, `cargo`, `python3`, `objdump` (binutils) and Podman with the image of `make build` on the computer itself. |

## Makefile Targets

| Target | What it does |
|---|---|
| `make submodules` | Runs `git submodule update --init --recursive` |
| `make build` | Builds the `pouncelot-build` container image with Podman |
| `make check` | Runs `cargo check --all` in the container |
| `make test` | Runs all tests in the container (single-threaded, with Xvfb) |
| `make test-windowing` | Runs only the `windowing` crate tests in the container (with Xvfb) |
| `make dev-test ARGS="name"` | Runs tests in the container with `--device /dev/video0` |
| `make ci-local` | Runs `scripts/check-source-kinds.sh`, then `cargo clippy --locked --all-targets --all-features` and all tests in the container (same target as GitHub CI) |
| `make native-check` | Runs `cargo check --all` on the host (`target/host/`) |
| `make native-test` | Runs `cargo test --all -- --test-threads=1` on the host (`target/host/`) |
| `make native-build` | Runs `cargo build --all` on the host (`target/host/`) |
| `make native-release` | Runs `cargo build --release` on the host (`target/host/`) |
| `make check-windows` | Compiles and links everything for Windows (tests included, not run) via `scripts/cargo-windows.sh` |
| `make windows-zip` | Builds `pouncelot-0.2.1-windows-x86_64.zip` on Linux |
| `make check-macos` | Checks the four pure-Rust crates for `x86_64-apple-darwin` and `aarch64-apple-darwin` |
| `make appimage` | Builds `pouncelot-0.2.1-x86_64.AppImage` in the repo root |
| `make dist` | Alias for `make appimage` |
| `make release` | Runs `cargo clean --release` then `cargo build --release` in the container |
| `make release-noclean` | Runs `cargo build --release` in the container without cleaning first |
| `make clean` | Removes the `pouncelot-build` image, `target/` and `*.AppImage` |
| `make clean-appimage` | Removes `target/`, `_appimage/`, `AppDir/`, `pouncelot-*-x86_64.AppImage` and `project-x-*-x86_64.AppImage` |

## Packaging Outputs

- **Linux AppImage:** `bash scripts/install-appimage-tools.sh --local && make appimage` → `pouncelot-0.2.1-x86_64.AppImage` in the repo root.
- **Windows zip (from Linux):** `make windows-zip` → `pouncelot-0.2.1-windows-x86_64.zip` in the repo root.
- **macOS app (on a Mac):** `scripts/build-macos-app.sh` → `~/pouncelot-dev/Pouncelot.app` (ad-hoc signed; add `--test` for a faster build that keeps settings, log and Incus config under `$POUNCELOT_DEV/app-home`). GitHub's "Build downloads" workflow packs it as `pouncelot-0.2.1-macos-arm64.zip`.

## Development

```bash
make build              # Build the container image (one-time)
make check              # Fast check inside the container
make test               # Full test suite inside the container (single-threaded, Xvfb)
make test-windowing     # Windowing crate tests only
make ci-local           # Same clippy + test run as GitHub CI
```

Native Linux builds use `make native-check`, `make native-test`, `make native-build` and `make native-release` (output in `target/host/`). Tests must run single-threaded because windowing state is shared.

Helper scripts for other systems over SSH:
- `scripts/test-windows.sh user@host` — builds Windows tests on Linux, copies them over SSH and runs them (also needs `jq` and `ssh`).
- `scripts/test-macos.sh user@host` — copies the tree to a Mac (`~/pouncelot-dev/src`), builds and runs all tests there.

### Cargo Features

| Feature | Default | Description |
|---|---|---|
| `audio` | yes | Sound: `cpal` capture and playback, and Opus decoding for GameStream (`core_pipeline`, `gamestream_client`, `cli_interface`) |
| `benchmark` | yes | Enables the `--benchmark` CLI flag |
| `ci-test` | no | Hardware-dependent V4L2 tests in `core_pipeline` |

## When a build fails

- **Native Linux build fails on FFmpeg:** `ffmpeg-next` 9.1 requires system FFmpeg 9.x (`libavcodec.so.63`). Use the container targets (`make build`, `make check`, `make test`) if your distro ships an older FFmpeg.
- **AppImage build fails:** Make sure `tools/linuxdeploy` and `tools/appimagetool` exist and are executable; run `bash scripts/install-appimage-tools.sh --local`.
