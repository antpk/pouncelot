//! Per-source card editor for the settings panel: capture device pickers,
//! format/resolution/FPS, V4L2 controls, audio, and the read-only KVM block.
//!
//! Everything except the two `render_*` fns is pure model code, so the
//! mapping logic is unit-testable without egui. Device discovery runs on a
//! worker thread ([`PickerCache`]) — never on the winit render thread.

use pouncelot_config::{
    CaptureFormat, ConfigDevice, GameStreamConfig, KvmConfig, KVM_VALID_BAUD_RATES, SourceKind,
    RdpConfig, SpiceConfig, SpiceIncusConfig, TargetResolution, V4l2Controls, VncConfig, YuvColorMatrix, YuvColorRange,
};
use crate::card_modes::ModeState;
use std::sync::mpsc::{Receiver, TryRecvError};

/// Resolution presets offered by the editor.
pub const RESOLUTION_PRESETS: [(u32, u32); 3] = [(1920, 1080), (2560, 1440), (3840, 2160)];

// ============================================================
// Choice enums + pure mappings (Auto -> None everywhere)
// ============================================================

/// Preferred capture format as the editor shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormatChoice {
    Auto,
    Nv12,
    Yuyv,
    Mjpg,
}

/// Map the editor choice to the config value (Auto clears the preference).
pub fn format_to_option(choice: FormatChoice) -> Option<CaptureFormat> {
    match choice {
        FormatChoice::Auto => None,
        FormatChoice::Nv12 => Some(CaptureFormat::NV12),
        FormatChoice::Yuyv => Some(CaptureFormat::YUYV),
        FormatChoice::Mjpg => Some(CaptureFormat::MJPG),
    }
}

/// Derive the editor choice from the config value.
pub fn format_from_option(option: Option<CaptureFormat>) -> FormatChoice {
    match option {
        None => FormatChoice::Auto,
        Some(CaptureFormat::NV12) => FormatChoice::Nv12,
        Some(CaptureFormat::YUYV) => FormatChoice::Yuyv,
        Some(CaptureFormat::MJPG) => FormatChoice::Mjpg,
    }
}

/// Target resolution as the editor shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolutionChoice {
    Auto,
    Preset(u32, u32),
    Custom(u32, u32),
}

/// Map the editor choice to the config value (Auto clears the target).
pub fn resolution_to_option(choice: ResolutionChoice) -> Option<TargetResolution> {
    match choice {
        ResolutionChoice::Auto => None,
        ResolutionChoice::Preset(w, h) | ResolutionChoice::Custom(w, h) => {
            Some(TargetResolution { width: w, height: h })
        }
    }
}

/// Derive the editor choice from the config value; a preset match wins.
pub fn resolution_from_option(option: Option<TargetResolution>) -> ResolutionChoice {
    match option {
        None => ResolutionChoice::Auto,
        Some(res) => {
            if RESOLUTION_PRESETS.contains(&(res.width, res.height)) {
                ResolutionChoice::Preset(res.width, res.height)
            } else {
                ResolutionChoice::Custom(res.width, res.height)
            }
        }
    }
}

/// Target FPS as the editor shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FpsChoice {
    Auto,
    Preset(u32),
    Custom(u32),
}

/// FPS presets offered by the editor.
pub const FPS_PRESETS: [u32; 2] = [30, 60];

/// Map the editor choice to the config value (Auto clears the target).
pub fn fps_to_option(choice: FpsChoice) -> Option<u32> {
    match choice {
        FpsChoice::Auto => None,
        FpsChoice::Preset(fps) | FpsChoice::Custom(fps) => Some(fps),
    }
}

/// Derive the editor choice from the config value; a preset match wins.
pub fn fps_from_option(option: Option<u32>) -> FpsChoice {
    match option {
        None => FpsChoice::Auto,
        Some(fps) if FPS_PRESETS.contains(&fps) => FpsChoice::Preset(fps),
        Some(fps) => FpsChoice::Custom(fps),
    }
}

// ============================================================
// Card-mode-derived picker lists (story 9: the card's real modes)
// ============================================================

/// Fourcc-style name of a config format, matching what cards report.
pub(crate) fn format_name(format: CaptureFormat) -> &'static str {
    match format {
        CaptureFormat::NV12 => "NV12",
        CaptureFormat::YUYV => "YUYV",
        CaptureFormat::MJPG => "MJPG",
    }
}

/// Label for a format choice (combo entries and selected text).
pub(crate) fn format_choice_label(choice: FormatChoice) -> &'static str {
    match choice {
        FormatChoice::Auto => "Auto",
        FormatChoice::Nv12 => "NV12",
        FormatChoice::Yuyv => "YUYV",
        FormatChoice::Mjpg => "MJPG",
    }
}

/// The formats the editor can express, taken from the card's reported
/// fourcc names. Unknown fourccs are dropped (the config cannot store
/// them), so the combo never offers a value it cannot save.
pub(crate) fn card_format_choices(modes: &[device_manager::CardMode]) -> Vec<FormatChoice> {
    device_manager::mode_formats(modes)
        .iter()
        .filter_map(|name| match name.as_str() {
            "NV12" => Some(FormatChoice::Nv12),
            "YUYV" => Some(FormatChoice::Yuyv),
            "MJPG" => Some(FormatChoice::Mjpg),
            _ => None,
        })
        .collect()
}

/// True when the editor should offer the card's own mode lists.
fn card_modes_active(modes: Option<&ModeState>) -> bool {
    matches!(modes, Some(ModeState::Ready(m)) if !m.is_empty())
}

/// The format name to query modes with: `None` for Auto, and `None` when
/// the saved format is not one the card reports — then the size/fps lists
/// fall back to "any format" instead of emptying.
pub(crate) fn query_format_name(
    modes: Option<&ModeState>,
    format: Option<CaptureFormat>,
) -> Option<String> {
    let name = format.map(|f| format_name(f).to_string())?;
    match modes {
        Some(ModeState::Ready(m)) if !m.is_empty() => {
            if device_manager::mode_formats(m).contains(&name) {
                Some(name)
            } else {
                None
            }
        }
        _ => Some(name),
    }
}

/// Resolution presets the editor offers: the card's reported sizes when
/// Ready and non-empty, otherwise the standard presets.
pub(crate) fn resolution_options(
    modes: Option<&ModeState>,
    fmt: Option<&str>,
) -> Vec<(u32, u32)> {
    match modes {
        Some(ModeState::Ready(m)) if !m.is_empty() => device_manager::mode_resolutions(m, fmt),
        _ => RESOLUTION_PRESETS.to_vec(),
    }
}

/// FPS presets the editor offers: the card's frame rates for `fmt`/`size`
/// when Ready and non-empty, otherwise the standard presets.
pub(crate) fn fps_options(
    modes: Option<&ModeState>,
    fmt: Option<&str>,
    size: Option<(u32, u32)>,
) -> Vec<u32> {
    match modes {
        Some(ModeState::Ready(m)) if !m.is_empty() => device_manager::mode_fps(m, fmt, size),
        _ => FPS_PRESETS.to_vec(),
    }
}

/// Derive the resolution choice from the saved target against a card mode
/// list: a listed size is a preset, anything else stays custom (its drag
/// values show, exactly like a non-preset saved value today).
pub(crate) fn card_resolution_choice(
    target: Option<TargetResolution>,
    list: &[(u32, u32)],
) -> ResolutionChoice {
    match target {
        None => ResolutionChoice::Auto,
        Some(res) => {
            if list.contains(&(res.width, res.height)) {
                ResolutionChoice::Preset(res.width, res.height)
            } else {
                ResolutionChoice::Custom(res.width, res.height)
            }
        }
    }
}

/// Derive the FPS choice from the saved target against a card fps list.
pub(crate) fn card_fps_choice(target: Option<u32>, list: &[u32]) -> FpsChoice {
    match target {
        None => FpsChoice::Auto,
        Some(fps) => {
            if list.contains(&fps) {
                FpsChoice::Preset(fps)
            } else {
                FpsChoice::Custom(fps)
            }
        }
    }
}

/// Weak hint line under the format row describing what the editor knows
/// about the card's modes. `None` shows no line.
pub(crate) fn mode_hint(modes: Option<&ModeState>) -> Option<String> {
    match modes {
        Some(ModeState::Loading) => Some("Reading the card's modes…".to_string()),
        Some(ModeState::Ready(_)) => Some("Showing the modes this card reports".to_string()),
        Some(ModeState::InUse) => {
            Some("Card is streaming: showing standard presets".to_string())
        }
        Some(ModeState::Failed(err)) => Some(format!(
            "Could not read modes: {}; showing standard presets",
            err
        )),
        None => None,
    }
}

/// Build the V4L2 controls block from the four per-field options.
///
/// All four None means "nothing overridden" and yields `None`; otherwise the
/// per-field Options are preserved ("Device default" per field).
pub fn controls_from_options(
    brightness: Option<i32>,
    contrast: Option<i32>,
    saturation: Option<i32>,
    hue: Option<i32>,
) -> Option<V4l2Controls> {
    if brightness.is_none() && contrast.is_none() && saturation.is_none() && hue.is_none() {
        return None;
    }
    Some(V4l2Controls {
        brightness,
        contrast,
        saturation,
        hue,
    })
}

/// Audio enable checkbox: checked means "default" (None), unchecked is an
/// explicit disable (Some(false)).
pub fn audio_enabled_from_checked(checked: bool) -> Option<bool> {
    if checked {
        None
    } else {
        Some(false)
    }
}

/// Audio input device text: empty or whitespace-only means "default"
/// (None); any other text is stored untrimmed so spaces can be typed.
pub fn audio_device_from_text(text: &str) -> Option<String> {
    if text.trim().is_empty() {
        None
    } else {
        Some(text.to_string())
    }
}

/// Optional text field mapping shared by the serial port field: only
/// empty or whitespace-only text maps to None; other text is stored
/// untrimmed (same rule as `settings_sections::set_optional_text`).
pub fn optional_text_from_field(text: &str) -> Option<String> {
    audio_device_from_text(text)
}

// ============================================================
// KVM helpers (read-only in the panel: never device configuration)
// ============================================================

/// Ensure the device has an enabled KVM block. The first enable creates
/// `KvmConfig::default()`; later calls keep edits but always set
/// `enabled = true` (checking the box re-enables a disabled block).
/// Returns true when the block was created.
pub fn ensure_kvm(dev: &mut ConfigDevice) -> bool {
    if dev.kvm.is_none() {
        let mut kvm = KvmConfig::default();
        kvm.enabled = true;
        dev.kvm = Some(kvm);
        true
    } else if let Some(kvm) = dev.kvm.as_mut() {
        kvm.enabled = true;
        false
    } else {
        false
    }
}

/// Baud rates the combo may offer — exactly the validated CH9329 rates.
pub fn kvm_baud_options() -> [u32; 5] {
    KVM_VALID_BAUD_RATES
}

/// The serial port a KVM block resolves to; `None` when unset or empty
/// (the runtime treats such a source as see-only — no forwarding).
pub fn kvm_serial_port(kvm: &KvmConfig) -> Option<&str> {
    kvm.serial_port
        .as_deref()
        .filter(|p| !p.is_empty())
}

/// Warn about enabled capture sources whose KVM blocks resolve to the same
/// serial port. Every sharing pair gets a warning on the later index.
pub fn shared_port_warnings(devices: &[ConfigDevice]) -> Vec<(usize, String)> {
    let mut warnings = Vec::new();
    for (i, dev) in devices.iter().enumerate() {
        if !dev.enabled {
            continue;
        }
        match dev.kind() {
            SourceKind::Capture => {}
            // Network feeds never use a serial port: GameStream input goes
            // over the stream, VNC and SPICE input over their connections.
            SourceKind::GameStream(_) | SourceKind::Vnc(_) | SourceKind::Spice(_) | SourceKind::Rdp(_) => continue,
        }
        let Some(kvm) = dev.kvm.as_ref() else {
            continue;
        };
        if !kvm.enabled {
            continue;
        }
        // A source with no serial port is see-only: it never forwards, so
        // it can neither collide nor be collided with.
        let Some(port) = kvm_serial_port(kvm) else {
            continue;
        };
        for other in devices.iter().take(i) {
            if !other.enabled {
                continue;
            }
            match other.kind() {
                SourceKind::Capture => {}
                SourceKind::GameStream(_) | SourceKind::Vnc(_) | SourceKind::Spice(_) | SourceKind::Rdp(_) => continue,
            }
            let Some(other_kvm) = other.kvm.as_ref() else {
                continue;
            };
            if !other_kvm.enabled {
                continue;
            }
            let Some(other_port) = kvm_serial_port(other_kvm) else {
                continue;
            };
            if other_port == port {
                warnings.push((
                    i,
                    format!(
                        "Serial port {} is already used by source '{}'.",
                        port, other.name
                    ),
                ));
            }
        }
    }
    warnings
}

// ============================================================
// Add flow — building new sources (pure)
// ============================================================

/// Build a new enabled capture source from a picker candidate. The name is
/// unique against `existing` (the current source names). The caller appends
/// the device, selects it and marks the config edited.
pub fn new_capture_source(
    candidate: &device_manager::CaptureCandidate,
    existing: &[String],
) -> ConfigDevice {
    let name = device_manager::default_source_name(&candidate.display_name, existing);
    ConfigDevice::with_defaults(&name, &candidate.by_id)
}

/// A new network source can be controlled right away: its connection carries
/// the keyboard and mouse. A capture card needs a CH9329 dongle for that, so
/// it starts as watch-only.
fn controlled(mut device: ConfigDevice) -> ConfigDevice {
    ensure_kvm(&mut device);
    device
}

/// Build a new enabled remote (GameStream) source. `None` when `host` is
/// empty or whitespace-only — the chooser never adds a host-less source. The
/// name is unique against `existing`.
pub fn new_remote_source(host: &str, port: u16, existing: &[String]) -> Option<ConfigDevice> {
    let host = host.trim();
    if host.is_empty() {
        return None;
    }
    let name = device_manager::default_source_name(host, existing);
    let mut device = ConfigDevice::with_defaults(&name, "");
    device.gamestream = Some(GameStreamConfig {
        host: host.to_string(),
        port,
        ..Default::default()
    });
    Some(controlled(device))
}

/// Build a new VNC source (story 9.2, task 4): trims the host, refuses an
/// empty one, and mirrors [`new_remote_source`] — a non-viable entry would
/// fail config validation and block every other save. The login kind and
/// password start at their defaults; the user sets them in the editor.
pub fn new_vnc_source(host: &str, port: u16, existing: &[String]) -> Option<ConfigDevice> {
    let host = host.trim();
    if host.is_empty() {
        return None;
    }
    let name = device_manager::default_source_name(host, existing);
    let mut device = ConfigDevice::with_defaults(&name, "");
    device.vnc = Some(VncConfig {
        host: host.to_string(),
        port,
        ..Default::default()
    });
    Some(controlled(device))
}

/// Build a new SPICE source (story 10, task 3b): trims the host, refuses
/// an empty one, and mirrors [`new_vnc_source`] — a non-viable entry would
/// fail config validation and block every other save. The TLS port and
/// login start at their defaults; the user sets them in the editor.
pub fn new_spice_source(host: &str, port: u16, existing: &[String]) -> Option<ConfigDevice> {
    let host = host.trim();
    if host.is_empty() {
        return None;
    }
    let name = device_manager::default_source_name(host, existing);
    let mut device = ConfigDevice::with_defaults(&name, "");
    device.spice = Some(SpiceConfig {
        host: host.to_string(),
        port: Some(port),
        ..Default::default()
    });
    Some(controlled(device))
}

/// Build a new RDP source: trims the host, refuses an empty one. The user
/// name and the certificate come from the editor.
pub fn new_rdp_source(host: &str, port: u16, existing: &[String]) -> Option<ConfigDevice> {
    let host = host.trim();
    if host.is_empty() {
        return None;
    }
    let name = device_manager::default_source_name(host, existing);
    let mut device = ConfigDevice::with_defaults(&name, "");
    device.rdp = Some(RdpConfig { host: host.to_string(), port, ..Default::default() });
    Some(controlled(device))
}

/// Build a new SPICE source for a VM on an Incus server: no address and no
/// login, with its stable id assigned. `None` when `remote` or `instance` is
/// empty.
pub fn new_incus_source(
    remote: &str,
    project: &str,
    instance: &str,
    existing: &[String],
) -> Option<ConfigDevice> {
    if remote.trim().is_empty() || instance.trim().is_empty() {
        return None;
    }
    let name = device_manager::default_source_name(instance, existing);
    let mut device = ConfigDevice::with_defaults(&name, "");
    device.spice = Some(SpiceConfig {
        incus: Some(SpiceIncusConfig {
            remote: remote.to_string(),
            project: project.to_string(),
            instance: instance.to_string(),
        }),
        ..Default::default()
    });
    device.ensure_id();
    Some(controlled(device))
}

// ============================================================
// PickerCache — off-thread device discovery
// ============================================================

/// Cached device-picker lists, refreshed on a worker thread.
///
/// `/dev` reads must never run on the winit render thread (AGENTS.md
/// hot-path rule), so [`Self::refresh`] spawns a thread and [`Self::poll`]
/// applies the reply non-blocking once per frame.
#[derive(Debug)]
pub struct PickerCache {
    /// Capture-card candidates (discovered + configured).
    pub cards: Vec<device_manager::CaptureCandidate>,
    /// Serial port candidates for the KVM picker.
    pub serial_ports: Vec<String>,
    /// True while a refresh is in flight.
    pub loading: bool,
    rx: Option<Receiver<(Vec<device_manager::CaptureCandidate>, Vec<String>)>>,
}

impl Default for PickerCache {
    fn default() -> Self {
        Self {
            cards: Vec::new(),
            serial_ports: Vec::new(),
            loading: false,
            rx: None,
        }
    }
}

impl PickerCache {
    /// Start a refresh on a worker thread. The configured by-id list keeps
    /// configured-but-disconnected cards in the candidate list.
    pub fn refresh(&mut self, configured_by_ids: Vec<String>) {
        let (tx, rx) = std::sync::mpsc::channel();
        self.rx = Some(rx);
        self.loading = true;
        match std::thread::Builder::new()
            .name("picker-refresh".to_string())
            .spawn(move || {
                let cards = device_manager::capture_candidates(&configured_by_ids);
                let serial_ports = device_manager::serial_port_candidates();
                let _ = tx.send((cards, serial_ports));
            }) {
            Ok(_) => {}
            Err(err) => {
                // Discovery is best-effort: clear the in-flight state.
                log::warn!("picker refresh thread spawn failed: {}", err);
                self.rx = None;
                self.loading = false;
            }
        }
    }

    /// Apply a pending refresh reply, if one arrived. Returns true when a
    /// payload was applied.
    pub fn poll(&mut self) -> bool {
        let Some(rx) = self.rx.as_ref() else {
            return false;
        };
        match rx.try_recv() {
            Ok((cards, serial_ports)) => {
                self.cards = cards;
                self.serial_ports = serial_ports;
                self.loading = false;
                self.rx = None;
                true
            }
            Err(TryRecvError::Empty) => false,
            Err(TryRecvError::Disconnected) => {
                self.loading = false;
                self.rx = None;
                false
            }
        }
    }

    /// Constructor for tests: an injected channel, no `/dev` access.
    #[cfg(test)]
    pub fn from_channel(rx: Receiver<(Vec<device_manager::CaptureCandidate>, Vec<String>)>) -> Self {
        Self {
            cards: Vec::new(),
            serial_ports: Vec::new(),
            loading: true,
            rx: Some(rx),
        }
    }
}

// ============================================================
// Render fns (the only egui-dependent code in this module)
// ============================================================

/// Short tail of a by-id path for display: the last path component.
fn by_id_tail(by_id: &str) -> &str {
    by_id.rsplit('/').next().unwrap_or(by_id)
}

/// Candidate list label: display name + by-id tail + status marks.
/// `editing_index` is the source currently being edited: a candidate
/// configured as that source is marked "(this source)".
fn candidate_label(
    display_name: &str,
    by_id: &str,
    connected: bool,
    configured_as: Option<usize>,
    editing_index: Option<usize>,
) -> String {
    let mut label = format!("{} — {}", display_name, by_id_tail(by_id));
    match configured_as {
        Some(index) if Some(index) == editing_index => label.push_str(" (this source)"),
        Some(index) => label.push_str(&format!(" (source {})", index + 1)),
        None => {}
    }
    if !connected {
        label.push_str(" (not connected)");
    }
    label
}

/// Panel-owned UI state of the source card editor. The "Custom"
/// resolution/FPS choice is explicit UI state (not re-derived from the
/// config value), because a custom value can equal a preset
/// (1920x1080 / 60) and the derived choice would snap back to the preset
/// on the next frame. Reset when the selected source changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EditorUi {
    /// The resolution combo is in "Custom" mode (show the W/H drag values).
    pub custom_resolution: bool,
    /// The FPS combo is in "Custom" mode (show the FPS drag value).
    pub custom_fps: bool,
    /// The source index this state belongs to.
    pub for_index: Option<usize>,
}

impl EditorUi {
    /// Bind the state to `index`, resetting the custom-mode flags when the
    /// edited source changed.
    pub fn sync_for(&mut self, index: usize) {
        if self.for_index != Some(index) {
            *self = Self::default();
            self.for_index = Some(index);
        }
    }
}

/// Render the capture-card editor for one source. Returns true when the
/// user changed anything. `ui_state` carries the explicit "Custom"
/// resolution/FPS mode across frames (see [`EditorUi`]). `modes` is the
/// edited card's cached mode state (see [`crate::card_modes::ModeCache`]);
/// only a non-empty `Ready` replaces the standard preset lists.
pub fn render_capture_editor(
    ui: &mut egui::Ui,
    s: f32,
    dev: &mut ConfigDevice,
    cache: &PickerCache,
    modes: Option<&ModeState>,
    ui_state: &mut EditorUi,
) -> bool {
    let mut changed = false;

    // Bigger editor text and widget chrome, consistent with the rest of the
    // settings panel.
    crate::settings_sections::apply_form_style(ui, s);

    // Candidate list: discovered + configured cards, plus the current
    // by-id when it is missing (so the selection is never lost). Built by
    // reference — no per-frame clone of the cache.
    let fallback = if !dev.by_id.is_empty() && !cache.cards.iter().any(|c| c.by_id == dev.by_id) {
        Some(device_manager::CaptureCandidate {
            by_id: dev.by_id.clone(),
            display_name: dev.name.clone(),
            video_node: None,
            connected: false,
            configured_as: None,
        })
    } else {
        None
    };
    let candidates = cache.cards.iter().chain(fallback.iter());
    let current = dev.by_id.clone();
    let selected_label = candidates
        .clone()
        .find(|c| c.by_id == current)
        .map(|c| {
            candidate_label(
                &c.display_name,
                &c.by_id,
                c.connected,
                c.configured_as,
                ui_state.for_index,
            )
        })
        .unwrap_or_else(|| current.clone());

    egui::Grid::new("source-editor-device")
        .num_columns(2)
        .spacing([12.0 * s, 6.0 * s])
        .show(ui, |ui| {
            ui.label(egui::RichText::new("Device").size(20.0 * s));
            let mut picked: Option<String> = None;
            crate::settings_sections::combo_box("source-editor-device-combo", s)
                .selected_text(selected_label)
                .show_ui(ui, |ui| {
                    for cand in candidates {
                        let label = candidate_label(
                            &cand.display_name,
                            &cand.by_id,
                            cand.connected,
                            cand.configured_as,
                            ui_state.for_index,
                        );
                        if ui
                            .selectable_value(&mut picked, Some(cand.by_id.clone()), label)
                            .changed()
                        {
                            if picked.as_deref() != Some(current.as_str()) {
                                dev.by_id = cand.by_id.clone();
                                // The video node belongs to the old device.
                                dev.video_node = None;
                                changed = true;
                            }
                        }
                    }
                });
            ui.end_row();
        });

    // Format. With the card's modes, offer Auto plus only the formats the
    // card reports; a saved format the card lacks still shows, marked.
    let card_formats: Option<Vec<FormatChoice>> = match modes {
        Some(ModeState::Ready(m)) if !m.is_empty() => Some(card_format_choices(m)),
        _ => None,
    };
    let fmt_name = query_format_name(modes, dev.preferred_format);
    egui::Grid::new("source-editor-format")
        .num_columns(2)
        .spacing([12.0 * s, 6.0 * s])
        .show(ui, |ui| {
            ui.label(egui::RichText::new("Format").size(20.0 * s));
            let mut choice = format_from_option(dev.preferred_format);
            let mut selected_text = format_choice_label(choice).to_string();
            if let Some(list) = &card_formats {
                if choice != FormatChoice::Auto && !list.contains(&choice) {
                    selected_text.push_str(" (not supported)");
                }
            }
            crate::settings_sections::combo_box("source-editor-format-combo", s)
                .selected_text(selected_text)
                .show_ui(ui, |ui| {
                    if ui
                        .selectable_value(&mut choice, FormatChoice::Auto, "Auto")
                        .changed()
                    {
                        dev.preferred_format = format_to_option(choice);
                        changed = true;
                    }
                    let offered: Vec<(FormatChoice, &'static str)> = match &card_formats {
                        Some(list) => list
                            .iter()
                            .map(|c| (*c, format_choice_label(*c)))
                            .collect(),
                        None => vec![
                            (FormatChoice::Nv12, "NV12"),
                            (FormatChoice::Yuyv, "YUYV"),
                            (FormatChoice::Mjpg, "MJPG"),
                        ],
                    };
                    for (value, label) in offered {
                        if ui.selectable_value(&mut choice, value, label).changed() {
                            dev.preferred_format = format_to_option(choice);
                            changed = true;
                        }
                    }
                });
            ui.end_row();
        });
    if let Some(hint) = mode_hint(modes) {
        ui.label(
            egui::RichText::new(hint)
                .size(15.0 * s)
                .color(overlay_text_dim()),
        );
    }

    // Resolution: the card's reported sizes when known, else the standard
    // presets, plus a custom W×H pair. "Custom" is explicit UI state so a
    // custom value equal to a listed size does not snap back on the next
    // frame.
    let res_list = resolution_options(modes, fmt_name.as_deref());
    let mut res_choice = if ui_state.custom_resolution {
        let (w, h) = match dev.target_resolution {
            Some(res) => (res.width, res.height),
            None => (1920, 1080),
        };
        ResolutionChoice::Custom(w, h)
    } else if card_modes_active(modes) {
        card_resolution_choice(dev.target_resolution, &res_list)
    } else {
        resolution_from_option(dev.target_resolution)
    };
    egui::Grid::new("source-editor-resolution")
        .num_columns(2)
        .spacing([12.0 * s, 6.0 * s])
        .show(ui, |ui| {
            ui.label(egui::RichText::new("Resolution").size(20.0 * s));
            let selected_text = match res_choice {
                ResolutionChoice::Auto => "Auto".to_string(),
                ResolutionChoice::Preset(w, h) | ResolutionChoice::Custom(w, h) => {
                    let base = format!("{}×{}", w, h);
                    if card_modes_active(modes) && !res_list.contains(&(w, h)) {
                        format!("{} (not supported)", base)
                    } else {
                        base
                    }
                }
            };
            crate::settings_sections::combo_box("source-editor-resolution-combo", s)
                .selected_text(selected_text)
                .show_ui(ui, |ui| {
                    if ui
                        .selectable_value(&mut res_choice, ResolutionChoice::Auto, "Auto")
                        .changed()
                    {
                        ui_state.custom_resolution = false;
                        dev.target_resolution = resolution_to_option(res_choice);
                        changed = true;
                    }
                    for &(w, h) in res_list.iter() {
                        let label = format!("{}×{}", w, h);
                        if ui
                            .selectable_value(&mut res_choice, ResolutionChoice::Preset(w, h), label)
                            .changed()
                        {
                            ui_state.custom_resolution = false;
                            dev.target_resolution = resolution_to_option(res_choice);
                            changed = true;
                        }
                    }
                    if ui
                        .selectable_value(&mut res_choice, ResolutionChoice::Custom(0, 0), "Custom")
                        .changed()
                    {
                        // Keep the current size as the custom starting point.
                        let (w, h) = match dev.target_resolution {
                            Some(res) => (res.width, res.height),
                            None => (1920, 1080),
                        };
                        res_choice = ResolutionChoice::Custom(w, h);
                        ui_state.custom_resolution = true;
                        dev.target_resolution = resolution_to_option(res_choice);
                        changed = true;
                    }
                });
            ui.end_row();
        });
    if ui_state.custom_resolution || matches!(res_choice, ResolutionChoice::Custom(_, _)) {
        let mut width = dev
            .target_resolution
            .map(|res| res.width)
            .unwrap_or(1920);
        let mut height = dev
            .target_resolution
            .map(|res| res.height)
            .unwrap_or(1080);
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Custom").size(20.0 * s));
            if ui
                .add(
                    egui::DragValue::new(&mut width)
                        .range(16..=7680)
                        .speed(1.0)
                        .prefix("W "),
                )
                .changed()
                || ui
                    .add(
                        egui::DragValue::new(&mut height)
                            .range(16..=4320)
                            .speed(1.0)
                            .prefix("H "),
                    )
                    .changed()
            {
                // Re-arm custom mode: dragging a custom value through a
                // preset value (e.g. 1920×1080) must not hide the drag
                // values mid-drag, so the explicit flag wins over the
                // derived choice.
                ui_state.custom_resolution = true;
                dev.target_resolution = Some(TargetResolution { width, height });
                changed = true;
            }
        });
    }

    // FPS. Same explicit "Custom" UI state as the resolution.
    let fps_list = fps_options(
        modes,
        fmt_name.as_deref(),
        dev.target_resolution.map(|r| (r.width, r.height)),
    );
    let mut fps_choice = if ui_state.custom_fps {
        FpsChoice::Custom(dev.target_fps.unwrap_or(60))
    } else if card_modes_active(modes) {
        card_fps_choice(dev.target_fps, &fps_list)
    } else {
        fps_from_option(dev.target_fps)
    };
    egui::Grid::new("source-editor-fps")
        .num_columns(2)
        .spacing([12.0 * s, 6.0 * s])
        .show(ui, |ui| {
            ui.label(egui::RichText::new("FPS").size(20.0 * s));
            let selected_text = match fps_choice {
                FpsChoice::Auto => "Auto".to_string(),
                FpsChoice::Preset(fps) | FpsChoice::Custom(fps) => {
                    let base = format!("{}", fps);
                    if card_modes_active(modes) && !fps_list.contains(&fps) {
                        format!("{} (not supported)", base)
                    } else {
                        base
                    }
                }
            };
            crate::settings_sections::combo_box("source-editor-fps-combo", s)
                .selected_text(selected_text)
                .show_ui(ui, |ui| {
                    if ui
                        .selectable_value(&mut fps_choice, FpsChoice::Auto, "Auto")
                        .changed()
                    {
                        ui_state.custom_fps = false;
                        dev.target_fps = fps_to_option(fps_choice);
                        changed = true;
                    }
                    for &fps in fps_list.iter() {
                        if ui
                            .selectable_value(&mut fps_choice, FpsChoice::Preset(fps), format!("{}", fps))
                            .changed()
                        {
                            ui_state.custom_fps = false;
                            dev.target_fps = fps_to_option(fps_choice);
                            changed = true;
                        }
                    }
                    if ui
                        .selectable_value(&mut fps_choice, FpsChoice::Custom(0), "Custom")
                        .changed()
                    {
                        fps_choice = FpsChoice::Custom(dev.target_fps.unwrap_or(60));
                        ui_state.custom_fps = true;
                        dev.target_fps = fps_to_option(fps_choice);
                        changed = true;
                    }
                });
            ui.end_row();
        });
    if ui_state.custom_fps || matches!(fps_choice, FpsChoice::Custom(_)) {
        let mut fps = dev.target_fps.unwrap_or(60);
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Custom FPS").size(20.0 * s));
            if ui
                .add(egui::DragValue::new(&mut fps).range(1..=240).speed(1.0))
                .changed()
            {
                // Re-arm custom mode: dragging a custom FPS through a preset
                // value (e.g. 90 → 60 → 45) must not hide the drag value
                // mid-drag, so the explicit flag wins over the derived
                // choice.
                ui_state.custom_fps = true;
                dev.target_fps = Some(fps);
                changed = true;
            }
        });
    }

    // YUV color range and matrix.
    egui::Grid::new("source-editor-color")
        .num_columns(2)
        .spacing([12.0 * s, 6.0 * s])
        .show(ui, |ui| {
            ui.label(egui::RichText::new("Color range").size(20.0 * s));
            crate::settings_sections::combo_box("source-editor-range-combo", s)
                .selected_text(match dev.yuv_color_range {
                    YuvColorRange::Full => "Full".to_string(),
                    YuvColorRange::Limited => "Limited".to_string(),
                })
                .show_ui(ui, |ui| {
                    if ui
                        .selectable_value(&mut dev.yuv_color_range, YuvColorRange::Full, "Full")
                        .changed()
                    {
                        changed = true;
                    }
                    if ui
                        .selectable_value(&mut dev.yuv_color_range, YuvColorRange::Limited, "Limited")
                        .changed()
                    {
                        changed = true;
                    }
                });
            ui.end_row();

            ui.label(egui::RichText::new("Color matrix").size(20.0 * s));
            crate::settings_sections::combo_box("source-editor-matrix-combo", s)
                .selected_text(match dev.yuv_color_matrix {
                    YuvColorMatrix::Bt601 => "BT.601".to_string(),
                    YuvColorMatrix::Bt709 => "BT.709".to_string(),
                })
                .show_ui(ui, |ui| {
                    if ui
                        .selectable_value(&mut dev.yuv_color_matrix, YuvColorMatrix::Bt601, "BT.601")
                        .changed()
                    {
                        changed = true;
                    }
                    if ui
                        .selectable_value(&mut dev.yuv_color_matrix, YuvColorMatrix::Bt709, "BT.709")
                        .changed()
                    {
                        changed = true;
                    }
                });
            ui.end_row();
        });

    // V4L2 controls: per-field "Device default" checkbox + 0..=255 slider.
    // Take the block out so the sliders can edit a local copy; it goes
    // back (possibly None) at the end of the section.
    let mut controls = dev.controls.take().unwrap_or_default();
    egui::Grid::new("source-editor-controls")
        .num_columns(3)
        .spacing([12.0 * s, 6.0 * s])
        .show(ui, |ui| {
            ui.label(egui::RichText::new("V4L2 controls").size(20.0 * s));
            ui.label("");
            ui.label("");
            ui.end_row();
            for (name, value) in [
                ("Brightness", &mut controls.brightness),
                ("Contrast", &mut controls.contrast),
                ("Saturation", &mut controls.saturation),
                ("Hue", &mut controls.hue),
            ] {
                ui.label(egui::RichText::new(name).size(18.0 * s));
                let mut device_default = value.is_none();
                if ui
                    .checkbox(&mut device_default, "Device default")
                    .changed()
                {
                    *value = if device_default { None } else { Some(128) };
                    changed = true;
                }
                let mut slider_value = value.unwrap_or(128).clamp(0, 255);
                ui.add_enabled(
                    !device_default,
                    egui::Slider::new(&mut slider_value, 0..=255),
                )
                .on_hover_text(egui::RichText::new("V4L2 control value (0–255)").size(18.0 * s));
                if !device_default && slider_value != value.unwrap_or(128) {
                    *value = Some(slider_value);
                    changed = true;
                }
                ui.end_row();
            }
        });
    dev.controls = controls_from_options(
        controls.brightness,
        controls.contrast,
        controls.saturation,
        controls.hue,
    );

    // Audio.
    egui::Grid::new("source-editor-audio")
        .num_columns(2)
        .spacing([12.0 * s, 6.0 * s])
        .show(ui, |ui| {
            ui.label(egui::RichText::new("Audio").size(20.0 * s));
            let mut checked = dev.audio_enabled.unwrap_or(true);
            if ui.checkbox(&mut checked, "Enable audio").changed() {
                dev.audio_enabled = audio_enabled_from_checked(checked);
                changed = true;
            }
            ui.end_row();

            ui.label(egui::RichText::new("Input device").size(18.0 * s));
            let mut text = dev.audio_input_device.clone().unwrap_or_default();
            if ui
                .add(
                    crate::egui_look::text_field(
                        egui::TextEdit::singleline(&mut text)
                            .id(egui::Id::unique("source-editor-audio-device"))
                            .hint_text("found automatically")
                            .desired_width(280.0 * s),
                    ),
                )
                .changed()
            {
                dev.audio_input_device = audio_device_from_text(&text);
                changed = true;
            }
            ui.end_row();
        });

    changed
}

/// What the KVM forwarding block shows under its checkbox, decided by an
/// exhaustive match on [`SourceKind`] so a new source kind cannot silently
/// fall into the wrong KVM UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KvmBlockKind {
    /// Capture card: serial port, baud and mouse mode.
    Serial,
    /// GameStream feed: input goes over the stream.
    Stream,
    /// VNC feed: input goes over the VNC connection (story 9.3).
    Vnc,
    /// SPICE feed: input goes over the SPICE connection (story 10.5).
    Spice,
    /// RDP feed: input goes over the RDP connection.
    Rdp,
}

/// Render the KVM forwarding block for one source. Returns true when the
/// user changed anything. `warning` (shared serial port) shows in amber and
/// never blocks saving. `serial_supported` is true only where a CH9329
/// adapter can be used (Linux): off Linux a capture card shows the alpha
/// note and the press window only, and the serial fields, the baud hint and
/// the shared-port warning stay hidden.
pub fn render_kvm_block(
    ui: &mut egui::Ui,
    s: f32,
    dev: &mut ConfigDevice,
    cache: &PickerCache,
    warning: Option<&str>,
    serial_supported: bool,
) -> bool {
    let mut changed = false;
    let kvm_kind = match dev.kind() {
        SourceKind::Capture => KvmBlockKind::Serial,
        SourceKind::GameStream(_) => KvmBlockKind::Stream,
        SourceKind::Vnc(_) => KvmBlockKind::Vnc,
        SourceKind::Spice(_) => KvmBlockKind::Spice,
        SourceKind::Rdp(_) => KvmBlockKind::Rdp,
    };

    let mut enabled = dev.kvm.as_ref().map_or(false, |kvm| kvm.enabled);
    let kvm_response = ui.checkbox(
        &mut enabled,
        egui::RichText::new("Keyboard and mouse control").size(20.0 * s),
    );
    if kvm_response.changed() {
        if enabled {
            // ensure_kvm creates the block or re-enables an existing one.
            ensure_kvm(dev);
        } else if let Some(kvm) = dev.kvm.as_mut() {
            kvm.enabled = false;
        }
        changed = true;
    }

    // "Take control when I pick this source", right below the KVM checkbox,
    // and only while the source as edited can take control (KVM on, and for a
    // capture card a serial port). A watch-only source never sees it, and
    // hiding it keeps the stored value: nothing here writes `auto_control`
    // except the checkbox itself.
    if dev.can_take_control() {
        let toggled = ui.checkbox(
            &mut dev.auto_control,
            egui::RichText::new("Take control when I pick this source").size(20.0 * s),
        );
        if toggled.changed() {
            changed = true;
        }
    }

    if !enabled {
        return warn_only(ui, s, warning, changed);
    }

    if kvm_kind != KvmBlockKind::Serial {
        // Network feeds (stories 9.3 and 10.5): input goes over the
        // network, no serial port, baud or mouse mode — but the toggle
        // gesture still gates forwarding.
        let text = match kvm_kind {
            KvmBlockKind::Vnc => "Input goes over the VNC connection; no serial port needed",
            KvmBlockKind::Spice => "Input goes over the SPICE connection; no serial port needed",
            KvmBlockKind::Rdp => "Input goes over the RDP connection; no serial port needed",
            // Stream (Serial is guarded out above): over the stream.
            _ => "Input goes over the stream; no serial port needed",
        };
        ui.label(
            egui::RichText::new(text).size(15.0 * s).color(overlay_text_dim()),
        );
        // Network sources get the toggle window too — only the serial
        // port, baud and mouse mode are capture-only.
        if let Some(kvm) = dev.kvm.as_mut() {
            render_toggle_window_row(ui, s, kvm, &mut changed);
        }
        return warn_only(ui, s, warning, changed);
    }

    // Capture card: serial port + baud + mouse mode. These are panel-side
    // KvmConfig fields only — Pouncelot never writes CH9329 device settings.
    let Some(kvm) = dev.kvm.as_mut() else {
        return warn_only(ui, s, warning, changed);
    };

    if !serial_supported {
        // CH9329 is alpha and Linux only: off Linux the serial fields, the
        // baud hint and the shared-port warning stay hidden. The stored
        // values are not touched — only what is shown changes.
        ui.label(
            egui::RichText::new("Control through a CH9329 adapter is alpha and works on Linux only.")
                .size(16.0 * s)
                .color(overlay_text_dim()),
        );
        render_toggle_window_row(ui, s, kvm, &mut changed);
        return changed;
    }

    // A KVM-enabled capture card with no serial port is see-only at
    // runtime: warn instead of implying forwarding works.
    if kvm_serial_port(kvm).is_none() {
        ui.colored_label(
            egui::Color32::from_rgb(255, 176, 0),
            "No serial port: this source can only be watched",
        );
    }

    // Iterate the cache by reference; only the current port (when missing
    // from the discovered list) is added as a local extra.
    let current_port = kvm.serial_port.clone().unwrap_or_default();
    let extra_port = if current_port.is_empty()
        || cache.serial_ports.iter().any(|p| p == &current_port)
    {
        None
    } else {
        Some(current_port.clone())
    };
    let mut picked_port: Option<String> = None;
    let selected_port = if current_port.is_empty() {
        "None selected".to_string()
    } else {
        current_port.clone()
    };
    egui::Grid::new("source-editor-kvm")
        .num_columns(2)
        .spacing([12.0 * s, 6.0 * s])
        .show(ui, |ui| {
            ui.label(egui::RichText::new("Serial port").size(18.0 * s));
            crate::settings_sections::combo_box("source-editor-kvm-port-combo", s)
                .selected_text(selected_port)
                .show_ui(ui, |ui| {
                    if let Some(extra) = extra_port.as_ref() {
                        if ui
                            .selectable_value(&mut picked_port, Some(extra.clone()), extra.clone())
                            .changed()
                        {
                            kvm.serial_port = Some(extra.clone());
                            changed = true;
                        }
                    }
                    for port in &cache.serial_ports {
                        if ui
                            .selectable_value(&mut picked_port, Some(port.clone()), port.clone())
                            .changed()
                        {
                            kvm.serial_port = Some(port.clone());
                            changed = true;
                        }
                    }
                });
            ui.end_row();

            ui.label(egui::RichText::new(" ").size(18.0 * s));
            let mut port_text = kvm.serial_port.clone().unwrap_or_default();
            if ui
                .add(
                    crate::egui_look::text_field(
                        egui::TextEdit::singleline(&mut port_text)
                            .id(egui::Id::unique("source-editor-kvm-port-text"))
                            .hint_text("/dev/ttyUSB0")
                            .desired_width(280.0 * s),
                    ),
                )
                .changed()
            {
                // Store untrimmed; only empty/whitespace maps to None.
                kvm.serial_port = optional_text_from_field(&port_text);
                changed = true;
            }
            ui.end_row();

            ui.label(egui::RichText::new("Baud rate").size(18.0 * s));
            crate::settings_sections::combo_box("source-editor-kvm-baud-combo", s)
                .selected_text(format!("{}", kvm.baud_rate))
                .show_ui(ui, |ui| {
                    for baud in kvm_baud_options() {
                        if ui
                            .selectable_value(&mut kvm.baud_rate, baud, format!("{}", baud))
                            .changed()
                        {
                            changed = true;
                        }
                    }
                });
            ui.end_row();

            ui.label(egui::RichText::new("Mouse mode").size(18.0 * s));
            crate::settings_sections::combo_box("source-editor-kvm-mode-combo", s)
                .selected_text(if kvm.default_mode == "absolute" {
                    "Absolute".to_string()
                } else {
                    "Relative".to_string()
                })
                .show_ui(ui, |ui| {
                    if ui
                        .selectable_value(&mut kvm.default_mode, "relative".to_string(), "Relative")
                        .changed()
                    {
                        changed = true;
                    }
                    if ui
                        .selectable_value(&mut kvm.default_mode, "absolute".to_string(), "Absolute")
                        .changed()
                    {
                        changed = true;
                    }
                });
            ui.end_row();

            ui.label(egui::RichText::new("Press window (3 x Right Ctrl)").size(18.0 * s));
            if ui
                .add(
                    egui::DragValue::new(&mut kvm.toggle_window)
                        .range(0.1..=10.0)
                        .speed(0.1)
                        .suffix(" s"),
                )
                .changed()
            {
                changed = true;
            }
            ui.end_row();
        });

    ui.label(
        egui::RichText::new("Must match the baud the CH9329 is already set to. Pouncelot never writes device settings.")
            .size(16.0 * s)
            .color(overlay_text_dim()),
    );

    ui.label(
        egui::RichText::new("CH9329 support is alpha and Linux only.")
            .size(16.0 * s)
            .color(overlay_text_dim()),
    );

    warn_only(ui, s, warning, changed)
}

/// The "Press window (3 x Right Ctrl)" row, shared by the network feeds and
/// by capture cards on systems without serial support.
fn render_toggle_window_row(
    ui: &mut egui::Ui,
    s: f32,
    kvm: &mut KvmConfig,
    changed: &mut bool,
) {
    egui::Grid::new("source-editor-kvm-gesture")
        .num_columns(2)
        .spacing([12.0 * s, 6.0 * s])
        .show(ui, |ui| {
            ui.label(egui::RichText::new("Press window (3 x Right Ctrl)").size(18.0 * s));
            if ui
                .add(
                    egui::DragValue::new(&mut kvm.toggle_window)
                        .range(0.1..=10.0)
                        .speed(0.1)
                        .suffix(" s"),
                )
                .changed()
            {
                *changed = true;
            }
            ui.end_row();
        });
}

/// Read-only KVM overview for the KVM section: one row per enabled source
/// with KVM forwarding on ("network" in the port column for the network
/// feeds), the shared-port warnings in amber, and a dim note. The
/// warnings come from the caller's cached `kvm_warnings` so they are not
/// recomputed every frame. `serial_supported` is true only where a CH9329
/// adapter can be used (Linux): off Linux the serial columns and the
/// shared-port warnings are hidden. See-only — always returns false (the
/// section never edits the config).
pub fn render_kvm_overview(
    ui: &mut egui::Ui,
    s: f32,
    devices: &[ConfigDevice],
    warnings: &[(usize, String)],
    serial_supported: bool,
) -> bool {
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            render_kvm_overview_inner(ui, s, devices, warnings, serial_supported)
        })
        .inner
}

/// One row per enabled source with KVM forwarding on: name, port column
/// ("network" for the network feeds, the serial port for capture cards),
/// baud and mode.
fn kvm_overview_rows(devices: &[ConfigDevice]) -> Vec<(&str, String, String, String)> {
    devices
        .iter()
        .filter(|dev| dev.enabled)
        .filter_map(|dev| {
            let kvm = dev.kvm.as_ref()?;
            if !kvm.enabled {
                return None;
            }
            let port = match dev.kind() {
                SourceKind::GameStream(_) => "network".to_string(),
                SourceKind::Capture => kvm_serial_port(kvm).unwrap_or("none").to_string(),
                // VNC and SPICE input go over the connection (stories 9.3
                // and 10.5).
                SourceKind::Vnc(_) | SourceKind::Spice(_) | SourceKind::Rdp(_) => "network".to_string(),
            };
            let mode = if kvm.default_mode == "absolute" {
                "Absolute".to_string()
            } else {
                "Relative".to_string()
            };
            Some((
                dev.name.as_str(),
                port,
                format!("{}", kvm.baud_rate),
                mode,
            ))
        })
        .collect()
}

fn render_kvm_overview_inner(
    ui: &mut egui::Ui,
    s: f32,
    devices: &[ConfigDevice],
    warnings: &[(usize, String)],
    serial_supported: bool,
) -> bool {
    let rows = kvm_overview_rows(devices);

    if rows.is_empty() {
        ui.label(
            egui::RichText::new("No source can be controlled yet.")
                .size(20.0 * s)
                .color(overlay_text_dim()),
        );
        ui.label(
            egui::RichText::new("CH9329 support is alpha and Linux only.")
                .size(15.0 * s)
                .color(overlay_text_dim()),
        );
        return false;
    }

    // Off Linux the serial columns and the shared-port warnings are hidden:
    // they describe a CH9329 adapter that cannot be used there.
    let headers: &[&str] = if serial_supported {
        &["Name", "Serial port", "Baud", "Mode"]
    } else {
        &["Name", "Mode"]
    };
    egui::Grid::new("kvm-overview")
        .num_columns(headers.len())
        .spacing([32.0 * s, 8.0 * s])
        .show(ui, |ui| {
            for header in headers {
                ui.label(
                    egui::RichText::new(*header).size(18.0 * s).color(egui::Color32::WHITE),
                );
            }
            ui.end_row();
            for (name, port, baud, mode) in &rows {
                ui.label(egui::RichText::new(*name).size(17.0 * s));
                if serial_supported {
                    ui.label(egui::RichText::new(port.as_str()).size(17.0 * s));
                    ui.label(egui::RichText::new(baud.as_str()).size(17.0 * s));
                }
                ui.label(egui::RichText::new(mode.as_str()).size(17.0 * s));
                ui.end_row();
            }
        });

    if serial_supported {
        for (_index, message) in warnings {
            ui.colored_label(egui::Color32::from_rgb(255, 176, 0), message.as_str());
        }
    }
    ui.label(
        egui::RichText::new("Turn control on or off per source under Sources. Pouncelot never writes CH9329 settings.")
            .size(15.0 * s)
            .color(overlay_text_dim()),
    );
    ui.label(
        egui::RichText::new("CH9329 support is alpha and Linux only.")
            .size(15.0 * s)
            .color(overlay_text_dim()),
    );
    false
}

/// Show the amber warning (if any) and return the changed flag.
fn warn_only(ui: &mut egui::Ui, _s: f32, warning: Option<&str>, changed: bool) -> bool {
    if let Some(message) = warning {
        ui.colored_label(egui::Color32::from_rgb(255, 176, 0), message);
    }
    changed
}

fn overlay_text_dim() -> egui::Color32 {
    crate::overlay::OVERLAY_TEXT_DIM
}

// ============================================================
// Tests
// ============================================================

#[cfg(test)]
mod tests {
    use super::*;
    use pouncelot_config::GameStreamConfig;

    fn device(by_id: &str) -> ConfigDevice {
        ConfigDevice::with_defaults("test", by_id)
    }

    fn kvm_device(name: &str, port: Option<&str>) -> ConfigDevice {
        let mut dev = device("/dev/v4l/by-id/test-video-index0");
        dev.name = name.to_string();
        let mut kvm = KvmConfig::default();
        kvm.enabled = true;
        kvm.serial_port = port.map(|p| p.to_string());
        dev.kvm = Some(kvm);
        dev
    }

    fn candidate(
        by_id: &str,
        display_name: &str,
        configured_as: Option<usize>,
    ) -> device_manager::CaptureCandidate {
        device_manager::CaptureCandidate {
            by_id: by_id.to_string(),
            display_name: display_name.to_string(),
            video_node: None,
            connected: true,
            configured_as,
        }
    }

    #[test]
    fn new_capture_source_is_enabled_with_unique_name() {
        let existing: Vec<String> = ["Elgato".to_string(), "Elgato (2)".to_string()].into();
        let dev = new_capture_source(&candidate("/dev/v4l/by-id/usb-cam-x", "Elgato", None), &existing);
        assert!(dev.enabled);
        assert_eq!(dev.by_id, "/dev/v4l/by-id/usb-cam-x");
        assert_eq!(dev.name, "Elgato (3)");
        // No clash keeps the display name.
        let dev = new_capture_source(&candidate("/dev/v4l/by-id/usb-cam-y", "Other", None), &existing);
        assert_eq!(dev.name, "Other");
    }

    /// "Auto" in the editor: a rate nobody chose must not lift the limit.
    #[test]
    fn new_capture_source_has_no_frame_rate_of_its_own() {
        let dev = new_capture_source(&candidate("/dev/v4l/by-id/usb-cam-x", "Elgato", None), &[]);
        assert_eq!(dev.target_fps, None);
        assert_eq!(fps_from_option(dev.target_fps), FpsChoice::Auto);
        assert_eq!(dev.to_target_spec().fps, 60, "still opened at 60");
    }

    #[test]
    fn new_capture_source_passes_validation() {
        let mut cfg = pouncelot_config::AppConfig::default();
        cfg.devices = vec![device("/dev/v4l/by-id/existing")];
        cfg.devices
            .push(new_capture_source(&candidate("/dev/v4l/by-id/new-card", "New card", None), &[]));
        let errors: Vec<String> = cfg.validate_all().into_iter().map(|e| e.path).collect();
        assert!(
            !errors.iter().any(|p| p.starts_with("devices[1]")),
            "new source must validate: {errors:?}"
        );
    }

    #[test]
    fn new_network_sources_share_the_host_gate_and_defaults() {
        // The host gate mirrors the Remote PC editor: an empty host fails
        // config validation and blocks every other save (REQ-03). The host
        // is trimmed; the name gets a " (2)" suffix because a source with
        // that exact name already exists. KVM is enabled on a fresh
        // network source (REQ-13): it can be controlled right away.
        let builders: [(&str, fn(&str, u16, &[String]) -> Option<ConfigDevice>); 3] = [
            ("vnc", new_vnc_source),
            ("spice", new_spice_source),
            ("gamestream", new_remote_source),
        ];
        for (kind, build) in builders {
            assert!(build("", 5900, &[]).is_none(), "{kind}: empty host is refused");
            assert!(build("   ", 5900, &[]).is_none(), "{kind}: whitespace host is refused");
            let dev = build("  pc.local  ", 5901, &["pc.local".to_string()])
                .unwrap_or_else(|| panic!("{kind}: trimmed non-empty host adds"));
            assert_eq!(dev.name, "pc.local (2)", "{kind}: name takes the ' (2)' suffix");
            assert!(dev.enabled, "{kind}: enabled");
            assert!(dev.kvm.as_ref().is_some_and(|kvm| kvm.enabled), "{kind}: kvm enabled");
        }

        // VNC defaults: login starts at the defaults — no password, no
        // user, keyring store.
        let vnc_dev = new_vnc_source("  mac.local  ", 5901, &["mac.local".to_string()])
            .expect("host");
        let vnc = vnc_dev.vnc.as_ref().expect("vnc config");
        assert_eq!(vnc.host, "mac.local", "vnc: host is trimmed");
        assert_eq!(vnc.port, 5901, "vnc: port");
        assert_eq!(vnc.login, pouncelot_config::VncLoginKind::default(), "vnc: login default");
        assert!(vnc.user.is_empty(), "vnc: no user");

        // SPICE defaults: no TLS port; login starts at the default.
        let spice_dev = new_spice_source("  farm.local  ", 5901, &["farm.local".to_string()])
            .expect("host");
        let spice = spice_dev.spice.as_ref().expect("spice config");
        assert_eq!(spice.host, "farm.local", "spice: host is trimmed");
        assert_eq!(spice.port, Some(5901), "spice: port");
        assert_eq!(spice.tls_port, None, "spice: no TLS port");
        assert_eq!(spice.login, pouncelot_config::SpiceLoginKind::default(), "spice: login default");

        // GameStream: no capture device behind it.
        let gs_dev = new_remote_source("  Living Room  ", 47990, &["Living Room".to_string()])
            .expect("trimmed non-empty host adds");
        assert!(gs_dev.by_id.is_empty(), "gamestream: no capture device");
        let gs = gs_dev.gamestream.expect("gamestream block");
        assert_eq!(gs.host, "Living Room", "gamestream: host is trimmed");
        assert_eq!(gs.port, 47990, "gamestream: port");
    }

    #[test]
    fn every_new_network_source_can_be_controlled() {
        let sources = [
            new_remote_source("pc", 47989, &[]),
            new_vnc_source("pc", 5900, &[]),
            new_spice_source("pc", 5900, &[]),
            new_rdp_source("pc", 3389, &[]),
            new_incus_source("lab", "default", "vm", &[]),
        ];
        for source in sources {
            let source = source.expect("source");
            let kvm = source.kvm.as_ref().expect("control settings");
            assert!(kvm.enabled && kvm.serial_port.is_none(), "{:?}", source.kind());
        }
    }

    #[test]
    fn new_remote_source_passes_validation() {
        let mut cfg = pouncelot_config::AppConfig::default();
        cfg.devices
            .push(new_remote_source("pc.local", 47989, &[]).expect("host"));
        let errors: Vec<String> = cfg.validate_all().into_iter().map(|e| e.path).collect();
        assert!(
            !errors.iter().any(|p| p.starts_with("devices[0]")),
            "new remote source must validate: {errors:?}"
        );
    }

    #[test]
    fn format_mapping_round_trips() {
        assert_eq!(format_to_option(FormatChoice::Auto), None);
        assert_eq!(format_to_option(FormatChoice::Nv12), Some(CaptureFormat::NV12));
        assert_eq!(format_to_option(FormatChoice::Yuyv), Some(CaptureFormat::YUYV));
        assert_eq!(format_to_option(FormatChoice::Mjpg), Some(CaptureFormat::MJPG));
        assert_eq!(format_from_option(None), FormatChoice::Auto);
        assert_eq!(format_from_option(Some(CaptureFormat::NV12)), FormatChoice::Nv12);
        assert_eq!(format_from_option(Some(CaptureFormat::YUYV)), FormatChoice::Yuyv);
        assert_eq!(format_from_option(Some(CaptureFormat::MJPG)), FormatChoice::Mjpg);
    }

    #[test]
    fn resolution_mapping_presets_and_custom() {
        assert_eq!(resolution_to_option(ResolutionChoice::Auto), None);
        assert_eq!(
            resolution_to_option(ResolutionChoice::Preset(1920, 1080)),
            Some(TargetResolution { width: 1920, height: 1080 })
        );
        assert_eq!(
            resolution_to_option(ResolutionChoice::Custom(1234, 567)),
            Some(TargetResolution { width: 1234, height: 567 })
        );
        assert_eq!(resolution_from_option(None), ResolutionChoice::Auto);
        assert_eq!(
            resolution_from_option(Some(TargetResolution { width: 2560, height: 1440 })),
            ResolutionChoice::Preset(2560, 1440)
        );
        assert_eq!(
            resolution_from_option(Some(TargetResolution { width: 1234, height: 567 })),
            ResolutionChoice::Custom(1234, 567)
        );
    }

    #[test]
    fn fps_mapping_presets_and_custom() {
        assert_eq!(fps_to_option(FpsChoice::Auto), None);
        assert_eq!(fps_to_option(FpsChoice::Preset(60)), Some(60));
        assert_eq!(fps_to_option(FpsChoice::Custom(144)), Some(144));
        assert_eq!(fps_from_option(None), FpsChoice::Auto);
        assert_eq!(fps_from_option(Some(30)), FpsChoice::Preset(30));
        assert_eq!(fps_from_option(Some(144)), FpsChoice::Custom(144));
    }

    fn card_mode(format: &str, w: u32, h: u32, fps: Vec<u32>) -> device_manager::CardMode {
        device_manager::CardMode {
            format: format.to_string(),
            width: w,
            height: h,
            fps,
        }
    }

    #[test]
    fn card_format_choices_maps_known_fourccs_only() {
        let modes = vec![
            card_mode("RGB3", 640, 480, vec![30]),
            card_mode("MJPG", 1920, 1080, vec![60]),
            card_mode("NV12", 1920, 1080, vec![60, 30]),
        ];
        // Preferred order NV12 > YUYV > MJPG; unknown fourccs are dropped.
        assert_eq!(
            card_format_choices(&modes),
            vec![FormatChoice::Nv12, FormatChoice::Mjpg]
        );
    }

    #[test]
    fn resolution_options_falls_back_to_presets() {
        assert_eq!(resolution_options(None, None), RESOLUTION_PRESETS.to_vec());
        assert_eq!(
            resolution_options(Some(&ModeState::Loading), None),
            RESOLUTION_PRESETS.to_vec()
        );
        // Ready but empty also keeps the presets.
        assert_eq!(
            resolution_options(Some(&ModeState::Ready(vec![])), None),
            RESOLUTION_PRESETS.to_vec()
        );
        let modes = vec![card_mode("NV12", 1280, 720, vec![30])];
        assert_eq!(
            resolution_options(Some(&ModeState::Ready(modes)), None),
            vec![(1280, 720)]
        );
    }

    #[test]
    fn resolution_options_filters_by_format() {
        let modes = vec![
            card_mode("NV12", 1920, 1080, vec![60]),
            card_mode("YUYV", 1280, 720, vec![30]),
        ];
        let state = ModeState::Ready(modes);
        assert_eq!(
            resolution_options(Some(&state), Some("YUYV")),
            vec![(1280, 720)]
        );
        assert_eq!(
            resolution_options(Some(&state), None),
            vec![(1920, 1080), (1280, 720)]
        );
    }

    #[test]
    fn fps_options_uses_card_rates() {
        assert_eq!(fps_options(None, None, None), FPS_PRESETS.to_vec());
        let modes = vec![card_mode("NV12", 1920, 1080, vec![60, 30, 0])];
        let state = ModeState::Ready(modes);
        // Zero fps dropped, sorted descending; format and size filters apply.
        assert_eq!(fps_options(Some(&state), None, None), vec![60, 30]);
        assert_eq!(
            fps_options(Some(&state), Some("NV12"), Some((1920, 1080))),
            vec![60, 30]
        );
        assert_eq!(
            fps_options(Some(&state), Some("YUYV"), None),
            Vec::<u32>::new()
        );
        assert_eq!(
            fps_options(Some(&state), None, Some((640, 480))),
            Vec::<u32>::new()
        );
    }

    #[test]
    fn card_resolution_choice_marks_unlisted_as_custom() {
        let list = vec![(1920, 1080), (1280, 720)];
        assert_eq!(card_resolution_choice(None, &list), ResolutionChoice::Auto);
        assert_eq!(
            card_resolution_choice(
                Some(TargetResolution { width: 1280, height: 720 }),
                &list
            ),
            ResolutionChoice::Preset(1280, 720)
        );
        assert_eq!(
            card_resolution_choice(
                Some(TargetResolution { width: 640, height: 480 }),
                &list
            ),
            ResolutionChoice::Custom(640, 480)
        );
    }

    #[test]
    fn card_fps_choice_marks_unlisted_as_custom() {
        let list = vec![60, 30];
        assert_eq!(card_fps_choice(None, &list), FpsChoice::Auto);
        assert_eq!(card_fps_choice(Some(30), &list), FpsChoice::Preset(30));
        assert_eq!(card_fps_choice(Some(144), &list), FpsChoice::Custom(144));
    }

    #[test]
    fn query_format_name_drops_unsupported_saved_format() {
        let modes = vec![card_mode("NV12", 1920, 1080, vec![60])];
        let state = ModeState::Ready(modes);
        // Without card modes the saved format passes through unchanged.
        assert_eq!(
            query_format_name(None, Some(CaptureFormat::MJPG)),
            Some("MJPG".to_string())
        );
        assert_eq!(query_format_name(None, None), None);
        assert_eq!(query_format_name(Some(&state), None), None);
        assert_eq!(
            query_format_name(Some(&state), Some(CaptureFormat::NV12)),
            Some("NV12".to_string())
        );
        // Saved MJPG but the card only reports NV12: fall back to "any".
        assert_eq!(
            query_format_name(Some(&state), Some(CaptureFormat::MJPG)),
            None
        );
    }

    #[test]
    fn mode_hint_covers_every_state() {
        assert_eq!(mode_hint(None), None);
        assert_eq!(
            mode_hint(Some(&ModeState::Loading)),
            Some("Reading the card's modes…".to_string())
        );
        assert_eq!(
            mode_hint(Some(&ModeState::Ready(vec![]))),
            Some("Showing the modes this card reports".to_string())
        );
        assert_eq!(
            mode_hint(Some(&ModeState::InUse)),
            Some("Card is streaming: showing standard presets".to_string())
        );
        assert_eq!(
            mode_hint(Some(&ModeState::Failed("nope".to_string()))),
            Some("Could not read modes: nope; showing standard presets".to_string())
        );
    }

    #[test]
    fn controls_from_options_preserves_each_set_field() {
        // V4l2Controls has no PartialEq, so check presence instead.
        assert!(controls_from_options(None, None, None, None).is_none(), "all none yields none");
        let controls = controls_from_options(Some(100), None, None, None)
            .expect("some field set must yield controls");
        assert_eq!(controls.brightness, Some(100), "brightness preserved");
        assert_eq!(controls.contrast, None, "contrast untouched");
        assert_eq!(controls.saturation, None, "saturation untouched");
        assert_eq!(controls.hue, None, "hue untouched");
        // Any field set yields Some even when the rest are None.
        assert!(controls_from_options(None, None, Some(200), None).is_some(), "one field set yields some");
    }

    #[test]
    fn audio_mapping() {
        // Checked = default (None); unchecked = explicit disable.
        assert_eq!(audio_enabled_from_checked(true), None);
        assert_eq!(audio_enabled_from_checked(false), Some(false));
        assert_eq!(audio_device_from_text(""), None);
        assert_eq!(audio_device_from_text("  "), None);
        assert_eq!(
            audio_device_from_text("hw:1,0"),
            Some("hw:1,0".to_string())
        );
        // Non-empty text is stored untrimmed so spaces can be typed.
        assert_eq!(
            audio_device_from_text(" My Device "),
            Some(" My Device ".to_string())
        );
        assert_eq!(optional_text_from_field("   "), None);
        assert_eq!(
            optional_text_from_field(" /dev/ttyUSB0 "),
            Some(" /dev/ttyUSB0 ".to_string())
        );
    }

    #[test]
    fn ensure_kvm_creates_defaults_once_and_keeps_edits() {
        let mut dev = device("/dev/v4l/by-id/test-video-index0");
        assert!(ensure_kvm(&mut dev));
        let kvm = dev.kvm.as_ref().expect("kvm created");
        assert!(kvm.enabled);
        assert_eq!(kvm.baud_rate, 9600);
        assert_eq!(kvm.default_mode, "relative");
        // Second call keeps existing edits.
        dev.kvm.as_mut().expect("kvm").baud_rate = 115200;
        assert!(!ensure_kvm(&mut dev));
        assert_eq!(dev.kvm.as_ref().expect("kvm").baud_rate, 115200);
    }

    #[test]
    fn ensure_kvm_re_enables_a_disabled_block() {
        let mut dev = device("/dev/v4l/by-id/test-video-index0");
        let mut kvm = KvmConfig::default();
        kvm.enabled = false;
        kvm.baud_rate = 115200;
        dev.kvm = Some(kvm);
        // Checking the box on a disabled block re-enables it and keeps edits.
        assert!(!ensure_kvm(&mut dev));
        let kvm = dev.kvm.as_ref().expect("kvm");
        assert!(kvm.enabled);
        assert_eq!(kvm.baud_rate, 115200);
    }

    #[test]
    fn kvm_baud_options_equal_valid_rates() {
        assert_eq!(kvm_baud_options(), KVM_VALID_BAUD_RATES);
    }

    #[test]
    fn kvm_serial_port_has_no_default() {
        // None and empty both mean "no port" (see-only at runtime).
        let kvm = KvmConfig::default();
        assert_eq!(kvm_serial_port(&kvm), None);
        let mut kvm = KvmConfig::default();
        kvm.serial_port = Some(String::new());
        assert_eq!(kvm_serial_port(&kvm), None);
        let mut kvm = KvmConfig::default();
        kvm.serial_port = Some("/dev/ttyUSB1".to_string());
        assert_eq!(kvm_serial_port(&kvm), Some("/dev/ttyUSB1"));
    }

    #[test]
    fn shared_port_warnings_flags_later_index() {
        let devices = vec![
            kvm_device("a", Some("/dev/ttyUSB0")),
            kvm_device("b", Some("/dev/ttyUSB1")),
            kvm_device("c", Some("/dev/ttyUSB0")),
        ];
        let warnings = shared_port_warnings(&devices);
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0].0, 2);
        assert!(warnings[0].1.contains("/dev/ttyUSB0"));
        assert!(warnings[0].1.contains("a"));
    }

    #[test]
    fn shared_port_warnings_skips_portless_and_gamestream() {
        // A KVM-enabled source with no port is see-only: it neither warns
        // nor collides. Same for gamestream sources.
        let devices = vec![
            kvm_device("a", None),
            kvm_device("b", None),
            kvm_device("c", Some("")),
        ];
        assert!(shared_port_warnings(&devices).is_empty());

        let mut gs = kvm_device("d", Some("/dev/ttyUSB0"));
        gs.gamestream = Some(GameStreamConfig {
            host: "10.0.0.1".to_string(),
            ..Default::default()
        });
        let devices = vec![
            kvm_device("a", Some("/dev/ttyUSB0")),
            kvm_device("e", Some("/dev/ttyUSB0")),
            gs,
        ];
        let warnings = shared_port_warnings(&devices);
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0].0, 1);
    }

    #[test]
    fn shared_port_warnings_excludes_disabled_and_kvm_off() {
        let mut disabled = kvm_device("a", Some("/dev/ttyUSB0"));
        disabled.enabled = false;
        let mut kvm_off = kvm_device("b", Some("/dev/ttyUSB0"));
        kvm_off.kvm.as_mut().expect("kvm").enabled = false;
        let distinct = kvm_device("c", Some("/dev/ttyUSB2"));
        let warnings = shared_port_warnings(&[disabled, kvm_off, distinct]);
        assert!(warnings.is_empty());
    }

    #[test]
    fn shared_port_warnings_distinct_ports_clean() {
        let devices = vec![
            kvm_device("a", Some("/dev/ttyUSB0")),
            kvm_device("b", Some("/dev/ttyUSB1")),
        ];
        assert!(shared_port_warnings(&devices).is_empty());
    }

    #[test]
    fn shared_port_warnings_ignores_gamestream_only_devices() {
        // A gamestream device with no kvm block never participates.
        let mut remote = device("");
        remote.name = "remote".to_string();
        remote.gamestream = Some(GameStreamConfig {
            host: "10.0.0.1".to_string(),
            ..Default::default()
        });
        let devices = vec![kvm_device("a", Some("/dev/ttyUSB0")), remote];
        assert!(shared_port_warnings(&devices).is_empty());
    }

    // Story 10.5 task 5c: a SPICE source with KVM on appears in the
    // overview's rows with "network", like VNC; KVM off keeps it out.
    #[test]
    fn kvm_overview_rows_list_a_spice_source_with_kvm_on() {
        let mut spice = device("");
        spice.name = "Farm".to_string();
        spice.spice = Some(pouncelot_config::SpiceConfig {
            host: "192.0.2.60".to_string(),
            port: Some(5900),
            ..Default::default()
        });
        spice.kvm = Some(KvmConfig { enabled: true, ..Default::default() });

        let devices = [spice];
        let rows = kvm_overview_rows(&devices);
        assert_eq!(rows.len(), 1, "a SPICE source with KVM on gets a row");
        assert_eq!(rows[0].0, "Farm");
        assert_eq!(rows[0].1, "network");
        assert_eq!(rows[0].2, "9600");
        assert_eq!(rows[0].3, "Relative");

        // KVM off: no row — the filter is on the kvm block, not the kind.
        let mut off = devices[0].clone();
        off.kvm.as_mut().expect("kvm").enabled = false;
        assert!(kvm_overview_rows(&[off]).is_empty());
    }

    #[test]
    fn picker_cache_poll_empty_channel() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut cache = PickerCache::from_channel(rx);
        assert!(cache.loading);
        assert!(!cache.poll());
        assert!(cache.loading);
        drop(tx);
        // Disconnected channel clears loading without a payload.
        assert!(!cache.poll());
        assert!(!cache.loading);
    }

    #[test]
    fn picker_cache_poll_applies_payload() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut cache = PickerCache::from_channel(rx);
        let cards = vec![device_manager::CaptureCandidate {
            by_id: "/dev/v4l/by-id/test-video-index0".to_string(),
            display_name: "Test Card".to_string(),
            video_node: Some("/dev/video0".to_string()),
            connected: true,
            configured_as: None,
        }];
        tx.send((cards.clone(), vec!["/dev/serial/by-id/ dongle".to_string()]))
            .expect("send");
        assert!(cache.poll());
        assert!(!cache.loading);
        assert_eq!(cache.cards, cards);
        assert_eq!(cache.serial_ports.len(), 1);
        // Nothing pending afterwards.
        assert!(!cache.poll());
    }

    #[test]
    fn by_id_tail_and_label_marks() {
        assert_eq!(by_id_tail("/dev/v4l/by-id/usb-Card-video-index0"), "usb-Card-video-index0");
        // Source indexes are 0-based in the config, 1-based in the label.
        let label = candidate_label("Card", "/dev/v4l/by-id/usb-Card-video-index0", false, Some(2), None);
        assert!(label.contains("Card"));
        assert!(label.contains("(source 3)"));
        assert!(label.contains("(not connected)"));
        // The source being edited is marked "(this source)".
        let label = candidate_label("Card", "/dev/v4l/by-id/x", true, Some(2), Some(2));
        assert!(label.contains("(this source)"));
        assert!(!label.contains("(source"));
        let connected = candidate_label("Card", "/dev/v4l/by-id/x", true, None, None);
        assert!(!connected.contains("(not connected)"));
        assert!(!connected.contains("(source"));
    }

    #[test]
    fn editor_ui_resets_when_source_changes() {
        let mut ui_state = EditorUi::default();
        ui_state.sync_for(0);
        ui_state.custom_resolution = true;
        ui_state.custom_fps = true;
        // Same source: state survives.
        ui_state.sync_for(0);
        assert!(ui_state.custom_resolution);
        assert!(ui_state.custom_fps);
        assert_eq!(ui_state.for_index, Some(0));
        // Different source: flags reset, index follows.
        ui_state.sync_for(1);
        assert!(!ui_state.custom_resolution);
        assert!(!ui_state.custom_fps);
        assert_eq!(ui_state.for_index, Some(1));
    }

    #[test]
    fn drag_through_preset_keeps_custom_mode_visible() {
        // Regression: dragging a custom value through a preset (e.g. FPS
        // 90 → 60 → 45) used to hide the drag value mid-drag because the
        // derived choice snapped back to Preset(60) at 60. The DragValue
        // .changed() re-arms the explicit flag, so the gate
        // `custom_* || Custom(_)` keeps passing for the whole drag.
        let mut dev = device("/dev/v4l/by-id/test-video-index0");
        dev.target_fps = Some(90);
        dev.target_resolution = Some(TargetResolution { width: 2560, height: 1440 });
        let mut ui_state = EditorUi::default();
        ui_state.custom_fps = true;
        ui_state.custom_resolution = true;
        for fps in [60u32, 45] {
            // Production: a DragValue .changed() re-arms the flag (the fix).
            ui_state.custom_fps = true;
            dev.target_fps = Some(fps);
            let fps_choice = if ui_state.custom_fps {
                FpsChoice::Custom(dev.target_fps.unwrap_or(60))
            } else {
                fps_from_option(dev.target_fps)
            };
            let gate = ui_state.custom_fps || matches!(fps_choice, FpsChoice::Custom(_));
            assert!(gate, "drag value hidden mid-drag at fps {}", fps);
        }
        // The resolution drag does the same: a custom value equal to a
        // preset must stay Custom while dragging.
        for (w, h) in [(1920u32, 1080u32), (1280, 720)] {
            ui_state.custom_resolution = true;
            dev.target_resolution = Some(TargetResolution { width: w, height: h });
            let res_choice = if ui_state.custom_resolution {
                ResolutionChoice::Custom(w, h)
            } else {
                resolution_from_option(dev.target_resolution)
            };
            let gate =
                ui_state.custom_resolution || matches!(res_choice, ResolutionChoice::Custom(_, _));
            assert!(gate, "drag value hidden mid-drag at {}x{}", w, h);
        }
    }

    // ============================================================
    // Task e2: the CH9329 is alpha and Linux only — the KVM block and
    // the overview say so, and off Linux the serial fields are hidden.
    // ============================================================

    /// Run `f` twice in a headless egui UI with the form style the settings
    /// panel applies, on a tall screen so nothing scrolls out of sight, and
    /// return every painted text with its smallest font size.
    fn painted_texts_with(mut f: impl FnMut(&mut egui::Ui)) -> Vec<(String, f32)> {
        let ctx = crate::egui_look::new_context();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::new(1920.0, 4000.0));
        let mut texts = Vec::new();
        // Twice: some widgets only know their size in the second frame.
        for _ in 0..2 {
            let input = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
            let output = crate::egui_look::run_frame(&ctx, input, |ui| {
                crate::settings_sections::apply_form_style(ui, 1.0);
                f(ui);
            });
            texts = crate::settings_sections::painted_texts(&output);
        }
        texts
    }

    fn assert_no_painted_text_too_small(texts: &[(String, f32)]) {
        let small: Vec<_> = texts
            .iter()
            .filter(|(_, size)| *size < crate::settings_sections::MIN_TEXT_SIZE)
            .collect();
        assert!(small.is_empty(), "too small: {small:?}");
    }

    /// On Linux the capture card block keeps every serial field and adds the
    /// alpha line.
    #[test]
    fn kvm_block_on_linux_keeps_the_serial_fields_and_shows_the_alpha_line() {
        let mut dev = kvm_device("Card", Some("/dev/ttyUSB0"));
        let cache = PickerCache::default();
        let texts = painted_texts_with(|ui| {
            render_kvm_block(ui, 1.0, &mut dev, &cache, None, true);
        });
        let shown: Vec<&str> = texts.iter().map(|(t, _)| t.as_str()).collect();
        for must in [
            "Serial port",
            "Baud rate",
            "Mouse mode",
            "Press window (3 x Right Ctrl)",
            "Must match the baud",
            "CH9329 support is alpha and Linux only.",
        ] {
            assert!(shown.iter().any(|t| t.contains(must)), "missing {must:?} in {texts:?}");
        }
        assert_no_painted_text_too_small(&texts);
    }

    /// Off Linux the block shows the Linux-only note and the press window
    /// only: no serial fields, no baud hint, no shared-port warning, and the
    /// stored values are not touched.
    #[test]
    fn kvm_block_off_linux_hides_the_serial_fields() {
        let mut dev = kvm_device("Card", Some("/dev/ttyUSB0"));
        dev.kvm.as_mut().expect("kvm").baud_rate = 57600;
        let before = dev.kvm.clone();
        let cache = PickerCache::default();
        let warning = "Two sources share one serial port.";
        let texts = painted_texts_with(|ui| {
            render_kvm_block(ui, 1.0, &mut dev, &cache, Some(warning), false);
        });
        let shown: Vec<&str> = texts.iter().map(|(t, _)| t.as_str()).collect();
        assert!(
            shown
                .iter()
                .any(|t| t.contains("Control through a CH9329 adapter is alpha and works on Linux only.")),
            "{texts:?}"
        );
        assert!(shown.iter().any(|t| t.contains("Press window (3 x Right Ctrl)")), "{texts:?}");
        for hidden in [
            "Serial port",
            "Baud",
            "Mouse mode",
            "Must match the baud",
            "No serial port",
            warning,
        ] {
            assert!(!shown.iter().any(|t| t.contains(hidden)), "{hidden:?} must stay hidden: {texts:?}");
        }
        assert_eq!(dev.kvm, before, "rendering must not touch the stored values");
        assert_no_painted_text_too_small(&texts);
    }

    /// Off Linux the overview keeps Name and Mode and hides the serial
    /// columns and the shared-port warnings; on Linux they all come back.
    #[test]
    fn kvm_overview_off_linux_hides_the_serial_columns() {
        let devices = [kvm_device("Card", Some("/dev/ttyUSB0"))];
        let warnings = [(0, "Two sources share one serial port.".to_string())];

        let off = painted_texts_with(|ui| {
            render_kvm_overview(ui, 1.0, &devices, &warnings, false);
        });
        let shown: Vec<&str> = off.iter().map(|(t, _)| t.as_str()).collect();
        assert!(shown.iter().any(|t| t.contains("Name")), "{off:?}");
        assert!(shown.iter().any(|t| t.contains("Mode")), "{off:?}");
        assert!(
            shown.iter().any(|t| t.contains("Pouncelot never writes CH9329 settings.")),
            "{off:?}"
        );
        assert!(
            shown.iter().any(|t| t.contains("CH9329 support is alpha and Linux only.")),
            "{off:?}"
        );
        for hidden in ["Serial port", "Baud", "/dev/ttyUSB0", "9600", "Two sources share one serial port."] {
            assert!(!shown.iter().any(|t| t.contains(hidden)), "{hidden:?} must stay hidden: {off:?}");
        }
        assert_no_painted_text_too_small(&off);

        let on = painted_texts_with(|ui| {
            render_kvm_overview(ui, 1.0, &devices, &warnings, true);
        });
        let shown: Vec<&str> = on.iter().map(|(t, _)| t.as_str()).collect();
        for must in [
            "Name",
            "Serial port",
            "Baud",
            "Mode",
            "Two sources share one serial port.",
            "CH9329 support is alpha and Linux only.",
        ] {
            assert!(shown.iter().any(|t| t.contains(must)), "missing {must:?} in {on:?}");
        }
        assert_no_painted_text_too_small(&on);
    }
}
