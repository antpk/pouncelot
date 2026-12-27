---
title: 'T5: small cleanups, pointer and FFmpeg error text fixes'
type: refactor
ticket: ''
created: '2026-12-26'
status: in-review
baseline_revision: 'ce8cc47bcfd99eeb7e67df3cf43a40f989f5b2ef'
route: full
route_source: auto
risk: medium
review: quick
review_source: pinned
lenses_ran: [quick-gemini-helium, quick-qwen]
review_loop_iteration: 0
context:
  - _bmad-output/initiative-tidy-sound-platforms/initiative-tidy-sound-platforms.md
  - AGENTS.md
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Problem:** Items 4.1, 4.2, 4.5, 4.7 of the Phase 5 plan: two identical `timer_precision.rs`; a telemetry entry point only tests use; triple Right Ctrl with no source hides the mouse pointer for good; FFmpeg errors are logged without their text.

**Approach:** Two cleanups and two fixes, each in commits of its own. Success: one `timer_precision.rs`, no `record_telemetry`, the pointer always comes back, FFmpeg errors carry their text.

## Boundaries & Constraints

**Always:** INV-1 (no CH9329 configuration), INV-2 (Linux behaves as before apart from the two fixes), INV-3 (moves and behaviour changes never share a commit). With a controllable source the triple gesture works as before in both directions; switching off is always possible; no key stays stuck. No FFmpeg log messages that were not there before.

**Never:** `cargo fmt` on whole files. Work outside row T5 (goes to `deferred-work.md`). Removing the telemetry strip. Calling `ffmpeg::init()` in the app. Changing the hold gesture or the bar button.

</frozen-after-approval>

## Code Map

- `vnc_client/src/timer_precision.rs`, `rdp_client/src/timer_precision.rs` -- identical; `pub(crate) struct TimerPrecision`, `fn start`, `Drop`. Links WinMM with `#[link(name = "winmm")]` in the source: no Cargo dependency exists to move.
- `vnc_client/src/lib.rs:20`, `rdp_client/src/lib.rs:20` -- `mod timer_precision;`. Users: `vnc_client/src/driver.rs:951`, `rdp_client/src/driver.rs:414`. Both already depend on `remote_input`.
- `remote_input/Cargo.toml` -- only `tokio`; needs `log = "0.4"`. `remote_input/src/lib.rs` -- add the module.
- `windowing/src/overlay.rs` -- `record_telemetry` :688-691; `TelemetryStrip::record` ~:1999, used only by it. Field `telemetry` stays (read at :1087, :1206, `needs_repaint`). Tests :2809 `telemetry_needs_repaint_while_fresh`, :2821 `stale_telemetry_strips_render_no_text`.
- `windowing/src/window.rs` -- `set_kvm_state` :1428; `toggle_to_passive` :1681 (pointer release block at its start, `set_cursor_grab(None)` ... `set_cursor_visible(true)`); `can_control` :1752; `finish_hold` :1803 (the gate to mirror); triple-Ctrl leg in `handle_keyboard_input` :3787-3808 (`self` there is the app, `self.wm` the `WindowManager`); `change_feed_state` :2334.
- `windowing/src/window_tests.rs` -- `wm_with_devices` :164, `set_kvm` :176, `wm_with_fake_sink` :1694 (`RecordingSink`).
- `core_pipeline/src/lib.rs:11` -- `init_ffmpeg`, only `avdevice_register_all()`; only production caller `cli_interface/src/main.rs:129`; `ffmpeg` is the alias for `ffmpeg_next`.
- ffmpeg-next 9.1.0 -- `init()` = `error::register_all` + format, device and filter registration (no network, no log level). `ffmpeg::error::register_all()` is public, only fills the text table with `av_strerror`, logs nothing.

## Tasks & Acceptance

**Execution** (one commit each, in this order; a task is one Qwen job, at most 3 per job):
- [x] A, 4.1 move: `git mv vnc_client/src/timer_precision.rs remote_input/src/`, `git rm rdp_client/src/timer_precision.rs`; `pub` instead of `pub(crate)`; `pub mod timer_precision;` in `remote_input/src/lib.rs`; `log = "0.4"` in `remote_input/Cargo.toml`; drop both `mod` lines; both drivers call `remote_input::timer_precision::TimerPrecision::start()`; `Cargo.lock` follows.
- [x] B, 4.2: delete `record_telemetry` and `TelemetryStrip::record`. Delete no test: both tests cover repaint and staleness gates that stay; seed `overlay.telemetry.entries = vec![("FPS".into(), "60".into())]` and `overlay.telemetry.last_update = Instant::now()` instead of the call.
- [x] C, 4.5 pure extraction: in `window.rs` move the pointer-release block of `toggle_to_passive` into `fn release_pointer(&self)`, and the body of the `is_ctrl` branch into `WindowManager::triple_ctrl_press(&mut self) -> bool` (true = event consumed; the caller returns). No behaviour change.
- [x] D, 4.5 tests then fix: add the four tests below, run them, confirm 1 and 2 fail, then add the gate from Design Notes. Report the failing output.
- [x] E, 4.7: add `core_pipeline/tests/ffmpeg_error_texts.rs` (calls only `core_pipeline::init_ffmpeg()`, one `#[test]`, asserts a non-empty text for `ffmpeg_next::Error::{Unknown, InvalidData, Eof, Bug}` and the same text through `CaptureError::from`); run it and see it fail; add `ffmpeg::error::register_all();` to `init_ffmpeg` with a comment (writes a `static mut`: call before threads start).
- [x] F, docs: tick 4.1, 4.2, 4.5, 4.7 in the Phase 5 plan (append "**Done <date>.**"); in `_bmad-output/initiative-kvm-extension/deferred-work.md` mark done the triple Right Ctrl entry and the FFmpeg text entry (and line 4-5, `record_telemetry` not bumping the counter, now moot); add two entries: the telemetry strip has no writer; switching the source while controlling (stdin `switch N`) leaves the pointer hidden, and with the hold gesture a view-only source cannot give it back.

4.5 tests (call `wm.triple_ctrl_press()` three times in a row):
1. `triple_right_ctrl_with_no_source_does_not_take_control` -- `wm_with_devices(1)`, no manager. Before: set `kvm_target_unavailable = true`, `kvm_mouse_buttons = 1`. After: third call true, state Passive, both values unchanged (`toggle_to_active` resets them, so this fails today; the state alone would not).
2. `triple_right_ctrl_with_a_view_only_source_does_not_take_control` -- `wm_with_fake_sink()`, `set_kvm(false)`, `targets[0].enabled = false`; Passive, no sink call.
3. `triple_right_ctrl_with_a_controllable_source_toggles_both_ways` -- Active with `SetForwarding(true)`, three more -> Passive with `ReleaseAll`.
4. `triple_right_ctrl_still_switches_off_after_the_source_stops_taking_input` -- Active, then `enabled = false`; three calls -> Passive with `ReleaseAll`.

**Acceptance Criteria:**
- WHEN triple Right Ctrl is pressed with nothing to control, the system shall leave the pointer free and visible and the state Passive.
- WHEN it is pressed while control is on, the system shall switch off and release all keys, whether or not the source still takes input.
- WHEN the app has started through `init_ffmpeg()`, an FFmpeg error shall print its text.
- The workspace shall hold one `timer_precision.rs` and no `record_telemetry`.

## Implementation Notes

- Planning: Qwen explored; checked in the code. Its no-source test would have passed without the fix (state stays Passive either way), and its gate alone would have removed the only way to free a pointer left hidden by a source switch.

## Plan Change Log

- Test 4 expected `ReleaseAll` from a target set to `enabled = false`. A disabled target gets no sink calls, and no production path disables one in place (a source switch releases keys first; a settings change replaces the target and releases the removed one). The test asserts Passive and no call. Code unchanged.
- 4.1 spoke of a Windows Cargo dependency to move; there is none (WinMM is linked in the source file).

## Review Triage Log

| Finding | Verdict | Evidence, route |
|---|---|---|
| Gemini: disabled target gets no `ReleaseAll` on switching off | false | `enabled` changes in place only in test code; switching and settings changes release keys first. See change log. |
| Gemini, Qwen: panel close resumes Active without `can_control()` | medium | Real, was so before. Deferred. |
| Gemini: `release_pointer` leaves `cursor_visible` false | false | Only idle hide sets it false; same as `toggle_to_passive` before, and pointer motion at an edge restores it. |
| Gemini: `init_ffmpeg` has no `Once` | false | One production caller, before any thread; the comment says so. |
| Qwen: two lib tests call `ffmpeg::init()` in parallel | low | Was so before; tests run single-threaded. Rejected. |
| Qwen: `--benchmark` runs before `init_ffmpeg()` | low | Was so before. Deferred. |
| Qwen: key repeat counts towards the triple gesture | maybe-false | Was so before; trying it on a window would settle it. Deferred. |
| Gemini: deferred entry names `switch N`, the command is `feed N` | low | Fixed. |
| Qwen: uncommitted `review: quick` in the plan file | false | Set by the workflow; no code defect. |

## Design Notes

```rust
let Some(new_state) = self.gesture_detector.on_ctrl_press(self.get_kvm_state()) else { return false };
if new_state == KvmState::Active && !self.can_control() {
    // Nothing to take control of. The pointer may still be hidden from a
    // source switched away from while controlling: give it back.
    self.release_pointer();
    return true;
}
self.set_kvm_state(new_state);
true
```

Only the direction to Active is gated. The `release_pointer` call keeps what two triples did before on a view-only source reached by a switch while controlling: free the pointer. It cannot be observed in tests (no window).

## Verification

**Commands** (write output to a file, read results and errors only):
- `make native-check`, `make native-test` -- pass, after each task for the crates touched.
- At the end: `make ci-local` (needs the image `pouncelot-build-public`; the local `pouncelot-build` is old), `make check-windows`, `make check-macos` -- pass.

## After building

- Qwen builds at low thinking with exact places; tell it: no sudo, no installs, no push, no whole-file reads. Check it is free before every start; never cancel another thread's task. Check diff and tests after each task.
- Review the whole branch with BMad's review: Gemini Helium (provider `antigravity`, model `gemini-helium`) and Qwen (medium), asked above all about 4.5 (every way in and out of control mode) and 4.7. Check every finding in the code.
- Then report to the planning thread and stop. Push, pull request and `gh workflow run build.yml -R antpk/pouncelot --ref refactor/small-cleanups -f only=macos` only after it agrees; merge only after the owner's yes. Showing windows on the owner's desktop, capture cards, real machines and VMs need the owner's OK.
- Reports: a few lines starting "T5:", only when stuck / a task failed twice / the plan is wrong / a risky decision; work and review finished (changes, findings, not done); checks and Mac build done; merged with commit.
