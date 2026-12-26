use super::WindowManager;
use log::{debug, warn};

use crate::clipboard::{
    classify_clipboard_chord, ClipboardChord, ClipboardReply, ClipboardText, ClipboardToken,
};

impl WindowManager {
    pub(super) fn route_clipboard_chord(
        &mut self,
        pressed: bool,
        repeat: bool,
        code: Option<winit::keyboard::KeyCode>,
        logical: Option<&winit::keyboard::Key>,
        mods: crate::input::ModifiersState,
    ) -> bool {
        // Clipboard chords (plan D1-D3, D7, K2): Ctrl+V / Shift+Insert
        // paste, Ctrl+C / Ctrl+Insert copy, Ctrl+X / Shift+Delete cut; Alt
        // disarms them. C, V and X match on the logical key (any case); the
        // physical key only when the logical key is not a Latin letter.
        //
        // A press consumed as a chord owns its repeats and its release,
        // whatever the modifiers are by then: egui never saw the press, so
        // it must not see a raw "v" or delete either. Only a fresh press can
        // start a chord (L2); a repeat or a release of a remembered key is
        // swallowed, and a release forgets the key. Every other repeat or
        // release falls through to egui as an ordinary key — a release whose
        // modifiers changed by then must not be mistaken for a chord. Several
        // keys can be remembered at once, so Ctrl+V held and then Ctrl+C
        // keeps both.
        if repeat || !pressed {
            if let Some(k) = code {
                if self.consumed_chord_keys.contains(&k) {
                    if !pressed {
                        // The release closes the chord cycle for this key.
                        self.consumed_chord_keys.retain(|other| *other != k);
                    }
                    return true;
                }
            }
        }
        if pressed && !repeat {
            if let Some(chord) = classify_clipboard_chord(logical, code, mods) {
                // Remember the physical key: its repeats and release are
                // ours even if the modifiers change before they arrive.
                if let Some(k) = code {
                    if !self.consumed_chord_keys.contains(&k) {
                        self.consumed_chord_keys.push(k);
                    }
                }
                match chord {
                    ClipboardChord::Paste => {
                        let token = self.clipboard_token();
                        self.clipboard.request_paste(token);
                    }
                    ClipboardChord::Copy => {
                        self.pending_egui_events.push(egui::Event::Copy);
                    }
                    ClipboardChord::Cut => {
                        // K4/L1b: egui deletes the selection before the
                        // text reaches the clipboard. A cut is only safe
                        // when the copy worker has opened and is idle
                        // (`cut_ready`); while the first open is still
                        // running — or after it failed — the chord is
                        // consumed without Event::Cut, so the field keeps
                        // its text. The next modal open re-probes
                        // (pre-warm).
                        if self.clipboard.cut_ready() {
                            self.pending_egui_events.push(egui::Event::Cut);
                        } else {
                            debug!("Clipboard: cut chord consumed — the clipboard is not ready for a cut");
                        }
                    }
                }
                return true;
            }
            // A fresh press that is not a chord: forget any earlier chord
            // memory for this key, so its release reaches egui.
            if let Some(k) = code {
                self.consumed_chord_keys.retain(|other| *other != k);
            }
        }
        false
    }

    /// The clipboard paste token for the current context (plan D5): modal
    /// session, open section, selected source and the focused widget. A reply
    /// whose token no longer matches is dropped.
    pub(super) fn clipboard_token(&self) -> ClipboardToken {
        ClipboardToken {
            modal_session: self.modal_session,
            section: self.settings_panel.section(),
            source: self.settings_panel.selected_source(),
            focused: self.focused_egui_id,
            // K3: the panel's list/selection counter plus the welcome page's
            // card-rows counter — only one screen is ever open, so the sum
            // moves whenever either's rows move.
            generation: self.settings_panel.sources_generation() + self.welcome.rows_generation(),
        }
    }

    /// Hand the text egui wants copied (the Ctrl+C / Ctrl+X output) to the
    /// clipboard worker. K5: a small function taking egui's output commands
    /// so tests drive it without a window or a render pass. The token marks
    /// each request, so a Set reply that arrives after the context moved on
    /// still lands — a cut's text is already gone from the field.
    pub(super) fn apply_copy_commands(&mut self, commands: &[egui::OutputCommand]) {
        for command in commands {
            if let egui::OutputCommand::CopyText(text) = command {
                let token = self.clipboard_token();
                self.clipboard.request_set_text(ClipboardText::new(text.clone()), token);
            }
        }
    }

    /// Pick up a clipboard worker reply without blocking (plan task 4). A
    /// paste whose token still matches pushes `Event::Paste` for the next
    /// frame; a stale token (modal closed/reopened, focus or selection moved)
    /// is dropped. Copy/Cut replies need no redraw. Returns true when a frame
    /// must be redrawn to deliver the paste.
    pub(super) fn poll_clipboard(&mut self) -> bool {
        let Some(reply) = self.clipboard.poll_reply() else {
            return false;
        };
        match reply {
            ClipboardReply::Paste { token, result } => {
                if token != self.clipboard_token() {
                    debug!("Clipboard: dropped a paste reply whose context moved on");
                    return false;
                }
                match result {
                    Ok(text) => {
                        // D2: a trailing CR/LF from the source must not be
                        // pasted. D1: an empty clipboard does nothing.
                        let sanitized = ClipboardText::sanitize_paste(text.as_str());
                        if sanitized.is_empty() {
                            return false;
                        }
                        self.pending_egui_events.push(egui::Event::Paste(sanitized));
                        true
                    }
                    Err(e) => {
                        debug!("Clipboard paste failed: {e}");
                        false
                    }
                }
            }
            ClipboardReply::Set { result, .. } => {
                // A cut's text is already gone from the field, so it reaches
                // the clipboard even if the context moved on: no token check.
                if let Err(e) = result {
                    warn!("Clipboard copy/cut failed: {e}");
                }
                false
            }
            ClipboardReply::OpenFailed { slot, error } => {
                // K1: the worker could not open the clipboard. The warn-once
                // log lives in the worker (poll_reply); here the reply only
                // needs a trace. A cut stays consumed until the next
                // pre-warm opens a fresh worker (L1b).
                debug!("Clipboard: the {slot:?} worker could not open the clipboard: {error}");
                false
            }
        }
    }

    /// K2: drop the chord memory — keys whose presses were consumed as
    /// clipboard chords must not keep swallowing events across a focus loss.
    pub fn clear_chord_memory(&mut self) {
        self.consumed_chord_keys.clear();
    }
}
