---
title: PRD — Pouncelot KVM Extension (Phase 2)
status: draft
created: 2026-07-04
updated: 2026-07-04
version: 1.0
author: Ant (Product), Winston (Architecture)
based-on: Pouncelot Product Brief (_bmad-output/initiative-kvm-extension/brief-test2-2026-07-04/brief-test2-2026-07-04.md)
type: prd
---

# PRD: Pouncelot KVM Extension (Phase 2)

## 1. Document Purpose

This PRD defines the scope, requirements, and constraints for **Phase 2** of Pouncelot: extending the existing V4L2 video capture utility into a KVM system that provides both visual output and input control to remote targets from a single physical control station.

Phase 2 is strictly limited to KVM functionality. Deferred items from the original MVP PRD (Interactive Configuration Mode, System Tray/daemon integration, Preview System, A/V sync, stale symlink fallback) are **not** part of this phase. They remain parked.

**Audience:** PM (Ant), Architect (Winston), Implementation team (Amelia). All downstream planning (architecture spike, epics/stories) derives from this document.

---

## 2. Vision

Pouncelot is a Linux desktop utility that lets a **Hardware Specialist** see and control remote machines from a single physical control station. The control station receives video input from the target via a V4L2 capture card, and sends keyboard/mouse input back to the target via a CH9329 serial HID bridge. Where the CH9329 is not available, Pouncelot continues to function as a high-fidelity monitoring tool — see only.

This is **not** a software KVM (like Synergy or Barrier) that shares input over a network. Pouncelot's control station is physically co-located with both the target's video output and its HID input path, giving it tight latency characteristics and direct hardware access that purely software solutions cannot match.

**Why this matters:** Hardware Specialists routinely operate multiple machines (embedded targets, headless servers, VMs) and need to switch between monitoring and active control without context loss. Existing software KVMs require network connectivity to the target; many targets (BIOS/UEFI environments, air-gapped systems, embedded development boards) have no network interface or remote access available. Pouncelot fills the gap by leveraging the physical capture card as a one-way video link and adding a cheap serial HID bridge for the return path.

---

## 3. Target User

**Hardware Specialist** — unchanged from MVP (Prism / Mary). Technical professionals and developers who need to monitor and operate external hardware on super-ultrawide monitors. They value low-latency, reliability, and direct keyboard/mouse control without intermediaries.

This user is already familiar with Pouncelot's overlay UI, keyboard-driven navigation, and multi-target device management from the MVP. Phase 2 extends their existing mental model — they don't need to learn a new paradigm, just opt into control mode on demand.

---

## 4. User Journeys

### 4.1 Primary Journey: See and Control

**Scenario:** Ant boots Pouncelot, selects a target, and wants to type commands into it.

1. **Boot** — Ant launches Pouncelot. The overlay displays video from the selected target (already configured in `~/.config/pouncelot/config.yaml`).
2. **Observe** — Ant sees the target's screen (BIOS menu, login prompt, or running desktop). No input is forwarded yet; KVM is passive by default.
3. **Enable control** — Ant presses the toggle gesture (triple-Ctrl within configurable time window, default 1 second). The overlay shows a brief indicator that forwarding is active. Keyboard and mouse input now reaches the target.
4. **Work on target** — Ant types, clicks, navigates — all input flows through CH9329 to the target. Mouse movement uses relative deltas (dx/dy) as default. Keyboard includes all standard keys and modifiers.
5. **Release control** — At any point, Ant presses the toggle gesture again. Input returns to the control station. The overlay shows a brief indicator that forwarding is disabled (passive). The CH9329 connection remains open; only input forwarding stops.
6. **Switch targets** — Ant cycles to another target using numeric keys (`0-9`) or sequential cycling (`-`, `_`, `=`, `+`). If the new target has no CH9329 configured, Pouncelot continues in "see only" mode (no connection attempt to a non-existent serial port). Ant can still toggle control on any target that has KVM enabled.

**Key design principle:** Control is always opt-in and togglable. The user never loses the ability to take back control of their own machine.

### 4.2 Edge Case: Target Without CH9329

**Scenario:** Ant cycles to a target configured as "see only" (no KVM, no CH9329 serial port).

- Pouncelot displays video normally.
- The overlay shows an informational indicator that KVM is unavailable for this target.
- Toggling the control gesture has no effect (passive state enforced).
- No error, no crash, no connection attempt.

### 4.3 Edge Case: Serial Port Disconnected During Use

**Scenario:** Ant is in control mode, actively forwarding input. The CH9329 module is disconnected (accidental USB disconnect, power cycle of target).

- Pouncelot detects the serial port disconnection (via worker thread error).
- Input forwarding stops automatically.
- Overlay shows an error indicator ("CH9329 disconnected").
- If the CH9329 is reconnected, Pouncelot attempts to auto-reconnect (with clear success/failure feedback).
- Video feed continues uninterrupted.

---

## 5. Functional Requirements

### 5.1 Must Have

| FR | Description |
|----|-------------|
| **FR1** | Forward keyboard input from Pouncelot to target via CH9329 serial HID bridge. Support all standard USB HID Boot Keyboard keys (A-Z, 0-9, function keys, navigation keys, symbols) and all modifiers (LeftCtrl, LeftShift, LeftAlt, LeftGUI, RightCtrl, RightShift, RightAlt, RightGUI). |
| **FR2** | Forward mouse input using **relative mode** (dx/dy deltas) as the default. Support left/right click, scroll wheel, and movement. Relative mouse sends signed-byte deltas (-127 to +127) clamped to range. |
| **FR3** | KVM is per-target configurable: enabled (forward input when toggled on) or disabled (see only). Configuration stored in `pouncelot-config` crate under a `kvm` block in the target's YAML entry. |
| **FR4** | On startup without CH9329 present or configured, Pouncelot operates as a monitoring tool with no error and a non-blocking informational indicator that KVM is unavailable. |
| **FR5** | Modifier keys must work reliably for boot/login-screen scenarios (e.g., Ctrl+Alt+Del on Windows, Fn+Cmd+Esc on Mac). |
| **FR6** | KVM starts in a **passive** state: CH9329 connection is established at startup (if configured and port available), but input is NOT forwarded. User must explicitly enable forwarding. |
| **FR7** | A configurable toggle gesture (default: Ctrl held three times within a configurable time window, default 1 second) enables or disables input forwarding. The gesture only triggers when the Pouncelot window has focus. Once active, the same gesture toggles back to passive — enabling quick-release in emergencies. |
| **FR8** | On successful toggle-on (FR6→active), display a brief overlay indicator confirming forwarding is active. On toggle-off (active→passive), display a brief overlay indicator confirming forwarding stopped. Indicators are non-blocking and auto-dismiss. |
| **FR9** | Support switching between configured targets seamlessly: KVM per-target state is independent (target A can be "KVM enabled," target B "see only"). No connection attempt is made for targets without CH9329 configuration. |

### 5.2 Nice to Have (if time permits)

| Feature | Notes |
|---------|-------|
| Multimedia keys (play/pause, volume up/down, brightness) | Forwarded via CH9329 `SEND_KB_MEDIA_DATA` command. Useful for media control on target. |
| Absolute coordinate mouse mode | Precise cursor placement for desktop OS targets. Toggle from relative → absolute if user prefers. |
| KVM connection status indicator | Persistent overlay indicator showing connected/disconnected/error state and current active target. |

---

## 6. Non-Functional Requirements

| NFR | Requirement |
|-----|-------------|
| **NFR1 — Latency** | Keyboard input latency (egui event → serial packet transmitted): ≤5ms at 115200 bps. Mouse position update latency: ≤10ms. These are significantly lower than the existing video pipeline latency targets because HID packets are small and don't require buffer allocation or GPU submission. |
| **NFR2 — Platform Coverage** | Keyboard + mouse must work on BIOS/UEFI boot screens, Windows login and desktop, Linux desktop (X11 and Wayland), and macOS. CH9329 emulates a standard USB HID Boot Keyboard and Mouse (compliant with USB HID Usage Tables). Validation on real hardware for each target platform is required before MVP sign-off. |
| **NFR3 — Reliability** | Serial port errors (disconnection, permission denied, busy) must not crash Pouncelot or disrupt the video pipeline. KVM errors handled gracefully with clear overlay messages and auto-reconnect attempts on port re-availability. The existing `panic = "abort"` profile does NOT apply to the input_forwarder module — structured error handling (Result/Err variants) is appropriate here. Permission detection at startup probes the target distro (dialout on Debian/Ubuntu, uucp on Arch, etc.) and suggests the correct group if access fails. |
| **NFR4 — Extensibility** | Architecture must support future extension points: password manager credential injection, AI agent see-and-control pipelines, multi-target expansion (multiple capture cards + multiple CH9329 devices). The `input_forwarder` crate exposes a clean trait/adapter interface for custom HID report types. |

---

## 7. Technical Constraints

### 7.1 Architecture Decisions (inherited from MVP)

| Decision | Status | Notes |
|----------|--------|-------|
| Language: Rust 2021, Cargo workspace | ✅ Inherited | Existing 6-crate structure maintained. |
| Containerized build (Makefile) | ✅ Inherited | `make check` / `make test` — no host toolchain changes. |
| Modular crate separation | ✅ Inherited | New KVM functionality requires a new crate (`input_forwarder`). |
| `panic = "abort"` profile | ⚠️ Modified | Does NOT apply to input_forwarder module (structured error handling required). All other modules retain the policy. |

### 7.2 New Component: `input_forwarder` Crate

**Placement:** New workspace member at project root (alongside existing crates: core_pipeline, cli_interface, device_manager, pouncelot-types, windowing, pouncelot-config).

**Purpose:** KVM functionality — CH9329 serial communication, command queue management, keyboard/mouse forwarding.

**Dependencies:**
- `serialport` — blocking I/O on dedicated worker thread
- `crossbeam` — mpsc channels for command queue (shared pattern with existing pipeline)
- Conditional: `evdevil` — only if physical device (evdev) forwarding is added later; not part of MVP

**Threading model:** Dedicated worker thread owns the serial port. Commands queued via `mpsc::Sender<Command>` from egui event handlers. Worker runs send/ACK loop with timeout and retry. Serial I/O must NOT block the video pipeline.

**Integration points:**
- Intercepts egui events in winit event loop (when egui is not consuming keyboard input)
- Wired up from `cli_interface` binary entry point alongside existing device management
- Configuration loaded from `pouncelot-config` crate

### 7.3 CH9329 Protocol (from research)

The CH9329 communicates via framed serial packets:

```
┌──────┬──────┬──────┬────────┬───────────────┬──────────┐
│ HEAD │ ADDR │  CMD │ LEN    │ DATA (0-64)   │ SUM      │
│57 AB │ 1B  │ 1B  │ 1B     │ N bytes        │ 1B      │
└──────┴──────┴──────┴────────┴───────────────┴──────────┘
```

**Key commands for KVM:**
- `SEND_KB_GENERAL_DATA` (0x02): 8-byte HID keyboard report `[modifier, reserved, key0..key5]`
- `SEND_MS_REL_DATA` (0x05): 5-byte relative mouse `[0x01, buttons, dx, dy, wheel]`
- ACK: CMD | 0x80 on success; CMD | 0xC0 on error

**Serial configuration:** 115200 bps default (8N1), device path via `/dev/serial/by-id/` symlinks.

---

## 8. Configuration Schema

KVM settings reside in the existing YAML config file (`~/.config/pouncelot/config.yaml`) under each target's entry:

```yaml
targets:
  - name: "Target-1"
    capture_card: "/dev/v4l/by-id/usb-XXXX_capture"
    kvm:
      enabled: true
      serial_port: "/dev/serial/by-id/usb-WCH_Ch9329_XXXXXXX-if00-port0"
      baud_rate: 115200
      toggle_window: 1.0          # seconds — time window for toggle gesture
      default_mode: "relative"    # "relative" or "absolute"
    display_resolution:
      width: 3840                  # needed only if/when absolute mouse mode is used
```

- `enabled: false` → see-only mode, CH9329 port never opened
- `enabled: true` → CH9329 connected at startup (passive), toggle gesture activates forwarding
- Missing `kvm` block → treated as see-only (same as enabled: false)

---

## 9. Risk Assessment

| Risk | Severity | Mitigation |
|------|----------|------------|
| **Protocol-level bugs** (frame corruption, checksum errors) that cause garbled keyboard input or stuck keys | High — could lock the user out of the target entirely | Real CH9329 hardware integration testing required. No unit tests can validate protocol correctness alone (learned from Story 12-4 frame dedup failure). Implement key-release safety net: auto-release all keys on toggle-off. |
| **Serial port permission failures** preventing connection | Medium — blocks KVM entirely for affected user | Distro-aware probe at startup (dialout/uucp) with clear error message in overlay and README documentation. No automated setup in Phase 2. |
| **Toggle gesture false positive** — accidental triple-Ctrl while typing | Medium — unexpectedly releases control mid-work | Configurable time window (default 1s); require three separate key-down events within the window, not just holding Ctrl. Provide visual confirmation overlay for each toggle state change. |
| **Mouse cursor drift on multi-monitor** — relative deltas accumulate error over long sessions | Low to Medium — acceptable for MVP per decision | Document as known limitation in README. Absolute mouse mode (Nice to Have) can mitigate when precise cursor placement is needed. |
| **CH9329 FIFO overflow** during rapid input bursts | Low — chip has ~16-byte FIFO buffer, but ACK wait time + retry handles overflows via timeout | Acceptable for MVP. Monitor in testing; escalate if reproducible with real hardware. |
| **Video pipeline disruption** from KVM threading errors | High — should never happen but must be guarded | Dedicated worker thread with mpsc channel ensures no blocking on video pipeline. Structured error handling (no panics) in input_forwarder module. |

---

## 10. Non-Goals (Explicitly Excluded)

The following items were identified as Phase 2 candidates in the MVP reconciliation but are **explicitly out of scope** for this PRD:

| Item | Reason |
|------|--------|
| Interactive Configuration Mode (`c` key) | Separate initiative; deferred until after KVM is stable |
| System Tray / Daemon Integration | Not needed for single-session desktop use case |
| Preview System during Configuration | Deferred with Interactive Config Mode |
| A/V Sync mechanism (FR12 gap from original PRD) | Audio passthrough works independently; sync is Phase 3+ |
| Stale symlink detection/fallback | Not a KVM concern; deferred |
| Audio module crash hardening (26 `.unwrap()` calls) | Out of scope; deferred |

---

## 11. Success Criteria

Phase 2 is considered successful when:

1. A Hardware Specialist can boot Pouncelot, select a CH9329-equipped target, toggle control on via triple-Ctrl, and type commands into the target (including modifier keys like Ctrl+Alt+Del).
2. Toggle-off returns control to the host machine immediately, verified in testing across BIOS, Windows login, Linux desktop, and macOS targets.
3. Targets without CH9329 configuration operate seamlessly in "see only" mode with no errors or connection attempts.
4. Serial port disconnection is detected and reported without crashing the video pipeline; reconnection restores KVM functionality.
5. Real CH9329 hardware integration testing passes on at least one representative target from each platform family (BIOS, Windows, Linux, macOS).

---

## 12. Dependencies

| Dependency | Status | Notes |
|------------|--------|-------|
| MVP Epics 1–12 | ✅ Complete | All existing functionality provides the baseline for KVM integration. |
| PRD v2 Reconciliation | ✅ Available | `_bmad-output/archive/prd-project-x-2026-05-22/prd-v2-reconciliation.md` |
| CH9329 Technical Research | ✅ Available | `_bmad-output/initiative-kvm-extension/research-ch9329-kvm-integration/research-ch9329-kvm-integration.md` |
| Existing Architecture (component strategy, epics list) | ✅ Available | `_bmad-output/initiative-capture-utility/` (component-strategy-capture-utility/, archive-v6/capture-utility-epics-list.md) |
| CH9329 Hardware Module | 🔄 Required for testing | User has a base CH9329 module; confirm availability before sprint starts. |
| Capture cards for target validation | 🔄 Required for testing | At least one working capture card needed per target platform family. |

---

## 13. Open Items (For Architecture Spike)

These are resolved at the PRD level but need technical deepening during architecture/solutioning:

1. **Keycode mapping** — Build `egui::Key` → USB HID scan code lookup table (~120+ entries for standard keys + modifiers). Decision: maintain in a static lookup table within the input_forwarder crate.
2. **Worker thread error recovery** — Define retry logic and exponential backoff for serial port reconnection. Decision: configurable timeout (100ms ACK wait), 3 retries before reporting error to overlay.
3. **Overlay indicator design** — Visual confirmation for toggle-on/toggle-off states. Decision: brief (1s) non-blocking overlay notification; text only ("KVM Active" / "KVM Passive"), icon TBD during UX review.

---

*PRD created 2026-07-04 based on Pouncelot Product Brief (v1). Draft — subject to PM review and architectural refinement.*
