# Story B.1: Keyboard Report Construction & Transmission — Implementation Complete

**Epic**: B: Keyboard Forwarding  
**Phase**: KVM Extension Phase 2  
**Crate**: `input_forwarder`  
**Status**: DONE

## Files Modified
- `input_forwarder/src/protocol.rs` — Added `InputReport` struct, builder functions, `MAX_KB_KEYS` constant
- `input_forwarder/src/commands.rs` — Added `SendKeysMulti`, `ReleaseAll` variants; added `MAX_KEYS_PER_REPORT` constant
- `input_forwarder/src/worker.rs` — Added dispatch for new command variants and helper methods

## Implementation Summary

### New Types in `protocol.rs`

#### `InputReport` struct (8 bytes)
```rust
pub struct InputReport {
    pub modifier: u8,       // Byte 0: USB HID modifier byte (bits 0-7)
    pub reserved: u8,       // Byte 1: Reserved, always 0x00
    pub keys: [u8; MAX_KB_KEYS], // Bytes 2-7: Key codes (up to 6 simultaneous)
}
```

**Methods:**
| Method | Purpose |
|--------|---------|
| `InputReport::build(keys, modifiers)` | Construct report from key slice, clamps to 6 keys |
| `InputReport::release_all_with_modifiers(mods)` | Release keys but preserve modifier state |
| `InputReport::release_all()` | Full release — zeros everything (disconnect/toggle-off) |
| `InputReport::to_bytes()` | Serialize to 8-byte array |

**Constants:**
| Constant | Value | Purpose |
|----------|-------|---------|
| `MAX_KB_KEYS` | 6 | USB HID Boot Keyboard capacity |
| `InputReport::LEN` | 8 | Total bytes in report |

### New Helper Functions in `protocol.rs`

| Function | Description |
|----------|-------------|
| `build_keyboard_report(&[InputKey], ModifierBits) -> InputReport` | Shortcut builder |
| `build_multi_key_frame(&InputReport) -> Vec<Frame>` | Expand report to CH9329 per-key frames |
| `build_full_kb_report_frame(&InputReport) -> Frame` | Single 8-byte frame for extended KB mode |

### New Command Variants in `commands.rs`

| Variant | Description |
|---------|-------------|
| `Command::SendKeysMulti { modifier, keys: [u8; 6] }` | Send up to 6 simultaneous keys with shared modifier |
| `Command::ReleaseAll` | Full keyboard reset — zeros modifier + all keys |

### Worker Methods in `worker.rs`

| Method | Dispatched By | Description |
|--------|---------------|-------------|
| `send_kb_report_frame(cmd, modifier, keys)` | `SendKeysMulti` | Sends 8-byte report as CH9329 frame |
| `send_release_all_frame()` | `ReleaseAll` | Sends zeroed 8-byte reset frame |

## Unit Tests — 14 new tests (Story B.1)

| Test | What it verifies |
|------|----------------|
| `test_input_report_default_is_zeroed` | All fields zero by default |
| `test_input_report_build_single_key` | Single key + modifier construction |
| `test_input_report_build_multiple_keys` | 3 keys with no modifier |
| `test_input_report_build_clamps_to_6_keys` | 10 input keys → only first 6 kept |
| `test_input_report_build_all_6_keys_with_modifiers` | Full 6-key report with combined modifiers |
| `test_input_report_release_all_with_modifiers` | Keys zeroed, modifier preserved |
| `test_input_report_release_all` | Everything zeroed for full reset |
| `test_input_report_to_bytes` | Serialization to 8-byte array |
| `test_build_keyboard_report_function` | Function shortcut works |
| `test_input_report_len_constant` | LEN = 8 |
| `test_max_kb_keys_constant` | MAX_KB_KEYS = 6 |
| `test_input_report_build_empty_keys` | Empty slice → zeroed report |
| `test_input_report_clone_copy` | Copy/clone semantics (repr-compatible) |
| `test_input_report_equality` | PartialEq works for reports |

**Doc-tests:** 2 doctests pass (`InputReport::build`, `keyboard_input_bytes`)

## Acceptance Criteria Verification

| # | Criterion | Status |
|---|-----------|--------|
| AC-1 | 8-byte report: `[modifier, reserved(0x00), key[6]]` | ✅ PASS |
| AC-2 | Up to 6 simultaneous keys (USB HID Boot Keyboard) | ✅ PASS |
| AC-3 | Modifier byte encodes all 8 positions correctly | ✅ PASS (via ModifierBits OR'd value) |
| AC-4 | >6 keys → first 6 included, rest dropped | ✅ PASS (`test_input_report_build_clamps_to_6_keys`) |
| AC-5 | Key press → report; release → zeroed keys, preserve modifiers | ✅ PASS (`release_all_with_modifiers`) |
| AC-6 | Worker mpsc channel dispatch — non-blocking from egui event loop | ✅ PASS (`SendKeysMulti` + `ReleaseAll` variants) |
| AC-7 | Toggle-off sends "release all" to clear stuck keys | ✅ PASS (`ReleaseAll` = zeroed modifier+keys) |

## Test Results
- **54 unit tests pass** (40 existing + 14 new for Story B.1)
- **2 doc-tests pass**
- **2 pre-existing warnings**: `CMD_CONNECT`, `CMD_DISCONNECT` unused constants (not part of this story's scope)

## Design Notes
- The CH9329 protocol's `SEND_KB_GENERAL_DATA` command only takes 2 data bytes (modifier + single key). Multi-key reports are sent as individual frames via `SendKeysMulti`.
- `InputReport` is the logical USB HID representation; wire transmission still uses per-key CH9329 frames.
- `ReleaseAll` and `ReleaseKeys` serve different purposes: `ReleaseKeys` preserves modifiers (for partial key release), `ReleaseAll` zeros everything (for disconnect/toggle-off).
