---
title: KVM Extension (Phase 2) — Epics & Stories
status: draft
created: 2026-07-04
based-on: prd-kvm-extension-2026-07-04, kvm-extension-architecture
---

# Epics & Stories — KVM Extension (Phase 2)

## Epic A: input_forwarder Crate Foundation
*Goal: Establish the new workspace crate and architecture for CH9329 serial communication.*

### Story A.0: Create Workspace Crate with Dependencies
**Priority:** P0 — Blocks all other KVM stories
**Description:** Add `input_forwarder` as a new workspace member alongside the existing 6 crates. Configure Cargo.toml with required dependencies and ensure it compiles within the containerized build environment.
**Acceptance Criteria:**
- `input_forwarder` appears in workspace root `[workspace]` members list
- Dependencies declared: `serialport`, `crossbeam-channel`, `log`, `serde`, `chrono`
- Crate compiles cleanly: `cargo check --package input_forwarder` passes in container
- No circular dependencies with existing crates (windowing, cli_interface, device_manager, project-x-types, project-x-config)
- `src/lib.rs` exports a minimal public API stub that can be wired into the CLI entry point later

**Files to Touch:**
- Root `Cargo.toml` — add `input_forwarder` to members
- Create `input_forwarder/Cargo.toml` — dependencies
- Create `input_forwarder/src/lib.rs` — module declarations
- Create `input_forwarder/src/protocol.rs` — CH9329 protocol constants
- Create `input_forwarder/src/worker.rs` — worker thread entry point
- Create `input_forwarder/src/commands.rs` — command types and mpsc message definitions

### Story A.1: CH9329 Protocol Implementation
**Priority:** P0 — All KVM functionality depends on correct protocol
**Description:** Implement the CH9329 framed packet protocol based on the research document. This includes packet construction, checksum calculation, ACK parsing, and error detection.
**Acceptance Criteria:**
- `protocol.rs` defines constants: HEAD (`0x57, 0xAB`), ADDR, baud rate (115200 default), serial config (8N1)
- Packet builder constructs valid frames with correct checksum (sum of HEAD + ADDR + CMD + LEN + DATA mod 256)
- ACK parser recognizes success (`CMD | 0x80`) and error (`CMD | 0xC0`) responses
- Frame template struct holds all fields and supports serialization to byte array
- Unit test: construct a SEND_KB_GENERAL_DATA packet and verify checksum matches expected value
- Unit test: parse an ACK response and distinguish success from error

**Files to Touch:**
- `input_forwarder/src/protocol.rs` — protocol constants, packet builder/parse

### Story A.2: Worker Thread + Command Queue Architecture
**Priority:** P0 — Threading model must prevent serial I/O from blocking video pipeline
**Description:** Implement the dedicated worker thread pattern using crossbeam channels. The worker owns the serial port connection and processes a queue of commands sent from the egui event loop (via cli_interface).
**Acceptance Criteria:**
- Worker thread runs independently of main/event loop thread
- Commands queued via `mpsc::Sender<Command>` from external code
- Worker loops: receive command → send packet → wait for ACK → process response → repeat
- Command enum variants: `SendKeys { modifiers, keys }`, `SendMouse { buttons, dx, dy, wheel }`, `ToggleForward(bool)`, `Disconnect`, `Shutdown`
- Shutdown signal stops worker thread cleanly (no hanging threads on app exit)
- Worker errors (serial port disconnected, ACK timeout) sent back via a separate error channel or logged
- No blocking I/O on the main/event loop thread

**Files to Touch:**
- `input_forwarder/src/worker.rs` — Worker struct, run loop, command handling
- `input_forwarder/src/commands.rs` — Command enum, mpsc channel definitions

---

## Epic B: Keyboard Forwarding
*Goal: Enable keyboard input forwarding from Project X to target via CH9329.*

### Story B.0: Keycode Mapping Table
**Priority:** P0 — Required for all keyboard functionality
**Description:** Build the comprehensive keycode mapping table converting egui key codes to USB HID Boot Keyboard scan codes. This static lookup covers ~120+ entries for standard keys, modifiers, and function keys.
**Acceptance Criteria:**
- Mapping table includes all letters (a-z/A-Z), numbers (0-9/!@#$%^&*()), function keys (F1-F12), navigation keys (Arrow keys, Home, End, PageUp, PageDown, Insert, Delete)
- Modifier mapping covers LeftCtrl, RightCtrl, LeftShift, RightShift, LeftAlt, RightAlt, LeftGUI, RightGUI
- Special keys included: Enter, Escape, Backspace, Tab, Space, CapsLock, NumLock, ScrollLock
- Dead/unknown egui keys gracefully handled (mapped to 0x00, no error)
- Mapping is a static `const` array or compile-time construct — zero runtime overhead
- Unit test: verify mapping for at least 20 representative keys matches USB HID specification

**Files to Touch:**
- `input_forwarder/src/protocol.rs` — add keycode_mapping function or const

### Story B.1: Keyboard Report Construction & Transmission
**Priority:** P0 — Builds on the mapping table to send actual keyboard input
**Description:** Implement the keyboard report builder that takes egui key events, looks up scan codes via the mapping table, and constructs valid 8-byte HID keyboard reports for transmission via SEND_KB_GENERAL_DATA (0x02).
**Acceptance Criteria:**
- 8-byte report structure: `[modifier_byte, reserved(0x00), key0, key1, key2, key3, key4, key5]`
- Up to 6 simultaneous keys supported (standard USB HID Boot Keyboard capability)
- Modifier byte correctly encodes all 8 modifier positions (bit 0 = LeftCtrl, bit 2 = LeftShift, etc.)
- When more than 6 keys pressed simultaneously, only the first 6 are included (graceful drop)
- Key press → send report; key release → send report with all-zeroed key bytes (but preserve modifiers)
- Uses worker's mpsc channel for async transmission — non-blocking from egui event loop
- Toggle-off automatically sends a "release all" report to clear any stuck keys on target

**Files to Touch:**
- `input_forwarder/src/worker.rs` — add keypress/keyup handler methods
- `input_forwarder/src/commands.rs` — keyboard command variants

---

## Epic C: Mouse Forwarding (Relative Mode)
*Goal: Enable mouse input forwarding via CH9329 using relative coordinate deltas.*

### Story C.0: Relative Mouse Report Construction
**Priority:** P0 — Core mouse functionality for KVM
**Description:** Implement the relative mouse report builder that converts egui mouse events into 5-byte HID mouse reports for transmission via SEND_MS_REL_DATA (0x05). Position deltas are clamped to signed byte range (-127 to +127).
**Acceptance Criteria:**
- 5-byte report structure: `[0x01, buttons_byte, dx_signed, dy_signed, wheel_signed]`
- Button encoding: bit 0 = left (1), bit 1 = right (2), bit 2 = middle (4)
- dx/dy clamped to range -127..+127 using `saturating_sub` or manual bounds check
- Scroll wheel supports positive (forward) and negative (backward) values
- No movement report sent when dx=0, dy=0, wheel=0 AND buttons unchanged
- Uses worker's mpsc channel for async transmission — non-blocking from egui event loop
- Unit test: construct mouse reports and verify button encoding and delta clamping

**Files to Touch:**
- `input_forwarder/src/worker.rs` — add mouse report builder

### Story C.1: egui Mouse Event Interception
**Priority:** P1 — Requires integration with existing windowing/event loop code
**Description:** Wire up mouse event interception in the winit event handler. Forward events to the input_forwarder when KVM is active and the Project X window has focus. Handle relative mode cursor positioning.
**Acceptance Criteria:**
- Mouse move events are intercepted only when KVM forwarding is active AND window has focus
- Left/right click events forwarded regardless of focus state (when active)
- Scroll wheel events forwarded regardless of focus state (when active)
- egui consumes keyboard input normally; mouse forwarding happens in parallel when KVM enabled
- Cursor position tracking maintained for relative movement calculation

**Files to Touch:**
- `windowing/src/window.rs` — add mouse event interception (may need access to input_forwarder sender)
- Possibly: `cli_interface/src/main.rs` — pass input_forwarder Sender to window handler

---

## Epic D: Toggle Control System
*Goal: Implement the triple-Ctrl toggle gesture that enables/disables input forwarding.*

### Story D.0: Triple-Ctrl Gesture Detection
**Priority:** P0 — Core user-facing control mechanism
**Description:** Implement the toggle gesture detection system: three separate Ctrl key-down events within a configurable time window (default 1 second). Only triggers when the Project X window has focus.
**Acceptance Criteria:**
- Detects three distinct Ctrl key-down events (not holding Ctrl down)
- Time window defaults to 1.0 seconds but is configurable via `kvm.toggle_window` in config.yaml
- If the third Ctrl press occurs outside the time window, the counter resets
- Only triggers when Project X window has focus (winit WindowEvent::Focused(true))
- Both LeftCtrl and RightCtrl count toward the gesture (pressing either one contributes)
- Gesture detection does not block egui keyboard processing — the event still reaches normal handlers
- State transitions: passive → active, active → passive (cycling toggle)

**Files to Touch:**
- `input_forwarder/src/toggle.rs` — new file for gesture detection logic
- Possibly: `windowing/src/window.rs` — forward focus events to toggle system

### Story D.1: Toggle State Machine
**Priority:** P0 — Manages KVM active/passive state
**Description:** Implement the internal state machine that tracks KVM forwarding status (passive vs. active) and triggers appropriate actions on state change.
**Acceptance Criteria:**
- State enum: `KvmState::Passive` → `KvmState::Active` → `KvmState::Passive`
- Passive: CH9329 connected, no input forwarded
- Active: CH9329 connected, input forwarded
- On Passive→Active transition: send acknowledgment to overlay (for UI indicator)
- On Active→Passive transition: send "release all keys" report immediately (safety net)
- State persisted per-target (target A can be active while target B is passive)
- State accessible via a simple getter for egui event handlers

**Files to Touch:**
- `input_forwarder/src/lib.rs` — add KvmState enum, state tracking
- `input_forwarder/src/worker.rs` — integrate with worker's forwarding logic

---

## Epic E: UI Feedback & Indicators
*Goal: Provide clear visual feedback for toggle states and connection status.*

### Story E.0: Toggle Indicator Overlay
**Priority:** P1 — Enhances user confidence in KVM state
**Description:** Implement a brief overlay indicator that appears when the toggle gesture changes KVM state (passive → active or active → passive). Non-blocking, auto-dismisses after ~1 second.
**Acceptance Criteria:**
- Overlay text: "KVM Active" (green) or "KVM Passive" (yellow/amber) — color TBD but distinct
- Positioned center-top of the overlay (consistent with existing feed flash behavior)
- Fades in over 50ms, visible for ~1000ms, fades out over 200ms (or instant dismiss per MVP design decisions)
- Does NOT block video rendering or cause frame stutter
- Triggers only on toggle state changes (not on every keystroke/mouse movement)
- Works correctly when switching between KVM-enabled and see-only targets

**Files to Touch:**
- `windowing/src/overlay.rs` — add indicator draw logic
- `windowing/src/window.rs` — trigger indicator on toggle event

### Story E.1: Connection Status Display
**Priority:** P2 — Optional but helpful for debugging
**Description:** Implement a persistent or transient connection status indicator showing CH9329 connectivity state and current KVM mode.
**Acceptance Criteria:**
- Shows one of: "Connected", "Disconnected", "Connecting...", "Error"
- Updates when worker thread reports serial port changes
- Non-blocking — does not disrupt video feed
- Optional — can be implemented after Story E.0

**Files to Touch:**
- `windowing/src/overlay.rs` — add connection status indicator

---

## Epic F: Configuration Integration & Per-Target KVM State
*Goal: Enable per-target KVM configuration via YAML config file.*

### Story F.0: KVM Config Schema in project-x-config
**Priority:** P0 — Required for all other KVM features to function
**Description:** Extend the `project-x-config` crate to parse a `kvm` block from each target's YAML entry. Define the schema with all configurable fields.
**Acceptance Criteria:**
- New config struct: `KvmConfig { enabled: bool, serial_port: Option<String>, baud_rate: u32, toggle_window: f64, default_mode: String }`
- Optional block — if absent or missing from YAML, target is "see-only" (same as `enabled: false`)
- `enabled: true` → CH9329 port opened at startup, toggle gesture active
- `enabled: false` or missing → CH9329 never opened
- Default values enforced in code when not specified in config: baud_rate=115200, toggle_window=1.0s, default_mode="relative"
- Config loading uses existing `serde_yaml_ng` pattern from `project-x-config/src/config.rs`
- Updated sample_config.yaml to include a KVM-enabled target example

**Files to Touch:**
- `project-x-config/src/config.rs` — add KvmConfig struct
- `sample_config.yaml` — add KVM-enabled target entry with comments

### Story F.1: Per-Target CH9329 Connection Management
**Priority:** P0 — Required for FR3 and FR9 (per-target independent KVM state)
**Description:** Wire up per-target CH9329 connection management. When user switches targets, establish/disconnect serial port based on the target's `kvm.enabled` setting.
**Acceptance Criteria:**
- On startup: open CH9329 port for each KVM-enabled target (up to 1 concurrent connection — or implement per-target if multiple ports are configured)
- On target switch via numeric keys (0-9): disconnect previous target's serial if needed, connect new target's serial if KVM enabled
- If target has no CH9329 configuration: no error, no connection attempt — just display video
- Serial port path read from config: `/dev/serial/by-id/` symlinks preferred over raw paths
- Baud rate configurable per-target (default 115200)
- Connection errors handled gracefully — do not crash the application

**Files to Touch:**
- `input_forwarder/src/lib.rs` — add per-target connection management
- Possibly: `device_manager/src/discovery.rs` — extend device enum to include CH9329 serial ports

---

## Epic G: Error Handling & Resilience
*Goal: Ensure KVM errors do not crash the application or disrupt the video pipeline.*

### Story G.0: Structured Error Types for input_forwarder
**Priority:** P0 — Required by architecture invariants (input_forwarder exempt from `panic = "abort"`)
**Description:** Define structured error types for all failure modes in the input_forwarder crate. Replace any use of `.unwrap()` with Result-returning functions.
**Acceptance Criteria:**
- Error enum: `KvmError::SerialPort(serialport::Error)`, `KvmError::Timeout`, `KvmError::AckError(u8)`, `KvmError::ProtocolInvalid`
- All public API methods return `Result<T, KvmError>`
- Worker thread catches internal errors and logs them instead of panicking
- No `.unwrap()` calls in input_forwarder crate (audit with `cargo clippy -- -D warnings`)
- Error descriptions include actionable guidance (e.g., "serial port not found: /dev/serial/by-id/... — verify CH9329 is connected")

**Files to Touch:**
- `input_forwarder/src/error.rs` — KvmError enum
- All existing files in input_forwarder — replace unwrap() with Result propagation

### Story G.1: Serial Port Disconnection Detection + Auto-Reconnect
**Priority:** P1 — Critical for real-world reliability
**Description:** Implement detection of CH9329 serial port disconnection (via worker thread error) and initiate automatic reconnection attempts when the port becomes available again.
**Acceptance Criteria:**
- Worker detects disconnection via serialport write/read error or `is_open()` returning false
- On disconnect: set forwarding to passive state, log error, send notification to overlay
- Attempt reconnection every 5 seconds (configurable) if port path still exists in filesystem
- If reconnection succeeds: transition back to previous state (active or passive), log success
- If port is physically removed and later reconnected: detect new device enumeration event and attempt connection
- Video pipeline continues uninterrupted during disconnect/reconnect cycles
- Maximum 3 consecutive retry failures before giving up (wait for manual intervention or full reconnect)

**Files to Touch:**
- `input_forwarder/src/worker.rs` — add reconnect loop logic
- `input_forwarder/src/lib.rs` — error reporting integration

### Story G.2: Distro-Aware Permission Handling
**Priority:** P1 — Prevents first-run KVM failure
**Description:** At startup, probe the target distro to determine the correct dialout group (dialout on Debian/Ubuntu, uucp on Arch) and suggest the appropriate group if permission is denied.
**Acceptance Criteria:**
- Probe `/etc/group` for presence of `dialout` or `uucp` groups
- If CH9329 port access is denied: check which group the current user belongs to
- Display clear overlay message: "Permission denied. Add your user to the 'uucp' group and re-login."
- No automated group modification in Phase 2 (documentation only)
- Error message includes both the group suggestion and steps to apply the change
- Works correctly on Arch Linux (uucp), Debian/Ubuntu (dialout), and other distros

**Files to Touch:**
- `input_forwarder/src/worker.rs` — add permission check logic
- Optionally: `input_forwarder/src/error.rs` — add permission-specific error variant

---

## Execution Order Diagram

```
Phase 2 KVM Epics Execution
├── Sprint 1: Foundation [P0, ~8-12 hours]
│   ├── A.0 Create workspace crate (3-4h)
│   ├── A.1 CH9329 protocol implementation (2-3h)
│   └── A.2 Worker thread + command queue (3-5h)
│       ↓ Foundation complete, can start writing commands
│
├── Sprint 2: Keyboard [P0, ~6-8 hours]
│   ├── B.0 Keycode mapping table (2-3h)
│   └── B.1 Keyboard report construction & transmission (4-5h)
│       ↓ Keyboard forwarding working in passive mode
│
├── Sprint 3: Mouse [P0+P1, ~6-8 hours]
│   ├── C.0 Relative mouse report construction (3-4h)
│   └── C.1 egui mouse event interception (3-4h)
│       ↓ Keyboard + mouse forwarding functional
│
├── Sprint 4: Toggle Control [P0, ~4-6 hours]
│   ├── D.0 Triple-Ctrl gesture detection (2-3h)
│   └── D.1 Toggle state machine (2-3h)
│       ↓ Passive→Active toggle working
│
├── Sprint 5: Configuration & Per-Target [P0, ~6-8 hours]
│   ├── F.0 KVM config schema in project-x-config (3-4h)
│   └── F.1 Per-target CH9329 connection management (3-4h)
│       ↓ Full KVM system operational
│
├── Sprint 6: UI Feedback [P1, ~3-5 hours]
│   ├── E.0 Toggle indicator overlay (2-3h)
│   └── E.1 Connection status display (1-2h)
│       ↓ User-facing polish complete
│
└── Sprint 7: Error Handling & Resilience [P0+P1, ~6-8 hours]
    ├── G.0 Structured error types (2-3h)
    ├── G.1 Serial port disconnect detection + auto-reconnect (3-4h)
    └── G.2 Distro-aware permission handling (1-2h)
        ↓ Production-ready KVM system
```

## Recommended Sprint Plan

| Sprint | Epics | Est. Hours | Goal |
|--------|-------|------------|------|
| **Sprint 1** | A.0, A.1, A.2 | 8-12 | Crate foundation — can send serial packets |
| **Sprint 2** | B.0, B.1 | 6-8 | Keyboard forwarding (toggle-on types keys) |
| **Sprint 3** | C.0, C.1 | 6-8 | Mouse forwarding (toggle-on moves mouse) |
| **Sprint 4** | D.0, D.1 | 4-6 | Toggle control works — user can enable/disable |
| **Sprint 5** | F.0, F.1 | 6-8 | Full integration — config-driven per-target KVM |
| **Sprint 6** | E.0, E.1 | 3-5 | UI feedback — indicators and status display |
| **Sprint 7** | G.0, G.1, G.2 | 6-8 | Error handling — resilient in production |

**Total: ~39-55 hours across 7 sprints.**

## Story Complexity Estimate

| Story | Est. Hours | Complexity | Dependencies |
|-------|------------|------------|--------------|
| A.0 Create workspace crate | 3-4 | Low (scaffolding) | None |
| A.1 CH9329 protocol impl | 2-3 | Low (copy from research docs) | None |
| A.2 Worker thread + cmd queue | 3-5 | Medium (threading model) | A.1 |
| B.0 Keycode mapping table | 2-3 | Low (static lookup table) | A.0 |
| B.1 Keyboard report & tx | 4-5 | Medium (report construction) | A.2, B.0 |
| C.0 Relative mouse report | 3-4 | Medium (delta calculation + clamping) | A.2 |
| C.1 egui mouse interception | 3-4 | Medium (integration with windowing) | A.2, C.0 |
| D.0 Triple-Ctrl gesture | 2-3 | Low-Medium (event detection logic) | A.2 |
| D.1 Toggle state machine | 2-3 | Medium (state transitions + safety net) | D.0 |
| E.0 Toggle indicator overlay | 2-3 | Low-Medium (egui overlay) | D.1 |
| E.1 Connection status display | 1-2 | Low (simple text update) | A.2, G.1 |
| F.0 KVM config schema | 3-4 | Low (extend existing pattern) | None |
| F.1 Per-target connection mgmt | 3-4 | Medium (per-target state tracking) | F.0, A.2 |
| G.0 Structured error types | 2-3 | Low-Medium (audit all unwraps) | All other stories |
| G.1 Serial disconnect + reconnect | 3-4 | Medium (async reconnection loop) | A.2 |
| G.2 Distro-aware permissions | 1-2 | Low (simple group probe) | F.0 |

---

*Epics & Stories created 2026-07-04 based on KVM Extension PRD v1 and Architecture Spine.*
