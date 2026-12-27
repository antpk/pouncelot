---
title: 'T5c: control bugs, --benchmark errors and the frame rate display'
type: bugfix
ticket: ''
created: '2026-12-27'
status: built
baseline_revision: '750b63a'
route: full
route_source: auto
risk: medium
review: quick
review_source: pinned
lenses_ran: [quick]
review_loop_iteration: 0
context:
  - _bmad-output/initiative-tidy-sound-platforms/initiative-tidy-sound-platforms.md
  - AGENTS.md
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Problem:** Items 4.8 to 4.12 of the Phase 5 plan: key repeat may count as the triple gesture; the pointer stays hidden after a source switch and after the settings close; `--benchmark` runs before FFmpeg is set up; there is no way to show the frame rate; one save test failed once on GitHub's Mac.

**Approach:** For each real bug first a failing test, then the fix, in commits of its own. A new switch "Show frame rate", off by default, that uses the telemetry strip.

## Boundaries & Constraints

**Always:** INV-1 (no CH9329 configuration), INV-2 (Linux behaves as before otherwise), INV-3 (moves and behaviour changes never share a commit). Every press gets its release, at the source it was sent to. With the display off nothing changes; with it on, at most about one extra redraw per second, no allocation of our own per frame, nothing that blocks the event loop. The number is new pictures from the active source per second, not redraws; 0 is a normal value; a source switch starts the count again. An old settings file loads as before.

**Never:** `cargo fmt` on whole files. Work outside row T5c (goes to `deferred-work.md`). Only raising the time in `wait_for_save`. Changing the top bar's own fps text.

</frozen-after-approval>

## Findings (checked in the code)

- **4.8 is not a bug.** `handle_keyboard_input` returns on `event.repeat` (`windowing/src/window.rs:3733`, since July) before both gestures and before forwarding. The T5 entry was wrong. No code change.
- **4.9 (a) real.** `change_feed_state` (:2360) moves the KVM target; control state is kept per target, so the new one is usually Passive while the pointer stays confined and hidden. This is so for every Passive source, not only view-only ones: `!can_control()` would be the wrong test. A source left while Active stays Active, so switching back (or a rejected switch, `on_switch_rejected`) must capture the pointer again. Same fault in `apply_sources` (:2070) when the file changes on disk while controlling and the active target is removed or rebuilt.
- **4.9 (a), settings open.** `change_feed_state` leaves `panel_resume_kvm` set, so closing the settings would take control of a different computer; `apply_sources` already clears it for that reason. And a switch to a source left Active would turn control on behind the open settings.
- **4.9 (b) real** (:804). **(c) not a bug:** `BarAction::Control` (:3464) asks `can_control()`; so does `finish_hold`.
- **4.10 real.** `cli_interface/src/main.rs:126` before :129.
- **4.12: a race in the test, harmless in use.** After the first save the live apply asks the `StateSaver` thread to write index 0; the second save's worker writes 1. If that thread is slow, 0 lands after 1 and the assert reads 0. In use the second apply always asks the `StateSaver` for 1 afterwards, in order, so the file ends up right (within its 500 ms pause, or at `stop()`). Two saves never run at once (`save_rx`), each has its own reply channel, `write_whole` uses a random temp name, and `changed_since` compares contents too, so time stamps do not matter.

## Code Map

- `windowing/src/window.rs` -- `toggle_to_active` :1602 (pointer block "Capture cursor to window"), `release_pointer` :1681, `triple_ctrl_press` :1747, `apply_panel_action` :796, `sync_shortcut_inhibit` calls at :2152 (`apply_sources`) and :2378 (`change_feed_state`), `update_instability_indicator` :2506 (empties the drop counter each tick), `window_is_ready` :2852 (creates the overlay), `about_to_wait` :4402 (wakes every 16 ms anyway), `apply_saved_config` :551, `ScreenshotDir` arm :564.
- `windowing/src/overlay.rs` -- `FpsMeter` :387 (top bar, leave), `record_frames` :1032 (all three frame paths call it), `has_telemetry` :1081, `needs_repaint` :1092, `telemetry_offset` :1719, `TelemetryStrip` :1977, its tests :2790-2812.
- The frame channel holds one picture; the capture thread swaps out an unread one and counts it in `drop_counter`. Those pictures arrived too, so they must be added.
- `pouncelot-config/src/lib.rs` -- `WindowConfig` :677. Older versions refuse unknown fields: skip the field when false, like `fullscreen_key`. Struct literals: `cli_interface/src/main.rs:385`, `cli_interface/src/window_start.rs:24`, `windowing/tests/integration_window.rs:25`.
- `windowing/src/live_apply.rs` -- `LiveChange` :44, `label` :61, `merge_live` :250, `live_changes` :355, tests :999 and :1432.
- `windowing/src/settings_sections.rs` -- `render_display` :524, last rows "Pointer dot".
- `windowing/src/window_tests.rs` -- `set_kvm` :176, `wm_with_fake_sink` :1694, two-sink pattern :2250, T5 gesture tests ~:4819, save test :3579.
- `windowing/tests/overlay_gpu_render.rs` -- `write_png` :190, `OVERLAY_SNAPSHOT_DIR` :281.

## Tasks & Acceptance

One Qwen job each unless said otherwise; commits as numbered.

- [x] A1, 4.9 pure extraction: field `pointer_captured: bool` in `WindowManager`; move the pointer block of `toggle_to_active` to `fn capture_pointer(&mut self)` (sets it true); `release_pointer(&mut self)` sets it false. No behaviour change.
- [x] A2, 4.9 tests, seen failing, then the fix (Design Notes). Tests start with `wm.set_kvm_state(KvmState::Active)` from Passive, so that the pointer is really captured:
  1. switch to a Passive source: not captured; old sink got `ReleaseAll`, new sink nothing.
  2. switch to a view-only source: not captured.
  3. switch away and back: captured again, state Active.
  4. rejected switch: captured again.
  5. `apply_sources` removes the active source: not captured.
  6. settings opened while controlling, source turned view-only, closed: Passive, not captured.
  7. settings opened while controlling, `switch_feed(2)`, closed: Passive.
  8. settings open, switch to a source left Active: Passive, not captured.
  9. settings opened while controlling and closed: Active, captured (as before).
- [x] B, 4.10: `cli_interface/tests/benchmark_start.rs` (Linux only): run `CARGO_BIN_EXE_pouncelot --benchmark --duration 0.1` with `POUNCELOT_MOCK=1`, `RUST_LOG=info`; stderr must hold "V4L2 device support registered"; `--list-devices` must not. See the first fail, then call `init_ffmpeg()` and the same `info!` at the start of the `--benchmark` branch, inside the feature block (it always exits, so nothing is set up twice).
- [x] C, 4.12, test only: after the second `wait_for_save` call `wm.state_saver.as_mut().expect("saver").stop()`, which writes what is waiting, then read the file: this checks what is left when the program ends. A message on every assert; `wait_for_save` takes the name of the step and says it when it panics.
- [x] D1, 4.11 counter and strip: new `windowing/src/frame_rate.rs`, `Overlay` wiring, `windowing/src/frame_rate_tests.rs`.
- [x] D2, 4.11 setting: config field, live apply, checkbox, `sample_config.yaml`, README.
- [x] D3, 4.11 picture: a test in `overlay_gpu_render.rs` with the strip and both bottom-left pills, `frame-rate.png` in `OVERLAY_SNAPSHOT_DIR`; the pills must not overlap the strip.
- [x] E, docs: tick 4.8 to 4.12 in the Phase 5 plan; close the five T5 entries in `deferred-work.md` (4.8: not a bug, see above).

**Acceptance Criteria:**
- WHEN the active source changes, the pointer shall be captured if and only if the new source is being controlled.
- WHEN the settings close, the system shall take control again only of the source it was taken from, and only if that can be controlled.
- WHILE "Show frame rate" is off, the system shall draw and redraw exactly as before.
- WHILE it is on and the picture stands still, the system shall not redraw for it once it shows 0.

## Implementation Notes

- Planning: Qwen explored; checked in the code. Changed: its pointer fix asked only `can_control()`; its stop of the `StateSaver` before the second save would have hidden the race instead of testing the result; swapped-out pictures were missing from its count.

- Building: `sync_pointer_to_control` also does the pause behind open settings, so it covers `apply_sources` too (a removed source while the settings are open could land on one left Active).

## Plan Change Log

## Review Triage Log

Quick lens, run twice: Gemini Helium (G) and Qwen (Q).

| # | Finding | Verdict | Evidence and route |
|---|---|---|---|
| G1 | Landing on a dead source with the settings open shows the wrong name and clears the latch | false | `set_kvm_state` sets Passive first, and `mark_target_unavailable` shows the notice only while Active. The latch only holds back sending until control starts again. |
| G2 | A source that gets another address under the same name keeps `panel_resume_kvm` | medium | Real, was so before: a source is the same by its name. Deferred. |
| G3 | Switching back to a controlled source with a button held leaves it held for egui | low | Real. Patched, with a test seen failing. |
| G4 | Control can start behind an open feeds or apps list | medium | Real, was so before (triple Right Ctrl). Deferred. |
| G5 | On Linux and macOS a screen edge shows the pointer while controlling | low | Real, was so before: `apply_cursor_visibility` checks control only on Windows. Deferred. |
| G6 | A lost connection leaves control on and the pointer hidden | medium | Was so before; the notice "Control lost" is shown. Deferred. |
| G7 | After losing the focus the pointer may be free while control is on | maybe-false | Was so before; depends on the window manager, needs a try on a real desktop. Deferred. |
| G8, Q3 | Pictures of the old source count in the first second after a switch | low | Real for the few until the capture thread has switched; right after one second. A fix needs the source's number on every picture. Rejected. |
| G9 | `frame_rate_reaches_pixels` would pass if only the pills moved | low | The text "60 fps" is checked by `the_status_pills_sit_above_the_frame_rate`; the picture was looked at. Rejected. |
| G10 | The test of the pills left out their padding | low | Real, no overlap in fact. Patched. |
| G11 | The benchmark test only sees the log line | low | As planned; the line stands directly below the call, as in `main`. Rejected. |
| Q1 | Switching away and back with the settings open does not take control again | false | As planned: any switch clears it. Not taking control is the safe side. |
| Q2 | Pictures swapped out before the window opens count in the first second | low | Right after one second. Rejected. |

## Design Notes

**4.9.** After the target has changed, in `change_feed_state` and `apply_sources` next to `sync_shortcut_inhibit()`:

```rust
/// Control is kept per source: after a change of source the pointer follows
/// the new one's state.
fn sync_pointer_to_control(&mut self) {
    let active = self.kvm_active_state();
    if active && !self.pointer_captured { self.capture_pointer(); }
    if !active && self.pointer_captured { self.release_pointer(); }
}
```

`change_feed_state` also sets `panel_resume_kvm = false`, and when the settings are open and the new source is Active it calls `set_kvm_state(Passive)`, as opening them does. `Closed`: `if std::mem::take(&mut self.panel_resume_kvm) && self.can_control()`.

**4.11.** `FrameRateCounter { window_start: Instant, frames: u32 }` with `new(now)`, `add(frames)` and `tick(now) -> Option<u32>`: `None` before a full second, then the rounded rate, and the next second starts. `Overlay` holds `frame_rate: Option<FrameRateCounter>` (`None` = off) and the shown value:

- `set_show_frame_rate(bool, now)`: no change, no effect. On: new counter, text "– fps". Off: `None`, empty text. Bumps `state_generation`.
- `restart_frame_rate(now)`: only when on; from `change_feed_state`, and from `apply_sources` when `active_changed`.
- `record_frames` also calls `add`; `update_instability_indicator` adds `drops` through a separate `Overlay` method, so the top bar's rate stays as it is.
- `tick_frame_rate(now)`, called from `about_to_wait` before the overlay generation is read: builds the text and bumps `state_generation` only when the value changed. That gives one redraw through the existing path.

`TelemetryStrip` becomes `{ text: String }`, drawn when not empty ("60 fps"). `last_update` and the 1 s limit go, because the switch now decides; `has_telemetry` is "text not empty" and leaves `needs_repaint`, or it would redraw every 15 ms. The two old strip tests are replaced by: shown and not in `needs_repaint`; off draws nothing. Counter tests with given times: 60 pictures in 1 s, 0 pictures, restart, no text change = no new generation, swapped-out pictures counted.

Setting: `window.show_frame_rate`, `#[serde(default, skip_serializing_if = ...)]`, `LiveChange::FrameRate` ("frame rate display"): **works at once after saving**, like the pointer dot beside it. The row is the last one of the Display page. `window_is_ready` hands the value to the new overlay.

## Verification

Write output to a file, read results and errors only.
- After each task: `CARGO_TARGET_DIR=target/host cargo test -p <crate> -- --test-threads=1`; `make native-check`.
- At the end: `make ci-local` (needs the image `pouncelot-build-public`; the local `pouncelot-build` is old), `make check-windows`, `make check-macos` -- pass.

## After building

- Qwen builds (`delegate_task`, provider `pi`, model `llama-swap/unsloth/Qwen4-35B-A3B-GGUF`, thinking `low`), one task at a time, with exact places. Tell it: no sudo, no installs, no push, no whole-file reads, no `cargo fmt`. Before every start check that it is free; never cancel another thread's task. Check diff and tests after each task.
- Review the whole branch with BMad's review: Gemini Helium (provider `antigravity`, model `gemini-helium`) and Qwen (`medium`), given the plan and the commits, asked above all about every way in and out of control (stuck keys, hidden pointer) and about extra redraws. Check every finding in the code before acting.
- Then report to the planning thread, with the full path of `frame-rate.png` for the owner, and stop. Push, pull request against `main` and `gh workflow run build.yml -R antpk/pouncelot --ref fix/control-and-fps -f only=macos` only after it agrees. Search the diff and commit messages for private details first. When the checks and the Mac build are done, report, failed first attempts included. Merge only after the owner's yes, passed on by the planning thread. Windows on the owner's desktop, capture cards, real machines and VMs always need the owner's OK.
- Reports: `t3_thread_send` to thread `b1e9c6e4-d160-402c-ba01-b71c6364f9ee`, mode `queue`, starting "T5c:", a few lines, only: stuck / a task failed twice / the plan is wrong / a risky decision; work and review finished; checks and Mac build done; merged, with the commit.
- The repository is public: no names or addresses of computers and none of the owner's global instructions in plan, code or commit messages.
