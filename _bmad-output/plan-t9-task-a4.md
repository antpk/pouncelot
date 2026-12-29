---
title: "T9 task A4: sound retries in the capture loop"
type: task-plan
plan: _bmad-output/plan-t9-sound-player.md
task: A4
created: 2026-12-28
status: built
baseline_revision: da484ba
route: oneshot
review: none
---

# Task A4 — sound retries in the capture loop (matrix rows N8–N12)

## Scope

Files (the only ones this task may touch):

- `crates/cli_interface/src/feeds/capture_loop.rs` — `SOUND_RETRY_WAITS`, `SoundRetry`
  + `SoundRestart`, `PendingSound`, the retry step in the inner loop, and the
  `switch_audio` rework (first try, debug log, "not found" result).
- `crates/cli_interface/src/startup/capture_start.rs` — passes the production
  `SoundRetry`.
- `crates/cli_interface/src/tests/test_support.rs` — `TestLoop` default restart
  (`restart_test_capture`) and `start_with_sound_retry`.
- `crates/cli_interface/src/tests/loop_tests.rs` — the N8–N11 tests and the
  `PendingSound` unit tests.
- `crates/core_pipeline/src/audio.rs` — `restart_test_capture` (feature
  `test-support`).

Design decisions:

- The pipeline stays a library: `switch_audio` reports "sound not found"; the
  capture loop owns the retry schedule beside `problem_clear_at`.
- `PendingSound { done, due }` with plain functions taking `now` — it never
  reads the clock (same pattern as `ReturnHistory`).
- A due try runs only when no command waits (`feed_switch_rx.is_empty()`), the
  same rule as the idle loop's return tries. The loop never sleeps for a try.
- The state is a local of the run: every way out of the inner loop (shutdown
  return, lost card `continue 'run`, Recreate, Idle) drops it, so pending tries
  end by themselves. A rejected switch and a `Retarget` leave it as it is.
- `restart_capture` returns `Ok` for a running capture, so a try never disturbs
  a sound that plays.
- Without the `audio` feature nothing of this exists.

## Steps

1. Write the failing tests first (N8, N9, N10, N10b, N11, network-never, and
   the `PendingSound` unit tests) with a recording fake restart and
   `Duration::ZERO` waits.
2. `audio.rs`: `restart_test_capture` — `restart_capture_inner` with a search
   that always fails, `UsbSound::NoSoundCardYet`, no detection.
3. `capture_loop.rs`: `SOUND_RETRY_WAITS`, `SoundRetry`/`SoundRestart` +
   production constructor, `PendingSound`, the inner-loop try step, the
   `switch_audio` rework, the new `spawn_capture_thread` parameter.
4. `test_support.rs`: default restart via `restart_test_capture`,
   `start_with_sound_retry`.
5. `capture_start.rs`: pass `SoundRetry::production()`.

## Verification

- Filtered test runs while iterating, the full suite before committing (via the
  container helper).
- `cargo clippy --locked -p cli_interface -p core_pipeline --all-targets
  --all-features` — no error, no new warning in the changed lines.
- `cargo check --locked -p cli_interface --no-default-features` passes.

## Implementation Notes

Done 2026-12-28. All five files as scoped; 656 insertions, 8 deletions.

### What went in

- `capture_loop.rs`: `SOUND_RETRY_WAITS` (500 ms, 1 s, 2 s, 4 s — the wait
  BEFORE each further try, `#[cfg(feature = "audio")]`), `SoundRestart` (the
  boxed restart), `SoundRetry { waits, restart }` + `SoundRetry::production`,
  `PendingSound { done, due }` with `start`/`is_due`/`failed` taking `now`
  (never reads the clock), `first_sound_try` helper, the reworked
  `switch_audio` (first try via `restart`, debug line on a miss, returns
  whether the sound was not found; network sources return `Ok` before any
  restart), the new `spawn_capture_thread` parameter `sound_retry` (between
  `card_return` and `audio_pipeline`), and the due-try step in the inner loop
  beside the `problem_clear_at` check.
- The due-try gate: a try is due AND `feed_switch_rx.is_empty()` (the same
  rule as the idle loop's return tries). The pipeline lock is taken for the
  restart call and released again before the picture; the loop never sleeps
  for a try and there is no `continue` after one. A poisoned pipeline counts
  as a failed try so the schedule keeps moving. After the last wait: ONE
  `warn!("No sound from '{}': {}")` and no further tries.
- `switch_capture_for_feed` gained `sound_retry` + `pending_sound` params:
  the Ok arm replaces the state via `first_sound_try` (a new source always
  replaces the old state, also with `None`); the Err arm (rejected switch)
  leaves it as it is. `Retarget` leaves it as it is too.
- `audio.rs`: `#[cfg(feature = "test-support")] restart_test_capture` —
  `restart_capture_inner` with a search that always fails, `UsbSound::
  NoSoundCardYet`, no detection.
- `test_support.rs`: `test_sound_retry` (production waits, `restart_test_capture`)
  is the `TestLoop` default; `start_with_sound_retry` starts the loop with a
  caller's setup. No loop test can reach a sound card any more.
- `capture_start.rs`: passes `SoundRetry::production()`.

### Every way out of the inner loop ends the pending tries

`pending_sound` is a local of one run (declared in the `'run: loop` body,
before `let lost = loop`), so scope does the work:

- **Shutdown** (`break false`, then `if !lost { … return; }`): the thread
  returns; the run body scope ends; the state is dropped.
- **Card lost** (`break true` from `EndOfStream` or more than ten failed
  reads): the lost path ends with `continue 'run`; the run body scope ends;
  the state is dropped. The next run re-declares it `None` and gives the
  returned card a new chain (tested, N11).
- **Recreate / Idle command** (`continue 'run` from the command batch): same
  — the state is dropped and the next run starts fresh.
- **Rejected switch**: the Err arm never touches the state; the old source
  goes on with its pending tries (tested, N10b).
- **`Retarget`**: sets the feed only; the state is left as it is.

### The lock

The pipeline lock is taken in exactly two places per iteration path: the
due-try step (lock → restart → unlock, all inside the step; the guard is
dropped before the result arms run and before the picture) and `switch_audio`
(it locks itself). `switch_audio`/`restart` is never called while the pipeline
is already locked: `first_sound_try` runs at run start and inside
`switch_capture_for_feed`, neither of which holds the lock. The production
`restart_capture` and `restart_test_capture` work on `&mut AudioPipeline` and
never re-lock.

### Verification

- `cargo test -p cli_interface --bin pouncelot -- --test-threads=1`: 190
  passed, 0 failed (includes the 7 new loop tests and the 4 `PendingSound`/
  `SoundRetry` unit tests; the three `add_test_capture` tests still pass).
- `cargo test -p core_pipeline --features test-support --lib -- --test-threads=1`:
  132 passed, 0 failed.
- `cargo check -p cli_interface --bin pouncelot --no-default-features`: clean
  (the `SOUND_RETRY_WAITS` gate was added after the first no-audio run
  warned).
- `cargo check --all`: clean.
- `cargo clippy -p cli_interface -p core_pipeline --all-targets
  --all-features`: no new warning on a changed line. The two
  `too_many_arguments` warnings on `switch_capture_for_feed` (now 10) and
  `spawn_capture_thread` (now 14) pre-date the task — both functions were
  already over the threshold of 7.
- `make check-windows`: links the whole workspace for Windows, 0 errors.
  (`check-macos` covers crates this task does not touch.)

### Notes

- `test_switch_to_claimed_feed_keeps_old_feed` keeps `SoundRetry::production()`
  because it calls `switch_capture_for_feed` directly, not
  `spawn_capture_thread`, and the switch is rejected before audio runs — the
  restart is never reached. Every test that runs the loop goes through
  `TestLoop` and its `restart_test_capture`.
- N11 drives the loss with `Video::Ended` (the stream's end ends the run at
  once) and 300 ms waits: the pending retry is still in flight when the card
  is lost, the new chain's first try fails and its retry succeeds (wait
  `succeed_from = 3`).
- The recording fake in the tests records `(name, path)` per call and fails
  until call `succeed_from` (1-based); "no more calls while more pictures
  arrive" reads the count, waits for more pictures through the scripted card,
  and compares — never a sleep.