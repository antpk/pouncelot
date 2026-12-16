---
title: 'Review-3 fixes: audio precedence, format negotiation, telemetry module, --help'
type: bugfix
ticket: ''
created: '2026-12-16'
status: in-progress
baseline_revision: 'd9b14ff'
route: oneshot
route_source: pinned
risk: medium
review: none
review_source: pinned
lenses_ran: []
review_loop_iteration: 0
context: []
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Problem:** Review pass 3 found six defects: (1) audio enable checks in both main.rs loops use only `device.is_audio_enabled()`, ignoring `audio.per_device.<name>.audio_enabled` and the global `audio.enabled: false`; (2) `select_best_format` ranks format priority above fps closeness when NO candidate meets the target fps (YUYV@10 beats MJPG@50 for a 60fps target); (3) doc comments above negotiate/select_best_format state the wrong key order; (4) `core_pipeline/src/telemetry.rs` is orphaned — `pub mod telemetry;` is never declared, so `--features telemetry` fails; the telemetry flush thread's 10 s cadence is irregular; (5) `project-x --help` launches the app instead of printing usage; (6) a device with neither `by_id` nor `video_node` yields `device_path = ""` instead of an error.

**Approach:** One helper `AppConfig::audio_enabled_for` with the full precedence chain, unit-tested per branch; rework the non-meeting branch of the format key so fps closeness outranks format priority; align the docs; declare the telemetry module and regularize its flush cadence; add `--help`/`-h` handling before any device/window init; return a clear `Err` for the empty-device-path nit. Commit after each fix.

</frozen-after-approval>

## Implementation Notes

Oneshot route: six small, independent review fixes in one batch; no separate design/review sections. Each fix is one commit. Key anchors (verified at d9b14ff):

- `cli_interface/src/main.rs:789` capture-thread loop `let is_audio_enabled = device.is_audio_enabled();`; `:849` feed loop `if !device.is_audio_enabled()`. `device_manager::AppConfig` re-exports `project_x_config::*` (device_manager/src/config.rs:21), so the helper goes on `project_x_config::AppConfig`.
- `project-x-config/src/lib.rs`: `ConfigDevice` :224 (`name`, `by_id: String`, `video_node: Option<String>`, `audio_enabled: Option<bool>` :246); `AudioConfig` :369 (`enabled: bool`, `per_device: HashMap<String, DeviceAudioSettings>` :381); `DeviceAudioSettings.audio_enabled: Option<bool>` :441.
- `core_pipeline/src/v4l2_capture.rs`: `negotiate_format` doc :1171-1188, `select_best_format` doc :1229-1243 (both claim priority-before-resolution — wrong); key ~:1244-1310 `(exact_res, meets, res_dist, priority, Reverse(pixels), fps_dist)`; table test :3304 with case "No exact resolution: closest pixel count wins" :3482; real-card test :3521 (all exact-res+meets picks — unaffected by the non-meeting branch change).
- `core_pipeline/src/lib.rs`: mods at :17-37, no `telemetry`; `core_pipeline/Cargo.toml:9` has `telemetry = []`.
- `cli_interface/src/main.rs:609-625`: args collected, `--list-devices` :616, `--benchmark` :625; no `--help`. Telemetry flush thread :1030-1097 (wall-clock `>= 10_000` dedup; `next_flush` paces the loop). Device-path nit :247-256.
- Makefile: `NATIVE_ENV := PKG_CONFIG_PATH=/usr/lib/ffmpeg7.1/pkgconfig CARGO_TARGET_DIR=target/host RUSTFLAGS="-L native=/usr/lib/ffmpeg7.1"`; `native-test` runs `cargo test --all -- --test-threads=1`.

## Plan Change Log

## Review Triage Log

## Verification

**Commands:**
- `make native-check` -- expected: SUCCESS (all crates check)
- `DISPLAY=:99 make native-test` -- expected: all tests pass, 0 failed
- Telemetry feature check (the one allowed direct cargo call, using the Makefile's NATIVE_ENV): `make -n native-check` to confirm env, then `PKG_CONFIG_PATH=/usr/lib/ffmpeg7.1/pkgconfig CARGO_TARGET_DIR=target/host RUSTFLAGS="-L native=/usr/lib/ffmpeg7.1" cargo check -p core_pipeline -p cli_interface --features telemetry` -- expected: SUCCESS
- `project-x --help` behavior verified by the unit test on the parsing helper (no binary run required)