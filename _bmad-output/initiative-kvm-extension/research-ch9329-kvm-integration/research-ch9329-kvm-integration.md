---
type: research
title: "Research: CH9329 KVM Integration for Project X"
created: 2026-07-04
---

# Research: CH9329 KVM Integration for Project X

**Date:** 2026-07-04  
**Scope:** Feasibility and reference analysis for adding keyboard/mouse forwarding via CH9329 serial HID bridge  
**Research Methods:** Technical research (CH9329 protocol, Rust ecosystem, architecture) + Librarian deep-dive (`sjmf/kvm-serial` repo)

---

## 1. CH9329 Chip Overview

The **CH9329** (WCH / QinHeng Electronics) is a **UART-to-USB-HID bridge chip**. It accepts serial commands on its UART/HSIC interface and emulates USB HID devices (keyboard + mouse + optional custom HID) on its USB-A host connector. The target machine sees it as a standard USB keyboard + mouse — no driver required.

### Hardware Modes

Configurable via `MODE0`, `MODE1` pins:
- **Mode 0 (default):** Combined keyboard + mouse + custom HID — **required for KVM**
- Mode 1: Keyboard only
- Mode 2: Keyboard + mouse (no custom HID)
- Mode 3: Custom HID only

Serial communication modes (via `CFG0`, `CFG1` pins):
- **Mode 0 (default):** Protocol transmission — framed packets — **required**
- Mode 1: ASCII mode
- Mode 2: Transparent mode

### Protocol Specification

Frame structure (host → CH9329):

```
┌──────┬──────┬──────┬────────┬──────────────┬──────────┐
│ HEAD │ ADDR │  CMD │ LEN    │ DATA (0-64)  │ SUM      │
│57 AB │ 1B  │ 1B  │ 1B     │ N bytes       │ 1B      │
└──────┴──────┴──────┴────────┴──────────────┴──────────┘
```

**Checksum:** `SUM = (HEAD[0] + HEAD[1] + ADDR + CMD + LEN + all DATA bytes) mod 256`  
**Physical layer:** 9600 bps default (configurable to 115200), 8N1, 3.3V or 5V TTL

### Commands

| Command | Code | Payload | Description |
|---------|------|---------|-------------|
| `GET_INFO` | `0x01` | 0 bytes | Version, USB state, LED status (~4 byte response) |
| `SEND_KB_GENERAL_DATA` | `0x02` | 8 bytes | HID keyboard report: `[modifier, reserved, key0..key5]` |
| `SEND_KB_MEDIA_DATA` | `0x03` | 2 bytes | Multimedia/consumer control keys |
| `SEND_MS_ABS_DATA` | `0x04` | 7 bytes | Absolute mouse: `[0x02, buttons, xL/xH, yL/yH, wheel]` |
| `SEND_MS_REL_DATA` | `0x05` | 5 bytes | Relative mouse: `[0x01, buttons, dx, dy, wheel]` |
| `SEND_MY_HID_DATA` | `0x06` | 8 bytes | Custom HID report |
| `SET_CONFIG` | `0x3F` | Variable | Write non-volatile config parameters |

### Keyboard Report (CMD 0x02)

Standard USB HID Boot Keyboard report format:
- **Byte 0:** Modifier bitmap — bit0=LeftCtrl, bit1=LeftShift, bit2=LeftAlt, bit3=LeftGUI, bit4=RightCtrl, bit5=RightShift, bit6=RightAlt, bit7=RightGUI
- **Byte 1:** Reserved (always 0x00)
- **Bytes 2–7:** Up to 6 key codes (US scan codes), zero-padded

To release all keys: send `[0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]`

### Mouse Data Formats

**Absolute mouse (CMD 0x04):**
- 7-byte payload: `[0x02 (marker), buttons, xL, xH, yL, yH, wheel]`
- Coordinates: 12-bit absolute space (0–4095), little-endian
- Scaling: `scaled_x = floor(4096 * source_x / display_width)`
- Negative coords (multi-monitor): `abs(4096 + dx)` — wraps, doesn't clamp

**Relative mouse (CMD 0x05):**
- 5-byte payload: `[0x01 (marker), buttons, dx, dy, wheel]`
- Signed byte deltas: -127 to +127 (two's complement, clamped)
- Out-of-range deltas clamped, not wrapped

### Responses

CH9329 echoes back with `CMD | 0x80` on success, or `CMD | 0xC0` on error. No interrupt-based notification — host must read responses (worker thread pattern handles this).

---

## 2. Rust Ecosystem & Existing Implementations

### Serial Communication Crates

| Crate | Downloads | Type | Recommendation |
|-------|-----------|------|----------------|
| **`serialport`** (4.9.0) | 15M+ | Blocking I/O | ✅ Recommended — simplest, well-tested, cross-platform |
| **`tokio-serial`** | 1.7M+ | Async (Tokio) | Use if app is already Tokio-based, otherwise overkill |
| **`mio_serial`** | — | Low-level async (mio) | Overkill unless building custom reactor |

### Linux Input (evdev/uinput)

| Crate | Description |
|-------|-------------|
| **`evdevil`** | Full evdev + uinput bindings, async support via Tokio/async-io, hotplug. Most complete. |
| **`evdev`** | Original Rust evdev wrapper, still maintained |
| **`mouse-keyboard-input`** | High-level uinput wrapper, simpler API but less flexible |

### Existing Rust CH9329 Implementations

1. **One-KVM's `Ch9329Backend`** (mofeng-git, 2K+ stars) — production-grade
   - Uses background worker thread with `mpsc::Sender<WorkerCommand>` for thread-safe command queuing
   - Maintains keyboard state and screen dimensions
   - **Most relevant reference implementation**

2. **`ch9329_driver_rs`** (xsxz01, 2 stars) — Minimal driver, basic but functional

---

## 3. Architecture Recommendation

### New Crate: `input_forwarder`

**Placement:** New workspace member (not in `device_manager` or `windowing`)

**Reasons:**
- Fundamentally different concern than V4L2 device enumeration
- Own dependencies (`serialport`, potentially `evdevil`) that video crates don't need
- May be optional/disabled → separate Cargo features make sense
- Keeps responsibility boundaries clean

### Event Flow

```
┌──────────────┐    ┌───────────────────┐    ┌───────────────────┐
│   windowing  │    │  input_forwarder  │    │   cli_interface   │
│     crate    │    │      (new)        │    │    (binary)       │
│              │    │                   │    │                   │
│ egui UI events───► KvmController ──►  │───►│ wiring/init,      │
│ (keys, mouse)  │    │                   │    │ serial config     │
│                │◄───┤ ┌───────────────┐ │    │ from config       │
│                │    │ │ EvdevReader   │ │    │                   │
│                │    │ │ OR egui hook  │ │    │                   │
│                │    │ └───────────────┘ │    │                   │
│                │    │ ┌───────────────┐ │    │                   │
│                │    │ │ SerialWorker  │ │    │                   │
│                │    │ └───────────────┘ │    │                   │
└──────────────┘    └───────────────────┘    └───────────────────┘
                             │
                    /dev/serial/by-id/<CH9329-if00-port0>
                             │
                    [CH9329 chip]
                             │
                    USB HID → Target PC (keyboard + mouse)
```

### Two Approaches for Input Capture

**Option A: Intercept egui events in winit event loop (Recommended)**
- Check `ctx.wants_keyboard_input()` — forward when egui is NOT consuming
- Always forward mouse when KVM mode enabled
- No evdev dependency needed

**Option B: Read from evdev devices directly**
- Open `/dev/input/eventX` for physical keyboard/mouse
- Map scancodes via evdevil crate
- More flexible but more complex — only needed if forwarding physical device input

### Threading Model (Required)

Serial I/O must not block the video pipeline. Proven pattern from One-KVM:

```rust
pub struct KvmController {
    command_tx: mpsc::Sender<KvmCommand>,
}

enum KvmCommand {
    KeyPress(Key),
    KeyRelease(Key),
    MouseMove(i16, i16),
    MouseButton(MouseButton, bool),
    Toggle(bool),  // Enable/disable forwarding
}
```

Worker thread owns the serial port, runs simple event loop: send command → wait for ACK with timeout → handle retries. Commands queued via `mpsc` from egui event handlers.

### Keycode Mapping

Critical transformation: **egui `Key` → CH9329 HID scan code**

Build a lookup table mapping egui keys to USB HID Boot Keyboard scan codes (from USB HID Usage Tables spec, page 53+ for keyboard/keypad). Example:

```rust
fn egui_key_to_hid_scan_code(key: egui::Key) -> Option<u8> {
    match key {
        egui::Key::A => Some(0x04),
        egui::Key::B => Some(0x05),
        // ... all standard keys mapped to USB HID Boot Keyboard scan codes
        _ => None,
    }
}
```

---

## 4. Configuration Integration

Add KVM config to `project-x-config` crate:

```yaml
kvm:
  enabled: false
  serial_port: "/dev/serial/by-id/usb-WCH_Ch9329_XXXXXXX-if00-port0"
  baud_rate: 115200
```

Wiring from `cli_interface` binary entry point. Display resolution needed at runtime for mouse coordinate scaling (query target display size — challenging if headless).

---

## 5. Risks and Unknowns

### Latency
- **Serial baud rate:** Default 9600 bps → ~1ms per keyboard packet. At 115200 bps → <0.1ms (negligible)
- **ACK wait time:** After each command, must wait for CH9329 response. Use 100ms timeout + retry
- **Mouse cursor jitter:** Absolute coords map to 0–4095. Quantization depends on target display resolution
- **Button burst overflow:** Chip has ~16-byte FIFO buffer. Rapid mouse moves could overflow it

### Hardware/Platform
- **CH9329 vs CH9329F:** The F variant supports HSIC and higher baud rates. Confirm which chip you have
- **USB hot-plug:** Some CH9329 modules need physical replug after target reboot (One-KVM PR #164 addresses this)
- **Device node naming:** Use `/dev/serial/by-id/` symlinks, not `/dev/ttyUSB0`, for reproducibility
- **Permissions:** User must be in `dialout` group. Provide helpful error message or udev rule
- **Exclusive access:** Only one process can own serial port — handle with `exclusive(true)` + clear error

### Unknowns Requiring Validation
1. Target display resolution at runtime for mouse scaling — challenging on headless/BIOS targets
2. Simultaneous keyboard + mouse command interleaving — protocol seems stateless but FIFO buffer is limited
3. Modifier key behavior under rapid key sequences — needs real hardware testing

---

## 6. kvm-serial Reference (sjmf/kvm-serial)

**Repository:** https://github.com/sjmf/kvm-serial  
**Commit SHA used for analysis:** `736318c758123b80ad2cd2fe18ddb6db25f91f50`  
**Language:** Python 3, MIT licensed

### Repository Structure

```
kvm_serial/
├── __main__.py              # Entry point
├── control.py               # CLI script for headless use
├── kvm.py                   # Main KVM controller class
├── backend/
│   ├── communication.py     # DataComm — abstract base for protocol implementations
│   ├── keyboard.py          # KeyboardListener — pynput/USB/tty/curses modes
│   ├── mouse.py             # MouseListener — pynput with screen dimensions
│   └── manager.py           # DataCommManager — singleton for comm + listeners
│   └── implementations/
│       ├── baseop.py        # BaseOp — abstract op interface
│       ├── pynputop.py      # Uses pynput for keyboard+mouse capture
│       ├── pyusbop.py       # Uses pyusb (requires root)
│       ├── ttyop.py         # Terminal/tty mode (no GUI)
│       └── cursesop.py      # Curses-based terminal KVM
├── utils/
│   ├── ch9329.py            # CH9329Comm — protocol implementation ⭐
│   ├── communication.py     # DataComm abstract base class
│   ├── keyboard_layouts.py  # Keycode layout mappings
│   └── settings.py          # Configuration handling
└── docs/
    ├── CH9329_PROTO.md      # Protocol specification with worked examples ⭐
    └── ...
```

### Key Source Files (with perma-links)

**Protocol implementation** — `kvm_serial/utils/ch9329.py`:
https://github.com/sjmf/kvm-serial/blob/736318c758123b80ad2cd2fe18ddb6db25f91f50/kvm_serial/utils/ch9329.py

- `send()` — builds framed packet: header + addr + cmd + len + data + checksum
- `send_scancode()` — sends 8-byte HID keyboard report
- `release()` — sends all-zeros scancode to release all keys
- `send_mouse_absolute()` — builds absolute mouse frame with coordinate scaling: `dx = int((4096 * x) // width)`
- `send_mouse_relative()` — builds relative mouse frame with clamped signed byte deltas

**Protocol spec** — `docs/CH9329_PROTO.md`:
https://github.com/sjmf/kvm-serial/blob/736318c758123b80ad2cd2fe18ddb6db25f91f50/docs/CH9329_PROTO.md

Complete protocol specification with frame layout, command tables, worked checksum examples, coordinate scaling formulas. Most authoritative Python-community documentation available.

**Keyboard listener** — `kvm_serial/backend/keyboard.py`:
https://github.com/sjmf/kvm-serial/blob/736318c758123b80ad2cd2fe18ddb6db25f91f50/kvm_serial/backend/keyboard.py

Uses `pynput` for keyboard capture in "pynput" mode, with fallback to USB (pyusb, root required), tty (terminal-only), and curses modes. Runs keyboard events in a dedicated `threading.Thread`.

**Mouse listener** — `kvm_serial/backend/mouse.py`:
https://github.com/sjmf/kvm-serial/blob/736318c758123b80ad2cd2fe18ddb6db25f91f50/kvm_serial/backend/mouse.py

Uses `pynput.mouse.Listener` with `suppress=True` to block events from reaching the host OS. Captures screen dimensions via `screeninfo.get_monitors()`.

**Lifecycle management** — `kvm_serial/backend/manager.py`:
https://github.com/sjmf/kvm-serial/blob/736318c758123b80ad2cd2fe18ddb6db25f91f50/kvm_serial/backend/manager.py

`DataCommManager` singleton pattern — ensures only one comm instance per serial port. Prevents race conditions when multiple ops try to drive the same UART. This is exactly the pattern needed in Rust (would use `Arc<Mutex<>>` or similar).

### What kvm-serial Does Well
- Comprehensive protocol documentation with worked checksum examples
- Clean separation: `DataComm` abstract base → `CH9329Comm` concrete implementation
- Multiple input capture modes (pynput, USB, tty, curses) for different deployment scenarios
- Singleton comm manager prevents serial port race conditions
- Supports both CH9329 and CH9350L chips via the same interface
- CLI (`control.py`) for headless/headphone-less operation

### What's Missing / Could Improve
- No integration tests with real hardware — mocks don't catch content-specific failures (as proven by Project X Story 12-4)
- No async support — all threading is synchronous `threading.Thread` (Python limitation)
- Python `pySerial` blocks on I/O — no non-blocking serial read option
- Screen dimension detection is single-monitor only (`get_monitors()[0]`)
- No auto-detection of CH9329 vs CH9350L — must specify `--ch9350` flag manually

---

## 7. Implementation Priority Recommendations

| Decision | Recommendation |
|----------|---------------|
| **New crate** | Create `input_forwarder` workspace member |
| **Serial library** | `serialport` crate (blocking) on dedicated worker thread |
| **Thread model** | `mpsc::Sender<Command>` → worker thread — proven from One-KVM |
| **Event source** | Intercept egui events in winit event loop (NOT evdev, unless forwarding physical devices) |
| **Configuration** | Add KVM config to `project-x-config` crate (serial port path, baud rate, enabled flag) |
| **Wiring** | Wire up from `cli_interface` binary entry point |
| **Key mapping** | Build `egui::Key` → USB HID scan code lookup table |
| **Mouse scaling** | `scaled_x = floor(4096 * source_x / display_width)`, wrap negatives via `abs(4096 + dx)` |
| **Safety** | Handle serial port permissions, exclusive access, and timeout retries |
| **Config path** | Use `/dev/serial/by-id/` symlinks, not `/dev/ttyUSB0` |

---

## 8. Key Learning: Avoid Story 12-4's Mistake

The frame dedup failure in Epic 12 (Story 12-4) was caused by implementation without real hardware validation. For KVM:
- **Unit tests won't catch protocol-level bugs** — need actual CH9329 hardware for integration testing
- **Document known constraints early** — e.g., "absolute mouse coords are 12-bit, not arbitrary resolution"
- **Test with real targets** — headless BIOS, desktop OS, multi-monitor setups

---

*Research conducted via technical research and librarian deep-dive on `sjmf/kvm-serial`. Findings to be referenced during Phase 2 PRD creation and story implementation.*
