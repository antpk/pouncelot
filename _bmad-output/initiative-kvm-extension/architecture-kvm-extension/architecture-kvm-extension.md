---
type: architecture
title: "Architecture Spine: KVM Extension (Phase 2)"
created: 2026-07-05
---

# Architecture Spine: KVM Extension (Phase 2)

**Project:** Pouncelot — CH9329 serial HID bridge for keyboard/mouse forwarding  
**Date:** 2026-07-05  
**Author:** Winston (Architecture)  
**Status:** draft  
**Version:** 1.0  

## Paradigm: Isolated Control Plane

The existing architecture treats video as a unidirectional hot path; KVM adds a **control plane** that must never interfere with it. The spine fixes invariants that keep the two planes isolated while allowing them to coexist within the same process.

---

## 1. Architecture Overview

Phase 2 adds one new crate — `input_forwarder` — to the existing 6-crate workspace, extending Pouncelot from a "see-only" monitoring tool into a full KVM (Keyboard-Video-Mouse) system. The CH9329 serial HID bridge provides bidirectional input; video continues flowing unidirectionally through the established V4L2 → FFmpeg → wgpu pipeline.

The `input_forwarder` crate owns all KVM concerns: serial port I/O, CH9329 protocol framing, keyboard/mouse command encoding, toggle gesture detection, and per-target control state. It communicates with the rest of the system through well-defined interfaces only — no shared mutable state between the video pipeline and KVM.

---

## 2. Existing Invariants (Ratified)

The following constraints from the MVP architecture are **retained unchanged**. They apply to all existing crates and are binding for Phase 2 implementation:

| # | Invariant | Scope | Source |
|---|-----------|-------|--------|
| **IR-01** | Rust 2021 Edition, Cargo workspace with centralized dependencies in `[workspace.dependencies]` | All crates | `Cargo.toml`, MVP Architecture |
| **IR-02** | Containerized build via Makefile — no host toolchain changes; `make check` / `make test` only | Build pipeline | AGENTS.md, project-context.md |
| **IR-03** | Strict crate separation with no circular dependencies | Workspace topology | MVP Architecture, component strategy |
| **IR-04** | `panic = "abort"` in release profile applies to all crates **except** `input_forwarder` | All existing crates | `Cargo.toml`, PRD §7.1 |
| **IR-05** | Crossbeam bounded channels for frame data flow between pipeline threads | `core_pipeline` | MVP Architecture, AD-Hybrid Threading |
| **IR-06** | Device paths use `/dev/v4l/by-id/` symlinks (not raw device nodes) | `device_manager`, config | Epic 3.1, delivery matrix FR7 |
| **IR-07** | Serial port paths use `/dev/serial/by-id/` symlinks (not `/dev/ttyUSB*`) | New: `input_forwarder` | PRD §7.3, research §5 |
| **IR-08** | All configuration via YAML in `~/.config/pouncelot/config.yaml`, parsed by `pouncelot-config` crate | Config subsystem | Epic 5.1, MVP Architecture AD-Configuration |
| **IR-09** | Windowing via winit + wgpu + egui on a decorationless window (X11 + Wayland) | `windowing` crate | Epic 6, PRD v2 reconciliation |
| **IR-10** | Single-process architecture — no daemon, no IPC, no UDS sockets | Entire project | PRD v2 reconciliation AD-IPC Pattern |

---

## 3. New Invariants

These constraints are specific to the KVM extension. They exist because two independent story teams building `input_forwarder` and `windowing`/`cli_interface` integration **could choose incompatibly** without them.

### 3.1 Crate Boundaries

| # | AD | Rule | Binds | Prevents |
|---|----|------|-------|----------|
| **AD-01** | New crate: `input_forwarder` at workspace root (alongside existing 6 crates) | A standalone workspace member; depends on `pouncelot-types` and `pouncelot-config`. Depends on `windowing` only through a thin trait interface (see AD-05). | Clear ownership of all KVM logic in one crate. Serial port dependency scoped to this crate alone. | Splitting CH9329 protocol across multiple crates, or embedding serial I/O in `device_manager` (wrong concern) or `windowing` (blocks video pipeline). |
| **AD-02** | No dependencies from existing crates on `input_forwarder` | One-way dependency: `cli_interface` → `input_forwarder`; all other crates remain unaware of KVM. | Backward compatibility — the MVP continues to build and run without any KVM code present. A user who configures KVM but doesn't have a CH9329 still gets "see-only" behavior with no errors. | Existing crates depending on `input_forwarder` at compile time, causing the KVM crate to be mandatory in all builds. |

### 3.2 Threading Model

| # | AD | Rule | Binds | Prevents |
|---|----|------|-------|----------|
| **AD-03** | Dedicated worker thread for serial I/O | `input_forwarder` creates one OS thread that owns the `serialport::Port` instance. The worker runs a send/ACK loop: send command frame → read response with configurable timeout (100ms default) → retry up to 3 times on ACK failure or error response. Commands arrive via `crossbeam::channel::mpsc` from any other thread. | Serial blocking I/O is entirely isolated from the video pipeline. A serial disconnect, permission error, or FIFO overflow in the worker never blocks frame rendering. | Blocking the winit event loop on serial write, or using the main thread for serial I/O — both would introduce jitter into video rendering. |
| **AD-04** | Structured error handling in `input_forwarder` | All serial operations return `Result<(), KvmError>`. Errors flow to the overlay layer through a non-blocking notification channel. The `panic = "abort"` profile does **not** apply to `input_forwarder`; use idiomatic `Result`/`Err` throughout. | Graceful degradation: a disconnected CH9329 shows an overlay error and stops forwarding — it never crashes the application or disrupts video. | Panic in the KVM path, per the PRD NFR3. The existing `panic = "abort"` profile remains for all other crates. |

### 3.3 Protocol and Data

| # | AD | Rule | Binds | Prevents |
|---|----|------|-------|----------|
| **AD-05** | CH9329 protocol framing in `input_forwarder` | All framed packets follow the exact format from research: `[HEAD(0x57, 0xAB), ADDR, CMD, LEN, DATA(0–64), SUM]`. Checksum is `(HEAD[0] + HEAD[1] + ADDR + CMD + LEN + all DATA bytes) mod 256`. Commands are encoded as `crossbeam::channel::mpsc::Sender<Command>`, where `Command` variants include keyboard press/release, mouse movement/buttons, and toggle state. | Protocol correctness — frame construction, byte order, and checksum are deterministic and testable in isolation. | Custom/invented framing format, incorrect checksum calculation (which causes silent protocol failures). |
| **AD-06** | Keycode mapping: egui `Key` → USB HID scan code | Maintain a static lookup table in `input_forwarder` mapping egui key codes to USB HID Boot Keyboard scan codes (~120+ entries for A-Z, 0-9, function keys, navigation keys, and all modifier bits). Unknown/unmapped egui keys are silently dropped. | Correct keyboard input reaches the target on all platforms (BIOS, Windows, Linux, macOS) via standard HID Boot Keyboard usage. | Hand-coded keycode conversions scattered across files, or missing key mappings that break boot/login-screen scenarios. |
| **AD-07** | Relative mouse as default; signed-byte deltas clamped to [-127, +127] | Mouse movement sends `[0x01 (marker), buttons, dx, dy, wheel]` via `SEND_MS_REL_DATA` (CMD 0x05). Out-of-range deltas are clamped (not wrapped). Scroll wheel uses signed byte. Absolute mouse coordinate mode is deferred to nice-to-have. | Predictable per-packet payload size; no buffer allocation on the hot path. | Variable-length mouse frames, unclamped deltas causing malformed packets that the CH9329 silently discards. |
| **AD-08** | Key-release safety net | On toggle-off (active → passive), `input_forwarder` sends a full key-release report (`[0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]`) to clear all held keys on the target before stopping forwarding. | Targets never see "stuck" modifier keys after the user toggles KVM off — critical for Ctrl+Alt+Del scenarios. | Keys left pressed on the target (the CH9329 does not auto-release; it faithfully echoes whatever report was last sent). |

### 3.4 Integration and Configuration

| # | AD | Rule | Binds | Prevents |
|---|----|------|-------|----------|
| **AD-09** | Per-target KVM config in `pouncelot-config` | KVM settings live under each target's YAML entry as a `kvm` block with fields: `enabled`, `serial_port`, `baud_rate`, `toggle_window` (seconds), `default_mode`. Missing `kvm` block or `enabled: false` = see-only mode — CH9329 port is never opened. | Configuration schema alignment between Phase 1 and Phase 2; clear defaults when KVM is absent from a target entry. | Ad-hoc configuration paths, or config that breaks backward compatibility with existing MVP YAML files (missing `kvm` block must not cause a parse error). |
| **AD-10** | Egui event interception in `windowing` crate | The winit event loop checks `ctx.wants_keyboard_input()`. When egui is **not** consuming keyboard input and KVM is active, `input_forwarder::KvmController` forwards the event. Mouse events are always forwarded to `input_forwarder` when KVM control is enabled (regardless of egui focus). | Input forwarding respects the existing egui interaction model — typing in an overlay text field does not reach the target machine. | Bypassing egui's input filter, causing keystrokes to both render in egui and forward to the target simultaneously. |
| **AD-11** | Toggle gesture: triple-Ctrl within configurable time window | Detect three separate `Ctrl` key-down events within `toggle_window` seconds (default 1.0s). The toggle only fires when the Pouncelot window has focus. Toggle state (passive ↔ active) is per-target and independent. Rapid repeated toggling is supported — each gesture flips state. | A single Ctrl press during normal typing does not toggle KVM. Clear, intentional control transitions with visual confirmation. | Accidental toggles from holding Ctrl or fast typing near a modifier key; global keyboard hook that fires outside the Pouncelot window. |
| **AD-12** | Wiring entry point: `cli_interface` binary | `input_forwarder::KvmController` is instantiated in `cli_interface`, initialized with config, and its `mpsc::Sender` is passed to the egui event loop via a callback/closure. The controller must be dropped cleanly before application exit; serial port must be closed. | Centralized lifecycle management — startup, toggle, disconnect, reconnect, and shutdown all flow through `cli_interface`. | Leaking the serial port handle, or creating multiple `KvmController` instances (which would cause "port busy" errors). |

### 3.5 Latency and Testing

| # | AD | Rule | Binds | Prevents |
|---|----|------|-------|----------|
| **AD-13** | Latency budgets independent of video pipeline | Keyboard: ≤5ms from egui event to serial byte transmitted. Mouse update: ≤10ms. These are measured end-to-end within `input_forwarder` only (event capture → command queue → worker send → ACK), with no interaction with frame buffers or GPU submission. | Latency measurement for KVM does not use video telemetry infrastructure; they are separate concerns. | Blurring the latency budget with video pipeline metrics, or allowing the serial write to block within the 5ms budget (e.g., waiting on a full channel). |
| **AD-14** | Real hardware required for protocol validation | Unit tests can validate checksum calculation, frame construction, and keycode lookup tables. Protocol-level correctness (ACK timing, FIFO behavior, multi-byte responses) requires real CH9329 hardware and must be validated on at least one representative target per platform family (BIOS/UEFI, Windows, Linux desktop, macOS) before MVP sign-off. | No false confidence from unit-only tests — the Story 12-4 frame-dedup failure taught that protocol bugs are invisible to software-only testing. | Shipping KVM functionality validated solely by mock/unit tests without any real CH9329 integration test. |

---

## 4. Component Diagram

```
┌───────────────────────────────────────────────────────────────────┐
│                         Pouncelot Workspace                        │
│                                                                    │
│  ┌──────────────┐    ┌──────────────┐    ┌───────────────────┐   │
│  │ pouncelot-    │    │ pouncelot-   │    │ core_pipeline     │   │
│  │ types        │◄───┤ config       │    │                   │   │
│  │              │    │              │    │ V4L2 → FFmpeg     │   │
│  └──────┬───────┘    └──────┬───────┘    │ → YUV → wgpu      │   │
│         │                   │            └────────┬────────────┘   │
│         │                   │                     │                │
│         │              ┌────┴─────┐          ┌────┴─────┐         │
│         │              │ cli_     │          │ windowing│         │
│         │              │ interface│          │ crate    │         │
│         │              │ (binary) │◄────────►│ (winit + │         │
│         │              └────┬─────┘          │  wgpu +  │         │
│         │                   │                │  egui)   │         │
│         │                   │                └────┬─────┘         │
│         │                   │                     │               │
│         │              ┌────┴─────────────────────┤               │
│         │              │                           │ egui          │
│         │              │         input_forwarder   │ events        │
│         │              │           crate (new)     │ (keys/mouse)  │
│         │              │                           │               │
│         │              │  KvmController            │               │
│         │              │    │                      │               │
│         │              │  mpsc::Sender<Command>    │               │
│         │              │    │           ┌───────────┤               │
│         │              │    ▼           │  Worker   │               │
│         │              │  Command Q     │  thread   │               │
│         │              │  (crossbeam)   │           │               │
│         │              │                │ serial:  │               │
│         │              │                │ send/    │               │
│         │              │                │ ACK loop │               │
│         │              │                └────┬─────┘               │
│         │              │                     │                    │
│         │              └─────────────────────┘                    │
│         │                                                    /dev/serial/by-id/<CH9329>  │
│         └────────────────────────────────────────────────────────────────────────────────┘
│                                                                    │
│  device_manager ─── V4L2 devices (/dev/v4l/by-id/*)                │
│  (unchanged, not shown in detail above — continues monitoring)     │
└───────────────────────────────────────────────────────────────────┘

Dependency direction:
  cli_interface     → input_forwarder (wiring, controller lifecycle)
  windowing         → input_forwarder (event forwarding to KvmController)
  input_forwarder   → pouncelot-types (shared types), pouncelot-config (KVM config schema)
  All other crates → NO dependency on input_forwarder (backward compatible)

Data flow:
  Egui event → windowing checks ctx.wants_keyboard_input()
    → if KVM active and egui not consuming → KvmController::send(Command)
    → mpsc channel → worker thread → serialport::write(frame) → CH9329 → Target PC (USB HID)

  CH9329 response ← worker thread reads ACK/error ← serialport::read()
```

---

## 5. Threading Model Detail

```
                  ┌─────────────────────────────────────┐
                  │       cli_interface (main thread)    │
                  │  KvmController::new(port_config)     │
                  │  spawns worker thread                │
                  │  returns Sender<KvmCommand>          │
                  └──────────────┬──────────────────────┘
                                 │ mpsc::Sender<Command>
                                 ▼
         ┌─────────────────────────────────────────────┐
         │          Worker Thread (1 OS thread)         │
         │                                              │
         │  loop:                                       │
         │    cmd = command_rx.recv()                   │
         │    frame = encode_frame(cmd)                 │
         │    port.write(frame.bytes())                 │
         │    (5ms–20ms serial write, blocking on port) │
         │    response = read_ack(timeout_ms=100)       │
         │    match response {                          │
         │      ACK    → Ok(()),                        │
         │      ERROR  → notify_overlay(err),           │
         │      TIMEOUT→ retry(remaining=3),            │
         │                                 ↓ exhausted  │
         │                                  notify_   │
         │                                  overlay     │
         └──────────────────────────────────────────────┘
                  ▲              │
                  │              ▼
             mpsc::Receiver  serialport::Port
                               (owned by worker)
```

**Key constraints:**
- The worker thread is the **sole owner** of the serial port. No other thread opens or reads it.
- Command channel uses `crossbeam::channel::mpsc` (same pattern as the frame pipeline). If the sender end is dropped (controller shutdown), `recv()` returns `Err`, and the loop exits cleanly.
- The worker **blocks on serial I/O** — this is intentional and safe because it runs on an isolated thread. It never blocks the main windowing/event loop.
- ACK read timeout is 100ms (configurable). After 3 failed retries (timeout or error response), the worker sends a `KvmError::SerialError` to the overlay notification channel and stops processing commands until reconnected.
- On disconnect detection, auto-reconnect uses configurable delay with exponential backoff starting at 250ms.

---

## 6. Configuration Integration

KVM settings are added as an **optional** sub-block within each target entry in `~/.config/pouncelot/config.yaml`. The `pouncelot-config` crate must handle the new schema without breaking existing MVP configurations:

```yaml
targets:
  - name: "Target-1"
    capture_card: "/dev/v4l/by-id/usb-XXXX_capture"
    kvm:                        # ← optional block; absent = see-only
      enabled: true             # false or missing = CH9329 never opened
      serial_port: "/dev/serial/by-id/usb-WCH_Ch9329_XXXXXXX-if00-port0"
      baud_rate: 115200
      toggle_window: 1.0        # seconds — time window for triple-Ctrl
      default_mode: "relative"  # "relative" (MVP) or "absolute" (deferred)
```

**Serialization rules (`pouncelot-config`):**
- `kvm.enabled` defaults to `false` when absent (serde `default`).
- `kvm.serial_port` is optional (`Option<String>`); required when `enabled: true`.
- `kvm.baud_rate` defaults to 115200 if omitted.
- `kvm.toggle_window` defaults to 1.0 seconds if omitted; must be in range (0.1, 10.0).
- Parsing MUST NOT fail if a target entry has no `kvm` block — existing MVP configs continue to parse without errors.
- The `KvmConfig` struct lives in `pouncelot-config`, but the `KvmController` lives in `input_forwarder`. Wiring happens in `cli_interface`.

**Config flow:**
```
YAML file ──serde_yaml_ng──► pouncelot-config::TargetConfig (includes KvmConfig?)
                              │
                              ▼
                       cli_interface reads config at startup
                              │
                     if kvm.enabled == true:
                       → input_forwarder::KvmController::new(port_config)
                       → spawn worker thread
                       → pass Sender to egui event handler closure
                     else:
                       → no KVM controller created
                       → optional: show "KVM unavailable" overlay indicator
```

---

## 7. Error Handling Strategy

`input_forwarder` uses a structured error type, diverging from the `panic = "abort"` policy of all other crates:

```rust
#[derive(Debug)]
pub enum KvmError {
    Serial(serialport::Error),
    PortNotFound(String),
    PermissionDenied(String),        // with suggestion: "add user to dialout/uucp group"
    WriteTimeout,
    AckError(u8),                    // CH9329 error response code
    Disconnected,
    ToggleGestureInvalid,
}
```

**Error propagation rules:**
- Serial port I/O errors: worker thread detects → sends notification to overlay channel → overlay displays error indicator → KVM stops forwarding (does not crash).
- Port not found / permission denied at startup: `cli_interface` reports via overlay message with actionable hint (distro group suggestion) → KVM stays in passive mode.
- Ack timeout/retry exhaustion: same as serial port errors — graceful degradation, no panic.
- Key-release on toggle-off: always attempted; if the serial write fails during release, log to telemetry but proceed (best-effort).

**Contrast with existing crates:** `core_pipeline`, `windowing`, `device_manager`, and all other modules retain `panic = "abort"` in release. Only `input_forwarder` is exempt — this is intentional per PRD NFR3 and must be documented in the workspace Cargo.toml:

```toml
[profile.release]
lto = true
codegen-units = 1
panic = "abort"

# Exception: input_forwarder uses structured errors, not panic
[profile.release.package.input_forwarder]
panic = "unwind"   # or rely on default; explicitly state in docs
```

---

## 8. Testing Strategy

| Layer | Scope | Method | Real Hardware Required? |
|-------|-------|--------|------------------------|
| **Unit** | Checksum calculation (`SUM mod 256`), frame encoding, keycode lookup table | `cargo test` — deterministic, fast | No |
| **Unit** | Delta clamping to [-127, +127], modifier bitmap construction | `cargo test` — pure function tests | No |
| **Unit** | Toggle gesture state machine (3 key-downs within window) | `cargo test` — time-manipulated or tick-based | No |
| **Integration** | Full frame round-trip: command → encoded bytes → ACK parsing | Needs real CH9329 connected to serial port | **Yes** |
| **Integration** | Keyboard input correctness on target (visible typing) | Manual verification on BIOS, Windows, Linux, macOS targets | **Yes** (1 per platform family) |
| **Integration** | Mouse relative movement — deltas accumulate correctly, no drift beyond expected | Manual verification on desktop OS target | **Yes** |
| **Integration** | Disconnect/reconnect cycle — auto-reconnect restores KVM | Manual USB disconnect + reconnect | **Yes** |
| **Integration** | Key-release safety net: stuck keys after toggle-off | Verify no keys remain pressed on target after triple-Ctrl toggle | **Yes** |

**Critical lesson from Story 12-4:** Protocol-level bugs (frame dedup, checksum, ACK parsing) are invisible to software-only tests. No KVM story can be considered complete without validation on actual CH9329 hardware connected to a real target machine.

---

## Deferred Decisions

These items are acknowledged but explicitly not decided by this spine. They belong downstream in epics/stories or the next architecture pass:

| Item | Owner | When |
|------|-------|------|
| Multimedia key support (`SEND_KB_MEDIA_DATA`, CMD 0x03) | Epic/Story | Nice-to-have, if time permits |
| Absolute mouse coordinate mode (12-bit, scaled to target resolution) | Epic/Story | Deferred; requires display resolution config validation on real hardware |
| KVM connection status indicator (persistent overlay showing connected/disconnected/error) | Epic/Story | Nice-to-have; the toggle-on/toggle-off transient indicators (PRD FR8) are covered |
| evdev-based physical device forwarding (as opposed to egui event interception) | Phase 3+ | Not MVP; would require `evdevil` dependency and significant new design |
| Multi-target CH9329 support (one control station → multiple CH9329 devices) | Phase 3+ | Out of scope for Phase 2; architecture should not block this future extension |
| Distinct serial baud rate per target vs. workspace-wide default | Story detail | All targets in Phase 2 use the same CH9329; per-target variation is unlikely but schema supports it |

---

## Inherited ADs (from MVP Architecture)

The following ADs from the original MVP architecture spine are inherited as binding constraints for Phase 2. They are retained here for traceability — downstream epics/stories must not contradict them:

| AD ID | Topic | Status |
|-------|-------|--------|
| AD-MVP-2 (Modular Monorepo, Rust Workspaces) | IR-01 | Retained unchanged |
| AD-MVP-5 (Hybrid Threading, crossbeam channels) | IR-04, IR-05 | Retained; new worker thread pattern follows same model |
| AD-MVP-6 (Strictly Decoupled Micro-Crates) | IR-03 | Retained; `input_forwarder` is a new leaf crate |
| AD-MVP-7 (Workspace-Level Dependencies) | IR-01 | Retained |
| AD-MVP-9 (winit + wgpu windowing) | IR-09 | Retained; egui event interception point identified |
| AD-MVP-10 (YAML Configuration) | IR-08 | Retained; extended with optional `kvm` block |
| AD-MVP-13 (Container-Native Build, Podman) | IR-02 | Retained unchanged |
| AD-MVP-15 (Unix Domain Sockets — IPC Pattern) | AD-12 (inherited context: UDS abandoned in Epic 6/7) | Confirmed not-applicable for Phase 2; single-process remains |

---

*Architecture spine created 2026-07-05. Draft — subject to PM review before epic/story creation.*
*References: PRD KVM Extension (2026-07-04), Product Brief, CH9329 Research, MVP Architecture, PRD v2 Reconciliation.*
