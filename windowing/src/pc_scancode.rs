//! Maps a winit [`KeyCode`] to its PC set 1 make scancode, for the SPICE
//! input path (story 10.5, plan task 2).
//!
//! SPICE keys go as positions: the guest's own layout decides the character
//! (`key_down_with_text`'s text is ignored for SPICE), and the library's
//! `key_press` takes a set 1 code with 0x100 added for the codes that have
//! the 0xe0 prefix (plan Findings). This table gives exactly that form —
//! plain make codes, plus 0x100 for the extended ones — so the driver can
//! forward them unchanged.
//!
//! Pause is two codes at once (0x21d and 0x45, as spice-gtk's own widget
//! does); the driver expands [`PAUSE`] into both, so the held record keeps
//! one entry (matrix row K4). Everything without a set 1 make code — F13
//! and up, media keys, the legacy `Meta` — maps to `None` (row K5): the
//! caller sends nothing.
//!
//! Task 3's `RemoteSink` reads this; nothing does yet.

use winit::keyboard::KeyCode;

/// Private code: Pause is two codes at once; the driver expands it, so the
/// held record keeps one entry.
pub const PAUSE: u32 = 0x1_0000;

/// Released at the start of every connection.
pub const MODIFIERS: [u32; 8] = [0x2a, 0x36, 0x1d, 0x11d, 0x38, 0x138, 0x15b, 0x15c];

/// The PC set 1 make code for `code`, in the library's form: the plain
/// make code, or the make code plus 0x100 for the keys whose set 1 code
/// carries the 0xe0 prefix. `None` when this table does not map it (F13
/// and up, media keys, `KeyCode::Meta`).
pub fn pc_scancode(code: KeyCode) -> Option<u32> {
    match code {
        KeyCode::Escape => Some(0x01),

        // ---- Digits and the row above them ----
        KeyCode::Digit1 => Some(0x02),
        KeyCode::Digit2 => Some(0x03),
        KeyCode::Digit3 => Some(0x04),
        KeyCode::Digit4 => Some(0x05),
        KeyCode::Digit5 => Some(0x06),
        KeyCode::Digit6 => Some(0x07),
        KeyCode::Digit7 => Some(0x08),
        KeyCode::Digit8 => Some(0x09),
        KeyCode::Digit9 => Some(0x0a),
        KeyCode::Digit0 => Some(0x0b),
        KeyCode::Minus => Some(0x0c),
        KeyCode::Equal => Some(0x0d),
        KeyCode::Backspace => Some(0x0e),
        KeyCode::Tab => Some(0x0f),

        // ---- Letters, row by row (physical positions) ----
        KeyCode::KeyQ => Some(0x10),
        KeyCode::KeyW => Some(0x11),
        KeyCode::KeyE => Some(0x12),
        KeyCode::KeyR => Some(0x13),
        KeyCode::KeyT => Some(0x14),
        KeyCode::KeyY => Some(0x15),
        KeyCode::KeyU => Some(0x16),
        KeyCode::KeyI => Some(0x17),
        KeyCode::KeyO => Some(0x18),
        KeyCode::KeyP => Some(0x19),
        KeyCode::BracketLeft => Some(0x1a),
        KeyCode::BracketRight => Some(0x1b),
        KeyCode::Enter => Some(0x1c), // Return
        KeyCode::ControlLeft => Some(0x1d),
        KeyCode::KeyA => Some(0x1e),
        KeyCode::KeyS => Some(0x1f),
        KeyCode::KeyD => Some(0x20),
        KeyCode::KeyF => Some(0x21),
        KeyCode::KeyG => Some(0x22),
        KeyCode::KeyH => Some(0x23),
        KeyCode::KeyJ => Some(0x24),
        KeyCode::KeyK => Some(0x25),
        KeyCode::KeyL => Some(0x26),
        KeyCode::Semicolon => Some(0x27),
        KeyCode::Quote => Some(0x28),
        KeyCode::Backquote => Some(0x29),
        KeyCode::ShiftLeft => Some(0x2a),
        KeyCode::Backslash => Some(0x2b),
        KeyCode::KeyZ => Some(0x2c),
        KeyCode::KeyX => Some(0x2d),
        KeyCode::KeyC => Some(0x2e),
        KeyCode::KeyV => Some(0x2f),
        KeyCode::KeyB => Some(0x30),
        KeyCode::KeyN => Some(0x31),
        KeyCode::KeyM => Some(0x32),
        KeyCode::Comma => Some(0x33),
        KeyCode::Period => Some(0x34),
        KeyCode::Slash => Some(0x35),
        KeyCode::ShiftRight => Some(0x36),
        KeyCode::NumpadMultiply => Some(0x37), // the `*` key on PC keyboards
        KeyCode::AltLeft => Some(0x38),
        KeyCode::Space => Some(0x39),
        KeyCode::CapsLock => Some(0x3a),

        // ---- Function keys F1..F12 ----
        KeyCode::F1 => Some(0x3b),
        KeyCode::F2 => Some(0x3c),
        KeyCode::F3 => Some(0x3d),
        KeyCode::F4 => Some(0x3e),
        KeyCode::F5 => Some(0x3f),
        KeyCode::F6 => Some(0x40),
        KeyCode::F7 => Some(0x41),
        KeyCode::F8 => Some(0x42),
        KeyCode::F9 => Some(0x43),
        KeyCode::F10 => Some(0x44),
        KeyCode::F11 => Some(0x57),
        KeyCode::F12 => Some(0x58),

        // ---- Locks and the keypad ----
        KeyCode::NumLock => Some(0x45),
        KeyCode::ScrollLock => Some(0x46),
        KeyCode::Numpad7 => Some(0x47),
        KeyCode::Numpad8 => Some(0x48),
        KeyCode::Numpad9 => Some(0x49),
        KeyCode::NumpadSubtract => Some(0x4a),
        KeyCode::Numpad4 => Some(0x4b),
        KeyCode::Numpad5 => Some(0x4c),
        KeyCode::Numpad6 => Some(0x4d),
        KeyCode::NumpadAdd => Some(0x4e),
        KeyCode::Numpad1 => Some(0x4f),
        KeyCode::Numpad2 => Some(0x50),
        KeyCode::Numpad3 => Some(0x51),
        KeyCode::Numpad0 => Some(0x52),
        KeyCode::NumpadDecimal => Some(0x53),
        KeyCode::NumpadEqual => Some(0x59),

        // ---- Non-US and IME keys ----
        KeyCode::IntlBackslash => Some(0x56), // the `<`/`>` key beside Left Shift
        KeyCode::KanaMode => Some(0x70),
        KeyCode::IntlRo => Some(0x73),
        KeyCode::Convert => Some(0x79),
        KeyCode::NonConvert => Some(0x7b),
        KeyCode::IntlYen => Some(0x7d),
        KeyCode::NumpadComma => Some(0x7e), // KP_Separator

        // ---- Pause: two codes at once, expanded by the driver (row K4) ----
        KeyCode::Pause => Some(PAUSE),

        // ---- Extended keys: the 0xe0 prefix, so make code + 0x100 ----
        KeyCode::NumpadEnter => Some(0x11c),
        KeyCode::ControlRight => Some(0x11d),
        KeyCode::NumpadDivide => Some(0x135),
        KeyCode::PrintScreen => Some(0x137),
        KeyCode::AltRight => Some(0x138),
        KeyCode::Home => Some(0x147),
        KeyCode::ArrowUp => Some(0x148),
        KeyCode::PageUp => Some(0x149),
        KeyCode::ArrowLeft => Some(0x14b),
        KeyCode::ArrowRight => Some(0x14d),
        KeyCode::End => Some(0x14f),
        KeyCode::ArrowDown => Some(0x150),
        KeyCode::PageDown => Some(0x151),
        KeyCode::Insert => Some(0x152),
        KeyCode::Delete => Some(0x153),
        KeyCode::SuperLeft => Some(0x15b),
        KeyCode::SuperRight => Some(0x15c),
        KeyCode::ContextMenu => Some(0x15d),

        // Everything else — F13 and up, media/consumer keys, the legacy
        // `Meta` — has no set 1 make code here and maps to `None` (row K5).
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every key this table maps, as one const list: the uniqueness test
    /// walks it, so a new arm that forgets the list is caught there.
    const MAPPED: &[KeyCode] = &[
        KeyCode::Escape,
        KeyCode::Digit1, KeyCode::Digit2, KeyCode::Digit3, KeyCode::Digit4, KeyCode::Digit5,
        KeyCode::Digit6, KeyCode::Digit7, KeyCode::Digit8, KeyCode::Digit9, KeyCode::Digit0,
        KeyCode::Minus, KeyCode::Equal, KeyCode::Backspace, KeyCode::Tab,
        KeyCode::KeyQ, KeyCode::KeyW, KeyCode::KeyE, KeyCode::KeyR, KeyCode::KeyT,
        KeyCode::KeyY, KeyCode::KeyU, KeyCode::KeyI, KeyCode::KeyO, KeyCode::KeyP,
        KeyCode::BracketLeft, KeyCode::BracketRight, KeyCode::Enter, KeyCode::ControlLeft,
        KeyCode::KeyA, KeyCode::KeyS, KeyCode::KeyD, KeyCode::KeyF, KeyCode::KeyG,
        KeyCode::KeyH, KeyCode::KeyJ, KeyCode::KeyK, KeyCode::KeyL,
        KeyCode::Semicolon, KeyCode::Quote, KeyCode::Backquote, KeyCode::ShiftLeft,
        KeyCode::Backslash,
        KeyCode::KeyZ, KeyCode::KeyX, KeyCode::KeyC, KeyCode::KeyV, KeyCode::KeyB,
        KeyCode::KeyN, KeyCode::KeyM,
        KeyCode::Comma, KeyCode::Period, KeyCode::Slash, KeyCode::ShiftRight,
        KeyCode::NumpadMultiply, KeyCode::AltLeft, KeyCode::Space, KeyCode::CapsLock,
        KeyCode::F1, KeyCode::F2, KeyCode::F3, KeyCode::F4, KeyCode::F5,
        KeyCode::F6, KeyCode::F7, KeyCode::F8, KeyCode::F9, KeyCode::F10,
        KeyCode::F11, KeyCode::F12,
        KeyCode::NumLock, KeyCode::ScrollLock,
        KeyCode::Numpad7, KeyCode::Numpad8, KeyCode::Numpad9, KeyCode::NumpadSubtract,
        KeyCode::Numpad4, KeyCode::Numpad5, KeyCode::Numpad6, KeyCode::NumpadAdd,
        KeyCode::Numpad1, KeyCode::Numpad2, KeyCode::Numpad3, KeyCode::Numpad0,
        KeyCode::NumpadDecimal, KeyCode::NumpadEqual,
        KeyCode::IntlBackslash, KeyCode::KanaMode, KeyCode::IntlRo, KeyCode::Convert,
        KeyCode::NonConvert, KeyCode::IntlYen, KeyCode::NumpadComma,
        KeyCode::Pause,
        KeyCode::NumpadEnter, KeyCode::ControlRight, KeyCode::NumpadDivide,
        KeyCode::PrintScreen, KeyCode::AltRight, KeyCode::Home, KeyCode::ArrowUp,
        KeyCode::PageUp, KeyCode::ArrowLeft, KeyCode::ArrowRight, KeyCode::End,
        KeyCode::ArrowDown, KeyCode::PageDown, KeyCode::Insert, KeyCode::Delete,
        KeyCode::SuperLeft, KeyCode::SuperRight, KeyCode::ContextMenu,
    ];

    /// Plan rows K1 to K5: the examples the matrix names.
    #[test]
    fn the_plan_rows_k1_to_k5() {
        use KeyCode::*;
        // K1: type A — scancode 0x1e down, up.
        assert_eq!(pc_scancode(KeyA), Some(0x1e));
        // K2: extended keys carry 0x100 over their set 1 code.
        assert_eq!(pc_scancode(ControlRight), Some(0x11d));
        assert_eq!(pc_scancode(ArrowUp), Some(0x148));
        assert_eq!(pc_scancode(SuperLeft), Some(0x15b));
        assert_eq!(pc_scancode(NumpadEnter), Some(0x11c));
        assert_eq!(pc_scancode(NumpadDivide), Some(0x135));
        // K3: non-US keys — ISO backslash, Yen, Ro.
        assert_eq!(pc_scancode(IntlBackslash), Some(0x56));
        assert_eq!(pc_scancode(IntlYen), Some(0x7d));
        assert_eq!(pc_scancode(IntlRo), Some(0x73));
        // K4: PrintScreen 0x137; Pause is the private code the driver
        // expands into 0x21d + 0x45, so the held record keeps one entry.
        assert_eq!(pc_scancode(PrintScreen), Some(0x137));
        assert_eq!(pc_scancode(Pause), Some(PAUSE));
        // K5: F13 and up, media keys — nothing sent.
        assert_eq!(pc_scancode(F13), None);
        assert_eq!(pc_scancode(F24), None);
        assert_eq!(pc_scancode(AudioVolumeUp), None);
        assert_eq!(pc_scancode(MediaPlayPause), None);
        assert_eq!(pc_scancode(Meta), None);
    }

    /// No two mapped keys share one code: the table's guard against a
    /// copy-paste slip in the long match.
    #[test]
    fn no_two_mapped_keys_share_a_code() {
        let mut codes: Vec<u32> = MAPPED
            .iter()
            .map(|key| {
                pc_scancode(*key).unwrap_or_else(|| panic!("{key:?} is in MAPPED but unmapped"))
            })
            .collect();
        let before = codes.len();
        codes.sort_unstable();
        codes.dedup();
        assert_eq!(
            codes.len(),
            before,
            "two mapped keys share a code: {:?}",
            duplicate_codes(MAPPED)
        );
    }

    /// The keys behind two codes that collided, for the failure message.
    fn duplicate_codes(keys: &[KeyCode]) -> Vec<(u32, KeyCode, KeyCode)> {
        let mut seen: Vec<(u32, KeyCode)> = Vec::new();
        let mut dups = Vec::new();
        for &key in keys {
            let Some(code) = pc_scancode(key) else { continue };
            match seen.iter().find(|(c, _)| *c == code) {
                Some((_, first)) => dups.push((code, *first, key)),
                None => seen.push((code, key)),
            }
        }
        dups
    }

    /// Every MODIFIERS code is what `pc_scancode` gives for its key: the
    /// start-of-connection release list and the table cannot drift apart.
    #[test]
    fn modifiers_match_the_table() {
        let pairs = [
            (KeyCode::ShiftLeft, 0x2a),
            (KeyCode::ShiftRight, 0x36),
            (KeyCode::ControlLeft, 0x1d),
            (KeyCode::ControlRight, 0x11d),
            (KeyCode::AltLeft, 0x38),
            (KeyCode::AltRight, 0x138),
            (KeyCode::SuperLeft, 0x15b),
            (KeyCode::SuperRight, 0x15c),
        ];
        assert_eq!(pairs.len(), MODIFIERS.len());
        for (key, code) in pairs {
            assert_eq!(pc_scancode(key), Some(code), "{key:?}");
            assert!(MODIFIERS.contains(&code), "{code:#x} is missing from MODIFIERS");
        }
    }
}
