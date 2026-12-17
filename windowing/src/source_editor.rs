//! Per-source card editor for the settings panel: capture device pickers,
//! format/resolution/FPS, V4L2 controls, audio, and the read-only KVM block.
//!
//! Everything except the two `render_*` fns is pure model code, so the
//! mapping logic is unit-testable without egui. Device discovery runs on a
//! worker thread ([`PickerCache`]) — never on the winit render thread.

use project_x_config::{
    CaptureFormat, ConfigDevice, GameStreamConfig, KvmConfig, KVM_VALID_BAUD_RATES,
    TargetResolution, V4l2Controls, YuvColorMatrix, YuvColorRange,
};
use std::sync::mpsc::{Receiver, TryRecvError};

/// Fallback serial port shown when the KVM config has none set.
const KVM_DEFAULT_SERIAL_PORT: &str = "/dev/ttyUSB0";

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

/// Audio input device text: empty means "default" (None).
pub fn audio_device_from_text(text: &str) -> Option<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

// ============================================================
// KVM helpers (read-only in the panel: never device configuration)
// ============================================================

/// Ensure the device has a KVM block. The first enable creates
/// `KvmConfig::default()` with `enabled = true`; later calls keep edits.
/// Returns true when the block was created.
pub fn ensure_kvm(dev: &mut ConfigDevice) -> bool {
    if dev.kvm.is_none() {
        let mut kvm = KvmConfig::default();
        kvm.enabled = true;
        dev.kvm = Some(kvm);
        true
    } else {
        false
    }
}

/// Baud rates the combo may offer — exactly the validated CH9329 rates.
pub fn kvm_baud_options() -> [u32; 5] {
    KVM_VALID_BAUD_RATES
}

/// The serial port a KVM block resolves to (default when unset).
pub fn kvm_serial_port(kvm: &KvmConfig) -> &str {
    kvm.serial_port
        .as_deref()
        .filter(|p| !p.is_empty())
        .unwrap_or(KVM_DEFAULT_SERIAL_PORT)
}

/// Warn about enabled capture sources whose KVM blocks resolve to the same
/// serial port. Every sharing pair gets a warning on the later index.
pub fn shared_port_warnings(devices: &[ConfigDevice]) -> Vec<(usize, String)> {
    let mut warnings = Vec::new();
    for (i, dev) in devices.iter().enumerate() {
        if !dev.enabled {
            continue;
        }
        let Some(kvm) = dev.kvm.as_ref() else {
            continue;
        };
        if !kvm.enabled {
            continue;
        }
        let port = kvm_serial_port(kvm);
        for other in devices.iter().take(i) {
            if !other.enabled {
                continue;
            }
            let Some(other_kvm) = other.kvm.as_ref() else {
                continue;
            };
            if !other_kvm.enabled {
                continue;
            }
            if kvm_serial_port(other_kvm) == port {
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
    Some(device)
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
fn candidate_label(
    display_name: &str,
    by_id: &str,
    connected: bool,
    configured_as: Option<usize>,
) -> String {
    let mut label = format!("{} — {}", display_name, by_id_tail(by_id));
    match configured_as {
        Some(index) => label.push_str(&format!(" (source {})", index)),
        None => {}
    }
    if !connected {
        label.push_str(" (not connected)");
    }
    label
}

/// Render the capture-card editor for one source. Returns true when the
/// user changed anything.
pub fn render_capture_editor(
    ui: &mut egui::Ui,
    s: f32,
    dev: &mut ConfigDevice,
    cache: &PickerCache,
) -> bool {
    let mut changed = false;

    // Candidate list: discovered + configured cards, plus the current
    // by-id when it is missing (so the selection is never lost).
    let mut candidates: Vec<device_manager::CaptureCandidate> = cache.cards.clone();
    if !dev.by_id.is_empty() && !candidates.iter().any(|c| c.by_id == dev.by_id) {
        candidates.push(device_manager::CaptureCandidate {
            by_id: dev.by_id.clone(),
            display_name: dev.name.clone(),
            video_node: None,
            connected: false,
            configured_as: None,
        });
    }

    egui::Grid::new("source-editor-device")
        .num_columns(2)
        .spacing([12.0 * s, 6.0 * s])
        .show(ui, |ui| {
            ui.label(egui::RichText::new("Device").size(18.0 * s));
            let current = dev.by_id.clone();
            let mut picked: Option<String> = None;
            let selected_label = candidates
                .iter()
                .find(|c| c.by_id == current)
                .map(|c| candidate_label(&c.display_name, &c.by_id, c.connected, c.configured_as))
                .unwrap_or_else(|| current.clone());
            egui::ComboBox::from_id_salt("source-editor-device-combo")
                .selected_text(selected_label)
                .show_ui(ui, |ui| {
                    for cand in &candidates {
                        let label = candidate_label(
                            &cand.display_name,
                            &cand.by_id,
                            cand.connected,
                            cand.configured_as,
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

    // Format.
    egui::Grid::new("source-editor-format")
        .num_columns(2)
        .spacing([12.0 * s, 6.0 * s])
        .show(ui, |ui| {
            ui.label(egui::RichText::new("Format").size(18.0 * s));
            let mut choice = format_from_option(dev.preferred_format);
            egui::ComboBox::from_id_salt("source-editor-format-combo")
                .selected_text(match choice {
                    FormatChoice::Auto => "Auto".to_string(),
                    FormatChoice::Nv12 => "NV12".to_string(),
                    FormatChoice::Yuyv => "YUYV".to_string(),
                    FormatChoice::Mjpg => "MJPG".to_string(),
                })
                .show_ui(ui, |ui| {
                    for (value, label) in [
                        (FormatChoice::Auto, "Auto"),
                        (FormatChoice::Nv12, "NV12"),
                        (FormatChoice::Yuyv, "YUYV"),
                        (FormatChoice::Mjpg, "MJPG"),
                    ] {
                        if ui.selectable_value(&mut choice, value, label).changed() {
                            dev.preferred_format = format_to_option(choice);
                            changed = true;
                        }
                    }
                });
            ui.end_row();
        });

    // Resolution: presets plus a custom W×H pair.
    let mut res_choice = resolution_from_option(dev.target_resolution);
    egui::Grid::new("source-editor-resolution")
        .num_columns(2)
        .spacing([12.0 * s, 6.0 * s])
        .show(ui, |ui| {
            ui.label(egui::RichText::new("Resolution").size(18.0 * s));
            let selected_text = match res_choice {
                ResolutionChoice::Auto => "Auto".to_string(),
                ResolutionChoice::Preset(w, h) | ResolutionChoice::Custom(w, h) => {
                    format!("{}×{}", w, h)
                }
            };
            egui::ComboBox::from_id_salt("source-editor-resolution-combo")
                .selected_text(selected_text)
                .show_ui(ui, |ui| {
                    if ui
                        .selectable_value(&mut res_choice, ResolutionChoice::Auto, "Auto")
                        .changed()
                    {
                        dev.target_resolution = resolution_to_option(res_choice);
                        changed = true;
                    }
                    for (w, h) in RESOLUTION_PRESETS {
                        let label = format!("{}×{}", w, h);
                        if ui
                            .selectable_value(&mut res_choice, ResolutionChoice::Preset(w, h), label)
                            .changed()
                        {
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
                        dev.target_resolution = resolution_to_option(res_choice);
                        changed = true;
                    }
                });
            ui.end_row();
        });
    if let ResolutionChoice::Custom(_, _) = res_choice {
        let mut width = dev
            .target_resolution
            .map(|res| res.width)
            .unwrap_or(1920);
        let mut height = dev
            .target_resolution
            .map(|res| res.height)
            .unwrap_or(1080);
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Custom").size(16.0 * s));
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
                dev.target_resolution = Some(TargetResolution { width, height });
                changed = true;
            }
        });
    }

    // FPS.
    let mut fps_choice = fps_from_option(dev.target_fps);
    egui::Grid::new("source-editor-fps")
        .num_columns(2)
        .spacing([12.0 * s, 6.0 * s])
        .show(ui, |ui| {
            ui.label(egui::RichText::new("FPS").size(18.0 * s));
            let selected_text = match fps_choice {
                FpsChoice::Auto => "Auto".to_string(),
                FpsChoice::Preset(fps) | FpsChoice::Custom(fps) => format!("{}", fps),
            };
            egui::ComboBox::from_id_salt("source-editor-fps-combo")
                .selected_text(selected_text)
                .show_ui(ui, |ui| {
                    if ui
                        .selectable_value(&mut fps_choice, FpsChoice::Auto, "Auto")
                        .changed()
                    {
                        dev.target_fps = fps_to_option(fps_choice);
                        changed = true;
                    }
                    for fps in FPS_PRESETS {
                        if ui
                            .selectable_value(&mut fps_choice, FpsChoice::Preset(fps), format!("{}", fps))
                            .changed()
                        {
                            dev.target_fps = fps_to_option(fps_choice);
                            changed = true;
                        }
                    }
                    if ui
                        .selectable_value(&mut fps_choice, FpsChoice::Custom(0), "Custom")
                        .changed()
                    {
                        fps_choice = FpsChoice::Custom(dev.target_fps.unwrap_or(60));
                        dev.target_fps = fps_to_option(fps_choice);
                        changed = true;
                    }
                });
            ui.end_row();
        });
    if let FpsChoice::Custom(_) = fps_choice {
        let mut fps = dev.target_fps.unwrap_or(60);
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Custom FPS").size(16.0 * s));
            if ui
                .add(egui::DragValue::new(&mut fps).range(1..=240).speed(1.0))
                .changed()
            {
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
            ui.label(egui::RichText::new("Color range").size(18.0 * s));
            egui::ComboBox::from_id_salt("source-editor-range-combo")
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

            ui.label(egui::RichText::new("Color matrix").size(18.0 * s));
            egui::ComboBox::from_id_salt("source-editor-matrix-combo")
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
            ui.label(egui::RichText::new("V4L2 controls").size(18.0 * s));
            ui.label("");
            ui.label("");
            ui.end_row();
            for (name, value) in [
                ("Brightness", &mut controls.brightness),
                ("Contrast", &mut controls.contrast),
                ("Saturation", &mut controls.saturation),
                ("Hue", &mut controls.hue),
            ] {
                ui.label(egui::RichText::new(name).size(16.0 * s));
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
                .on_hover_text("V4L2 control value (0–255)");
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
            ui.label(egui::RichText::new("Audio").size(18.0 * s));
            let mut checked = dev.audio_enabled.unwrap_or(true);
            if ui.checkbox(&mut checked, "Enable audio").changed() {
                dev.audio_enabled = audio_enabled_from_checked(checked);
                changed = true;
            }
            ui.end_row();

            ui.label(egui::RichText::new("Input device").size(16.0 * s));
            let mut text = dev.audio_input_device.clone().unwrap_or_default();
            if ui
                .add(
                    egui::TextEdit::singleline(&mut text)
                        .id(egui::Id::new("source-editor-audio-device"))
                        .hint_text("default")
                        .desired_width(280.0 * s),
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

/// Render the KVM forwarding block for one source. Returns true when the
/// user changed anything. `warning` (shared serial port) shows in amber and
/// never blocks saving.
pub fn render_kvm_block(
    ui: &mut egui::Ui,
    s: f32,
    dev: &mut ConfigDevice,
    cache: &PickerCache,
    warning: Option<&str>,
) -> bool {
    let mut changed = false;
    let remote = dev.gamestream.is_some();

    let mut enabled = dev.kvm.as_ref().map_or(false, |kvm| kvm.enabled);
    let kvm_response = ui.checkbox(
        &mut enabled,
        egui::RichText::new("KVM forwarding").size(18.0 * s),
    );
    if kvm_response.changed() {
        if enabled {
            ensure_kvm(dev);
        } else if let Some(kvm) = dev.kvm.as_mut() {
            kvm.enabled = false;
        }
        changed = true;
    }

    if !enabled {
        return warn_only(ui, s, warning, changed);
    }

    if remote {
        ui.label(
            egui::RichText::new("Input goes over the stream; no serial port needed")
                .size(15.0 * s)
                .color(overlay_text_dim()),
        );
        return warn_only(ui, s, warning, changed);
    }

    // Capture card: serial port + baud + mouse mode. These are panel-side
    // KvmConfig fields only — Project X never writes CH9329 device settings.
    let Some(kvm) = dev.kvm.as_mut() else {
        return warn_only(ui, s, warning, changed);
    };

    let mut port_options: Vec<String> = cache.serial_ports.clone();
    let current_port = kvm.serial_port.clone().unwrap_or_default();
    if !current_port.is_empty() && !port_options.contains(&current_port) {
        port_options.push(current_port.clone());
    }
    let mut picked_port: Option<String> = None;
    let selected_port = if current_port.is_empty() {
        KVM_DEFAULT_SERIAL_PORT.to_string()
    } else {
        current_port.clone()
    };
    egui::Grid::new("source-editor-kvm")
        .num_columns(2)
        .spacing([12.0 * s, 6.0 * s])
        .show(ui, |ui| {
            ui.label(egui::RichText::new("Serial port").size(16.0 * s));
            egui::ComboBox::from_id_salt("source-editor-kvm-port-combo")
                .selected_text(selected_port)
                .show_ui(ui, |ui| {
                    for port in &port_options {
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

            ui.label(egui::RichText::new(" ").size(16.0 * s));
            let mut port_text = kvm.serial_port.clone().unwrap_or_default();
            if ui
                .add(
                    egui::TextEdit::singleline(&mut port_text)
                        .id(egui::Id::new("source-editor-kvm-port-text"))
                        .hint_text(KVM_DEFAULT_SERIAL_PORT)
                        .desired_width(280.0 * s),
                )
                .changed()
            {
                let trimmed = port_text.trim().to_string();
                kvm.serial_port = if trimmed.is_empty() { None } else { Some(trimmed) };
                changed = true;
            }
            ui.end_row();

            ui.label(egui::RichText::new("Baud rate").size(16.0 * s));
            egui::ComboBox::from_id_salt("source-editor-kvm-baud-combo")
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

            ui.label(egui::RichText::new("Mouse mode").size(16.0 * s));
            egui::ComboBox::from_id_salt("source-editor-kvm-mode-combo")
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
        });

    ui.label(
        egui::RichText::new("Must match the baud the CH9329 is already set to. Project X never writes device settings.")
            .size(14.0 * s)
            .color(overlay_text_dim()),
    );

    warn_only(ui, s, warning, changed)
}

/// Read-only KVM overview for the KVM section: one row per enabled source
/// with KVM forwarding on ("network" in the port column for GameStream
/// sources), the shared-port warnings in amber, and a dim note. See-only —
/// always returns false (the section never edits the config).
pub fn render_kvm_overview(ui: &mut egui::Ui, s: f32, devices: &[ConfigDevice]) -> bool {
    let rows: Vec<(&str, String, String, String)> = devices
        .iter()
        .filter(|dev| dev.enabled)
        .filter_map(|dev| {
            let kvm = dev.kvm.as_ref()?;
            if !kvm.enabled {
                return None;
            }
            let port = if dev.gamestream.is_some() {
                "network".to_string()
            } else {
                kvm_serial_port(kvm).to_string()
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
        .collect();

    if rows.is_empty() {
        ui.label(
            egui::RichText::new("No source has KVM enabled.")
                .size(20.0 * s)
                .color(overlay_text_dim()),
        );
        return false;
    }

    egui::Grid::new("kvm-overview")
        .num_columns(4)
        .spacing([32.0 * s, 8.0 * s])
        .show(ui, |ui| {
            for header in ["Name", "Serial port", "Baud", "Mode"] {
                ui.label(
                    egui::RichText::new(header).size(18.0 * s).color(egui::Color32::WHITE),
                );
            }
            ui.end_row();
            for (name, port, baud, mode) in &rows {
                ui.label(egui::RichText::new(*name).size(17.0 * s));
                ui.label(egui::RichText::new(port.as_str()).size(17.0 * s));
                ui.label(egui::RichText::new(baud.as_str()).size(17.0 * s));
                ui.label(egui::RichText::new(mode.as_str()).size(17.0 * s));
                ui.end_row();
            }
        });

    for (_index, message) in shared_port_warnings(devices) {
        ui.colored_label(egui::Color32::from_rgb(255, 176, 0), message.as_str());
    }
    ui.label(
        egui::RichText::new("Edit KVM per source under Sources. Project X never writes CH9329 settings.")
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
    use project_x_config::GameStreamConfig;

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

    #[test]
    fn new_capture_source_passes_validation() {
        let mut cfg = project_x_config::AppConfig::default();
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
    fn new_remote_source_rejects_empty_host() {
        assert!(new_remote_source("", 47989, &[]).is_none());
        assert!(new_remote_source("   ", 47989, &[]).is_none());
        let dev = new_remote_source("  Living Room  ", 47990, &["Living Room".to_string()])
            .expect("trimmed non-empty host adds");
        assert!(dev.enabled);
        assert!(dev.by_id.is_empty());
        assert_eq!(dev.name, "Living Room (2)");
        let gs = dev.gamestream.expect("gamestream block");
        assert_eq!(gs.host, "Living Room");
        assert_eq!(gs.port, 47990);
    }

    #[test]
    fn new_remote_source_passes_validation() {
        let mut cfg = project_x_config::AppConfig::default();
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

    #[test]
    fn controls_all_none_yields_none() {
        // V4l2Controls has no PartialEq, so check presence instead.
        assert!(controls_from_options(None, None, None, None).is_none());
    }

    #[test]
    fn controls_single_some_preserves_options() {
        let controls = controls_from_options(Some(100), None, None, None)
            .expect("some field set must yield controls");
        assert_eq!(controls.brightness, Some(100));
        assert_eq!(controls.contrast, None);
        assert_eq!(controls.saturation, None);
        assert_eq!(controls.hue, None);
        // Any field set yields Some even when the rest are None.
        assert!(controls_from_options(None, None, Some(200), None).is_some());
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
    fn kvm_baud_options_equal_valid_rates() {
        assert_eq!(kvm_baud_options(), KVM_VALID_BAUD_RATES);
    }

    #[test]
    fn kvm_serial_port_defaults() {
        let kvm = KvmConfig::default();
        assert_eq!(kvm_serial_port(&kvm), "/dev/ttyUSB0");
        let mut kvm = KvmConfig::default();
        kvm.serial_port = Some("/dev/ttyUSB1".to_string());
        assert_eq!(kvm_serial_port(&kvm), "/dev/ttyUSB1");
    }

    #[test]
    fn shared_port_warnings_flags_later_index() {
        let devices = vec![
            kvm_device("a", Some("/dev/ttyUSB0")),
            kvm_device("b", Some("/dev/ttyUSB1")),
            kvm_device("c", None), // resolves to the default, shared with "a"
        ];
        let warnings = shared_port_warnings(&devices);
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0].0, 2);
        assert!(warnings[0].1.contains("/dev/ttyUSB0"));
        assert!(warnings[0].1.contains("a"));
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
        let label = candidate_label("Card", "/dev/v4l/by-id/usb-Card-video-index0", false, Some(2));
        assert!(label.contains("Card"));
        assert!(label.contains("(source 2)"));
        assert!(label.contains("(not connected)"));
        let connected = candidate_label("Card", "/dev/v4l/by-id/x", true, None);
        assert!(!connected.contains("(not connected)"));
        assert!(!connected.contains("(source"));
    }
}