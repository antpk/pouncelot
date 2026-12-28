---
title: 'Remove unused telemetry feature and dead benchmark functions'
type: chore
ticket: 'T8b'
created: '2026-12-28'
status: built
baseline_revision: 'dd6922d'
route: full
route_source: pinned
risk: medium
review: thorough
review_source: pinned
lenses_ran: ['blind-hunter', 'edge-case-hunter', 'verification-gap', 'intent-alignment']
review_loop_iteration: 0
context:
  - crates/core_pipeline/src/benchmark.rs
  - crates/windowing/src/menus/overlay.rs
---

## Intent

**Problem:** The `telemetry` cargo feature (core_pipeline, cli_interface) is enabled by no build, script or CI job, so all its code and tests are dead. `benchmark::run_benchmark` and `benchmark::report_stats` have no caller. Initiative item 2.9 asks for both to go.

**Approach:** Two commits: A removes the telemetry feature and everything only it uses (including the windowing recorder it was the sole caller of); B removes the two dead benchmark functions. The `--benchmark` CLI command, the "Show frame rate" overlay strip and all normal-build behaviour stay.

## Boundaries & Constraints

**Always:**
- `--benchmark` keeps working: its branch in `run_early_commands` (`crates/cli_interface/src/startup/cli_commands.rs`) and what it uses (`run_real_benchmark`, `validate_target`, `BenchmarkResult::print_table/print_json`, `LatencyStats`, `BenchmarkError`, `mock_capture`) stay. `run_benchmarks` in the same file (the start-up conversion benchmark) stays too.
- The "Show frame rate" switch and the overlay telemetry strip (`crates/windowing/src/menus/overlay.rs`, `TelemetryStrip`, `show_frame_rate` in `crates/pouncelot-config/src/lib.rs:705`) stay.
- `LatencyStats` stays: `benchmark.rs` still uses it (`compute_stats`, `run_real_benchmark`, tests).
- `crates/device_manager/src/carry_over.rs` telemetry.jsonl handling stays: it is about old files in users' folders (not copying them), tested at lines 262, 309, 347-349.

**Never:** change any normal-build behaviour; remove `serde`/`serde_json` from `crates/core_pipeline/Cargo.toml` (both still used: `serde` in `audio.rs`, `config.rs`; `serde_json` in `benchmark.rs` `print_json` and its test).

## Caller check (evidence, done 2026-12-28 on dd6922d)

- `telemetry` feature: defined at `crates/core_pipeline/Cargo.toml:10` and `crates/cli_interface/Cargo.toml:10`; in no `default`, no Makefile target, no `scripts/`, no `.github/`, no Dockerfile. Only `#[cfg(feature = "telemetry")]` code references it. Nothing to remove is in use.
- `run_benchmark` / `report_stats` (`crates/core_pipeline/src/benchmark.rs:380`, `:366`): zero callers in any crate, test, script or doc. The ticket assumed tests exist only for them — **none do**: all 7 tests in `benchmark.rs` cover live code and stay (see Tasks).
- `windowing::telemetry` (`Stage`, `TelemetryRecorder`): the only setter caller is `crates/cli_interface/src/startup/telemetry_start.rs:17` (itself feature-gated); no test calls `set_telemetry_recorder`. `window_tests.rs` and `frame_rate_tests.rs` only use the overlay strip accessors (`telemetry_text`, `has_telemetry`) — unaffected.
- `app_paths::telemetry_path()`: only caller `telemetry_start.rs:65`. `TELEMETRY_FILE` only used by `telemetry_path`.
- `FRAME_COUNTER` in `crates/windowing/src/window/window.rs` has a second live use (debug log every 30 frames, line 3431) — stays.

## Code Map

- `crates/core_pipeline/src/telemetry.rs` -- delete (558 lines, whole module dead)
- `crates/core_pipeline/tests/integration_test.rs` -- delete (87 lines; entire file is one `#[cfg(feature = "telemetry")] mod telemetry_tests`)
- `crates/core_pipeline/src/lib.rs` -- `use std::sync::Arc` (line 1-2, telemetry-only), `mod telemetry` (35-36), `telemetry` field (243-244) + 6 constructor inits (279, 314, 337, 367, 410, 433, 447), `set_logger` (462-477), `next_frame` capture_start/frame_id vars and record blocks (505-535)
- `crates/core_pipeline/src/benchmark.rs` -- delete `report_stats` (366-378), `run_benchmark` (380-391); fix stale comment at 394 (`cargo test --features telemetry`)
- `crates/cli_interface/src/main.rs` -- 81-83 (`mod telemetry_start`)
- `crates/cli_interface/src/startup/telemetry_start.rs` -- delete (87 lines)
- `crates/cli_interface/src/startup/capture_start.rs` -- 15-16, 65-66, 91-92, 104-105
- `crates/cli_interface/src/feeds/capture_loop.rs` -- 61-62, 95-96, 165-166, 277-279, 899, 913-914; drop `#[allow(unused_mut)]`/`mut` at ~94 and ~163
- `crates/cli_interface/src/tests/test_support.rs` -- 36-37, 43-44, 180-181
- `crates/windowing/src/window/telemetry.rs` -- delete (25 lines; becomes caller-less)
- `crates/windowing/src/lib.rs` -- 101-102 (`pub mod telemetry`)
- `crates/windowing/src/window/window.rs` -- 35 (import), 186-188 (field), 426 (init), 2601-2609 (`set_telemetry_recorder`), 3449-3457 (PipelineEnd record block)
- `crates/device_manager/src/app_paths.rs` -- 46 (`TELEMETRY_FILE`), 146-152 (`telemetry_path`), doc lines 13 and 163
- `crates/core_pipeline/Cargo.toml`, `crates/cli_interface/Cargo.toml` -- feature line only
- `docs/building.md` -- 77 (feature table row); `docs/architecture.md` -- 41, 70; `docs/configuration.md` -- 27 (keep line 35: carry-over still does not copy the file)

## Tasks & Acceptance

**Part A — remove the telemetry feature.** Built in two Qwen tasks (core_pipeline and cli_interface first, then the rest), joined into one commit:
- [x] `crates/core_pipeline/Cargo.toml` -- delete `telemetry = []` (line 10) -- feature gone (task A1, commit pending)
- [x] `crates/core_pipeline/src/lib.rs` -- delete Arc import, `mod telemetry`, `telemetry` field, its 6 inits, `set_logger`, and the `next_frame` frame_id/capture_start/record blocks -- module and its plumbing gone; reword the doc comments at lines 236-240 and 420 that mention telemetry (task A1)
- [x] `crates/core_pipeline/src/telemetry.rs`, `crates/core_pipeline/tests/integration_test.rs` -- delete both files -- module and its only integration test file gone (task A1)
- [x] `crates/cli_interface/Cargo.toml`, `crates/cli_interface/src/main.rs`, `crates/cli_interface/src/startup/telemetry_start.rs` -- delete feature line, `mod telemetry_start`, the file -- start-up step gone (task A1)
- [x] `crates/cli_interface/src/startup/capture_start.rs`, `crates/cli_interface/src/feeds/capture_loop.rs`, `crates/cli_interface/src/tests/test_support.rs` -- delete all `#[cfg(feature = "telemetry")]` blocks, the `_telemetry_logger`/`telemetry` fields and params, and the now-unneeded `mut`/`#[allow(unused_mut)]` in capture_loop -- wiring gone (task A1)
- [x] `crates/windowing/src/window/telemetry.rs`, `crates/windowing/src/lib.rs`, `crates/windowing/src/window/window.rs` -- delete the module, its declaration, the recorder field/init/setter and the PipelineEnd record block in `render` -- recorder gone; `FRAME_COUNTER` and the overlay strip untouched (task A2)
- [x] `crates/device_manager/src/app_paths.rs` -- delete `TELEMETRY_FILE`, `telemetry_path`, and the telemetry mentions in the doc comments at lines 13 and 163 -- path helper gone (task A2)
- [x] `docs/building.md`, `docs/architecture.md`, `docs/configuration.md` -- drop the telemetry feature row and telemetry mentions -- docs match code (task A2)

**Part B — remove dead benchmark functions** (its own commit):
- [x] `crates/core_pipeline/src/benchmark.rs` -- delete `report_stats` and `run_benchmark`; fix the stale `--features telemetry` comment near line 394 -- dead code gone

**Acceptance Criteria:**
- `cargo check --all` and the test suite pass with default features and with `--features benchmark`; no `telemetry` string remains in `crates/` except `carry_over.rs` (old-file handling) and the overlay strip naming.
- `pouncelot --benchmark` still runs and prints its table/JSON as before.
- The "Show frame rate" switch still drives the overlay strip; its tests pass.

## Tests removed / kept

Removed (all with the telemetry feature, commit A):
- `crates/core_pipeline/tests/integration_test.rs` — `telemetry_tests::test_latency_logger_frame_correlation`, `test_frame_id_dropped_frames`, `test_latency_logger_zero_delta_same_timestamp`, `test_latency_report_statistics` — whole file feature-gated.
- `crates/core_pipeline/src/telemetry.rs` `mod tests` — `test_latency_logger_records_timestamps`, `test_latency_logger_frame_correlation`, `test_frame_id_based_alignment_with_dropped_frames`, `test_compute_report_empty`, `test_stage_display`, `test_report_json_output`, `test_summary_format`, `test_file_flush_creates_and_appends`, `test_format_utc_timestamp_known_values`, `test_format_utc_timestamp_before_epoch_does_not_panic`, `test_sample_counts` — die with the module.
- Commit B removes none: no test targets `run_benchmark`/`report_stats`.

Kept (cover live code): all 7 tests in `crates/core_pipeline/src/benchmark.rs` (`compute_stats`, `validate_target`, `LatencyStats::default`, `percentile`, `MockCaptureSource`, `BenchmarkResult` serde, `BenchmarkError` display); `crates/cli_interface/tests/benchmark_start.rs`; windowing overlay/frame-rate tests; `carry_over.rs` telemetry.jsonl tests.

## Settles in deferred-work.md

- "The `telemetry` feature is enabled nowhere…" (~line 111, source plan-t6)
- "`core_pipeline::benchmark::run_benchmark` and `report_stats` have no caller…" (~line 114, source plan-t6)
- "`make ci-local` and GitHub do not run the tests behind the `telemetry` feature." (~line 150, source plan-t7)

## For deferred-work.md (not caused by this change)

- `benchmark_mjpeg_decode` (`crates/core_pipeline/src/benchmark.rs:403`): log-only stub, no caller anywhere; pre-existing dead code.
- `VideoCapture::fps()` / `latency_target_ms()` (`crates/core_pipeline/src/lib.rs`): called only by their own default-value test; pre-existing.

## Implementation Notes

Plan approved by the brief from the planning thread (scope agreed by the owner); no separate checkpoint.

Part B (two functions in one file) was made by the thread's own agent, without a Qwen task.

Results, 2026-12-28, in the build image unless noted:
- `ci-local`: passes; 1,859 tests passed, 57 ignored, the same as on `main`. The 15 removed tests sat behind the `telemetry` feature, which `cargo test --all` never switched on, so they were not part of that number.
- `check-windows`, `check-macos`, `scripts/check-source-kinds.sh`: pass.
- `cargo check -p cli_interface --no-default-features`: passes. `--features telemetry` now fails, as it should.
- `--benchmark --duration 3` with the mock source: the same table and JSON before and after, both exit 1 (see `deferred-work.md`).
- The "Show frame rate" strip was checked by its existing tests, not by eye.

`--benchmark --duration 3` with the mock source on the unchanged code prints the table and JSON and exits 1, because the mock paces frames and misses the 15 ms target.

## Plan Change Log

(empty)

## Review Triage Log

Lenses: blind-hunter, edge-case-hunter and intent-alignment on Gemini Helium; verification-gap on Qwen (medium). No loopback. Verdicts: low 2 (patched), false or rejected 8, no verification gaps.

| Finding (lens) | Verdict | Route and evidence |
|---|---|---|
| Comment on `FRAME_COUNTER` in `render` says "for metrics" (adversarial) | low | patch: its only reader left is the debug log; comment reworded. |
| Module comment in `app_paths.rs` leaves out the secrets file (adversarial) | low | patch: omission is older, but the sentence was rewritten here. |
| `serde_json` is only used with the `benchmark` feature (adversarial) | false | Not made unused by this change: `telemetry` was off in every build, so a normal build used it for `benchmark.rs` alone before too. |
| `fps` and `latency_target_ms` have no production reader (adversarial) | false for this change | Older than T8b and in `deferred-work.md`; the entry now names the `new_with_provider` argument. |
| `telemetry.jsonl` still named in `configuration.md` and `carry_over.rs` (adversarial) | false | Both say the old file is not copied, which is still true. |
| `benchmark_mjpeg_decode` comment calls it a manual benchmark (adversarial) | false for this change | Older dead code, in `deferred-work.md`. |
| Comment "Device event telemetry" in `windowing/src/lib.rs` (all three Helium lenses) | false | It describes `DeviceEvent`, not the removed feature. The acceptance wording was too strict. |
| Plan counts 6 initialisers, there were 7; old line numbers (adversarial, edge case) | rejected | About the plan file only; no defect in the code. |
| Plan did not record the check results (adversarial) | rejected | About the plan file only; results are under Implementation Notes. |
| Intent alignment: the diff is the intended reading | false (no defect) | Descriptive report. |

## Verification

Builds run in the container image `pouncelot-build-t8` (commands from `make -n <target>`, image name substituted for `pouncelot-build`).

**Commands:** (run in the image)
- `cargo check --all` -- expected: SUCCESS, no warnings about removed symbols
- `cargo check --all --features telemetry` must FAIL (feature gone); `cargo check -p core_pipeline --all-features` -- expected: SUCCESS
- `Xvfb :99 … DISPLAY=:99 cargo test --all -- --test-threads=1` -- expected: SUCCESS, single-threaded per AGENTS.md
- `make check-windows` and `make check-macos` (run on Linux) -- expected: SUCCESS; windowing and cli_interface are touched
- Manual: run the built binary with `--benchmark --duration 0.1` and with `show_frame_rate: true`, confirm the benchmark output and the fps strip still appear.