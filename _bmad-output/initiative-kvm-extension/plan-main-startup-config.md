---
title: 'Fix main startup config handling'
type: bugfix
ticket: ''
created: '2026-12-16'
status: built
baseline_revision: '205eab89b4a32130d8545cc9ba3415c2f2cd1857'
route: oneshot
route_source: pinned
risk: medium
review: none
review_source: pinned
lenses_ran: []
review_loop_iteration: 0
context: [AGENTS.md]
---

## Intent

**Problem:** `cli_interface/src/main.rs` has four startup/config bugs: (1) the audio capture-registration loop (~:841) reads only the YAML `audio.per_device` map and falls back to the global `audio.enabled`, ignoring a device's own `audio_enabled: false`, so it disagrees with the earlier per-device audio-config loop (~:783) which uses `device.is_audio_enabled()`; (2) `run_benchmarks()` (~:749, fn ~:574) runs ~150 CPU conversions unconditionally at every startup, delaying the first frame; (3) the `V4l2TargetSpec` built at ~:262-267 hard-codes `fps: 60`, ignoring the device's `target_fps: Option<u32>` (project-x-config/src/lib.rs:244); (4) the telemetry flush thread (~:1045-1085) gates flushing on `last_report.compare_exchange_weak(now_ms - 10_000, now_ms)`, which requires `last_report` to equal exactly `now - 10000 ms` — essentially never true — so telemetry never flushes.

**Approach:** Make the registration loop use `device.is_audio_enabled()` like the first loop; gate the benchmark call behind env var `PROJECT_X_STARTUP_BENCHMARK=1` with an info log (fn itself unchanged); derive fps from `device.target_fps.filter(|&f| f > 0).unwrap_or(60)` in both spec branches; replace the CAS with a plain elapsed-time check (`now - last_report >= 10_000` → flush, then store) on the single reporter thread, keeping `next_flush` scheduling. One commit per fix; unit-test `is_audio_enabled` semantics in project-x-config.

## Implementation Notes

Oneshot route: the four fixes are independent, small, and fully specified with line anchors, so implementation proceeds directly from the intent. Investigation findings:

- `ConfigDevice::is_audio_enabled()` = `self.audio_enabled.unwrap_or(true)` (project-x-config/src/lib.rs:296-298); `ConfigDevice::with_defaults()` sets `target_fps: Some(60)`, `audio_enabled: None` (:256-275).
- First audio loop (main.rs:782-833) already uses `device.is_audio_enabled()` and inserts into `audio_config.per_device`; second loop (main.rs:838-850) reads `config.audio.per_device` (the YAML map) — the two disagree. Global gate `config.audio.enabled` is passed to the pipeline at :774 and stays.
- `ConfigDevice::to_target_spec()` (project-x-config/src/lib.rs:279-291) has the same `unwrap_or(60)` but no `> 0` filter and is unused elsewhere (grep: definition only). Out of scope; noted only.
- `run_benchmarks` is called once (main.rs:749); the `benchmark` subcommand (:629-648) uses `core_pipeline::benchmark::run_real_benchmark` and is untouched.
- Telemetry flush block is behind `#[cfg(feature = "telemetry")]` (main.rs:1026); `cli_interface/Cargo.toml` declares `telemetry = ["core_pipeline/telemetry"]` (not in default features). The Makefile has no feature pass-through for native targets, so verify with the same NATIVE_ENV env inline: `PKG_CONFIG_PATH=/usr/lib/ffmpeg7.1/pkgconfig CARGO_TARGET_DIR=target/host RUSTFLAGS="-L native=/usr/lib/ffmpeg7.1" cargo check -p cli_interface --features telemetry` (respects the FFmpeg 7.1 rule behind "never plain cargo").
- project-x-config tests live in `#[cfg(test)] mod tests` (lib.rs:867+); style: parse YAML strings and assert defaults — the new `is_audio_enabled` test follows that.

### Completion (2026-12-16, branch `fix/main-startup-config`)

All four fixes implemented, one commit each:

1. `e3f6dfc` — fix(cli): honor per-device audio_enabled in capture registration. Second registration loop now gates on `device.is_audio_enabled()` (cli_interface/src/main.rs:839-850); added `device_audio_enabled_defaults_to_true_and_honors_explicit_values` to project-x-config/src/lib.rs tests.
2. `cb76dee` — fix(cli): make startup YUV conversion benchmarks opt-in. `run_benchmarks()` only runs when `PROJECT_X_STARTUP_BENCHMARK=1`, logged at info (cli_interface/src/main.rs:748-753). Function unchanged.
3. `7330901` — fix(cli): honor device target_fps in V4L2 target spec. `let fps = device.target_fps.filter(|&f| f > 0).unwrap_or(60);` used in both branches (cli_interface/src/main.rs:262-269).
4. `83e21d5` — fix(cli): actually flush telemetry on the 10s reporter schedule. CAS replaced with `now_ms.saturating_sub(last_report.load(Relaxed)) >= 10_000` → flush → `last_report.store(now_ms, Relaxed)`; `next_flush` scheduling kept (cli_interface/src/main.rs:1059-1070).

Verification:

- `make native-check`: clean.
- `DISPLAY=:99 make native-test`: 473 passed, 0 failed, 5 ignored (single-threaded). Xvfb is not installed on this host and `:99` has no server, but the suite is designed headless (windowing integration tests only build state, never create windows/EventLoop), so the literal command was used as specified and everything passed.
- Telemetry feature check (`cargo check -p cli_interface --features telemetry` with the NATIVE_ENV env inline): FAILS ON BASELINE, unrelated to these fixes — `core_pipeline/src/lib.rs` never declares `pub mod telemetry;` even though `core_pipeline/src/telemetry.rs` exists, so with the feature on, core_pipeline hits 11× E0433 "cannot find module or crate `telemetry`". To verify fix 4's code (which is behind that feature), the declaration `#[cfg(feature = "telemetry")] pub mod telemetry;` was added TEMPORARILY: core_pipeline + cli_interface then check clean, confirming the flush-thread change compiles. The temporary edit was reverted to keep the branch scoped to the four fixes. FOLLOW-UP: file a ticket to declare the orphaned `telemetry` module (one line) — until then the `telemetry` feature cannot build at all.

## Plan Change Log

## Review Triage Log

## Verification

**Commands:**
- `make native-check` -- expected: clean check of the workspace
- `PKG_CONFIG_PATH=/usr/lib/ffmpeg7.1/pkgconfig CARGO_TARGET_DIR=target/host RUSTFLAGS="-L native=/usr/lib/ffmpeg7.1" cargo check -p cli_interface --features telemetry` -- expected: clean check with the telemetry feature enabled (Makefile has no feature pass-through; same env as `native-check`)
- `DISPLAY=:99 make native-test` -- expected: all tests pass, single-threaded