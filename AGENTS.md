<!-- bmad:context -->
<!-- Verified 2026-12-15 against 7d12def. Managed by bmad-project-context; edits inside this block are replaced on refresh. Keep anything you want preserved outside the markers. -->

## Pouncelot

Pouncelot (called Project X until December 2026): watch and control computers from Linux, Windows and macOS. Capture cards (V4L2, Linux only), VNC, GameStream, SPICE, Incus and RDP sources → FFmpeg decode where a source needs it → wgpu render in a decorationless winit window with an egui overlay. Keyboard and mouse go back through the network source or a CH9329 serial HID bridge (`input_forwarder`). Rust 2021 Cargo workspace; toolchain pinned by the `Dockerfile` image, no `rust-toolchain.toml`. Planning is BMad Method v7 in `_bmad-output/`. The workspace crates are in `crates/`.

## Policy

- Trust `_bmad-output/` artifacts over `README.md` when they conflict.
- Never write CH9329 configuration (SET_PARA_CFG, config sync from YAML) or change that code path without a maintainer's go-ahead — config writes have bricked the device several times and the cause is not pinned down.

## Where things are

- Active initiative: `_bmad-output/initiative-tidy-sound-platforms/`, whose threads' plans are `_bmad-output/plan-*.md`; Phase 1 is `initiative-capture-utility/` (closed). Ask the `bmad` agent what's next; `bmad-build` implements a ticket.

## Running and verifying

- Both container targets (rootless podman) and native builds work. Build natively with `make native-check`, `native-test`, `native-build` or `native-release` rather than plain `cargo` — the targets write to `target/host/` so native and container output never mix. Both link FFmpeg 9.x (`ffmpeg-next` 9.1): native builds the system one, container builds the image's own.
- Run `make build` once first; the other targets run in the `pouncelot-build` image (Ubuntu 22.04 base, so that the AppImage also runs on older systems; FFmpeg 9.1 and spice-gtk are built from source in it) and write to `target/container/`.
- Iterate with `make check`; full release builds are slow (`lto = true`, `codegen-units = 1`).
- After touching code that is specific to one system, or a dependency, run `make check-windows` (links everything for Windows, about a minute) and `make check-macos`; both run on Linux. `scripts/test-windows.sh user@host` runs the tests on a Windows computer over SSH.
- On a Mac: `scripts/test-macos.sh user@host` from Linux copies the code there, builds it and runs all tests; `scripts/build-macos-app.sh` (on the Mac) makes Pouncelot.app. Both stay inside `~/pouncelot-dev` there and need only Apple's command line tools. Editing a `macos-*.lock` file or a `build-macos-*.sh` script there rebuilds those libraries.
- Run tests single-threaded — windowing state is shared (`make test` does this). Tests that open windows need Xvfb (`DISPLAY=:99`) and `env_logger::init()`; `make test-windowing` runs only the windowing crate.
- Real-camera tests: `make dev-test ARGS="<test>"` (mounts `/dev/video0`); never mock hardware.
- GitHub CI runs `make ci-local` (clippy errors and all tests, in the project image) and builds the AppImage. Neither checks formatting or clippy warnings: both have a backlog, so never run `cargo fmt` over whole files as part of other work.
- Windows download: `make windows-zip` writes `pouncelot-*-windows-x86_64.zip`; GitHub's "Build downloads" builds it too, and can be started by hand for a branch.
- AppImage: `make appimage` writes `pouncelot-*-x86_64.AppImage` at the repo root; remove it with `make clean-appimage`, which also deletes `target/`.

## Conventions that differ from defaults

- One file per module. A crate with more than about 20 files (`windowing`, `cli_interface`) puts them in folders under `src/`, one level deep and no deeper; `lib.rs` or `main.rs` stays on top. Folders are only for finding files: the module tree stays flat, so declare every file in `lib.rs` or `main.rs` (or in the module that owns it) with `#[path = "folder/file.rs"]`, which is read from the declaring file's folder; no `mod.rs`.
- A file that holds only tests has a name ending in `_tests.rs`.
- No `.unwrap()` in production code, especially on FFmpeg device, format, and decode calls — propagate with `?`. Release uses `panic = "abort"`, so a panic kills the app with no backtrace.
- Library crates log through `log`; never `println!`/`eprintln!` outside `main`.
- Add dependencies to a member crate's `Cargo.toml`, never the root `Cargo.toml`.
- Gate all `cpal` code behind `#[cfg(feature = "audio")]`.
- Use `ffmpeg-next` bindings; never shell out to the `ffmpeg` CLI.
- Address capture devices by `/dev/v4l/by-id/` symlinks, never `/dev/videoN` — node numbers reorder between boots.
- Negotiate the pixel format before converting; MacroSilicon cards may lack NV12 and need the MJPEG fallback.
- Keep the winit event-loop hot path non-blocking — no disk I/O, no per-frame allocation outside the buffer pools, cached wgpu bind groups; blocking drops frames.
- `input_forwarder` returns structured `Result` errors; serial failures must never crash Pouncelot or stall video.
- Menu text is never smaller than 15 points times the UI scale. egui draws unstyled widgets (input boxes, buttons, lists) at 12 to 14 points: call `settings_sections::apply_form_style` in every form and make drop-downs with `settings_sections::combo_box` and input boxes with `egui_look::text_field`. The test `no_text_in_the_settings_is_too_small` measures every settings page; add new pages and source kinds to it.
- `egui_look.rs` fixes egui's fonts and default style, so that an egui update does not change our pages; make every egui context with `egui_look::new_context`. Before and after an update of wgpu or egui, draw all pages to files with `OVERLAY_SNAPSHOT_DIR=<folder>` and compare them: `cargo test -p windowing --lib snapshot_tests`, `--test overlay_gpu_render` and `--test overlay_states_render`.
- Some settings apply while the app runs (`settings/live_apply.rs`), the rest need a restart, and missing fields silently fall back to defaults — check a field's default before relying on it.
- Folder names, config paths and `POUNCELOT_*` environment names live only in `crates/device_manager/src/app_paths.rs`; use it instead of building paths. The device lock folder there keeps its old `project-x` name on purpose, so old and new copies see each other's locks.

<!-- /bmad:context -->
