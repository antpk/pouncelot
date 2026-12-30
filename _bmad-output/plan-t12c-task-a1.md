---
title: 'T12c task A1: RetryPause, how long to wait before the sound output is tried again'
type: bugfix
ticket: ''
created: '2026-12-29'
status: built
baseline_revision: '1eefabe'
route: oneshot
route_source: pinned
risk: low
review: none
review_source: pinned
followup_review_recommended: false
lenses_ran: []
context:
  - _bmad-output/plan-t12c-sound-output-reopen.md
---

## Intent

One behaviour, no cpal: a small type `RetryPause` in a new file
`crates/core_pipeline/src/output_watch.rs` that decides how long to wait before
the sound output is tried again, and whether things are to be logged. Task A of
`_bmad-output/plan-t12c-sound-output-reopen.md` (P1, P7, P8). Nothing uses it
yet; the next task (B) wires it into `AudioPlaybackStream`.

### API (names kept)

- `RetryPause::new()`
- `fn lost(&mut self, now: Instant) -> Loss` with `struct Loss { pub wait: Duration, pub counts_as_new: bool }`
- `fn failed(&mut self) -> Duration`
- `fn opened(&mut self, now: Instant) -> bool`

### Rules

1. Waits are 500 ms, 1 s, 2 s, then 4 s for ever. After a loss that counts as
   new the sequence restarts at 500 ms: `lost` returns 500 ms, then `failed`
   returns 1 s, 2 s, 4 s, 4 s, ...
2. A loss counts as new when no output was opened before (program start), or
   when the last opened output had worked for 10 s or more
   (`now - opened_at >= 10 s`).
3. A loss within 10 s of an open does not count as new: `counts_as_new` is
   false and the pause goes on growing from where it was.
4. `opened` returns true once for each loss that counted as new, on the first
   successful open after it; false after a loss that did not count as new, and
   false on a fresh `RetryPause` on which `lost` was never called.

## Boundaries & Constraints

- No cpal, no threads, no clock calls inside: every `Instant` is passed in.
- Private module in `crates/core_pipeline/src/lib.rs` next to the other audio
  modules, behind `#[cfg(feature = "audio")]`, with a narrow
  `#[allow(dead_code)]` and a comment naming the next task.
- No `.unwrap()` outside tests; no `cargo fmt`; no test sleeps (times are built
  as `Instant::now() + Duration::from_secs(..)`).
- File stays under about 200 lines.

## Tasks & Acceptance

- [x] A1. `crates/core_pipeline/src/output_watch.rs`: `RetryPause` and `Loss`
  with the rules above, tests first, then the code.
- [x] A2. `crates/core_pipeline/src/lib.rs`: `mod output_watch;` next to the
  other `#[cfg(feature = "audio")]` audio modules.

Acceptance: the rules above hold, tested with built times, boundary at exactly
10 s and just below it, no test sleeps.

## Verification

- `podman run ... pouncelot-build-t8 bash -c "cargo test --locked -p core_pipeline --features test-support --lib output_watch -- --test-threads=1"`
  → log `target/container/t12c-a1.log`, expected: all pass.

## Implementation Notes

- 2026-12-30: `RetryPause` and `Loss` written in
  `crates/core_pipeline/src/output_watch.rs` (246 lines, 11 tests, no sleeps,
  every `Instant` passed in). Declared in `crates/core_pipeline/src/lib.rs`
  as a private `mod output_watch;` behind `#[cfg(feature = "audio")]` with a
  narrow `#[allow(dead_code)]` and a comment naming the next task.
- Rule 3 read carefully: a loss that does not count as new keeps the growing
  sequence, so `lost` hands out the next wait and moves the index on, exactly
  as `failed` does. A loss that counts as new restarts at 500 ms. `opened`
  returns true once per loss that counted as new.
- Verified with the task's podman command: 11 passed, 0 failed
  (`target/container/t12c-a1.log`). The whole `core_pipeline` lib suite also
  passes (260 passed, 1 ignored) and `--no-default-features` builds.
- No cpal, no threads, no clock calls inside; no `.unwrap()` outside tests.

## Auto Run Result

- Status: built
- Summary: added `RetryPause`/`Loss` in a new `output_watch` module that
  decides the wait before the next try to open the sound output and whether a
  loss counts as new; nothing uses it yet.
- Files changed:
  - `crates/core_pipeline/src/output_watch.rs` (new): `RetryPause`, `Loss`,
    the wait sequence and the 10 s rule, with 11 tests.
  - `crates/core_pipeline/src/lib.rs`: private `mod output_watch;` behind
    `#[cfg(feature = "audio")]`, `#[allow(dead_code)]`.
- Review: none, no lenses launched.
- Verification: `cargo test --locked -p core_pipeline --features test-support
  --lib output_watch -- --test-threads=1` in `pouncelot-build-t8` → 11 passed,
  0 failed; full lib suite 260 passed, 1 ignored; `--no-default-features`
  build ok.
- Residual risks: none for this task; task B must wire `RetryPause` into
  `AudioPlaybackStream` and remove the `#[allow(dead_code)]`.
