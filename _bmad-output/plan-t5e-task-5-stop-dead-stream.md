---
title: 'T5e task 5 (first half): a lost capture-card sound stream is closed and stays quiet'
type: bugfix
ticket: ''
created: '2026-12-28'
status: in-progress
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

## Verification

**Commands:**
- `CARGO_TARGET_DIR=target/host cargo test -p core_pipeline audio -- --test-threads=1` -- expected: all pass, including the new tests.
- `CARGO_TARGET_DIR=target/host cargo test -p core_pipeline -- --test-threads=1` -- expected: all pass.
- `make native-check` -- expected: clippy errors and build succeed.
