//! Remote PC (GameStream) editor for the settings panel: host and port, the
//! pairing status pill, in-app PIN pairing, the default app and the "apps in
//! F3" checklist (filled from the host's app list when it is reachable and
//! paired, free text otherwise), resolution, fps, bitrate and codec.
//!
//! Everything that touches the network or the identity directory runs on a
//! worker thread through a [`RemoteBackend`] and reports back over one mpsc
//! channel that [`RemoteEditor::poll`] drains with `try_recv` once per frame.
//! Nothing here blocks the winit render thread, and nothing probes per frame:
//! a status check starts when a source is selected and when the user presses
//! "Check" (or finishes pairing).
//!
//! Cancel and timeout never interrupt the worker: `gamestream_client::pair`
//! blocks on the network until the host answers. Each attempt carries a
//! generation number instead; cancelling or timing out bumps it, so whatever
//! the abandoned worker reports later is dropped. If the user still enters
//! the PIN on the host after cancelling, the worker finishes pairing and the
//! pinned certificate is saved, which the next "Check" shows as Paired.
//!
//! This module never touches the CH9329 / `input_forwarder` code.

use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::{Color32, CornerRadius, Stroke};
use gamestream_client::{ClientIdentity, HostProbe, HostStatus, HttpClient, PairOutcome};
use pouncelot_config::{ConfigDevice, GameStreamCodec, GameStreamConfig, TargetResolution};

use crate::overlay::{OVERLAY_TEXT, OVERLAY_TEXT_DIM};
use crate::source_editor::RESOLUTION_PRESETS;

/// How long a pairing attempt may wait for the PIN to be entered on the host.
pub const PAIR_TIMEOUT: Duration = Duration::from_secs(120);
/// Per-request timeout of the status check and app list.
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
/// FPS presets of the remote editor; anything else is "Custom".
const FPS_PRESETS: [u32; 3] = [30, 60, 120];

const ACCENT: Color32 = Color32::from_rgb(0, 210, 220);
const PAIRED_COLOR: Color32 = Color32::from_rgb(70, 200, 110);
const NOT_PAIRED_COLOR: Color32 = Color32::from_rgb(235, 170, 60);
const ERROR_COLOR: Color32 = Color32::from_rgb(240, 80, 80);

// ============================================================
// Backend: the blocking GameStream calls behind a trait
// ============================================================

/// The blocking GameStream operations the editor needs. Every method blocks;
/// the editor only calls them from worker threads. The production
/// implementation is [`GameStreamBackend`]; tests inject fakes.
pub trait RemoteBackend: std::fmt::Debug + Send + Sync + 'static {
    /// Reachability, pairing state and (when paired) the host's app titles.
    fn probe(&self, host: &str, port: u16) -> HostProbe;
    /// A fresh single-use pairing PIN.
    fn generate_pin(&self) -> Result<String, String>;
    /// Whether the host already trusts this client's pinned certificate.
    fn already_paired(&self, host: &str, port: u16) -> bool;
    /// Run the pairing exchange; `progress` receives status lines. On
    /// success the host certificate has been pinned (as in `pouncelot pair`).
    fn pair(
        &self,
        host: &str,
        port: u16,
        pin: &str,
        progress: &mut dyn FnMut(&str),
    ) -> Result<PairOutcome, String>;
    /// Delete the pinned certificate of `host`. `Ok(false)` when there was none.
    fn unpair(&self, host: &str) -> Result<bool, String>;
}

/// [`RemoteBackend`] over `gamestream_client`, mirroring `pouncelot pair`:
/// the identity and pinned host certificates live in
/// `<config dir>/pouncelot/gamestream`, and the host shows `$HOSTNAME` (else
/// `Pouncelot`) as the client name.
#[derive(Debug, Clone)]
pub struct GameStreamBackend {
    base_dir: Option<PathBuf>,
    device_name: String,
}

impl GameStreamBackend {
    /// Backend over an explicit identity directory (tests use a tempdir).
    pub fn new(base_dir: PathBuf, device_name: &str) -> Self {
        Self {
            base_dir: Some(base_dir),
            device_name: device_name.to_string(),
        }
    }

    /// Backend over the same directory and device name as the CLI flow.
    /// Without a config dir every call fails with an explanatory message.
    pub fn from_environment() -> Self {
        let base_dir = device_manager::app_paths::gamestream_dir();
        let hostname = std::env::var("HOSTNAME").unwrap_or_default();
        let device_name = if hostname.is_empty() { "Pouncelot".to_string() } else { hostname };
        Self { base_dir, device_name }
    }

    /// Load (or, on first use, create) the client identity. Creation
    /// generates an RSA key, which is why this only runs on worker threads.
    fn identity(&self) -> Result<ClientIdentity, String> {
        let Some(base_dir) = self.base_dir.as_ref() else {
            return Err(device_manager::app_paths::NO_CONFIG_DIR.to_string());
        };
        ClientIdentity::load_or_create(base_dir)
            .map_err(|e| format!("could not load the client identity from {}: {e}", base_dir.display()))
    }
}

impl RemoteBackend for GameStreamBackend {
    fn probe(&self, host: &str, port: u16) -> HostProbe {
        match self.identity() {
            Ok(identity) => gamestream_client::probe_host(&identity, host, port, PROBE_TIMEOUT),
            Err(reason) => HostProbe {
                status: HostStatus::Unreachable(reason),
                apps: Vec::new(),
            },
        }
    }

    fn generate_pin(&self) -> Result<String, String> {
        gamestream_client::generate_pin().map_err(|e| format!("could not generate a pairing PIN: {e}"))
    }

    fn already_paired(&self, host: &str, port: u16) -> bool {
        self.identity()
            .map(|identity| gamestream_client::already_paired(&identity, host, port))
            .unwrap_or(false)
    }

    fn pair(
        &self,
        host: &str,
        port: u16,
        pin: &str,
        progress: &mut dyn FnMut(&str),
    ) -> Result<PairOutcome, String> {
        let identity = self.identity()?;
        let client = HttpClient::new(&identity)
            .map_err(|e| format!("could not build the GameStream client: {e}"))?;
        gamestream_client::pair(&client, &identity, host, port, pin, &self.device_name, |line| {
            progress(line)
        })
        .map_err(|e| format!("pairing with {host} failed: {e}"))
    }

    fn unpair(&self, host: &str) -> Result<bool, String> {
        self.identity()?
            .forget_host(host)
            .map_err(|e| format!("could not remove the pinned certificate of {host}: {e}"))
    }
}

// ============================================================
// Editor state
// ============================================================

/// The status pill's state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StatusPill {
    /// Nothing checked yet for the current host/port (or they were edited).
    Unknown,
    /// A check is running on a worker thread.
    Checking,
    Paired,
    NotPaired,
    /// The host could not be asked; carries the reason.
    Unreachable(String),
}

/// The pairing flow's state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PairState {
    Idle,
    /// The worker is checking for an existing pairing and generating the PIN.
    Starting { since: Instant },
    /// The PIN is on screen; waiting for it to be entered on the host.
    AwaitingPin {
        pin: String,
        since: Instant,
        /// Last status line from the pairing exchange.
        progress: Option<String>,
    },
    Paired(PairOutcome),
    Cancelled,
    TimedOut,
    Failed(String),
    Unpairing,
    Unpaired,
}

impl PairState {
    /// A pairing or unpairing worker is running (disables the buttons).
    pub fn in_flight(&self) -> bool {
        matches!(self, Self::Starting { .. } | Self::AwaitingPin { .. } | Self::Unpairing)
    }
}

#[derive(Debug)]
enum Event {
    Probe { generation: u64, probe: HostProbe },
    PairPin { generation: u64, pin: String },
    PairProgress { generation: u64, line: String },
    PairDone { generation: u64, result: Result<PairOutcome, String> },
    Unpaired { generation: u64, result: Result<bool, String> },
}

/// The source (index, trimmed host, port) the editor state belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Bound {
    index: usize,
    host: String,
    port: u16,
}

/// Panel-owned UI and worker state of the Remote PC editor.
#[derive(Debug)]
pub struct RemoteEditor {
    backend: Arc<dyn RemoteBackend>,
    tx: Sender<Event>,
    rx: Receiver<Event>,
    bound: Option<Bound>,
    status: StatusPill,
    /// App titles of the host, in host order. Empty unless paired and
    /// reachable.
    apps: Vec<String>,
    probe_generation: u64,
    pair_generation: u64,
    pair: PairState,
    confirm_unpair: bool,
    timeout: Duration,
    /// Explicit "Custom" resolution/fps mode (a custom value may equal a
    /// preset and must not snap back to it mid-edit).
    custom_resolution: bool,
    custom_fps: bool,
    /// Free-text buffer of the F3 apps list (one app per line), used while
    /// the host's app list is unavailable.
    apps_text: String,
}

impl Default for RemoteEditor {
    fn default() -> Self {
        Self::with_backend(Arc::new(GameStreamBackend::from_environment()))
    }
}

impl RemoteEditor {
    pub fn with_backend(backend: Arc<dyn RemoteBackend>) -> Self {
        let (tx, rx) = channel();
        Self {
            backend,
            tx,
            rx,
            bound: None,
            status: StatusPill::Unknown,
            apps: Vec::new(),
            probe_generation: 0,
            pair_generation: 0,
            pair: PairState::Idle,
            confirm_unpair: false,
            timeout: PAIR_TIMEOUT,
            custom_resolution: false,
            custom_fps: false,
            apps_text: String::new(),
        }
    }

    /// Replace the pairing timeout (tests).
    pub fn set_timeout(&mut self, timeout: Duration) {
        self.timeout = timeout;
    }

    pub fn status(&self) -> &StatusPill {
        &self.status
    }

    pub fn pair_state(&self) -> &PairState {
        &self.pair
    }

    /// The host's app titles (empty when offline or not paired).
    pub fn host_apps(&self) -> &[String] {
        &self.apps
    }

    /// Whether the default app and F3 apps come from the host's app list
    /// (dropdown + checklist) rather than free text.
    pub fn apps_from_host(&self) -> bool {
        self.status == StatusPill::Paired && !self.apps.is_empty()
    }

    /// A worker is running (check or pairing): the owner should keep
    /// repainting so results show up without input.
    pub fn is_busy(&self) -> bool {
        self.status == StatusPill::Checking || self.pair.in_flight()
    }

    /// Forget everything: the source list changed or the panel (re)opened.
    /// In-flight workers are abandoned; the next [`Self::sync_for`] starts a
    /// fresh check.
    pub fn reset(&mut self) {
        self.invalidate();
        self.bound = None;
        self.custom_resolution = false;
        self.custom_fps = false;
        self.apps_text.clear();
    }

    /// Drop in-flight work and visible results (generation bump).
    fn invalidate(&mut self) {
        self.probe_generation += 1;
        self.pair_generation += 1;
        self.status = StatusPill::Unknown;
        self.apps.clear();
        self.pair = PairState::Idle;
        self.confirm_unpair = false;
    }

    /// Bind the editor to source `index`. A newly selected source starts one
    /// status check (when it has a host); editing the host or port only
    /// invalidates the old result — the user presses "Check" — so typing
    /// never fires requests.
    pub fn sync_for(&mut self, index: usize, gs: &GameStreamConfig) {
        let now_bound = Bound {
            index,
            host: gs.host.trim().to_string(),
            port: gs.port,
        };
        match self.bound.as_ref() {
            Some(bound) if *bound == now_bound => return,
            Some(bound) if bound.index == index => {
                // Host or port edited under the same source.
                self.invalidate();
                self.apps_text = gs.apps.join("\n");
                self.bound = Some(now_bound);
            }
            _ => {
                self.invalidate();
                self.custom_resolution = !RESOLUTION_PRESETS.contains(&(gs.resolution.width, gs.resolution.height));
                self.custom_fps = !FPS_PRESETS.contains(&gs.fps);
                self.apps_text = gs.apps.join("\n");
                let (host, port) = (now_bound.host.clone(), now_bound.port);
                self.bound = Some(now_bound);
                self.start_probe(&host, port);
            }
        }
    }

    /// Start a status check (and app list fetch) on a worker thread.
    pub fn start_probe(&mut self, host: &str, port: u16) {
        let host = host.trim().to_string();
        if host.is_empty() {
            self.status = StatusPill::Unknown;
            return;
        }
        self.probe_generation += 1;
        self.status = StatusPill::Checking;
        let generation = self.probe_generation;
        let backend = Arc::clone(&self.backend);
        let tx = self.tx.clone();
        let spawned = std::thread::Builder::new()
            .name("remote-probe".to_string())
            .spawn(move || {
                let probe = backend.probe(&host, port);
                let _ = tx.send(Event::Probe { generation, probe });
            });
        if let Err(e) = spawned {
            log::warn!("remote status check thread spawn failed: {e}");
            self.status = StatusPill::Unreachable("could not start the status check".to_string());
        }
    }

    /// Start pairing: check for an existing pairing, generate a PIN, then
    /// run the exchange — all on a worker thread. Ignored while a pairing is
    /// already running or the host is empty.
    pub fn start_pair(&mut self, host: &str, port: u16) {
        let host = host.trim().to_string();
        if host.is_empty() || self.pair.in_flight() {
            return;
        }
        self.pair_generation += 1;
        self.confirm_unpair = false;
        self.pair = PairState::Starting { since: Instant::now() };
        let generation = self.pair_generation;
        let backend = Arc::clone(&self.backend);
        let tx = self.tx.clone();
        let spawned = std::thread::Builder::new()
            .name("remote-pair".to_string())
            .spawn(move || {
                // Like the CLI: do not ask for a PIN that would never be used.
                if backend.already_paired(&host, port) {
                    let _ = tx.send(Event::PairDone {
                        generation,
                        result: Ok(PairOutcome::AlreadyPaired),
                    });
                    return;
                }
                let pin = match backend.generate_pin() {
                    Ok(pin) => pin,
                    Err(e) => {
                        let _ = tx.send(Event::PairDone { generation, result: Err(e) });
                        return;
                    }
                };
                let _ = tx.send(Event::PairPin { generation, pin: pin.clone() });
                let progress_tx = tx.clone();
                let result = backend.pair(&host, port, &pin, &mut |line| {
                    let _ = progress_tx.send(Event::PairProgress {
                        generation,
                        line: line.to_string(),
                    });
                });
                let _ = tx.send(Event::PairDone { generation, result });
            });
        if let Err(e) = spawned {
            log::warn!("remote pairing thread spawn failed: {e}");
            self.pair = PairState::Failed("could not start the pairing worker".to_string());
        }
    }

    /// Cancel a running pairing. The worker is abandoned, not interrupted
    /// (see the module docs); its late result is dropped.
    pub fn cancel_pair(&mut self) {
        if matches!(self.pair, PairState::Starting { .. } | PairState::AwaitingPin { .. }) {
            self.pair_generation += 1;
            self.pair = PairState::Cancelled;
        }
    }

    /// Remove the pinned certificate of `host` on a worker thread.
    pub fn start_unpair(&mut self, host: &str) {
        let host = host.trim().to_string();
        if host.is_empty() || self.pair.in_flight() {
            return;
        }
        self.pair_generation += 1;
        self.confirm_unpair = false;
        self.pair = PairState::Unpairing;
        let generation = self.pair_generation;
        let backend = Arc::clone(&self.backend);
        let tx = self.tx.clone();
        let spawned = std::thread::Builder::new()
            .name("remote-unpair".to_string())
            .spawn(move || {
                let result = backend.unpair(&host);
                let _ = tx.send(Event::Unpaired { generation, result });
            });
        if let Err(e) = spawned {
            log::warn!("remote unpair thread spawn failed: {e}");
            self.pair = PairState::Failed("could not start the unpair worker".to_string());
        }
    }

    /// Apply pending worker results and the pairing timeout. Non-blocking;
    /// call once per frame.
    pub fn poll(&mut self) {
        self.poll_at(Instant::now());
    }

    /// [`Self::poll`] with an explicit clock (tests).
    pub fn poll_at(&mut self, now: Instant) {
        while let Ok(event) = self.rx.try_recv() {
            self.apply(event, now);
        }
        let since = match &self.pair {
            PairState::Starting { since } | PairState::AwaitingPin { since, .. } => Some(*since),
            _ => None,
        };
        if let Some(since) = since {
            if now.saturating_duration_since(since) >= self.timeout {
                self.pair_generation += 1;
                self.pair = PairState::TimedOut;
            }
        }
    }

    fn apply(&mut self, event: Event, now: Instant) {
        match event {
            Event::Probe { generation, probe } => {
                if generation != self.probe_generation {
                    return;
                }
                self.status = match probe.status {
                    HostStatus::Paired => StatusPill::Paired,
                    HostStatus::NotPaired => StatusPill::NotPaired,
                    HostStatus::Unreachable(reason) => StatusPill::Unreachable(reason),
                };
                self.apps = probe.apps;
            }
            Event::PairPin { generation, pin } => {
                if generation == self.pair_generation && matches!(self.pair, PairState::Starting { .. }) {
                    self.pair = PairState::AwaitingPin { pin, since: now, progress: None };
                }
            }
            Event::PairProgress { generation, line } => {
                if generation != self.pair_generation {
                    return;
                }
                if let PairState::AwaitingPin { progress, .. } = &mut self.pair {
                    *progress = Some(line);
                }
            }
            Event::PairDone { generation, result } => {
                if generation != self.pair_generation || !self.pair.in_flight() {
                    return;
                }
                match result {
                    Ok(outcome) => {
                        self.pair = PairState::Paired(outcome);
                        self.status = StatusPill::Paired;
                        // Now paired: fetch the host's app list.
                        if let Some(bound) = self.bound.clone() {
                            self.start_probe(&bound.host, bound.port);
                        }
                    }
                    Err(message) => self.pair = PairState::Failed(message),
                }
            }
            Event::Unpaired { generation, result } => {
                if generation != self.pair_generation || self.pair != PairState::Unpairing {
                    return;
                }
                match result {
                    Ok(_) => {
                        self.pair = PairState::Unpaired;
                        self.status = StatusPill::NotPaired;
                        self.apps.clear();
                    }
                    Err(message) => self.pair = PairState::Failed(message),
                }
            }
        }
    }
}

// ============================================================
// Pure model: the "apps in F3" checklist
// ============================================================

/// One row of the "apps in F3" checklist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppRow {
    pub name: String,
    pub checked: bool,
    /// The host's app list contains this name (a configured name the host
    /// lacks is skipped in the F3 menu).
    pub on_host: bool,
}

/// The effective ordered selection: an empty config list means "all apps the
/// host offers".
fn selection(host_apps: &[String], configured: &[String]) -> Vec<String> {
    if configured.is_empty() {
        host_apps.to_vec()
    } else {
        configured.to_vec()
    }
}

/// Checklist rows: the selection in order (checked), then the remaining host
/// apps unchecked.
pub fn app_rows(host_apps: &[String], configured: &[String]) -> Vec<AppRow> {
    let selected = selection(host_apps, configured);
    let mut rows: Vec<AppRow> = selected
        .iter()
        .map(|name| AppRow {
            name: name.clone(),
            checked: true,
            on_host: host_apps.contains(name),
        })
        .collect();
    for name in host_apps {
        if !selected.contains(name) {
            rows.push(AppRow { name: name.clone(), checked: false, on_host: true });
        }
    }
    rows
}

/// Tick or untick `name`. The last ticked app cannot be unticked: an empty
/// list would mean "all apps".
pub fn set_app_checked(host_apps: &[String], configured: &mut Vec<String>, name: &str, checked: bool) {
    let mut list = selection(host_apps, configured);
    if checked {
        if !list.iter().any(|n| n == name) {
            list.push(name.to_string());
        }
    } else if list.iter().any(|n| n != name) {
        // Only when another app stays ticked (duplicates of `name` don't count).
        list.retain(|n| n != name);
    }
    *configured = list;
}

/// Move the ticked app `name` one place up or down among the ticked apps.
pub fn move_app(host_apps: &[String], configured: &mut Vec<String>, name: &str, up: bool) {
    let mut list = selection(host_apps, configured);
    let Some(pos) = list.iter().position(|n| n == name) else {
        return;
    };
    let target = if up { pos.checked_sub(1) } else { Some(pos + 1).filter(|t| *t < list.len()) };
    if let Some(target) = target {
        list.swap(pos, target);
        *configured = list;
    }
}

/// Parse the free-text apps buffer: one app per line, blanks dropped.
pub fn parse_apps_text(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect()
}

fn codec_label(codec: GameStreamCodec) -> &'static str {
    match codec {
        GameStreamCodec::Auto => "Auto",
        GameStreamCodec::H264 => "H.264",
        GameStreamCodec::Hevc => "HEVC",
        GameStreamCodec::Av1 => "AV1",
    }
}

// ============================================================
// Rendering (the only egui-dependent code in this module)
// ============================================================

fn pill(ui: &mut egui::Ui, s: f32, text: &str, color: Color32) {
    egui::Frame::new()
        .fill(color.gamma_multiply(0.22))
        .stroke(Stroke::new(1.0, color))
        .corner_radius(CornerRadius::same((12.0 * s) as u8))
        .inner_margin(egui::Margin::symmetric((12.0 * s) as i8, (3.0 * s) as i8))
        .show(ui, |ui| {
            ui.label(egui::RichText::new(text).size(18.0 * s).color(color));
        });
}

fn minutes_seconds(total: u64) -> String {
    format!("{}:{:02}", total / 60, total % 60)
}

/// Render the Remote PC editor for source `index`. Returns true when the
/// user changed the config. KVM is rendered by the caller
/// (`source_editor::render_kvm_block`).
pub fn render_remote_editor(
    ui: &mut egui::Ui,
    s: f32,
    index: usize,
    dev: &mut ConfigDevice,
    editor: &mut RemoteEditor,
) -> bool {
    let Some(gs) = dev.gamestream.as_mut() else {
        return false;
    };
    editor.sync_for(index, gs);
    let now = Instant::now();
    if editor.is_busy() {
        // Results arrive on a channel; repaint so they show without input.
        ui.ctx().request_repaint_after(Duration::from_millis(200));
    }
    let mut changed = false;

    crate::settings_sections::apply_form_style(ui, s);

    // Host and port.
    egui::Grid::new("remote-editor-host")
        .num_columns(2)
        .spacing([12.0 * s, 6.0 * s])
        .show(ui, |ui| {
            ui.label(egui::RichText::new("Host").size(20.0 * s));
            if ui
                .add(
                    crate::egui_look::text_field(
                        egui::TextEdit::singleline(&mut gs.host)
                            .id(egui::Id::unique("remote-editor-host-field"))
                            .hint_text("hostname or IP address")
                            .desired_width(380.0 * s),
                    ),
                )
                .changed()
            {
                changed = true;
            }
            ui.end_row();
            crate::settings_sections::host_problem_row(ui, s, &gs.host, "remote-editor-host-field");
            ui.label(egui::RichText::new("Port").size(20.0 * s));
            if ui
                .add(egui::DragValue::new(&mut gs.port).range(6..=65535).speed(1.0))
                .changed()
            {
                changed = true;
            }
            ui.end_row();
        });
    // A host/port edit this frame drops the old host's status before it is
    // drawn under the new name.
    editor.sync_for(index, gs);
    ui.add_space(8.0 * s);

    // Status pill + Check / Pair / Unpair.
    let host = gs.host.trim().to_string();
    let port = gs.port;
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new("Pairing").size(20.0 * s));
        match editor.status() {
            StatusPill::Unknown => pill(ui, s, "Not checked", OVERLAY_TEXT_DIM),
            StatusPill::Checking => pill(ui, s, "Checking…", OVERLAY_TEXT_DIM),
            StatusPill::Paired => pill(ui, s, "Paired", PAIRED_COLOR),
            StatusPill::NotPaired => pill(ui, s, "Not paired", NOT_PAIRED_COLOR),
            StatusPill::Unreachable(_) => pill(ui, s, "Unreachable", ERROR_COLOR),
        }
        let idle = !editor.pair_state().in_flight();
        let usable_host = crate::settings_sections::usable_host(&host);
        let can_check = usable_host && *editor.status() != StatusPill::Checking && idle;
        if ui.add_enabled(can_check, egui::Button::new("Check")).clicked() {
            editor.start_probe(&host, port);
        }
        if *editor.status() == StatusPill::Paired {
            if editor.confirm_unpair {
                ui.label(egui::RichText::new("Remove the pairing?").color(ACCENT));
                if ui.add_enabled(idle, egui::Button::new("Unpair")).clicked() {
                    editor.start_unpair(&host);
                }
                if ui.button("Keep").clicked() {
                    editor.confirm_unpair = false;
                }
            } else if ui.add_enabled(idle, egui::Button::new("Unpair…")).clicked() {
                editor.confirm_unpair = true;
            }
        } else if ui
            .add_enabled(usable_host && idle, egui::Button::new("Pair"))
            .clicked()
        {
            editor.start_pair(&host, port);
        }
    });
    if let StatusPill::Unreachable(reason) = editor.status() {
        ui.label(egui::RichText::new(reason.as_str()).size(16.0 * s).color(ERROR_COLOR));
    }
    render_pair_state(ui, s, editor, &host, port, now);
    ui.add_space(10.0 * s);

    // Default app and the F3 list.
    let from_host = editor.apps_from_host();
    if from_host {
        let host_apps: Vec<String> = editor.host_apps().to_vec();
        egui::Grid::new("remote-editor-app")
            .num_columns(2)
            .spacing([12.0 * s, 6.0 * s])
            .show(ui, |ui| {
                ui.label(egui::RichText::new("Default app").size(20.0 * s));
                let current = gs.app.clone();
                let selected = if host_apps.contains(&current) {
                    current.clone()
                } else {
                    format!("{current} (not on host)")
                };
                crate::settings_sections::combo_box("remote-editor-app-combo", s)
                    .selected_text(selected)
                    .width(380.0 * s)
                    .show_ui(ui, |ui| {
                        for app in &host_apps {
                            if ui.selectable_label(*app == current, app).clicked() && *app != current {
                                gs.app = app.clone();
                                changed = true;
                            }
                        }
                    });
                ui.end_row();
            });
        ui.add_space(6.0 * s);
        ui.label(egui::RichText::new("Apps in F3").size(20.0 * s).color(OVERLAY_TEXT));
        ui.label(
            egui::RichText::new("Tick the apps the F3 menu offers; order them with Up and Down.")
                .size(15.0 * s)
                .color(OVERLAY_TEXT_DIM),
        );
        let rows = app_rows(&host_apps, &gs.apps);
        let checked_count = rows.iter().filter(|r| r.checked).count();
        let mut toggle: Option<(String, bool)> = None;
        let mut shift: Option<(String, bool)> = None;
        let mut checked_pos = 0usize;
        for row in &rows {
            ui.horizontal(|ui| {
                let mut ticked = row.checked;
                // The last ticked app stays: an empty list would mean "all".
                let lock = row.checked && checked_count <= 1;
                if ui
                    .add_enabled(!lock, egui::Checkbox::new(&mut ticked, row.name.as_str()))
                    .changed()
                {
                    toggle = Some((row.name.clone(), ticked));
                }
                if row.checked {
                    if ui
                        .add_enabled(checked_pos > 0, egui::Button::new("Up").small())
                        .clicked()
                    {
                        shift = Some((row.name.clone(), true));
                    }
                    if ui
                        .add_enabled(checked_pos + 1 < checked_count, egui::Button::new("Down").small())
                        .clicked()
                    {
                        shift = Some((row.name.clone(), false));
                    }
                    checked_pos += 1;
                }
                if !row.on_host {
                    ui.label(
                        egui::RichText::new("(not on host)")
                            .size(15.0 * s)
                            .color(NOT_PAIRED_COLOR),
                    );
                }
            });
        }
        if let Some((name, ticked)) = toggle {
            set_app_checked(&host_apps, &mut gs.apps, &name, ticked);
            // Keep the free-text fallback in step with the checklist.
            editor.apps_text = gs.apps.join("\n");
            changed = true;
        }
        if let Some((name, up)) = shift {
            move_app(&host_apps, &mut gs.apps, &name, up);
            editor.apps_text = gs.apps.join("\n");
            changed = true;
        }
    } else {
        egui::Grid::new("remote-editor-app")
            .num_columns(2)
            .spacing([12.0 * s, 6.0 * s])
            .show(ui, |ui| {
                ui.label(egui::RichText::new("Default app").size(20.0 * s));
                if ui
                    .add(crate::egui_look::text_field(egui::TextEdit::singleline(&mut gs.app).desired_width(380.0 * s)))
                    .changed()
                {
                    changed = true;
                }
                ui.end_row();
            });
        ui.add_space(6.0 * s);
        ui.label(egui::RichText::new("Apps in F3").size(20.0 * s).color(OVERLAY_TEXT));
        ui.label(
            egui::RichText::new(
                "The host's app list is not available (pair and check the host to pick from it). \
                 One app per line; empty offers every app the host has.",
            )
            .size(15.0 * s)
            .color(OVERLAY_TEXT_DIM),
        );
        if ui
            .add(
                crate::egui_look::text_field(
                    egui::TextEdit::multiline(&mut editor.apps_text)
                        .desired_rows(3)
                        .desired_width(380.0 * s),
                ),
            )
            .changed()
        {
            gs.apps = parse_apps_text(&editor.apps_text);
            changed = true;
        }
    }
    ui.add_space(10.0 * s);

    changed |= render_stream_settings(ui, s, gs, &mut dev.audio_enabled, editor);
    changed
}

/// The pairing progress / result block under the status row.
fn render_pair_state(
    ui: &mut egui::Ui,
    s: f32,
    editor: &mut RemoteEditor,
    host: &str,
    port: u16,
    now: Instant,
) {
    let mut cancel = false;
    match editor.pair_state() {
        PairState::Idle => {}
        PairState::Starting { .. } => {
            ui.label(
                egui::RichText::new("Preparing pairing…")
                    .size(18.0 * s)
                    .color(OVERLAY_TEXT_DIM),
            );
            cancel = ui.button("Cancel").clicked();
        }
        PairState::AwaitingPin { pin, since, progress } => {
            let left = editor
                .timeout
                .saturating_sub(now.saturating_duration_since(*since))
                .as_secs();
            egui::Frame::new()
                .stroke(Stroke::new(1.0, ACCENT))
                .corner_radius(CornerRadius::same((8.0 * s) as u8))
                .inner_margin(egui::Margin::same((14.0 * s) as i8))
                .show(ui, |ui| {
                    ui.label(
                        egui::RichText::new(format!("Enter this PIN in Sunshine's web UI on {host}"))
                            .size(20.0 * s)
                            .color(OVERLAY_TEXT),
                    );
                    ui.label(
                        egui::RichText::new(pin.as_str())
                            .size(64.0 * s)
                            .monospace()
                            .strong()
                            .color(ACCENT),
                    );
                    ui.label(
                        egui::RichText::new(format!(
                            "https://{host}:{} · PIN tab · {} left",
                            port.saturating_add(1),
                            minutes_seconds(left)
                        ))
                        .size(16.0 * s)
                        .color(OVERLAY_TEXT_DIM),
                    );
                    if let Some(line) = progress {
                        ui.label(egui::RichText::new(line.as_str()).size(16.0 * s).color(OVERLAY_TEXT_DIM));
                    }
                    cancel = ui.button("Cancel").clicked();
                });
        }
        PairState::Paired(outcome) => {
            let text = match outcome {
                PairOutcome::Paired => format!("Paired with {host}; the host certificate was saved."),
                PairOutcome::AlreadyPaired => format!("Already paired with {host}."),
            };
            ui.label(egui::RichText::new(text).size(18.0 * s).color(PAIRED_COLOR));
        }
        PairState::Cancelled => {
            ui.label(egui::RichText::new("Pairing cancelled.").size(18.0 * s).color(NOT_PAIRED_COLOR));
        }
        PairState::TimedOut => {
            ui.label(
                egui::RichText::new("Timed out waiting for the PIN. Press Pair to try again.")
                    .size(18.0 * s)
                    .color(ERROR_COLOR),
            );
        }
        PairState::Failed(message) => {
            ui.label(egui::RichText::new(message.as_str()).size(18.0 * s).color(ERROR_COLOR));
        }
        PairState::Unpairing => {
            ui.label(egui::RichText::new("Removing the pairing…").size(18.0 * s).color(OVERLAY_TEXT_DIM));
        }
        PairState::Unpaired => {
            ui.label(
                egui::RichText::new(format!("Unpaired from {host}; the pinned certificate was removed."))
                    .size(18.0 * s)
                    .color(NOT_PAIRED_COLOR),
            );
        }
    }
    if cancel {
        editor.cancel_pair();
    }
}

/// Resolution, fps, bitrate, codec and the sound switch.
fn render_stream_settings(
    ui: &mut egui::Ui,
    s: f32,
    gs: &mut GameStreamConfig,
    audio_enabled: &mut Option<bool>,
    editor: &mut RemoteEditor,
) -> bool {
    let mut changed = false;

    // Resolution: presets plus an explicit Custom mode.
    egui::Grid::new("remote-editor-resolution")
        .num_columns(2)
        .spacing([12.0 * s, 6.0 * s])
        .show(ui, |ui| {
            ui.label(egui::RichText::new("Resolution").size(20.0 * s));
            let shown = format!("{}×{}", gs.resolution.width, gs.resolution.height);
            let selected = if editor.custom_resolution { format!("Custom ({shown})") } else { shown };
            crate::settings_sections::combo_box("remote-editor-resolution-combo", s)
                .selected_text(selected)
                .show_ui(ui, |ui| {
                    for (w, h) in RESOLUTION_PRESETS {
                        let active = !editor.custom_resolution
                            && (gs.resolution.width, gs.resolution.height) == (w, h);
                        if ui.selectable_label(active, format!("{w}×{h}")).clicked() {
                            editor.custom_resolution = false;
                            gs.resolution = TargetResolution { width: w, height: h };
                            changed = true;
                        }
                    }
                    if ui.selectable_label(editor.custom_resolution, "Custom").clicked() {
                        editor.custom_resolution = true;
                    }
                });
            ui.end_row();
        });
    if editor.custom_resolution {
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Custom").size(20.0 * s));
            let mut width = gs.resolution.width;
            let mut height = gs.resolution.height;
            if ui
                .add(egui::DragValue::new(&mut width).range(16..=7680).speed(1.0).prefix("W "))
                .changed()
                || ui
                    .add(egui::DragValue::new(&mut height).range(16..=4320).speed(1.0).prefix("H "))
                    .changed()
            {
                gs.resolution = TargetResolution { width, height };
                changed = true;
            }
        });
    }

    // FPS.
    egui::Grid::new("remote-editor-fps")
        .num_columns(2)
        .spacing([12.0 * s, 6.0 * s])
        .show(ui, |ui| {
            ui.label(egui::RichText::new("FPS").size(20.0 * s));
            let selected = if editor.custom_fps { format!("Custom ({})", gs.fps) } else { gs.fps.to_string() };
            crate::settings_sections::combo_box("remote-editor-fps-combo", s)
                .selected_text(selected)
                .show_ui(ui, |ui| {
                    for fps in FPS_PRESETS {
                        if ui
                            .selectable_label(!editor.custom_fps && gs.fps == fps, fps.to_string())
                            .clicked()
                        {
                            editor.custom_fps = false;
                            gs.fps = fps;
                            changed = true;
                        }
                    }
                    if ui.selectable_label(editor.custom_fps, "Custom").clicked() {
                        editor.custom_fps = true;
                    }
                });
            ui.end_row();
        });
    if editor.custom_fps {
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Custom FPS").size(20.0 * s));
            if ui
                .add(egui::DragValue::new(&mut gs.fps).range(1..=240).speed(1.0))
                .changed()
            {
                changed = true;
            }
        });
    }

    // Bitrate and codec.
    egui::Grid::new("remote-editor-encode")
        .num_columns(2)
        .spacing([12.0 * s, 6.0 * s])
        .show(ui, |ui| {
            ui.label(egui::RichText::new("Bitrate").size(20.0 * s));
            ui.horizontal(|ui| {
                if ui
                    .add(
                        egui::DragValue::new(&mut gs.bitrate_kbps)
                            .range(1..=1_000_000)
                            .speed(100.0)
                            .suffix(" kbps"),
                    )
                    .changed()
                {
                    changed = true;
                }
                ui.label(
                    egui::RichText::new(format!("≈ {:.1} Mbps", gs.bitrate_kbps as f32 / 1000.0))
                        .size(16.0 * s)
                        .color(OVERLAY_TEXT_DIM),
                );
            });
            ui.end_row();
            ui.label(egui::RichText::new("Codec").size(20.0 * s));
            crate::settings_sections::combo_box("remote-editor-codec-combo", s)
                .selected_text(codec_label(gs.codec))
                .show_ui(ui, |ui| {
                    for codec in [
                        GameStreamCodec::Auto,
                        GameStreamCodec::H264,
                        GameStreamCodec::Hevc,
                        GameStreamCodec::Av1,
                    ] {
                        if ui
                            .selectable_value(&mut gs.codec, codec, codec_label(codec))
                            .changed()
                        {
                            changed = true;
                        }
                    }
                });
            ui.end_row();
            ui.label(egui::RichText::new("Audio").size(20.0 * s));
            let mut sound = audio_enabled.unwrap_or(true);
            if ui.checkbox(&mut sound, "Enable audio").changed() {
                *audio_enabled = crate::source_editor::audio_enabled_from_checked(sound);
                changed = true;
            }
            ui.end_row();
        });
    ui.add_space(10.0 * s);
    changed
}

// ============================================================
// Tests
// ============================================================

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    /// A scriptable backend. `pair` can be held until the test releases it.
    #[derive(Debug)]
    struct FakeBackend {
        probe: Mutex<HostProbe>,
        /// What the host reports after a successful pairing.
        after_pair: HostProbe,
        already_paired: bool,
        pair_result: Result<PairOutcome, String>,
        /// When set, `pair` blocks until the sender is dropped or signalled.
        hold: Mutex<Option<Receiver<()>>>,
        probes: AtomicUsize,
        unpairs: AtomicUsize,
    }

    impl FakeBackend {
        fn new(probe: HostProbe) -> Self {
            Self {
                probe: Mutex::new(probe),
                after_pair: paired_probe(&["Desktop", "Steam Big Picture"]),
                already_paired: false,
                pair_result: Ok(PairOutcome::Paired),
                hold: Mutex::new(None),
                probes: AtomicUsize::new(0),
                unpairs: AtomicUsize::new(0),
            }
        }
    }

    impl RemoteBackend for FakeBackend {
        fn probe(&self, _host: &str, _port: u16) -> HostProbe {
            self.probes.fetch_add(1, Ordering::SeqCst);
            self.probe.lock().map(|p| p.clone()).unwrap_or(HostProbe {
                status: HostStatus::NotPaired,
                apps: Vec::new(),
            })
        }
        fn generate_pin(&self) -> Result<String, String> {
            Ok("4321".to_string())
        }
        fn already_paired(&self, _host: &str, _port: u16) -> bool {
            self.already_paired
        }
        fn pair(
            &self,
            _host: &str,
            _port: u16,
            pin: &str,
            progress: &mut dyn FnMut(&str),
        ) -> Result<PairOutcome, String> {
            assert_eq!(pin, "4321");
            progress("Waiting for the PIN");
            let hold = self.hold.lock().ok().and_then(|mut h| h.take());
            if let Some(rx) = hold {
                let _ = rx.recv();
            }
            if self.pair_result.is_ok() {
                if let Ok(mut probe) = self.probe.lock() {
                    *probe = self.after_pair.clone();
                }
            }
            self.pair_result.clone()
        }
        fn unpair(&self, _host: &str) -> Result<bool, String> {
            self.unpairs.fetch_add(1, Ordering::SeqCst);
            if let Ok(mut probe) = self.probe.lock() {
                *probe = HostProbe { status: HostStatus::NotPaired, apps: Vec::new() };
            }
            Ok(true)
        }
    }

    fn paired_probe(apps: &[&str]) -> HostProbe {
        HostProbe {
            status: HostStatus::Paired,
            apps: apps.iter().map(|a| a.to_string()).collect(),
        }
    }

    fn unpaired_probe() -> HostProbe {
        HostProbe { status: HostStatus::NotPaired, apps: Vec::new() }
    }

    fn gs(host: &str) -> GameStreamConfig {
        GameStreamConfig { host: host.to_string(), ..Default::default() }
    }

    fn editor_with(backend: FakeBackend) -> (RemoteEditor, Arc<FakeBackend>) {
        let backend = Arc::new(backend);
        (RemoteEditor::with_backend(backend.clone()), backend)
    }

    /// Poll until `done` holds (worker threads are real), or fail.
    fn wait_until(editor: &mut RemoteEditor, what: &str, done: impl Fn(&RemoteEditor) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            editor.poll();
            if done(editor) {
                return;
            }
            assert!(Instant::now() < deadline, "timed out waiting for {what}: {editor:?}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    // ---- checklist model ----

    #[test]
    fn empty_config_list_means_all_host_apps_ticked() {
        let host = names(&["Desktop", "Steam", "Game"]);
        let rows = app_rows(&host, &[]);
        assert_eq!(rows.len(), 3);
        assert!(rows.iter().all(|r| r.checked && r.on_host));
    }

    #[test]
    fn explicit_list_orders_ticked_first_then_unticked_host_apps() {
        let host = names(&["Desktop", "Steam", "Game"]);
        let configured = names(&["Game", "Gone", "Desktop"]);
        let rows = app_rows(&host, &configured);
        let summary: Vec<(&str, bool, bool)> =
            rows.iter().map(|r| (r.name.as_str(), r.checked, r.on_host)).collect();
        assert_eq!(
            summary,
            [
                ("Game", true, true),
                ("Gone", true, false),
                ("Desktop", true, true),
                ("Steam", false, true),
            ]
        );
    }

    #[test]
    fn unticking_from_the_implicit_all_list_materializes_the_rest() {
        let host = names(&["Desktop", "Steam", "Game"]);
        let mut configured = Vec::new();
        set_app_checked(&host, &mut configured, "Steam", false);
        assert_eq!(configured, names(&["Desktop", "Game"]));
        set_app_checked(&host, &mut configured, "Steam", true);
        assert_eq!(configured, names(&["Desktop", "Game", "Steam"]));
    }

    #[test]
    fn duplicate_names_do_not_let_the_last_app_be_unticked() {
        let host = names(&["Desktop", "Steam"]);
        let mut configured = names(&["Desktop", "Desktop"]);
        set_app_checked(&host, &mut configured, "Desktop", false);
        assert!(!configured.is_empty(), "an empty list would mean all apps");
    }

    #[test]
    fn the_last_ticked_app_cannot_be_unticked() {
        let host = names(&["Desktop", "Steam"]);
        let mut configured = names(&["Steam"]);
        set_app_checked(&host, &mut configured, "Steam", false);
        assert_eq!(configured, names(&["Steam"]), "an empty list would mean all apps");
    }

    #[test]
    fn moving_apps_reorders_the_selection() {
        let host = names(&["Desktop", "Steam", "Game"]);
        let mut configured = Vec::new();
        move_app(&host, &mut configured, "Game", true);
        assert_eq!(configured, names(&["Desktop", "Game", "Steam"]));
        move_app(&host, &mut configured, "Game", true);
        assert_eq!(configured, names(&["Game", "Desktop", "Steam"]));
        // At the edges nothing moves.
        move_app(&host, &mut configured, "Game", true);
        assert_eq!(configured, names(&["Game", "Desktop", "Steam"]));
        move_app(&host, &mut configured, "Steam", false);
        assert_eq!(configured, names(&["Game", "Desktop", "Steam"]));
        move_app(&host, &mut configured, "Game", false);
        assert_eq!(configured, names(&["Desktop", "Game", "Steam"]));
    }

    #[test]
    fn free_text_apps_split_by_line() {
        assert_eq!(
            parse_apps_text("Desktop\n  Steam Big Picture \n\nRatchet, Clank\n"),
            names(&["Desktop", "Steam Big Picture", "Ratchet, Clank"])
        );
        assert!(parse_apps_text("  \n").is_empty());
    }

    // ---- status check, app list, offline ----

    #[test]
    fn selecting_a_paired_source_fills_the_app_list_once() {
        let (mut editor, backend) = editor_with(FakeBackend::new(paired_probe(&["Desktop", "Steam"])));
        let cfg = gs("pc.lan");
        editor.sync_for(0, &cfg);
        assert_eq!(*editor.status(), StatusPill::Checking);
        wait_until(&mut editor, "paired status", |e| *e.status() == StatusPill::Paired);
        assert_eq!(editor.host_apps(), ["Desktop", "Steam"]);
        assert!(editor.apps_from_host(), "dropdown and checklist are available");
        // Rendering every frame must not probe again.
        for _ in 0..50 {
            editor.sync_for(0, &cfg);
            editor.poll();
        }
        assert_eq!(backend.probes.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_host_without_apps_falls_back_to_free_text() {
        // An unreachable, not-paired or paired-with-an-empty-app-list host
        // has no dropdown; the editor falls back to free text.
        let rows: [(&str, HostProbe, fn(&RemoteEditor) -> bool); 3] = [
            (
                "unreachable",
                HostProbe {
                    status: HostStatus::Unreachable("connection refused".to_string()),
                    apps: Vec::new(),
                },
                |e| matches!(e.status(), StatusPill::Unreachable(_)),
            ),
            ("not paired", unpaired_probe(), |e| *e.status() == StatusPill::NotPaired),
            ("paired with an empty app list", paired_probe(&[]), |e| *e.status() == StatusPill::Paired),
        ];
        for (name, probe, done) in rows {
            let (mut editor, _) = editor_with(FakeBackend::new(probe));
            editor.sync_for(0, &gs("pc.lan"));
            wait_until(&mut editor, name, done);
            assert!(!editor.apps_from_host(), "{name}: no dropdown, free text");
            assert!(editor.host_apps().is_empty(), "{name}: no app list");
        }
    }

    #[test]
    fn editing_the_host_invalidates_without_probing_and_check_probes_again() {
        let (mut editor, backend) = editor_with(FakeBackend::new(paired_probe(&["Desktop"])));
        let mut cfg = gs("pc.lan");
        editor.sync_for(0, &cfg);
        wait_until(&mut editor, "paired", |e| *e.status() == StatusPill::Paired);
        cfg.host = "other.lan".to_string();
        editor.sync_for(0, &cfg);
        assert_eq!(*editor.status(), StatusPill::Unknown);
        assert!(editor.host_apps().is_empty());
        assert_eq!(backend.probes.load(Ordering::SeqCst), 1, "typing must not probe");
        editor.start_probe("other.lan", 47989);
        wait_until(&mut editor, "paired again", |e| *e.status() == StatusPill::Paired);
        assert_eq!(backend.probes.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn selecting_another_source_probes_it_and_drops_the_old_result() {
        let (mut editor, backend) = editor_with(FakeBackend::new(paired_probe(&["Desktop"])));
        editor.sync_for(0, &gs("a.lan"));
        editor.sync_for(1, &gs("b.lan"));
        wait_until(&mut editor, "paired", |e| *e.status() == StatusPill::Paired);
        // Both probes ran; only the latest generation was applied.
        assert_eq!(editor.host_apps(), ["Desktop"]);
        let deadline = Instant::now() + Duration::from_secs(2);
        while backend.probes.load(Ordering::SeqCst) < 2 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(backend.probes.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn empty_host_is_never_probed() {
        let (mut editor, backend) = editor_with(FakeBackend::new(unpaired_probe()));
        editor.sync_for(0, &gs("  "));
        editor.poll();
        assert_eq!(*editor.status(), StatusPill::Unknown);
        assert_eq!(backend.probes.load(Ordering::SeqCst), 0);
        editor.start_pair("  ", 47989);
        assert_eq!(*editor.pair_state(), PairState::Idle);
    }

    // ---- pairing flow ----

    #[test]
    fn pair_success_shows_the_pin_then_fills_the_app_list() {
        let (mut editor, backend) = editor_with(FakeBackend::new(unpaired_probe()));
        let (release, hold) = channel();
        *backend.hold.lock().expect("lock") = Some(hold);
        editor.sync_for(0, &gs("pc.lan"));
        wait_until(&mut editor, "not paired", |e| *e.status() == StatusPill::NotPaired);

        editor.start_pair("pc.lan", 47989);
        assert!(matches!(editor.pair_state(), PairState::Starting { .. }));
        wait_until(&mut editor, "the PIN", |e| matches!(e.pair_state(), PairState::AwaitingPin { .. }));
        match editor.pair_state() {
            PairState::AwaitingPin { pin, .. } => assert_eq!(pin, "4321"),
            other => panic!("expected the PIN, got {other:?}"),
        }
        wait_until(&mut editor, "progress", |e| {
            matches!(e.pair_state(), PairState::AwaitingPin { progress: Some(_), .. })
        });

        // The user enters the PIN on the host: the exchange completes.
        release.send(()).expect("release pair");
        wait_until(&mut editor, "paired", |e| matches!(e.pair_state(), PairState::Paired(_)));
        assert_eq!(*editor.pair_state(), PairState::Paired(PairOutcome::Paired));
        // Pairing re-checks the host, which now lists its apps.
        wait_until(&mut editor, "app list", |e| e.apps_from_host());
        assert_eq!(editor.host_apps(), ["Desktop", "Steam Big Picture"]);
        assert_eq!(*editor.status(), StatusPill::Paired);
    }

    #[test]
    fn wrong_pin_reports_the_failure_and_allows_a_retry() {
        let mut fake = FakeBackend::new(unpaired_probe());
        fake.pair_result = Err("pairing with pc.lan failed: the host rejected the PIN".to_string());
        let (mut editor, _) = editor_with(fake);
        editor.sync_for(0, &gs("pc.lan"));
        wait_until(&mut editor, "not paired", |e| *e.status() == StatusPill::NotPaired);

        editor.start_pair("pc.lan", 47989);
        wait_until(&mut editor, "failure", |e| matches!(e.pair_state(), PairState::Failed(_)));
        match editor.pair_state() {
            PairState::Failed(message) => assert!(message.contains("rejected the PIN"), "{message}"),
            other => panic!("expected Failed, got {other:?}"),
        }
        assert_eq!(*editor.status(), StatusPill::NotPaired);
        assert!(!editor.apps_from_host());
        // A new attempt may start (and gets a fresh worker).
        editor.start_pair("pc.lan", 47989);
        assert!(matches!(editor.pair_state(), PairState::Starting { .. }));
    }

    #[test]
    fn pairing_times_out_and_ignores_the_late_result() {
        let (mut editor, backend) = editor_with(FakeBackend::new(unpaired_probe()));
        let (release, hold) = channel();
        *backend.hold.lock().expect("lock") = Some(hold);
        editor.sync_for(0, &gs("pc.lan"));
        wait_until(&mut editor, "not paired", |e| *e.status() == StatusPill::NotPaired);
        editor.start_pair("pc.lan", 47989);
        wait_until(&mut editor, "the PIN", |e| matches!(e.pair_state(), PairState::AwaitingPin { .. }));

        // Before the deadline nothing happens; after it the attempt times out.
        editor.poll_at(Instant::now() + PAIR_TIMEOUT - Duration::from_secs(5));
        assert!(matches!(editor.pair_state(), PairState::AwaitingPin { .. }));
        editor.poll_at(Instant::now() + PAIR_TIMEOUT + Duration::from_secs(1));
        assert_eq!(*editor.pair_state(), PairState::TimedOut);

        // The abandoned worker finishes later: its success must not count.
        release.send(()).expect("release pair");
        std::thread::sleep(Duration::from_millis(100));
        editor.poll();
        assert_eq!(*editor.pair_state(), PairState::TimedOut);
        assert_eq!(*editor.status(), StatusPill::NotPaired);
    }

    #[test]
    fn cancel_stops_the_flow_and_ignores_the_late_result() {
        let (mut editor, backend) = editor_with(FakeBackend::new(unpaired_probe()));
        let (release, hold) = channel();
        *backend.hold.lock().expect("lock") = Some(hold);
        editor.sync_for(0, &gs("pc.lan"));
        wait_until(&mut editor, "not paired", |e| *e.status() == StatusPill::NotPaired);
        editor.start_pair("pc.lan", 47989);
        wait_until(&mut editor, "the PIN", |e| matches!(e.pair_state(), PairState::AwaitingPin { .. }));

        editor.cancel_pair();
        assert_eq!(*editor.pair_state(), PairState::Cancelled);
        assert!(!editor.is_busy());
        release.send(()).expect("release pair");
        std::thread::sleep(Duration::from_millis(100));
        editor.poll();
        assert_eq!(*editor.pair_state(), PairState::Cancelled);
        assert_eq!(*editor.status(), StatusPill::NotPaired);
    }

    #[test]
    fn cancel_without_a_running_pairing_changes_nothing() {
        let (mut editor, _) = editor_with(FakeBackend::new(unpaired_probe()));
        editor.cancel_pair();
        assert_eq!(*editor.pair_state(), PairState::Idle);
    }

    #[test]
    fn already_paired_host_skips_the_pin() {
        let mut fake = FakeBackend::new(paired_probe(&["Desktop"]));
        fake.already_paired = true;
        let (mut editor, _) = editor_with(fake);
        editor.sync_for(0, &gs("pc.lan"));
        wait_until(&mut editor, "paired", |e| *e.status() == StatusPill::Paired);
        editor.start_pair("pc.lan", 47989);
        wait_until(&mut editor, "done", |e| matches!(e.pair_state(), PairState::Paired(_)));
        assert_eq!(*editor.pair_state(), PairState::Paired(PairOutcome::AlreadyPaired));
    }

    #[test]
    fn a_second_pair_request_while_running_is_ignored() {
        let (mut editor, backend) = editor_with(FakeBackend::new(unpaired_probe()));
        let (release, hold) = channel();
        *backend.hold.lock().expect("lock") = Some(hold);
        editor.sync_for(0, &gs("pc.lan"));
        wait_until(&mut editor, "not paired", |e| *e.status() == StatusPill::NotPaired);
        editor.start_pair("pc.lan", 47989);
        wait_until(&mut editor, "the PIN", |e| matches!(e.pair_state(), PairState::AwaitingPin { .. }));
        editor.start_pair("pc.lan", 47989);
        assert!(matches!(editor.pair_state(), PairState::AwaitingPin { .. }), "PIN must stay");
        drop(release);
    }

    #[test]
    fn unpair_removes_the_pairing_and_the_app_list() {
        let (mut editor, backend) = editor_with(FakeBackend::new(paired_probe(&["Desktop"])));
        editor.sync_for(0, &gs("pc.lan"));
        wait_until(&mut editor, "paired", |e| e.apps_from_host());
        editor.start_unpair("pc.lan");
        assert_eq!(*editor.pair_state(), PairState::Unpairing);
        wait_until(&mut editor, "unpaired", |e| *e.pair_state() == PairState::Unpaired);
        assert_eq!(*editor.status(), StatusPill::NotPaired);
        assert!(!editor.apps_from_host());
        assert_eq!(backend.unpairs.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn reset_abandons_in_flight_work() {
        let (mut editor, backend) = editor_with(FakeBackend::new(unpaired_probe()));
        let (release, hold) = channel();
        *backend.hold.lock().expect("lock") = Some(hold);
        editor.sync_for(0, &gs("pc.lan"));
        wait_until(&mut editor, "not paired", |e| *e.status() == StatusPill::NotPaired);
        editor.start_pair("pc.lan", 47989);
        wait_until(&mut editor, "the PIN", |e| matches!(e.pair_state(), PairState::AwaitingPin { .. }));
        editor.reset();
        assert_eq!(*editor.pair_state(), PairState::Idle);
        assert_eq!(*editor.status(), StatusPill::Unknown);
        release.send(()).expect("release pair");
        std::thread::sleep(Duration::from_millis(100));
        editor.poll();
        assert_eq!(*editor.pair_state(), PairState::Idle);
        assert_eq!(*editor.status(), StatusPill::Unknown);
        // Syncing again re-checks the host.
        editor.sync_for(0, &gs("pc.lan"));
        assert_eq!(*editor.status(), StatusPill::Checking);
    }

    // ---- real backend ----

    #[test]
    fn real_backend_unpair_deletes_only_the_pin_and_offline_probe_is_unreachable() {
        let dir = tempfile::tempdir().expect("tempdir");
        let base = dir.path().join("gamestream");
        let backend = GameStreamBackend::new(base.clone(), "Test-Host");
        let identity = ClientIdentity::load_or_create(&base).expect("identity");
        identity
            .save_pinned_cert("pc.lan", b"-----BEGIN CERTIFICATE-----\nx\n-----END CERTIFICATE-----\n")
            .expect("pin");

        assert_eq!(backend.unpair("pc.lan"), Ok(true));
        assert!(identity.load_pinned_cert("pc.lan").expect("read pin").is_none());
        assert_eq!(backend.unpair("pc.lan"), Ok(false));
        assert!(base.join("client.crt").exists(), "the client identity must survive");

        // A closed loopback port: nothing listens, so the host is unreachable.
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .expect("bind")
            .local_addr()
            .expect("addr")
            .port();
        let probe = backend.probe("127.0.0.1", port);
        assert!(matches!(probe.status, HostStatus::Unreachable(_)), "{probe:?}");
        assert!(probe.apps.is_empty());
    }

    #[test]
    fn backend_without_a_config_dir_fails_cleanly() {
        let backend = GameStreamBackend { base_dir: None, device_name: "x".to_string() };
        assert!(backend.unpair("pc.lan").is_err());
        let probe = backend.probe("pc.lan", 47989);
        assert!(matches!(probe.status, HostStatus::Unreachable(_)));
        assert!(!backend.already_paired("pc.lan", 47989));
    }

    // ---- rendering smoke test ----

    /// "Enable audio" switches the source's sound off and on again.
    #[test]
    fn the_audio_checkbox_sets_the_sources_sound_switch() {
        let (mut editor, _) = editor_with(FakeBackend::new(paired_probe(&["Desktop"])));
        let mut dev = ConfigDevice::with_defaults("Gaming PC", "");
        dev.gamestream = Some(gs("pc.lan"));
        let ctx = crate::egui_look::new_context();
        let mut frame = |events: Vec<egui::Event>, dev: &mut ConfigDevice| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1200.0, 2000.0),
                )),
                events,
                ..Default::default()
            };
            let mut changed = false;
            let output = crate::egui_look::run_frame(&ctx, input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    changed = render_remote_editor(ui, 1.0, 0, dev, &mut editor);
                });
            });
            let label = output.shapes.iter().find_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) if text.galley.text() == "Enable audio" => {
                    Some(text.visual_bounding_rect().center())
                }
                _ => None,
            });
            (changed, label)
        };
        let click = |pos: egui::Pos2, pressed: bool| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::default(),
        };

        frame(Vec::new(), &mut dev);
        for expected in [Some(false), None] {
            let pos = frame(Vec::new(), &mut dev).1.expect("the checkbox is drawn");
            frame(vec![egui::Event::PointerMoved(pos), click(pos, true)], &mut dev);
            let (changed, _) = frame(vec![click(pos, false)], &mut dev);
            assert!(changed);
            assert_eq!(dev.audio_enabled, expected);
        }
    }

    #[test]
    fn render_runs_for_every_state_without_panicking() {
        let (mut editor, _) = editor_with(FakeBackend::new(paired_probe(&["Desktop", "Steam"])));
        let mut dev = ConfigDevice::with_defaults("Gaming PC", "");
        dev.gamestream = Some(gs("pc.lan"));
        let ctx = crate::egui_look::new_context();
        let frame = |editor: &mut RemoteEditor, dev: &mut ConfigDevice| {
            let _ = crate::egui_look::run_frame(&ctx, egui::RawInput::default(), |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    render_remote_editor(ui, 1.0, 0, dev, editor);
                });
            });
        };
        frame(&mut editor, &mut dev);
        wait_until(&mut editor, "paired", |e| e.apps_from_host());
        frame(&mut editor, &mut dev);
        for state in [
            PairState::Starting { since: Instant::now() },
            PairState::AwaitingPin { pin: "1234".into(), since: Instant::now(), progress: Some("x".into()) },
            PairState::Paired(PairOutcome::Paired),
            PairState::Cancelled,
            PairState::TimedOut,
            PairState::Failed("boom".into()),
            PairState::Unpairing,
            PairState::Unpaired,
        ] {
            editor.pair = state;
            frame(&mut editor, &mut dev);
        }
        editor.status = StatusPill::Unreachable("offline".into());
        editor.apps.clear();
        frame(&mut editor, &mut dev);
    }
}
