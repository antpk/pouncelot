---
title: 'T12c task B2: the player reopens its output by itself (Reopener + OutputWatch)'
type: feature
ticket: ''
created: '2026-12-30'
status: built
baseline_revision: '413f516'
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

**Problem:** The sound output is opened once, at program start (`AudioPlaybackStream::start`). When the system takes it away (RDP reconnect, unplugged card), the error callback clears `active` and nothing ever opens it again — all sound stays off until Pouncelot restarts (plan T12c P1/P2/P6).

**Approach:** `AudioPlaybackStream` gains a `stopped` flag and an `OutputWatch` named "sound-output" (task A2, ready, unchanged) whose closure owns a `Reopener` (task B1's `PlaybackShared` + `OpenOutput`, plus `RetryPause`, ready, unchanged). The reopener step watches `active` every `OUTPUT_LOOK` (500 ms): on loss it drops the dead stream with no lock held and tries the opener again with the growing pause (500 ms, 1 s, 2 s, 4 s, 4 s …), installing the first stream that opens; `start()` returns `Ok(())` even when the first open fails so the pipeline goes on to start the captures; `stop()` sets the flag under the `stream` lock, closes as today, then stops the watch (≤ 1 s), and `Drop` calls `stop`.

</intent-contract>

## Implementation Notes

Oneshot route: the invocation prompt pinned the exact design (struct fields, `step` branches, lock order, test list), so no separate Code Map or task list — the plan is the prompt's design plus the anchors below.

- `crates/core_pipeline/src/audio.rs` — change here:
  - `trait RunningStream` (1217), `StreamErrorHandler` (1264, unchanged), `close_stream_and_deactivate` (1318, unchanged), `open_stream_and_activate` (1356, unchanged), `build_playback_stream` (1628).
  - `PlaybackShared` (1765), `OutputRequest` (1780), `OpenOutput` (1786), `AudioPlaybackStream` (1791) with `start` (1850), `stop` (1880), `is_active`; `open_output` (free, 1900ish) — the real opener.
  - Tests to reuse: `FakeStream` (2942, has `on_drop` hook), `playback_with_fake_stream` (3233), `AudioPlaybackStream::with_opener` (`#[cfg(test)]`), `a_fake_opener_starts_the_player_with_its_own_ring` (3337), `a_failing_opener_leaves_the_player_inactive` (3370, changes: start now returns Ok).
- `crates/core_pipeline/src/lib.rs` — remove the `#[allow(dead_code)]` and its comment above `mod output_watch` (53-55); add no new allow.
- `crates/core_pipeline/src/output_watch.rs` — `RetryPause` (`lost`/`failed`/`opened`, waits 500 ms/1 s/2 s/4 s/4 s, `counts_as_new` after 10 s of work) and `OutputWatch::spawn`/`stop` (1 s wait budget) are ready: use them, do not change them.
- Lock order in the reopener is always `stream` then `active`; the error callback takes only `active`; no lock is held across a stream drop.
- `AudioPipeline::start` (2112, `playback.start()?` at 2120) is NOT touched by this task — with `start` now returning `Ok` on a failed first open, the pipeline goes on by itself; changing its error handling belongs to a later task if needed.
- Never touch `AudioCaptureStream` or anything of the capture side; `StreamErrorHandler` stays unchanged; no test sleeps or opens a sound device (fake openers, `FakeStream`, times passed into `step`).

### Files changed

- `crates/core_pipeline/src/audio.rs` — `OUTPUT_LOOK` (500 ms), `playback_request` helper (ring + fresh `StreamErrorHandler`, used by the first open and every reopen), `Reopener` + `step` exactly per the pinned design (lock order `stream` then `active`; dead stream taken out in a statement of its own and dropped with no lock held; stopped checked under the `stream` lock before every try and before installing); `AudioPlaybackStream` gains `watch: Option<OutputWatch>` and `stopped: Arc<AtomicBool>`; `start` keeps both existing guards, does the first open on the calling thread, returns `Ok(())` even when the first open fails (one `warn`), and spawns the "sound-output" watch; `stop` sets the flag under the `stream` lock, closes as today, then stops the watch (≤ 1 s); `impl Drop` calls `stop`. Seven new tests plus the changed `a_failing_opener_leaves_the_player_inactive`.
- `crates/core_pipeline/src/lib.rs` — removed the `#[allow(dead_code)]` and its comment above `mod output_watch`; no new allow added.

### Surprises and decisions

- TDD red run confirmed first: exactly the expected missing `Reopener`/`RetryPause` errors, nothing else.
- Test fix during the green run: the loss step does not call the opener, so in `a_later_successful_try_installs_the_stream_with_the_current_ring` the failing try is the first opener call (second step, wait 1 s) and the successful one the second call; the test now asserts 500 ms → 1 s → 500 ms in that order.
- Removing the module `#[allow(dead_code)]` surfaces one pre-existing warning in `crates/core_pipeline/src/output_watch.rs:377` (`field \`ended\` is never read`, test code in a file this task must not change; `ci-local` runs clippy without `-D warnings`, so it cannot fail CI). Left as is — no new allow, no edit of that file.
- Production change is about 240 lines and tests about 420, more than the prompt's ~120/~180 estimates: the repeated `.lock().unwrap_or_else(|poisoned| poisoned.into_inner())` pattern (4 lines each, the file's convention) and the doc comments account for most of it; every required scenario needed its own synchronization setup. No behaviour beyond the prompt's design was added.
- P4 (ring emptied) needs no change here: `RingBuffer::write` drops the oldest samples on overflow, so a ring filled during the outage keeps only the newest window — no burst, no added delay by construction.

## Verification

**Commands:**
- `mkdir -p target/container && podman run --rm -v pouncelot-cargo-registry:/usr/local/cargo/registry:Z -v pouncelot-cargo-git:/usr/local/cargo/git:Z -v $PWD:/app:Z pouncelot-build-t8 bash -c "cargo test --locked -p core_pipeline --features test-support --lib -- --test-threads=1" > target/container/t12c-b2.log 2>&1 ; grep -E "test result|^error|panicked|FAILED|^warning: (unused|.*never)" target/container/t12c-b2.log | head -30` -- expected: all tests pass, no errors, no new unused/never warnings

## Auto Run Result

Status: built

The sound player now opens its output again by itself: a `Reopener` on the "sound-output" watch thread looks every 500 ms, drops the dead stream with no lock held, retries with the growing pause (500 ms, 1 s, 2 s, 4 s, 4 s …), installs the first stream that opens with the player's current ring, and stops cleanly on `stop`/drop (flag under the `stream` lock, watch stopped in ≤ 1 s, a late stream dropped never installed). `start()` returns `Ok(())` even when the first open fails, so the pipeline goes on to start the captures.

- `crates/core_pipeline/src/audio.rs` — `Reopener`/`step`, `OUTPUT_LOOK`, `playback_request`, `watch`+`stopped` fields, rewritten `start`/`stop`, `impl Drop`; 7 new tests and the changed failing-opener test.
- `crates/core_pipeline/src/lib.rs` — removed `#[allow(dead_code)]` and its comment above `mod output_watch`.

Review: none, no lenses launched (pinned).

Verification performed: the podman `cargo test --locked -p core_pipeline --features test-support --lib -- --test-threads=1` run — **273 passed, 0 failed, 1 ignored** (14.78 s); TDD red run confirmed first (only the expected missing-`Reopener`/`RetryPause` errors). Full staged diff since `413f516` read and judged against the pinned design. Warnings: pre-existing unused `CString` and unused-`mut` backlog, plus one surfaced pre-existing `field \`ended\` is never read` in `output_watch.rs:377` (test code, file must not change; `ci-local` does not fail on warnings).

Residual risks:
- The `field \`ended\` is never read` warning stays until someone may touch `output_watch.rs`'s test code or an allow is added.
- P2's "back on the first try" variant is not a separate test: it is the same loss-and-retry code path as P1/P3, covered by `a_lost_output_is_dropped_and_the_tries_wait_longer_and_longer` (loss) and `a_later_successful_try_installs_the_stream_with_the_current_ring` (success installs).
- Real-device behaviour (cpal on Windows RDP) is untested here by design — no sound device in tests; the owner's Windows check remains the final proof.