---
title: 'UI Overlay Mouse Interaction & Edge Detection Fix'
type: 'bugfix'
created: '2026-05-13'
status: 'todo'
baseline_commit: ''
context: []
---

## Problem Statement

The UI overlay feature — specifically mouse interaction and edge-triggered behavior — is not working. The user reports that the mouse cursor disappears when entering the window, and the UI overlay (which was planned to respond to mouse proximity to screen edges) doesn't function as expected.

## Current Implementation Analysis

### What exists:
1. **Edge detection in `input.rs`**: `InputManager::process_mouse_motion()` tracks which edge zone the cursor is in (`active_edges` HashSet). Config-driven via `EdgeDetectionConfig`.
2. **Config schema**: `trigger_action: "sidebar"` is set by default, but no sidebar implementation exists anywhere.
3. **egui overlay in `overlay.rs`**: Purely visual — renders feed flash, error state, telemetry, and pulse indicators using egui Area widgets. No interactive elements (no buttons, no sliders, no hoverable regions).
4. **Window handling in `window.rs`**: Decorationless window created via winit. Cursor visibility not explicitly controlled.

### What's missing / broken:

#### Issue 1: Cursor auto-hidden by winit
winit hides the cursor automatically for decorationless/fullscreen-style windows on many platforms (especially Wayland). The cursor never becomes visible even when it enters the edge zone.

**Root cause**: `WindowAttributes` doesn't set `with_cursor_grab(false)` or `with_cursor_visible(true)`. On Wayland, decorationless windows often grab and hide the cursor by default.

#### Issue 2: Edge detection has no downstream effect
`InputManager::active_edges()` returns the set of active edges, but nothing in `WindowManager` or `WindowAppHandler` reads this to trigger any UI behavior. The config says `trigger_action: "sidebar"` but there is no sidebar, no edge-zone visual indicator, and no cursor visibility toggle.

**Current flow**: Mouse motion → `process_mouse_motion()` → `active_edges` updated → **nowhere**.

#### Issue 3: egui overlay doesn't handle mouse events
The egui overlay renders via `overlay.render(ctx)` in the render loop, but it only draws static visual feedback (flash, error, telemetry). There's no interactive egui content — no hover detection, no clickable regions, no cursor-responsive elements.

## Investigation Plan

### Step 1: Diagnose cursor visibility

**Actions:**
1. Test cursor behavior on both X11 and Wayland to confirm it's a platform-specific winit default
2. Check if `Window::set_cursor_visible(true)` or `Window::set_cursor_grab(false)` resolves it
3. Verify whether the cursor is grabbed (`cursor_grabbed`) vs just hidden (`cursor_hidden`)

**Code location**: `windowing/src/window.rs` → `build_window_attrs()`

### Step 2: Wire edge detection to UI behavior

The edge detection data exists but is unused. Need to connect it:

**Option A: Cursor visibility toggle (minimal)**
- When cursor is in the edge zone → show cursor
- When cursor moves away from edges → hide cursor after a timeout
- This matches the "hover to reveal" pattern common in capture/overlay applications

**Option B: Edge zone visual indicator**
- Draw a subtle highlight on the edge where the cursor currently resides
- Helps user understand the edge detection is working
- Could be a thin colored line along the active edge(s)

**Option C: Full sidebar (as per config)**
- Implement an egui-based sidebar panel that appears when mouse is in the top/bottom/left/right edge zone
- Could contain feed list, settings, telemetry controls
- More ambitious — defer if A or B resolves the immediate issue

### Step 3: Fix egui overlay mouse handling

The egui context needs to receive mouse events for any interactive overlay features:
1. Ensure `WindowEvent::MouseMoved` is passed through to egui's input processing
2. Ensure `WindowEvent::MouseInput` (clicks) are passed through
3. Verify egui's default cursor rendering isn't conflicting with winit's cursor

**Code location**: `windowing/src/window.rs` → `WindowAppHandler::window_event()` — currently handles `ModifiersChanged`, `Resized`, `CloseRequested`, etc. but **does not handle `MouseMoved` or `MouseInput` events**. This is a critical gap — egui never receives mouse input, so even if the overlay had interactive elements, they wouldn't respond.

## Acceptance Criteria

- [ ] Mouse cursor is visible when entering the window (not auto-hidden by winit)
- [ ] Cursor visibility can be toggled: visible at edges, hidden in center (configurable via `EdgeDetectionConfig`)
- [ ] `WindowEvent::MouseMoved` events are forwarded to egui context for overlay interaction
- [ ] `WindowEvent::MouseInput` events are forwarded to egui context for click handling
- [ ] Edge detection actively influences UI behavior (cursor visibility or edge indicator)
- [ ] Works correctly on both X11 and Wayland
- [ ] No regression in existing overlay rendering (feed flash, error state, telemetry)

## Implementation Notes

**Files likely involved:**
- `windowing/src/window.rs` — cursor visibility, mouse event forwarding to egui
- `windowing/src/input.rs` — edge detection logic (may need timeout-based deactivation)
- `windowing/src/overlay.rs` — optional: add edge zone visual indicator
- `windowing/src/config.rs` — may need new config fields for cursor behavior

**Key winit API calls to investigate:**
- `Window::set_cursor_visible(bool)` — explicitly show/hide cursor
- `Window::set_cursor_grab(bool)` — disable/enable cursor grab (hides and confines)
- `Window::set_cursor_style(winit::window::CursorIcon, ...)` — change cursor icon in edge zones
- egui's `RawInput::events` — need to populate with mouse events from winit

**Priority:** Fix cursor visibility first (Issue 1 + Issue 3), then wire up edge detection (Issue 2).
