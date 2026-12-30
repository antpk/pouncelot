---
title: 'T12c task A2: OutputWatch, the named stoppable retry thread'
type: feature
ticket: ''
created: '2026-12-30'
status: built
baseline_revision: '500fe45e04d9f04c15b1c92ba114d02acdb9a1af'
route: oneshot
route_source: pinned
risk: low
review: none
review_source: pinned
lenses_ran: []
review_loop_iteration: 0
followup_review_recommended: false
context:
  - _bmad-output/plan-t12c-sound-output-reopen.md
warnings: []
deferred: []
---

<intent-contract>

## Intent

**Problem:** T12c task A of `_bmad-output/plan-t12c-sound-output-reopen.md` needs two small pieces in `crates/core_pipeline/src/output_watch.rs`; A1 delivered `RetryPause`. The second piece, `OutputWatch`, is missing: a small named thread that calls a step function again and again and can always be stopped. No cpal in it.

**Approach:** Add `OutputWatch::spawn(name, first_wait, step)` to `crates/core_pipeline/src/output_watch.rs`: a `std::thread::Builder` thread that waits `first_wait`, calls `step`, waits the returned `Duration`, repeats; all waiting is `recv_timeout` on an mpsc channel whose `Sender` the `OutputWatch` holds, so `stop` drops it and any wait ends at once. A second channel (thread-owned `Sender`) plus `recv_timeout(1 s)` bounds `stop`'s wait. `impl Drop` calls `stop`. Tests first, synchronised with channels, no sleeps, no timing luck. `RetryPause` and its tests stay untouched.

</intent-contract>

## Tasks & Acceptance

**Execution:**
- [x] `crates/core_pipeline/src/output_watch.rs` -- add `OutputWatch` with tests first (see them fail), then the implementation. Tests must not sleep: synchronise with channels and use `recv_timeout(Duration::from_secs(5))` so a hang fails instead of blocking. `lib.rs`'s module declaration (`#[cfg(feature = "audio")] #[allow(dead_code)] mod output_watch;`) already exists and stays.

**Acceptance Criteria:**
- WHEN `spawn` runs, the thread waits `first_wait`, then calls `step` and every `Duration` `step` returns, and keeps going.
- WHEN `stop` is called during any wait, the wait ends at once, the thread ends without another `step` call, and `stop` returns within about 1 second at most (a stuck `step` is left to end itself with one `log::warn!`).
- WHEN an `OutputWatch` is dropped, `stop` runs; a second `stop` (or the drop after a stop) does nothing, even if the first one ran out of time.
- The step closure is dropped by the thread when it ends; no `.unwrap()` outside tests; no cpal; `RetryPause` unchanged.

## Implementation Notes

Oneshot subtask of A (plan-t12c-sound-output-reopen.md); the parent plan is context only and is not edited here.

- 2026-12-30: tests written first and seen to fail (`OutputWatch` undeclared, 15 errors), then the implementation; all 16 output_watch tests pass in `pouncelot-build-t8` (5 new + 11 existing `RetryPause` tests), log at `target/container/t12c-a2.log`.
- Design: two mpsc channels. The wait channel's `Sender` is held by `OutputWatch`; `stop` drops it, so `recv_timeout` ends a wait of any length at once, and the disconnect is checked before `step` runs (zero wait included). The thread-ended channel's `Sender` is owned by the thread and dropped when it ends; `stop` waits for it with `recv_timeout(1 s)` and logs one `warn!` on timeout. Never `join()`s. `stop` takes both `Option`s up front, so a second `stop` or the drop after a stop is a no-op even after a timeout. `impl Drop` calls `stop`.
- Tests synchronise with channels only (no sleeps): a started-signal puts the thread inside the blocked step before `stop` runs; an `EndSignal` dropped with the closure proves the closure was dropped when the thread ended; every test wait is bounded by 5 s so a hang fails.
- No cpal; `RetryPause` and its tests untouched; `lib.rs` declaration unchanged (`#[cfg(feature = "audio")] #[allow(dead_code)]`).

## Plan Change Log

## Review Triage Log

## Design Notes

Deleted (route oneshot).

## Verification

**Commands:**
- `mkdir -p target/container && podman run --rm -v pouncelot-cargo-registry:/usr/local/cargo/registry:Z -v pouncelot-cargo-git:/usr/local/cargo/git:Z -v $PWD:/app:Z pouncelot-build-t8 bash -c "cargo test --locked -p core_pipeline --features test-support --lib output_watch -- --test-threads=1" > target/container/t12c-a2.log 2>&1 ; tail -30 target/container/t12c-a2.log` -- expected: all output_watch tests pass. Result: 16 passed, 0 failed (5 new `output_watch_tests` + 11 existing `RetryPause` tests), log `target/container/t12c-a2.log`.

## Auto Run Result

Status: built

`OutputWatch` added to `crates/core_pipeline/src/output_watch.rs`: a named `std::thread::Builder` thread that waits `first_wait`, calls `step`, waits the returned `Duration`, and repeats; all waiting is `recv_timeout` on an mpsc channel whose `Sender` the struct holds, so `stop` drops it and any wait ends at once (disconnect checked before `step`, zero wait included). A thread-owned second `Sender` plus `recv_timeout(1 s)` bounds `stop`; on timeout one `log::warn!` and the thread is left to end by itself. A second `stop`/drop is a no-op. `impl Drop` calls `stop`. No cpal; `RetryPause` untouched.

Files changed:
- `crates/core_pipeline/src/output_watch.rs` -- `OutputWatch` (spawn/stop/Drop) and five synchronised tests in a new `output_watch_tests` module.
- `_bmad-output/plan-t12c-task-a2.md` -- this plan.

Review: none, no lenses launched.

Verification: tests written first and seen to fail (15 compile errors, `OutputWatch` undeclared); after implementation the podman check command passed: 16/16 output_watch tests, single-threaded, in `pouncelot-build-t8`. No new warnings from this file.

Residual risks: none known. The module is not wired up yet (task B does that); `lib.rs` keeps `#[allow(dead_code)]`.