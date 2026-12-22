//! Maps a winit [`KeyCode`] to the X11 keysym it stands for on a **US
//! layout**, for the VNC input path (story 9.3, task 2).
//!
//! VNC's `KeyEvent` carries an X11 keysym, not a scancode or a winit key
//! code, so the window side has to translate before it can queue a press.
//! A printing key sends the character winit reported for the press
//! ([`keysym_for_press`]), so Shift+2 on a UK keyboard is `"`. A dead key
//! sends nothing — it never falls back to the table, its character rides the
//! next key. The table, by **physical position on a US keyboard**, covers
//! every other key.
//!
//! This module is the keysym table review P11 moved *out* of `vnc_client`:
//! putting it here keeps `winit` out of the capture crate, and it depends on
//! nothing but `winit::keyboard::KeyCode`, `winit::keyboard::NamedKey` and
//! [`crate::input_sink::KeyText`] — no `vnc_client` dependency. The returned
//! `u32` is the raw keysym the driver sends in a
//! `vnc_client::input::VncInput::Key`.
//!
//! Keys with no US keysym (or none this story maps) return `None`; the
//! caller treats that as "nothing sent" (matrix row *Unmapped key*,
//! E09-REQ-11).
//!
//! # Notes
//!
//! - [`keysym_for_key_code`] gives the **unshifted** keysym (`KeyA` → `0x61`).
//!   With Shift held, [`keysym_with_shift`] gives the shifted one (`0x41`,
//!   `Digit1` → `!`). RFC 6143 §7.5.4 wants that glyph sent alongside the
//!   Shift press, and macOS types the keysym it is sent: Shift plus a plain
//!   `1` typed `1`.
//! - `SuperLeft`/`SuperRight` are the Windows/Super keys on Linux; winit
//!   reports them under those names. The legacy plain `Meta` variant ("also
//!   called Super" in winit's own docs) maps to `Super_L` for safety, though
//!   Linux never emits it.
//! - Function keys stop at F24 (the plan's range); F25..=F35 exist in winit
//!   but are left unmapped.
//! - `Compose` and `AltGraph` are `NamedKey` variants, not `KeyCode`
//!   variants, in winit 0.30, so this table cannot produce them. AltGr
//!   arrives as `Key::Named(NamedKey::AltGraph)`, which [`keysym_for_press`]
//!   sends as [`ISO_LEVEL3_SHIFT`] (0xfe03), never as Alt (row V4); the
//!   driver's start-of-connection release list (task 3) still names
//!   `Multi_key`/`ISO_Level3_Shift` directly as constants.

use winit::keyboard::{KeyCode, NamedKey};

use crate::input_sink::KeyText;

/// The X11 keysym for ISO_Level3_Shift (AltGr). winit reports AltGr as
/// `NamedKey::AltGraph`, not a `KeyCode`, so the table cannot produce it;
/// [`keysym_for_press`] names it from the reported [`KeyText`] instead
/// (matrix row V4).
pub const ISO_LEVEL3_SHIFT: u32 = 0xfe03;

/// The X11 keysym for `code` on a US layout, or `None` when this table does
/// not map it.
pub fn keysym_for_key_code(code: KeyCode) -> Option<u32> {
    match code {
        // ---- Letters (lowercase; see `keysym_with_shift`) ----
        KeyCode::KeyA => Some(0x61),
        KeyCode::KeyB => Some(0x62),
        KeyCode::KeyC => Some(0x63),
        KeyCode::KeyD => Some(0x64),
        KeyCode::KeyE => Some(0x65),
        KeyCode::KeyF => Some(0x66),
        KeyCode::KeyG => Some(0x67),
        KeyCode::KeyH => Some(0x68),
        KeyCode::KeyI => Some(0x69),
        KeyCode::KeyJ => Some(0x6a),
        KeyCode::KeyK => Some(0x6b),
        KeyCode::KeyL => Some(0x6c),
        KeyCode::KeyM => Some(0x6d),
        KeyCode::KeyN => Some(0x6e),
        KeyCode::KeyO => Some(0x6f),
        KeyCode::KeyP => Some(0x70),
        KeyCode::KeyQ => Some(0x71),
        KeyCode::KeyR => Some(0x72),
        KeyCode::KeyS => Some(0x73),
        KeyCode::KeyT => Some(0x74),
        KeyCode::KeyU => Some(0x75),
        KeyCode::KeyV => Some(0x76),
        KeyCode::KeyW => Some(0x77),
        KeyCode::KeyX => Some(0x78),
        KeyCode::KeyY => Some(0x79),
        KeyCode::KeyZ => Some(0x7a),

        // ---- Digits (top row) ----
        KeyCode::Digit0 => Some(0x30),
        KeyCode::Digit1 => Some(0x31),
        KeyCode::Digit2 => Some(0x32),
        KeyCode::Digit3 => Some(0x33),
        KeyCode::Digit4 => Some(0x34),
        KeyCode::Digit5 => Some(0x35),
        KeyCode::Digit6 => Some(0x36),
        KeyCode::Digit7 => Some(0x37),
        KeyCode::Digit8 => Some(0x38),
        KeyCode::Digit9 => Some(0x39),

        // ---- US punctuation and space ----
        KeyCode::Space => Some(0x20),
        KeyCode::Quote => Some(0x27), // '
        KeyCode::Comma => Some(0x2c),
        KeyCode::Minus => Some(0x2d),
        KeyCode::Period => Some(0x2e),
        KeyCode::Slash => Some(0x2f),
        KeyCode::Semicolon => Some(0x3b),
        KeyCode::Equal => Some(0x3d),
        KeyCode::BracketLeft => Some(0x5b), // [
        KeyCode::Backslash => Some(0x5c),
        KeyCode::BracketRight => Some(0x5d), // ]
        KeyCode::Backquote => Some(0x60),    // `
        // The `<`/`>` key left of Left Shift on ISO layouts; on a US ANSI
        // keyboard it is not present, but mapping it is harmless.
        KeyCode::IntlBackslash => Some(0x3c),

        // ---- Function keys F1..F24 (0xffbe..=0xffd5) ----
        KeyCode::F1 => Some(0xffbe),
        KeyCode::F2 => Some(0xffbf),
        KeyCode::F3 => Some(0xffc0),
        KeyCode::F4 => Some(0xffc1),
        KeyCode::F5 => Some(0xffc2),
        KeyCode::F6 => Some(0xffc3),
        KeyCode::F7 => Some(0xffc4),
        KeyCode::F8 => Some(0xffc5),
        KeyCode::F9 => Some(0xffc6),
        KeyCode::F10 => Some(0xffc7),
        KeyCode::F11 => Some(0xffc8),
        KeyCode::F12 => Some(0xffc9),
        KeyCode::F13 => Some(0xffca),
        KeyCode::F14 => Some(0xffcb),
        KeyCode::F15 => Some(0xffcc),
        KeyCode::F16 => Some(0xffcd),
        KeyCode::F17 => Some(0xffce),
        KeyCode::F18 => Some(0xffcf),
        KeyCode::F19 => Some(0xffd0),
        KeyCode::F20 => Some(0xffd1),
        KeyCode::F21 => Some(0xffd2),
        KeyCode::F22 => Some(0xffd3),
        KeyCode::F23 => Some(0xffd4),
        KeyCode::F24 => Some(0xffd5),

        // ---- Navigation and editing ----
        KeyCode::Escape => Some(0xff1b),
        KeyCode::Tab => Some(0xff09),
        KeyCode::Enter => Some(0xff0d), // Return
        KeyCode::Backspace => Some(0xff08),
        KeyCode::Insert => Some(0xff63),
        KeyCode::Delete => Some(0xffff),
        KeyCode::Home => Some(0xff50),
        KeyCode::End => Some(0xff57),
        KeyCode::PageUp => Some(0xff55),   // Prior
        KeyCode::PageDown => Some(0xff56), // Next
        KeyCode::ArrowLeft => Some(0xff51),
        KeyCode::ArrowUp => Some(0xff52),
        KeyCode::ArrowRight => Some(0xff53),
        KeyCode::ArrowDown => Some(0xff54),
        KeyCode::PrintScreen => Some(0xff61), // Print
        KeyCode::ScrollLock => Some(0xff14),
        KeyCode::Pause => Some(0xff13),
        KeyCode::ContextMenu => Some(0xff67), // Menu

        // ---- Keypad (the numeric keypad, when present) ----
        KeyCode::Numpad0 => Some(0xffb0),
        KeyCode::Numpad1 => Some(0xffb1),
        KeyCode::Numpad2 => Some(0xffb2),
        KeyCode::Numpad3 => Some(0xffb3),
        KeyCode::Numpad4 => Some(0xffb4),
        KeyCode::Numpad5 => Some(0xffb5),
        KeyCode::Numpad6 => Some(0xffb6),
        KeyCode::Numpad7 => Some(0xffb7),
        KeyCode::Numpad8 => Some(0xffb8),
        KeyCode::Numpad9 => Some(0xffb9),
        KeyCode::NumpadMultiply => Some(0xffaa), // the `*` key on PC keyboards
        KeyCode::NumpadAdd => Some(0xffab),
        KeyCode::NumpadSubtract => Some(0xffad),
        KeyCode::NumpadDecimal => Some(0xffae),
        KeyCode::NumpadDivide => Some(0xffaf),
        KeyCode::NumpadComma => Some(0xffac), // KP_Separator
        KeyCode::NumpadEnter => Some(0xff8d),
        KeyCode::NumpadEqual => Some(0xffbd),

        // ---- Modifier keys (0xffe1..=0xffec) ----
        KeyCode::ShiftLeft => Some(0xffe1),
        KeyCode::ShiftRight => Some(0xffe2),
        KeyCode::ControlLeft => Some(0xffe3),
        KeyCode::ControlRight => Some(0xffe4),
        KeyCode::CapsLock => Some(0xffe5),
        KeyCode::AltLeft => Some(0xffe9),
        KeyCode::AltRight => Some(0xffea),
        KeyCode::SuperLeft => Some(0xffeb),
        KeyCode::SuperRight => Some(0xffec),
        KeyCode::NumLock => Some(0xff7f),
        // Legacy plain `Meta` ("also called Super" in winit); Linux never
        // emits it, but map it to Super for cross-platform safety.
        KeyCode::Meta => Some(0xffeb),

        // Everything else — Hyper, Fn, media/consumer keys, the Sun
        // `NumpadStar`, F25..=F35, layout-specific keys — has no US keysym in
        // this table and maps to `None` (matrix row *Unmapped key*).
        _ => None,
    }
}

/// The keysym to send for `code` when Shift is or is not held, on a US
/// layout. Keys without a shifted glyph (function, navigation, keypad and
/// modifier keys, Space) keep their plain keysym.
pub fn keysym_with_shift(code: KeyCode, shift: bool) -> Option<u32> {
    let plain = keysym_for_key_code(code)?;
    if !shift {
        return Some(plain);
    }
    // Latin-1 keysyms equal their character code.
    let shifted = match plain {
        0x61..=0x7a => plain - 0x20, // a-z
        0x31 => 0x21,                // 1 !
        0x32 => 0x40,                // 2 @
        0x33 => 0x23,                // 3 #
        0x34 => 0x24,                // 4 $
        0x35 => 0x25,                // 5 %
        0x36 => 0x5e,                // 6 ^
        0x37 => 0x26,                // 7 &
        0x38 => 0x2a,                // 8 *
        0x39 => 0x28,                // 9 (
        0x30 => 0x29,                // 0 )
        0x27 => 0x22,                // ' "
        0x2c => 0x3c,                // , <
        0x2d => 0x5f,                // - _
        0x2e => 0x3e,                // . >
        0x2f => 0x3f,                // / ?
        0x3b => 0x3a,                // ; :
        0x3d => 0x2b,                // = +
        0x5b => 0x7b,                // [ {
        0x5c => 0x7c,                // \ |
        0x5d => 0x7d,                // ] }
        0x60 => 0x7e,                // ` ~
        0x3c => 0x3e,                // < > (the extra ISO key)
        other => other,
    };
    Some(shifted)
}

/// The keysym for a keypad press that is not the digit the table names:
/// with Num Lock off the keypad sends navigation keys — winit reports the
/// navigation `NamedKey` while the physical code stays the keypad's — and
/// the German keypad's decimal key types `,` (rows V10, V11). Everything
/// else is `None`, and the caller resolves it through the table and the
/// reported character.
fn keypad_keysym(code: KeyCode, key_text: KeyText) -> Option<u32> {
    match (code, key_text) {
        // Num Lock off: winit reports the navigation key the pad stands for.
        (KeyCode::Numpad7, KeyText::Named(NamedKey::Home)) => Some(0xff95),       // KP_Home
        (KeyCode::Numpad4, KeyText::Named(NamedKey::ArrowLeft)) => Some(0xff96),  // KP_Left
        (KeyCode::Numpad8, KeyText::Named(NamedKey::ArrowUp)) => Some(0xff97),    // KP_Up
        (KeyCode::Numpad6, KeyText::Named(NamedKey::ArrowRight)) => Some(0xff98), // KP_Right
        (KeyCode::Numpad2, KeyText::Named(NamedKey::ArrowDown)) => Some(0xff99),  // KP_Down
        (KeyCode::Numpad9, KeyText::Named(NamedKey::PageUp)) => Some(0xff9a),     // KP_Prior
        (KeyCode::Numpad3, KeyText::Named(NamedKey::PageDown)) => Some(0xff9b),   // KP_Next
        (KeyCode::Numpad1, KeyText::Named(NamedKey::End)) => Some(0xff9c),        // KP_End
        (KeyCode::Numpad0, KeyText::Named(NamedKey::Insert)) => Some(0xff9e),     // KP_Insert
        (KeyCode::NumpadDecimal, KeyText::Named(NamedKey::Delete)) => Some(0xff9f), // KP_Delete
        // winit reports Numpad5 with Num Lock off as Unidentified with no
        // text: that is KP_Begin.
        (KeyCode::Numpad5, KeyText::NoCharacter) => Some(0xff9d),
        // The German keypad's decimal key types `,`: KP_Separator (row V11).
        (KeyCode::NumpadDecimal, KeyText::Char(',')) => Some(0xffac),
        _ => None,
    }
}

/// The letter a shortcut means, whatever Caps Lock does to its case. Without
/// Shift that is the small letter. With Shift an ASCII letter is a capital;
/// any other character stays as reported, because Shift can give a different
/// letter there (Italian `è` and `é`).
fn letter_with_shift(ch: char, shift: bool) -> char {
    if shift {
        return ch.to_ascii_uppercase();
    }
    let mut lower = ch.to_lowercase();
    match (lower.next(), lower.next()) {
        (Some(letter), None) if u32::from(letter) <= 0xff => letter,
        _ => ch,
    }
}

/// The keysym for one key press. `key_text` is what winit reported for the
/// press (the window builds it with `input_sink::key_text`), or `None` when
/// the caller has no character information — then the US table decides.
/// `shift` is whether Shift is held and `shortcut` whether Ctrl, Alt or
/// Super is held (matrix rows V4, V6-V9, V12).
pub fn keysym_for_press(
    code: KeyCode,
    key_text: Option<KeyText>,
    shift: bool,
    shortcut: bool,
) -> Option<u32> {
    let table = keysym_with_shift(code, shift);
    let Some(key_text) = key_text else {
        // No character information: the US table, with Shift.
        return table;
    };
    // The keypad is special twice over: with Num Lock off it sends the
    // navigation keys (rows V10), and the German decimal key types `,`
    // (row V11). The physical code says which key, the report says which
    // mode.
    if let Some(keysym) = keypad_keysym(code, key_text) {
        return Some(keysym);
    }
    match key_text {
        // A dead key carries no character: nothing goes out, never the
        // US-table character (row V1). A shortcut composes nothing, so there
        // the key means its own character: Ctrl+' on US International.
        KeyText::Dead(accent) if shortcut => match accent {
            Some('\u{00b4}') => Some(u32::from('\'')),
            Some('\u{00a8}') => Some(u32::from('"')),
            Some(ch) if u32::from(ch) <= 0xff && !ch.is_control() => Some(u32::from(ch)),
            Some(_) => table,
            // Any key inside an unfinished Compose sequence.
            None => None,
        },
        KeyText::Dead(_) => None,
        // A cancelled or multi-character compose, or a key winit cannot name
        // (a level-5 shift, a disabled Caps Lock): nothing goes out, never
        // what the physical key would be on a US keyboard (row V3).
        KeyText::NoCharacter => None,
        // AltGr is ISO_Level3_Shift, never Alt_R (row V4).
        KeyText::AltGraph => Some(ISO_LEVEL3_SHIFT),
        // The Compose key works on this side only: sending the key it sits on
        // (right Alt, Caps Lock) would open menus or switch capitals there.
        KeyText::Named(NamedKey::Compose) => None,
        // Every other named key (Enter, Alt, …) rides the physical key's
        // table entry (row V6).
        KeyText::Named(_) => table,
        KeyText::Char(ch) => {
            // Function, navigation, keypad and modifier keys are named by the
            // table; only keys it treats as printing use the character.
            if table.is_some_and(|keysym| keysym > 0xff) {
                return table;
            }
            // A shortcut on a non-Latin layout still means the Latin key
            // (row V9, Russian Ctrl+С). Latin-1 characters (at or below
            // U+00FF) are not this case — they are sent as themselves
            // (row V8).
            if shortcut && u32::from(ch) > 0xff && table.is_some() {
                return table;
            }
            // Caps Lock and a shortcut (row V7): with Caps Lock on, Ctrl+C
            // reports 'C' and Ctrl+Shift+C reports 'c', so the case follows
            // `shift`, not the case of the character winit reported.
            let ch = if shortcut { letter_with_shift(ch, shift) } else { ch };
            // Plain typing: the character itself. X11: Latin-1 keysyms equal
            // the code point; the rest of Unicode is offset by 0x0100_0000.
            if !ch.is_control() {
                let point = u32::from(ch);
                return Some(if point <= 0xff { point } else { 0x0100_0000 + point });
            }
            table
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input_sink::key_text;
    use winit::keyboard::{Key, NamedKey, NativeKey};

    /// The whole chain a press rides: the window builds the [`KeyText`] from
    /// what winit reported, then the sink decides the keysym from it.
    fn press_keysym(
        key: &Key,
        text: Option<&str>,
        code: KeyCode,
        shift: bool,
        shortcut: bool,
    ) -> Option<u32> {
        keysym_for_press(code, Some(key_text(key, text, code)), shift, shortcut)
    }

    /// The local layout's character wins for printing keys (UK examples).
    #[test]
    fn the_local_layout_picks_the_glyph() {
        use KeyCode::*;
        assert_eq!(keysym_for_press(Digit2, Some(KeyText::Char('"')), true, false), Some(0x22));
        assert_eq!(keysym_for_press(Digit3, Some(KeyText::Char('£')), true, false), Some(0xa3));
        assert_eq!(keysym_for_press(Quote, Some(KeyText::Char('@')), true, false), Some(0x40));
        assert_eq!(keysym_for_press(Backslash, Some(KeyText::Char('#')), false, false), Some(0x23));
        assert_eq!(keysym_for_press(KeyA, Some(KeyText::Char('A')), true, false), Some(0x41));
        assert_eq!(keysym_for_press(Digit4, Some(KeyText::Char('€')), false, false), Some(0x0100_20ac));
        // No character: the US table, with Shift.
        assert_eq!(keysym_for_press(Digit1, None, true, false), Some(0x21));
        assert_eq!(keysym_for_press(Space, None, false, false), Some(0x20));
        // Keys the table names are not replaced by a character.
        assert_eq!(keysym_for_press(Numpad1, Some(KeyText::Char('1')), false, false), Some(0xffb1));
        assert_eq!(keysym_for_press(Enter, Some(KeyText::Char('\r')), false, false), Some(0xff0d));
        // Shortcuts on a non-Latin layout keep the Latin key.
        assert_eq!(keysym_for_press(KeyC, Some(KeyText::Char('с')), false, true), Some(0x63));
        assert_eq!(keysym_for_press(KeyC, Some(KeyText::Char('c')), false, true), Some(0x63));
    }

    /// A dead key types nothing, but Ctrl with it is a shortcut of its own.
    #[test]
    fn a_dead_key_with_a_shortcut_sends_its_character() {
        for (accent, code, keysym) in [
            (Some('\u{00b4}'), KeyCode::Quote, 0x27),
            (Some('\u{00a8}'), KeyCode::Quote, 0x22),
            (Some('`'), KeyCode::Backquote, 0x60),
            (Some('\u{02c7}'), KeyCode::Equal, 0x3d),
        ] {
            let key = Key::Dead(accent);
            assert_eq!(press_keysym(&key, None, code, false, true), Some(keysym), "{accent:?}");
            assert_eq!(press_keysym(&key, None, code, false, false), None, "{accent:?}");
        }
        // Inside a Compose sequence winit reports a dead key without a
        // character for any key: AZERTY Ctrl+A must not become Ctrl+Q.
        assert_eq!(press_keysym(&Key::Dead(None), None, KeyCode::KeyQ, false, true), None);
    }

    /// Compose is a local key, whichever key it was put on.
    #[test]
    fn the_compose_key_is_not_sent() {
        let compose = Key::Named(NamedKey::Compose);
        for code in [KeyCode::AltRight, KeyCode::CapsLock, KeyCode::ContextMenu] {
            assert_eq!(press_keysym(&compose, None, code, false, false), None, "{code:?}");
        }
    }

    /// Keypad Delete stays KP_Delete where the platform reports a control
    /// character with it.
    #[test]
    fn a_control_character_does_not_hide_a_named_key() {
        let delete = Key::Named(NamedKey::Delete);
        assert_eq!(press_keysym(&delete, Some("\u{7f}"), KeyCode::NumpadDecimal, false, false), Some(0xff9f));
        assert_eq!(press_keysym(&delete, Some("\u{7f}"), KeyCode::Delete, false, false), Some(0xffff));
        let enter = Key::Named(NamedKey::Enter);
        assert_eq!(press_keysym(&enter, Some("\r"), KeyCode::Enter, false, false), Some(0xff0d));
    }

    /// Alt or Super set up as Meta (`altwin:meta_alt`, `altwin:meta_win`):
    /// winit has no name for the key, and it must still go out. Other keys it
    /// cannot name send nothing: the level-5 shift, a disabled Caps Lock.
    #[test]
    fn only_meta_is_sent_among_the_keys_winit_cannot_name() {
        for (code, native, keysym) in [
            (KeyCode::AltLeft, 0xffe7, Some(0xffe9)),
            (KeyCode::AltRight, 0xffe8, Some(0xffea)),
            (KeyCode::SuperLeft, 0xffe7, Some(0xffeb)),
            (KeyCode::ControlRight, 0xfe11, None),
            (KeyCode::AltRight, 0xfe11, None),
            (KeyCode::CapsLock, 0x00ff_ffff, None),
            (KeyCode::KeyA, 0, None),
        ] {
            let key = Key::Unidentified(NativeKey::Xkb(native));
            assert_eq!(press_keysym(&key, None, code, true, false), keysym, "{code:?}");
        }
    }

    /// Row V6: right Alt on a US layout — winit reports `Named(Alt)`, which
    /// rides the physical key's table entry: Alt_R (Option on a Mac).
    #[test]
    fn v6_right_alt_on_a_us_layout_sends_alt_r() {
        let alt = Key::Named(NamedKey::Alt);
        assert_eq!(press_keysym(&alt, None, KeyCode::AltRight, false, false), Some(0xffea));
        // The table has no shifted variant for modifiers: Shift changes it
        // not.
        assert_eq!(press_keysym(&alt, None, KeyCode::AltRight, true, false), Some(0xffea));
    }

    /// Row V7: Caps Lock and a shortcut. With Caps Lock on, Ctrl+C reports
    /// 'C' and Ctrl+Shift+C reports 'c' — the case follows `shift`, not the
    /// character winit reported.
    #[test]
    fn v7_caps_lock_and_a_shortcut_use_shift_for_the_letter_case() {
        // Caps Lock on, Ctrl+C: 'C' with no Shift → 'c'.
        let caps_c = Key::Character("C".into());
        assert_eq!(press_keysym(&caps_c, None, KeyCode::KeyC, false, true), Some(0x63));
        // Ctrl+Shift+C with Caps Lock on: 'c' with Shift → 'C'.
        let shift_c = Key::Character("c".into());
        assert_eq!(press_keysym(&shift_c, None, KeyCode::KeyC, true, true), Some(0x43));
        // Outside ASCII only the case without Shift is certain: Italian
        // Shift+è is `é`, and stays that.
        for (reported, shift, keysym) in [("Ö", false, 0xf6), ("Ö", true, 0xd6), ("é", true, 0xe9), ("ß", false, 0xdf)] {
            let key = Key::Character(reported.into());
            assert_eq!(press_keysym(&key, None, KeyCode::Semicolon, shift, true), Some(keysym), "{reported}");
        }
    }

    /// Row V8: a shortcut with a Latin-1 character sends the character —
    /// German Ctrl+ö and UK Super+Shift+3 are at or below U+00FF, so they
    /// are not the V9 fallback.
    #[test]
    fn v8_shortcut_with_a_latin1_character_sends_it() {
        let o_diaeresis = Key::Character("ö".into());
        assert_eq!(press_keysym(&o_diaeresis, None, KeyCode::Semicolon, false, true), Some(0xf6));
        let pound = Key::Character("£".into());
        assert_eq!(press_keysym(&pound, None, KeyCode::Digit3, true, true), Some(0xa3));
    }

    /// Row V9: a shortcut on a non-Latin layout still means the Latin key —
    /// Russian Ctrl+С sends the US table's 'c'.
    #[test]
    fn v9_shortcut_on_a_non_latin_layout_keeps_the_latin_key() {
        let cyr_c = Key::Character("с".into());
        assert_eq!(press_keysym(&cyr_c, None, KeyCode::KeyC, false, true), Some(0x63));
    }

    /// Row V10: the keypad with Num Lock off sends the navigation keysyms.
    /// winit reports the navigation named key while the physical code stays
    /// the keypad's; Numpad5 comes as Unidentified with no text.
    #[test]
    fn v10_keypad_with_num_lock_off_sends_navigation_keysyms() {
        let pad = [
            (Key::Named(NamedKey::Home), KeyCode::Numpad7, 0xff95),        // KP_Home
            (Key::Named(NamedKey::ArrowLeft), KeyCode::Numpad4, 0xff96),   // KP_Left
            (Key::Named(NamedKey::ArrowUp), KeyCode::Numpad8, 0xff97),     // KP_Up
            (Key::Named(NamedKey::ArrowRight), KeyCode::Numpad6, 0xff98),  // KP_Right
            (Key::Named(NamedKey::ArrowDown), KeyCode::Numpad2, 0xff99),   // KP_Down
            (Key::Named(NamedKey::PageUp), KeyCode::Numpad9, 0xff9a),      // KP_Prior
            (Key::Named(NamedKey::PageDown), KeyCode::Numpad3, 0xff9b),    // KP_Next
            (Key::Named(NamedKey::End), KeyCode::Numpad1, 0xff9c),         // KP_End
            (Key::Named(NamedKey::Insert), KeyCode::Numpad0, 0xff9e),      // KP_Insert
            (Key::Named(NamedKey::Delete), KeyCode::NumpadDecimal, 0xff9f), // KP_Delete
        ];
        for (key, code, keysym) in pad {
            assert_eq!(press_keysym(&key, None, code, false, false), Some(keysym), "{code:?}");
        }
        // winit reports Numpad5 with Num Lock off as Unidentified with no
        // text: KP_Begin.
        let five = Key::Unidentified(NativeKey::Unidentified);
        assert_eq!(press_keysym(&five, None, KeyCode::Numpad5, false, false), Some(0xff9d));
        // Num Lock on: the digit itself, from the table.
        let digit_four = Key::Character("4".into());
        assert_eq!(
            press_keysym(&digit_four, Some("4"), KeyCode::Numpad4, false, false),
            Some(0xffb4)
        );
    }

    /// Row V11: the German keypad's decimal key types `,` — KP_Separator,
    /// not the table's KP_Decimal. With Num Lock on it types `.` and the
    /// table's KP_Decimal stands.
    #[test]
    fn v11_keypad_decimal_sends_what_it_types() {
        let comma = Key::Character(",".into());
        assert_eq!(
            press_keysym(&comma, Some(","), KeyCode::NumpadDecimal, false, false),
            Some(0xffac)
        );
        let dot = Key::Character(".".into());
        assert_eq!(
            press_keysym(&dot, Some("."), KeyCode::NumpadDecimal, false, false),
            Some(0xffae)
        );
    }

    /// Row V12: plain typing sends the character it carries — UK Shift+2 is
    /// '"', and Caps Lock without a shortcut types 'A' as itself.
    #[test]
    fn v12_plain_typing_is_the_character_it_carries() {
        let quote = Key::Character("\"".into());
        assert_eq!(press_keysym(&quote, None, KeyCode::Digit2, true, false), Some(0x22));
        let caps_a = Key::Character("A".into());
        assert_eq!(press_keysym(&caps_a, None, KeyCode::KeyA, false, false), Some(0x41));
    }

    /// Shift selects the US shifted glyph for every printing key and leaves
    /// the rest alone.
    #[test]
    fn shift_selects_the_shifted_glyph() {
        use KeyCode::*;
        for (code, glyph) in [
            (Digit1, '!'), (Digit2, '@'), (Digit3, '#'), (Digit4, '$'), (Digit5, '%'),
            (Digit6, '^'), (Digit7, '&'), (Digit8, '*'), (Digit9, '('), (Digit0, ')'),
            (KeyA, 'A'), (KeyZ, 'Z'), (Quote, '"'), (Comma, '<'), (Minus, '_'),
            (Period, '>'), (Slash, '?'), (Semicolon, ':'), (Equal, '+'),
            (BracketLeft, '{'), (Backslash, '|'), (BracketRight, '}'), (Backquote, '~'),
        ] {
            assert_eq!(keysym_with_shift(code, true), Some(u32::from(glyph)), "{code:?}");
            assert_eq!(keysym_with_shift(code, false), keysym_for_key_code(code));
        }
        for code in [Space, Enter, Tab, F4, ArrowLeft, Numpad1, ShiftLeft, ControlLeft] {
            assert_eq!(keysym_with_shift(code, true), keysym_for_key_code(code), "{code:?}");
        }
        assert_eq!(keysym_with_shift(Fn, true), None);
    }

    /// E09-REQ-11 table test: every mapped key produces the keysym the
    /// matrix names, across each category.
    #[test]
    fn keysym_table_matches_the_matrix() {
        // Letters are lowercase without Shift.
        assert_eq!(keysym_for_key_code(KeyCode::KeyA), Some(0x61));
        assert_eq!(keysym_for_key_code(KeyCode::KeyZ), Some(0x7a));
        // Digits.
        assert_eq!(keysym_for_key_code(KeyCode::Digit0), Some(0x30));
        assert_eq!(keysym_for_key_code(KeyCode::Digit9), Some(0x39));
        // A sample of punctuation and space.
        assert_eq!(keysym_for_key_code(KeyCode::Space), Some(0x20));
        assert_eq!(keysym_for_key_code(KeyCode::Quote), Some(0x27));
        assert_eq!(keysym_for_key_code(KeyCode::Semicolon), Some(0x3b));
        assert_eq!(keysym_for_key_code(KeyCode::Slash), Some(0x2f));
        assert_eq!(keysym_for_key_code(KeyCode::Backquote), Some(0x60));
        assert_eq!(keysym_for_key_code(KeyCode::BracketLeft), Some(0x5b));
        // Function keys: first, a middle, and the last the plan names.
        assert_eq!(keysym_for_key_code(KeyCode::F1), Some(0xffbe));
        assert_eq!(keysym_for_key_code(KeyCode::F12), Some(0xffc9));
        assert_eq!(keysym_for_key_code(KeyCode::F24), Some(0xffd5));
        // Navigation and editing.
        assert_eq!(keysym_for_key_code(KeyCode::Escape), Some(0xff1b));
        assert_eq!(keysym_for_key_code(KeyCode::Enter), Some(0xff0d));
        assert_eq!(keysym_for_key_code(KeyCode::Backspace), Some(0xff08));
        assert_eq!(keysym_for_key_code(KeyCode::ArrowUp), Some(0xff52));
        assert_eq!(keysym_for_key_code(KeyCode::PageDown), Some(0xff56));
        assert_eq!(keysym_for_key_code(KeyCode::Delete), Some(0xffff));
        assert_eq!(keysym_for_key_code(KeyCode::ContextMenu), Some(0xff67));
        // Keypad.
        assert_eq!(keysym_for_key_code(KeyCode::Numpad5), Some(0xffb5));
        assert_eq!(keysym_for_key_code(KeyCode::NumpadEnter), Some(0xff8d));
        assert_eq!(keysym_for_key_code(KeyCode::NumpadDivide), Some(0xffaf));
        assert_eq!(keysym_for_key_code(KeyCode::NumpadMultiply), Some(0xffaa));
        // Modifiers in the 0xffe1..=0xffec range.
        assert_eq!(keysym_for_key_code(KeyCode::ShiftLeft), Some(0xffe1));
        assert_eq!(keysym_for_key_code(KeyCode::ShiftRight), Some(0xffe2));
        assert_eq!(keysym_for_key_code(KeyCode::ControlLeft), Some(0xffe3));
        assert_eq!(keysym_for_key_code(KeyCode::ControlRight), Some(0xffe4));
        assert_eq!(keysym_for_key_code(KeyCode::CapsLock), Some(0xffe5));
        assert_eq!(keysym_for_key_code(KeyCode::AltLeft), Some(0xffe9));
        assert_eq!(keysym_for_key_code(KeyCode::AltRight), Some(0xffea));
        assert_eq!(keysym_for_key_code(KeyCode::SuperLeft), Some(0xffeb));
        assert_eq!(keysym_for_key_code(KeyCode::SuperRight), Some(0xffec));
        // The legacy plain Meta maps to Super.
        assert_eq!(keysym_for_key_code(KeyCode::Meta), Some(0xffeb));
    }

    /// Keys with no US keysym in this table map to `None` (matrix row
    /// *Unmapped key*, E09-REQ-11): the caller sends nothing.
    #[test]
    fn unmapped_keys_return_none() {
        assert_eq!(keysym_for_key_code(KeyCode::Hyper), None);
        assert_eq!(keysym_for_key_code(KeyCode::Fn), None);
        assert_eq!(keysym_for_key_code(KeyCode::F25), None);
        assert_eq!(keysym_for_key_code(KeyCode::AudioVolumeUp), None);
        assert_eq!(keysym_for_key_code(KeyCode::Power), None);
        assert_eq!(keysym_for_key_code(KeyCode::Eject), None);
        assert_eq!(keysym_for_key_code(KeyCode::NumpadStar), None);
    }

    /// Every letter and digit maps, and letters are exactly the lowercase
    /// ASCII range — guards against a typo in the big table.
    #[test]
    fn all_letters_and_digits_map() {
        for offset in 0..26u32 {
            let code = letter_code(offset);
            assert_eq!(
                keysym_for_key_code(code),
                Some(0x61 + offset),
                "letter at offset {offset} maps to its lowercase keysym"
            );
        }
        for offset in 0..10u32 {
            let code = digit_code(offset);
            assert_eq!(
                keysym_for_key_code(code),
                Some(0x30 + offset),
                "digit at offset {offset} maps to its keysym"
            );
        }
    }

    // winit's KeyCode is not a numbered enum, so the two range tests above
    // build the per-offset variants by name. These helpers keep that noise out
    // of the test body.
    fn letter_code(offset: u32) -> KeyCode {
        match offset {
            0 => KeyCode::KeyA,
            1 => KeyCode::KeyB,
            2 => KeyCode::KeyC,
            3 => KeyCode::KeyD,
            4 => KeyCode::KeyE,
            5 => KeyCode::KeyF,
            6 => KeyCode::KeyG,
            7 => KeyCode::KeyH,
            8 => KeyCode::KeyI,
            9 => KeyCode::KeyJ,
            10 => KeyCode::KeyK,
            11 => KeyCode::KeyL,
            12 => KeyCode::KeyM,
            13 => KeyCode::KeyN,
            14 => KeyCode::KeyO,
            15 => KeyCode::KeyP,
            16 => KeyCode::KeyQ,
            17 => KeyCode::KeyR,
            18 => KeyCode::KeyS,
            19 => KeyCode::KeyT,
            20 => KeyCode::KeyU,
            21 => KeyCode::KeyV,
            22 => KeyCode::KeyW,
            23 => KeyCode::KeyX,
            24 => KeyCode::KeyY,
            _ => KeyCode::KeyZ,
        }
    }

    fn digit_code(offset: u32) -> KeyCode {
        match offset {
            0 => KeyCode::Digit0,
            1 => KeyCode::Digit1,
            2 => KeyCode::Digit2,
            3 => KeyCode::Digit3,
            4 => KeyCode::Digit4,
            5 => KeyCode::Digit5,
            6 => KeyCode::Digit6,
            7 => KeyCode::Digit7,
            8 => KeyCode::Digit8,
            _ => KeyCode::Digit9,
        }
    }
}
