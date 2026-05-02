# Story 4.2: Direct-Access Navigation

## Story
**ID:** 4.2
**Key:** 4-2-direct-access-navigation
**Title:** Direct-Access Navigation
**Status:** pending

**Description:**
Implement the direct-access input layer that enables near-instantaneous navigation between video feeds using numeric key triggers (`[0-9]`), mouse edge detection for ghost sidebar emergence, and keyboard cycling commands. The system must respond to triggers within the sub-15ms latency threshold, providing the "Zero-Logic" UX paradigm defined in the PRD. This bridges the windowing layer (4.1) to the video pipeline (2.x) by connecting user input to feed switching. The story fulfills PRD FR7 (direct-access numeric keys), FR8 (cycling commands), and FR9 (mouse-triggered navigation), as well as the "Instantaneous Pivot" UX pattern from the interaction roadmap.

## Acceptance Criteria
- [ ] Numeric key `[n]` (0-9) triggers immediate feed switch to feed index `n` with no perceptible delay
- [ ] Mouse edge detection triggers ghost sidebar emergence on configured monitor edges
- [ ] Keyboard cycling commands (e.g., Tab, arrows) navigate between available feeds in order
- [ ] Trigger-to-feed-switch latency is under 15ms (measured via telemetry)
- [ ] All active triggers are configurable via YAML config (keys, edges, sensitivity)
- [ ] Ghost sidebar slides in/out using "Ghost Glide" motion profile (150-250ms, cubic-bezier deceleration)
- [ ] Successful feed switch triggers "Pulse" confirmation (cyan color-coded indicator)
- [ ] Device disconnect triggers "Pulse" recovery indicator (amber/red status glyph)

## Tasks/Subtasks

### 1. Define Input Configuration Schema
- [ ] Design YAML config structure for input mappings:
  ```yaml
  input:
    numeric_keys:
      enabled: true
      mapping:
        "0": 0
        "1": 1
        "2": 2
        ...
        "9": 9
    cycling:
      enabled: true
      keys:
        next: "Tab"
        prev: "Shift+Tab"
    edge_detection:
      enabled: true
      sensitivity: 20  # pixels from edge to trigger
      edges: ["top", "bottom", "left", "right"]
      trigger_action: "sidebar"
    pulse_confirmation:
      enabled: true
      duration_ms: 300
      color: "cyan"
  ```
- [ ] Implement `InputConfig` struct in `project-x-types` or `windowing/config.rs`
- [ ] Implement `Default` and `serde` derive for `InputConfig`

### 2. Implement Numeric Key Feed Switching
- [ ] Register global keyboard hook for numeric keys `[0-9]`
- [ ] On key press, immediately signal `core_pipeline` to switch feed index
- [ ] No intermediate UI — direct interrupt-driven state change
- [ ] Connect to GTK4 application event loop for key capture
- [ ] Debounce numeric keys (50ms window) to prevent double-trigger

### 3. Implement Mouse Edge Detection
- [ ] Monitor mouse position relative to window/monitor edges
- [ ] When cursor enters configured edge zone (e.g., 20px from edge), trigger sidebar
- [ ] Use `gdk4_pointer_get_position()` or GTK4 equivalent for mouse tracking
- [ ] Sidebar slides in using "Ghost Glide" motion profile (150-250ms)
- [ ] Mouse leaves edge zone → sidebar fades out
- [ ] Edge detection sensitivity configurable

### 4. Implement Cycling Commands
- [ ] Register keyboard shortcuts for feed cycling (Tab/Shift+Tab or arrow keys)
- [ ] `next` → cycle to next feed index (wraps around)
- [ ] `prev` → cycle to previous feed index (wraps around)
- [ ] Current feed index displayed during cycle for confirmation
- [ ] Pulse confirmation on successful cycle

### 5. Implement Visual Feedback Layer
- [ ] "Pulse" confirmation indicator — cyan color, 300ms duration
- [ ] "Pulse" recovery indicator — amber/red for device issues
- [ ] Minimal, non-obstructive — appears at corner of window
- [ ] Opacity-based fade in/out (not scale/translate to avoid layout shift)
- [ ] Telemetry strip for real-time latency display

### 6. Implement Telemetry Integration
- [ ] Measure trigger-to-photonic latency for numeric key switches
- [ ] Log latency data to telemetry system (story 2.3 artifact)
- [ ] Flag latency > 50ms as evaluation zone, > 100ms as hard failure
- [ ] Optional: display live latency readout in telemetry strip

### 7. Integration Testing
- [ ] Unit test: numeric key mapping produces correct feed index
- [ ] Unit test: cycling commands wrap correctly at boundaries
- [ ] Unit test: edge detection sensitivity works as configured
- [ ] Integration test: end-to-end trigger → feed switch latency < 15ms
- [ ] Integration test: ghost sidebar slide-in/out animation timing

## Dev Notes

### Architecture Compliance
- **Input Layer:** GTK4 application-level keyboard/mouse event capture in `windowing` crate or new `input_layer` module
- **Pipeline Bridge:** Feed switch signals sent to `core_pipeline` via channel or shared state
- **Config Bridge:** YAML config read by `cli_interface` (story 5.1) and passed to `InputConfig`
- **Telemetry Bridge:** Latency measurements integrated with telemetry system from story 2.3

### GTK4 Input Event API
GTK4 0.10 provides several paths for input capture:
- **Application-level:** `Application::connect_activate()` → key bindings via `GtkShortcutController`
- **Window-level:** `ApplicationWindow::add_controller()` for keyboard/mouse event controllers
- **Key Bindings:** `GtkAction` + `GtkShortcut` for declarative key → action mapping
- **Mouse Tracking:** `gdk4::Display::monitor_at_point()` + window event controllers for edge detection

### Motion Profile Implementation
- **"The Snap" (0-50ms):** Immediate feed switch — no animation, pure interrupt
- **"The Ghost Glide" (150-250ms):** Sidebar emergence — GTK4 `cairo::Context` opacity animation
- **"The Pulse" (300ms):** Confirmation indicator — opacity fade in/out

### Key Design Decisions
1. **Input Capture Location:** GTK4 application-level (not OS-level) to avoid extra dependencies (e.g., `xdotool`, `evdev`)
2. **Feed Switch Path:** Shared `Arc<RwLock<FeedState>>` with atomic switch (not channels) to minimize latency
3. **Sidebar Component:** Rendered as a GTK4 `DrawingArea` with custom Cairo drawing (not widget hierarchy) for zero-overhead rendering

### Story Dependencies
- **Required:** Story 4.1 (Windowing & Decorationless Mode) — provides the window surface
- **Required:** Story 2.1 (V4L2/FFmpeg Integration) — provides feed switching capability
- **Required:** Story 2.3 (Latency Benchmarking & Telemetry) — provides telemetry infrastructure
- **Optional:** Story 5.1 (Externalized YAML Configuration) — provides input config schema

### Story Context
- Window layer provides `WindowManager` with `configure_request()`, `set_decorated()`, `set_opacity()`
- `WindowConfig` has `transparent` flag for overlay-style sidebar rendering
- `DisplayManager` provides monitor info for edge detection relative to monitor bounds
