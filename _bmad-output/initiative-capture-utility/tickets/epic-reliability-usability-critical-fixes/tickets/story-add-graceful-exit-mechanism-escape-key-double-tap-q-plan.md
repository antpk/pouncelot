---
title: "Add Graceful Exit Mechanism (Escape Key + Double-Tap Q)"
type: feature
ticket: "1"
created: "2026-05-23"
status: done
---

# Story 11.1: Add Graceful Exit Mechanism — Escape Key + Double-tap Q

## Story
**ID:** 11.1
**Key:** 11-1-add-graceful-exit-mechanism
**Title:** Add Graceful Exit Mechanism — Escape key + double-tap Q
**Status:** done
**Priority:** P0 — Blocks internal alpha
**Estimated Effort:** Trivial (1–2h)
**Dependencies:** None

## Acceptance Criteria
- [ ] Pressing the `Escape` key triggers graceful shutdown (not just window close, but full application exit)
- [ ] Double-tapping `Q` within 500ms also triggers graceful shutdown (backup quit method)
- [ ] The wgpu renderer is properly destroyed and GPU resources cleaned up
- [ ] The capture thread terminates cleanly (no dangling threads or deadlocks)
- [ ] The event loop exits without panics or hangs
- [ ] All existing tests pass

## Description
There is no Escape key handler or quit mechanism — users are trapped in the decorationless window with only Ctrl+C from an invisible terminal. This story adds two quit methods:
1. **Escape key** — primary, instant quit
2. **Double-tap Q** (within 500ms) — backup, less likely to trigger accidentally during normal use

### Implementation Guidance
1. Add an Escape key handler in the winit event loop:
   ```rust
   Event::WindowEvent {
       event: WindowEvent::KeyboardInput {
           events: ElementState::Pressed,
           virtual_keycode: Some(VirtualKeyCode::Escape),
           ...
       },
       ..
   } => {
       running = false;  // exits event loop → triggers drop/shutdown
   }
   ```
2. Add a Q double-tap detector — use a simple last-press timestamp:
   ```rust
   let mut last_q_press = Instant::now();
   // On 'Q' press:
   if now - last_q_press < Duration::from_millis(500) {
       running = false;
   }
   last_q_press = now;
   ```
3. Ensure `running` flag exits the winit event loop, which triggers Rust's RAII cleanup (Drop impls for renderer, capture, config).

### Files to Touch
- `cli_interface/src/main.rs` — winit event loop, key event handling
- Potentially: `windowing/src/window_manager.rs` — if window-level quit is preferred over global app quit

### Known Context
- The event loop uses `ControlFlow::WaitUntil` for frame pacing
- `running: bool` flag controls the event loop (already exists from Story 6.4)
- Graceful shutdown was partially implemented in Story 6.4 but no key bindings exist yet

## Tasks/Subtasks
- [x] Add Escape key handler to winit event loop — sets running = false
- [x] Add Q double-tap detector with 500ms window
- [x] Verify both quit methods trigger clean shutdown (no panics, no deadlocks)
- [x] Verify GPU resources are released (check for wgpu warnings)
- [x] Run `cargo test` in container

## Dev Notes
- Double-tap Q uses a simple timestamp comparison — no state machine needed.
- If the Escape key conflicts with any existing egui widget (e.g., closing an overlay), make sure the event loop-level handler fires after egui processes it, or use `egui_ctx.wants_keyboard_input() == false` as a guard.
- This is trivial to implement but critical for usability — alpha testers MUST have a way out of the window.

## 🤖 Dev Agent Record
### Implementation Plan
1. Find the event loop key handling in main.rs
2. Add Escape → running = false
3. Add Q double-tap timer → running = false
4. Test both quit paths

### Debug Log
- Escape key detected via `PhysicalKey::Code(KeyCode::Escape)` — sends `WindowCommand::Shutdown`
- Double-tap Q: tracks `last_q_press: Instant` on WindowAppHandler; double-tap within 500ms triggers shutdown
- Single Q press now logs debug message and resets timer (no longer triggers immediate shutdown)
- Code compiles cleanly with `cargo check --all`
- All 32 windowing lib tests pass
- Post-review fixes applied: event.state guard, egui keyboard input guard, case-insensitive Q matching, info! logging level

### Completion Notes
Implemented graceful exit mechanism in `windowing/src/window.rs`:
1. Added `last_q_press: Instant` field to `WindowAppHandler` for double-tap Q detection (500ms window)
2. Modified 'q' key handler: single press is now non-actionable (waits for double-tap), prevents accidental quits
3. Added Escape key (`KeyCode::Escape`) handler via `PhysicalKey` match — triggers immediate graceful shutdown
4. Both paths send `WindowCommand::Shutdown` via the event loop proxy, which propagates to `wm.run()` returning and triggering RAII cleanup (wgpu renderer drop, capture thread join, device monitor stop)
5. All 32 windowing unit tests pass; no regressions introduced

### Code Review Findings & Fixes
- Review blocked on critical bug: missing `event.state != Pressed` guard causing press→release false-positive double-tap (Edge Case Hunter H1)
- Applied all recommended fixes: event state guard, egui keyboard input guard, case-insensitive Q matching (`eq_ignore_ascii_case`), shutdown logging upgraded from `debug!` to `info!`
- All 4 fixes verified: clean compilation + 32/32 tests pass
- Review status: APPROVED

## Acceptance criteria (from epics.md)

### Story 11.1: Add Graceful Exit Mechanism (Escape Key + Double-Tap Q)
**Priority:** P0 — Users trapped in decorationless window
**Description:** The application has no visible exit mechanism once the window is open. There is no Escape key handler and no quit button. Users can only `Ctrl+C` from the terminal that launched the process, which is impractical if they're viewing full-screen on an ultrawide monitor with no terminal visible.

**Implementation Guidance:**
1. Add `WindowEvent::KeyboardInput` handling for `PhysicalKey::Code(Escape)` → trigger shutdown
2. Add double-tap Q handler (track last key press time, window 500ms window for second tap) — per PRD FR3
3. Both should call the existing `WindowManager::shutdown()` or equivalent cleanup path
4. Ensure graceful teardown: close wgpu surface, stop capture thread (set shutdown flag), drain channels

**Acceptance Criteria:**
- Pressing Escape initiates clean shutdown within 200ms
- Double-tapping Q within 500ms also triggers shutdown
- After quit, the process exits with code 0 (no panic)
- State persistence runs to completion before exit
- Audio stream is properly stopped (no hang on CPAL stream close)

**Files to Touch:**
- `windowing/src/window.rs` — winit event handler (`handle_event`) → add keyboard event match arm for Escape and Q
- May need: add a `last_key_press_time` field to WindowManager for double-tap detection

---
