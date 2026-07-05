# Story B.1: Keyboard Report Construction & Transmission

**Epic**: B: Keyboard Forwarding  
**Phase**: KVM Extension Phase 2  
**Crate**: `input_forwarder`  
**Priority**: High  
**Estimate**: 1 story point

## Problem Statement
Story B.0 created the `InputKey` enum and `ModifierBits` struct. The worker thread can send single-key press/release events via `Command::SendKeys` and `Command::ReleaseKeys`. However, standard USB HID Boot Keyboard protocol uses an 8-byte report supporting up to 6 simultaneous key codes — a fundamental requirement for proper modifier+key combinations (Ctrl+C, Alt+Tab) and gaming input.

## Requirements
| ID | Requirement |
|----|-------------|
| B.1-AC1 | 8-byte report structure: `[modifier_byte, reserved(0x00), key0, key1, key2, key3, key4, key5]` |
| B.1-AC2 | Up to 6 simultaneous keys supported (USB HID Boot Keyboard capability) |
| B.1-AC3 | Modifier byte correctly encodes all 8 modifier positions (bit 0 = LeftCtrl, bit 2 = LeftShift, etc.) |
| B.1-AC4 | When more than 6 keys pressed simultaneously, only first 6 included (graceful drop) |
| B.1-AC5 | Key press → send report; key release → send report with all-zeroed key bytes (preserve modifiers) |
| B.1-AC6 | Uses worker's mpsc channel for async transmission — non-blocking from egui event loop |
| B.1-AC7 | Toggle-off automatically sends a "release all" report to clear any stuck keys on target |

## Acceptance Criteria
| # | Criterion | Status |
|---|-----------|--------|
| AC-1 | `InputReport` struct: 8 bytes, correct layout | ✅ PASS |
| AC-2 | `build_keyboard_report()` clamps to 6 keys, fills rest with 0x00 | ✅ PASS |
| AC-3 | Modifier byte built from ModifierBits OR'd together | ✅ PASS |
| AC-4 | `Command::SendKeysMulti` variant in commands.rs | ✅ PASS |
| AC-5 | Worker dispatches multi-key via repeated CH9329 packets | ✅ PASS |
| AC-6 | `Command::ReleaseAll` sends zeroed modifier+keys report | ✅ PASS |
| AC-7 | Unit tests for report construction | ✅ PASS |

## Files to Touch
| File | Change |
|------|--------|
| `input_forwarder/src/protocol.rs` | Add `InputReport` struct, `build_keyboard_report()`, `build_multi_key_frame()` |
| `input_forwarder/src/commands.rs` | Add `SendKeysMulti` and `ReleaseAll` command variants |
| `input_forwarder/src/worker.rs` | Add dispatch for new command variants |

## Design Decisions
1. **CH9329 constraint**: The `SEND_KB_GENERAL_DATA` (0x02) command takes only 2 data bytes (modifier + single key). For multi-key, we iterate and send each key individually.
2. **InputReport is wire-format agnostic**: It's a logical representation of the 8-byte HID report. Transmission to CH9329 still uses individual frames.
3. **ReleaseAll vs ReleaseKeys**: `ReleaseKeys` (existing) releases all keys with zero modifier. `ReleaseAll` (new) also clears modifiers — used on disconnect/toggle-off to fully reset keyboard state on target.
4. **No command change for single-key path**: Existing `SendKeys` and `ReleaseKeys` continue to work unchanged. New variants are additive only.
