//! VNC editor for the settings panel (story 9.2, task 4): host, port, login
//! kind, user, and the password section — a masked field that is never
//! pre-filled from the store, the store choice, and save/remove that run on
//! a worker thread.
//!
//! The password section follows the GameStream editor's pattern
//! (`remote_editor.rs`): a [`PasswordBackend`] trait of blocking methods, a
//! production [`StoreBackend`] over `device_manager::SecretStore`, one mpsc
//! channel that [`VncEditor::poll`] drains with `try_recv` once per frame,
//! and generation numbers so an abandoned worker's late result is dropped.
//! Nothing here blocks the winit render thread (INV-1), and no password
//! ever reaches a log line, an error message or the config file (INV-3):
//! `Password` redacts itself and no `SecretError` variant carries secret
//! bytes.
//!
//! The stored password is never shown and never typed back into the field:
//! the field starts empty for every source, a save stores what is typed and
//! then clears it, and "Remove" deletes the stored password. The field is
//! deliberately not pre-filled from the store — the store is only asked
//! what to write and what to delete.
//!
//! Removing a source deletes its password too, through [`PasswordJobs`]: a
//! fire-and-forget worker that lives outside [`VncEditor`] on purpose,
//! because the source-list edit that removes a source also resets the
//! editor, and the removal must survive that reset.
//!
//! This module never touches the CH9329 / `input_forwarder` code.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use zeroize::Zeroizing;
use std::time::Duration;

use egui::Color32;
use pouncelot_config::{ConfigDevice, SecretStoreKind, VncLoginKind};

use crate::overlay::{OVERLAY_TEXT_DIM};

/// The port the add chooser and a fresh [`VncConfig`] start with.
pub const DEFAULT_VNC_PORT: u16 = 5900;

const ACCENT: Color32 = Color32::from_rgb(0, 210, 220);
const SAVED_COLOR: Color32 = Color32::from_rgb(70, 200, 110);
const ERROR_COLOR: Color32 = Color32::from_rgb(240, 80, 80);

// ============================================================
// Backend: the blocking password-store calls behind a trait
// ============================================================

/// The blocking password-store operations the editor needs (INV-1: the
/// keyring path is a synchronous D-Bus round trip that may pop an unlock
/// prompt, and the file path is ordinary disk I/O — neither may run on the
/// winit event-loop thread). Every method blocks; the editor only calls
/// them from worker threads. The production implementation is
/// [`StoreBackend`]; tests inject fakes.
pub trait PasswordBackend: std::fmt::Debug + Send + Sync + 'static {
    /// Store `password` under `id` in the `kind` store.
    fn save(&self, kind: SecretStoreKind, id: &str, password: &device_manager::Password)
    -> Result<(), device_manager::SecretError>;

    /// Remove the password under `id` from the `kind` store. Removing a
    /// missing password is not an error.
    fn remove(&self, kind: SecretStoreKind, id: &str)
    -> Result<(), device_manager::SecretError>;
}

/// [`PasswordBackend`] over `device_manager::SecretStore`. The store is
/// cheap to build (the keyring store connects lazily), so each call builds
/// one for the kind it was asked about; a kind that cannot be built at all
/// (no config folder for the file store) surfaces as a [`SecretError`].
#[derive(Debug, Clone, Copy, Default)]
pub struct StoreBackend;

impl PasswordBackend for StoreBackend {
    fn save(
        &self,
        kind: SecretStoreKind,
        id: &str,
        password: &device_manager::Password,
    ) -> Result<(), device_manager::SecretError> {
        device_manager::SecretStore::new(kind)?.save(id, password)
    }

    fn remove(
        &self,
        kind: SecretStoreKind,
        id: &str,
    ) -> Result<(), device_manager::SecretError> {
        device_manager::SecretStore::new(kind)?.remove(id)
    }
}

/// The stores a removal sweeps. The store choice does not move passwords
/// that are already saved, so a source's password can sit in either store;
/// removing a source (or pressing Remove) must delete it wherever it is.
/// Removing a missing password is not an error, so sweeping is always safe.
fn removal_stores() -> [SecretStoreKind; 2] {
    [SecretStoreKind::Keyring, SecretStoreKind::File]
}

// ============================================================
// Editor state
// ============================================================

/// What the password section is doing, or its last result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PasswordState {
    /// Nothing has happened in this session yet. The field is empty and
    /// nothing is known about the store until the user acts.
    Idle,
    /// A save is running on a worker thread (this is the "waiting" text
    /// while a keyring prompt is open — E09-REQ-14).
    Saving,
    /// A remove is running on a worker thread.
    Removing,
    /// The last save succeeded; the field was cleared afterwards.
    Saved,
    /// The last remove succeeded (a missing password is not an error).
    Removed,
    /// The last save or remove failed; carries the reason, which never
    /// contains the password (INV-3).
    Failed(String),
    /// A save failed because the keyring could not be used while the
    /// keyring store was chosen (E09-REQ-16): the editor shows the reason
    /// and offers the private file instead. Nothing was saved anywhere —
    /// the store never falls back on its own.
    KeyringTrouble(String),
}

impl PasswordState {
    /// A save or remove worker is running: the buttons stay disabled and
    /// the panel keeps repainting so the result shows up.
    pub fn in_flight(&self) -> bool {
        matches!(self, Self::Saving | Self::Removing)
    }
}

/// Classify a failed save (pure, no GPU): a keyring-family error while the
/// keyring store was chosen is "keyring trouble" — the editor offers the
/// private file (E09-REQ-16); anything else is a plain failure. The reason
/// text comes from the error's own `Display`, which never carries a
/// password (INV-3).
fn save_failure_state(kind: SecretStoreKind, err: &device_manager::SecretError) -> PasswordState {
    use device_manager::SecretError as E;
    let keyring_trouble = matches!(
        err,
        E::KeyringUnavailable { .. } | E::KeyringLocked | E::KeyringRefused | E::KeyringFailed { .. }
    );
    if kind == SecretStoreKind::Keyring && keyring_trouble {
        PasswordState::KeyringTrouble(err.to_string())
    } else {
        PasswordState::Failed(err.to_string())
    }
}

#[derive(Debug)]
enum Event {
    SaveDone {
        generation: u64,
        /// The store kind the save was asked about (the choice may have
        /// moved on screen since; the classification uses the one it ran
        /// with).
        kind: SecretStoreKind,
        /// Story 9.2 review P: the password-store id the save stored under
        /// — carried back so a successful save can signal the capture
        /// thread to retry the source it belongs to.
        id: String,
        result: Result<(), device_manager::SecretError>,
    },
    RemoveDone {
        generation: u64,
        result: Result<(), device_manager::SecretError>,
    },
}

/// The id to store a password under: the source's stable id, assigned on
/// first use so it outlives renames and the password is found again
/// (E09-REQ-14). Pure in-memory (a random hex id), safe on any thread.
fn password_store_id(dev: &mut ConfigDevice) -> String {
    dev.ensure_id().to_string()
}

/// Panel-owned UI and worker state of the VNC editor.
pub struct VncEditor {
    backend: Arc<dyn PasswordBackend>,
    tx: Sender<Event>,
    rx: Receiver<Event>,
    generation: u64,
    state: PasswordState,
    /// The password field's buffer. Never pre-filled from the store and
    /// cleared after a successful save: the stored password is never shown
    /// again (INV-3). Story 9.2 review I: held in a [`Zeroizing`] buffer —
    /// the bytes are overwritten on drop, and the manual [`Debug`](std::fmt::Debug)
    /// impl below redacts it.
    password_text: Zeroizing<String>,
    /// The source index this state belongs to.
    bound: Option<usize>,
    /// Story 9.2 review H: a save/remove worker is running — even when the
    /// editor's own state was abandoned by a reset or a re-sync (source
    /// list changed, edits discarded). `reset`/`sync_for` do NOT clear it;
    /// the worker clears it when it finishes, and the UI keeps Save (and
    /// Remove) disabled while it is set, so an abandoned worker — a keyring
    /// prompt still up, say — cannot be double-submitted.
    job_running: Arc<AtomicBool>,
    /// Story 9.2 review P: ids of sources whose password save just
    /// succeeded, queued for the owner (the window) to relay to the capture
    /// thread — a parked feed must retry its source once the password it
    /// was missing exists. Drained by [`VncEditor::take_saved_ids`];
    /// [`VncEditor::reset`] drops the queue (an abandoned save must not
    /// signal a retry).
    saved_ids: Vec<String>,
}

/// Story 9.2 review I: the typed password never reaches a Debug output —
/// the field is redacted (the buffer itself is a [`Zeroizing`] one, zeroized
/// on drop, whose own Debug is non-exhaustive too).
impl std::fmt::Debug for VncEditor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VncEditor")
            .field("generation", &self.generation)
            .field("state", &self.state)
            .field("bound", &self.bound)
            .field("job_running", &self.job_running())
            .field("password_text", &"<redacted>")
            .finish()
    }
}

impl Default for VncEditor {
    fn default() -> Self {
        Self::with_backend(Arc::new(StoreBackend))
    }
}

impl VncEditor {
    pub fn with_backend(backend: Arc<dyn PasswordBackend>) -> Self {
        let (tx, rx) = channel();
        Self {
            backend,
            tx,
            rx,
            generation: 0,
            state: PasswordState::Idle,
            password_text: Zeroizing::new(String::new()),
            bound: None,
            job_running: Arc::new(AtomicBool::new(false)),
            saved_ids: Vec::new(),
        }
    }

    /// The source index this state is bound to, if any.
    pub fn bound(&self) -> Option<usize> {
        self.bound
    }

    /// Story 9.2 review H: a save/remove worker is running — including an
    /// abandoned one (a `reset` or re-sync forgot the state, but the worker
    /// still runs). The UI keeps Save/Remove disabled while this is set.
    pub fn job_running(&self) -> bool {
        self.job_running.load(Ordering::SeqCst)
    }

    pub fn state(&self) -> &PasswordState {
        &self.state
    }

    /// The password field's buffer (never holds a stored password).
    pub fn password_text(&self) -> &str {
        self.password_text.as_str()
    }

    /// A save or remove worker is running: the owner keeps repainting so
    /// the result shows up without input.
    pub fn is_busy(&self) -> bool {
        self.state.in_flight()
    }

    /// Story 9.2 review P: drain the ids of sources whose password save
    /// just succeeded. The owner relays each to the capture thread so a
    /// feed parked on a missing password retries its source. Empty in the
    /// common case; the queue is only ever appended by `poll`.
    pub fn take_saved_ids(&mut self) -> Vec<String> {
        std::mem::take(&mut self.saved_ids)
    }

    /// Forget everything: the panel (re)opened, the edits were discarded or
    /// the source list changed. In-flight workers are abandoned by the
    /// generation bump; their late results are dropped.
    pub fn reset(&mut self) {
        self.generation += 1;
        self.state = PasswordState::Idle;
        // Story 9.2 review I: a fresh buffer — the old one's bytes are
        // zeroized as it drops (a plain clear() would leave them in place).
        self.password_text = Zeroizing::new(String::new());
        self.bound = None;
        // Story 9.2 review P: an abandoned session must not signal a retry
        // (a discard removes the passwords it saved, review C).
        self.saved_ids.clear();
    }

    /// Bind the editor to source `index` (like `RemoteEditor::sync_for`).
    /// A newly selected source clears the field and the session status;
    /// editing host, port or login under the same index keeps them — the
    /// stored password belongs to the source's id, not its endpoint, and
    /// the field never holds a stored password anyway.
    pub fn sync_for(&mut self, index: usize) {
        if self.bound == Some(index) {
            return;
        }
        self.generation += 1;
        self.state = PasswordState::Idle;
        // Story 9.2 review I: a fresh buffer — the old one's bytes are
        // zeroized as it drops.
        self.password_text = Zeroizing::new(String::new());
        self.bound = Some(index);
    }

    /// Start saving the typed password under `id` in the `kind` store, on a
    /// worker thread (INV-1). Ignored while a job is running or the field
    /// is empty. The field is cleared once the save succeeds — the password
    /// is never typed back into it.
    pub fn start_save(&mut self, kind: SecretStoreKind, id: &str) {
        if self.state.in_flight() || self.password_text.is_empty() {
            return;
        }
        self.generation += 1;
        let generation = self.generation;
        self.state = PasswordState::Saving;
        // Story 9.2 review H: the flag outlives a reset — the worker clears
        // it when it finishes, not the editor when it forgets.
        self.job_running.store(true, Ordering::SeqCst);
        let job_running = Arc::clone(&self.job_running);
        let password = device_manager::Password::new(&self.password_text);
        let backend = Arc::clone(&self.backend);
        let tx = self.tx.clone();
        let id = id.to_string();
        let spawned = std::thread::Builder::new()
            .name("vnc-password-save".to_string())
            .spawn(move || {
                let result = backend.save(kind, &id, &password);
                job_running.store(false, Ordering::SeqCst);
                let _ = tx.send(Event::SaveDone {
                    generation,
                    kind,
                    id,
                    result,
                });
            });
        if let Err(e) = spawned {
            // No worker started; the flag must not stay set.
            self.job_running.store(false, Ordering::SeqCst);
            log::warn!("vnc password save thread spawn failed: {e}");
            self.state = PasswordState::Failed("could not start the password worker".to_string());
        }
    }

    /// Start removing the stored password of `id` on a worker thread, on a
    /// worker thread (INV-1). Ignored while a job is running. Both stores
    /// are swept: the store choice does not move existing passwords, so the
    /// password can sit in either one.
    pub fn start_remove(&mut self, id: &str) {
        if self.state.in_flight() {
            return;
        }
        self.generation += 1;
        let generation = self.generation;
        self.state = PasswordState::Removing;
        // Story 9.2 review H: the flag outlives a reset (see start_save).
        self.job_running.store(true, Ordering::SeqCst);
        let job_running = Arc::clone(&self.job_running);
        let backend = Arc::clone(&self.backend);
        let tx = self.tx.clone();
        let id = id.to_string();
        let spawned = spawn_remove_sweep(&backend, &id, move |result| {
            job_running.store(false, Ordering::SeqCst);
            let _ = tx.send(Event::RemoveDone { generation, result });
        });
        if let Err(e) = spawned {
            // No worker started; the flag must not stay set.
            self.job_running.store(false, Ordering::SeqCst);
            log::warn!("vnc password remove thread spawn failed: {e}");
            self.state = PasswordState::Failed("could not start the password worker".to_string());
        }
    }

    /// The user picked the private file after a keyring failure
    /// (E09-REQ-16): the trouble message goes away; the save is retried
    /// when the user presses Save again (nothing is saved by the choice
    /// itself).
    pub fn use_private_file(&mut self) {
        self.generation += 1;
        self.state = PasswordState::Idle;
    }

    /// Apply pending worker results. Non-blocking; call once per frame.
    pub fn poll(&mut self) {
        while let Ok(event) = self.rx.try_recv() {
            self.apply(event);
        }
    }

    fn apply(&mut self, event: Event) {
        match event {
            Event::SaveDone { generation, kind, id, result } => {
                if generation != self.generation {
                    return;
                }
                match result {
                    Ok(()) => {
                        // Story 9.2 review I: a fresh buffer — the typed
                        // password's bytes are zeroized as the old one drops.
                        self.password_text = Zeroizing::new(String::new());
                        self.state = PasswordState::Saved;
                        // Story 9.2 review P: the password now exists under
                        // `id` — queue the signal that un-parks a feed whose
                        // source was waiting for exactly this.
                        self.saved_ids.push(id);
                    }
                    Err(e) => self.state = save_failure_state(kind, &e),
                }
            }
            Event::RemoveDone { generation, result } => {
                if generation != self.generation {
                    return;
                }
                self.state = match result {
                    Ok(()) => PasswordState::Removed,
                    // The reason never carries the password (INV-3).
                    Err(e) => PasswordState::Failed(e.to_string()),
                };
            }
        }
    }
}

/// Spawn a worker that sweeps `id` out of every store and reports the
/// outcome through `report`. The first error wins; a missing password is
/// not an error, so the sweep reports success when every store took the
/// removal. Returns the thread handle's error when the worker could not
/// start.
fn spawn_remove_sweep(
    backend: &Arc<dyn PasswordBackend>,
    id: &str,
    report: impl FnOnce(Result<(), device_manager::SecretError>) + Send + 'static,
) -> std::io::Result<()> {
    let backend = Arc::clone(backend);
    let id = id.to_string();
    std::thread::Builder::new()
        .name("vnc-password-remove".to_string())
        .spawn(move || {
            let mut first_error = None;
            for kind in removal_stores() {
                if let Err(e) = backend.remove(kind, &id) {
                    if first_error.is_none() {
                        first_error = Some(e);
                    }
                }
            }
            report(match first_error {
                Some(e) => Err(e),
                None => Ok(()),
            });
        })
        .map(|_| ())
}

// ============================================================
// Removal on source removal: a job that outlives editor resets
// ============================================================

#[derive(Debug)]
enum JobEvent {
    SourceRemoveDone {
        id: String,
        result: Result<(), device_manager::SecretError>,
    },
}

/// Fire-and-forget password removals for removed sources (E09-REQ-05:
/// removing a source removes its stored password). This lives outside
/// [`VncEditor`] on purpose: the source-list edit that removes a source
/// also resets the editor, and the removal must survive that reset. Failures
/// are logged, never shown — the source is already gone from the list, and
/// a failed sweep leaves the password in a store nothing reads any more.
#[derive(Debug)]
pub struct PasswordJobs {
    backend: Arc<dyn PasswordBackend>,
    /// One channel for the life of the panel: every job reports on it, so
    /// a job started while another runs never loses its receiver.
    tx: Sender<JobEvent>,
    rx: Receiver<JobEvent>,
    /// Story 9.2 review B: ids of removed sources whose password removal
    /// has NOT started yet. Removing a source is an edit like any other:
    /// Undo puts the source (and its password) back, and Discard throws
    /// the whole edit away — so the removal only starts when the config
    /// save succeeds and the source is really gone (the panel then
    /// [`flush`](Self::flush)es the queue). Undo drops the id again
    /// ([`drop_id`](Self::drop_id)); Discard clears the queue
    /// ([`clear`](Self::clear)).
    pending: Vec<String>,
}

impl Default for PasswordJobs {
    fn default() -> Self {
        Self::with_backend(Arc::new(StoreBackend))
    }
}

impl PasswordJobs {
    pub fn with_backend(backend: Arc<dyn PasswordBackend>) -> Self {
        let (tx, rx) = channel();
        Self { backend, tx, rx, pending: Vec::new() }
    }

    /// Story 9.2 review B: queue a removal for a source that was removed
    /// in the (still unsaved) edit. The worker does not start until
    /// [`flush`](Self::flush) runs — a save that never happens must not
    /// delete the password of a source that is still in the config.
    pub fn queue_remove(&mut self, id: &str) {
        if !self.pending.iter().any(|queued| queued == id) {
            self.pending.push(id.to_string());
        }
    }

    /// Story 9.2 review B: drop a queued removal — the source came back
    /// (Undo), so its password stays.
    pub fn drop_id(&mut self, id: &str) {
        self.pending.retain(|queued| queued != id);
    }

    /// Story 9.2 review B: throw the queue away without removing anything
    /// (the edit was discarded or replaced; the sources — and their
    /// passwords — are back).
    pub fn clear(&mut self) {
        self.pending.clear();
    }

    /// Story 9.2 review B: start the queued removals — the config save
    /// succeeded, so the removed sources are really gone. Clears the
    /// queue; a failed removal is logged, never shown (the password is
    /// already unreachable through the config).
    pub fn flush(&mut self) {
        let ids = std::mem::take(&mut self.pending);
        for id in ids {
            self.start_remove(&id);
        }
    }

    /// The queued ids (not yet started), for tests and bookkeeping.
    pub fn pending(&self) -> &[String] {
        &self.pending
    }

    /// Start removing the stored password of a removed source on a worker
    /// thread (INV-1). Both stores are swept; a missing password is not an
    /// error.
    pub fn start_remove(&mut self, id: &str) {
        let tx = self.tx.clone();
        let id_for_report = id.to_string();
        let spawned = spawn_remove_sweep(&self.backend, id, move |result| {
            let _ = tx.send(JobEvent::SourceRemoveDone { id: id_for_report, result });
        });
        if let Err(e) = spawned {
            log::warn!("could not start the password-removal worker for source {id}: {e}");
        }
    }

    /// Apply pending job results (logging them). Non-blocking; call once
    /// per frame while the panel renders.
    pub fn poll(&mut self) {
        while let Ok(event) = self.rx.try_recv() {
            match event {
                JobEvent::SourceRemoveDone { id, result } => match result {
                    Ok(()) => {
                        log::debug!("removed the stored password of source {id}");
                    }
                    Err(e) => {
                        // The id is a random hex id, not a secret; the
                        // error never carries the password (INV-3).
                        log::warn!(
                            "could not remove the stored password of source {id}: {e}"
                        );
                    }
                },
            }
        }
    }
}

// ============================================================
// Rendering
// ============================================================

/// The login-kind choices of the editor, in combo-box order.
fn login_kinds() -> [VncLoginKind; 3] {
    [VncLoginKind::None, VncLoginKind::Password, VncLoginKind::Apple]
}

fn login_label(kind: VncLoginKind) -> &'static str {
    match kind {
        VncLoginKind::None => "No password",
        VncLoginKind::Password => "Password",
        VncLoginKind::Apple => "Apple Screen Sharing",
    }
}

fn store_label(kind: SecretStoreKind) -> &'static str {
    match kind {
        SecretStoreKind::Keyring => "Keyring (default)",
        SecretStoreKind::File => "Private file",
    }
}

/// The unencrypted-connection warning of the VNC editor (E09-REQ-10).
/// Pure so a test can assert what the editor warns about.
fn unencrypted_warning() -> &'static str {
    "VNC connections are not encrypted. Use this source only on a trusted network, a VPN, or an SSH tunnel."
}

/// Render the VNC editor for source `index`. Returns true when the user
/// changed the config (host, port, login, user, the store choice, or a
/// first-time id assignment). KVM is rendered by the caller
/// (`source_editor::render_kvm_block`).
pub fn render_vnc_editor(
    ui: &mut egui::Ui,
    s: f32,
    index: usize,
    dev: &mut ConfigDevice,
    store: &mut SecretStoreKind,
    editor: &mut VncEditor,
) -> bool {
    let mut changed = false;
    editor.sync_for(index);
    if editor.is_busy() {
        // Results arrive on a channel; repaint so they show without input.
        ui.ctx().request_repaint_after(Duration::from_millis(200));
    }
    crate::settings_sections::apply_form_style(ui, s);

    {
        // Host, port, login kind and user — the config edits. Scoped so the
        // `dev` borrow ends before the password section needs `dev` again.
        let Some(vnc) = dev.vnc.as_mut() else {
            return false;
        };
        egui::Grid::new("vnc-editor-host")
            .num_columns(2)
            .spacing([12.0 * s, 6.0 * s])
            .show(ui, |ui| {
                ui.label(egui::RichText::new("Host").size(20.0 * s));
                if ui
                    .add(
                        egui::TextEdit::singleline(&mut vnc.host)
                            .id(egui::Id::new("vnc-editor-host-field"))
                            .hint_text("hostname or IP address")
                            .desired_width(380.0 * s),
                    )
                    .changed()
                {
                    changed = true;
                }
                ui.end_row();
                ui.label(egui::RichText::new("Port").size(20.0 * s));
                if ui
                    // Story 9.2 review J: the range starts at 1 — port 0 is
                    // not a valid endpoint (VncConfig::validate rejects it).
                    .add(egui::DragValue::new(&mut vnc.port).range(1..=65535).speed(1.0))
                    .changed()
                {
                    changed = true;
                }
                ui.end_row();
                ui.label(egui::RichText::new("Login").size(20.0 * s));
                egui::ComboBox::from_id_salt("vnc-editor-login-combo")
                    .selected_text(login_label(vnc.login))
                    .show_ui(ui, |ui| {
                        for kind in login_kinds() {
                            if ui
                                .selectable_value(&mut vnc.login, kind, login_label(kind))
                                .changed()
                            {
                                changed = true;
                            }
                        }
                    });
                ui.end_row();
                if vnc.login == VncLoginKind::Apple {
                    ui.label(egui::RichText::new("User").size(20.0 * s));
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut vnc.user)
                                .id(egui::Id::new("vnc-editor-user-field"))
                                .hint_text("macOS account name")
                                .desired_width(380.0 * s),
                        )
                        .changed()
                    {
                        changed = true;
                    }
                    ui.end_row();
                }
            });
    }

    changed |= render_password_section(ui, s, dev, store, editor);

    // The unencrypted-connection warning is always on screen while the
    // editor is open (E09-REQ-10).
    ui.add_space(10.0 * s);
    ui.label(
        egui::RichText::new(unencrypted_warning())
            .size(16.0 * s)
            .color(ACCENT),
    );
    changed
}

/// The password section: the store choice, the masked field (never
/// pre-filled), Save / Remove and the status line. Returns true when the
/// config changed (the store choice, or a first-time id assignment).
/// Story 9.2 review K: whether a source offers password storage at all. A
/// source that does not use a password (login `none`) cannot store one —
/// the field and Save are disabled for it. Remove stays available when an
/// id exists (a password saved earlier under another login should still be
/// removable), so the caller gates Remove separately.
fn password_storage_offered(dev: &ConfigDevice) -> bool {
    !matches!(dev.vnc.as_ref().map(|v| v.login), Some(VncLoginKind::None))
}

fn render_password_section(
    ui: &mut egui::Ui,
    s: f32,
    dev: &mut ConfigDevice,
    store: &mut SecretStoreKind,
    editor: &mut VncEditor,
) -> bool {
    let mut changed = false;
    ui.add_space(10.0 * s);
    ui.label(egui::RichText::new("Password").size(20.0 * s));

    // The store choice is one global setting (E09-REQ-17), shown here
    // because this is where it matters. Changing it does not move passwords
    // that are already saved — the note says so.
    egui::Grid::new("vnc-editor-store")
        .num_columns(2)
        .spacing([12.0 * s, 6.0 * s])
        .show(ui, |ui| {
            ui.label(egui::RichText::new("Store").size(20.0 * s));
            egui::ComboBox::from_id_salt("vnc-editor-store-combo")
                .selected_text(store_label(*store))
                .show_ui(ui, |ui| {
                    for kind in [SecretStoreKind::Keyring, SecretStoreKind::File] {
                        if ui.selectable_value(store, kind, store_label(kind)).changed() {
                            changed = true;
                        }
                    }
                });
            ui.end_row();
        });
    ui.label(
        egui::RichText::new("Changing the store does not move passwords that are already saved.")
            .size(15.0 * s)
            .color(OVERLAY_TEXT_DIM),
    );

    // Story 9.2 review H: an abandoned worker (reset/re-sync forgot the
    // state but it still runs) keeps the buttons disabled too.
    let busy = editor.is_busy() || editor.job_running();
    // Story 9.2 review K: a source that does not use a password (login
    // none) cannot store one — the field and Save are disabled. Remove
    // stays available when an id exists: a password saved earlier under
    // another login should still be removable.
    let storage_offered = password_storage_offered(dev);
    ui.add_space(6.0 * s);
    ui.horizontal(|ui| {
        // The masked field: never pre-filled from the store, cleared after a
        // successful save. Typing does not mark the config dirty — the
        // password never goes into config.yaml (INV-3).
        ui.add_enabled(
            storage_offered,
            // Story 9.2 review I: explicit deref — egui's TextBuffer is
            // implemented for String, not for the Zeroizing wrapper.
            egui::TextEdit::singleline(&mut *editor.password_text)
                .id(egui::Id::new("vnc-editor-password-field"))
                .password(true)
                .hint_text("Enter the password")
                .desired_width(320.0 * s),
        );
        let can_save = !busy && storage_offered && !editor.password_text.is_empty();
        // Story 9.2 review C: the button says it saves NOW — a password
        // saved under a session-assigned id is stored immediately, even if
        // the config edit is later discarded.
        if ui.add_enabled(can_save, egui::Button::new("Save password now")).clicked() {
            // The id is assigned on first use so it outlives renames
            // (E09-REQ-14); assigning it is a config change.
            let had_id = dev.id.is_some();
            let id = password_store_id(dev);
            changed |= !had_id;
            editor.start_save(*store, &id);
        }
        // Without an id nothing can be stored under this source, so there
        // is nothing to remove.
        let can_remove = !busy && dev.id.is_some();
        if ui.add_enabled(can_remove, egui::Button::new("Remove")).clicked() {
            if let Some(id) = dev.id.as_deref() {
                editor.start_remove(id);
            }
        }
    });

    // R3: with login "No password" the field and Save above are disabled
    // and gave no reason — say why, right under the field.
    if !storage_offered {
        ui.add_space(4.0 * s);
        ui.label(
            egui::RichText::new("Choose a login above to use a password")
                .size(16.0 * s)
                .color(OVERLAY_TEXT_DIM),
        );
    }

    ui.add_space(4.0 * s);
    match editor.state() {
        PasswordState::Idle => {
            ui.label(
                egui::RichText::new(
                    "The password is stored outside config.yaml and is never shown again.",
                )
                .size(16.0 * s)
                .color(OVERLAY_TEXT_DIM),
            );
        }
        // The waiting text while a keyring prompt is open (E09-REQ-14).
        PasswordState::Saving => {
            ui.label(
                egui::RichText::new("Saving…")
                    .size(16.0 * s)
                    .color(OVERLAY_TEXT_DIM),
            );
        }
        PasswordState::Removing => {
            ui.label(
                egui::RichText::new("Removing…")
                    .size(16.0 * s)
                    .color(OVERLAY_TEXT_DIM),
            );
        }
        PasswordState::Saved => {
            ui.label(
                egui::RichText::new("Password saved.")
                    .size(16.0 * s)
                    .color(SAVED_COLOR),
            );
        }
        PasswordState::Removed => {
            ui.label(
                egui::RichText::new("Password removed.")
                    .size(16.0 * s)
                    .color(OVERLAY_TEXT_DIM),
            );
        }
        PasswordState::Failed(reason) => {
            ui.label(
                egui::RichText::new(reason.as_str())
                    .size(16.0 * s)
                    .color(ERROR_COLOR),
            );
        }
        PasswordState::KeyringTrouble(reason) => {
            // E09-REQ-16: show the reason and offer the private file.
            // Nothing was saved anywhere; the save is retried only when the
            // user presses Save again with the file store chosen.
            ui.label(
                egui::RichText::new(reason.as_str())
                    .size(16.0 * s)
                    .color(ERROR_COLOR),
            );
            if ui
                .button(egui::RichText::new("Use private file instead").size(17.0 * s))
                .clicked()
            {
                *store = SecretStoreKind::File;
                editor.use_private_file();
                changed = true;
            }
        }
    }
    changed
}

// ============================================================
// Tests
// ============================================================

#[cfg(test)]
mod tests {
    use super::*;
    use device_manager::{Password, SecretError};
    use pouncelot_config::VncConfig;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    /// A scriptable backend that records what it was asked to do. `save`
    /// and `remove` can be told to fail with a chosen error — a factory,
    /// because `SecretError` is not `Clone`.
    struct FakeBackend {
        saves: Mutex<Vec<(SecretStoreKind, String)>>,
        removes: Mutex<Vec<(SecretStoreKind, String)>>,
        save_error: Mutex<Option<Arc<dyn Fn() -> SecretError + Send + Sync>>>,
        remove_error: Mutex<Option<Arc<dyn Fn() -> SecretError + Send + Sync>>>,
        save_count: AtomicUsize,
        /// Story 9.2 review H test hook: hold the next save until the
        /// sender returned by [`hold_save`](FakeBackend::hold_save) is
        /// dropped or fired.
        save_gate: Mutex<Option<Receiver<()>>>,
    }

    // Manual: the error factories are not `Debug`.
    impl std::fmt::Debug for FakeBackend {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("FakeBackend")
                .field("saves", &self.saves)
                .field("removes", &self.removes)
                .field("save_count", &self.save_count)
                .finish_non_exhaustive()
        }
    }

    impl FakeBackend {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                saves: Mutex::new(Vec::new()),
                removes: Mutex::new(Vec::new()),
                save_error: Mutex::new(None),
                remove_error: Mutex::new(None),
                save_count: AtomicUsize::new(0),
                save_gate: Mutex::new(None),
            })
        }

        /// Story 9.2 review H: hold the next save until the returned
        /// sender is dropped or fired — the abandoned-worker test needs a
        /// save that outlives a `reset`.
        fn hold_save(&self) -> Sender<()> {
            let (tx, rx) = channel();
            *self.save_gate.lock().expect("save_gate") = Some(rx);
            tx
        }

        fn fail_save_with(&self, make: impl Fn() -> SecretError + Send + Sync + 'static) {
            *self.save_error.lock().expect("save_error") = Some(Arc::new(make));
        }

        fn fail_remove_with(&self, make: impl Fn() -> SecretError + Send + Sync + 'static) {
            *self.remove_error.lock().expect("remove_error") = Some(Arc::new(make));
        }

        fn saved(&self) -> Vec<(SecretStoreKind, String)> {
            self.saves.lock().expect("saves").clone()
        }

        fn removed(&self) -> Vec<(SecretStoreKind, String)> {
            self.removes.lock().expect("removes").clone()
        }
    }

    impl PasswordBackend for FakeBackend {
        fn save(
            &self,
            kind: SecretStoreKind,
            id: &str,
            _password: &Password,
        ) -> Result<(), SecretError> {
            // Story 9.2 review H: optionally held (abandoned-worker test).
            if let Some(gate) = self.save_gate.lock().expect("save_gate").take() {
                let _ = gate.recv();
            }
            self.save_count.fetch_add(1, Ordering::SeqCst);
            self.saves
                .lock()
                .expect("saves")
                .push((kind, id.to_string()));
            let make = self.save_error.lock().expect("save_error").clone();
            match make {
                Some(f) => Err(f()),
                None => Ok(()),
            }
        }

        fn remove(&self, kind: SecretStoreKind, id: &str) -> Result<(), SecretError> {
            self.removes
                .lock()
                .expect("removes")
                .push((kind, id.to_string()));
            let make = self.remove_error.lock().expect("remove_error").clone();
            match make {
                Some(f) => Err(f()),
                None => Ok(()),
            }
        }
    }

    fn vnc_device(host: &str) -> ConfigDevice {
        let mut device = ConfigDevice::with_defaults("Mac", "");
        device.vnc = Some(VncConfig {
            host: host.to_string(),
            ..Default::default()
        });
        device
    }

    fn editor_with(backend: Arc<FakeBackend>) -> VncEditor {
        VncEditor::with_backend(backend)
    }

    /// Coerce the concrete fake to the trait object at the call site
    /// (`Arc::clone` cannot infer the upcast itself).
    fn jobs_with(backend: Arc<FakeBackend>) -> PasswordJobs {
        PasswordJobs::with_backend(backend)
    }

    /// Let the worker threads finish: the channel is drained by `poll`, so
    /// poll until the state leaves `in_flight` (bounded — a hang fails the
    /// test instead of spinning forever).
    fn settle(editor: &mut VncEditor) {
        for _ in 0..1000 {
            editor.poll();
            if !editor.is_busy() {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("password worker did not finish");
    }

    // --- the pure classifiers -------------------------------------------

    #[test]
    fn save_failure_classifies_keyring_trouble() {
        use SecretError as E;
        let trouble = |e: E| save_failure_state(SecretStoreKind::Keyring, &e);
        assert!(matches!(
            trouble(E::KeyringUnavailable { reason: "no provider".into() }),
            PasswordState::KeyringTrouble(_)
        ));
        assert!(matches!(trouble(E::KeyringLocked), PasswordState::KeyringTrouble(_)));
        assert!(matches!(trouble(E::KeyringRefused), PasswordState::KeyringTrouble(_)));
        assert!(matches!(
            trouble(E::KeyringFailed { reason: "no".into() }),
            PasswordState::KeyringTrouble(_)
        ));
        // The same errors on the file store, and file-store errors on the
        // file store, are plain failures.
        assert!(matches!(
            save_failure_state(SecretStoreKind::File, &E::KeyringLocked),
            PasswordState::Failed(_)
        ));
        assert!(matches!(
            save_failure_state(
                SecretStoreKind::File,
                &E::WriteFile {
                    path: "/x".into(),
                    source: std::io::Error::other("io"),
                }
            ),
            PasswordState::Failed(_)
        ));
        // The reason text never carries a password (INV-3).
        let state = trouble(E::KeyringUnavailable { reason: "no provider".into() });
        let PasswordState::KeyringTrouble(reason) = state else {
            panic!("expected trouble");
        };
        assert!(reason.contains("no provider"));
    }

    #[test]
    fn removal_stores_sweep_both_kinds() {
        assert_eq!(
            removal_stores(),
            [SecretStoreKind::Keyring, SecretStoreKind::File]
        );
    }

    #[test]
    fn abandoned_save_keeps_save_blocked_until_the_worker_finishes() {
        // Story 9.2 review H: reset() forgets the in-flight state, but the
        // worker (a keyring prompt still up, say) keeps running — the flag
        // outlives the reset, so the UI keeps Save disabled until it
        // finishes.
        let backend = FakeBackend::new();
        let gate = backend.hold_save();
        let mut editor = editor_with(Arc::clone(&backend));
        editor.sync_for(0);
        editor.password_text = Zeroizing::new("hunter2".to_string());
        editor.start_save(SecretStoreKind::Keyring, "abc123");
        assert!(editor.job_running(), "the flag is set while the save runs");
        // The edit is discarded / the source list changed: the UI state is
        // abandoned, but the worker still runs.
        editor.reset();
        assert_eq!(editor.state(), &PasswordState::Idle);
        assert!(!editor.is_busy(), "the abandoned state reports idle");
        assert!(editor.job_running(), "the flag survives the reset");
        editor.sync_for(0);
        assert!(editor.job_running(), "sync_for does not clear it either");
        // The save finishes: the flag clears (the late event is dropped by
        // the generation bump, but the worker clears the flag regardless).
        drop(gate);
        for _ in 0..1000 {
            editor.poll();
            if !editor.job_running() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            !editor.job_running(),
            "the flag clears when the abandoned worker finishes"
        );
        assert_eq!(backend.saved().len(), 1, "the held save did run");
    }

    #[test]
    fn debug_output_never_shows_the_typed_password() {
        // Story 9.2 review I: the manual Debug impl redacts the field — a
        // debug-formatted editor (logs, test panics) must not leak it.
        let mut editor = editor_with(FakeBackend::new());
        editor.sync_for(0);
        editor.password_text = Zeroizing::new("hunter2".to_string());
        let debug = format!("{editor:?}");
        assert!(!debug.contains("hunter2"), "Debug redacts the typed password");
        assert!(debug.contains("<redacted>"));
        // The field is still readable through the getter.
        assert_eq!(editor.password_text(), "hunter2");
    }

    #[test]
    fn password_store_id_assigns_once_and_is_stable() {
        let mut dev = vnc_device("mac.local");
        assert!(dev.id.is_none());
        let first = password_store_id(&mut dev);
        assert_eq!(first.len(), 32, "a 128-bit hex id");
        assert!(first.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(password_store_id(&mut dev), first, "stable across calls");
    }

    // --- the save / remove flows ----------------------------------------

    #[test]
    fn start_save_stores_under_the_id_and_clears_the_field() {
        let backend = FakeBackend::new();
        let mut editor = editor_with(Arc::clone(&backend));
        editor.sync_for(0);
        editor.password_text = Zeroizing::new("hunter2".to_string());
        editor.start_save(SecretStoreKind::Keyring, "abc123");
        assert_eq!(editor.state(), &PasswordState::Saving);
        // A second save while busy is ignored.
        editor.start_save(SecretStoreKind::File, "abc123");
        settle(&mut editor);
        assert_eq!(editor.state(), &PasswordState::Saved);
        assert!(
            editor.password_text.is_empty(),
            "the stored password is never typed back into the field"
        );
        assert_eq!(backend.saved(), vec![(SecretStoreKind::Keyring, "abc123".to_string())]);
        assert_eq!(backend.save_count.load(Ordering::SeqCst), 1);
    }

    /// Story 9.2 review P: a successful save queues the source id for the
    /// window to relay to the capture thread (a feed parked on the missing
    /// password retries its source); draining is destructive.
    #[test]
    fn successful_save_queues_the_id_for_the_owner() {
        let backend = FakeBackend::new();
        let mut editor = editor_with(Arc::clone(&backend));
        editor.sync_for(0);
        editor.password_text = Zeroizing::new("hunter2".to_string());
        editor.start_save(SecretStoreKind::Keyring, "abc123");
        settle(&mut editor);
        assert_eq!(editor.state(), &PasswordState::Saved);
        assert_eq!(editor.take_saved_ids(), vec!["abc123".to_string()]);
        // The queue is drained: a second take is empty.
        assert!(editor.take_saved_ids().is_empty());
    }

    /// Story 9.2 review P: a failed save queues nothing — retrying cannot
    /// fix a password that was never stored.
    #[test]
    fn failed_save_queues_nothing() {
        let backend = FakeBackend::new();
        backend.fail_save_with(|| SecretError::KeyringUnavailable { reason: "no provider".to_string() });
        let mut editor = editor_with(backend);
        editor.sync_for(0);
        editor.password_text = Zeroizing::new("hunter2".to_string());
        editor.start_save(SecretStoreKind::Keyring, "abc123");
        settle(&mut editor);
        assert!(editor.take_saved_ids().is_empty());
    }

    /// Story 9.2 review P: a reset drops the queue — an abandoned session
    /// must not signal a retry (a discard removes the passwords it saved,
    /// review C).
    #[test]
    fn reset_drops_queued_saved_ids() {
        let backend = FakeBackend::new();
        let mut editor = editor_with(Arc::clone(&backend));
        editor.sync_for(0);
        editor.password_text = Zeroizing::new("hunter2".to_string());
        editor.start_save(SecretStoreKind::Keyring, "abc123");
        settle(&mut editor);
        editor.reset();
        assert!(editor.take_saved_ids().is_empty());
    }

    #[test]
    fn start_save_refuses_an_empty_field() {
        let backend = FakeBackend::new();
        let mut editor = editor_with(Arc::clone(&backend));
        editor.sync_for(0);
        editor.start_save(SecretStoreKind::Keyring, "abc123");
        assert_eq!(editor.state(), &PasswordState::Idle);
        settle(&mut editor);
        assert!(backend.saved().is_empty());
    }

    #[test]
    fn save_failure_keeps_the_field_and_shows_the_reason() {
        let backend = FakeBackend::new();
        backend.fail_save_with(|| SecretError::KeyringUnavailable { reason: "no provider".to_string() });
        let mut editor = editor_with(Arc::clone(&backend));
        editor.sync_for(0);
        editor.password_text = Zeroizing::new("hunter2".to_string());
        editor.start_save(SecretStoreKind::Keyring, "abc123");
        settle(&mut editor);
        match editor.state() {
            PasswordState::KeyringTrouble(reason) => assert!(reason.contains("no provider")),
            other => panic!("expected keyring trouble, got {other:?}"),
        }
        // E09-REQ-16: nothing was saved, and the typed password stays in
        // the field so the user can retry after picking the file store.
        assert!(!editor.password_text.is_empty());
        assert_eq!(backend.saved().len(), 1, "the attempt reached the backend");
    }

    #[test]
    fn use_private_file_clears_the_trouble_state() {
        let backend = FakeBackend::new();
        backend.fail_save_with(|| SecretError::KeyringLocked);
        let mut editor = editor_with(backend);
        editor.sync_for(0);
        editor.password_text = Zeroizing::new("hunter2".to_string());
        editor.start_save(SecretStoreKind::Keyring, "abc123");
        settle(&mut editor);
        assert!(matches!(editor.state(), PasswordState::KeyringTrouble(_)));
        editor.use_private_file();
        assert_eq!(editor.state(), &PasswordState::Idle);
    }

    #[test]
    fn start_remove_sweeps_both_stores() {
        let backend = FakeBackend::new();
        let mut editor = editor_with(Arc::clone(&backend));
        editor.sync_for(0);
        editor.start_remove("abc123");
        assert_eq!(editor.state(), &PasswordState::Removing);
        settle(&mut editor);
        assert_eq!(editor.state(), &PasswordState::Removed);
        assert_eq!(
            backend.removed(),
            vec![
                (SecretStoreKind::Keyring, "abc123".to_string()),
                (SecretStoreKind::File, "abc123".to_string()),
            ],
            "a removal sweeps both stores: the choice does not move passwords"
        );
    }

    #[test]
    fn remove_failure_is_shown_as_a_plain_failure() {
        let backend = FakeBackend::new();
        backend.fail_remove_with(|| SecretError::KeyringLocked);
        let mut editor = editor_with(backend);
        editor.sync_for(0);
        editor.start_remove("abc123");
        settle(&mut editor);
        match editor.state() {
            PasswordState::Failed(reason) => assert!(reason.contains("locked")),
            other => panic!("expected a plain failure, got {other:?}"),
        }
    }

    #[test]
    fn removing_a_missing_password_is_not_an_error() {
        // The real stores answer Ok for a missing id; the fake's default
        // result is Ok, so a sweep with nothing stored reports success.
        let backend = FakeBackend::new();
        let mut editor = editor_with(backend);
        editor.sync_for(0);
        editor.start_remove("never-stored");
        settle(&mut editor);
        assert_eq!(editor.state(), &PasswordState::Removed);
    }

    // --- binding and resets ----------------------------------------------

    #[test]
    fn sync_for_resets_on_a_new_index_and_keeps_the_same_one() {
        let backend = FakeBackend::new();
        let mut editor = editor_with(backend);
        editor.sync_for(0);
        editor.password_text = Zeroizing::new("hunter2".to_string());
        assert_eq!(editor.bound(), Some(0));
        // Same index: the field survives.
        editor.sync_for(0);
        assert_eq!(editor.password_text(), "hunter2");
        // New index: the field and the status are cleared.
        editor.sync_for(1);
        assert_eq!(editor.bound(), Some(1));
        assert!(editor.password_text().is_empty());
        assert_eq!(editor.state(), &PasswordState::Idle);
    }

    #[test]
    fn reset_forgets_everything_and_drops_late_results() {
        let backend = FakeBackend::new();
        let mut editor = editor_with(Arc::clone(&backend));
        editor.sync_for(0);
        editor.password_text = Zeroizing::new("hunter2".to_string());
        editor.start_save(SecretStoreKind::Keyring, "abc123");
        // Reset while the worker runs: the late result is dropped.
        editor.reset();
        // Wait for the abandoned worker to finish (it cannot be
        // interrupted) before asserting on what it did.
        for _ in 0..1000 {
            if !backend.saved().is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(editor.state(), &PasswordState::Idle);
        assert!(editor.password_text().is_empty());
        assert_eq!(editor.bound(), None);
        // The worker still ran, but its late result never reached the state.
        assert_eq!(backend.saved().len(), 1);
    }

    // --- the removal-on-source-removal jobs ------------------------------

    #[test]
    fn jobs_remove_the_password_of_a_removed_source() {
        let fake = FakeBackend::new();
        let mut jobs = jobs_with(Arc::clone(&fake));
        jobs.start_remove("abc123");
        // Drain until the job reported (poll once is not enough if the
        // worker has not sent yet). Wait for BOTH store sweeps: the worker
        // records keyring then file before it reports, so breaking on the
        // first entry races the second one (story 9.2 review pass).
        for _ in 0..1000 {
            jobs.poll();
            if fake.removed().len() >= 2 {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            fake.removed(),
            vec![
                (SecretStoreKind::Keyring, "abc123".to_string()),
                (SecretStoreKind::File, "abc123".to_string()),
            ]
        );
    }

    #[test]
    fn jobs_survive_several_removals() {
        let fake = FakeBackend::new();
        let mut jobs = jobs_with(Arc::clone(&fake));
        jobs.start_remove("id-1");
        jobs.start_remove("id-2");
        for _ in 0..1000 {
            jobs.poll();
            if fake.removed().len() >= 4 {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let removed = fake.removed();
        assert_eq!(removed.len(), 4, "both jobs swept both stores");
        assert!(removed.iter().any(|(_, id)| id == "id-1"));
        assert!(removed.iter().any(|(_, id)| id == "id-2"));
    }

    // --- the warning text -------------------------------------------------

    #[test]
    fn the_unencrypted_warning_names_the_escalations() {
        // E09-REQ-10: not encrypted; trusted network, VPN or SSH tunnel.
        let warning = unencrypted_warning();
        assert!(warning.contains("not encrypted"));
        assert!(warning.contains("trusted network"));
        assert!(warning.contains("VPN"));
        assert!(warning.contains("SSH tunnel"));
    }

    #[test]
    fn login_none_offers_no_password_storage() {
        // Story 9.2 review K: the field and Save are disabled for a source
        // that does not use a password; the other logins offer it.
        let mut dev = vnc_device("mac.local");
        dev.vnc.as_mut().expect("vnc").login = VncLoginKind::None;
        assert!(!password_storage_offered(&dev));
        dev.vnc.as_mut().expect("vnc").login = VncLoginKind::Password;
        assert!(password_storage_offered(&dev));
        dev.vnc.as_mut().expect("vnc").login = VncLoginKind::Apple;
        assert!(password_storage_offered(&dev));
    }

    // --- R3: the greyed-out field must say why ---------------------------

    /// Renders the password section headlessly and collects every text shape.
    fn rendered_password_texts(dev: &mut ConfigDevice) -> Vec<String> {
        let ctx = egui::Context::default();
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::Vec2::new(1280.0, 900.0),
            )),
            time: Some(0.0),
            ..Default::default()
        };
        let mut editor = VncEditor::default();
        let mut store = SecretStoreKind::default();
        let output = ctx.run_ui(raw, move |ui| {
            ui.vertical(|ui| {
                render_password_section(ui, 1.0, dev, &mut store, &mut editor);
            });
        });
        let mut texts = Vec::new();
        for clipped in &output.shapes {
            collect_text_shapes(&clipped.shape, &mut texts);
        }
        texts
    }

    /// Walks the shape tree collecting text galleys (the overlay test's
    /// `collect_shape`, local to this file).
    fn collect_text_shapes(shape: &egui::epaint::Shape, out: &mut Vec<String>) {
        match shape {
            egui::epaint::Shape::Text(t) => out.push(t.galley.text().to_string()),
            egui::epaint::Shape::Vec(shapes) => {
                for s in shapes {
                    collect_text_shapes(s, out);
                }
            }
            _ => {}
        }
    }

    #[test]
    fn the_greyed_password_field_explains_why() {
        // R3: with login "No password" the field and Save are disabled and
        // gave no reason — the section says "Choose a login above to use a
        // password" under the field.
        let mut dev = vnc_device("mac.local");
        dev.vnc.as_mut().expect("vnc").login = VncLoginKind::None;
        let texts = rendered_password_texts(&mut dev);
        assert!(
            texts
                .iter()
                .any(|t| t.contains("Choose a login above to use a password")),
            "the greyed-out field must say why: {texts:?}"
        );

        dev.vnc.as_mut().expect("vnc").login = VncLoginKind::Password;
        let texts = rendered_password_texts(&mut dev);
        assert!(
            !texts
                .iter()
                .any(|t| t.contains("Choose a login above to use a password")),
            "the line is only for the login-less source: {texts:?}"
        );
    }

    #[test]
    fn login_labels_cover_every_kind() {
        assert_eq!(login_label(VncLoginKind::None), "No password");
        assert_eq!(login_label(VncLoginKind::Password), "Password");
        assert_eq!(login_label(VncLoginKind::Apple), "Apple Screen Sharing");
        assert_eq!(store_label(SecretStoreKind::Keyring), "Keyring (default)");
        assert_eq!(store_label(SecretStoreKind::File), "Private file");
    }
}