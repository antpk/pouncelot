//! Global settings sections of the in-app settings panel (epic 8, story
//! "Global sections"): Display, Input & hotkeys, Audio and Advanced.
//!
//! Each `render_*` function edits the panel's working [`AppConfig`] in place
//! and returns `true` when something changed, so the panel can recompute its
//! dirty flag. Nothing here runs unless the panel is open. Validation errors
//! come from [`AppConfig::validate_all`], filtered by path prefix.
//!
//! Hotkey capture: a binding field armed by a click ("Press a key...") makes
//! `window.rs` hand the next raw winit key (F-keys and Tab included, which
//! egui never sees) to [`SectionsState::capture_key`] instead of egui, so focus
//! does not move and the panel does not close. Esc cancels only the capture.

use egui::{Color32, FontId, RichText, Vec2};
use pouncelot_config::{
    normalize_key_binding, AppConfig, Edge, FieldError, InputConfig, KVM_HOLD_SECONDS_RANGE,
    KVM_LOST_TIMEOUT_RANGE, KvmGesture,
};
use winit::keyboard::KeyCode;

use crate::input::ModifiersState;
use crate::overlay::{OVERLAY_TEXT, OVERLAY_TEXT_DIM};

const ACCENT: Color32 = Color32::from_rgb(0, 210, 220);
const ERROR_COLOR: Color32 = Color32::from_rgb(240, 80, 80);

// ============================================================
// Hotkey bindings and key capture (pure)
// ============================================================

/// One configurable hotkey.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Binding {
    FeedMenu,
    AppMenu,
    Settings,
    CycleNext,
    CyclePrev,
    Fullscreen,
}

impl Binding {
    pub const ALL: [Binding; 6] = [
        Binding::FeedMenu,
        Binding::AppMenu,
        Binding::Settings,
        Binding::CycleNext,
        Binding::CyclePrev,
        Binding::Fullscreen,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Binding::FeedMenu => "Feeds list key",
            Binding::AppMenu => "Apps list key",
            Binding::Settings => "Settings key",
            Binding::CycleNext => "Next source key",
            Binding::CyclePrev => "Previous source key",
            Binding::Fullscreen => "Full screen key",
        }
    }

    /// The `validate_all` path of this binding.
    pub fn path(self) -> &'static str {
        match self {
            Binding::FeedMenu => "input.feed_menu_key",
            Binding::AppMenu => "input.app_menu_key",
            Binding::Settings => "input.settings_key",
            Binding::CycleNext => "input.cycling.next_key",
            Binding::CyclePrev => "input.cycling.prev_key",
            Binding::Fullscreen => "input.fullscreen_key",
        }
    }

    pub fn get(self, input: &InputConfig) -> &str {
        match self {
            Binding::FeedMenu => &input.feed_menu_key,
            Binding::AppMenu => &input.app_menu_key,
            Binding::Settings => &input.settings_key,
            Binding::CycleNext => &input.cycling.next_key,
            Binding::CyclePrev => &input.cycling.prev_key,
            Binding::Fullscreen => &input.fullscreen_key,
        }
    }

    fn slot(self, input: &mut InputConfig) -> &mut String {
        match self {
            Binding::FeedMenu => &mut input.feed_menu_key,
            Binding::AppMenu => &mut input.app_menu_key,
            Binding::Settings => &mut input.settings_key,
            Binding::CycleNext => &mut input.cycling.next_key,
            Binding::CyclePrev => &mut input.cycling.prev_key,
            Binding::Fullscreen => &mut input.fullscreen_key,
        }
    }

    /// The built-in default, which Backspace restores.
    pub fn default_value(self) -> String {
        self.get(&InputConfig::default()).to_string()
    }

    /// Set the binding; returns whether the stored string changed.
    pub fn set(self, input: &mut InputConfig, value: &str) -> bool {
        let slot = self.slot(input);
        if slot == value {
            return false;
        }
        *slot = value.to_string();
        true
    }
}

/// What one key press means to an armed capture field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaptureOutcome {
    /// Esc: leave the capture, keep the binding.
    Cancel,
    /// Backspace: restore the binding's default.
    Clear,
    /// A bindable key: the string `parse_key_name` accepts.
    Bind(String),
    /// A lone modifier, an unbindable key, or two modifiers: keep waiting.
    Ignore,
}

/// Name of a key in the syntax of `parse_key_name`, or `None` when that
/// parser has no name for it. Esc and Backspace are deliberately absent from
/// capture (cancel / clear) even though they parse.
fn key_name(code: KeyCode) -> Option<&'static str> {
    Some(match code {
        KeyCode::Tab => "Tab",
        KeyCode::Enter | KeyCode::NumpadEnter => "Enter",
        KeyCode::Space => "Space",
        KeyCode::ArrowLeft => "Left",
        KeyCode::ArrowRight => "Right",
        KeyCode::ArrowUp => "Up",
        KeyCode::ArrowDown => "Down",
        KeyCode::Home => "Home",
        KeyCode::End => "End",
        KeyCode::PageUp => "PageUp",
        KeyCode::PageDown => "PageDown",
        KeyCode::Insert => "Insert",
        KeyCode::Delete => "Delete",
        KeyCode::F1 => "F1",
        KeyCode::F2 => "F2",
        KeyCode::F3 => "F3",
        KeyCode::F4 => "F4",
        KeyCode::F5 => "F5",
        KeyCode::F6 => "F6",
        KeyCode::F7 => "F7",
        KeyCode::F8 => "F8",
        KeyCode::F9 => "F9",
        KeyCode::F10 => "F10",
        KeyCode::F11 => "F11",
        KeyCode::F12 => "F12",
        KeyCode::KeyF => "F",
        _ => return None,
    })
}

fn is_modifier_key(code: KeyCode) -> bool {
    matches!(
        code,
        KeyCode::ShiftLeft
            | KeyCode::ShiftRight
            | KeyCode::ControlLeft
            | KeyCode::ControlRight
            | KeyCode::AltLeft
            | KeyCode::AltRight
            | KeyCode::SuperLeft
            | KeyCode::SuperRight
    )
}

/// Pure key-to-binding conversion: `F2`, `Shift+F6`, `Ctrl+F10`, `Tab`,
/// `Shift+Tab`. The syntax supports one modifier; with two held the press is
/// ambiguous and gives `None`, like an unbindable key.
pub fn binding_string(code: KeyCode, mods: ModifiersState) -> Option<String> {
    let name = key_name(code)?;
    let held: Vec<&str> = [
        (mods.shift_key(), "Shift"),
        (mods.control_key(), "Ctrl"),
        (mods.alt_key(), "Alt"),
        (mods.logo_key(), "Meta"),
    ]
    .into_iter()
    .filter_map(|(on, label)| on.then_some(label))
    .collect();
    match held.as_slice() {
        [] => Some(name.to_string()),
        [one] => Some(format!("{one}+{name}")),
        _ => None,
    }
}

/// Classify one key press for an armed capture field.
pub fn classify_capture(code: KeyCode, mods: ModifiersState) -> CaptureOutcome {
    match code {
        KeyCode::Escape => CaptureOutcome::Cancel,
        KeyCode::Backspace => CaptureOutcome::Clear,
        c if is_modifier_key(c) => CaptureOutcome::Ignore,
        c => binding_string(c, mods).map_or(CaptureOutcome::Ignore, CaptureOutcome::Bind),
    }
}

/// Bindings that share a key with an earlier binding, as (later, earlier)
/// pairs. Aliases ("Control+Return" and "Ctrl+Enter") count as equal;
/// unparseable bindings are not reported here (validate_all does that). The
/// default full screen key gives way instead of clashing, as in validate_all.
pub fn binding_conflicts(input: &InputConfig) -> Vec<(Binding, Binding)> {
    let mut out = Vec::new();
    for (i, later) in Binding::ALL.iter().enumerate() {
        let Some(a) = normalize_key_binding(later.get(input)) else { continue };
        if *later == Binding::Fullscreen && a == later.default_value() {
            continue;
        }
        for earlier in &Binding::ALL[..i] {
            if normalize_key_binding(earlier.get(input)).as_deref() == Some(a.as_str()) {
                out.push((*later, *earlier));
                break;
            }
        }
    }
    out
}

/// Add or remove `edge`, keeping the canonical Top, Bottom, Left, Right
/// order. Returns whether the set changed.
pub fn set_edge(edges: &mut Vec<Edge>, edge: Edge, on: bool) -> bool {
    if edges.contains(&edge) == on {
        return false;
    }
    let next: Vec<Edge> = [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right]
        .into_iter()
        .filter(|e| if *e == edge { on } else { edges.contains(e) })
        .collect();
    *edges = next;
    true
}

/// Empty or blank text means `None`. Returns whether the option changed.
pub fn set_optional_text(slot: &mut Option<String>, text: &str) -> bool {
    let next = if text.trim().is_empty() { None } else { Some(text.to_string()) };
    if *slot == next {
        return false;
    }
    *slot = next;
    true
}

/// The `validate_all` errors whose path is one of `prefixes` or below it
/// (`"input"` matches `"input.settings_key"`, not `"inputs"`).
pub fn section_errors(all: &[FieldError], prefixes: &[&str]) -> Vec<FieldError> {
    all.iter()
        .filter(|e| {
            prefixes.iter().any(|p| {
                e.path
                    .strip_prefix(p)
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with('.') || rest.starts_with('['))
            })
        })
        .cloned()
        .collect()
}

// ============================================================
// State
// ============================================================

/// UI state the sections keep between frames: the armed capture field.
#[derive(Debug, Default)]
pub struct SectionsState {
    capture: Option<Binding>,
    hint: Option<&'static str>,
}

impl SectionsState {
    /// True while a capture field waits for a key; the owner then routes raw
    /// winit keys to [`Self::capture_key`] and nothing to egui.
    pub fn is_capturing(&self) -> bool {
        self.capture.is_some()
    }

    pub fn capturing(&self) -> Option<Binding> {
        self.capture
    }

    pub fn arm(&mut self, binding: Binding) {
        self.capture = Some(binding);
        self.hint = None;
    }

    pub fn cancel(&mut self) {
        self.capture = None;
        self.hint = None;
    }

    /// Feed one key press to the armed field. Returns true when the config
    /// changed. Does nothing when no field is armed.
    pub fn capture_key(&mut self, input: &mut InputConfig, code: KeyCode, mods: ModifiersState) -> bool {
        let Some(binding) = self.capture else {
            return false;
        };
        match classify_capture(code, mods) {
            CaptureOutcome::Cancel => {
                self.cancel();
                false
            }
            CaptureOutcome::Clear => {
                self.cancel();
                binding.set(input, &binding.default_value())
            }
            CaptureOutcome::Bind(name) => {
                self.cancel();
                binding.set(input, &name)
            }
            CaptureOutcome::Ignore => {
                let one_mod = [mods.shift_key(), mods.control_key(), mods.alt_key(), mods.logo_key()]
                    .into_iter()
                    .filter(|m| *m)
                    .count()
                    > 1;
                self.hint = if one_mod {
                    Some("Only one modifier is supported.")
                } else if is_modifier_key(code) {
                    None
                } else {
                    Some("That key cannot be bound.")
                };
                false
            }
        }
    }
}

// ============================================================
// Rendering helpers
// ============================================================

fn text(s: f32, label: &str) -> RichText {
    RichText::new(label.to_string()).size(21.0 * s).color(OVERLAY_TEXT)
}

fn note(ui: &mut egui::Ui, s: f32, label: &str) {
    ui.label(RichText::new(label.to_string()).size(18.0 * s).color(OVERLAY_TEXT_DIM));
}

fn error_line(ui: &mut egui::Ui, s: f32, message: &str) {
    ui.label(RichText::new(message.to_string()).size(18.0 * s).color(ERROR_COLOR));
}

/// Whether it makes sense to use this host: it is there and has no typing
/// mistake in it.
pub(crate) fn usable_host(host: &str) -> bool {
    !host.trim().is_empty() && pouncelot_config::host_check::host_problem(host).is_none()
}

/// The red line under a host box when what is typed cannot be an address.
/// `typing`: the box has the focus, so a half-typed address is no mistake yet.
pub(crate) fn host_problem_line(ui: &mut egui::Ui, s: f32, host: &str, typing: bool) {
    if typing && pouncelot_config::host_check::is_unfinished_ip(host) {
        return;
    }
    if let Some(problem) = pouncelot_config::host_check::host_problem(host) {
        ui.label(RichText::new(problem).size(16.0 * s).color(ERROR_COLOR));
    }
}

/// Same, as a row of its own in a two-column form.
pub(crate) fn host_problem_row(ui: &mut egui::Ui, s: f32, host: &str, field: &str) {
    if pouncelot_config::host_check::host_problem(host).is_none() {
        return;
    }
    let typing = ui.memory(|m| m.has_focus(egui::Id::unique(field)));
    ui.label("");
    host_problem_line(ui, s, host, typing);
    ui.end_row();
}

/// Scale the form widget chrome (fonts, hit sizes, tick boxes, text-edit
/// fill) to match the enlarged settings labels. Without this, DragValue,
/// checkbox and TextEdit widgets render at egui's tiny default sizes while
/// the labels are large (the 1440p settings panel bug).
pub(crate) fn apply_form_style(ui: &mut egui::Ui, s: f32) {
    form_style(ui.style_mut(), s);
}

/// A drop-down list whose opened list is as large as the form around it.
/// egui draws that list in a layer of its own with its small default style,
/// so every drop-down must be made here.
pub(crate) fn combo_box(id: &str, s: f32) -> egui::ComboBox<'_> {
    egui::ComboBox::from_id_salt(id).height(420.0 * s).popup_style(egui::style::StyleModifier::new(
        move |style: &mut egui::Style| {
            form_style(style, s);
            // The flat rows of a menu, with the form's own padding.
            let padding = style.spacing.button_padding;
            egui::containers::menu::menu_style(style);
            style.spacing.button_padding = padding;
        },
    ))
}

fn form_style(style: &mut egui::Style, s: f32) {
    style
        .text_styles
        .insert(egui::TextStyle::Body, FontId::proportional(21.0 * s));
    style
        .text_styles
        .insert(egui::TextStyle::Button, FontId::proportional(21.0 * s));
    style
        .text_styles
        .insert(egui::TextStyle::Monospace, FontId::monospace(20.0 * s));
    style
        .text_styles
        .insert(egui::TextStyle::Small, FontId::proportional(16.0 * s));
    style
        .text_styles
        .insert(egui::TextStyle::Heading, FontId::proportional(24.0 * s));
    style.drag_value_text_style = egui::TextStyle::Button;
    style.spacing.interact_size = Vec2::new(48.0 * s, 32.0 * s);
    style.spacing.icon_width = 22.0 * s;
    style.spacing.icon_width_inner = 12.0 * s;
    style.spacing.icon_spacing = 8.0 * s;
    style.spacing.item_spacing = Vec2::new(12.0 * s, 6.0 * s);
    style.spacing.button_padding = Vec2::new(8.0 * s, 4.0 * s);
    // Text edits need a visible frame: the default fill is near-black and
    // blends into the panel.
    style.visuals.extreme_bg_color = Color32::from_gray(38);
    style.visuals.widgets.inactive.bg_stroke =
        egui::Stroke::new(1.0 * s, Color32::from_gray(90));
    style.visuals.widgets.hovered.bg_stroke =
        egui::Stroke::new(1.0 * s, Color32::from_gray(140));
}

/// Section chrome: scroll area, readable font and widget heights, errors on
/// top, then the 2-column grid body.
fn section(
    ui: &mut egui::Ui,
    s: f32,
    id: &str,
    errors: &[FieldError],
    body: impl FnOnce(&mut egui::Ui) -> bool,
) -> bool {
    let mut changed = false;
    egui::ScrollArea::vertical()
        .id_salt(id)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.style_mut().override_font_id = Some(FontId::proportional(21.0 * s));
            apply_form_style(ui, s);
            // Always-visible scrollbar: long sections must not look clipped.
            // `solid()` alone would let a trackpad pull the page past its end.
            let kinetic = ui.spacing().scroll.kinetic;
            ui.spacing_mut().scroll = egui::style::ScrollStyle { kinetic, ..egui::style::ScrollStyle::solid() };
            for e in errors {
                error_line(ui, s, &format!("{}: {}", e.path, e.message));
            }
            changed = body(ui);
            ui.add_space(6.0 * s);
            note(ui, s, "Changes apply when you save; the footer lists any that need a restart.");
        });
    changed
}

/// The smallest text the settings and the welcome screen may show, at scale 1.
#[cfg(test)]
pub(crate) const MIN_TEXT_SIZE: f32 = 15.0;

/// Every painted text and its smallest font size, for the tests that keep
/// menu text readable.
#[cfg(test)]
pub(crate) fn painted_texts(output: &egui::FullOutput) -> Vec<(String, f32)> {
    fn collect(shape: &egui::Shape, out: &mut Vec<(String, f32)>) {
        match shape {
            egui::Shape::Text(t) if !t.galley.text().is_empty() => {
                let sizes = t.galley.job.sections.iter().map(|part| part.format.font_id.size);
                out.push((t.galley.text().to_string(), sizes.fold(f32::INFINITY, f32::min)));
            }
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| collect(shape, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    output.shapes.iter().for_each(|clipped| collect(&clipped.shape, &mut out));
    out
}

/// Two-column label/field grid.
fn grid(ui: &mut egui::Ui, s: f32, id: &str, rows: impl FnOnce(&mut egui::Ui) -> bool) -> bool {
    egui::Grid::new(id)
        .num_columns(2)
        .min_col_width(250.0 * s)
        .spacing(Vec2::new(16.0 * s, 6.0 * s))
        .show(ui, rows)
        .inner
}

fn drag<N: egui::emath::Numeric>(
    ui: &mut egui::Ui,
    value: &mut N,
    range: std::ops::RangeInclusive<N>,
    suffix: &str,
) -> bool {
    ui.add(egui::DragValue::new(value).range(range).speed(1.0).suffix(suffix.to_string()))
        .changed()
}

/// Optional text field: empty means `None`.
fn optional_text_edit(ui: &mut egui::Ui, s: f32, slot: &mut Option<String>, hint: &str) -> bool {
    let mut buf = slot.clone().unwrap_or_default();
    let response = ui.add(
        crate::egui_look::text_field(
            egui::TextEdit::singleline(&mut buf)
                .hint_text(hint)
                .font(FontId::proportional(21.0 * s))
                .desired_width(380.0 * s),
        ),
    );
    response.changed() && set_optional_text(slot, &buf)
}

// ============================================================
// Display
// ============================================================

/// Window geometry and flags, the screenshot directory, the cursor dot and
/// the frame-rate display.
/// `screenshot_buf` is the panel-owned text buffer of the directory field.
pub fn render_display(
    ui: &mut egui::Ui,
    s: f32,
    config: &mut AppConfig,
    screenshot_buf: &mut String,
    all_errors: &[FieldError],
) -> bool {
    let errors = section_errors(all_errors, &["window"]);
    section(ui, s, "settings-display", &errors, |ui| {
        let mut changed = false;
        changed |= grid(ui, s, "settings-display-grid", |ui| {
            let mut c = false;
            let w = &mut config.window;
            ui.label(text(s, "Window width"));
            c |= drag(ui, &mut w.width, 160..=16384, " px");
            ui.end_row();
            ui.label(text(s, "Window height"));
            c |= drag(ui, &mut w.height, 120..=16384, " px");
            ui.end_row();
            ui.label(text(s, "Window x"));
            c |= drag(ui, &mut w.x, -32768..=32768, " px");
            ui.end_row();
            ui.label(text(s, "Window y"));
            c |= drag(ui, &mut w.y, -32768..=32768, " px");
            ui.end_row();
            ui.label(text(s, "Monitor"));
            ui.horizontal(|ui| {
                let mut pinned = w.monitor_index.is_some();
                if ui.checkbox(&mut pinned, text(s, "Use monitor")).changed() {
                    w.monitor_index = if pinned { Some(0) } else { None };
                    c = true;
                }
                if let Some(index) = w.monitor_index.as_mut() {
                    c |= drag(ui, index, 0..=15, "");
                }
            });
            ui.end_row();
            ui.label(text(s, "Decorations"));
            let mut decorated = !w.decorationless;
            if ui.checkbox(&mut decorated, text(s, "Show title bar and borders")).changed() {
                w.decorationless = !decorated;
                c = true;
            }
            ui.end_row();
            ui.label(text(s, "Transparent"));
            c |= ui.checkbox(&mut w.transparent, text(s, "Transparent window")).changed();
            ui.end_row();
            ui.label(text(s, "Resizable"));
            c |= ui.checkbox(&mut w.resizable, text(s, "Allow resizing")).changed();
            ui.end_row();
            ui.label(text(s, "Screenshot directory"));
            let response = ui.add(
                crate::egui_look::text_field(
                    egui::TextEdit::singleline(screenshot_buf)
                        .id(egui::Id::unique("settings-screenshot-dir"))
                        .hint_text(if cfg!(target_os = "linux") { "empty = /tmp" } else { "empty = temp folder" })
                        .font(FontId::proportional(21.0 * s))
                        .desired_width(380.0 * s),
                ),
            );
            if response.changed() {
                c |= set_optional_text(&mut w.screenshot_directory, screenshot_buf.trim());
            }
            ui.end_row();
            ui.label(text(s, "Pointer dot"));
            c |= ui
                .checkbox(&mut config.input.cursor_dot, text(s, "Show while the cursor is hidden"))
                .changed();
            ui.end_row();
            ui.label(text(s, "Pointer dot in control"));
            c |= ui
                .checkbox(&mut config.input.cursor_dot_in_kvm, text(s, "Show while controlling a source"))
                .changed();
            ui.end_row();
            ui.label(text(s, "Frame rate"));
            c |= ui.checkbox(&mut w.show_frame_rate, text(s, "Show frame rate")).changed();
            ui.end_row();
            c
        });
        changed
    })
}

// ============================================================
// Input & hotkeys
// ============================================================

fn binding_row(
    ui: &mut egui::Ui,
    s: f32,
    state: &mut SectionsState,
    input: &InputConfig,
    binding: Binding,
    errors: &[FieldError],
) {
    ui.label(text(s, binding.label()));
    ui.vertical(|ui| {
        let armed = state.capturing() == Some(binding);
        let label = if armed {
            "Press a key\u{2026}".to_string()
        } else {
            binding.get(input).to_string()
        };
        let mut button = egui::Button::new(RichText::new(label).size(21.0 * s).color(if armed {
            ACCENT
        } else {
            OVERLAY_TEXT
        }))
        .min_size(Vec2::new(260.0 * s, 32.0 * s));
        if armed {
            button = button.stroke(egui::Stroke::new(2.0 * s, ACCENT));
        }
        if ui.add(button).clicked() {
            if armed {
                state.cancel();
            } else {
                state.arm(binding);
            }
        }
        if armed {
            note(ui, s, state.hint.unwrap_or("Esc cancels, Backspace restores the default."));
        }
        if binding == Binding::Fullscreen && fullscreen_key_gave_way(input) {
            note(ui, s, "Used by another key setting, so full screen has no key.");
        }
        for e in errors.iter().filter(|e| e.path == binding.path()) {
            error_line(ui, s, &e.message);
        }
    });
    ui.end_row();
}

/// The settings-panel label of a control gesture, as the combo shows it.
pub fn kvm_gesture_label(g: KvmGesture) -> &'static str {
    match g {
        KvmGesture::HoldRightCtrl => "Hold Right Ctrl",
        KvmGesture::HoldMouseButtons => "Hold both mouse buttons",
        KvmGesture::TripleRightCtrl => "Press Right Ctrl 3 times",
    }
}

/// Hotkeys, key mapping notes, edge detection and the pulse indicator.
pub fn render_input(
    ui: &mut egui::Ui,
    s: f32,
    config: &mut AppConfig,
    state: &mut SectionsState,
    all_errors: &[FieldError],
) -> bool {
    let all = section_errors(all_errors, &["input"]);
    // Hotkey errors are shown under their field; the rest at the top.
    let (hotkey_errors, other_errors): (Vec<FieldError>, Vec<FieldError>) = all
        .into_iter()
        .partition(|e| Binding::ALL.iter().any(|b| b.path() == e.path));
    let before = fingerprint_bindings(&config.input);
    let mut changed = section(ui, s, "settings-input", &other_errors, |ui| {
        let mut c = false;
        grid(ui, s, "settings-input-grid", |ui| {
            for binding in Binding::ALL {
                binding_row(ui, s, state, &config.input, binding, &hotkey_errors);
            }
            ui.label(text(s, "Number keys"));
            ui.label(RichText::new("1\u{2013}9, 0 map to sources 1\u{2013}10").size(21.0 * s).color(OVERLAY_TEXT_DIM));
            ui.end_row();
            ui.label(text(s, "Start / stop control"));
            combo_box("settings-kvm-gesture", s)
                .selected_text(kvm_gesture_label(config.input.kvm_gesture))
                .show_ui(ui, |ui| {
                    for gesture in [
                        KvmGesture::HoldRightCtrl,
                        KvmGesture::HoldMouseButtons,
                        KvmGesture::TripleRightCtrl,
                    ] {
                        if ui
                            .selectable_value(
                                &mut config.input.kvm_gesture,
                                gesture,
                                kvm_gesture_label(gesture),
                            )
                            .changed()
                        {
                            c = true;
                        }
                    }
                });
            ui.end_row();
            if config.input.kvm_gesture == KvmGesture::TripleRightCtrl {
                ui.label(text(s, "Press window"));
                ui.label(
                    RichText::new("Set per source under Sources")
                        .size(21.0 * s)
                        .color(OVERLAY_TEXT_DIM),
                );
                ui.end_row();
            }
            // Also how long Esc or Q is held to quit, so it always shows.
            ui.label(text(s, "Hold time"));
            c |= ui
                .add(
                    egui::DragValue::new(&mut config.input.kvm_hold_seconds)
                        .range(KVM_HOLD_SECONDS_RANGE)
                        .speed(0.1)
                        .fixed_decimals(1)
                        .suffix(" s"),
                )
                .changed();
            ui.end_row();
            ui.label(text(s, "Wait for a lost source"));
            c |= ui
                .add(
                    egui::DragValue::new(&mut config.input.kvm_lost_timeout_seconds)
                        .range(KVM_LOST_TIMEOUT_RANGE)
                        .speed(0.1)
                        .fixed_decimals(1)
                        .suffix(" s"),
                )
                .changed();
            ui.end_row();
            ui.label("");
            ui.label(
                RichText::new("Control comes back if the source returns in this time; 0 = never")
                    .size(21.0 * s)
                    .color(OVERLAY_TEXT_DIM),
            );
            ui.end_row();

            let e = &mut config.input.edge_detection;
            ui.label(text(s, "Edge sidebar"));
            ui.horizontal(|ui| {
                c |= ui.checkbox(&mut e.enabled, text(s, "On, sensitivity")).changed();
                c |= drag(ui, &mut e.sensitivity, 1..=200, " px");
            });
            ui.end_row();
            ui.label(text(s, "Active edges"));
            ui.horizontal(|ui| {
                for (edge, name) in [
                    (Edge::Top, "Top"),
                    (Edge::Bottom, "Bottom"),
                    (Edge::Left, "Left"),
                    (Edge::Right, "Right"),
                ] {
                    let mut on = e.edges.contains(&edge);
                    if ui.checkbox(&mut on, text(s, name)).changed() {
                        c |= set_edge(&mut e.edges, edge, on);
                    }
                }
            });
            ui.end_row();

            let p = &mut config.input.pulse_confirmation;
            ui.label(text(s, "Pulse confirmation"));
            ui.horizontal(|ui| {
                c |= ui.checkbox(&mut p.enabled, text(s, "On")).changed();
                c |= drag(ui, &mut p.duration_ms, 50..=5000, " ms");
                c |= ui
                    .add(
                        crate::egui_look::text_field(
                            egui::TextEdit::singleline(&mut p.color)
                                .hint_text("colour")
                                .font(FontId::proportional(21.0 * s))
                                .desired_width(110.0 * s),
                        ),
                    )
                    .changed();
            });
            ui.end_row();
            c
        })
    });
    // Capture edits happen outside the frame (window.rs); keep a changed
    // binding string from going unnoticed if a future caller captures here.
    changed |= before != fingerprint_bindings(&config.input);
    changed
}

/// The default full screen key is taken by an older binding (no error, but
/// the page says why the key does nothing).
fn fullscreen_key_gave_way(input: &InputConfig) -> bool {
    normalize_key_binding(&input.fullscreen_key).as_deref() == Some(Binding::Fullscreen.default_value().as_str())
        && input.fullscreen_key_taken_by().is_some()
}

fn fingerprint_bindings(input: &InputConfig) -> [String; 6] {
    Binding::ALL.map(|b| b.get(input).to_string())
}

// ============================================================
// Audio
// ============================================================

pub fn render_audio(ui: &mut egui::Ui, s: f32, config: &mut AppConfig, all_errors: &[FieldError]) -> bool {
    let errors = section_errors(all_errors, &["audio"]);
    section(ui, s, "settings-audio", &errors, |ui| {
        grid(ui, s, "settings-audio-grid", |ui| {
            let mut c = false;
            let a = &mut config.audio;
            ui.label(text(s, "Audio"));
            c |= ui.checkbox(&mut a.enabled, text(s, "Enabled")).changed();
            ui.end_row();
            ui.label(text(s, "Output device"));
            c |= optional_text_edit(ui, s, &mut a.output_device, "empty = system default");
            ui.end_row();
            ui.label(text(s, "Sample rate"));
            c |= drag(ui, &mut a.sample_rate, 8_000..=192_000, " Hz");
            ui.end_row();
            ui.label(text(s, "Channels"));
            c |= drag(ui, &mut a.channels, 1..=8, "");
            ui.end_row();
            ui.label(text(s, "Capture latency"));
            c |= drag(ui, &mut a.capture_latency_ms, 2..=100, " ms");
            ui.end_row();
            c
        })
    })
}

// ============================================================
// Advanced
// ============================================================

/// Pipeline and monitor tuning; `config_path` is shown read-only when the
/// panel knows where the config lives, and `version` as the last row when
/// the program tells the panel its version.
pub fn render_advanced(
    ui: &mut egui::Ui,
    s: f32,
    config: &mut AppConfig,
    config_path: Option<&std::path::Path>,
    version: Option<&str>,
    all_errors: &[FieldError],
) -> bool {
    let errors = section_errors(all_errors, &["pipeline", "monitor"]);
    section(ui, s, "settings-advanced", &errors, |ui| {
        grid(ui, s, "settings-advanced-grid", |ui| {
            let mut c = false;
            let p = &mut config.pipeline;
            ui.label(text(s, "Pipeline fps"));
            c |= drag(ui, &mut p.fps, 1..=120, " fps");
            ui.end_row();
            ui.label(text(s, "Buffer count"));
            c |= drag(ui, &mut p.buffer_count, 1..=64, "");
            ui.end_row();
            ui.label(text(s, "Latency target"));
            c |= drag(ui, &mut p.latency_target_ms, 1..=100, " ms");
            ui.end_row();
            ui.label(text(s, "Device poll interval"));
            c |= drag(ui, &mut config.monitor.poll_interval_ms, 100..=60_000, " ms");
            ui.end_row();
            if let Some(path) = config_path {
                ui.label(text(s, "Config file"));
                ui.label(
                    RichText::new(path.display().to_string()).size(19.0 * s).color(OVERLAY_TEXT_DIM),
                );
                ui.end_row();
            }
            if let Some(version) = version {
                ui.label(text(s, "Version"));
                ui.label(
                    RichText::new(version.to_string()).size(19.0 * s).color(OVERLAY_TEXT_DIM),
                );
                ui.end_row();
            }
            c
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::parse_key_name;

    fn mods(shift: bool, ctrl: bool, alt: bool, logo: bool) -> ModifiersState {
        ModifiersState::new(shift, ctrl, alt, logo)
    }

    fn none() -> ModifiersState {
        mods(false, false, false, false)
    }

    #[test]
    fn binding_string_covers_function_keys_modifiers_and_tab() {
        assert_eq!(binding_string(KeyCode::F2, none()).as_deref(), Some("F2"));
        assert_eq!(binding_string(KeyCode::F12, none()).as_deref(), Some("F12"));
        assert_eq!(binding_string(KeyCode::F6, mods(true, false, false, false)).as_deref(), Some("Shift+F6"));
        assert_eq!(binding_string(KeyCode::F10, mods(false, true, false, false)).as_deref(), Some("Ctrl+F10"));
        assert_eq!(binding_string(KeyCode::F4, mods(false, false, true, false)).as_deref(), Some("Alt+F4"));
        assert_eq!(binding_string(KeyCode::F1, mods(false, false, false, true)).as_deref(), Some("Meta+F1"));
        assert_eq!(binding_string(KeyCode::Tab, none()).as_deref(), Some("Tab"));
        assert_eq!(binding_string(KeyCode::Tab, mods(true, false, false, false)).as_deref(), Some("Shift+Tab"));
        // Two modifiers and letters other than F are not expressible.
        assert_eq!(binding_string(KeyCode::F5, mods(true, true, false, false)), None);
        assert_eq!(binding_string(KeyCode::KeyA, none()), None);
    }

    #[test]
    fn binding_strings_round_trip_through_parse_key_name() {
        let codes = [
            KeyCode::Tab, KeyCode::Enter, KeyCode::Space, KeyCode::ArrowLeft, KeyCode::ArrowRight,
            KeyCode::ArrowUp, KeyCode::ArrowDown, KeyCode::Home, KeyCode::End, KeyCode::PageUp,
            KeyCode::PageDown, KeyCode::Insert, KeyCode::Delete, KeyCode::F1, KeyCode::F2,
            KeyCode::F3, KeyCode::F4, KeyCode::F5, KeyCode::F6, KeyCode::F7, KeyCode::F8,
            KeyCode::F9, KeyCode::F10, KeyCode::F11, KeyCode::F12, KeyCode::KeyF,
        ];
        let modsets = [
            none(),
            mods(true, false, false, false),
            mods(false, true, false, false),
            mods(false, false, true, false),
            mods(false, false, false, true),
        ];
        for code in codes {
            for m in modsets {
                let name = binding_string(code, m).expect("bindable");
                let parsed = parse_key_name(&name).unwrap_or_else(|| panic!("{name} must parse"));
                assert_eq!(parsed.code, code, "{name}");
                assert_eq!(parsed.required_modifier.is_some(), m.to_mod_byte() != 0, "{name}");
                assert_eq!(normalize_key_binding(&name).as_deref(), Some(name.as_str()));
            }
        }
    }

    #[test]
    fn config_key_table_matches_parse_key_name() {
        for key in pouncelot_config::KEY_BINDING_KEYS {
            assert!(parse_key_name(key).is_some(), "{key} is in the config table but does not parse");
        }
        for name in ["F13", "A", "Hyper+F1", "Ctrl+Shift+F1", "", "Ctrl+"] {
            assert_eq!(
                normalize_key_binding(name).is_some(),
                parse_key_name(name).is_some(),
                "{name:?}: config syntax check and parse_key_name disagree"
            );
        }
        for name in ["Control+Return", "Super+Tab", " Shift + Tab ", "Meta+F3"] {
            assert!(normalize_key_binding(name).is_some() && parse_key_name(name).is_some(), "{name}");
        }
    }

    #[test]
    fn capture_classification() {
        assert_eq!(classify_capture(KeyCode::Escape, none()), CaptureOutcome::Cancel);
        assert_eq!(classify_capture(KeyCode::Backspace, none()), CaptureOutcome::Clear);
        assert_eq!(classify_capture(KeyCode::ShiftLeft, mods(true, false, false, false)), CaptureOutcome::Ignore);
        assert_eq!(classify_capture(KeyCode::KeyQ, none()), CaptureOutcome::Ignore);
        assert_eq!(
            classify_capture(KeyCode::F6, mods(true, false, false, false)),
            CaptureOutcome::Bind("Shift+F6".into())
        );
    }

    #[test]
    fn capture_binds_cancels_and_clears() {
        let mut input = InputConfig::default();
        let mut state = SectionsState::default();
        assert!(!state.capture_key(&mut input, KeyCode::F5, none()), "unarmed: no effect");

        state.arm(Binding::AppMenu);
        assert!(state.is_capturing());
        assert!(!state.capture_key(&mut input, KeyCode::ShiftLeft, mods(true, false, false, false)));
        assert!(state.is_capturing(), "a lone modifier keeps waiting");
        assert!(state.capture_key(&mut input, KeyCode::F6, mods(true, false, false, false)));
        assert_eq!(input.app_menu_key, "Shift+F6");
        assert!(!state.is_capturing());

        state.arm(Binding::AppMenu);
        assert!(!state.capture_key(&mut input, KeyCode::Escape, none()));
        assert!(!state.is_capturing());
        assert_eq!(input.app_menu_key, "Shift+F6", "Esc keeps the binding");

        state.arm(Binding::AppMenu);
        assert!(state.capture_key(&mut input, KeyCode::Backspace, none()));
        assert_eq!(input.app_menu_key, "F3", "Backspace restores the default");
        state.arm(Binding::AppMenu);
        assert!(!state.capture_key(&mut input, KeyCode::Backspace, none()), "already default");

        state.arm(Binding::CycleNext);
        assert!(state.capture_key(&mut input, KeyCode::Tab, mods(true, false, false, false)));
        assert_eq!(input.cycling.next_key, "Shift+Tab");
    }

    #[test]
    fn conflicts_are_detected_including_aliases() {
        let mut input = InputConfig::default();
        assert!(binding_conflicts(&input).is_empty());
        input.settings_key = "F2".to_string();
        assert_eq!(binding_conflicts(&input), vec![(Binding::Settings, Binding::FeedMenu)]);
        let mut input = InputConfig::default();
        input.feed_menu_key = "Control+Return".to_string();
        input.cycling.next_key = "Ctrl+Enter".to_string();
        assert_eq!(binding_conflicts(&input), vec![(Binding::CycleNext, Binding::FeedMenu)]);
        // Agrees with validate_all.
        let mut config = AppConfig::default();
        config.input = input;
        assert!(section_errors(&config.validate_all(), &["input"]).iter().any(|e| e.path == "input.cycling.next_key"));
    }

    #[test]
    fn edge_and_text_helpers_report_changes() {
        let mut edges = vec![Edge::Top, Edge::Bottom, Edge::Left, Edge::Right];
        assert!(!set_edge(&mut edges, Edge::Top, true));
        assert!(set_edge(&mut edges, Edge::Left, false));
        assert_eq!(edges, vec![Edge::Top, Edge::Bottom, Edge::Right]);
        assert!(set_edge(&mut edges, Edge::Left, true));
        assert_eq!(edges, vec![Edge::Top, Edge::Bottom, Edge::Left, Edge::Right]);
        assert!(!set_edge(&mut edges, Edge::Left, true));

        let mut slot = None;
        assert!(!set_optional_text(&mut slot, "  "));
        assert!(set_optional_text(&mut slot, "hdmi out"));
        assert_eq!(slot.as_deref(), Some("hdmi out"));
        assert!(!set_optional_text(&mut slot, "hdmi out"));
        assert!(set_optional_text(&mut slot, ""));
        assert_eq!(slot, None);
    }

    #[test]
    fn section_errors_filter_by_path_prefix() {
        let mut config = AppConfig::default();
        config.pipeline.fps = 0;
        config.audio.channels = 0;
        config.input.app_menu_key = "F13".into();
        assert_eq!(section_errors(&config.validate_all(), &["pipeline", "monitor"]).len(), 1);
        assert_eq!(section_errors(&config.validate_all(), &["audio"]).len(), 1);
        assert_eq!(section_errors(&config.validate_all(), &["input"])[0].path, "input.app_menu_key");
        assert!(section_errors(&config.validate_all(), &["window"]).is_empty());
        assert!(section_errors(&config.validate_all(), &["inp"]).is_empty(), "prefix is path-aware");
    }

    #[test]
    fn apply_form_style_scales_widget_chrome() {
        let ctx = crate::egui_look::new_context();
        let _ = crate::egui_look::run_frame(&ctx, egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                apply_form_style(ui, 2.0);
                assert_eq!(ui.spacing().icon_width, 44.0);
                assert_eq!(ui.spacing().interact_size.y, 64.0);
                assert_eq!(
                    ui.style().text_styles[&egui::TextStyle::Monospace].size,
                    40.0
                );
            });
        });
    }

    /// Run `f` for one frame inside a bare egui Ui; no input, so any change
    /// reported would be a false positive.
    fn run_ui(f: impl FnOnce(&mut egui::Ui) -> bool) -> bool {
        let ctx = crate::egui_look::new_context();
        let mut changed = true;
        let mut f = Some(f);
        let _ = crate::egui_look::run_frame(&ctx, egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                if let Some(f) = f.take() {
                    changed = f(ui);
                }
            });
        });
        changed
    }

    #[test]
    fn untouched_sections_report_no_change() {
        let mut config = AppConfig::default();
        config.audio.output_device = Some("hw:1".into());
        let before = serde_yaml_ng::to_string(&config).unwrap_or_default();
        let mut buf = String::new();
        let mut state = SectionsState::default();
        assert!(!run_ui(|ui| render_display(ui, 1.0, &mut config, &mut buf, &[])));
        assert!(!run_ui(|ui| render_input(ui, 1.0, &mut config, &mut state, &[])));
        assert!(!run_ui(|ui| render_audio(ui, 1.0, &mut config, &[])));
        assert!(!run_ui(|ui| render_advanced(ui, 1.0, &mut config, Some(std::path::Path::new("/x/config.yaml")), None, &[])));
        assert_eq!(serde_yaml_ng::to_string(&config).unwrap_or_default(), before);
    }

    #[test]
    fn kvm_gesture_labels_are_the_combo_texts() {
        assert_eq!(kvm_gesture_label(KvmGesture::HoldRightCtrl), "Hold Right Ctrl");
        assert_eq!(
            kvm_gesture_label(KvmGesture::HoldMouseButtons),
            "Hold both mouse buttons"
        );
        assert_eq!(
            kvm_gesture_label(KvmGesture::TripleRightCtrl),
            "Press Right Ctrl 3 times"
        );
    }

    #[test]
    fn drag_helper_edits_report_change() {
        // A value edited through the widget path reports `changed`; emulate
        // with the pure setters each section relies on.
        let mut config = AppConfig::default();
        assert!(Binding::Settings.set(&mut config.input, "F11"));
        assert!(!Binding::Settings.set(&mut config.input, "F11"));
        assert!(set_optional_text(&mut config.audio.output_device, "dev"));
        assert!(set_optional_text(&mut config.window.screenshot_directory, "/tmp/s"));
        assert!(config.validate_all().is_empty());
    }

    #[test]
    fn fullscreen_binding_is_captured_and_gives_way_by_default() {
        let mut input = InputConfig::default();
        let mut state = SectionsState::default();
        state.arm(Binding::Fullscreen);
        assert!(state.capture_key(&mut input, KeyCode::F11, none()));
        assert_eq!(input.fullscreen_key, "F11");
        state.arm(Binding::Fullscreen);
        assert!(state.capture_key(&mut input, KeyCode::Backspace, none()));
        assert_eq!(input.fullscreen_key, "F");
        assert!(!fullscreen_key_gave_way(&input));

        input.cycling.next_key = "F".to_string();
        assert!(binding_conflicts(&input).is_empty());
        assert!(fullscreen_key_gave_way(&input));
        input.fullscreen_key = " F ".to_string();
        assert!(fullscreen_key_gave_way(&input), "spaces make no difference");
        input.fullscreen_key = "F2".to_string();
        assert_eq!(binding_conflicts(&input), vec![(Binding::Fullscreen, Binding::FeedMenu)]);
    }
}
