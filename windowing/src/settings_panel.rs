//! In-app settings panel (epic 8, story "Settings panel shell").
//!
//! A centered modal egui panel in the overlay style. [`SettingsPanel`] is the
//! state machine (open / close / working copy / dirty tracking / confirm-close
//! prompt); [`SettingsPanel::render`] draws it. The panel never touches the
//! winit hot path: it only renders while it is open, and edits go to a working
//! copy of the config, never to anything a frame reads.
//!
//! Key routing, the KVM pause and the entry points live in `window.rs`; the
//! pure pieces they need (settings-key matching, winit -> egui key mapping)
//! live here so they can be unit-tested.

use egui::{Color32, CornerRadius, FontId, Order, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2};
use project_x_config::AppConfig;
use winit::keyboard::KeyCode;

use crate::input::{ModifiersState, ParsedKey};
use crate::overlay::{ui_scale, OVERLAY_TEXT, OVERLAY_TEXT_DIM};
use crate::settings_sections::{self, SectionsState};

/// Panel fill: black at ~235/255 opacity.
const PANEL_FILL: Color32 = Color32::from_black_alpha(235);
/// Selection / accent colour, shared with the F2/F3 list rows.
const ACCENT: Color32 = Color32::from_rgb(0, 210, 220);
/// Panel corner radius and row height at ui scale 1.
const PANEL_CORNER_RADIUS: f32 = 12.0;
const ROW_HEIGHT: f32 = 48.0;
const NAV_WIDTH: f32 = 260.0;
const PANEL_WIDTH: f32 = 1040.0;
const PANEL_HEIGHT: f32 = 640.0;
const ERROR_COLOR: Color32 = Color32::from_rgb(240, 80, 80);

/// The panel's sections, in navigation order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Section {
    #[default]
    Sources,
    Display,
    InputHotkeys,
    Kvm,
    Audio,
    Advanced,
}

impl Section {
    pub const ALL: [Section; 6] = [
        Section::Sources,
        Section::Display,
        Section::InputHotkeys,
        Section::Kvm,
        Section::Audio,
        Section::Advanced,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Section::Sources => "Sources",
            Section::Display => "Display",
            Section::InputHotkeys => "Input & hotkeys",
            Section::Kvm => "KVM",
            Section::Audio => "Audio",
            Section::Advanced => "Advanced",
        }
    }
}

/// What the panel asks its owner to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelAction {
    None,
    /// The user asked to save the working copy.
    /// TODO(story 1 follow-up, needs ticket 0): the caller should run
    /// `save_config` on a worker thread and report back through
    /// [`SettingsPanel::on_save_result`]. For now the caller only logs it.
    SaveRequested,
    /// The panel closed: the owner restores what opening paused.
    Closed,
}

/// One answer to the "unsaved changes" prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfirmChoice {
    Save,
    Discard,
    KeepEditing,
}

/// Settings panel state.
#[derive(Debug, Default)]
pub struct SettingsPanel {
    open: bool,
    section: Section,
    /// The config as it was when the panel opened (or last saved).
    original: AppConfig,
    /// The config the panel edits.
    working: AppConfig,
    /// `fingerprint(original)`, so a dirty check costs one serialization of
    /// the working copy, and only after an edit.
    original_fingerprint: String,
    dirty: bool,
    /// The "Save / Discard / Keep editing" prompt is showing.
    confirming: bool,
    /// Close once the requested save succeeds (confirm prompt -> Save).
    close_after_save: bool,
    /// Text buffer of the screenshot directory field (empty means `None`).
    screenshot_dir_text: String,
    /// Last save outcome, shown in the footer.
    status: Option<Result<(), String>>,
    /// Global sections' UI state (armed hotkey capture field).
    sections: SectionsState,
}

/// Stable text form of a config, for dirty comparison only (runs after an
/// edit, never per frame).
fn fingerprint(config: &AppConfig) -> String {
    serde_yaml_ng::to_string(config).unwrap_or_default()
}

impl SettingsPanel {
    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn section(&self) -> Section {
        self.section
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub fn is_confirming(&self) -> bool {
        self.confirming
    }

    pub fn working(&self) -> &AppConfig {
        &self.working
    }

    pub fn working_mut(&mut self) -> &mut AppConfig {
        &mut self.working
    }

    pub fn status(&self) -> Option<&Result<(), String>> {
        self.status.as_ref()
    }

    /// Open on `section`, seeding the working copy from `base`. Opening an
    /// already open panel only switches the section.
    pub fn open(&mut self, base: &AppConfig, section: Section) {
        self.section = section;
        if self.open {
            return;
        }
        self.open = true;
        self.original = base.clone();
        self.working = base.clone();
        self.original_fingerprint = fingerprint(base);
        self.sync_text_buffers();
        self.sections.cancel();
        self.dirty = false;
        self.confirming = false;
        self.close_after_save = false;
        self.status = None;
    }

    pub fn select_section(&mut self, section: Section) {
        self.section = section;
    }

    /// Re-derive the text buffers from the working copy.
    fn sync_text_buffers(&mut self) {
        self.screenshot_dir_text = self.working.window.screenshot_directory.clone().unwrap_or_default();
    }

    /// True while a hotkey capture field waits for a key. `window.rs` then
    /// routes raw keys to [`Self::capture_key`] and nothing to egui.
    pub fn is_capturing(&self) -> bool {
        self.sections.is_capturing()
    }

    /// Feed one raw key press to the armed capture field.
    pub fn capture_key(&mut self, code: KeyCode, mods: ModifiersState) {
        if self.sections.capture_key(&mut self.working.input, code, mods) {
            self.mark_edited();
        }
    }

    /// Arm a hotkey capture field (tests; the UI arms it by click).
    pub fn arm_capture(&mut self, binding: settings_sections::Binding) {
        self.sections.arm(binding);
    }

    /// Call after the working copy changed: recompute the dirty flag.
    pub fn mark_edited(&mut self) {
        self.dirty = fingerprint(&self.working) != self.original_fingerprint;
        self.status = None;
    }

    /// Esc / close button. Closes at once when clean, else asks.
    pub fn request_close(&mut self) -> PanelAction {
        if !self.open {
            return PanelAction::None;
        }
        if self.confirming {
            // A second Esc on the prompt keeps editing.
            self.confirming = false;
            return PanelAction::None;
        }
        if self.dirty {
            self.confirming = true;
            return PanelAction::None;
        }
        self.close()
    }

    fn close(&mut self) -> PanelAction {
        self.open = false;
        self.sections.cancel();
        self.confirming = false;
        self.close_after_save = false;
        PanelAction::Closed
    }

    /// Ctrl+S / Save button. Does nothing while clean.
    pub fn request_save(&mut self) -> PanelAction {
        if !self.open || !self.dirty {
            return PanelAction::None;
        }
        PanelAction::SaveRequested
    }

    /// Footer "Discard": throw the edits away, stay open.
    pub fn discard_edits(&mut self) {
        self.working = self.original.clone();
        self.sync_text_buffers();
        self.dirty = false;
        self.status = None;
    }

    /// Answer the unsaved-changes prompt.
    pub fn confirm(&mut self, choice: ConfirmChoice) -> PanelAction {
        if !self.open || !self.confirming {
            return PanelAction::None;
        }
        self.confirming = false;
        match choice {
            ConfirmChoice::KeepEditing => PanelAction::None,
            ConfirmChoice::Discard => {
                self.discard_edits();
                self.close()
            }
            ConfirmChoice::Save => {
                self.close_after_save = true;
                PanelAction::SaveRequested
            }
        }
    }

    /// The owner reports the outcome of a save. On success the working copy
    /// becomes the new baseline and, if the save came from the prompt, the
    /// panel closes.
    pub fn on_save_result(&mut self, result: Result<(), String>) -> PanelAction {
        match result {
            Ok(()) => {
                self.original = self.working.clone();
                self.original_fingerprint = fingerprint(&self.original);
                self.dirty = false;
                self.status = Some(Ok(()));
                if self.close_after_save {
                    return self.close();
                }
            }
            Err(message) => {
                self.close_after_save = false;
                self.status = Some(Err(message));
            }
        }
        PanelAction::None
    }

    /// Draw the panel (when open) and return what the user clicked.
    pub fn render(&mut self, ctx: &egui::Context) -> PanelAction {
        if !self.open {
            return PanelAction::None;
        }
        let viewport = ctx.content_rect();
        let s = ui_scale(viewport);
        let width = (PANEL_WIDTH * s).min(viewport.width() - 40.0).max(1.0);
        let height = (PANEL_HEIGHT * s).min(viewport.height() - 40.0).max(1.0);
        let pad = 16.0 * s;
        let mut action = PanelAction::None;

        // Dim the video behind the modal. Sense::click swallows pointer input.
        egui::Area::new(egui::Id::new("settings-backdrop"))
            .order(Order::Foreground)
            .fixed_pos(viewport.min)
            .show(ctx, |ui| {
                let (rect, _) = ui.allocate_exact_size(viewport.size(), Sense::click_and_drag());
                ui.painter().rect_filled(rect, 0.0, Color32::from_black_alpha(90));
            });

        egui::Area::new(egui::Id::new("settings-panel"))
            .order(Order::Tooltip)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(PANEL_FILL)
                    .corner_radius(CornerRadius::same((PANEL_CORNER_RADIUS * s) as u8))
                    .inner_margin(pad)
                    .show(ui, |ui| {
                        // Fixed rectangles: nav on the left, content on the
                        // right, footer underneath. Sizes are deterministic,
                        // so the panel never depends on its content's width.
                        let (rect, _) = ui.allocate_exact_size(
                            Vec2::new(width - 2.0 * pad, height - 2.0 * pad),
                            Sense::hover(),
                        );
                        let footer_h = 64.0 * s;
                        let body_bottom = rect.bottom() - footer_h;
                        let nav_rect = Rect::from_min_max(
                            rect.min,
                            Pos2::new(rect.left() + NAV_WIDTH * s, body_bottom),
                        );
                        let content_rect = Rect::from_min_max(
                            Pos2::new(nav_rect.right() + 2.0 * pad, rect.top()),
                            Pos2::new(rect.right(), body_bottom),
                        );
                        let footer_rect = Rect::from_min_max(
                            Pos2::new(rect.left(), body_bottom),
                            rect.max,
                        );
                        ui.scope_builder(egui::UiBuilder::new().max_rect(nav_rect), |ui| {
                            ui.spacing_mut().item_spacing = Vec2::new(8.0 * s, 6.0 * s);
                            self.render_nav(ui, s);
                        });
                        ui.scope_builder(egui::UiBuilder::new().max_rect(content_rect), |ui| {
                            ui.spacing_mut().item_spacing = Vec2::new(8.0 * s, 6.0 * s);
                            self.render_content(ui, s);
                        });
                        let footer = ui
                            .scope_builder(egui::UiBuilder::new().max_rect(footer_rect), |ui| {
                                ui.spacing_mut().item_spacing = Vec2::new(8.0 * s, 6.0 * s);
                                self.render_footer(ui, s)
                            })
                            .inner;
                        if footer != PanelAction::None {
                            action = footer;
                        }
                    });
            });
        action
    }

    fn render_nav(&mut self, ui: &mut egui::Ui, s: f32) {
        let width = ui.available_width();
        for section in Section::ALL {
            let (rect, response) = ui.allocate_exact_size(Vec2::new(width, ROW_HEIGHT * s), Sense::click());
            let selected = section == self.section;
            let radius = 8.0 * s;
            if response.hovered() {
                ui.painter().rect_filled(rect, radius, Color32::from_white_alpha(14));
            }
            if selected {
                ui.painter().rect_stroke(rect, radius, Stroke::new(2.0 * s, ACCENT), StrokeKind::Inside);
            }
            let color = if selected { Color32::WHITE } else { OVERLAY_TEXT };
            ui.painter().text(
                Pos2::new(rect.left() + 16.0 * s, rect.center().y),
                egui::Align2::LEFT_CENTER,
                section.label(),
                FontId::proportional(24.0 * s),
                color,
            );
            if response.clicked() {
                self.section = section;
            }
        }
    }

    fn render_content(&mut self, ui: &mut egui::Ui, s: f32) {
        ui.label(
            egui::RichText::new(self.section.label()).size(28.0 * s).color(Color32::WHITE),
        );
        ui.add_space(8.0 * s);
        if self.section != Section::InputHotkeys {
            self.sections.cancel();
        }
        let edited = match self.section {
            Section::Display => {
                settings_sections::render_display(ui, s, &mut self.working, &mut self.screenshot_dir_text)
            }
            Section::InputHotkeys => {
                settings_sections::render_input(ui, s, &mut self.working, &mut self.sections)
            }
            Section::Audio => settings_sections::render_audio(ui, s, &mut self.working),
            Section::Advanced => settings_sections::render_advanced(ui, s, &mut self.working, None),
            other => {
                ui.label(
                    egui::RichText::new(format!("{} settings: coming soon.", other.label()))
                        .size(22.0 * s)
                        .color(OVERLAY_TEXT_DIM),
                );
                false
            }
        };
        if edited {
            self.mark_edited();
        }
    }

    fn render_footer(&mut self, ui: &mut egui::Ui, s: f32) -> PanelAction {
        let mut action = PanelAction::None;
        let text = |label: &str| egui::RichText::new(label.to_string()).size(22.0 * s);
        let button_size = Vec2::new(140.0 * s, 40.0 * s);
        ui.separator();
        ui.horizontal(|ui| {
            if self.confirming {
                ui.label(egui::RichText::new("Unsaved changes").size(22.0 * s).color(ACCENT));
                if ui.add_sized(button_size, egui::Button::new(text("Save"))).clicked() {
                    action = self.confirm(ConfirmChoice::Save);
                }
                if ui.add_sized(button_size, egui::Button::new(text("Discard"))).clicked() {
                    action = self.confirm(ConfirmChoice::Discard);
                }
                if ui.add_sized(button_size, egui::Button::new(text("Keep editing"))).clicked() {
                    action = self.confirm(ConfirmChoice::KeepEditing);
                }
                return;
            }
            let save = ui.add_enabled(
                self.dirty,
                egui::Button::new(text("Save")).min_size(button_size),
            );
            if save.clicked() {
                action = self.request_save();
            }
            let discard = ui.add_enabled(
                self.dirty,
                egui::Button::new(text("Discard")).min_size(button_size),
            );
            if discard.clicked() {
                self.discard_edits();
            }
            if ui.add_sized(button_size, egui::Button::new(text("Close"))).clicked() {
                action = self.request_close();
            }
            match &self.status {
                Some(Ok(())) => {
                    ui.label(egui::RichText::new("Saved").size(20.0 * s).color(ACCENT));
                }
                Some(Err(message)) => {
                    ui.label(egui::RichText::new(message.as_str()).size(20.0 * s).color(ERROR_COLOR));
                }
                None if self.dirty => {
                    ui.label(egui::RichText::new("Unsaved changes").size(20.0 * s).color(OVERLAY_TEXT_DIM));
                }
                None => {}
            }
        });
        action
    }
}

/// Whether this key press opens the settings panel: it matches the
/// configured key and KVM forwarding is off (with KVM on the key belongs to
/// the target, like F2/F3). Pure so it can be tested without a window.
pub fn settings_key_opens(
    key: Option<ParsedKey>,
    code: Option<KeyCode>,
    mods: ModifiersState,
    kvm_active: bool,
) -> bool {
    let (Some(key), Some(code)) = (key, code) else {
        return false;
    };
    if kvm_active || key.code != code {
        return false;
    }
    match key.required_modifier {
        Some(m) => m.matches(mods),
        None => true,
    }
}

/// What a key press does while the panel is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelKey {
    /// Esc: ask to close.
    Close,
    /// Ctrl+S: ask to save.
    Save,
    /// Everything else goes to egui.
    ToEgui,
}

pub fn classify_panel_key(code: Option<KeyCode>, mods: ModifiersState) -> PanelKey {
    match code {
        Some(KeyCode::Escape) => PanelKey::Close,
        Some(KeyCode::KeyS) if mods.control_key() => PanelKey::Save,
        _ => PanelKey::ToEgui,
    }
}

/// Map a winit physical key to the egui key egui widgets understand.
pub fn egui_key(code: KeyCode) -> Option<egui::Key> {
    use egui::Key as K;
    Some(match code {
        KeyCode::ArrowDown => K::ArrowDown,
        KeyCode::ArrowLeft => K::ArrowLeft,
        KeyCode::ArrowRight => K::ArrowRight,
        KeyCode::ArrowUp => K::ArrowUp,
        KeyCode::Escape => K::Escape,
        KeyCode::Tab => K::Tab,
        KeyCode::Backspace => K::Backspace,
        KeyCode::Enter | KeyCode::NumpadEnter => K::Enter,
        KeyCode::Space => K::Space,
        KeyCode::Insert => K::Insert,
        KeyCode::Delete => K::Delete,
        KeyCode::Home => K::Home,
        KeyCode::End => K::End,
        KeyCode::PageUp => K::PageUp,
        KeyCode::PageDown => K::PageDown,
        KeyCode::KeyA => K::A,
        KeyCode::KeyB => K::B,
        KeyCode::KeyC => K::C,
        KeyCode::KeyD => K::D,
        KeyCode::KeyE => K::E,
        KeyCode::KeyF => K::F,
        KeyCode::KeyG => K::G,
        KeyCode::KeyH => K::H,
        KeyCode::KeyI => K::I,
        KeyCode::KeyJ => K::J,
        KeyCode::KeyK => K::K,
        KeyCode::KeyL => K::L,
        KeyCode::KeyM => K::M,
        KeyCode::KeyN => K::N,
        KeyCode::KeyO => K::O,
        KeyCode::KeyP => K::P,
        KeyCode::KeyQ => K::Q,
        KeyCode::KeyR => K::R,
        KeyCode::KeyS => K::S,
        KeyCode::KeyT => K::T,
        KeyCode::KeyU => K::U,
        KeyCode::KeyV => K::V,
        KeyCode::KeyW => K::W,
        KeyCode::KeyX => K::X,
        KeyCode::KeyY => K::Y,
        KeyCode::KeyZ => K::Z,
        KeyCode::Digit0 | KeyCode::Numpad0 => K::Num0,
        KeyCode::Digit1 | KeyCode::Numpad1 => K::Num1,
        KeyCode::Digit2 | KeyCode::Numpad2 => K::Num2,
        KeyCode::Digit3 | KeyCode::Numpad3 => K::Num3,
        KeyCode::Digit4 | KeyCode::Numpad4 => K::Num4,
        KeyCode::Digit5 | KeyCode::Numpad5 => K::Num5,
        KeyCode::Digit6 | KeyCode::Numpad6 => K::Num6,
        KeyCode::Digit7 | KeyCode::Numpad7 => K::Num7,
        KeyCode::Digit8 | KeyCode::Numpad8 => K::Num8,
        KeyCode::Digit9 | KeyCode::Numpad9 => K::Num9,
        KeyCode::Minus => K::Minus,
        KeyCode::Period => K::Period,
        KeyCode::Comma => K::Comma,
        KeyCode::Slash => K::Slash,
        KeyCode::Semicolon => K::Semicolon,
        KeyCode::Equal => K::Equals,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::{parse_key_name, Modifier};

    fn no_mods() -> ModifiersState {
        ModifiersState::new(false, false, false, false)
    }

    fn opened() -> SettingsPanel {
        let mut panel = SettingsPanel::default();
        panel.open(&AppConfig::default(), Section::Sources);
        panel
    }

    #[test]
    fn open_seeds_working_copy_and_starts_clean() {
        let mut base = AppConfig::default();
        base.window.screenshot_directory = Some("/shots".to_string());
        let mut panel = SettingsPanel::default();
        assert!(!panel.is_open());
        panel.open(&base, Section::Display);
        assert!(panel.is_open());
        assert_eq!(panel.section(), Section::Display);
        assert!(!panel.is_dirty());
        assert_eq!(panel.working().window.screenshot_directory.as_deref(), Some("/shots"));
        assert_eq!(panel.screenshot_dir_text, "/shots");
    }

    #[test]
    fn clean_close_closes_immediately() {
        let mut panel = opened();
        assert_eq!(panel.request_close(), PanelAction::Closed);
        assert!(!panel.is_open());
        assert_eq!(panel.request_close(), PanelAction::None);
    }

    #[test]
    fn edit_makes_dirty_and_reverting_makes_clean() {
        let mut panel = opened();
        panel.working_mut().input.cursor_dot = false;
        panel.mark_edited();
        assert!(panel.is_dirty());
        panel.working_mut().input.cursor_dot = true;
        panel.mark_edited();
        assert!(!panel.is_dirty(), "putting the value back is not a change");
    }

    #[test]
    fn dirty_close_asks_and_keep_editing_stays_open() {
        let mut panel = opened();
        panel.working_mut().input.cursor_dot = false;
        panel.mark_edited();
        assert_eq!(panel.request_close(), PanelAction::None);
        assert!(panel.is_confirming() && panel.is_open());
        assert_eq!(panel.confirm(ConfirmChoice::KeepEditing), PanelAction::None);
        assert!(panel.is_open() && !panel.is_confirming() && panel.is_dirty());
        // Esc again on the prompt also keeps editing.
        panel.request_close();
        assert!(panel.is_confirming());
        assert_eq!(panel.request_close(), PanelAction::None);
        assert!(!panel.is_confirming() && panel.is_open());
    }

    #[test]
    fn confirm_discard_reverts_and_closes() {
        let mut panel = opened();
        panel.working_mut().input.cursor_dot = false;
        panel.mark_edited();
        panel.request_close();
        assert_eq!(panel.confirm(ConfirmChoice::Discard), PanelAction::Closed);
        assert!(!panel.is_open());
        assert!(panel.working().input.cursor_dot);
        assert!(!panel.is_dirty());
    }

    #[test]
    fn confirm_save_requests_save_then_closes_on_success() {
        let mut panel = opened();
        panel.working_mut().input.cursor_dot = false;
        panel.mark_edited();
        panel.request_close();
        assert_eq!(panel.confirm(ConfirmChoice::Save), PanelAction::SaveRequested);
        assert!(panel.is_open(), "stays open until the save reports back");
        assert_eq!(panel.on_save_result(Ok(())), PanelAction::Closed);
        assert!(!panel.is_open());
    }

    #[test]
    fn failed_save_keeps_panel_open_and_dirty() {
        let mut panel = opened();
        panel.working_mut().input.cursor_dot = false;
        panel.mark_edited();
        panel.request_close();
        panel.confirm(ConfirmChoice::Save);
        assert_eq!(panel.on_save_result(Err("bad".to_string())), PanelAction::None);
        assert!(panel.is_open() && panel.is_dirty());
        assert_eq!(panel.status(), Some(&Err("bad".to_string())));
        // The failed save must not turn a later Esc into a close.
        assert_eq!(panel.request_close(), PanelAction::None);
        assert!(panel.is_confirming());
    }

    #[test]
    fn save_request_needs_dirty_and_success_resets_baseline() {
        let mut panel = opened();
        assert_eq!(panel.request_save(), PanelAction::None);
        panel.working_mut().input.cursor_dot = false;
        panel.mark_edited();
        assert_eq!(panel.request_save(), PanelAction::SaveRequested);
        assert_eq!(panel.on_save_result(Ok(())), PanelAction::None);
        assert!(!panel.is_dirty());
        assert_eq!(panel.request_close(), PanelAction::Closed);
    }

    #[test]
    fn discard_edits_reverts_text_buffer() {
        let mut panel = opened();
        panel.screenshot_dir_text = "/x".to_string();
        panel.working_mut().window.screenshot_directory = Some("/x".to_string());
        panel.mark_edited();
        assert!(panel.is_dirty());
        panel.discard_edits();
        assert!(!panel.is_dirty());
        assert_eq!(panel.working().window.screenshot_directory, None);
        assert!(panel.screenshot_dir_text.is_empty());
    }

    #[test]
    fn reopen_while_open_only_switches_section() {
        let mut panel = opened();
        panel.working_mut().input.cursor_dot = false;
        panel.mark_edited();
        panel.open(&AppConfig::default(), Section::Display);
        assert_eq!(panel.section(), Section::Display);
        assert!(panel.is_dirty(), "edits survive");
    }

    #[test]
    fn settings_key_opens_only_with_kvm_off() {
        let key = parse_key_name("F12");
        assert!(settings_key_opens(key, Some(KeyCode::F12), no_mods(), false));
        assert!(!settings_key_opens(key, Some(KeyCode::F12), no_mods(), true));
        assert!(!settings_key_opens(key, Some(KeyCode::F11), no_mods(), false));
        assert!(!settings_key_opens(None, Some(KeyCode::F12), no_mods(), false));
        assert!(!settings_key_opens(key, None, no_mods(), false));
        let shifted = parse_key_name("Shift+F11");
        assert_eq!(shifted.and_then(|k| k.required_modifier), Some(Modifier::Shift));
        assert!(!settings_key_opens(shifted, Some(KeyCode::F11), no_mods(), false));
        assert!(settings_key_opens(
            shifted,
            Some(KeyCode::F11),
            ModifiersState::new(true, false, false, false),
            false
        ));
    }

    #[test]
    fn panel_key_classification() {
        let ctrl = ModifiersState::new(false, true, false, false);
        assert_eq!(classify_panel_key(Some(KeyCode::Escape), no_mods()), PanelKey::Close);
        assert_eq!(classify_panel_key(Some(KeyCode::KeyS), ctrl), PanelKey::Save);
        assert_eq!(classify_panel_key(Some(KeyCode::KeyS), no_mods()), PanelKey::ToEgui);
        assert_eq!(classify_panel_key(Some(KeyCode::KeyQ), no_mods()), PanelKey::ToEgui);
        assert_eq!(classify_panel_key(None, no_mods()), PanelKey::ToEgui);
    }

    #[test]
    fn egui_key_mapping_covers_editing_keys() {
        assert_eq!(egui_key(KeyCode::Backspace), Some(egui::Key::Backspace));
        assert_eq!(egui_key(KeyCode::Tab), Some(egui::Key::Tab));
        assert_eq!(egui_key(KeyCode::KeyA), Some(egui::Key::A));
        assert_eq!(egui_key(KeyCode::Digit5), Some(egui::Key::Num5));
        assert_eq!(egui_key(KeyCode::F12), None);
    }
}
