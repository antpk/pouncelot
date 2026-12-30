---
title: 'T12c task B3: no old sound on reopen (P4) and quiet retries (P7, P8)'
type: bugfix
ticket: ''
created: '2026-12-30'
status: built
baseline_revision: '69e97bd'
route: oneshot
route_source: pinned
risk: low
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

**Problem:** When the sound output comes back after a loss, (1) sound that
piled up in the ring while there was no output bursts out at once (row P4),
and (2) an output that fails again at once logs its error above `debug` on
every try, and the open step's own lines ("specified device not found",
"output sample format not supported", "started") repeat at `warn`/`error`/
`info` on every failed-and-reopened try (rows P7, P8). Also the test helper
`CountingStep` in `output_watch.rs` warns `field ended is never read`.

**Approach:** Empty the ring in `Reopener::step` just before the opener is
called and again right after the new stream is installed, never holding the
`stream` or `active` lock across the ring lock. Give `StreamErrorHandler` a
`quiet_until: Option<Instant>` and `OutputRequest` a `retry: bool`; the
reopener's request is a retry with a handler quiet until `now + 10 s`, the
first open's is not. With `retry`, the three open-step lines log at `debug!`.
Capture side untouched: its handler keeps `quiet_until: None`.

**Works when:** Rows P4, P7, P8 of
`_bmad-output/plan-t12c-sound-output-reopen.md` hold, proven by tests that
drive `Reopener::step` by hand with made-up times and fake openers.

## Boundaries & Constraints

**Always:**
- No lock (`stream`, `active`, ring) held across a stream drop or the opener.
- The capture's use of `StreamErrorHandler` behaves exactly as before.
- The watcher's "the sound output is back" line stays as it is.

**Never:**
- Touch the capture (input) side or `windowing`.
- `.unwrap()` in production code; `cargo fmt` over whole files.

## I/O & Edge-Case Matrix

| ID | Scenario | Input / State | Expected Output / Behavior |
|----|----------|--------------|----------------------------|
| P4 | Ring filled while there was no output | A try runs | Ring emptied before the opener and after the install; no burst |
| P7 | Reopened output fails again within 10 s | Error callback / open step | Nothing above `debug` is logged |
| P8 | Output worked 10 s or more, then lost | Error callback | Logs its error as usual |

## Tasks & Acceptance

- [x] Tests first (fail before the code): ring empty when the opener runs;
  sound written during the opener gone after the step; a failing try leaves
  the ring lock free; the retry request has `retry == true` and its handler
  quiet just after `now`, not quiet at `now + 10 s`; the first open's request
  has `retry == false` and is never quiet.
- [x] `StreamErrorHandler.quiet_until` + `logs_quietly`; `on_error` logs the
  same text at `debug!` while quiet. Everything else unchanged.
- [x] `OutputRequest.retry`; `playback_request(shared, retry, now)` the one
  helper; `Reopener::step` builds `retry = true`, quiet until `now + 10 s`;
  `start` builds `retry = false`.
- [x] `open_output` / `select_output_device` log the three lines at `debug!`
  only for a retry.
- [x] Ring emptied in `Reopener::step` before the opener and after install.
- [x] `CountingStep.ended` renamed to `_ended` in `output_watch.rs` tests.

## Verification

- `podman run ... pouncelot-build-t8 cargo test --locked -p core_pipeline --features test-support --lib -- --test-threads=1` (log: `target/container/t12c-b3.log`) — all pass.

</intent-contract>

## Implementation Notes

- 2026-12-30: tests written first and seen to fail (E0609 `retry`, E0599
  `logs_quietly`), then the code. All 278 lib tests pass in the
  `pouncelot-build-t8` image (log `target/container/t12c-b3.log`); the five
  new tests ran and passed.
- Files touched: `crates/core_pipeline/src/audio.rs` (`StreamErrorHandler`
  `quiet_until` + `logs_quietly`, `on_error` debug/error split, `OutputRequest`
  `retry`, `RETRY_QUIET` = 10 s, `playback_request(shared, retry, now)`,
  ring cleared in `Reopener::step` before the opener and after install,
  retry-only debug lines in `open_output`/`select_output_device`),
  `crates/core_pipeline/src/output_watch.rs` (`CountingStep.ended` ->
  `_ended`, silences the `never read` warning).
- The capture side is untouched: its handler is built by `StreamErrorHandler::new`
  with `quiet_until: None`, so `logs_quietly` is always false there and
  `on_error` behaves exactly as before.
- The `started` line and the sample-format line are duplicated per log level
  (debug/info and debug/error) rather than factored into a helper, to keep
  the lazy log macros and the existing style; production code came to about
  70 added lines rather than the ~50 asked, mostly those two branches.
- Unsure of: whether `logs_quietly` should compare with `<=` instead of `<`
  at exactly `now + 10 s`; the plan says "worked 10 s or more logs as
  usual", and `<` makes an error at exactly the boundary log normally.
