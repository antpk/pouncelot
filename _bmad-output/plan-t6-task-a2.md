---
title: 'T6 task a2: remove the four unused core_pipeline functions'
type: refactor
ticket: ''
created: '2026-12-28'
status: built
baseline_revision: '667b2c2'
route: oneshot
route_source: pinned
risk: low
review: none
review_source: pinned
lenses_ran: []
review_loop_iteration: 0
followup_review_recommended: false
context:
  - AGENTS.md
  - _bmad-output/plan-t6-tidy-repository.md
warnings: []
deferred: []
---

<intent-contract>

## Intent

**Problem:** Four functions in `core_pipeline` have no callers on any system, behind any feature, or in tests: `DeviceAudioConfig::is_enabled` (`audio.rs`), `discover_v4l2_device_paths` (`cli_discovery.rs`, already `#[allow(dead_code)]`), `VideoCapture::from_config` (`lib.rs`), and `LatencyReport::write_to_file` (`telemetry.rs`, behind the `telemetry` feature). Dead code misleads readers.

**Approach:** Delete the four functions and anything that becomes unused only because of it. No behaviour change, no test removed, the `test-support` feature stays. `audio_enabled_for` in `pouncelot-config` stays; other `from_config` methods on other types stay.

</intent-contract>

## Implementation Notes

Oneshot route: the brief is precise, the change is a pure deletion; investigation done in the main session.

- `DeviceAudioConfig::is_enabled` at `core_pipeline/src/audio.rs:66` is the only method in its `impl DeviceAudioConfig` block — delete the whole block. The only other `is_enabled` hits in the repo are a `glow` method (`windowing/src/mac_gl.rs:168`) and a test name (`windowing/src/source_editor.rs:1495`); `pouncelot_config::audio_enabled_for` is a different function and stays.
- `discover_v4l2_device_paths` at `core_pipeline/src/cli_discovery.rs:448` is private with `#[allow(dead_code)]`; no callers, and its old test `test_discover_v4l2_paths` is already gone. The `std::path::Path` import stays (used at lines 198 and 212).
- `VideoCapture::from_config` at `core_pipeline/src/lib.rs:461` has no callers (the other `from_config` hits are `DeviceMonitor::from_config`, `DeviceRegistry::load_from_config`, `TargetKvmState::new_from_config_with` — different types). The `input`, `Type`, and `PipelineConfig` imports stay (used by `new_ffmpeg_with_pool`/`new_ffmpeg_with_format` and the re-export).
- `LatencyReport::write_to_file` at `core_pipeline/src/telemetry.rs:54` has no callers (the `moonlight_sys/build.rs` `.write_to_file` is bindgen's); its old test `test_write_telemetry_file` is already gone. `serde_json`, `OpenOptions`, and `Write` stay (used by `to_json`/`to_json_line`/`flush_to_file`). The module stays.
- No test references any of the four (git grep over all `*.rs`).

Implementation result: 67 lines deleted across the four files, no import or helper became unused (`Path`, `input`, `Type`, `PipelineConfig`, `serde_json`, `OpenOptions`, `Write` all still have other users). No Cargo.toml change, so no `Cargo.lock` change.

Verification (project image), all before/after counts identical:
- `cargo clippy --locked --all-targets --all-features` -- exit 0; 353 warnings workspace-wide and 122 in `core_pipeline`, same as before the change; no new warnings.
- `cargo test --locked -p core_pipeline` (Xvfb) -- 107 + 1 + 0 + 0 passed, 1 ignored, 0 failed (same as before).
- `cargo test --locked -p core_pipeline --features telemetry` (Xvfb) -- 116 + 1 + 4 + 0 passed, 1 ignored, 0 failed (same as before).

## Plan Change Log

## Review Triage Log

## Auto Run Result

Status: built

Removed the four `core_pipeline` functions nothing calls: `DeviceAudioConfig::is_enabled` (with its now-empty `impl` block), `discover_v4l2_device_paths`, `VideoCapture::from_config`, and `LatencyReport::write_to_file`. Pure deletion, 67 lines, no behaviour change, no test removed, the `test-support` feature stays.

Files changed:
- `core_pipeline/src/audio.rs` -- dropped `DeviceAudioConfig::is_enabled` and its empty `impl` block; `audio_enabled_for` in `pouncelot-config` untouched.
- `core_pipeline/src/cli_discovery.rs` -- dropped the private `discover_v4l2_device_paths` fallback (was `#[allow(dead_code)]`).
- `core_pipeline/src/lib.rs` -- dropped `VideoCapture::from_config`; other `from_config` methods on other types stay.
- `core_pipeline/src/telemetry.rs` -- dropped `LatencyReport::write_to_file`; the module and everything else stay.

Review: none, no lenses launched.

Verification (project image), all counts identical to the pre-change baselines:
- `cargo clippy --locked --all-targets --all-features` -- exit 0; 353 warnings workspace-wide, 122 in `core_pipeline`, same as before; no new warnings.
- `cargo test --locked -p core_pipeline` (Xvfb, single-threaded) -- 107 + 1 + 0 + 0 passed, 1 ignored, 0 failed; same as before.
- `cargo test --locked -p core_pipeline --features telemetry` (Xvfb, single-threaded) -- 116 + 1 + 4 + 0 passed, 1 ignored, 0 failed; same as before.

Residual risks: none.

## Verification

**Commands (all in the project image):**
- `cargo clippy --locked --all-targets --all-features` -- expected: exit 0, no new warnings in `core_pipeline` (compare with the warnings before the change)
- `xvfb-run -a -s '-screen 0 1024x768x24' cargo test --locked -p core_pipeline -- --test-threads=1` -- expected: all pass, same test count as before
- `xvfb-run -a -s '-screen 0 1024x768x24' cargo test --locked -p core_pipeline --features telemetry -- --test-threads=1` -- expected: all pass, same test count as the run without the feature plus any telemetry-only tests, unchanged from before the change
