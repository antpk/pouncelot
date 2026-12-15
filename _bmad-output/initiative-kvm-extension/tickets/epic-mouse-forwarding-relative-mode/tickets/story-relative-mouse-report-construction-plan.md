---
title: "Relative Mouse Report Construction"
type: feature
ticket: "0"
created: "2026-07-05"
status: done
---

# Story C.0: Relative Mouse Report Construction

## Epic
C: Mouse Forwarding (Relative Mode)

## Status
✅ Complete

## Description
Implement the 5-byte USB HID relative mouse report builder and wire it through
the worker dispatch path, replacing the A.1 4-byte `[dx, dy, wheel, buttons]`
layout with the standard HID format `[0x01, buttons, dx, dy, wheel]`.

Delta values are clamped to the signed byte range -127..+127 using manual bounds
checks. A report is only dispatched when there is actual delta movement or the
button state is non-zero. Uses the existing mpsc channel for non-blocking
transmission from the egui event loop.

## Acceptance Criteria

| # | Criterion | Verified By |
|---|-----------|-------------|
| AC1 | 5-byte report: `[0x01, buttons_byte, dx_signed, dy_signed, wheel_signed]` | ✅ code review |
| AC2 | Button encoding: bit 0 = left (1), bit 1 = right (2), bit 2 = middle (4) | ✅ unit tests |
| AC3 | dx/dy clamped to -127..+127 range (manual bounds check) | ✅ unit tests |
| AC4 | Scroll wheel supports positive (forward) and negative (backward) | ✅ code review + tests |
| AC5 | No dispatch when dx=0, dy=0, wheel=0 AND buttons==0 | ✅ code review |
| AC6 | Report construction is non-blocking, uses existing mpsc channel | ✅ code review |
| AC7 | Unit tests cover: button encoding, delta clamping, roundtrip to_bytes | ✅ 19 unit tests |

## Technical Notes

### HID Mouse Report Format
Standard USB HID relative mouse report (5 bytes):
```
Byte 0: 0x01  — Protocol ID / report ID
Byte 1: buttons — Button state bitmask (bit 0=left, bit 1=right, bit 2=middle)
Byte 2: dx_signed — Horizontal movement delta (i8, clamped -127..+127)
Byte 3: dy_signed — Vertical movement delta (i8, clamped -127..+127)
Byte 4: wheel_signed — Scroll wheel delta (i8, positive=forward, negative=backward)
```

### Button Encoding
```rust
// left + middle pressed = 0x01 | 0x04 = 0x05
fn buttons_to_byte(left: bool, right: bool, middle: bool) -> u8 {
    let mut b = 0u8;
    if left { b |= 1; }
    if right { b |= 2; }
    if middle { b |= 4; }
    b
}
```

### Delta Clamping
```rust
fn clamp_delta(value: i32) -> i8 {
    if value > 127 { 127 } else if value < -127 { -127 } else { value as i8 }
}
```

Accepts i32 to enable testing of values outside i8 range (e.g., 130→127, -130→-127).

### No-Send Optimization
The worker's `send_mouse_frame` returns early when the MouseReport has all-zero
dx/dy/wheel and buttons==0. This prevents unnecessary CH9329 traffic.

### Layered Architecture (two layers)
1. **HID layer** (new): 5-byte report built by `build_mouse_report()` /
   `MouseReport::to_bytes()`
2. **CH9329 layer** (existing): Frame wraps the 5-byte HID report into a
   `SEND_MS_REL_DATA` command frame with HEAD, ADDR, LEN, CMD, CHECKSUM

## Files Changed

| File | Change |
|------|--------|
| `input_forwarder/src/protocol.rs` | Add `MouseReport` struct, `buttons_to_byte()`, `clamp_delta()`, `build_mouse_report()`, update `build_ms_rel_data_packet()` |
| `input_forwarder/src/worker.rs` | Update dispatch + `send_mouse_frame()` to use `MouseReport` |

## Definition of Done
- ✅ MouseReport struct with 5-byte to_bytes()
- ✅ buttons_to_byte() function with unit tests
- ✅ clamp_delta() function with boundary tests
- ✅ build_mouse_report() creates the full 5-byte report
- ✅ build_ms_rel_data_packet() wraps report in CH9329 frame
- ✅ Worker dispatch updated to use MouseReport
- ✅ All existing tests still pass (73 passed, 0 failed)
- ✅ make check succeeds
- ✅ input_forwarder crate tests pass

## Implementation Summary
- **protocol.rs**: Added `MouseReport` struct (5 bytes: protocol_id=0x01, buttons, dx, dy, wheel), `clamp_delta(i32)->i8` const fn, `buttons_to_byte(bool,bool,bool)->u8` const fn, `build_mouse_report()` convenience function. Updated `build_ms_rel_data_packet(&MouseReport)` to wrap the 5-byte HID report in CH9329 frame.
- **worker.rs**: Updated dispatch to construct `MouseReport::build(buttons, dx as i32, dy as i32, wheel as i32)`, updated `send_mouse_frame(&MouseReport)` to check no-op via report fields.
- **Tests added**: 19 unit tests covering default/noop, build/bytes roundtrip, clamping (positive/negative/i8 edge cases), boundary values, button encoding, to_bytes format, from_bytes reconstruction, buttons_to_byte function, build_mouse_report convenience, CH9329 frame construction.
- **Test results**: 73 total tests pass (54 legacy + 19 new), 2 doc-tests pass.
- **Breaking change**: `build_ms_rel_data_packet` signature changed from `(dx:i8,dy:i8,wheel:i8,buttons:u8)` to `(&MouseReport)`. Local to input_forwarder — no external crate depends on it.

## Acceptance criteria (from epics.md)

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
