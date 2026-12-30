---
title: 'T12c task B1: shared playback state and a replaceable opener (no behaviour change)'
type: refactor
ticket: ''
created: '2026-12-30'
status: built
baseline_revision: '2c3b7b1'
route: oneshot
route_source: pinned
risk: medium
review: none
review_source: pinned
lenses_ran: []
review_loop_iteration: 0
followup_review_recommended: false
context: ['_bmad-output/plan-t12c-sound-output-reopen.md']
warnings: []
deferred: []
---

<intent-contract>

## Intent

**Problem:** `AudioPlaybackStream` keeps its stream, active flag and ring as plain
fields and opens its device inside `start()`. A later T12c task must reopen the
output from a thread of its own, which needs the shared state reachable from
outside the struct and the open step replaceable by tests.

**Approach:** Move `stream`, `active` and `ring_buffer` into a private
`PlaybackShared` behind an `Arc`; move device selection, format choice,
`build_playback_stream`, `play()` and the "started" info line into a free
`open_output(output_device_name, &OutputRequest)`; `AudioPlaybackStream` holds
`shared: Arc<PlaybackShared>` and one `open: OpenOutput` closure built by `new`.
No behaviour change; `start`, `stop`, `set_ring_buffer`, `is_active` and every
existing test check stay as they are.

</intent-contract>

## Implementation Notes

Oneshot route: the invocation prompt pinned the exact design (struct fields,
free function, test-first), so no separate Code Map or task list — the plan is
the prompt's design plus the file anchors below.

- `crates/core_pipeline/src/audio.rs`: `trait RunningStream` (1217),
  `StreamErrorHandler` (1264), `open_stream_and_activate` (1356),
  `build_playback_stream` (1628), `AudioPlaybackStream` (1763/1785),
  `select_output_device` (1909, becomes free), `read_test_playback` (2342),
  `FakeStream` (2876), `playback_with_fake_stream` (3167).
- Tests reaching `.stream`/`.active`/`.ring_buffer` of a playback:
  `playback_ring` (2791), `playback_with_fake_stream` (3172),
  `playback_stop_does_not_deadlock...` (3226), the four `play_block_*`
  tests (4800-4900). Capture-side hits stay untouched.
- The "started" info line moves into `open_output` (same text;
  `Option<&str>` formats like `Option<String>` under `{:?}`).
- Never touch `AudioCaptureStream` or the capture side; never open a sound
  device in a test.

## Verification

**Commands:**
- `mkdir -p target/container && podman run --rm -v pouncelot-cargo-registry:/usr/local/cargo/registry:Z -v pouncelot-cargo-git:/usr/local/cargo/git:Z -v $PWD:/app:Z pouncelot-build-t8 bash -c "cargo test --locked -p core_pipeline --features test-support --lib -- --test-threads=1" > target/container/t12c-b1.log 2>&1 ; grep -E "test result|^error|panicked|FAILED" target/container/t12c-b1.log | head -30` -- expected: all tests pass, no errors

## Auto Run Result

Status: built

Summary of implemented change:
- `AudioPlaybackStream` now holds `shared: Arc<PlaybackShared>` (stream,
  active, ring) and one `open: OpenOutput` closure; no behaviour change.
- The open step (device selection, format choice, `build_playback_stream`,
  `play()`, "started" info line) moved into free `open_output`;
  `select_output_device` is free too.
- `#[cfg(test)] with_opener` plus two new tests (fake opener starts the
  player with its own ring; failing opener leaves it inactive) written
  first and seen to fail (E0425/E0599), then pass.
- Existing tests adjusted only for the `.shared` field path.

Files changed:
- `crates/core_pipeline/src/audio.rs` -- the refactor and the two new tests
  (233 insertions, 98 deletions).
- `_bmad-output/plan-t12c-task-b1.md` -- this plan.

Review: none, no lenses launched (pinned).

Verification performed:
- TDD red: first podman run failed with `error[E0425]: cannot find type
  OutputRequest` and `error[E0599]: no associated function ... with_opener`
  (4 errors), as expected before implementation.
- Green: `cargo test --locked -p core_pipeline --features test-support
  --lib -- --test-threads=1` in `pouncelot-build-t8`: `test result: ok.
  266 passed; 0 failed; 1 ignored`. Log: `target/container/t12c-b1.log`.
- The 4 build warnings are pre-existing backlog (lib.rs unused CString
  import, frame_converter.rs x2, audio.rs `add_test_capture` unused mut);
  none introduced by this change.
- No `.unwrap()` added outside tests; `cargo fmt` not run; no sound device
  opened in any test; capture side untouched.

Residual risks:
- The "started" info line now logs inside the open step (before the stream
  is installed) instead of after `open_stream_and_activate` returns — the
  invocation pinned this placement; text unchanged, ordering shift is
  sub-millisecond and only visible in logs.
- `make check-windows` / `make check-macos` not run here (computer shared
  with another thread); the change is platform-neutral Rust, but the plan's
  wider verification list belongs to the whole of T12c task B.