---
title: 'T5d: review of T3, T4 and T5c, Shift+Tab and the frame-rate limit'
type: bugfix
ticket: ''
created: '2026-12-27'
status: in-progress
baseline_revision: 'f3f6174'
route: full
route_source: pinned
risk: medium
review: thorough
review_source: pinned
lenses_ran: []
review_loop_iteration: 0
context:
  - _bmad-output/initiative-tidy-sound-platforms/initiative-tidy-sound-platforms.md
  - AGENTS.md
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Problem:** T3, T4 and T5c were reviewed with self-written briefs, so real faults may be left (4.13). With the default keys Shift+Tab goes to the next source (4.14). One slow frame switches the frame-rate limit off for good (4.15).

**Approach:** Review the three parts with BMad's lenses (`review-t3-t4-t5c.md`), fix the small real bugs, then fix 4.14 and 4.15. For every bug first a test that fails, then the fix, each bug in a commit of its own. Proof: those tests pass, and Shift+Tab gives `CyclePrev`.

## Boundaries & Constraints

**Always:** INV-1 (no CH9329 configuration), INV-2, INV-3 (moves and behaviour changes never share a commit). Every key and button press gets its release, at the source it was sent to. The capture loop gets no extra sleep, disk access or allocation, and a source that is on time keeps its rate.

**Never:** Item 6.5. Fixes over about 200 lines or that change what the user sees, without the planning thread. `cargo fmt` over whole files.

## I/O & Edge-Case Matrix

| ID | Scenario | Input / State | Expected Output / Behavior | Error Handling |
|----|----------|--------------|---------------------------|----------------|
| K1 | Default keys | Shift+Tab | `CyclePrev` | - |
| K2 | Default keys | Tab, Ctrl+Tab, Alt+Tab | `CycleNext`, as before: a plain key still works with a modifier the other binding does not use | - |
| K3 | Swapped keys (next Shift+Tab, previous Tab) | Shift+Tab / Tab | `CycleNext` / `CyclePrev` | - |
| K4 | Both bindings have a modifier and both are held | Shift+Tab, Ctrl+Tab bound; Ctrl+Shift+Tab | `CycleNext`, as before | - |
| P1 | Fast source | Every frame takes 5 ms, limit 60 | One frame per interval (60 to 62 per second) | - |
| P2 | One slow frame of 40 ms, then fast ones | | The next waits are shorter or gone, then P1 again | - |
| P3 | Source on time | A frame every interval, up to 1 ms early or late | Never a wait | - |
| P4 | A very long frame (2 s) | | At most 250 ms are made up, then P1 again | - |
| P5 | The sleep lasts longer than asked | 0.2 ms too long each time | The average rate is still the limit | - |
| P6 | Source slightly faster than the limit, with a queue of 8 that must be read in full | 60.02 per second, limit 60; also after one early picture and after a hiccup of 100 ms | The queue never overflows and becomes empty again | - |

</frozen-after-approval>

## Code Map

- `windowing/src/input.rs` -- `process_key` (cycling part), `ParsedKey`, `Modifier::matches`; tests `test_cycle_next_tab`, `test_cycle_prev_shift_tab`. A new `InputManager` per press: the debouncer drops a second key within 50 ms.
- `windowing/tests/integration_input.rs` -- `shift_tab_triggers_cycle_prev` only checks that some event comes; `custom_cycling_keys_work` has the same weak `if let` pattern.
- `cli_interface/src/capture_loop.rs` -- `Current.frame_accumulator` and its resets (`new`, `session_opened`, `session_gone`, `NoFrameYet`, `Err`); `frame_interval`, `max_accumulator`; the pacing block at the end of the loop. `idle_sleep_after_no_frame` shows where a small pure function goes.
- `cli_interface/src/loop_tests.rs` -- place for the pacing tests.

## Tasks & Acceptance

**Execution:**
- [x] K `windowing/src/input.rs`, `windowing/tests/integration_input.rs` -- tests for K1 to K4, then the fix; `shift_tab_triggers_cycle_prev` asserts `Some(CyclePrev)`, `test_cycle_prev_shift_tab` gets a name that says what it checks (about 60 lines)
- [x] P1 `cli_interface/src/capture_loop.rs` -- pure move: the calculation becomes a function that takes times as values and is called by the loop; behaviour unchanged, in its own commit (about 40 lines)
- [x] P2 same file and `loop_tests.rs` -- tests for P1 to P5 without real waiting, the slow-frame one failing first, then the fix (about 120 lines)
- [x] P3 `capture_loop.rs`, `loop_tests.rs`, `sample_config.yaml`, `config_start.rs`, `docs/configuration.md` -- the limit is the higher of `pipeline.fps` and the own rate of the source on screen (GameStream `fps`; a card's `target_fps` if set) (about 100 lines)
- [x] P4 `pouncelot-config/src/lib.rs` (`with_defaults`), tests in `source_editor.rs` and `welcome.rs` -- new sources are saved without a `target_fps` (about 25 lines)

Found by the review (numbers as in `review-t3-t4-t5c.md`), each with a failing test first and in its own commit:
- [x] F1 `windowing/src/window.rs`, `window_tests.rs` -- a `Switch` that the full capture queue refuses is kept and sent on a later tick, like `ApplySources`. `pending_capture_apply` then holds either command: a newer switch replaces a waiting one, and a new source list drops a waiting switch (its number belongs to the old list). `RetrySource` stays as it is (about 90 lines)
- [ ] F2 `windowing/src/forward_flow.rs`, `window.rs`, `window_tests.rs` -- a delivered `ReleaseAll` also settles `pending_release_all` and `pending_key_release`: in `retry_pending_kvm_must_deliver`, `flush_pending_key_releases`, `toggle_to_passive` and on focus loss (about 80 lines)
- [x] F3 `windowing/src/window.rs`, `window_tests.rs` -- `apply_sources` refreshes the control status like `change_feed_state` (about 30 lines)
- [x] F4 `windowing/src/window.rs`, `window_tests.rs` -- starting or restarting the frame-rate count also empties `drop_counter` (about 50 lines)
- [x] F5 `windowing/src/window.rs`, `window_tests.rs` -- a mouse move redraws for the dot only when `cursor_dot::should_show` says it is drawn (about 40 lines)
- [x] F6 `core_pipeline/src/lib.rs` -- `FfmpegProvider::next_frame` reads on when the decoder asks for more data (`EAGAIN`) (about 40 lines)
- [ ] F7 `windowing/src/window_tests.rs`, `frame_rate_tests.rs` -- the missing tests of row F7; each must fail when the line it protects is removed (about 150 lines)

**Acceptance Criteria:**
- WHEN the capture queue is full, the system shall still end on the source that was chosen last, for picture and input
- WHEN the more exact cycling binding matches the held modifiers, the system shall use it before a plain one
- WHEN a slow frame has been made up for, the system shall hold the frame-rate limit again

## Implementation Notes

## Plan Change Log

- 2026-12-27: P3 added. The owner decided that a source's own rate wins when it is higher (item 4.15).
- 2026-12-27: P4 added. The owner decided that new cards are saved without a rate.
- 2026-12-27: F5 does not use `cursor_dot::should_show`: while controlling, the dot is drawn over a visible system pointer too, and that stays. Drawing and mouse moves share `dot_is_shown` instead.

## Review Triage Log

## Design Notes

**Keys.** Bindings with a modifier are tried first (next, then previous), then the plain ones (next, then previous). A plain key keeps working with any modifier held, as long as no more exact binding wants that press: a user may hold Shift or Ctrl by habit, and strict matching would take that away.

**Pacing.** Resetting the total after a slow frame would bring the limit back but leave a lasting delay: at the same rate as the source, pictures that queued up during the hiccup are never worked off. So the loop keeps a due time instead of a total:

```rust
/// Returns how long to wait now and when the next frame is due.
fn pace(due: Option<Instant>, now: Instant, interval: Duration) -> (Duration, Instant)
```

- `None` (start, new session, no picture, error): no wait, next due `now + interval`.
- Otherwise the next due time is always `due + interval`, but at most `MAX_LATENESS` (250 ms) behind. That is longer than the longest queue (8 pictures of GameStream at 60 per second). An overlong sleep is thereby made up.
- Early: wait until `due`, unless that is less than 2 ms; a skipped wait stays in the due time. With 1 ms, a source that is on time to within 1 ms would still have waited a few times after the start.
- The interval is 2% shorter than `1 / fps`: two clocks never agree exactly, and without the margin a source at 60.02 per second would slowly fill the queue. The waits fade out instead.
- Only GameStream has a queue that must be read in full (8 encoded pictures, `gamestream_client/src/session.rs`). Capture cards drop all but the newest picture (`v4l2_capture.rs`, `dqbuf`), and so do VNC, RDP and SPICE.

## Verification

**Commands** (output to a file, read the result lines):
- `make native-test` -- expected: all tests pass
- `make native-check` -- expected: no new warnings
