---
title: 'T5e task 5 (first half): a lost capture-card sound stream is closed and stays quiet'
type: bugfix
ticket: ''
created: '2026-12-28'
status: built
baseline_revision: '3246e42'
route: oneshot
route_source: pinned
risk: medium
review: none
review_source: pinned
lenses_ran: []
review_loop_iteration: 0
followup_review_recommended: false
context:
  - _bmad-output/plan-t5e-lost-capture-card.md
  - AGENTS.md
---

<intent-contract>

## Intent

**Problem:** In `core_pipeline/src/audio.rs`, when a capture card's sound device is unplugged, the cpal (0.17.3, ALSA) error callback fires in a tight loop: every call is logged (log flood, CPU burn) and `stop()` returns early because `active` is already false, so the dead stream is never closed. Worse, `stop()` holds the `active` lock while dropping the stream; dropping a cpal stream joins its worker thread, which may be inside the error callback waiting for that same `active` lock — a deadlock.

**Approach:** Make the error callback rate-limited (first real error logged once, later ones sleep 100 ms holding no lock; `BufferUnderrun` is a harmless `debug!`), and make `stop()` close the stream whether or not `active` is true, taking the stream out of its mutex, releasing the guard, then pausing and dropping with no lock held. A small private `RunningStream` trait object lets tests inject a fake stream and exercise this without a sound device.

</intent-contract>

## Implementation Notes

Oneshot: the orchestrator's invocation fully specified the change (file, struct, behaviour, tests, limits) from task 5 of `_bmad-output/plan-t5e-lost-capture-card.md` (its FIRST half only; `AudioPipeline::{stop_capture, restart_capture}` is the second half, out of scope here). No investigation gaps.

- Files touched: `core_pipeline/src/audio.rs` only (plus this plan file).
- `StreamErrorHandler` keeps the `catch_unwind` wrapper in `start()`'s error callback; `cpal::StreamError` derives `PartialEq`, so the underrun check is `err == cpal::StreamError::BufferUnderrun`.
- Surprise: the brief said not to touch `AudioPlaybackStream`, but implementing `RunningStream` for `cpal::Stream` made `s.pause()` ambiguous in `AudioPlaybackStream::stop` (both `RunningStream::pause` and `StreamTrait::pause` apply). Fixed with a one-line disambiguation `StreamTrait::pause(&s).ok()` — behaviour unchanged.
- The deadlock test fails on the old logic by timeout (5 s channel wait), and the "stop closes the stream after an error" test fails on the old early-return logic; both pass on the new logic.

## Auto Run Result

Status: built

- **Summary:** A lost capture card's sound stream is now closed by `stop()` even after the error callback cleared `active`, and the error callback no longer floods the log or burns CPU: `BufferUnderrun` is a `debug!` no-op, the first real error is logged once and deactivates the stream, further errors sleep 100 ms holding no lock. `stop()` takes the stream out of its mutex, releases the guard, then pauses and drops with no lock held (fixing the deadlock against the cpal worker thread), and closes the stream whether or not `active` was true.
- **Files changed:**
  - `core_pipeline/src/audio.rs` — new private `RunningStream` trait (impl for `cpal::Stream`) and `StreamErrorHandler`; `AudioCaptureStream::stop` rewritten lock-free around the drop; `start()`'s error callback delegates to the handler; one-line `StreamTrait::pause` disambiguation in `AudioPlaybackStream::stop` forced by the new trait impl (behaviour unchanged); five new device-free tests.
  - `_bmad-output/plan-t5e-task-5-stop-dead-stream.md` — this plan.
- **Review:** none, no lenses launched (pinned by the invocation).
- **Verification performed:**
  - `CARGO_TARGET_DIR=target/host cargo test -p core_pipeline audio -- --test-threads=1` → `test result: ok. 19 passed; 0 failed; 0 ignored; 0 measured; 83 filtered out`.
  - `CARGO_TARGET_DIR=target/host cargo test -p core_pipeline -- --test-threads=1` → `test result: ok. 101 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out`.
  - `make native-check` → exit 0, `Finished dev profile ... in 2.55s`.
- **Residual risks:** none known. The second half of task 5 (`AudioPipeline::{stop_capture, restart_capture}` and the capture-loop wiring) is deliberately not in this change. `AudioPlaybackStream::stop` still holds its `active` lock across the drop (same deadlock shape), but it is out of scope per the invocation.

## Verification

**Commands:**
- `CARGO_TARGET_DIR=target/host cargo test -p core_pipeline audio -- --test-threads=1` -- expected: all pass, including the new tests.
- `CARGO_TARGET_DIR=target/host cargo test -p core_pipeline -- --test-threads=1` -- expected: all pass.
- `make native-check` -- expected: clippy errors and build succeed.
