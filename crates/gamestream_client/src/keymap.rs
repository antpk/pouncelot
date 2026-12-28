//! Pure mapping from winit key codes to Windows virtual-key codes.
//!
//! GameStream (NVIDIA-style) hosts expect Windows virtual-key codes in the
//! `keyCode` argument of `LiSendKeyboardEvent`. The high bit (`0x8000`) marks
//! the value as a virtual-key code rather than a HID usage — the host-side fixup
//! masks with `0xFF` where it needs the low byte, so setting the bit is safe.
//!
//! This module is table-driven and side-effect free so it can be unit tested
//! without a session, a window, or FFI.

use winit::keyboard::KeyCode;

/// Windows virtual-key code for a winit key code.
///
/// Returns `None` for keys with no sensible Windows virtual-key equivalent
/// (unmapped layout keys, numpad punctuation, etc.). Callers should drop those
/// key events rather than sending a bogus code.
pub fn vk_for_key(code: KeyCode) -> Option<u16> {
    let vk = match code {
        // Letters: VK 'A'..'Z' == 0x41..0x5A
        KeyCode::KeyA => 0x41,
        KeyCode::KeyB => 0x42,
        KeyCode::KeyC => 0x43,
        KeyCode::KeyD => 0x44,
        KeyCode::KeyE => 0x45,
        KeyCode::KeyF => 0x46,
        KeyCode::KeyG => 0x47,
        KeyCode::KeyH => 0x48,
        KeyCode::KeyI => 0x49,
        KeyCode::KeyJ => 0x4A,
        KeyCode::KeyK => 0x4B,
        KeyCode::KeyL => 0x4C,
        KeyCode::KeyM => 0x4D,
        KeyCode::KeyN => 0x4E,
        KeyCode::KeyO => 0x4F,
        KeyCode::KeyP => 0x50,
        KeyCode::KeyQ => 0x51,
        KeyCode::KeyR => 0x52,
        KeyCode::KeyS => 0x53,
        KeyCode::KeyT => 0x54,
        KeyCode::KeyU => 0x55,
        KeyCode::KeyV => 0x56,
        KeyCode::KeyW => 0x57,
        KeyCode::KeyX => 0x58,
        KeyCode::KeyY => 0x59,
        KeyCode::KeyZ => 0x5A,

        // Digits: VK '0'..'9' == 0x30..0x39
        KeyCode::Digit0 => 0x30,
        KeyCode::Digit1 => 0x31,
        KeyCode::Digit2 => 0x32,
        KeyCode::Digit3 => 0x33,
        KeyCode::Digit4 => 0x34,
        KeyCode::Digit5 => 0x35,
        KeyCode::Digit6 => 0x36,
        KeyCode::Digit7 => 0x37,
        KeyCode::Digit8 => 0x38,
        KeyCode::Digit9 => 0x39,

        // Function keys: VK_F1..VK_F24 == 0x70..0x87
        KeyCode::F1 => 0x70,
        KeyCode::F2 => 0x71,
        KeyCode::F3 => 0x72,
        KeyCode::F4 => 0x73,
        KeyCode::F5 => 0x74,
        KeyCode::F6 => 0x75,
        KeyCode::F7 => 0x76,
        KeyCode::F8 => 0x77,
        KeyCode::F9 => 0x78,
        KeyCode::F10 => 0x79,
        KeyCode::F11 => 0x7A,
        KeyCode::F12 => 0x7B,
        KeyCode::F13 => 0x7C,
        KeyCode::F14 => 0x7D,
        KeyCode::F15 => 0x7E,
        KeyCode::F16 => 0x7F,
        KeyCode::F17 => 0x80,
        KeyCode::F18 => 0x81,
        KeyCode::F19 => 0x82,
        KeyCode::F20 => 0x83,
        KeyCode::F21 => 0x84,
        KeyCode::F22 => 0x85,
        KeyCode::F23 => 0x86,
        KeyCode::F24 => 0x87,

        // Arrow / navigation cluster
        KeyCode::ArrowLeft => 0x25,
        KeyCode::ArrowUp => 0x26,
        KeyCode::ArrowRight => 0x27,
        KeyCode::ArrowDown => 0x28,
        KeyCode::Home => 0x24,
        KeyCode::End => 0x23,
        KeyCode::PageUp => 0x21,
        KeyCode::PageDown => 0x22,
        KeyCode::Insert => 0x2D,
        KeyCode::Delete => 0x2E,

        // Modifiers
        KeyCode::ShiftLeft => 0xA0,
        KeyCode::ShiftRight => 0xA1,
        KeyCode::ControlLeft => 0xA2,
        KeyCode::ControlRight => 0xA3,
        KeyCode::AltLeft => 0xA4,
        KeyCode::AltRight => 0xA5,
        KeyCode::SuperLeft => 0x5B,
        KeyCode::SuperRight => 0x5C,

        // Whitespace / editing
        KeyCode::Escape => 0x1B,
        KeyCode::Tab => 0x09,
        KeyCode::Enter => 0x0D,
        KeyCode::Space => 0x20,
        KeyCode::Backspace => 0x08,
        KeyCode::CapsLock => 0x14,
        KeyCode::NumLock => 0x90,
        KeyCode::ScrollLock => 0x91,
        KeyCode::PrintScreen => 0x2C,
        KeyCode::Pause => 0x13,
        KeyCode::ContextMenu => 0x5D,

        // Punctuation (US layout)
        KeyCode::Backquote => 0xC0,
        KeyCode::Minus => 0xBD,
        KeyCode::Equal => 0xBB,
        KeyCode::BracketLeft => 0xDB,
        KeyCode::BracketRight => 0xDD,
        KeyCode::Backslash => 0xDC,
        KeyCode::Semicolon => 0xBA,
        KeyCode::Quote => 0xDE,
        KeyCode::Comma => 0xBC,
        KeyCode::Period => 0xBE,
        KeyCode::Slash => 0xBF,
        KeyCode::IntlBackslash => 0xE2,

        // Numpad
        KeyCode::Numpad0 => 0x60,
        KeyCode::Numpad1 => 0x61,
        KeyCode::Numpad2 => 0x62,
        KeyCode::Numpad3 => 0x63,
        KeyCode::Numpad4 => 0x64,
        KeyCode::Numpad5 => 0x65,
        KeyCode::Numpad6 => 0x66,
        KeyCode::Numpad7 => 0x67,
        KeyCode::Numpad8 => 0x68,
        KeyCode::Numpad9 => 0x69,
        KeyCode::NumpadMultiply => 0x6A,
        KeyCode::NumpadAdd => 0x6B,
        KeyCode::NumpadSubtract => 0x6D,
        KeyCode::NumpadDecimal => 0x6E,
        KeyCode::NumpadDivide => 0x6F,
        // NumpadEnter shares the main Enter virtual key.
        KeyCode::NumpadEnter => 0x0D,

        // No Windows virtual-key equivalent we care about forwarding:
        // NumpadComma, NumpadEqual, IntlRo, IntlYen, Lang1..Lang5, Convert,
        // NonConvert, KanaMode, and anything else.
        _ => return None,
    };
    Some(vk)
}

/// Encode a Windows virtual-key code for `LiSendKeyboardEvent`.
///
/// The `0x8000` bit marks the value as a virtual-key code (as opposed to a HID
/// usage). The host-side fixup masks with `0xFF` where it needs the low byte,
/// so the marker does not corrupt the code.
pub fn wire_key_code(vk: u16) -> i16 {
    (vk | 0x8000) as i16
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every (winit key, expected Windows virtual-key code) pair the old
    /// per-group tests checked; `None` rows are keys we deliberately drop.
    #[test]
    fn vk_for_key_maps_every_key() {
        const MAP: &[(KeyCode, Option<u16>)] = &[
            // Letters: VK 'A'..'Z' == 0x41..0x5A
            (KeyCode::KeyA, Some(0x41)),
            (KeyCode::KeyZ, Some(0x5A)),
            (KeyCode::KeyQ, Some(0x51)),
            // Digits: VK '0'..'9' == 0x30..0x39
            (KeyCode::Digit0, Some(0x30)),
            (KeyCode::Digit9, Some(0x39)),
            (KeyCode::Digit5, Some(0x35)),
            // Function keys: VK_F1..VK_F24 == 0x70..0x87, contiguous
            (KeyCode::F1, Some(0x70)),
            (KeyCode::F12, Some(0x7B)),
            (KeyCode::F13, Some(0x7C)),
            (KeyCode::F24, Some(0x87)),
            // Arrow / navigation cluster
            (KeyCode::ArrowLeft, Some(0x25)),
            (KeyCode::ArrowUp, Some(0x26)),
            (KeyCode::ArrowRight, Some(0x27)),
            (KeyCode::ArrowDown, Some(0x28)),
            (KeyCode::Home, Some(0x24)),
            (KeyCode::End, Some(0x23)),
            (KeyCode::PageUp, Some(0x21)),
            (KeyCode::PageDown, Some(0x22)),
            (KeyCode::Insert, Some(0x2D)),
            (KeyCode::Delete, Some(0x2E)),
            // Modifiers
            (KeyCode::ShiftLeft, Some(0xA0)),
            (KeyCode::ShiftRight, Some(0xA1)),
            (KeyCode::ControlLeft, Some(0xA2)),
            (KeyCode::ControlRight, Some(0xA3)),
            (KeyCode::AltLeft, Some(0xA4)),
            (KeyCode::AltRight, Some(0xA5)),
            (KeyCode::SuperLeft, Some(0x5B)),
            (KeyCode::SuperRight, Some(0x5C)),
            // Numpad; NumpadEnter shares the main Enter virtual key
            (KeyCode::Numpad0, Some(0x60)),
            (KeyCode::Numpad9, Some(0x69)),
            (KeyCode::NumpadMultiply, Some(0x6A)),
            (KeyCode::NumpadAdd, Some(0x6B)),
            (KeyCode::NumpadSubtract, Some(0x6D)),
            (KeyCode::NumpadDecimal, Some(0x6E)),
            (KeyCode::NumpadDivide, Some(0x6F)),
            (KeyCode::NumpadEnter, Some(0x0D)),
            // Whitespace / editing
            (KeyCode::Escape, Some(0x1B)),
            (KeyCode::Tab, Some(0x09)),
            (KeyCode::Enter, Some(0x0D)),
            (KeyCode::Space, Some(0x20)),
            (KeyCode::Backspace, Some(0x08)),
            (KeyCode::CapsLock, Some(0x14)),
            (KeyCode::NumLock, Some(0x90)),
            (KeyCode::ScrollLock, Some(0x91)),
            (KeyCode::PrintScreen, Some(0x2C)),
            (KeyCode::Pause, Some(0x13)),
            (KeyCode::ContextMenu, Some(0x5D)),
            // Punctuation (US layout)
            (KeyCode::Backquote, Some(0xC0)),
            (KeyCode::Minus, Some(0xBD)),
            (KeyCode::Equal, Some(0xBB)),
            (KeyCode::BracketLeft, Some(0xDB)),
            (KeyCode::BracketRight, Some(0xDD)),
            (KeyCode::Backslash, Some(0xDC)),
            (KeyCode::Semicolon, Some(0xBA)),
            (KeyCode::Quote, Some(0xDE)),
            (KeyCode::Comma, Some(0xBC)),
            (KeyCode::Period, Some(0xBE)),
            (KeyCode::Slash, Some(0xBF)),
            (KeyCode::IntlBackslash, Some(0xE2)),
            // No Windows virtual-key equivalent we care about forwarding
            (KeyCode::NumpadComma, None),
            (KeyCode::NumpadEqual, None),
            (KeyCode::IntlRo, None),
            (KeyCode::IntlYen, None),
            (KeyCode::Lang1, None),
            (KeyCode::Convert, None),
            (KeyCode::NonConvert, None),
            (KeyCode::KanaMode, None),
        ];
        for &(key, expected) in MAP {
            assert_eq!(vk_for_key(key), expected, "vk_for_key({key:?})");
        }
    }

    #[test]
    fn wire_key_code_sets_high_bit_and_preserves_low_byte() {
        // 0x41 | 0x8000 == 0x8041, which as i16 is negative but round-trips.
        assert_eq!(wire_key_code(0x41), 0x8041u16 as i16);
        assert_eq!(wire_key_code(0x00) as u16 & 0xFF, 0x00);
        assert_eq!(wire_key_code(0xFF) as u16 & 0xFF, 0xFF);
        // The marker bit must be set for every mapped key. Cast to u16 first:
        // `>>` on i16 is an arithmetic (sign-propagating) shift.
        assert_eq!((wire_key_code(vk_for_key(KeyCode::KeyA).unwrap()) as u16) >> 15, 1);
    }
}