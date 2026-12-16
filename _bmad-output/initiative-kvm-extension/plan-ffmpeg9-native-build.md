---
title: 'Migrate native build from side-by-side FFmpeg 7.1 to system FFmpeg 9.1 (ffmpeg-next 9.1)'
type: chore
ticket: ''
created: '2026-12-16'
status: in-progress
baseline_revision: '1325645'
route: oneshot
route_source: pinned
risk: medium
review: none
review_source: pinned
lenses_ran: []
review_loop_iteration: 0
context: ['AGENTS.md', 'Makefile']
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Problem:** ffmpeg-next/ffmpeg-sys-next 8.1 only compiles against FFmpeg 7.1, so native builds must point at the side-by-side AUR `ffmpeg7.1` install. The host (and the target machine) now ship FFmpeg 9.1 (`/usr/lib`, libavcodec.so.63), and the side-by-side 7.1 should no longer be needed.

**Approach:** Bump `ffmpeg-next` and `ffmpeg-sys-next` to 9.1 in `core_pipeline/Cargo.toml` and `project-x-types/Cargo.toml` (keeping existing features; do not touch the root Cargo.toml), repoint the Makefile `NATIVE_ENV` away from `$(FFMPEG7_DIR)` (keep `CARGO_TARGET_DIR=target/host`, drop `PKG_CONFIG_PATH`/`RUSTFLAGS` overrides and the now-unused `FFMPEG7_DIR`), fix every compile error/warning from 9.x API changes using the downloaded crate sources as the API reference, keep behaviour identical, and update the stale AGENTS.md guidance. Container targets and the Dockerfile are out of scope.

</frozen-after-approval>

## Code Map

- `core_pipeline/Cargo.toml:16,19` -- `ffmpeg-next = "8.1"`, `ffmpeg-sys-next = "8.1"` (bump both to 9.1; features unchanged)
- `project-x-types/Cargo.toml:7` -- `ffmpeg-next = "8.1"` (bump)
- `Makefile:17-27` -- `FFMPEG7_DIR` + `NATIVE_ENV` (PKG_CONFIG_PATH/RUSTFLAGS `-L native=`); native-* targets at `:29-39`
- `core_pipeline/src/lib.rs` -- `format::input`, `format::open`, `format::Context::Input`, `format::format::Format`, `decoder::Video`, `codec::context::Context::from_parameters`, `frame::Video::empty`, `Error::{Eof, StreamNotFound, InvalidData}`; `ffmpeg_sys_next::avdevice_register_all`, `av_find_input_format` (~:997)
- `core_pipeline/src/frame_converter.rs:24-28` -- swscale: `software::scaling::context::Context`, `software::scaling::flag::Flags`, `format::pixel::Pixel`
- `core_pipeline/src/v4l2_capture.rs:8,1358-1361` -- `ffmpeg_sys_next::{av_frame_unref, AVFrame}`; `codec::{decoder, Context}`, `frame::Video`, `format::pixel::Pixel`, `Packet`; `decoder::find_by_name`, `send_packet`, `receive_frame`
- `project-x-types/src/frame.rs:9` -- `ffmpeg_next::frame::Video`
- `core_pipeline/src/mock_capture.rs`, `buffer_pool.rs`, `benchmark.rs`, `tests/integration_test.rs` -- ffmpeg types/errors only
- `core_pipeline/src/audio.rs` -- cpal only, no ffmpeg (verify, do not change)

## Implementation Notes

Oneshot route: the parent thread supplied a fully detailed, step-by-step intent (version bumps, Makefile repoint, API fixes against the real 9.x crate sources, full test run, ldd check, AGENTS.md rewrite, commit-per-step), so no separate task breakdown is needed beyond its six steps. API changes in ffmpeg-next 9.x are unknown until the crate downloads — the crate sources in `~/.cargo/registry/src/` are the authority, not guesses.

## Plan Change Log

## Review Triage Log

## Verification

**Commands:**
- `make native-check` -- expected: SUCCESS, zero errors/warnings from ffmpeg API changes
- `DISPLAY=:99 make native-test` -- expected: all tests pass (baseline: 486 tests)
- `ldd target/host/debug/project-x | grep -E 'avcodec|swscale'` -- expected: links `/usr/lib/libavcodec.so.63` etc., NOT `/usr/lib/ffmpeg7.1`
