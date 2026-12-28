---
title: 'T5e: a lost capture card no longer ends the capture thread'
type: bugfix
ticket: ''
created: '2026-12-27'
status: in-review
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
- Row L is tested in `core_pipeline` without a sound device, up to the search. That the capture loop calls it, and that sound really comes back, needs a real card (1.5).
- `deferred-work.md` is the existing one in `initiative-kvm-extension/`.

## Plan Change Log

## Paused in step 4 (2026-12-28): what the next session needs

Remove this section when the review is triaged. Nothing is pushed.

**Where it stands.** Tasks 1 to 6 are built and committed; the code under review ends at `b7cfdad`, the documents at `70b161b`. Step 4 (review) is running: the lenses are launched, nothing is triaged, no code was changed since.

**Reviews.** By Helium, all three finished (findings below). By Qwen (thinking `medium`), both still open and to be run from the start, one after the other: edge cases (was cancelled for the pause), then verification gaps. `intent-alignment` is left out: the brief asks for three lenses. Then triage every finding as step 4 says, one row each in the log below, fix, and run the checks again.

**To make the review files again** (they were in `/tmp`):
- Diff: `git diff d818f9a b7cfdad -- . ':(exclude)_bmad-output' > /tmp/t5e-review.diff`. Without the plan files, because only the edge-case lens may see the change's own account.
- Intent for the verification-gap lens: the frozen block of this plan plus its Acceptance Criteria, as `/tmp/t5e-intent.md`.
- Prompts: `step-04-review.md` and `review-prompts/` of the rendered `bmad-build` workflow; `claims_file` is this plan.

**Checks on `b7cfdad`, run natively** (podman did not work in this session, so `make ci-local` has not run):
- `scripts/check-source-kinds.sh`: passes.
- All tests of the workspace, default features, single-threaded: 34 test programs and the doc tests, 1840 passed, 0 failed, 57 ignored.
- `cargo clippy --locked --all-targets --all-features`: no errors; 355 warning lines, not compared with `main`.
- `make check-macos` (four crates, as the target is written): passes. `make check-windows`: builds and links everything.
- `cargo check -p cli_interface --features telemetry`: passed after task 3, not repeated since; clippy covers all features.
- Decision of the planning thread: if podman still does not work, run the same commands natively and say plainly in the report that `make ci-local` was not run locally; GitHub's CI does the container run after the push.

**Running the tests in about 75 seconds:** build with `cargo test --locked --all --no-run --message-format=json` (`CARGO_TARGET_DIR=target/host`), then run the listed test programs four at a time, each with `--test-threads=1`, from its crate's folder with `CARGO_MANIFEST_DIR` set, `WAYLAND_DISPLAY` unset, and under `xvfb-run -n <own number>`; then `cargo test --locked --all --doc`. Not `xvfb-run -a` (the starts race) and not `--exclude` (it changes the features and `winit` does not build).

**How Qwen did with `bmad-build-auto`** (for the report): both runs followed the skill: render command, plan `built`, checks run, local commits, nothing private. The first took about 6.5 minutes and needed no correction; the second was good too, one slip came from my brief (the device number was fixed to 0). Earlier tasks with plain briefs needed more corrections (a lost `mut`, tests that could pass by accident), but these two were also well-defined tasks.

**Helium's findings, not triaged.** Notes in brackets are only what was seen in passing.

Edge cases:
- E1 `capture_loop.rs`, error arm: a source with a driver but `live == false` that fails 11 times is treated as a lost card.
- E2 same file, `EndOfStream`: a source with a driver goes to the lost-card path without `end_session`. [An arm for `live` sources stands before it.]
- E3 lost path: with a poisoned sound lock `stop_capture` is skipped and the dead stream stays open.
- E4 `switch_audio`: after a failed `restart_capture`, `set_active_device` still activates the stopped capture and its perhaps stale buffer.
- E5 `audio.rs`, `alsa_device_matches`: the form `3,0` without a colon builds an id that never matches.
- E6 `audio.rs`, `start_on_device`: an error reported during `play()` is overwritten by `active = true`.
- E7 `overlay.rs`, `render_capture_problem`: the wrap width can be zero or negative in a very narrow window.

Verification gap:
- V1 no test proves that the capture loop calls `stop_capture` and `restart_capture`: deleting either call leaves all tests green. Suggested: let `TestLoop` give access to the pipeline with a registered capture, and a small way to ask whether a restart is pending.

Adversarial:
- A1 as E2. A2 as E1.
- A3 `create_capture_for_feed`, `lost_card_text`: `Path::exists()` is also false for a permission error, which then reads as "is not connected".
- A4 `open_card` falls back to `new_auto` even when the path is gone, and the first error does not reach the message. [The code was only moved; the first error is logged.]
- A5 `restart_capture` and `stop_capture` close, search and start while the pipeline lock is held.
- A6 `alsa_device_matches`: `3,0`, `plughw:DEV=0,CARD=3` and `plughw:3,0,1` are not handled.
- A7 as E4: `stop` does not empty the ring buffer.
- A8 the 100 ms wait in the error callback delays closing.
- A9 the successful restart (flag cleared) and the forms of A6 are not tested.
- A10 as E7.
- A11 `render_error_overlay` paints a second full dim over a stopped picture when the monitor reports the disconnect. [The plan mentions its dim and red border and holds back only its text.]
- A12 `handle_frame` ends the dim for any frame, also an empty one; the window test calls `picture_stopped()` and not the `WindowCommand`.
- A13 the GPU test checks one pixel and not the network dim together with the stopped dim.
- A14 `loop_tests.rs`: row F does not check that the lock is free after the failed open; row I sleeps 3.5 s; the text helpers are tested on Linux only.

## Review Triage Log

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
