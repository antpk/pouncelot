# UX Design Specification - Project X

## 1. Design Philosophy: "Zero-Logic" Interface
The UI is not a destination; it is an augmentation of the video stream. It must exist only to provide essential feedback and nothing more. Every pixel rendered must serve a functional purpose in the user's high-pressure workflow.

## 2. Core Interaction Patterns

### 2.1 The "Switch Flash" (Transient Feedback)
**Trigger:** User presses a numeric key `[0-9]` or mouse-click cycle command.
**Visual Pattern:**
- A momentary, high-speed overlay (approx. 150-200ms duration).
- Displays the new Feed ID/Name in a high-contrast, sans-serif font at a fixed coordinate (e.g., bottom-right or center).
- **Implementation Constraint:** Must be rendered using `eggui` immediate-mode primitives to ensure zero impact on the V4L2 pipeline latency. The overlay must not trigger a full window repaint that exceeds the 15ms frame budget.

### 2.2 The "Critical Failure" (Active Device Error)
**Trigger:** The currently active V4L2 device path becomes unavailable or reports a hardware error.
**Visual Pattern:**
- A high-visibility, non-dismissible overlay (e.g., a thick red border around the window edge or a centered "SIGNAL LOST" text).
- **Logic:** Only triggers if the `active_feed_id` is affected. Inactive device failures are suppressed from the UI to prevent "notification fatigue."

### 2.3 The "Recovery" State
**Trigger:** A device is reconnected and identified via its persistent path.
**Visual Pattern:**
- Rapid transition from "Critical Failure" state back to standard video feed.
- No "Success" animation required; the return of the video stream is the feedback.

## 3. Visual Foundation

### 3.1 Typography & Color
- **Font:** Monospace or highly legible Sans-Serif (e.g., Inter, Roboto Mono).
- **Colors:**
    - **Primary Feedback:** High-contrast White/Yellow with variable Alpha for transient flashes.
    - **Error State:** Pure Red (#FF0000) with high saturation.
    - **Background:** Transparent/Alpha-blended to allow video visibility.

### 3.2 Layout & Positioning
- **Decorationless Windowing:** The window must have no title bars or borders (handled by Wayland/X11 protocol).
- **HUD Overlay:** All UI elements are anchored to the viewport edges to avoid obscuring the center of the video feed.

## 4. Technical UX Constraints
- **Latency Budget:** UI rendering and overlay logic must consume $< 2\text{ms}$ of the total frame time.
- **Input Latency:** UI interaction (if any) must not introduce jitter into the `core_pipeline` thread.
- **Resource Usage:** Minimal CPU/GPU overhead to ensure the host system remains responsive for other tasks.
