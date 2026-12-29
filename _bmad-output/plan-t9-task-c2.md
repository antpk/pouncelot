---
title: 'T9 task C2: the player stop fault (row R7)'
type: task-plan
parent: _bmad-output/plan-t9-sound-player.md
ticket: ''
created: '2026-12-28'
status: built
baseline_revision: '70d8b75'
route: oneshot
review: none
review_source: pinned
lenses_ran: []
followup_review_recommended: false
matrix_rows: [R7]
---

# Task C2 — audio.rs: the player's stop (row R7)

## Scope

`crates/core_pipeline/src/audio.rs` only. Row R7: the player's `stop`
after an error. Today `AudioPlaybackStream::stop` returns early when
`active` is false (so after an error the stream stays open) and holds the
`active` lock and the `stream` lock while the stream is dropped — dropping
a cpal stream joins its worker thread, and that thread may wait for
`active` in the error callback: a deadlock. `AudioCaptureStream::stop`
already does it right (task T5e).

## Steps

1. Tests first, next to the capture's stop tests, with the same
   `FakeStream`:
   - the player's stop closes the stream after an error cleared `active`;
   - it does not deadlock when the drop runs the error callback (same
     bounded wait as the capture's deadlock test — `recv_timeout` 5 s);
   - stopping twice is fine;
   - a stopped player answers `is_active()` = false;
   - the player's error handler deactivates on a real error and news
     (Xrun, DeviceChanged) do not.
   A `playback_with_fake_stream` helper installs a fake stream like
   `capture_with_fake_stream` does.
2. `AudioPlaybackStream.stream` becomes
   `Mutex<Option<Box<dyn RunningStream>>>` so tests can put a fake in.
3. One shared helper — take the stream out of its mutex, pause it, drop
   it with no lock held, then set `active` false — used by both `stop`
   functions. It keeps the capture's log lines and poisoned-mutex
   behaviour and returns whether there was a stream or it was active, so
   each `stop` logs "stopped" once. The `stream` mutex guard is gone
   before pause and drop (no temporaries in `if let`/`match`).
4. `StreamErrorHandler` gets a label (`audio-capture <name>` for the
   capture, `audio-playback` for the player); every capture line stays
   as it is. The playback error callback uses the handler inside
   `catch_unwind` like the capture's.
5. `AudioPlaybackStream::start` after an error stays as it is (a dead
   stream still installed → warn and Ok; reopening the player is a
   deferred item). Only `stop` changes.

## Verification

- The container helper: filtered `cargo test --locked -p core_pipeline
  --lib audio -- --test-threads=1` while iterating; the full test script
  (core_pipeline + cli_interface groups) before the commit.
- `cargo clippy --locked -p core_pipeline --all-targets --all-features`
  — no error, no new warning on my lines.
- `cargo check --locked -p cli_interface --no-default-features`.

## Implementation Notes

- Built as planned, one file: `crates/core_pipeline/src/audio.rs`.
- Tests first: `playback_stop_closes_the_stream_after_an_error_cleared_active`
  and `playback_stop_does_not_deadlock_when_drop_runs_the_error_callback`
  were seen failing against the old `stop` (early return on `active`; the
  5 s deadlock bound fired). The other three new tests are regression
  guards and passed before and after.
- `AudioPlaybackStream.stream` is now `Mutex<Option<Box<dyn RunningStream>>>`
  (boxed in `start`); the old `StreamTrait::pause(&s).ok()` call went with it.
- The shared helper `close_stream_and_deactivate(label, stream, active)`
  keeps the capture's lock discipline and poisoned-mutex warning verbatim;
  both `stop` functions log "stopped" once when `had_stream || was_active`.
  The capture's log lines are unchanged; the player's error callback now
  logs through the shared handler with the label `audio-playback`.
- Behaviour change beyond the fix: the player's error callback now
  throttles further errors (100 ms, no lock) and words an Xrun as
  "buffer underrun (harmless)" instead of "stream news: Xrun (harmless)" —
  the point of sharing the handler. `start` after an error is unchanged
  (dead stream still installed → warn and Ok); reopening the player stays
  a deferred item (task E).
- Verification (container helper): filtered audio tests green (68 passed);
  full script — all five groups pass (15+24+161+2+3+28+124, 0 failed);
  `cargo clippy --locked -p core_pipeline --all-targets --all-features` —
  no error, no new warning on these lines (the `audio.rs:2095` unused-mut
  warning is in `add_test_capture`, untouched pre-existing backlog);
  `cargo check --locked -p cli_interface --no-default-features` passes.
- Nothing surprising; nothing unfinished.

## Auto Run Result

- Status: built
- Summary: the player's `stop` closes the stream even after an error
  cleared `active`, holds no lock while the stream is dropped (the capture
  stream's T5e discipline, now one shared helper `close_stream_and_deactivate`),
  and its error callback uses the same throttling `StreamErrorHandler` as
  the capture's, labelled `audio-playback`.
- Files changed: `crates/core_pipeline/src/audio.rs` (the fix, the shared
  helper, the handler label, 5 new tests); `_bmad-output/plan-t9-task-c2.md`
  (this task plan).
- Review: none, no lenses launched (pinned by the invocation).
- Verification: filtered audio tests and the full five-group script pass
  (0 failed); clippy on `core_pipeline` all-targets/all-features has no
  error and no new warning on these lines; `cargo check -p cli_interface
  --no-default-features` passes. Row R7 is covered by the two new
  behaviour tests, both seen failing before the fix and passing after.
- Residual risks: none known. Reopening the player after a device error
  stays a deferred item (task E), as the plan says.
