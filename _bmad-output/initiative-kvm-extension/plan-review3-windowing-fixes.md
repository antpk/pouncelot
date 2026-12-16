---
title: 'Review-3 windowing fixes: KVM mouse ordering, wheel mask, surface resize, event-loop error, feed-switch release'
type: bugfix
ticket: ''
created: '2026-12-16'
status: done
baseline_revision: 'd9b14ff'
route: oneshot
route_source: pinned
risk: medium
review: none
review_source: pinned
lenses_ran: []
review_loop_iteration: 0
context: []
---

## Intent

**Problem:** Two reviewers independently confirmed five defects in the windowing crate's KVM / event-loop path:

1. `about_to_wait` (window.rs ~:2559-2593) calls the headroom-gated `flush_kvm_mouse(false)` and then retries `pending_mouse_buttons` regardless, so under channel backpressure a button retry overtakes earlier motion — the target sees a press, then pre-click motion with the button held, i.e. an unintended drag. It also retries buttons ahead of a still-pending `ReleaseAll`.
2. `WindowEvent::MouseWheel` (window.rs ~:2376-2386) sends `kvm_mouse_buttons` (the local mask) instead of `kvm_delivered_buttons`, and does not flush pending motion first.
3. `renderer.rs recreate_surface` (~:815-826) reuses stale `self.config` width/height instead of the window's current size, and does not guard against a 0×0 (minimized) window.
4. window.rs ~:1015 `Failed to create event loop` uses `.expect`, panicking with no display instead of returning a clear error.
5. `switch_feed` drops the old target's `ReleaseAll` when its channel is `Full`, leaving a stuck key on the old target.

**Approach:** Fix each at its site, mirroring the ordering already used by `forward_mouse_button` (force-flush motion, then send the button report). (1) Replace the gated pre-retry flush with `force_flush_kvm_mouse()`, skip the button retry this tick while coalesced motion or a `ReleaseAll` is still pending, and extract the must-deliver retry block into a `WindowManager` method so it is testable without an `ActiveEventLoop`. (2) Extract the KVM wheel forward into a `WindowManager` method that force-flushes motion then sends with `kvm_delivered_buttons`. (3) Sync `recreate_surface` dims from `window.inner_size()` and return early (keep state) on 0×0. (4) Change `run()` to return `Result<(), String>` and propagate the build error; the caller exits non-zero with a clear message. (5) Keep a `Full` `ReleaseAll` as a must-deliver pending release for the old target (store the sender + retry in `about_to_wait`) without blocking. Add unit tests for 1, 2 and 5 using the existing window.rs test patterns.

## Code Map

- `windowing/src/window.rs` -- all KVM/event-loop fixes. Key anchors: `flush_kvm_mouse` :501, `force_flush_kvm_mouse` ~:540, `forward_mouse_button` ~:600, `switch_feed` :775, `run` :1006 (`.expect` :1015), MouseWheel handler ~:2369, `about_to_wait` :2450 (KVM retry block ~:2477-2630), `mouse_send_allowed` :2822, `mod tests` :2828. Fields: `kvm_sender` :125, `kvm_mouse_buttons` :129, `kvm_delivered_buttons` :134, `pending_release_all` :145, `pending_mouse_buttons` :153, `kvm_target_unavailable`.
- `windowing/src/renderer.rs` -- `recreate_surface` :815 (recreate + `configure(&self.device, &self.config)`), `resize` :804-809 (sets `config.width/height`), `dimensions` :833.
- `cli_interface/src/main.rs` -- `fn main()` :609; `wm.run(frame_rx, device_state_rx, redraw_proxy_clone)` call site :1237.
- Reuse: `crossbeam_channel::Sender as ChannelSender` (window.rs:8, `Clone`); `WindowManager::new(WindowConfig, AppConfig, YuvColorRange, f32, f32, usize)`; test pattern `#[allow(deprecated)] wm.kvm_active = true; wm.set_kvm_sender(tx);` (see `test_forward_mouse_button_flushes_motion_before_press` :3143, `test_switch_feed_resets_held_buttons_and_flushes_release_all` :3054).

## Implementation Notes

Oneshot route, review pinned to none. Single cohesive bugfix pass over the windowing KVM/event-loop path plus one caller in `cli_interface`; two reviewers already confirmed all five defects, so no further review is needed.

## Plan Change Log

- All five fixes implemented on branch `fix/review3-windowing`, one commit each:
  - `4f78de5` fix #1 — button retry kept behind pending motion and ReleaseAll (`retry_pending_kvm_must_deliver`).
  - `d136a16` fix #2 — `send_kvm_wheel` flushes motion first and uses `kvm_delivered_buttons`.
  - `8a91e3b` fix #3 — `recreate_surface` syncs size from `window.inner_size()`, skips 0×0.
  - `d231933` fix #4 — `run()` returns `Result<(), winit::error::EventLoopError>`; caller exits non-zero with a clear message.
  - `335a7b2` fix #5 — old-target `ReleaseAll` kept pending (`pending_old_target_releases`) and retried each tick.
- Note: fix #4 propagates the winit `EventLoopError` directly (plan said `Result<(), String>`); the caller formats it with `{}` — same outcome.

## Review Triage Log

## Verification

**Commands:**

- `make native-check` -- expected: `cargo check` succeeds with no errors.
- `DISPLAY=:99 make native-test` -- expected: all tests pass single-threaded under Xvfb, including the new tests for fixes 1, 2 and 5.

**Result:** `make native-check` clean; `DISPLAY=:99 make native-test` → **480 passed, 0 failed, 5 ignored** (exit 0). New tests: `test_retry_pending_mouse_button_skipped_while_motion_pending` + `test_retry_pending_mouse_button_skipped_while_release_all_pending` (fix 1), `test_wheel_report_flushes_motion_and_uses_delivered_mask` (fix 2), `test_switch_feed_keeps_release_all_pending_when_old_channel_full` (fix 5) — all pass.