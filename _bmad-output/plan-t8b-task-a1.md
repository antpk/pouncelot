---
title: 'T8b task A1: remove the telemetry feature from core_pipeline and cli_interface'
type: chore
ticket: 'T8b'
created: '2026-12-28'
status: built
baseline_revision: '52c4935'
route: oneshot
route_source: pinned
risk: low
review: none
review_source: pinned
lenses_ran: []
review_loop_iteration: 0
followup_review_recommended: false
context: ['AGENTS.md', '_bmad-output/plan-t8b-remove-unused-code.md']
warnings: []
deferred: []
---

## Intent

First half (task A1) of Part A of `_bmad-output/plan-t8b-remove-unused-code.md`
(read it): remove the dead `telemetry` cargo feature from `core_pipeline` and
`cli_interface`. Pure deletion; the behaviour of a normal build must not
change. The second half of Part A (windowing, device_manager, docs) is a
separate task; the dead benchmark functions (`report_stats`, `run_benchmark`)
are a later task (Part B).

## Tasks & Acceptance

- [x] A1a: `crates/core_pipeline/Cargo.toml` -- delete the `telemetry = []` feature line
- [x] A1b: `crates/core_pipeline/src/lib.rs` -- delete the `#[cfg(feature = "telemetry")] use std::sync::Arc;` import (telemetry was its only user), `pub mod telemetry`, the `telemetry` field, all 7 constructor initialisers, `set_logger`, and the `capture_start` / `frame_id` / CaptureStart / CaptureEnd blocks in `next_frame` (now just `self.provider.next_frame()`); reword the doc comments that mention telemetry (`fps` and `latency_target_ms` fields now "(informational)", `new_with_provider` "stored for information only"), keeping their meaning
- [x] A1c: delete `crates/core_pipeline/src/telemetry.rs` and `crates/core_pipeline/tests/integration_test.rs` (both entirely telemetry-gated)
- [x] A1d: `crates/cli_interface/Cargo.toml` -- delete the `telemetry = [...]` feature line; `src/main.rs` -- delete `mod telemetry_start` and its `#[path]`; delete `src/startup/telemetry_start.rs`
- [x] A1e: `crates/cli_interface/src/startup/capture_start.rs`, `src/feeds/capture_loop.rs`, `src/tests/test_support.rs` -- delete every `#[cfg(feature = "telemetry")]` block, the `_telemetry_logger` / `telemetry` fields and params, and the `mut` / `#[allow(unused_mut)]` that only existed for them (`Shared::capture` now returns the `VideoCapture` directly)
- [x] A1f: `crates/core_pipeline/src/benchmark.rs` -- remove only the stale comment sentence "Run with: cargo test --features telemetry -- ..."; no function touched
- [x] A1g: verify in the build image: `cargo check --all --all-targets` (exit 0, no new unused-import/variable warnings in the touched crates -- the remaining warnings in `audio.rs`, `frame_converter.rs`, `rdp_feed.rs`, `gamestream_client`, `pouncelot-config` are pre-existing backlog); `cargo test -p core_pipeline -- --test-threads=1` (107 passed, 1 ignored, 1 integration passed); `xvfb-run -a cargo test -p cli_interface -- --test-threads=1` (146 passed, 12 ignored, plus 2 + 3 passed)
- [x] A1h: one local commit, subject `chore: remove the telemetry feature from core_pipeline and cli_interface`; never push

## Implementation Notes

Oneshot route: the invocation fully specifies the work, so this plan records
the invocation's boundaries and the findings below.

- Zero `telemetry` strings remain in `crates/core_pipeline/` and
  `crates/cli_interface/` after the change (grep-verified). `Arc` and `Mutex`
  imports in the edited files are still used by other code
  (`capture_loop.rs`: `WindowProxy`, `SENT`; `capture_start.rs`:
  `redraw_proxy_holder`; `test_support.rs`: window/audio), so no import was
  removed there.
- The `CString` unused-import warning in `core_pipeline` lib tests is
  pre-existing (the import sits outside its `ci-test`-gated test at HEAD too).
- `crates/windowing`, `crates/device_manager` and `docs/` are untouched, as
  the invocation requires; the parent plan's Part A checkboxes for those stay
  for the second task.
- The untracked `moonlight_sys/` folder at the repository root is a leftover
  and was ignored (never added, changed or deleted).