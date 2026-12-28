---
title: 'T5e: a lost capture card no longer ends the capture thread'
type: bugfix
ticket: ''
created: '2026-12-27'
status: built
baseline_revision: 'd818f9a2894559ceca3f387a4bb314d57337b1f8'
route: full
route_source: auto
risk: medium
review: thorough
review_source: pinned
lenses_ran: [blind-hunter, edge-case-hunter, verification-gap]
review_loop_iteration: 0
context:
  - _bmad-output/initiative-tidy-sound-platforms/initiative-tidy-sound-platforms.md
  - AGENTS.md
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Problem:** Item 4.16. Eleven read errors in a row, about a second after a capture card is unplugged, end the capture thread. The last picture stays as if live, nothing explains it, and no source can be chosen until a restart.

**Approach:** The loop closes the lost card and goes to the idle state it already has for a failed start: message shown, sound off, waiting for a choice. The window dims the old picture until a new one comes.

**Decided by the owner (2026-12-27):**
- The last picture stays, dimmed as when a network source drops, until a new picture comes.
- Choosing the card again also restarts its sound, but only from the card's own sound device: when that is not found it stays silent and never falls back to the default input (a microphone).
- Text: "NAME is not connected — plug it in, then choose it again" when the device path is gone, also at start-up and when chosen again; "NAME stopped working — check its cable, then choose it again" when a running card is lost but its path is still there. Other open errors keep "Can't open NAME: …".

**Success signal:** a scripted card that breaks shows the message, frees its lock, and both another source and the same card can be chosen afterwards.

## Boundaries & Constraints

**Always:** INV-1 (no CH9329 configuration). A few errors followed by a picture recover as today. The capture (its fd) closes before its claim is freed. No work, log line or redraw repeats while a card is lost. Text at least 15 points times the UI scale.

**Never:** Reopening by itself when the card comes back (a question for the owner). Ending control when the source is lost (item 6.5, T12). Any other change to the sound player (step 5). Real cards or windows in tests.

## I/O & Edge-Case Matrix

| ID | Scenario | Input / State | Expected Output / Behavior |
|----|----------|--------------|---------------------------|
| A | Card lost | 11 errors in a row | Thread lives; message once; status, app menu and sound cleared; picture marked as stopped; lock free |
| B | Recovers | 10 errors, then a picture | As today, no message |
| C | Not in a row | 10 errors, "no picture yet", 10 errors, a picture | No message, card not reopened |
| D | Another source chosen while lost | Switch to a network source | It opens; the message goes |
| E | Lost card chosen again, back | Switch to the same index | It opens and gives pictures; the message goes |
| F | Lost card chosen again, still away | Same, the open fails | Message again; thread idle; a later choice works |
| G | Card's stream ends (FFmpeg reader) | End of stream, no network session | As A |
| H | Network source fails 11 times | Errors in a live session | As when its session ends: the driver decides, then the usual retries |
| I | Lost while a brief "in use" line shows | A rejected switch less than 3 s before | The lost message stays |
| K | Card missing at start-up | Its path does not exist | "NAME is not connected …", thread idle |
| L | Sound of the card | Lost, then chosen again | Stream closed when lost; restarted from the named device only, else silent |
| J | Monitor says "DEVICE DISCONNECTED" too | Both texts set | Only the capture message in the middle |

</frozen-after-approval>

## Code Map

- `cli_interface/src/capture_loop.rs`
  - `spawn_capture_thread`: the idle state at the top of `'run` takes any in-range switch, also to the same index, or an apply. A failed start already uses it: `publish_capture_problem(Some)`, `publish_no_source`, `need_start = true`, `continue 'run`. Reuse exactly this for a lost card; `problem_clear_at` lives inside `'run`, so row I follows.
  - Error arm `current.errors > 10`; arms `EndOfStream if live` and `EndOfStream`; `NoFrameYet` (does not touch `errors`).
  - `create_capture_for_feed` clears the problem first, takes the claim, then `new_v4l2_with_config`, then `new_auto`.
  - `Shared`, `ClaimedCapture` (drop order), `publish_no_source`, `Sent`/`record` (tests).
- `cli_interface/src/test_support.rs` -- `with_shared`, `TestLoop::start_with`; `cli_interface/src/capture_start.rs` -- the real call.
- `cli_interface/src/loop_tests.rs` -- `Video::Broken(n)`, `fake_for` returns `None` for a card.
- `windowing/src/window.rs` -- `WindowCommand`, `handle_window_command`, `handle_frame`. `switch_feed` already forwards the choice of the active source: no change.
- `windowing/src/overlay.rs` -- `set_capture_problem`, `render_not_live_dim`, `render_error_overlay` (monitor's text, drawn for 5 s, under the capture message), `render_capture_problem` (no wrapping).
- `core_pipeline/src/audio.rs` -- `AudioCaptureStream::{start,stop}` and its error callback; `AudioPipeline`. cpal 0.17.3 (ALSA) calls the error callback in a tight loop after an unplug; `stop()` returns early once the callback has set `active` to false, so the stream is never closed.

## Tasks & Acceptance

**Execution:** one Qwen job each, checked before the next.
- [x] 1. `capture_loop.rs`, `test_support.rs`, `capture_start.rs` -- take the two open calls into `open_card(path, target, controls)`, passed in like `driver_for` (`Shared.open_card`). No behaviour change; makes a scripted card possible.
- [x] 2. `loop_tests.rs` -- scripted card, tests for A to I and K, seen failing. The eleventh-error test becomes H; A gets its own.
- [x] 3. `capture_loop.rs` -- `end_session` out of the live `EndOfStream` arm, also used for H; the lost path for A and G; `errors = 0` on `NoFrameYet`; `publish_no_source` also sends `PictureStopped`; the text for a card that is not there.
- [x] 4. `window.rs`, `overlay.rs` -- `WindowCommand::PictureStopped`: dim until the next picture, one redraw, no fade; never darker than one dim together with the network dim. Row J. The message wraps at 85 % of the window. Tests, and a picture in `overlay_gpu_render.rs` (`lost-card.png`).
- [x] 5. `audio.rs`, `capture_loop.rs` -- the error callback logs the first error only and waits 100 ms on every further one that is not an underrun; `stop()` closes the stream also after an error; new `AudioPipeline::{stop_capture, restart_capture}(name)`. The lost path calls the first; opening a card whose stream was stopped calls the second before `switch_audio`. `restart_capture` needs a named input device and fails instead of taking the default one (`select_input_device` falls back today; leave the normal start as it is). Tests without a sound device: `stop()` after an error, and a restart with an unknown or missing device name stays silent. Two jobs: callback and `stop()` first, then the two functions.
- [x] 6. Docs: tick 4.16, add the real-card list to step 1 (T14), leftovers to `deferred-work.md`.

**Acceptance Criteria:**
- WHEN a card is lost, the system shall name it and say what to do, in one message.
- WHILE a card is lost, the system shall not log, redraw or poll the card.
- WHEN a new picture arrives, the system shall stop dimming.

## Implementation Notes

- Tasks 1 to 4 were built by Qwen from plain briefs, task 5 by Qwen with `bmad-build-auto` (see `plan-t5e-task-5-stop-dead-stream.md` and `plan-t5e-task-5-restart-capture.md`). The calls from the capture loop to the sound were added by hand.
- Dropping a cpal stream joins its worker thread, and `stop()` held the lock that the error callback of that thread takes: closing the sound of an unplugged card could hang. `stop()` now holds no lock while it closes the stream.
- The normal search for a sound device accepts parts of names. The restart does not use it: only the exact ALSA name, a card number translated to its name, or the exact description counts. A device that the settings name only in part therefore stays silent after the card was lost, with a line in the log.
- `restart_capture` is called from `switch_audio`, so every way to open a card goes through it. It also replaces a stream that died before the card counted as lost.
- Row L is tested without a sound device, up to the search: the functions in `core_pipeline`, the capture loop's calls in `loop_tests.rs` (feature `test-support` of `core_pipeline`, only for tests). That sound really comes back needs a real card (1.5).
- Review fixes (V1, A11, A14a): built by Qwen with `bmad-build-auto`, see `plan-t5e-task-7-review-fixes.md`.
- `deferred-work.md` is the existing one in `initiative-kvm-extension/`.

## Plan Change Log

## Review Triage Log

Reviewed: `d818f9a..b7cfdad` without the plan files. Lenses: adversarial (`blind-hunter`) by Helium; edge cases and verification gaps by Helium and by Qwen (medium), each without the other's findings. `intent-alignment` left out, as the brief asked for three lenses.

| # | Finding | Verdict | Route | Evidence |
|---|---------|---------|-------|----------|
| E1, A2 | A source with a driver that is not `live` and fails 11 times counts as a lost card | false | reject | Without a live session a network source runs `IdleProvider`, which only answers "no picture yet": never an error, never an end. |
| E2, A1 | `EndOfStream` of a network source skips `end_session` | false | reject | The arm `EndOfStream if current.source.live` stands before it and calls `end_session`. |
| Q2 | "check its cable" for a source without a path | false | reject | As E2; and a card without a path never opens. Only the developer's mock source ends this way. |
| E3, Q3 | A poisoned sound lock skips `stop_capture` | low | reject | Needs a panic, which ends the app in release builds. |
| E4, A7 | After a failed restart the stopped capture is active, with an old buffer | false | reject | The buffer holds 40 ms and the player empties it long before the eleventh error; what is active then is silent. |
| E5, A6 | `3,0`, `plughw:DEV=0,CARD=3`, `plughw:3,0,1` never match | low | reject | Rare or not valid ALSA names; the result is silence and a log line, never another device. |
| E6 | An error during `play()` is overwritten by `active = true` | low | reject | A very small window, there before; the stream is still closed when the card is lost. |
| E7, A10, Q6 | Wrap width zero or negative | low | reject | Only below about 46 points of window width. |
| V1, QV1 | No test sees the loop's `stop_capture` and `restart_capture` calls | medium | patch | Both can be deleted with all tests green. |
| A3 | `exists()` is false for a permission error | false | reject | It needs rights on the folders only, and those of `/dev` are open to all; a card without read rights keeps "Can't open". |
| A4 | `open_card` tries `new_auto` although the path is gone | low | reject | Moved unchanged; the first error is in the log. |
| A5 | Closing and opening under the pipeline lock | false | reject | Only the capture thread and the shutdown, after joining it, take this lock. |
| A8 | The 100 ms wait delays closing | false | reject | At most one wait, on the capture thread, with no picture to hold up. |
| A9 | The successful restart is not tested | low | reject | A `cpal::Device` cannot be made without a sound device; it is on the real-card list (1.5). The name forms: see E5. |
| A11 | Second dim over the stopped picture while the monitor reports the disconnect | low | patch | Real at every unplug: about 2 s later the picture gets darker for 5 s, then lighter. The owner asked for the dim of a dropped network source. |
| A12 | An empty frame ends the dim; the command is not tested | false | reject | Frames come only from a picture that was read. The `match` over the command is exhaustive. |
| A13 | GPU test checks one pixel | low | reject | "One dim only" is tested on the shapes. |
| A14a | Row F does not check that the lock is free after the failed open | low | patch | One line. |
| A14b | Row I sleeps 3.5 s; text helpers tested on Linux only | low | reject | The brief line lives 3 s by design; capture cards are Linux only. |
| Q1 | The path can change between the failed open and the check | low | reject | Only the wording; the next choice says it right. |
| Q4 | Warning at every choice of a card with sound off | false | reject | `restart_capture` returns `Ok` for a name it does not know; the older "Failed to switch audio" line was there before. |
| Q5 | A capture that fails at start-up is never tried again | medium | defer | There before this change; a card plugged in after the start has no sound until a restart. |
| Q7 | Loop tests open real devices on other systems | false | reject | `start_with` used the real calls before too, and no test there has a card. |
| Q8 | "lock held" recorded because the path is gone | false | reject | `try_claim` locks a file of its own folder, named after the path; the row A test takes the claim with the path gone. |
| QV2 | `find_strict_input_device` is not tested | low | reject | Needs a sound host; it is a loop over the tested match without a fallback. On the real-card list. |
| QV3 | The command's arm in the window is not tested | false | reject | See A12. |

## Design Notes

- **Idle state instead of an idle picture.** Both look the same to the user. With an idle picture a failed switch would be "rejected" back to the dead card; the idle state stays on the source that was chosen and shows its reason. It also drops the capture, claim and driver together.
- **"No picture yet" resets the count.** It means that the card answered a wait without an error. An unplugged card never does so: its reads fail at once. Without the reset, eleven single errors spread over a night without a signal would count as a lost card.
- **Dim until the next picture**, not until the message goes: choosing the card again clears the message first, and a card without a signal gives no new picture, so the old one would look live again.

- **The two disconnect texts.** `DeviceMonitor` polls every 2 s, so its "DEVICE DISCONNECTED" (5 s, dim and red border) comes up to 2 s after ours. Only its text is held back (row J).
- **Order of the clean-up:** `publish_*` first, then `continue 'run` drops `current`; capture before claim, by `ClaimedCapture`'s field order.
- **Checked, no change needed:** a panic ends the whole app in release builds (`panic = "abort"`); a failing start already goes idle with its reason; a failing switch keeps the running source. A CH9329 bridge belongs to the window, so releases still reach the computer while the card is lost; for a network source the next connection releases held keys first. T12 (6.5) can hook onto the same lost path.

## Answer for the owner: could the card come back by itself?

Yes, about 20 to 60 lines plus tests in 2 or 3 files. The window already hears from `DeviceMonitor` within 2 s that a card is back; if that card is the active and lost one, it would choose it again. What could go wrong: a loose cable makes it open and fail again and again (needs a limit); the node can appear before the card is ready (needs a second try); a late event must not pull the user back from another source; another Pouncelot copy may have taken the card. Not part of this plan.

## Verification

- `make native-check`, `make native-test`, then `make ci-local`, `make check-windows`, `make check-macos` -- all pass.
- `OVERLAY_SNAPSHOT_DIR=<dir>` with `overlay_gpu_render` -- look at `lost-card.png`.

Results 2026-12-28, at `617e6f6`: the commands of `make ci-local` in the image `pouncelot-build-public` (1,843 passed, 0 failed, 57 ignored; clippy without errors), `make check-windows` and `make check-macos` passed. The `Makefile` has no setting for the image, so its printed commands ran with the image name replaced. `lost-card.png` was looked at after task 4. Still open: the Mac job of "Build downloads" after the push, and a real card (1.5).
