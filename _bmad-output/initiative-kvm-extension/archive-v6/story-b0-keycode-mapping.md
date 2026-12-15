# Story B.0: Keycode Mapping Table — Spec

**Epic**: B: Keyboard Forwarding  
**Phase**: KVM Extension Phase 2  
**Crate**: `input_forwarder`  
**Files**: `input_forwarder/src/protocol.rs`, optional `input_forwarder/src/lib.rs` re-export

## User Story
As a keyboard input sender, I want every keystroke to be translated from a named key identifier to the correct USB HID Boot Keyboard scan code and modifier bit, so that the CH9329 sends the right physical keystroke.

## Acceptance Criteria

| # | Criterion | Verification |
|---|-----------|-------------|
| AC-1 | Enum `InputKey` covers ≥120 variants: all letters (a–z), numbers (0–9, mapped to shifted equivalents !–()), F1–F12, navigation keys, Enter, Escape, Backspace, Tab, Space, CapsLock, NumLock, ScrollLock | Code review |
| AC-2 | Modifiers handled as separate `ModifierBits` flags with correct USB HID modifier byte positions (bit 0 = LCTRL … bit 7 = RGUI) | Code review |
| AC-3 | Mapping is a `const` array — zero runtime lookup overhead; the function is `const fn` or uses compile-time array indexing | Compile check / const assertion |
| AC-4 | Unknown/unmapped keys return `0x00` gracefully, no error or panic | Unit test |
| AC-5 | Function signature: `pub fn input_key_to_hid_scan_code(key: InputKey) -> u8` | Code review |
| AC-6 | Modifier function: `pub const fn modifier_bits(bits: ModifierBits) -> u8` — returns `(1 << position)` | Code review + test |
| AC-7 | Unit tests verify ≥20 representative keys match USB HID Boot Keyboard Table 1 scan codes | Test execution |

## Design

### InputKey Enum
All variants map to a single `u8` discriminant (the USB HID Boot Keyboard scan code from HUT v1.12, Table 10).  
Default arm: unknown → `0x00`.

### ModifierBits Flags
Separate enum whose bit-position maps directly to the USB HID modifier byte (byte[0] of the general data packet):
- LCTRL = bit 0 → `0x01`
- LSHIFT = bit 1 → `0x02`
- LALT = bit 2 → `0x04`
- LGUI = bit 3 → `0x08`
- RCTRL = bit 4 → `0x10`
- RSHIFT = bit 5 → `0x20`
- RALT = bit 6 → `0x40`
- RGUI = bit 7 → `0x80`

The `modifier_bits()` function returns the raw byte to pass as the first argument to `build_kb_general_data_packet()`.

### Combined Press Helper (bonus)
Optionally provide a helper that takes an `InputKey` and modifier flags, returns `(modifier_byte, scan_code)` tuple ready for `build_kb_general_data_packet(modifier, key_code)`.

## USB HID Scan Code Reference
All values per USB HID Usage Tables v1.12, Table 10 (Keyboard/Keypad):

| Key | HID Scan Code | Modifier Byte Bit |
|-----|--------------|-------------------|
| a–z | 0x04–0x1D | — |
| 0–9 | 0x1E–0x27 | shifted: use with LSHIFT/RSbits modifier |
| F1–F12 | 0x3A–0x45 | — |
| Enter | 0x28 | — |
| Escape | 0x29 | — |
| Backspace | 0x2A | — |
| Tab | 0x2B | — |
| Space | 0x2C | — |
| Caps Lock | 0x39 | — |
| Arrow keys | 0x50–0x57 | — |
| Home, End, PGUP, PGDN, Insert, Delete | 0x4A–0x53 | — |
| NumLock | 0x53 | — |
| Scroll Lock | 0x46 | — |

## Implementation Notes
- Keep the mapping in `protocol.rs` alongside existing constants — consistent module.
- Do NOT depend on egui in this crate; use a self-contained enum.
- The `Command::SendKeys { key_code, modifier }` already uses raw u8 — callers convert from their high-level type via this mapping.
- All array bounds are compile-time verified (array length == enum variant count).
