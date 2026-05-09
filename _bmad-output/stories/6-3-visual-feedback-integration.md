# Story 6.3: Visual Feedback Integration

## Story
**ID:** 6.3
**Key:** 6-3-visual-feedback-integration
**Title:** Visual Feedback Integration (wire 4.3 + 4.4)
**Status:** pending

**Description:**
Wire the existing visual feedback components (Feed ID flash from Story 4.3, Error overlay from Story 4.4) into the application's GTK event loop. This story connects the device monitor's state change events to the WindowManager's visual feedback methods, ensuring the operator receives clear visual confirmation of feed switches and device status changes.

The Feed ID flash (4.3) and Error overlay (4.4) are already implemented in the `windowing` crate. This story wires them into the application flow and updates their story statuses to "done."

**Note:** The FeedIdFlash currently uses Cairo compositing via a GTK4 DrawingArea. If the spike (6.0) recommends migrating to wgpu, this story may need to include the egui_wgpu migration. Otherwise, the Cairo-based overlay composites on top of the wgpu video surface.

## Acceptance Criteria
- [ ] **AC-1:** FeedIdFlash DrawingArea is added to WindowManager's root container (Grid)
- [ ] **AC-2:** Feed ID flash triggers on feed switch event (key press or programmatic)
- [ ] **AC-3:** Error overlay triggers when device monitor reports device loss
- [ ] **AC-4:** Error overlay clears when device monitor reports device recovery
- [ ] **AC-5:** `wire_device_monitor()` callback properly wired in `main.rs`
- [ ] **AC-6:** WindowManager `set_device_status()` called on device state change
- [ ] **AC-7:** Feed ID flash renders correctly on top of video (Cairo overlay on wgpu surface)
- [ ] **AC-8:** Error overlay renders correctly (full-screen "SIGNAL LOST" with red border)
- [ ] **AC-9:** No visual artifacts when overlay and video render concurrently
- [ ] **AC-10:** Story 4.4 status updated from "review" to "done" in its markdown file
- [ ] **AC-11:** All existing tests still pass

## Tasks/Subtasks

### 1. FeedIdFlash DrawingArea Integration
- [ ] In `WindowManager::new()`, add FeedIdFlash DrawingArea to root Grid container
- [ ] Position at top-right corner (per 4.3 spec, `set_halign(End)`, `set_valign(Start)`)
- [ ] Set margins (e.g., 10px from edges)
- [ ] Ensure DrawingArea is added AFTER the video DrawingArea (so overlay renders on top)
- [ ] Call `feed_id_flash.setup()` with configured total feeds and duration

### 2. Device Monitor Wiring
- [ ] In `main.rs`, call `windowing::wire_device_monitor()` to create callback + channel
- [ ] Pass callback to `DeviceMonitor::on_state_change(callback)`
- [ ] In GTK thread, read from channel receiver: `while let Ok(request) = receiver.try_recv() { wm.set_device_status(request.new_status); }`
- [ ] Use `glib::idle_add` to process channel on GTK thread (prevents cross-thread GTK calls)

### 3. Feed Switch Event Handling
- [ ] Input events (from 4.2) flow through `InputManager::event_rx()`
- [ ] `WindowManager::process_input_event()` handles `InputEvent::FeedSwitch`
- [ ] On `FeedSwitch`: call `feed_id_flash.borrow_mut().show(feed_index, FeedbackColor::CYAN)`
- [ ] Feed ID flash auto-dismisses after ~200ms (per 4.3 spec)

### 4. Error Overlay Wiring
- [ ] `WindowManager::set_device_status(DeviceStatus::Lost)` calls `feed_id_flash.borrow_mut().show_error("SIGNAL LOST")`
- [ ] `WindowManager::set_device_status(DeviceStatus::Active)` calls `feed_id_flash.borrow_mut().clear_error()`
- [ ] Error overlay persists until explicitly cleared (non-dismissible, per UX spec)
- [ ] On recovery: `clear_error()` removes overlay, video feed resumes

### 5. Overlay compositing with wgpu video
- [ ] If spike (6.0) used Cairo for FeedIdFlash: verify Cairo DrawingArea renders on top of wgpu surface
- [ ] If spike (6.0) used wgpu for everything: migrate FeedIdFlash to egui_wgpu backend
- [ ] Test both overlay and video rendering concurrently — no artifacts, no flicker
- [ ] Measure overlay render time (< 2ms per UX spec)

### 6. Status Update and Testing
- [ ] Update `_bmad-output/stories/4-4-critical-error-overlay.md` status from "review" to "done"
- [ ] Mark all remaining unchecked ACs in 4.4 as complete
- [ ] Integration test: feed switch → flash appears → flash dismisses
- [ ] Integration test: device disconnect → error overlay appears → reconnect → overlay clears
- [ ] All existing tests still pass

## Dev Notes

### Cairo + wgpu Compositing
If the spike uses Cairo for the FeedIdFlash overlay (separate DrawingArea) and wgpu for the video surface (another DrawingArea), they need to be composited correctly:
- Both DrawingAreas are children of the same root Grid
- Video DrawingArea is added first (bottom layer)
- FeedIdFlash DrawingArea is added second (top layer)
- GTK4's compositor handles the alpha blending between layers

### egui_wgpu Migration (if needed)
If the spike determines that Cairo overlays don't composite well with wgpu video:
- Rewrite FeedIdFlash to use `egui_wgpu` instead of Cairo
- Share the same wgpu device and queue between video and overlay
- Render order: video first (full-screen quad), then egui overlay (immediate mode)
- This is a larger refactor but provides a unified rendering path

### Channel Processing Pattern
```rust
// In GTK thread (main loop):
glib::idle_add(|| {
    while let Ok(request) = device_rx.try_recv() {
        log::info!("Device state: {} -> {:?}", request.device_name, request.new_status);
        wm.set_device_status(request.new_status);
    }
    glib::ControlFlow::Continue
});
```

### Dependencies
- No new dependencies needed (uses existing `device_manager`, `windowing`, `crossbeam`)
- If egui_wgpu migration: add `egui_wgpu` to `windowing/Cargo.toml` (already planned for 6.2)
