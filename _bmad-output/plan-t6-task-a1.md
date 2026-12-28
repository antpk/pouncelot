---
title: 'T6 task a1: remove the unused monitor module and the cli_interface library'
type: refactor
ticket: ''
created: '2026-12-28'
status: built
baseline_revision: '14dea1a'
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

**Problem:** Two pieces of production code have no callers on any system or behind any feature: the `windowing` monitor module (a stub whose `MonitorInfo` shadows nothing — the app's type comes from `pouncelot_config`) and the `cli_interface` library target (nothing imports it; the binary is `src/main.rs`). Dead code misleads readers and hides the real entry points.

**Approach:** Delete `windowing/src/monitor.rs` and its `pub mod monitor;` line; delete `cli_interface/src/lib.rs` and drop the `serde`/`serde_json` dependencies only that file used. Keep the `telemetry` feature and everything behind it. No behaviour change.

</intent-contract>

## Implementation Notes

Oneshot route: the brief is precise, the change is a pure deletion; investigation done in the main session.

- `windowing/src/monitor.rs` is a stub (`enumerate()` returns an empty Vec); no file references `windowing::monitor` or `monitor::MonitorInfo`. The `MonitorInfo` re-exported at `windowing/src/lib.rs:63` comes from `pouncelot_config` via `windowing/src/config.rs` — it stays.
- `windowing` keeps its `serde` dependency (used by `settings_panel.rs`, `settings_sections.rs`, `trigger_latency.rs`).
- `cli_interface/src/lib.rs` is the only file in the crate using `serde`/`serde_json` (verified by grep over `cli_interface/src/`); `build.rs` does not use them. No crate depends on `cli_interface` as a library (`git grep cli_interface -- '*/Cargo.toml'` shows only the workspace member list).
- `main.rs` declares its own modules and never references `lib.rs`; its tests live in `main.rs` modules, so `cargo test -p cli_interface` is unaffected.
- After the removal, `core_pipeline::benchmark` (`run_benchmark`, `report_stats`, and the `BenchmarkResult`/`BenchmarkError`/`LatencyStats` re-exports at `core_pipeline/src/lib.rs:47,49`) loses its only external caller (`cli_interface/src/lib.rs`). Report only; do not remove (task a2 territory).
- No docs or AGENTS.md mention `windowing/src/monitor.rs` or `cli_interface/src/lib.rs` (grep over `docs/`, `AGENTS.md`, `README.md`, `scripts/`, `.github/`, `Makefile`).

## Plan Change Log

## Review Triage Log

## Auto Run Result

Status: built

Removed the two dead-code items; no behaviour change.

Files changed:
- `windowing/src/monitor.rs` -- deleted (stub module, no callers).
- `windowing/src/lib.rs` -- dropped `pub mod monitor;`.
- `cli_interface/src/lib.rs` -- deleted (library target nothing imports).
- `cli_interface/Cargo.toml` -- dropped `serde` and `serde_json` from `[dependencies]`; kept `serde_json` as a dev-dependency because the fake Incus test module (`incus_client/tests/fake_incus/mod.rs`, included by `incus_start_tests.rs` via `#[path]`) builds JSON with it.
- `Cargo.lock` -- updated (serde removed from cli_interface).

Review: none, no lenses launched.

Verification (project image):
- `cargo clippy --locked --all-targets --all-features` -- exit 0, no errors.
- `cargo test --locked -p windowing -- --test-threads=1` (under Xvfb) -- all results ok: 876 + 7 + 4 + 7 + 22 passed, 1 passed 2 ignored, 0 failed.
- `cargo test --locked -p cli_interface -- --test-threads=1` (under Xvfb) -- 146 passed 12 ignored, 2 passed, 3 passed, 0 failed.

Residual risks: none. Note for task a2: `core_pipeline::benchmark` (`run_benchmark`, `report_stats`, and the re-exports at `core_pipeline/src/lib.rs:47,49`) now has no caller outside `core_pipeline` itself; not removed here.

## Verification

**Commands (all in the project image):**
- `cargo clippy --locked --all-targets --all-features` -- expected: exit 0 (run once without `--locked` first if Cargo.lock changes)
- `xvfb-run -a -s '-screen 0 1024x768x24' cargo test --locked -p windowing -- --test-threads=1` -- expected: all pass
- `xvfb-run -a -s '-screen 0 1024x768x24' cargo test --locked -p cli_interface -- --test-threads=1` -- expected: all pass