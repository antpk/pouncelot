//! [`InputSink`] that forwards keyboard and mouse input to a GameStream host
//! over the network via moonlight-common-c's `LiSend*` functions.
//!
//! Dependency direction: this crate depends on `gamestream_client` (which owns
//! the pure keymap; the letterbox mapping is in `crate::video_rect`);
//! `gamestream_client` never depends on `windowing`, so there is no cycle.
//!
//! Error policy (per the [`InputSink`] contract):
//! * `send_mouse_report`, `release_keys`, `release_all` must return
//!   `Err(SinkError::Full)` — never `Ok(false)` — when a report was not
//!   accepted and should be retried. Any `LiSend*` failure (queue full, no
//!   live session, allocation) maps to `Full` for these methods; the caller
//!   replays and duplicate state events are harmless.
//! * `key_up` failure keeps the key tracked and returns `Full` so the window
//!   manager's `release_keys` retry path re-emits it; an untracked key needs
//!   no release.
//! * Dropped presses and best-effort motion/scroll report `Ok(false)` after a
//!   debug log — they are never retried.
//! * `set_forwarding` always returns `Ok(true)`: there is no per-sink toggle
//!   the host needs to know about, and failing a disable would make callers
//!   retry forever against a dead queue.
//!
//! When no session is live every `LiSend*` call returns `-2`; the sink logs at
//! debug level and never panics, so input flow is unaffected.

use std::any::Any;

use winit::event::MouseButton;
use winit::keyboard::KeyCode;

use gamestream_client::input::{
    hid_mod_byte_to_moonlight, translate_mouse_report, wheel_to_protocol, MouseAction,
    StreamInput, MASK_ALL_BUTTONS, BUTTON_ACTION_PRESS, BUTTON_ACTION_RELEASE,
    BUTTON_LEFT, BUTTON_RIGHT, BUTTON_MIDDLE, KEY_ACTION_DOWN, KEY_ACTION_UP, MASK_BIT_LEFT,
    MASK_BIT_RIGHT, MASK_BIT_MIDDLE, button_mask_bit_to_protocol,
};
use gamestream_client::keymap::{vk_for_key, wire_key_code};

use crate::input_sink::{InputSink, SinkError};

/// An [`InputSink`] that pushes input into the GameStream network queue.
#[derive(Debug, Clone)]
pub struct GameStreamSink {
    input: StreamInput,
    /// Keys whose press was accepted and whose release has not been confirmed.
    /// `release_all`/`release_keys` re-emit these until they are delivered.
    held_keys: Vec<KeyCode>,
    /// Button mask of the last *delivered* mouse report, used to compute
    /// press/release edges in [`GameStreamSink::send_mouse_report`].
    last_mask: u8,
    /// Set once an absolute mouse position has been sent; while true, the
    /// relative-move part of mouse reports is suppressed (the absolute path
    /// owns the cursor).
    absolute_active: bool,
}

impl GameStreamSink {
    /// Create a sink backed by the global moonlight input queue.
    pub fn new() -> Self {
        Self {
            input: StreamInput,
            held_keys: Vec::new(),
            last_mask: 0,
            absolute_active: false,
        }
    }

    /// Map a winit mouse button to its protocol id, if recognized.
    fn protocol_button(button: MouseButton) -> Option<i32> {
        match button {
            MouseButton::Left => Some(BUTTON_LEFT),
            MouseButton::Right => Some(BUTTON_RIGHT),
            MouseButton::Middle => Some(BUTTON_MIDDLE),
            _ => None,
        }
    }

    /// Send one decoded mouse action. Returns `Err(SinkError::Full)` when the
    /// event was not accepted (caller must retry); `Ok(())` otherwise.
    fn send_action(&self, action: &MouseAction) -> Result<(), SinkError> {
        let result = match action {
            MouseAction::ButtonRelease(button) => {
                self.input.mouse_button(BUTTON_ACTION_RELEASE, *button)
            }
            MouseAction::ButtonPress(button) => {
                self.input.mouse_button(BUTTON_ACTION_PRESS, *button)
            }
            MouseAction::Move(dx, dy) => self.input.mouse_move(*dx, *dy),
            MouseAction::Scroll(amount) => self.input.high_res_scroll(*amount),
        };
        match result {
            Ok(()) => Ok(()),
            Err(err) => {
                log::debug!("GameStreamSink: mouse action not delivered ({:?})", err);
                Err(SinkError::Full)
            }
        }
    }

    /// Attempt to send a key event. Returns `Ok(true)` when delivered.
    fn send_key(&self, key: KeyCode, action: i8, modifiers: u8) -> bool {
        let Some(vk) = vk_for_key(key) else {
            log::debug!("GameStreamSink: unmapped key {:?}, dropping", key);
            return false;
        };
        let result = self
            .input
            .keyboard_event(wire_key_code(vk), action, hid_mod_byte_to_moonlight(modifiers));
        match result {
            Ok(()) => true,
            Err(err) => {
                log::debug!("GameStreamSink: key event not delivered ({:?})", err);
                false
            }
        }
    }

    /// Release every held key and recognized button, resetting tracked state.
    /// Returns `Err(SinkError::Full)` if any release was not accepted; the
    /// state is kept so a retry re-emits everything (duplicates are harmless).
    fn release_tracked(&mut self) -> Result<(), SinkError> {
        let mut ok = true;

        // Keys first: a stuck modifier is worse than a stuck letter.
        for key in self.held_keys.clone() {
            if !self.send_key(key, KEY_ACTION_UP, 0) {
                ok = false;
            }
        }

        // Then recognized held buttons, derived from the last delivered mask.
        let held = self.last_mask & MASK_ALL_BUTTONS;
        for bit in [MASK_BIT_LEFT, MASK_BIT_RIGHT, MASK_BIT_MIDDLE] {
            if held & bit != 0 {
                if let Some(button) = button_mask_bit_to_protocol(bit) {
                    if self
                        .input
                        .mouse_button(BUTTON_ACTION_RELEASE, button)
                        .is_err()
                    {
                        ok = false;
                    }
                }
            }
        }

        if ok {
            self.held_keys.clear();
            self.last_mask = 0;
            self.absolute_active = false;
            Ok(())
        } else {
            // Keep all state: a retry re-emits everything. Duplicate releases
            // are idempotent on the host.
            Err(SinkError::Full)
        }
    }
}

impl Default for GameStreamSink {
    fn default() -> Self {
        Self::new()
    }
}

impl InputSink for GameStreamSink {
    /// `false`: the host holds each key down until its own release.
    fn press_replaces_state(&self) -> bool {
        false
    }

    fn key_down(&mut self, key_code: KeyCode, modifiers: u8) -> Result<bool, SinkError> {
        if vk_for_key(key_code).is_none() {
            log::debug!("GameStreamSink: unmapped key {:?}, dropping", key_code);
            return Ok(false);
        }
        if self.send_key(key_code, KEY_ACTION_DOWN, modifiers) {
            // OS auto-repeat sends repeated downs for a held key; track it once
            // so release_tracked sends a single KEY_ACTION_UP.
            if !self.held_keys.contains(&key_code) {
                self.held_keys.push(key_code);
            }
            Ok(true)
        } else {
            // A dropped press is never retried (per the InputSink contract).
            Ok(false)
        }
    }

    fn key_up(&mut self, key_code: KeyCode, modifiers: u8) -> Result<bool, SinkError> {
        if !self.held_keys.contains(&key_code) {
            // Never accepted (or already released): nothing to do.
            return Ok(true);
        }
        if self.send_key(key_code, KEY_ACTION_UP, modifiers) {
            self.held_keys.retain(|k| *k != key_code);
            Ok(true)
        } else {
            // Keep it tracked so the caller's release_keys retry re-emits it.
            Err(SinkError::Full)
        }
    }

    fn release_keys(&mut self) -> Result<bool, SinkError> {
        if self.held_keys.is_empty() {
            return Ok(true);
        }
        match self.release_tracked() {
            Ok(()) => Ok(true),
            Err(err) => Err(err),
        }
    }

    fn mouse_move_relative(&mut self, dx: i8, dy: i8) -> Result<bool, SinkError> {
        match self.input.mouse_move(dx as i16, dy as i16) {
            Ok(()) => Ok(true),
            Err(err) => {
                log::debug!("GameStreamSink: relative move not delivered ({:?})", err);
                Ok(false)
            }
        }
    }

    fn mouse_move_absolute(&mut self, x: u16, y: u16, width: u16, height: u16) -> Result<bool, SinkError> {
        match self
            .input
            .mouse_position(x as i16, y as i16, width as i16, height as i16)
        {
            Ok(()) => {
                self.absolute_active = true;
                Ok(true)
            }
            Err(err) => {
                log::debug!("GameStreamSink: absolute move not delivered ({:?})", err);
                Ok(false)
            }
        }
    }

    fn mouse_button_down(&mut self, button: MouseButton) -> Result<bool, SinkError> {
        let Some(proto) = Self::protocol_button(button) else {
            log::debug!("GameStreamSink: unmapped mouse button {:?}", button);
            return Ok(false);
        };
        match self.input.mouse_button(BUTTON_ACTION_PRESS, proto) {
            Ok(()) => Ok(true),
            Err(err) => {
                log::debug!("GameStreamSink: button press not delivered ({:?})", err);
                Ok(false)
            }
        }
    }

    fn mouse_button_up(&mut self, button: MouseButton) -> Result<bool, SinkError> {
        let Some(proto) = Self::protocol_button(button) else {
            log::debug!("GameStreamSink: unmapped mouse button {:?}", button);
            return Ok(false);
        };
        match self.input.mouse_button(BUTTON_ACTION_RELEASE, proto) {
            Ok(()) => Ok(true),
            Err(err) => {
                log::debug!("GameStreamSink: button release not delivered ({:?})", err);
                Ok(false)
            }
        }
    }

    fn scroll(&mut self, delta: i8) -> Result<bool, SinkError> {
        match self.input.high_res_scroll(wheel_to_protocol(delta)) {
            Ok(()) => Ok(true),
            Err(err) => {
                log::debug!("GameStreamSink: scroll not delivered ({:?})", err);
                Ok(false)
            }
        }
    }

    fn release_all(&mut self) -> Result<bool, SinkError> {
        if self.held_keys.is_empty() && self.last_mask == 0 {
            // Nothing tracked; still reset absolute mode for a clean state.
            self.absolute_active = false;
            return Ok(true);
        }
        match self.release_tracked() {
            Ok(()) => Ok(true),
            Err(err) => Err(err),
        }
    }

    fn set_forwarding(&mut self, enabled: bool) -> Result<bool, SinkError> {
        if !enabled {
            // Best-effort release so the host is not left with stuck keys or
            // buttons; always report success — a failed disable must not make
            // callers retry forever. A release that was *not* accepted stays
            // tracked, so a later release re-emits it: clearing the state here
            // would strand those keys on the host for good.
            let _ = self.release_tracked();
            // Absolute mode is reset either way — it is local state about how
            // the pointer was last sent, not something the host holds down.
            self.absolute_active = false;
        }
        Ok(true)
    }

    fn send_mouse_report(&mut self, buttons: u8, dx: i8, dy: i8, wheel: i8) -> Result<bool, SinkError> {
        let actions = translate_mouse_report(
            self.last_mask,
            buttons,
            dx,
            dy,
            wheel,
            self.absolute_active,
        );
        for action in &actions {
            self.send_action(action)?;
        }
        // Only advance the mask once everything was accepted; on Err(Full) the
        // caller replays this report and the edges are recomputed.
        self.last_mask = buttons & MASK_ALL_BUTTONS;
        Ok(true)
    }

    fn queue_load(&self) -> Option<(usize, usize)> {
        // The moonlight queue is bounded internally but exposes no capacity
        // query; `None` tells callers not to gate on it.
        None
    }

    fn clone_sink(&self) -> Box<dyn InputSink> {
        Box::new(self.clone())
    }

    fn same_channel(&self, other: &dyn InputSink) -> bool {
        other.as_any().is::<GameStreamSink>()
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Moonlight keeps each key down until its own release, so a later press
    /// must not cancel a release that is still owed.
    #[test]
    fn a_press_does_not_replace_an_owed_release() {
        assert!(!GameStreamSink::new().press_replaces_state());
    }

    #[test]
    fn key_down_unmapped_key_is_dropped() {
        let mut sink = GameStreamSink::new();
        // NumpadComma has no Windows virtual-key equivalent.
        assert_eq!(sink.key_down(KeyCode::NumpadComma, 0), Ok(false));
        assert!(sink.held_keys.is_empty());
    }

    #[test]
    fn key_up_untracked_key_is_noop() {
        let mut sink = GameStreamSink::new();
        // No session is live, but an untracked key must not even try to send.
        assert_eq!(sink.key_up(KeyCode::KeyA, 0), Ok(true));
        assert!(sink.held_keys.is_empty());
    }

    #[test]
    fn release_from_clean_state_returns_ok() {
        // A fresh sink's release_keys() and release_all() both return Ok(true).
        let mut sink = GameStreamSink::new();
        assert_eq!(sink.release_keys(), Ok(true), "release_keys");
        assert_eq!(sink.release_all(), Ok(true), "release_all");
    }

    #[test]
    fn set_forwarding_always_ok() {
        let mut sink = GameStreamSink::new();
        assert_eq!(sink.set_forwarding(false), Ok(true));
        assert_eq!(sink.set_forwarding(true), Ok(true));
    }

    /// Disabling must never fail the caller, but a release the host did not
    /// accept has to stay tracked: clearing it here would strand those keys
    /// on the host for good, because nothing would ever send their release.
    #[test]
    fn set_forwarding_keeps_a_refused_release_tracked() {
        let mut sink = GameStreamSink::new();
        // No session is running in tests, so every release is refused.
        sink.held_keys.push(KeyCode::KeyA);
        sink.last_mask = MASK_BIT_LEFT;
        sink.absolute_active = true;

        assert_eq!(sink.set_forwarding(false), Ok(true), "a failed disable still reports success");
        assert_eq!(sink.held_keys, vec![KeyCode::KeyA], "the refused release stays tracked");
        assert_eq!(sink.last_mask, MASK_BIT_LEFT);
        assert!(!sink.absolute_active, "absolute mode is reset either way");

        // A later release re-emits them once the host is reachable again.
        assert_eq!(sink.release_all(), Err(SinkError::Full));
        assert_eq!(sink.held_keys, vec![KeyCode::KeyA]);
    }

    #[test]
    fn queue_load_is_unknown() {
        let sink = GameStreamSink::new();
        assert_eq!(sink.queue_load(), None);
    }

    #[test]
    fn clone_and_same_channel() {
        let sink = GameStreamSink::new();
        let cloned = sink.clone_sink();
        assert!(sink.same_channel(cloned.as_ref()));
    }

    #[test]
    fn protocol_button_mapping() {
        assert_eq!(GameStreamSink::protocol_button(MouseButton::Left), Some(1));
        assert_eq!(GameStreamSink::protocol_button(MouseButton::Right), Some(3));
        assert_eq!(GameStreamSink::protocol_button(MouseButton::Middle), Some(2));
        assert_eq!(GameStreamSink::protocol_button(MouseButton::Other(4)), None);
    }

    #[test]
    fn send_key_unmapped_returns_false_without_ffs() {
        // send_key with an unmapped key must log and return false; this also
        // exercises the debug-log path without a live session.
        let sink = GameStreamSink::new();
        assert!(!sink.send_key(KeyCode::NumpadComma, 3, 0));
    }
}