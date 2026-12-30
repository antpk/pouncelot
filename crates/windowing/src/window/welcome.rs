//! First-run welcome screen: pick capture cards and remote PCs before any
//! config file exists, then hand the result to the config save path.
//!
//! Everything except [`WelcomeScreen::render`] is pure model code, so the
//! selection logic is unit-testable without egui. Device discovery runs on a
//! worker thread via [`crate::source_editor::PickerCache`] — never on the
//! winit render thread.

use crate::incus_list::{self, AddedSuffix, IncusListClick};
use crate::incus_picker::{IncusPicker, PickerRow};
use crate::source_editor::{new_incus_source, new_rdp_source, new_remote_source, new_spice_source, new_vnc_source, PickerCache};
use egui::{Align, Align2, Color32, CornerRadius, Layout, Margin, Order, RichText, Sense, Vec2};
use pouncelot_config::{AppConfig, ConfigDevice};

/// Default GameStream/Sunshine port, used until the user edits it.
const DEFAULT_GAMESTREAM_PORT: u16 = 47989;
/// Default VNC port, used until the user edits it.
const DEFAULT_VNC_PORT: u16 = 5900;
/// Default SPICE port, used until the user edits it (story 10, task 3d).
const DEFAULT_SPICE_PORT: u16 = 5900;

/// The kinds offered in the add-remote row, in display order. Incus comes
/// last: it is picked from the VM list, not from the host/port row.
fn remote_kinds() -> [WelcomeRemoteKind; 5] {
    [
        WelcomeRemoteKind::GameStream,
        WelcomeRemoteKind::Vnc,
        WelcomeRemoteKind::Spice,
        WelcomeRemoteKind::Rdp,
        WelcomeRemoteKind::Incus,
    ]
}

/// The display label for a kind: the combo text and the row prefix.
fn remote_kind_label(kind: WelcomeRemoteKind) -> &'static str {
    match kind {
        WelcomeRemoteKind::GameStream => "Sunshine / GameStream",
        WelcomeRemoteKind::Vnc => "VNC",
        WelcomeRemoteKind::Spice => "SPICE",
        WelcomeRemoteKind::Rdp => "Windows (RDP)",
        WelcomeRemoteKind::Incus => "Incus VM",
    }
}

/// The default port for a kind. Incus has no port of its own.
fn default_port_for(kind: WelcomeRemoteKind) -> Option<u16> {
    match kind {
        WelcomeRemoteKind::GameStream => Some(DEFAULT_GAMESTREAM_PORT),
        WelcomeRemoteKind::Vnc => Some(DEFAULT_VNC_PORT),
        WelcomeRemoteKind::Spice => Some(DEFAULT_SPICE_PORT),
        WelcomeRemoteKind::Rdp => Some(crate::rdp_editor::DEFAULT_RDP_PORT),
        WelcomeRemoteKind::Incus => None,
    }
}

/// The line of an added remote.
fn remote_row_text(remote: &WelcomeRemote) -> String {
    let label = remote_kind_label(remote.kind);
    match &remote.incus {
        Some(incus) if incus.project == "default" => {
            format!("{label} {} on {}", incus.instance, incus.remote)
        }
        Some(incus) => format!("{label} {} ({}) on {}", incus.instance, incus.project, incus.remote),
        None => format!("{label} {}:{}", remote.host, remote.port),
    }
}

/// The inclusive port range for a kind. GameStream/Sunshine refuses ports
/// below 6; VNC and SPICE accept any real port (1-65535). Incus shows no
/// port box.
fn port_range_for(kind: WelcomeRemoteKind) -> (u16, u16) {
    match kind {
        WelcomeRemoteKind::GameStream => (6, 65535),
        WelcomeRemoteKind::Vnc => (1, 65535),
        WelcomeRemoteKind::Spice => (1, 65535),
        WelcomeRemoteKind::Rdp => (1, 65535),
        WelcomeRemoteKind::Incus => (1, 65535),
    }
}

/// Display size of the app icon on the welcome screen, in points.
const ICON_SIZE: f32 = 56.0;

/// The app icon, embedded so the welcome screen needs no files at runtime.
const ICON_PNG: &[u8] = include_bytes!("../../../../assets/pouncelot-128.png");

/// The host box of the row that adds a remote machine.
const HOST_FIELD: &str = "welcome-host-field";

/// Frame size in points (the panel does not rescale with the window, it
/// only shrinks to fit a window that is smaller).
const FRAME_W: f32 = 900.0;
const FRAME_H: f32 = 540.0;
/// Space between the frame's content and its edge, and around the frame.
const FRAME_PADDING: i8 = 20;
const FRAME_MARGIN: f32 = 8.0;
/// Below this width the footer's hint gets a line of its own.
const NARROW_FOOTER_W: f32 = 760.0;
/// Height of the Incus VM list, small enough that the Add button below it
/// stays in view.
const VM_LIST_HEIGHT: f32 = 160.0;
const FRAME_CORNER_RADIUS: u8 = 12;
const FRAME_FILL: Color32 = Color32::from_black_alpha(240);
const BACKDROP: Color32 = Color32::from_black_alpha(160);
/// The tagline under the welcome heading: dimmer than the intro text below
/// it, so the heading stays the loudest thing on the screen.
const TAGLINE_COLOR: Color32 = Color32::from_gray(150);
const DOT_CONNECTED: Color32 = Color32::from_rgb(80, 200, 120);
const DOT_DISCONNECTED: Color32 = Color32::from_rgb(120, 120, 120);
const STATUS_ERROR: Color32 = Color32::from_rgb(240, 96, 96);

/// One capture-card row in the welcome list.
pub struct WelcomeRow {
    /// The `/dev/v4l/by-id/...` symlink path (stable identity).
    pub by_id: String,
    /// Human-readable label from the picker.
    pub display_name: String,
    /// True when the device is currently present.
    pub connected: bool,
    /// Whether the user ticked this card as a source.
    pub ticked: bool,
    /// Editable source name (falls back to `display_name` when blank).
    pub name: String,
}

/// The kind of remote PC a [`WelcomeRemote`] adds (plan 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WelcomeRemoteKind {
    /// Sunshine / GameStream.
    #[default]
    GameStream,
    /// VNC.
    Vnc,
    /// SPICE (story 10, task 3d, row F4).
    Spice,
    Rdp,
    /// A virtual machine on an Incus server, picked from the VM list.
    Incus,
}

/// One manually added remote PC.
pub struct WelcomeRemote {
    /// Which kind of remote this is (plan 2).
    pub kind: WelcomeRemoteKind,
    /// Hostname or IP (trimmed, never empty).
    pub host: String,
    /// Port for this kind.
    pub port: u16,
    /// The Incus VM identity (remote, project, instance) for
    /// [`WelcomeRemoteKind::Incus`]; `None` for every other kind.
    pub incus: Option<pouncelot_config::SpiceIncusConfig>,
}

/// What the user asked the footer buttons to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WelcomeAction {
    /// Nothing clicked this frame.
    None,
    /// "Save and start".
    Start,
    /// "Skip for now".
    Skip,
}

/// Model + render state for the first-run welcome screen.
pub struct WelcomeScreen {
    open: bool,
    /// See `SettingsPanel::raise_pending`: Foreground + raise on open, so
    /// combo popups draw above the screen.
    raise_pending: bool,
    picker: PickerCache,
    /// The Incus VM list, asked when the user picks the Incus kind. Own
    /// one list for the whole screen; the lister only runs once a kind is
    /// chosen, so a fake lister can be put in before that in tests.
    pub(crate) incus_picker: IncusPicker,
    /// Card rows in picker order.
    pub rows: Vec<WelcomeRow>,
    /// Remotes added through the host/port row and the VM list.
    pub remotes: Vec<WelcomeRemote>,
    host_buf: String,
    port_buf: u16,
    /// The kind selected in the add-remote row (plan 2).
    remote_kind: WelcomeRemoteKind,
    /// The VM highlighted in the Incus list: remote, project, instance.
    selected_vm: Option<(String, String, String)>,
    /// The kind the port buffer last followed. Incus has no port, so the
    /// buffer keeps belonging to the kind it had before Incus was picked;
    /// VNC -> Incus -> RDP then gives the same port as VNC -> RDP.
    port_owner: WelcomeRemoteKind,
    status: Option<Result<(), String>>,
    saving: bool,
    /// K3: raised whenever the card rows change (a discovery sync adds,
    /// removes or reorders rows, a remote is added or removed), so a
    /// clipboard paste in flight is dropped instead of landing in another
    /// row's field. Part of the clipboard token.
    rows_generation: u64,
}

impl Default for WelcomeScreen {
    fn default() -> Self {
        Self {
            open: false,
            raise_pending: false,
            picker: PickerCache::default(),
            incus_picker: IncusPicker::default(),
            rows: Vec::new(),
            remotes: Vec::new(),
            host_buf: String::new(),
            port_buf: DEFAULT_GAMESTREAM_PORT,
            remote_kind: WelcomeRemoteKind::default(),
            selected_vm: None,
            port_owner: WelcomeRemoteKind::default(),
            status: None,
            saving: false,
            rows_generation: 0,
        }
    }
}

impl WelcomeScreen {
    /// Show the screen and kick off device discovery.
    pub fn open(&mut self) {
        self.open = true;
        self.raise_pending = true;
        self.picker.refresh(Vec::new());
    }

    /// True while the screen should be drawn and driven.
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// Hide the screen. A list still in flight is dropped with it.
    pub fn close(&mut self) {
        self.open = false;
        self.incus_picker.close();
    }

    /// Restart device discovery (the "Refresh" button).
    pub fn refresh(&mut self) {
        self.picker.refresh(Vec::new());
    }

    /// Forget a card discovery in flight, so that a test picture does not
    /// show this computer's devices.
    #[cfg(test)]
    pub(crate) fn refresh_without_cards(&mut self) {
        self.picker = PickerCache::default();
    }

    /// K3: the card-rows counter for the clipboard paste token.
    pub fn rows_generation(&self) -> u64 {
        self.rows_generation
    }

    /// True while device discovery is running.
    pub fn is_loading(&self) -> bool {
        self.picker.loading
    }

    /// Apply a pending discovery reply, if one arrived. Returns true when
    /// the Incus VM list arrived this call, so the caller can repaint.
    pub fn poll(&mut self) -> bool {
        if self.picker.poll() {
            let cards = self.picker.cards.clone();
            self.sync_rows(&cards);
        }
        // The list reply marks the VMs that are already remotes; the
        // devices come from the remotes themselves, never from a config.
        let incus_devices = self.incus_devices();
        self.incus_picker.poll(&incus_devices)
    }

    /// The Incus remotes as config devices, for `IncusPicker::mark_added`.
    fn incus_devices(&self) -> Vec<ConfigDevice> {
        self.remotes
            .iter()
            .filter_map(|remote| {
                let incus = remote.incus.as_ref()?;
                let mut device = ConfigDevice::with_defaults(&remote.host, "");
                device
                    .spice
                    .get_or_insert_with(pouncelot_config::SpiceConfig::default)
                    .incus = Some(incus.clone());
                Some(device)
            })
            .collect()
    }

    /// Rebuild rows in card order. A row whose by-id already existed keeps
    /// its tick state and edited name; new rows tick when connected and get
    /// a unique default name.
    pub fn sync_rows(&mut self, cards: &[device_manager::CaptureCandidate]) {
        let mut rebuilt: Vec<WelcomeRow> = Vec::with_capacity(cards.len());
        let mut names: Vec<String> = Vec::with_capacity(cards.len());
        for card in cards {
            let previous = self.rows.iter().find(|row| row.by_id == card.by_id);
            let (ticked, name) = match previous {
                Some(row) => (row.ticked, row.name.clone()),
                None => (
                    card.connected,
                    device_manager::default_source_name(&card.display_name, &names),
                ),
            };
            names.push(name.clone());
            rebuilt.push(WelcomeRow {
                by_id: card.by_id.clone(),
                display_name: card.display_name.clone(),
                connected: card.connected,
                ticked,
                name,
            });
        }
        // K3: rows added, removed or reordered — a paste in flight must not
        // land in another row's field. A rebuild that keeps the same rows
        // in the same order changes nothing structural.
        let structure_changed = rebuilt.len() != self.rows.len()
            || rebuilt
                .iter()
                .zip(self.rows.iter())
                .any(|(a, b)| a.by_id != b.by_id);
        self.rows = rebuilt;
        if structure_changed {
            self.rows_generation = self.rows_generation.wrapping_add(1);
        }
    }

    /// Turn the host buffer into a remote entry. Returns false (and keeps
    /// the buffer) when the trimmed host is empty, or when the selected kind
    /// is Incus: an Incus remote names a VM on a server and comes from the
    /// VM list ([`Self::add_incus_vm`]), never from the host/port row.
    pub fn add_remote(&mut self) -> bool {
        if self.remote_kind == WelcomeRemoteKind::Incus {
            return false;
        }
        let host = self.host_buf.trim();
        if host.is_empty() || pouncelot_config::host_check::host_problem(host).is_some() {
            return false;
        }
        self.remotes.push(WelcomeRemote {
            kind: self.remote_kind,
            host: host.to_string(),
            port: self.port_buf,
            incus: None,
        });
        self.host_buf.clear();
        // K3: a new row — a paste in flight belongs to the rows it asked in.
        self.rows_generation = self.rows_generation.wrapping_add(1);
        true
    }

    /// Add the listed VM as an Incus remote. Refused (false, nothing added)
    /// when the VM is not in the current list or is already a remote; the
    /// list marks it as added either way.
    pub fn add_incus_vm(&mut self, remote: &str, project: &str, instance: &str) -> bool {
        if !self.vm_addable(remote, project, instance) {
            return false;
        }
        self.remotes.push(WelcomeRemote {
            kind: WelcomeRemoteKind::Incus,
            // The instance name reads best in the row; Incus has no port.
            host: instance.to_string(),
            port: 0,
            incus: Some(pouncelot_config::SpiceIncusConfig {
                remote: remote.to_string(),
                project: project.to_string(),
                instance: instance.to_string(),
            }),
        });
        // The list row shows the VM as added from now on.
        let devices = self.incus_devices();
        self.incus_picker.mark_added(&devices);
        // K3: a new row — a paste in flight belongs to the rows it asked in.
        self.rows_generation = self.rows_generation.wrapping_add(1);
        true
    }

    /// The VM is in the current list and is not a remote yet.
    fn vm_addable(&self, remote: &str, project: &str, instance: &str) -> bool {
        self.incus_picker.rows().iter().any(|row| {
            matches!(row, PickerRow::Vm { remote: r, project: p, instance: i, added_as: None, .. }
                if r == remote && p == project && i == instance)
        })
    }

    /// Drop the remote at `index`; out-of-range indices are a no-op.
    pub fn remove_remote(&mut self, index: usize) {
        if index < self.remotes.len() {
            self.remotes.remove(index);
            // The VM is pickable again once its remote is gone.
            let devices = self.incus_devices();
            self.incus_picker.mark_added(&devices);
            // K3: a row went away — the rows under it shifted up.
            self.rows_generation = self.rows_generation.wrapping_add(1);
        }
    }

    /// Change the kind selected in the add-remote row (plan C2). A port
    /// still at the old kind's default follows to the new kind's default;
    /// an edited port is kept but clamped into the new kind's range.
    /// Incus has no port: picking it leaves the buffer alone (and still
    /// belonging to the kind before it), and asks the Incus list — but only
    /// when there is no list and no message yet, the rule the settings add
    /// chooser uses.
    pub fn set_remote_kind(&mut self, kind: WelcomeRemoteKind) {
        if self.remote_kind == kind {
            return;
        }
        if kind == WelcomeRemoteKind::Incus {
            self.remote_kind = kind;
            if self.incus_picker.rows().is_empty() && self.incus_picker.message().is_none() {
                self.incus_picker.refresh();
            }
            return;
        }
        if default_port_for(self.port_owner) == Some(self.port_buf) {
            if let Some(default) = default_port_for(kind) {
                self.port_buf = default;
            }
        }
        let (min, max) = port_range_for(kind);
        self.port_buf = self.port_buf.clamp(min, max);
        self.port_owner = kind;
        self.remote_kind = kind;
    }

    /// True when there is at least one source to save and no save is running.
    pub fn can_start(&self) -> bool {
        !self.saving && (self.rows.iter().any(|row| row.ticked) || !self.remotes.is_empty())
    }

    /// Build the config to save: `base` with `devices` replaced by the
    /// ticked cards (in order) followed by the added remotes. Names are
    /// unique; a blank edited name falls back to the picker's display name.
    pub fn build_config(&self, base: &AppConfig) -> AppConfig {
        let mut config = base.clone();
        let mut devices: Vec<ConfigDevice> = Vec::new();
        let mut names: Vec<String> = Vec::new();
        for row in self.rows.iter().filter(|row| row.ticked) {
            let trimmed = row.name.trim();
            let source = if trimmed.is_empty() {
                row.display_name.as_str()
            } else {
                trimmed
            };
            let name = device_manager::default_source_name(source, &names);
            names.push(name.clone());
            devices.push(ConfigDevice::with_defaults(&name, &row.by_id));
        }
        for remote in self.remotes.iter() {
            let device = match remote.kind {
                WelcomeRemoteKind::GameStream => {
                    new_remote_source(&remote.host, remote.port, &names)
                }
                WelcomeRemoteKind::Vnc => new_vnc_source(&remote.host, remote.port, &names),
                WelcomeRemoteKind::Spice => new_spice_source(&remote.host, remote.port, &names),
                WelcomeRemoteKind::Rdp => new_rdp_source(&remote.host, remote.port, &names),
                WelcomeRemoteKind::Incus => match remote.incus.as_ref() {
                    Some(incus) => {
                        new_incus_source(&incus.remote, &incus.project, &incus.instance, &names)
                    }
                    None => None,
                },
            };
            if let Some(device) = device {
                names.push(device.name.clone());
                devices.push(device);
            }
        }
        config.devices = devices;
        config
    }

    /// Mark a save as in flight (disables the footer buttons).
    pub fn set_saving(&mut self) {
        self.saving = true;
        self.status = None;
    }

    /// Record the outcome of a save.
    pub fn on_save_result(&mut self, result: Result<(), String>) {
        self.saving = false;
        self.status = Some(result);
    }

    /// True while a save is in flight.
    pub fn is_saving(&self) -> bool {
        self.saving
    }

    /// Draw the screen when open; returns the footer action (always
    /// [`WelcomeAction::None`] while closed).
    pub fn render(&mut self, ctx: &egui::Context) -> WelcomeAction {
        if !self.open {
            return WelcomeAction::None;
        }
        let mut action = WelcomeAction::None;
        let viewport = ctx.content_rect();

        // Dim everything behind the modal; click_and_drag swallows input.
        let backdrop = egui::Area::new(egui::Id::unique("welcome-backdrop"))
            .order(Order::Foreground)
            .fixed_pos(viewport.min)
            .show(ctx, |ui| {
                let (rect, _) = ui.allocate_exact_size(viewport.size(), Sense::click_and_drag());
                ui.painter().rect_filled(rect, 0.0, BACKDROP);
            });
        // egui raises a pressed Area to the top of its Order: a click on the
        // backdrop would cover the panel (same Order) and lock it under the
        // dim. Put the panel back on top.
        let backdrop_layer = backdrop.response.layer_id;
        if ctx.memory(|m| m.areas().top_layer_id(Order::Foreground)) == Some(backdrop_layer) {
            ctx.move_to_top(egui::LayerId::new(Order::Foreground, egui::Id::unique("welcome-panel")));
        }

        if std::mem::take(&mut self.raise_pending) {
            ctx.move_to_top(egui::LayerId::new(Order::Foreground, egui::Id::unique("welcome-backdrop")));
            ctx.move_to_top(egui::LayerId::new(Order::Foreground, egui::Id::unique("welcome-panel")));
        }
        egui::Area::new(egui::Id::unique("welcome-panel"))
            .order(Order::Foreground)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(FRAME_FILL)
                    .corner_radius(CornerRadius::same(FRAME_CORNER_RADIUS))
                    .inner_margin(Margin::same(FRAME_PADDING))
                    .show(ui, |ui| {
                        // The size depends on the window only, never on the
                        // content.
                        let edge = 2.0 * (f32::from(FRAME_PADDING) + FRAME_MARGIN);
                        let size = Vec2::new(
                            FRAME_W.min(viewport.width() - edge).max(1.0),
                            FRAME_H.min(viewport.height() - edge).max(1.0),
                        );
                        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
                        // Body on top, footer pinned to the bottom edge.
                        let footer_h: f32 = if size.x < NARROW_FOOTER_W { 96.0 } else { 64.0 };
                        let footer_h = footer_h.min(size.y);
                        let body_rect = egui::Rect::from_min_max(
                            rect.min,
                            egui::pos2(rect.max.x, rect.max.y - footer_h),
                        );
                        let footer_rect = egui::Rect::from_min_max(
                            egui::pos2(rect.min.x, rect.max.y - footer_h),
                            rect.max,
                        );
                        let mut body = ui.new_child(egui::UiBuilder::new().max_rect(body_rect));
                        body.set_clip_rect(body_rect);
                        egui::ScrollArea::vertical()
                            .id_salt("welcome-body")
                            .auto_shrink([false, false])
                            .show(&mut body, |ui| self.render_body(ui));
                        let mut footer = ui.new_child(egui::UiBuilder::new().max_rect(footer_rect));
                        footer.set_clip_rect(footer_rect);
                        self.render_footer(&mut footer, &mut action);
                    });
            });

        action
    }

    /// The screen contents inside the fixed frame rect.
    fn render_body(&mut self, ui: &mut egui::Ui) {
        // This screen is fixed-size (no window scale), so scale 1.0.
        crate::settings_sections::apply_form_style(ui, 1.0);
        // The icon texture is decoded and uploaded once per egui context and
        // cached there (see `crate::cats::embedded_texture`); a decode failure
        // logs one warning per context and the heading is drawn without it.
        ui.horizontal(|ui| {
            if let Some(icon) = crate::cats::embedded_texture(
                ui.ctx(),
                "pouncelot-welcome-icon",
                ICON_PNG,
                egui::TextureOptions::default(),
            ) {
                ui.add(egui::Image::from_texture(&icon).fit_to_exact_size(Vec2::splat(ICON_SIZE)));
                ui.add_space(12.0);
            }
            ui.vertical(|ui| {
                ui.label(RichText::new("Welcome to Pouncelot").heading().size(26.0).strong());
                ui.add_space(2.0);
                ui.label(
                    RichText::new("Every machine, one window.")
                        .size(16.0)
                        .color(TAGLINE_COLOR),
                );
                ui.add_space(6.0);
                ui.label(
                    "No configuration file yet. Pick the capture cards and remote machines you \
                     want as sources; you can change everything later with F12.",
                );
            });
        });
        ui.add_space(14.0);

        // ---- Capture cards -------------------------------------------
        ui.horizontal(|ui| {
            ui.label(RichText::new("Capture cards").strong().size(18.0));
            if ui.button("Refresh").clicked() {
                self.refresh();
            }
            if self.picker.loading {
                ui.label(RichText::new("Looking for cards…").weak());
            }
        });
        ui.add_space(4.0);
        if self.rows.is_empty() && !self.picker.loading {
            ui.label(RichText::new("No capture cards found").weak());
        } else {
            egui::ScrollArea::vertical()
                .id_salt("welcome-card-list")
                .max_height(240.0)
                .show(ui, |ui| {
                    for row in self.rows.iter_mut() {
                        ui.horizontal_wrapped(|ui| {
                            ui.checkbox(&mut row.ticked, "");
                            let (rect, _) =
                                ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                            let dot = if row.connected {
                                DOT_CONNECTED
                            } else {
                                DOT_DISCONNECTED
                            };
                            ui.painter().circle_filled(rect.center(), 5.0, dot);
                            ui.add_space(4.0);
                            ui.add(
                                crate::egui_look::text_field(
                                    egui::TextEdit::singleline(&mut row.name)
                                        .hint_text("source name")
                                        .desired_width(260.0),
                                ),
                            );
                            let tail = row.by_id.rsplit('/').next().unwrap_or(row.by_id.as_str());
                            ui.label(RichText::new(tail).weak().monospace());
                        });
                    }
                });
        }
        ui.add_space(14.0);

        // ---- Remote PCs ----------------------------------------------
        ui.label(
            RichText::new("Remote machines")
                .strong()
                .size(18.0),
        );
        ui.horizontal_wrapped(|ui| {
            crate::settings_sections::combo_box("welcome-remote-kind-combo", 1.0)
                .selected_text(remote_kind_label(self.remote_kind))
                .show_ui(ui, |ui| {
                    for kind in remote_kinds() {
                        if ui
                            .selectable_label(self.remote_kind == kind, remote_kind_label(kind))
                            .clicked()
                        {
                            self.set_remote_kind(kind);
                        }
                    }
                });
            // An Incus VM is picked from a list: it has no address to type.
            if self.remote_kind == WelcomeRemoteKind::Incus {
                return;
            }
            ui.add(
                crate::egui_look::text_field(
                    egui::TextEdit::singleline(&mut self.host_buf)
                        .id(egui::Id::unique(HOST_FIELD))
                        .hint_text("host or IP")
                        .desired_width(300.0),
                ),
            );
            let (min, max) = port_range_for(self.remote_kind);
            ui.add(egui::DragValue::new(&mut self.port_buf).range(min..=max));
            if ui.button("Add").clicked() {
                self.add_remote();
            }
        });
        if self.remote_kind == WelcomeRemoteKind::Incus {
            self.render_vm_picker(ui);
        } else {
            let typing = ui.memory(|m| m.has_focus(egui::Id::unique(HOST_FIELD)));
            crate::settings_sections::host_problem_line(ui, 1.0, &self.host_buf, typing);
        }
        let mut remove_index = None;
        for (index, remote) in self.remotes.iter().enumerate() {
            ui.horizontal_wrapped(|ui| {
                ui.label(remote_row_text(remote));
                if ui.button("Remove").clicked() {
                    remove_index = Some(index);
                }
            });
        }
        if let Some(index) = remove_index {
            self.remove_remote(index);
        }

    }

    /// The Incus VM list of the settings and the button that adds the
    /// highlighted VM. Nothing here waits for a server.
    fn render_vm_picker(&mut self, ui: &mut egui::Ui) {
        let click = incus_list::show(
            ui,
            1.0,
            &self.incus_picker,
            self.selected_vm.as_ref(),
            AddedSuffix::AlreadyAdded,
            VM_LIST_HEIGHT,
        );
        match click {
            Some(IncusListClick::SelectVm(remote, project, instance)) => {
                self.selected_vm = Some((remote, project, instance));
            }
            Some(IncusListClick::Refresh) => self.incus_picker.refresh(),
            None => {}
        }
        let can_add = self
            .selected_vm
            .as_ref()
            .is_some_and(|(remote, project, instance)| self.vm_addable(remote, project, instance));
        if ui.add_enabled(can_add, egui::Button::new("Add")).clicked() {
            if let Some((remote, project, instance)) = self.selected_vm.take() {
                self.add_incus_vm(&remote, &project, &instance);
            }
        }
    }

    /// Status line and the two buttons, pinned to the bottom of the frame.
    fn render_footer(&mut self, ui: &mut egui::Ui, action: &mut WelcomeAction) {
        crate::settings_sections::apply_form_style(ui, 1.0);
        ui.separator();
        if self.saving {
            ui.label(RichText::new("Saving…"));
        } else if let Some(Err(message)) = self.status.as_ref() {
            ui.colored_label(STATUS_ERROR, message.as_str());
        }
        let hint = RichText::new("Skip runs without sources and writes nothing; press F12 later.")
            .size(16.0)
            .weak();
        let narrow = ui.available_width() < NARROW_FOOTER_W;
        if narrow {
            ui.label(hint.clone());
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui
                .add_enabled(self.can_start(), egui::Button::new("Save and start"))
                .clicked()
            {
                *action = WelcomeAction::Start;
            }
            if ui.add_enabled(!self.saving, egui::Button::new("Skip for now")).clicked() {
                *action = WelcomeAction::Skip;
            }
            if !narrow {
                ui.label(hint);
            }
        });
    }
}

#[cfg(test)]
#[path = "welcome_incus_tests.rs"]
mod incus_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::incus_picker::fake_listing;
    use device_manager::CaptureCandidate;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    /// A welcome screen whose Incus list is a fake (one VM `app` on the
    /// server `lab`, built by `incus_picker::fake_listing`): the lister
    /// only runs when a kind is chosen, so every test that picks Incus
    /// puts one of these in first — never the real Incus client settings.
    fn fake_incus_screen() -> WelcomeScreen {
        let mut screen = WelcomeScreen::default();
        screen.incus_picker = IncusPicker::with_lister(Arc::new(fake_listing));
        screen
    }

    /// Poll until the fake Incus list arrives (or fail after five seconds).
    fn wait_for_incus(screen: &mut WelcomeScreen) {
        let end = Instant::now() + Duration::from_secs(5);
        while !screen.poll() {
            assert!(Instant::now() < end, "the fake Incus list never arrived");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// The `added_as` mark of the first VM row, if there is one.
    fn incus_added_as(screen: &WelcomeScreen) -> Option<Option<usize>> {
        screen.incus_picker.rows().iter().find_map(|row| match row {
            PickerRow::Vm { added_as, .. } => Some(*added_as),
            PickerRow::Note { .. } => None,
        })
    }

    fn candidate(by_id: &str, display_name: &str, connected: bool) -> CaptureCandidate {
        CaptureCandidate {
            by_id: by_id.to_string(),
            display_name: display_name.to_string(),
            video_node: None,
            connected,
            configured_as: None,
        }
    }

    fn screen_with(cards: &[CaptureCandidate]) -> WelcomeScreen {
        let mut screen = WelcomeScreen::default();
        screen.sync_rows(cards);
        screen
    }

    #[test]
    fn sync_rows_keeps_selection_and_ticks_new_connected_cards() {
        let first = [
            candidate("/dev/v4l/by-id/aaaa", "Card A", true),
            candidate("/dev/v4l/by-id/bbbb", "Card B", false),
        ];
        let mut screen = screen_with(&first);
        assert_eq!(screen.rows.len(), 2);
        assert!(screen.rows[0].ticked, "connected card starts ticked");
        assert!(!screen.rows[1].ticked, "disconnected card starts unticked");

        // User edits and re-picks after a refresh.
        screen.rows[0].name = "My Card".to_string();
        screen.rows[1].ticked = true;
        let second = [
            first[0].clone(),
            first[1].clone(),
            candidate("/dev/v4l/by-id/cccc", "Card C", true),
            candidate("/dev/v4l/by-id/dddd", "Card D", false),
        ];
        screen.sync_rows(&second);
        assert_eq!(screen.rows.len(), 4);
        assert_eq!(screen.rows[0].name, "My Card");
        assert!(screen.rows[0].ticked);
        assert!(screen.rows[1].ticked, "user tick survives refresh");
        assert!(screen.rows[2].ticked, "new connected card ticks");
        assert_eq!(screen.rows[2].name, "Card C");
        assert!(!screen.rows[3].ticked, "new disconnected card stays off");
    }

    #[test]
    fn sync_rows_gives_duplicate_display_names_unique_names() {
        let cards = [
            candidate("/dev/v4l/by-id/aaaa", "Dup", true),
            candidate("/dev/v4l/by-id/bbbb", "Dup", true),
        ];
        let screen = screen_with(&cards);
        assert_eq!(screen.rows[0].name, "Dup");
        assert_eq!(screen.rows[1].name, "Dup (2)");
    }

    #[test]
    fn add_remote_rejects_blank_host_and_trims() {
        let mut screen = WelcomeScreen::default();
        screen.host_buf = "   ".to_string();
        assert!(!screen.add_remote());
        assert!(screen.remotes.is_empty());
        assert_eq!(screen.host_buf, "   ", "failed add keeps the buffer");

        screen.host_buf = "  pc.local ".to_string();
        screen.port_buf = 47990;
        assert!(screen.add_remote());
        assert_eq!(screen.remotes.len(), 1);
        assert_eq!(screen.remotes[0].host, "pc.local");
        assert_eq!(screen.remotes[0].port, 47990);
        assert!(screen.host_buf.is_empty());
    }

    #[test]
    fn remove_remote_out_of_range_is_a_noop() {
        let mut screen = WelcomeScreen::default();
        screen.host_buf = "pc.local".to_string();
        assert!(screen.add_remote());
        screen.remove_remote(5);
        assert_eq!(screen.remotes.len(), 1);
        screen.remove_remote(0);
        assert!(screen.remotes.is_empty());
    }

    #[test]
    fn can_start_needs_a_choice_and_is_false_while_saving() {
        let mut screen = WelcomeScreen::default();
        assert!(!screen.can_start());

        screen.sync_rows(&[candidate("/dev/v4l/by-id/aaaa", "Card A", false)]);
        assert!(!screen.can_start(), "unticked rows do not count");
        screen.rows[0].ticked = true;
        assert!(screen.can_start());

        screen.set_saving();
        assert!(!screen.can_start());
        screen.on_save_result(Ok(()));
        assert!(screen.can_start());

        // Remotes alone are enough.
        let mut remote_only = WelcomeScreen::default();
        remote_only.host_buf = "pc.local".to_string();
        assert!(remote_only.add_remote());
        assert!(remote_only.can_start());
    }

    #[test]
    fn build_config_replaces_devices_and_keeps_base_settings() {
        let base = AppConfig::default();
        let cards = [
            candidate("/dev/v4l/by-id/aaaa", "Card A", true),
            candidate("/dev/v4l/by-id/bbbb", "Card B", false),
            candidate("/dev/v4l/by-id/cccc", "Card C", true),
        ];
        let mut screen = screen_with(&cards);
        screen.rows[0].name = "  ".to_string(); // blank -> display_name
        screen.host_buf = "pc.local".to_string();
        assert!(screen.add_remote());

        let config = screen.build_config(&base);
        assert_eq!(config.input.settings_key, base.input.settings_key);
        assert_eq!(config.devices.len(), 3);
        // Unticked row is skipped; order follows the card list.
        assert_eq!(config.devices[0].name, "Card A");
        assert_eq!(config.devices[0].by_id, "/dev/v4l/by-id/aaaa");
        assert_eq!(config.devices[1].name, "Card C");
        assert_eq!(config.devices[1].by_id, "/dev/v4l/by-id/cccc");
        // Nobody chose a frame rate, so none is saved.
        assert!(config.devices.iter().all(|device| device.target_fps.is_none()));
        assert_eq!(config.devices[2].by_id, "");
        let gamestream = config.devices[2].gamestream.as_ref().expect("gamestream block");
        assert_eq!(gamestream.host, "pc.local");
        assert_eq!(gamestream.port, DEFAULT_GAMESTREAM_PORT);

        // Duplicate display names stay unique in the built config too.
        let dupes = [
            candidate("/dev/v4l/by-id/eeee", "Dup", true),
            candidate("/dev/v4l/by-id/ffff", "Dup", true),
        ];
        let config = screen_with(&dupes).build_config(&base);
        assert_eq!(config.devices[0].name, "Dup");
        assert_eq!(config.devices[1].name, "Dup (2)");
    }

    #[test]
    fn build_config_output_validates_with_one_card_and_one_remote() {
        let cards = [candidate("/dev/v4l/by-id/aaaa", "Card A", true)];
        let mut screen = screen_with(&cards);
        screen.host_buf = "pc.local".to_string();
        assert!(screen.add_remote());

        let config = screen.build_config(&AppConfig::default());
        let errors: Vec<String> = config.validate_all().into_iter().map(|e| e.path).collect();
        assert!(errors.is_empty(), "welcome output must validate: {errors:?}");
    }

    /// C1/F4: kind VNC or SPICE, host typed, Add → the matching block that
    /// passes `validate_all`; a blank host is refused and the buffer is kept.
    /// F4 (story 10, task 3d): the SPICE block carries the 5900 default port.
    #[test]
    fn add_remote_builds_the_matching_block_that_validates() {
        // (name, kind, host, default port)
        let rows: &[(&str, WelcomeRemoteKind, &str, u16)] = &[
            ("VNC", WelcomeRemoteKind::Vnc, "vnc.local", DEFAULT_VNC_PORT),
            ("SPICE", WelcomeRemoteKind::Spice, "spice.local", DEFAULT_SPICE_PORT),
        ];
        for (name, kind, host, default_port) in rows {
            let mut screen = WelcomeScreen::default();
            screen.set_remote_kind(*kind);

            // A blank host is refused and the buffer is kept (C1 error path).
            screen.host_buf = "   ".to_string();
            assert!(!screen.add_remote(), "{name}: a blank host is refused");
            assert!(screen.remotes.is_empty(), "{name}: nothing was added");
            assert_eq!(screen.host_buf, "   ", "{name}: the buffer is kept");

            screen.host_buf = host.to_string();
            assert!(screen.add_remote(), "{name}: the host is added");
            assert_eq!(screen.remotes.len(), 1, "{name}: one remote");
            assert_eq!(screen.remotes[0].kind, *kind, "{name}: the kind is recorded");
            assert_eq!(screen.remotes[0].host, *host, "{name}: the host is recorded");
            // The default port followed the kind.
            assert_eq!(screen.remotes[0].port, *default_port, "{name}: the default port followed the kind");

            let config = screen.build_config(&AppConfig::default());
            assert_eq!(config.devices.len(), 1, "{name}: one device");
            let device = &config.devices[0];
            assert!(device.gamestream.is_none(), "{name}: no gamestream block");
            match kind {
                WelcomeRemoteKind::Vnc => {
                    let vnc = device.vnc.as_ref().expect("vnc block");
                    assert_eq!(vnc.host, *host, "{name}: the vnc block carries the host");
                    assert_eq!(vnc.port, *default_port, "{name}: the vnc block carries the default port");
                    assert!(device.spice.is_none(), "{name}: no spice block");
                }
                WelcomeRemoteKind::Spice => {
                    let spice = device.spice.as_ref().expect("spice block");
                    assert_eq!(spice.host, *host, "{name}: the spice block carries the host");
                    assert_eq!(spice.port, Some(*default_port), "{name}: the spice block carries the default port");
                    assert!(device.vnc.is_none(), "{name}: no vnc block");
                }
                _ => unreachable!("the table only lists VNC and SPICE"),
            }
            let errors: Vec<String> = config.validate_all().into_iter().map(|e| e.path).collect();
            assert!(errors.is_empty(), "{name}: welcome output must validate: {errors:?}");
        }
    }

    /// Choosing Incus asks the list once; picking another kind and back
    /// does not ask again while the list is there.
    #[test]
    fn choosing_incus_asks_the_list_once() {
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&calls);
        let mut screen = WelcomeScreen::default();
        screen.incus_picker = IncusPicker::with_lister(Arc::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
            fake_listing()
        }));
        assert!(!screen.incus_picker.is_loading());

        screen.set_remote_kind(WelcomeRemoteKind::Incus);
        assert!(screen.incus_picker.is_loading(), "choosing Incus starts the list");
        wait_for_incus(&mut screen);
        assert!(!screen.incus_picker.is_loading());
        assert_eq!(screen.incus_picker.rows().len(), 1);

        // The list is already there, so picking Incus again does not ask.
        screen.set_remote_kind(WelcomeRemoteKind::Vnc);
        screen.set_remote_kind(WelcomeRemoteKind::Incus);
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(calls.load(Ordering::SeqCst), 1, "the list is asked once");
        assert_eq!(screen.incus_picker.rows().len(), 1);
    }

    /// A listed VM is added as an Incus remote and marked as added in the
    /// list; the same VM again and an unlisted VM are refused.
    #[test]
    fn add_incus_vm_adds_once_and_refuses_the_rest() {
        let mut screen = fake_incus_screen();
        screen.set_remote_kind(WelcomeRemoteKind::Incus);
        wait_for_incus(&mut screen);
        assert_eq!(incus_added_as(&screen), Some(None));

        let generation = screen.rows_generation();
        assert!(screen.add_incus_vm("lab", "default", "app"));
        assert_eq!(screen.remotes.len(), 1);
        let remote = &screen.remotes[0];
        assert_eq!(remote.kind, WelcomeRemoteKind::Incus);
        assert_eq!(remote.host, "app", "the instance name reads best in the row");
        assert_eq!(remote.port, 0, "Incus has no port");
        assert_eq!(
            remote.incus.as_ref().expect("incus identity"),
            &pouncelot_config::SpiceIncusConfig {
                remote: "lab".to_string(),
                project: "default".to_string(),
                instance: "app".to_string(),
            }
        );
        assert_eq!(screen.rows_generation(), generation.wrapping_add(1));
        assert_eq!(incus_added_as(&screen), Some(Some(0)), "the list row is marked");

        // The same VM again is refused; unlisted VMs are refused too.
        assert!(!screen.add_incus_vm("lab", "default", "app"));
        assert!(!screen.add_incus_vm("lab", "default", "other"));
        assert!(!screen.add_incus_vm("elsewhere", "default", "app"));
        assert_eq!(screen.remotes.len(), 1);
    }

    /// Removing the remote makes the VM pickable again, and it can be added
    /// once more.
    #[test]
    fn remove_remote_marks_the_incus_vm_pickable_again() {
        let mut screen = fake_incus_screen();
        screen.set_remote_kind(WelcomeRemoteKind::Incus);
        wait_for_incus(&mut screen);
        assert!(screen.add_incus_vm("lab", "default", "app"));
        assert_eq!(incus_added_as(&screen), Some(Some(0)));

        let generation = screen.rows_generation();
        screen.remove_remote(0);
        assert!(screen.remotes.is_empty());
        assert_eq!(incus_added_as(&screen), Some(None), "the VM is pickable again");
        assert_eq!(screen.rows_generation(), generation.wrapping_add(1));
        assert!(screen.add_incus_vm("lab", "default", "app"));
    }

    /// The built config writes the Incus remote through `new_incus_source`,
    /// with a name unique against the other remotes, and it validates.
    #[test]
    fn build_config_writes_incus_sources_with_unique_names() {
        let mut screen = fake_incus_screen();
        screen.set_remote_kind(WelcomeRemoteKind::Incus);
        wait_for_incus(&mut screen);
        assert!(screen.add_incus_vm("lab", "default", "app"));
        // A GameStream remote on a host named like the VM keeps the names
        // unique in the built config.
        screen.set_remote_kind(WelcomeRemoteKind::GameStream);
        screen.host_buf = "app".to_string();
        assert!(screen.add_remote());

        let config = screen.build_config(&AppConfig::default());
        assert_eq!(config.devices.len(), 2);
        assert_eq!(config.devices[0].name, "app");
        let incus = config.devices[0]
            .spice
            .as_ref()
            .expect("spice block")
            .incus
            .as_ref()
            .expect("incus block");
        assert_eq!(incus.remote, "lab");
        assert_eq!(incus.project, "default");
        assert_eq!(incus.instance, "app");
        assert_eq!(config.devices[1].name, "app (2)");
        assert!(config.devices[1].gamestream.is_some());
        let errors: Vec<String> = config.validate_all().into_iter().map(|e| e.path).collect();
        assert!(errors.is_empty(), "welcome output must validate: {errors:?}");
    }

    /// "Save and start" never depends on the Incus list: a ticked card is
    /// enough while the list is still being fetched.
    #[test]
    fn save_and_start_never_depends_on_the_incus_list() {
        let mut screen = fake_incus_screen();
        screen.sync_rows(&[candidate("/dev/v4l/by-id/aaaa", "Card A", true)]);
        screen.set_remote_kind(WelcomeRemoteKind::Incus);
        assert!(screen.incus_picker.is_loading(), "the list is still being fetched");
        assert!(screen.can_start(), "a ticked card is enough while the list loads");
        assert!(!screen.is_saving());
    }

    /// Choosing Incus does not change the port: VNC -> Incus -> RDP gives
    /// the same port as VNC -> RDP, and the host/port row never adds an
    /// Incus remote.
    #[test]
    fn choosing_incus_leaves_the_port_for_the_next_kind() {
        let mut screen = fake_incus_screen();
        screen.set_remote_kind(WelcomeRemoteKind::Vnc);
        assert_eq!(screen.port_buf, DEFAULT_VNC_PORT);
        screen.set_remote_kind(WelcomeRemoteKind::Incus);
        wait_for_incus(&mut screen);
        assert_eq!(screen.port_buf, DEFAULT_VNC_PORT, "choosing Incus keeps the port");
        assert!(!screen.add_remote(), "the host/port row never adds an Incus remote");
        screen.set_remote_kind(WelcomeRemoteKind::Rdp);
        assert_eq!(screen.port_buf, crate::rdp_editor::DEFAULT_RDP_PORT);

        // The same path without Incus lands on the same port.
        let mut direct = WelcomeScreen::default();
        direct.set_remote_kind(WelcomeRemoteKind::Vnc);
        direct.set_remote_kind(WelcomeRemoteKind::Rdp);
        assert_eq!(direct.port_buf, screen.port_buf);
    }

    /// C2: the port follows the kind while it is still the old kind's
    /// default; an edited port is kept; the port is clamped into the new
    /// kind's range when the kind changes.
    #[test]
    fn port_follows_the_kind_and_is_clamped_on_change() {
        let mut screen = WelcomeScreen::default();
        // The default kind is GameStream and the port is its default.
        assert_eq!(screen.port_buf, DEFAULT_GAMESTREAM_PORT);

        // Switch to VNC while the port is still the GameStream default: the
        // port follows the kind.
        screen.set_remote_kind(WelcomeRemoteKind::Vnc);
        assert_eq!(screen.port_buf, DEFAULT_VNC_PORT);

        // Switch back: the port is the VNC default, so it follows again.
        screen.set_remote_kind(WelcomeRemoteKind::GameStream);
        assert_eq!(screen.port_buf, DEFAULT_GAMESTREAM_PORT);

        // An edited port is kept across a kind change.
        screen.port_buf = 1234;
        screen.set_remote_kind(WelcomeRemoteKind::Vnc);
        assert_eq!(screen.port_buf, 1234, "an edited port is kept");

        // Clamping: a port valid for VNC but below GameStream's minimum (6)
        // is clamped when the kind changes to GameStream.
        screen.port_buf = 3;
        assert_eq!(screen.remote_kind, WelcomeRemoteKind::Vnc);
        screen.set_remote_kind(WelcomeRemoteKind::GameStream);
        assert_eq!(screen.port_buf, 6, "clamped into the GameStream range");
    }

    /// C3: GameStream and VNC on one host get unique names and both blocks
    /// validate.
    #[test]
    fn same_host_twice_gets_unique_names() {
        let mut screen = WelcomeScreen::default();
        // GameStream to the host.
        screen.host_buf = "pc.local".to_string();
        assert!(screen.add_remote());
        // VNC to the same host.
        screen.set_remote_kind(WelcomeRemoteKind::Vnc);
        screen.host_buf = "pc.local".to_string();
        assert!(screen.add_remote());

        let config = screen.build_config(&AppConfig::default());
        assert_eq!(config.devices.len(), 2);
        assert_eq!(config.devices[0].name, "pc.local");
        assert_eq!(config.devices[1].name, "pc.local (2)");
        assert!(config.devices[0].gamestream.is_some());
        assert!(config.devices[1].vnc.is_some());
        let errors: Vec<String> = config.validate_all().into_iter().map(|e| e.path).collect();
        assert!(errors.is_empty(), "same host twice must validate: {errors:?}");
    }

    #[test]
    fn embedded_icon_decodes_to_128x128() {
        let image = crate::cats::decode_png(ICON_PNG).expect("the embedded icon must decode");
        assert_eq!(image.resolution(), [128, 128]);
        assert_eq!(image.pixels().len(), 128 * 128);
    }

    #[test]
    fn render_open_screen_does_not_panic() {
        let ctx = crate::egui_look::new_context();
        let mut screen = WelcomeScreen::default();
        screen.open();
        screen.sync_rows(&[candidate("/dev/v4l/by-id/aaaa", "Card A", true)]);
        screen.host_buf = "pc.local".to_string();
        let _ = screen.add_remote();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                Vec2::new(1920.0, 1080.0),
            )),
            ..Default::default()
        };
        let mut action = WelcomeAction::Start; // sentinel: render must overwrite
        screen.host_buf = "192..168.1.20".to_string();
        assert!(!screen.add_remote(), "a mistyped address is not added");
        // The first frame only measures the screen and paints nothing.
        let _ = crate::egui_look::run_frame(&ctx, input.clone(), |ui| {
            let _ = screen.render(ui.ctx());
        });
        let output = crate::egui_look::run_frame(&ctx, input, |ui| {
            action = screen.render(ui.ctx());
        });
        let texts = crate::settings_sections::painted_texts(&output);
        assert!(texts.iter().any(|(text, _)| text.contains("two dots")), "{texts:?}");
        for (text, size) in &texts {
            assert!(*size >= crate::settings_sections::MIN_TEXT_SIZE, "too small ({size}): {text}");
        }
        assert_eq!(action, WelcomeAction::None);

        // Closed screen renders nothing and stays None.
        screen.close();
        let mut action = WelcomeAction::Start;
        let _ = crate::egui_look::run_frame(&ctx, egui::RawInput::default(), |ui| {
            action = screen.render(ui.ctx());
        });
        assert_eq!(action, WelcomeAction::None);
    }
}