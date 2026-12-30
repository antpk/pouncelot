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

use crate::incus_picker::{vm_label, IncusPicker, PickerRow};
use egui::{Color32, CornerRadius, FontId, Order, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2};
use pouncelot_config::{AppConfig, FieldError, SourceKind};
use winit::keyboard::KeyCode;

use crate::input::{ModifiersState, ParsedKey};
use crate::live_apply::ApplyReport;
use crate::overlay::{ui_scale, OVERLAY_TEXT, OVERLAY_TEXT_DIM};
use crate::settings_sections::{self, SectionsState};
use crate::sources_list::{self, RemovedSource};

/// Panel fill: black at ~235/255 opacity.
const PANEL_FILL: Color32 = Color32::from_black_alpha(235);
/// Selection / accent colour, shared with the F2/F3 list rows.
const ACCENT: Color32 = Color32::from_rgb(0, 210, 220);
/// Panel corner radius and row height at ui scale 1.
const PANEL_CORNER_RADIUS: f32 = 12.0;
const ROW_HEIGHT: f32 = 48.0;
const NAV_WIDTH: f32 = 260.0;
const PANEL_WIDTH: f32 = 1400.0;
const PANEL_HEIGHT: f32 = 760.0;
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
            Section::Kvm => "Control",
            Section::Audio => "Audio",
            Section::Advanced => "Advanced",
        }
    }
}

/// What the panel asks its owner to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelAction {
    None,
    /// The user asked to save the working copy: the caller runs the save on a
    /// worker thread and reports back through [`SettingsPanel::on_save_result`]
    /// (or [`SettingsPanel::on_save_conflict`]).
    SaveRequested,
    /// Save again, overwriting the file although it changed on disk.
    SaveOverwriteRequested,
    /// "Restart now": the caller shuts down cleanly and re-launches.
    RestartRequested,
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

/// Which source editor the Sources section renders for a device — decided
/// by an exhaustive match on [`SourceKind`] so a new source kind cannot
/// silently fall into the wrong editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SourceEditorKind {
    /// Local capture card.
    Card,
    /// GameStream network feed.
    Remote,
    /// VNC network feed (story 9.2, task 4).
    Vnc,
    /// SPICE network feed (story 10, task 3b).
    Spice,
    /// A Windows machine over RDP.
    Rdp,
}

/// Whether the editor for this kind renders the shared password section
/// (VNC, SPICE and RDP do). Exhaustive on the kind, so a new source kind cannot
/// be forgotten — review C tracks the passwords these kinds save.
fn has_password_section(kind: SourceEditorKind) -> bool {
    match kind {
        SourceEditorKind::Card => false,
        SourceEditorKind::Remote => false,
        SourceEditorKind::Vnc => true,
        SourceEditorKind::Spice => true,
        SourceEditorKind::Rdp => true,
    }
}

/// Settings panel state.
#[derive(Debug, Default)]
pub struct SettingsPanel {
    open: bool,
    /// Raise the backdrop and panel above the other Foreground layers on
    /// the first frame after opening. They live in Foreground (not Tooltip)
    /// so combo-box popups, which egui puts in Foreground, open above them.
    raise_pending: bool,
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
    /// `validate_all` of the working copy, recomputed after each edit.
    errors: Vec<FieldError>,
    /// A save is running on the worker thread.
    saving: bool,
    /// The file changed on disk since the panel last saw it: the
    /// "Overwrite / Cancel" prompt is showing.
    conflict: bool,
    /// A valid config from another window arrived while the panel had
    /// unsaved edits (ticket 12): the "Reload / Keep editing" prompt is
    /// showing and the edits stay until answered.
    external: Option<AppConfig>,
    /// What the last successful save left pending: the footer lists
    /// `restart` and offers "Restart now" only while it is non-empty.
    report: ApplyReport,
    /// Global sections' UI state (armed hotkey capture field).
    sections: SectionsState,
    /// State of the Sources section.
    sources: SourcesUi,
    /// Off-thread device-picker cache for the source card editor.
    picker: crate::source_editor::PickerCache,
    /// Off-thread capture-card mode cache for the source card editor.
    modes: crate::card_modes::ModeCache,
    /// By-id of the capture card the app is streaming right now (only the
    /// active feed streams); never queried for modes.
    streaming_by_id: Option<String>,
    /// Where the config lives, shown read-only in the Advanced section.
    config_path: Option<std::path::PathBuf>,
    /// The program version, shown read-only in the Advanced section. Empty
    /// hides the row. The panel outlives the page, so closing and reopening
    /// the panel keeps it.
    version: String,
    /// Explicit "Custom" resolution/FPS state of the card editor, reset
    /// when the selected source changes.
    editor_ui: crate::source_editor::EditorUi,
    /// Remote PC editor state: pairing worker, status check, app list.
    remote: crate::remote_editor::RemoteEditor,
    /// Password section state (story 9.2, task 4): the field buffer,
    /// the save/remove worker channel and the session status.
    password: crate::password_editor::PasswordEditor,
    /// CA file check for the SPICE editor (story 10, task 3c): the verdict
    /// shown under the CA field. The file itself is checked on a worker
    /// thread, never on the event loop (INV-1).
    ca: crate::ca_check::CaChecker,
    /// The certificate question of the RDP editor, asked on a thread of its
    /// own (INV-1).
    certificate: crate::certificate_check::CertificateCheck,
    /// The VM list of the add chooser's Incus tab.
    incus: IncusPicker,
    /// Fire-and-forget password removals for removed sources
    /// (E09-REQ-05). Lives outside [`crate::password_editor::PasswordEditor`] so a
    /// removal survives the editor reset that a source-list edit triggers.
    secret_jobs: crate::password_editor::PasswordJobs,
    /// Ids assigned during this edit session that received a password
    /// (story 9.2 review C). A VNC source gets its store id when its
    /// first password is saved; if the edit is then discarded or closed
    /// without saving, the source — and its id — disappears from the
    /// config and the stored password would be orphaned. Those ids are
    /// tracked here and removed through the same worker on discard /
    /// close-without-save. An existing source's password overwrite is a
    /// normal overwrite: its id is in the baseline config, so it is
    /// never tracked.
    session_password_ids: Vec<String>,
    /// Story 9.2 review P: ids of VNC sources whose password save just
    /// succeeded, queued by [`SettingsPanel::render`] (which polls the
    /// editor's worker results) for the owner to relay to the capture
    /// thread — a feed parked on a missing password must retry its source
    /// once the password exists. The owner drains it with
    /// [`SettingsPanel::take_password_saved`].
    password_saved_ids: Vec<String>,
    /// Ids whose passwords were removed for good (edit discarded, source
    /// removed). A save still at the keyring prompt then may finish later;
    /// its password is removed again.
    dropped_password_ids: Vec<String>,
    /// Cached shared-serial-port KVM warnings, `(device index, message)`.
    /// Recomputed on every edit, never per frame.
    kvm_warnings: Vec<(usize, String)>,
    /// K3: raised whenever the source list or the selection changes, so a
    /// clipboard paste in flight is dropped instead of landing in another
    /// source under the same row number. Part of the clipboard token.
    sources_generation: u64,
}

/// UI state of the Sources section (the model lives in `sources_list`).
#[derive(Debug, Default)]
struct SourcesUi {
    /// Selected row (index into `devices`).
    selected: usize,
    /// Last removed source, restorable until Save or Discard.
    removed: Option<RemovedSource>,
    /// The "Remove X?" prompt is showing.
    confirm_remove: bool,
    /// Name field buffer and the source index it belongs to.
    name_text: String,
    name_for: Option<usize>,
    name_error: Option<String>,
    /// Which sources the runtime feed table reports as present, by name.
    presence: Vec<(String, bool)>,
    /// The add chooser is open: the detail pane shows it instead of the
    /// source editor.
    adding: Option<AddChooser>,
}

/// The section that owns the validation error at `path` (a `validate_all`
/// path such as `devices[2].kvm`).
pub fn section_for_path(path: &str) -> Section {
    if path.starts_with("devices") {
        if path.contains("].kvm") {
            Section::Kvm
        } else {
            Section::Sources
        }
    } else if path.starts_with("audio") {
        Section::Audio
    } else if path.starts_with("window") {
        Section::Display
    } else if path.starts_with("input") {
        Section::InputHotkeys
    } else {
        Section::Advanced
    }
}

/// Index of the device a path like `devices[3].name` refers to.
fn device_index_of_path(path: &str) -> Option<usize> {
    let rest = path.strip_prefix("devices[")?;
    rest.split(']').next()?.parse().ok()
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

    /// Validation problems of the working copy.
    pub fn errors(&self) -> &[FieldError] {
        &self.errors
    }

    /// Whether any validation problem belongs to `section`.
    pub fn section_has_errors(&self, section: Section) -> bool {
        self.errors.iter().any(|e| section_for_path(&e.path) == section)
    }

    pub fn is_saving(&self) -> bool {
        self.saving
    }

    pub fn is_conflict(&self) -> bool {
        self.conflict
    }

    /// Whether something saved still needs a restart to take effect.
    pub fn restart_needed(&self) -> bool {
        !self.report.restart.is_empty()
    }

    /// What the last successful save applied live and what still waits for a
    /// restart.
    pub fn apply_report(&self) -> &ApplyReport {
        &self.report
    }

    /// Selected source row.
    pub fn selected_source(&self) -> usize {
        self.sources.selected
    }

    /// K3: the source-list/selection counter for the clipboard paste token.
    pub fn sources_generation(&self) -> u64 {
        self.sources_generation
    }

    /// Replace the GameStream backend of the Remote PC editor (tests inject
    /// fakes; the default talks to the real host).
    pub fn set_remote_backend(&mut self, backend: std::sync::Arc<dyn crate::remote_editor::RemoteBackend>) {
        self.remote = crate::remote_editor::RemoteEditor::with_backend(backend);
    }

    /// The Remote PC editor state (tests drive pairing through it).
    #[doc(hidden)]
    pub fn remote_mut(&mut self) -> &mut crate::remote_editor::RemoteEditor {
        &mut self.remote
    }

    /// Which sources the runtime reports as present (name, up).
    pub fn set_presence(&mut self, presence: Vec<(String, bool)>) {
        self.sources.presence = presence;
    }

    /// The capture card currently streaming (by-id), if the active feed is one.
    pub fn set_streaming_card(&mut self, by_id: Option<String>) {
        self.streaming_by_id = by_id;
    }

    /// Install the capture-card mode query the source editor uses (the app
    /// injects the real device query; tests inject a fake).
    pub fn set_mode_query(&mut self, q: Option<crate::card_modes::ModeQuery>) {
        self.modes.set_query(q);
    }

    /// Open on `section`, seeding the working copy from `base`. Opening an
    /// already open panel only switches the section.
    pub fn open(&mut self, base: &AppConfig, section: Section) {
        self.section = section;
        if self.open {
            return;
        }
        self.open = true;
        self.raise_pending = true;
        self.original = base.clone();
        self.working = base.clone();
        self.original_fingerprint = fingerprint(base);
        self.sync_text_buffers();
        self.sections.cancel();
        self.dirty = false;
        self.confirming = false;
        self.close_after_save = false;
        self.status = None;
        self.errors = self.working.validate_all();
        self.kvm_warnings = crate::source_editor::shared_port_warnings(&self.working.devices);
        self.saving = false;
        self.conflict = false;
        self.external = None;
        self.sources.selected = 0;
        self.sources.removed = None;
        self.sources.confirm_remove = false;
        self.sources.name_for = None;
        self.sources.name_error = None;
        self.sources.adding = None;
        // Stale custom-mode state from a previous panel session must not
        // leak into the new one.
        self.editor_ui = Default::default();
        // Story 9.2 review C: a previous session's password bookkeeping
        // must not leak into the new one either (close()/discard already
        // flush or clear it; this keeps a stale session from acting).
        self.secret_jobs.clear();
        self.session_password_ids.clear();
        self.remote.reset();
        self.password.reset();
        self.ca.reset();
        self.certificate.reset();
        // Kick off off-thread device discovery for the card editor.
        let by_ids: Vec<String> = self
            .working
            .devices
            .iter()
            .map(|d| d.by_id.clone())
            .filter(|id| !id.is_empty())
            .collect();
        self.picker.refresh(by_ids);
        // Mode caches from a previous panel session are stale: cards may
        // have been re-plugged or reconfigured since.
        self.modes.clear();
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
        self.errors = self.working.validate_all();
        self.kvm_warnings = crate::source_editor::shared_port_warnings(&self.working.devices);
        self.status = None;
    }

    /// Tell the panel where the config file lives (Advanced section).
    pub fn set_config_path(&mut self, path: Option<std::path::PathBuf>) {
        self.config_path = path;
    }

    /// Tell the panel which program version to show (Advanced section).
    pub fn set_version(&mut self, version: String) {
        self.version = version;
    }

    /// Esc / close button. Closes at once when clean, else asks.
    pub fn request_close(&mut self) -> PanelAction {
        if !self.open {
            return PanelAction::None;
        }
        if self.saving {
            // A save is in flight: closing or discarding now would race the
            // worker's result. Wait for it.
            return PanelAction::None;
        }
        if self.conflict {
            // The visible prompt is "Overwrite / Cancel": Esc cancels it.
            return self.resolve_conflict(false);
        }
        if self.external.is_some() {
            // The visible prompt is "Reload / Keep editing" (ticket 12):
            // Esc keeps editing.
            self.resolve_external(false);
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
        // Story 9.2 review B/C: closing without a committed save must not
        // act on this session's password bookkeeping — a queued source
        // removal refers to sources still in the config (drop the queue),
        // and passwords saved under session-assigned ids would be
        // orphaned (remove them through the same worker). On every
        // reachable path both are already empty by the time close runs
        // (a successful save flushes/clears them, Discard flushes/clears
        // them); this keeps a stale session from leaking into the next.
        self.secret_jobs.clear();
        self.flush_session_passwords();
        // Abandon in-flight probes/pairing: nothing may act while closed.
        self.remote.reset();
        self.password.reset();
        self.ca.reset();
        self.certificate.reset();
        self.close_add_chooser();
        self.sections.cancel();
        self.confirming = false;
        self.close_after_save = false;
        self.external = None;
        PanelAction::Closed
    }

    /// Ctrl+S / Save button. Does nothing while clean, saving, or while the
    /// working copy has validation errors.
    pub fn request_save(&mut self) -> PanelAction {
        if !self.open {
            return PanelAction::None;
        }
        self.commit_name();
        if !self.dirty || self.saving || !self.errors.is_empty() {
            return PanelAction::None;
        }
        PanelAction::SaveRequested
    }

    /// The owner started the save worker.
    ///
    /// Review fix: starting a save also clears the "Settings changed in
    /// another window" prompt — saving while the prompt shows means the user
    /// chose to keep their edits. The save-conflict check (Overwrite prompt)
    /// still guards against clobbering a newer external version on disk.
    pub fn set_saving(&mut self) {
        self.saving = true;
        self.conflict = false;
        self.status = None;
        self.external = None;
    }

    /// The file on disk changed since the panel last saw it: ask whether to
    /// overwrite. Nothing was written.
    pub fn on_save_conflict(&mut self) {
        self.saving = false;
        self.conflict = true;
        self.close_after_save = false;
    }

    /// A valid config from another window arrived while the panel was open
    /// with unsaved edits (ticket 12): keep the edits and show the
    /// "Reload / Keep editing" prompt. Does nothing when the panel is closed
    /// (the window reloads a closed panel's config from `full_config`).
    pub fn on_external_change(&mut self, config: &AppConfig) {
        if self.open {
            self.external = Some(config.clone());
        }
    }

    /// Whether the "Reload / Keep editing" prompt is showing.
    pub fn is_external_prompt(&self) -> bool {
        self.external.is_some()
    }

    /// Answer the "Reload / Keep editing" prompt. Reload discards the edits
    /// and adopts the config from the other window; Keep editing keeps them —
    /// a later save then goes through the normal path, and succeeds without
    /// the Overwrite prompt because the window's snapshot already matches
    /// the file on disk.
    pub fn resolve_external(&mut self, reload: bool) {
        match self.external.take() {
            Some(config) if reload => self.reload_working(&config),
            _ => {}
        }
    }

    /// Replace the working copy (and baseline) with `config`, as a fresh
    /// open would seed it: used when another window's save is adopted
    /// (ticket 12), clean panel or "Reload".
    pub fn reload_working(&mut self, config: &AppConfig) {
        self.original = config.clone();
        self.working = config.clone();
        self.original_fingerprint = fingerprint(config);
        self.dirty = false;
        self.sync_text_buffers();
        self.errors = self.working.validate_all();
        self.kvm_warnings = crate::source_editor::shared_port_warnings(&self.working.devices);
        self.status = None;
        self.external = None;
        // Undo-able states from the edited copy must not leak into the new one.
        self.sources.removed = None;
        self.sources.confirm_remove = false;
        self.sources.name_for = None;
        self.sources.name_error = None;
        self.close_add_chooser();
        // Story 9.2 review B: the edited copy is replaced — queued removals
        // referred to sources that are back; drop the queue.
        self.secret_jobs.clear();
        // Story 9.2 review C: the adopted config does not contain the
        // session-assigned sources — the passwords saved under those ids
        // are orphaned; remove them through the same worker.
        self.flush_session_passwords();
        self.sources.selected = self.sources.selected.min(self.working.devices.len().saturating_sub(1));
        self.editor_ui = Default::default();
        self.password.reset();
        self.ca.reset();
        self.certificate.reset();
        // K3: the whole list was replaced — a paste in flight must not land.
        self.sources_generation = self.sources_generation.wrapping_add(1);
        // The source list may have changed: refresh the off-thread caches.
        let by_ids: Vec<String> = self
            .working
            .devices
            .iter()
            .map(|d| d.by_id.clone())
            .filter(|id| !id.is_empty())
            .collect();
        self.picker.refresh(by_ids);
        self.modes.clear();
    }

    /// Answer the "Overwrite / Cancel" prompt.
    pub fn resolve_conflict(&mut self, overwrite: bool) -> PanelAction {
        if !self.conflict {
            return PanelAction::None;
        }
        self.conflict = false;
        if overwrite {
            PanelAction::SaveOverwriteRequested
        } else {
            PanelAction::None
        }
    }

    /// Footer "Discard": throw the edits away, stay open.
    pub fn discard_edits(&mut self) {
        self.working = self.original.clone();
        self.sync_text_buffers();
        self.dirty = false;
        self.status = None;
        self.errors = self.working.validate_all();
        self.kvm_warnings = crate::source_editor::shared_port_warnings(&self.working.devices);
        self.sources.removed = None;
        self.sources.confirm_remove = false;
        self.sources.name_for = None;
        self.sources.name_error = None;
        self.close_add_chooser();
        // Story 9.2 review B: the edits are thrown away — the removed
        // sources are back with their passwords; drop the queued removals.
        self.secret_jobs.clear();
        // Story 9.2 review C: passwords saved under ids assigned during
        // this session are orphaned by the discard (the sources disappear
        // from the config) — remove them through the same worker.
        self.flush_session_passwords();
        self.editor_ui = Default::default();
        self.remote.reset();
        self.password.reset();
        self.ca.reset();
        self.certificate.reset();
        self.sources.selected = self.sources.selected.min(self.working.devices.len().saturating_sub(1));
        // K3: the list reverted to the original — a paste in flight must not
        // land in whatever row number the edit had moved things to.
        self.sources_generation = self.sources_generation.wrapping_add(1);
    }

    /// Story 9.2 review C: remove the passwords saved under ids assigned
    /// during this edit session. Discard / close-without-save makes those
    /// sources disappear from the config, so their passwords would be
    /// orphaned. Removals run through the same worker
    /// ([`crate::password_editor::PasswordJobs`]); a save that never stored
    /// anything makes the removal a no-op (a missing password is not an
    /// error).
    fn flush_session_passwords(&mut self) {
        let ids = std::mem::take(&mut self.session_password_ids);
        for id in ids {
            self.secret_jobs.start_remove(&id);
            self.dropped_password_ids.push(id);
        }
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
    ///
    /// `report` says what the save applied live and what still needs a
    /// restart (ignored on failure; the previous report stays).
    pub fn on_save_result(&mut self, result: Result<(), String>, report: ApplyReport) -> PanelAction {
        self.saving = false;
        self.conflict = false;
        match result {
            Ok(()) => {
                // Story 9.2 review B: the save committed — the removed
                // sources are really gone; start their queued password
                // removals now (a failed save must not delete anything).
                self.dropped_password_ids.extend_from_slice(self.secret_jobs.pending());
                self.secret_jobs.flush();
                // Story 9.2 review C: the session-assigned ids are part of
                // the saved config now — their passwords belong to the
                // sources; stop tracking them.
                self.session_password_ids.clear();
                self.original = self.working.clone();
                self.original_fingerprint = fingerprint(&self.original);
                self.dirty = false;
                self.status = Some(Ok(()));
                self.report = report;
                // The removal can no longer be undone once saved.
                self.sources.removed = None;
                self.sources.confirm_remove = false;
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

    /// Story 9.2 review P: drain the ids of VNC sources whose password
    /// save just succeeded. The owner (the window) relays each id to the
    /// capture thread so a feed parked on a missing password retries its
    /// source. Applies finished saves first; empty in the common case.
    pub fn take_password_saved(&mut self) -> Vec<String> {
        self.poll_passwords();
        std::mem::take(&mut self.password_saved_ids)
    }

    /// Queue saved passwords for the owner, except those whose source was
    /// dropped while the save ran: they are removed again.
    fn relay_saved_passwords(&mut self, ids: Vec<String>) {
        for id in ids {
            if self.dropped_password_ids.contains(&id) {
                self.secret_jobs.start_remove(&id);
            } else {
                self.password_saved_ids.push(id);
            }
        }
    }

    /// Apply finished password saves and removals (INV-1: the workers never
    /// block here). A save that succeeded queues its source id for the owner,
    /// which asks the capture thread to retry. The event loop calls this too:
    /// a save can finish after the panel closed, when nothing is drawn.
    fn poll_passwords(&mut self) {
        self.password.poll();
        let saved = self.password.take_saved_ids();
        self.relay_saved_passwords(saved);
        self.secret_jobs.poll();
    }

    /// Draw the panel (when open) and return what the user clicked.
    pub fn render(&mut self, ctx: &egui::Context) -> PanelAction {
        // Apply any pending device-picker reply off the render path.
        self.picker.poll();
        self.incus.poll(&self.working.devices);
        // Apply any pending card-mode reply off the render path.
        self.modes.poll();
        self.remote.poll();
        self.poll_passwords();
        // Apply pending SPICE CA file check results (task 3c, INV-1).
        self.ca.poll();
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
        let backdrop = egui::Area::new(egui::Id::unique("settings-backdrop"))
            .order(Order::Foreground)
            .fixed_pos(viewport.min)
            .show(ctx, |ui| {
                let (rect, _) = ui.allocate_exact_size(viewport.size(), Sense::click_and_drag());
                ui.painter().rect_filled(rect, 0.0, Color32::from_black_alpha(90));
            });
        // egui raises a pressed Area to the top of its Order: a click on the
        // backdrop would cover the panel (same Order) and lock it under the
        // dim. Put the panel back on top.
        let backdrop_layer = backdrop.response.layer_id;
        if ctx.memory(|m| m.areas().top_layer_id(Order::Foreground)) == Some(backdrop_layer) {
            ctx.move_to_top(egui::LayerId::new(Order::Foreground, egui::Id::unique("settings-panel")));
        }

        if std::mem::take(&mut self.raise_pending) {
            ctx.move_to_top(egui::LayerId::new(Order::Foreground, egui::Id::unique("settings-backdrop")));
            ctx.move_to_top(egui::LayerId::new(Order::Foreground, egui::Id::unique("settings-panel")));
        }
        egui::Area::new(egui::Id::unique("settings-panel"))
            .order(Order::Foreground)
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
                        // A clipped child, not a scope: content wider or
                        // taller than its rect must not grow the frame.
                        {
                            let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(content_rect));
                            ui.set_clip_rect(content_rect.intersect(ui.clip_rect()));
                            ui.spacing_mut().item_spacing = Vec2::new(8.0 * s, 6.0 * s);
                            self.render_content(&mut ui, s);
                        }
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
        // Panel title: the playful name with the plain word right below it,
        // above the section buttons. Not clickable — a label, not a row.
        let (title_rect, _) = ui.allocate_exact_size(Vec2::new(width, 34.0 * s), Sense::hover());
        ui.painter().text(
            Pos2::new(title_rect.left() + 16.0 * s, title_rect.center().y),
            egui::Align2::LEFT_CENTER,
            "Armory",
            FontId::proportional(26.0 * s),
            OVERLAY_TEXT,
        );
        let (sub_rect, _) = ui.allocate_exact_size(Vec2::new(width, 24.0 * s), Sense::hover());
        ui.painter().text(
            Pos2::new(sub_rect.left() + 16.0 * s, sub_rect.center().y),
            egui::Align2::LEFT_CENTER,
            "Settings",
            FontId::proportional(18.0 * s),
            OVERLAY_TEXT_DIM,
        );
        ui.add_space(8.0 * s);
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
            if self.section_has_errors(section) {
                ui.painter().circle_filled(
                    Pos2::new(rect.right() - 20.0 * s, rect.center().y),
                    6.0 * s,
                    ERROR_COLOR,
                );
            }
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
        if self.section == Section::Kvm {
            self.render_section_errors(ui, s);
        }
        if self.section != Section::InputHotkeys {
            self.sections.cancel();
        }
        let errors = &self.errors;
        let edited = match self.section {
            Section::Sources => {
                self.render_sources(ui, s);
                false
            }
            Section::Display => settings_sections::render_display(
                ui,
                s,
                &mut self.working,
                &mut self.screenshot_dir_text,
                errors,
            ),
            Section::InputHotkeys => {
                settings_sections::render_input(ui, s, &mut self.working, &mut self.sections, errors)
            }
            Section::Audio => settings_sections::render_audio(ui, s, &mut self.working, errors),
            Section::Advanced => {
                settings_sections::render_advanced(
                    ui,
                    s,
                    &mut self.working,
                    self.config_path.as_deref(),
                    (!self.version.is_empty()).then_some(self.version.as_str()),
                    errors,
                )
            }
            Section::Kvm => {
                crate::source_editor::render_kvm_overview(
                    ui,
                    s,
                    &self.working.devices,
                    &self.kvm_warnings,
                    cfg!(target_os = "linux"),
                )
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
            if self.conflict {
                ui.label(
                    egui::RichText::new("Config changed on disk")
                        .size(22.0 * s)
                        .color(ERROR_COLOR),
                );
                if ui.add_sized(button_size, egui::Button::new(text("Overwrite"))).clicked() {
                    action = self.resolve_conflict(true);
                }
                if ui.add_sized(button_size, egui::Button::new(text("Cancel"))).clicked() {
                    action = self.resolve_conflict(false);
                }
                return;
            }
            if self.external.is_some() {
                // Another window's save arrived (ticket 12): the edits stay
                // until the user answers.
                ui.label(
                    egui::RichText::new("Settings changed in another window")
                        .size(22.0 * s)
                        .color(ACCENT),
                );
                if ui.add_sized(button_size, egui::Button::new(text("Reload"))).clicked() {
                    self.resolve_external(true);
                }
                if ui.add_sized(button_size, egui::Button::new(text("Keep editing"))).clicked() {
                    self.resolve_external(false);
                }
                return;
            }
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
            let can_save = self.dirty && self.errors.is_empty() && !self.saving;
            let save_label = if self.saving { "Saving..." } else { "Save" };
            let save = ui.add_enabled(
                can_save,
                egui::Button::new(text(save_label)).min_size(button_size),
            );
            if save.clicked() {
                action = self.request_save();
            }
            let discard = ui.add_enabled(
                self.dirty && !self.saving,
                egui::Button::new(text("Discard")).min_size(button_size),
            );
            if discard.clicked() {
                self.discard_edits();
            }
            if ui.add_sized(button_size, egui::Button::new(text("Close"))).clicked() {
                action = self.request_close();
            }
            if !self.errors.is_empty() {
                let n = self.errors.len();
                let label = format!("{n} problem{} - fix before saving", if n == 1 { "" } else { "s" });
                ui.label(egui::RichText::new(label).size(20.0 * s).color(ERROR_COLOR));
            } else {
                let pending = restart_summary(&self.report.restart);
                match &self.status {
                    Some(Ok(())) if self.report.restart.is_empty() => {
                        ui.label(egui::RichText::new("Applied").size(20.0 * s).color(ACCENT));
                    }
                    Some(Ok(())) => {
                        let label = format!("Saved \u{b7} {pending}");
                        self.render_pending_label(ui, &label, button_size.x, s, ACCENT);
                    }
                    Some(Err(message)) => {
                        ui.label(egui::RichText::new(message.as_str()).size(20.0 * s).color(ERROR_COLOR));
                    }
                    None if self.dirty => {
                        ui.label(egui::RichText::new("Unsaved changes").size(20.0 * s).color(OVERLAY_TEXT_DIM));
                    }
                    None if !self.report.restart.is_empty() => {
                        self.render_pending_label(ui, &pending, button_size.x, s, OVERLAY_TEXT_DIM);
                    }
                    None => {}
                }
            }
            if self.restart_needed() {
                let restart = ui.add(
                    egui::Button::new(text("Restart now").color(Color32::BLACK))
                        .fill(ACCENT)
                        .min_size(button_size),
                );
                if restart.clicked() {
                    action = PanelAction::RestartRequested;
                }
            }
        });
        action
    }

    /// One truncated footer line (full text on hover) that leaves room for
    /// the "Restart now" button to its right.
    fn render_pending_label(&self, ui: &mut egui::Ui, text: &str, reserve: f32, s: f32, color: Color32) {
        let max_width = (ui.available_width() - reserve - ui.spacing().item_spacing.x * 2.0).max(120.0 * s);
        ui.scope(|ui| {
            ui.set_max_width(max_width);
            let full = self.report.restart.join(", ");
            ui.add(egui::Label::new(egui::RichText::new(text).size(20.0 * s).color(color)).truncate())
                .on_hover_text(egui::RichText::new(format!("Restart needed for: {full}")).size(18.0 * s));
        });
    }

    /// Inline list of the validation problems that belong to this section.
    fn render_section_errors(&self, ui: &mut egui::Ui, s: f32) {
        for error in self.errors.iter().filter(|e| section_for_path(&e.path) == self.section) {
            ui.label(
                egui::RichText::new(format!("{}: {}", error.path, error.message))
                    .size(18.0 * s)
                    .color(ERROR_COLOR),
            );
        }
    }
}

/// "Restart needed for: a, b" (at most three reasons, then "+N more").
pub fn restart_summary(reasons: &[String]) -> String {
    const SHOWN: usize = 3;
    let mut text = format!("Restart needed for: {}", reasons.iter().take(SHOWN).cloned().collect::<Vec<_>>().join(", "));
    if reasons.len() > SHOWN {
        text.push_str(&format!(" +{} more", reasons.len() - SHOWN));
    }
    text
}

/// What a click or key in the Sources section asks for; applied after the
/// frame's widgets are laid out so the list is not borrowed while it changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SourcesAction {
    Select(usize),
    ToggleEnabled(usize),
    MoveUp,
    MoveDown,
    Duplicate,
    AskRemove,
    ConfirmRemove,
    CancelRemove,
    UndoRemove,
    Add,
}

/// Default GameStream base port the add chooser starts with.
const DEFAULT_REMOTE_PORT: u16 = 47989;

/// Which tab of the add-source chooser is showing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AddChooserTab {
    #[default]
    CaptureCard,
    RemotePc,
    Vnc,
    Spice,
    Rdp,
    Incus,
}

impl AddChooserTab {
    const ALL: [Self; 6] =
        [Self::CaptureCard, Self::RemotePc, Self::Vnc, Self::Spice, Self::Rdp, Self::Incus];

    fn label(self) -> &'static str {
        match self {
            Self::CaptureCard => "Capture card",
            Self::RemotePc => "Remote PC (Sunshine / GameStream)",
            Self::Vnc => "VNC",
            Self::Spice => "SPICE",
            Self::Rdp => "Windows (RDP)",
            Self::Incus => "Incus VM",
        }
    }
}

/// State of the add-source chooser shown in the Sources detail pane: the
/// active tab, the highlighted capture card (by by-id) and the Remote PC
/// buffers.
#[derive(Debug, Clone)]
pub struct AddChooser {
    tab: AddChooserTab,
    /// by-id of the highlighted card, if the user clicked one.
    selected_card: Option<String>,
    /// Host buffer of the Remote PC tab.
    host: String,
    /// Base port of the Remote PC tab.
    port: u16,
    /// Host buffer of the VNC tab.
    vnc_host: String,
    /// Port buffer of the VNC tab (starts at the standard VNC port).
    vnc_port: u16,
    /// Host buffer of the SPICE tab.
    spice_host: String,
    /// Port buffer of the SPICE tab (starts at the standard SPICE port).
    spice_port: u16,
    /// Host buffer of the Windows tab.
    rdp_host: String,
    /// Port buffer of the Windows tab.
    rdp_port: u16,
    /// Highlighted VM of the Incus tab: remote, project, instance.
    selected_vm: Option<(String, String, String)>,
}

impl Default for AddChooser {
    fn default() -> Self {
        Self {
            tab: AddChooserTab::default(),
            selected_card: None,
            host: String::new(),
            port: DEFAULT_REMOTE_PORT,
            vnc_host: String::new(),
            vnc_port: crate::vnc_editor::DEFAULT_VNC_PORT,
            spice_host: String::new(),
            spice_port: crate::spice_editor::DEFAULT_SPICE_PORT,
            rdp_host: String::new(),
            rdp_port: crate::rdp_editor::DEFAULT_RDP_PORT,
            selected_vm: None,
        }
    }
}

/// What the add chooser asks for; applied after the frame's widgets are
/// laid out, like [`SourcesAction`].
#[derive(Debug, Clone, PartialEq, Eq)]
enum AddChooserAction {
    SelectTab(AddChooserTab),
    /// Highlight the capture card with this by-id.
    SelectCard(String),
    /// Highlight the VM with this remote, project and instance.
    SelectVm(String, String, String),
    Refresh,
    Add,
    Cancel,
}

const PRESENT_COLOR: Color32 = Color32::from_rgb(70, 200, 110);
const ABSENT_COLOR: Color32 = Color32::from_gray(110);
/// Height of one source row at ui scale 1.
const SOURCE_ROW_HEIGHT: f32 = 40.0;

/// The address of a new network source, the same form for every kind.
fn render_add_address(
    ui: &mut egui::Ui,
    s: f32,
    field: &str,
    host: &mut String,
    port: &mut u16,
    lowest_port: u16,
) {
    egui::Grid::new((field, "form")).num_columns(2).spacing([12.0 * s, 8.0 * s]).show(ui, |ui| {
        ui.label(egui::RichText::new("Host").size(20.0 * s));
        ui.add(
            crate::egui_look::text_field(
                egui::TextEdit::singleline(host)
                    .id(egui::Id::unique(field))
                    .hint_text("hostname or IP address")
                    .desired_width(380.0 * s),
            ),
        );
        ui.end_row();
        settings_sections::host_problem_row(ui, s, host, field);
        ui.label(egui::RichText::new("Port").size(20.0 * s));
        ui.add(egui::DragValue::new(port).range(lowest_port..=65535).speed(1.0));
        ui.end_row();
    });
}

/// Draw one row of an add chooser list into its allocated rect.
fn paint_chooser_row(
    ui: &egui::Ui,
    (rect, response): (egui::Rect, &egui::Response),
    label: String,
    (selectable, is_selected, dim): (bool, bool, bool),
    s: f32,
) {
    let radius = 8.0 * s;
    if response.hovered() && selectable {
        ui.painter().rect_filled(rect, radius, Color32::from_white_alpha(14));
    }
    if is_selected {
        ui.painter()
            .rect_stroke(rect, radius, Stroke::new(2.0 * s, ACCENT), StrokeKind::Inside);
    }
    let color = if is_selected {
        Color32::WHITE
    } else if dim {
        OVERLAY_TEXT_DIM
    } else {
        OVERLAY_TEXT
    };
    ui.painter().text(
        Pos2::new(rect.left() + 16.0 * s, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        FontId::proportional(21.0 * s),
        color,
    );
}

// Sources section (epic 8, story "Sources list"). Kept in its own impl block
// so the other sections' rendering stays out of its way.
impl SettingsPanel {
    fn selected_index(&self) -> Option<usize> {
        let len = self.working.devices.len();
        (len > 0).then(|| self.sources.selected.min(len - 1))
    }

    /// Commit the Name field's pending text to the source it was loaded for.
    /// A refused name (empty / duplicate) is reverted and reported.
    pub fn commit_name(&mut self) {
        let Some(index) = self.sources.name_for else {
            return;
        };
        let Some(current) = self.working.devices.get(index).map(|d| d.name.clone()) else {
            return;
        };
        if self.sources.name_text == current {
            return;
        }
        let new_name = self.sources.name_text.clone();
        match sources_list::rename(&mut self.working, index, &new_name) {
            Ok(_) => {
                self.sources.name_error = None;
                self.mark_edited();
            }
            Err(e) => {
                self.sources.name_error = Some(e.to_string());
                self.sources.name_text = current;
            }
        }
    }

    /// Apply one Sources action to the working copy.
    fn apply_sources_action(&mut self, action: SourcesAction) {
        // A pending rename belongs to the row as it is now.
        self.commit_name();
        // These two work with no source selected (an empty list).
        match action {
            SourcesAction::Add => {
                self.open_add_chooser();
                return;
            }
            SourcesAction::UndoRemove => {
                if let Some(removed) = self.sources.removed.take() {
                    // Story 9.2 review B: the source is back — drop its
                    // queued password removal so the password stays.
                    if let Some(id) = removed.device.id.clone() {
                        self.secret_jobs.drop_id(&id);
                    }
                    self.sources.selected = sources_list::undo_remove(&mut self.working.devices, removed);
                    self.after_sources_edit();
                }
                return;
            }
            _ => {}
        }
        let Some(selected) = self.selected_index() else {
            return;
        };
        let devices = &mut self.working.devices;
        let mut edited = true;
        match action {
            SourcesAction::Select(i) => {
                self.sources.selected = i.min(devices.len().saturating_sub(1));
                self.sources.confirm_remove = false;
                // Showing another source closes the add chooser.
                self.sources.adding = None;
                self.incus.close();
                edited = false;
                // K3: the selection moved — a paste in flight belongs to the
                // row it was asked in.
                self.sources_generation = self.sources_generation.wrapping_add(1);
            }
            SourcesAction::ToggleEnabled(i) => {
                edited = sources_list::toggle_enabled(devices, i).is_some();
            }
            SourcesAction::MoveUp => match sources_list::move_up(devices, selected) {
                Some(i) => self.sources.selected = i,
                None => edited = false,
            },
            SourcesAction::MoveDown => match sources_list::move_down(devices, selected) {
                Some(i) => self.sources.selected = i,
                None => edited = false,
            },
            SourcesAction::Duplicate => match sources_list::duplicate(devices, selected) {
                Some(i) => self.sources.selected = i,
                None => edited = false,
            },
            SourcesAction::AskRemove => {
                self.sources.confirm_remove = true;
                edited = false;
            }
            SourcesAction::CancelRemove => {
                self.sources.confirm_remove = false;
                edited = false;
            }
            SourcesAction::ConfirmRemove => {
                self.sources.confirm_remove = false;
                match sources_list::remove(devices, selected) {
                    Some(removed) => {
                        // Removing a source removes its stored password too
                        // (E09-REQ-05) — but only once the save commits it
                        // (story 9.2 review B): the removal is QUEUED here;
                        // Undo puts the source (and its password) back, and
                        // Discard throws the edit away, so starting the sweep
                        // now could delete a password the config still reads.
                        // The job lives in `secret_jobs`, not in the VNC
                        // editor: `after_sources_edit` resets the editor
                        // below, and the removal must survive that. The job
                        // sweeps both stores, so the store choice does not
                        // matter here. Sources without an id never had a
                        // password stored.
                        if let Some(id) = removed.device.id.clone() {
                            self.secret_jobs.queue_remove(&id);
                        }
                        self.sources.selected = sources_list::selection_after_remove(devices.len(), selected);
                        self.sources.removed = Some(removed);
                    }
                    None => edited = false,
                }
            }
            SourcesAction::UndoRemove => match self.sources.removed.take() {
                Some(removed) => {
                    // Story 9.2 review B: the source is back — drop its
                    // queued password removal so the password stays.
                    if let Some(id) = removed.device.id.clone() {
                        self.secret_jobs.drop_id(&id);
                    }
                    self.sources.selected = sources_list::undo_remove(devices, removed)
                }
                None => edited = false,
            },
            SourcesAction::Add => {
                self.open_add_chooser();
                edited = false;
            }
        }
        if edited {
            self.after_sources_edit();
        }
    }

    /// Open the add chooser in the detail pane and kick off a picker refresh
    /// with the current by-ids (the chooser lists discovered cards).
    fn open_add_chooser(&mut self) {
        self.sources.adding = Some(AddChooser::default());
        let by_ids: Vec<String> = self
            .working
            .devices
            .iter()
            .map(|d| d.by_id.clone())
            .filter(|id| !id.is_empty())
            .collect();
        self.picker.refresh(by_ids);
    }

    /// Apply one add-chooser action (tests and the chooser's own widgets).
    fn apply_add_chooser_action(&mut self, action: AddChooserAction) {
        match action {
            AddChooserAction::SelectTab(tab) => {
                if let Some(chooser) = self.sources.adding.as_mut() {
                    chooser.tab = tab;
                    // First selection since the list was closed.
                    if tab == AddChooserTab::Incus
                        && self.incus.rows().is_empty()
                        && self.incus.message().is_none()
                    {
                        self.incus.refresh();
                    }
                }
            }
            AddChooserAction::SelectVm(remote, project, instance) => {
                if let Some(chooser) = self.sources.adding.as_mut() {
                    chooser.selected_vm = Some((remote, project, instance));
                }
            }
            AddChooserAction::SelectCard(by_id) => {
                if let Some(chooser) = self.sources.adding.as_mut() {
                    chooser.selected_card = Some(by_id);
                }
            }
            AddChooserAction::Refresh
                if self.sources.adding.as_ref().is_some_and(|c| c.tab == AddChooserTab::Incus) =>
            {
                self.incus.refresh();
            }
            AddChooserAction::Refresh => {
                let by_ids: Vec<String> = self
                    .working
                    .devices
                    .iter()
                    .map(|d| d.by_id.clone())
                    .filter(|id| !id.is_empty())
                    .collect();
                self.picker.refresh(by_ids);
            }
            AddChooserAction::Add => self.add_from_chooser(),
            AddChooserAction::Cancel => self.close_add_chooser(),
        }
    }

    /// Leave the add chooser and forget the VM list.
    fn close_add_chooser(&mut self) {
        self.sources.adding = None;
        self.incus.close();
    }

    /// The selected VM is still listed and no source shows it.
    fn vm_addable(&self, selected: &(String, String, String)) -> bool {
        self.incus.rows().iter().any(|row| {
            matches!(row, PickerRow::Vm { remote, project, instance, added_as: None, .. }
                if (remote, project, instance) == (&selected.0, &selected.1, &selected.2))
        })
    }

    /// Build the device the chooser describes, append it, select it, close
    /// the chooser and mark the config edited. Does nothing when the choice
    /// is no longer valid (the card left the picker or the host is empty).
    fn add_from_chooser(&mut self) {
        // Clone so a refused choice leaves the chooser open.
        let Some(chooser) = self.sources.adding.clone() else {
            return;
        };
        let existing: Vec<String> = self.working.devices.iter().map(|d| d.name.clone()).collect();
        let device = match chooser.tab {
            AddChooserTab::CaptureCard => {
                let Some(by_id) = chooser.selected_card.as_deref() else {
                    return;
                };
                let Some(card) = self
                    .picker
                    .cards
                    .iter()
                    .find(|c| c.by_id == by_id)
                    .filter(|c| c.connected && c.configured_as.is_none())
                else {
                    return;
                };
                crate::source_editor::new_capture_source(card, &existing)
            }
            AddChooserTab::RemotePc => {
                match crate::source_editor::new_remote_source(&chooser.host, chooser.port, &existing) {
                    Some(device) => device,
                    None => return,
                }
            }
            AddChooserTab::Vnc => {
                match crate::source_editor::new_vnc_source(&chooser.vnc_host, chooser.vnc_port, &existing) {
                    Some(device) => device,
                    None => return,
                }
            }
            AddChooserTab::Spice => {
                match crate::source_editor::new_spice_source(&chooser.spice_host, chooser.spice_port, &existing) {
                    Some(device) => device,
                    None => return,
                }
            }
            AddChooserTab::Rdp => {
                match crate::source_editor::new_rdp_source(&chooser.rdp_host, chooser.rdp_port, &existing) {
                    Some(device) => device,
                    None => return,
                }
            }
            AddChooserTab::Incus => {
                let Some(vm) = chooser.selected_vm.as_ref() else {
                    return;
                };
                // It may have been added since the list arrived.
                self.incus.mark_added(&self.working.devices);
                if !self.vm_addable(vm) {
                    return;
                }
                match crate::source_editor::new_incus_source(&vm.0, &vm.1, &vm.2, &existing) {
                    Some(device) => device,
                    None => return,
                }
            }
        };
        // Only close the chooser once the device was actually built.
        self.close_add_chooser();
        self.working.devices.push(device);
        self.sources.selected = self.working.devices.len() - 1;
        self.after_sources_edit();
    }

    fn after_sources_edit(&mut self) {
        self.sources.name_for = None;
        self.sources.name_error = None;
        // The card editor state belonged to the old source list.
        self.editor_ui = Default::default();
        self.remote.reset();
        self.password.reset();
        self.ca.reset();
        self.certificate.reset();
        self.incus.mark_added(&self.working.devices);
        // K3: the list changed — a paste in flight must not land in another
        // source (removing, moving, duplicating or undoing a row shifts the
        // rows under it).
        self.sources_generation = self.sources_generation.wrapping_add(1);
        self.mark_edited();
    }

    /// Select a source row (tests and the owner).
    pub fn select_source(&mut self, index: usize) {
        self.apply_sources_action(SourcesAction::Select(index));
    }

    fn render_sources(&mut self, ui: &mut egui::Ui, s: f32) {
        let mut actions: Vec<SourcesAction> = Vec::new();
        let total_w = ui.available_width();
        let gap = 16.0 * s;
        let list_w = (total_w * 0.4).floor();
        let detail_w = (total_w - list_w - gap).max(1.0);
        let avail_h = ui.available_height();
        let origin = ui.cursor().min;
        let list_rect = Rect::from_min_size(origin, Vec2::new(list_w, avail_h));
        let detail_rect = Rect::from_min_size(
            Pos2::new(origin.x + list_w + gap, origin.y),
            Vec2::new(detail_w, avail_h),
        );
        let ctx = ui.ctx().clone();

        // Keys: Up/Down select, Alt+Up/Down reorder, Delete asks to remove;
        // not while typing.
        if !ctx.egui_wants_keyboard_input() {
            let (alt_up, alt_down, up, down, delete) = ctx.input_mut(|i| {
                (
                    i.consume_key(egui::Modifiers::ALT, egui::Key::ArrowUp),
                    i.consume_key(egui::Modifiers::ALT, egui::Key::ArrowDown),
                    i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp),
                    i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown),
                    i.consume_key(egui::Modifiers::NONE, egui::Key::Delete),
                )
            });
            let current = self.selected_index().unwrap_or(0);
            if alt_up {
                actions.push(SourcesAction::MoveUp);
            } else if alt_down {
                actions.push(SourcesAction::MoveDown);
            } else if up && current > 0 {
                actions.push(SourcesAction::Select(current - 1));
            } else if down && current + 1 < self.working.devices.len() {
                actions.push(SourcesAction::Select(current + 1));
            } else if delete && !self.working.devices.is_empty() {
                // Asks first; the confirmation row does the removal.
                actions.push(SourcesAction::AskRemove);
            }
        }

        {
            let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(list_rect));
            ui.set_clip_rect(list_rect.intersect(ui.clip_rect()));
            ui.spacing_mut().item_spacing = Vec2::new(8.0 * s, 6.0 * s);
            self.render_sources_list(&mut ui, s, &mut actions);
        }
        {
            let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(detail_rect));
            ui.set_clip_rect(detail_rect.intersect(ui.clip_rect()));
            ui.spacing_mut().item_spacing = Vec2::new(8.0 * s, 6.0 * s);
            self.render_source_detail(&mut ui, s);
        }

        for action in actions {
            self.apply_sources_action(action);
        }
    }

    fn render_sources_list(&mut self, ui: &mut egui::Ui, s: f32, actions: &mut Vec<SourcesAction>) {
        let width = ui.available_width();
        let row_h = SOURCE_ROW_HEIGHT * s;
        let selected = self.selected_index();
        let buttons_h = 2.0 * (40.0 * s + 6.0 * s);
        let list_h = (ui.available_height() - buttons_h).max(row_h);
        egui::ScrollArea::vertical()
            .id_salt("settings-sources-scroll")
            .max_height(list_h)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 4.0 * s;
                let row_w = ui.available_width().min(width);
                for (index, device) in self.working.devices.iter().enumerate() {
                    let (rect, response) =
                        ui.allocate_exact_size(Vec2::new(row_w, row_h), Sense::click());
                    let is_selected = selected == Some(index);
                    let radius = 8.0 * s;
                    if response.hovered() {
                        ui.painter().rect_filled(rect, radius, Color32::from_white_alpha(14));
                    }
                    if is_selected {
                        ui.painter().rect_stroke(rect, radius, Stroke::new(2.0 * s, ACCENT), StrokeKind::Inside);
                    }
                    let dim = |c: Color32| if device.enabled { c } else { c.gamma_multiply(0.45) };
                    let present = device.enabled
                        && self.sources.presence.iter().any(|(n, up)| *up && *n == device.name);
                    let cy = rect.center().y;
                    let number = match sources_list::enabled_number(&self.working.devices, index) {
                        Some(n) => n.to_string(),
                        None => "-".to_string(),
                    };
                    let painter = ui.painter();
                    painter.text(
                        Pos2::new(rect.left() + 22.0 * s, cy),
                        egui::Align2::CENTER_CENTER,
                        number,
                        FontId::proportional(20.0 * s),
                        dim(OVERLAY_TEXT_DIM),
                    );
                    painter.circle_filled(
                        Pos2::new(rect.left() + 50.0 * s, cy),
                        6.0 * s,
                        if present { PRESENT_COLOR } else { dim(ABSENT_COLOR) },
                    );
                    // Right edge: checkbox, then tag, then optional error mark.
                    let check_size = 24.0 * s;
                    let check_rect = Rect::from_center_size(
                        Pos2::new(rect.right() - 22.0 * s, cy),
                        Vec2::splat(check_size),
                    );
                    let tag_right = check_rect.left() - 12.0 * s;
                    let tag = painter.layout_no_wrap(
                        sources_list::tag(device).label().to_string(),
                        FontId::proportional(17.0 * s),
                        dim(OVERLAY_TEXT_DIM),
                    );
                    let tag_left = tag_right - tag.size().x;
                    let has_error = self.errors.iter().any(|e| device_index_of_path(&e.path) == Some(index));
                    if has_error {
                        painter.text(
                            Pos2::new(tag_left - 14.0 * s, cy),
                            egui::Align2::CENTER_CENTER,
                            "!",
                            FontId::proportional(22.0 * s),
                            ERROR_COLOR,
                        );
                    }
                    painter.galley(Pos2::new(tag_left, cy - tag.size().y / 2.0), tag, OVERLAY_TEXT_DIM);
                    // The name gets all the room up to the tag or the mark.
                    let name_left = rect.left() + 68.0 * s;
                    let name_right = tag_left - if has_error { 28.0 } else { 12.0 } * s;
                    let name = crate::overlay::layout_truncated(
                        ui.ctx(),
                        &device.name,
                        FontId::proportional(22.0 * s),
                        dim(if is_selected { Color32::WHITE } else { OVERLAY_TEXT }),
                        name_right - name_left,
                    );
                    let cut_off = name.elided;
                    painter.galley(Pos2::new(name_left, cy - name.size().y / 2.0), name, OVERLAY_TEXT);
                    // Enabled checkbox.
                    painter.rect_stroke(
                        check_rect,
                        4.0 * s,
                        Stroke::new(1.5 * s, dim(OVERLAY_TEXT)),
                        StrokeKind::Inside,
                    );
                    if device.enabled {
                        let c = check_rect.center();
                        let k = check_size / 4.0;
                        let stroke = Stroke::new(2.5 * s, ACCENT);
                        painter.line_segment([Pos2::new(c.x - k, c.y), Pos2::new(c.x - k * 0.3, c.y + k * 0.8)], stroke);
                        painter.line_segment([Pos2::new(c.x - k * 0.3, c.y + k * 0.8), Pos2::new(c.x + k, c.y - k * 0.8)], stroke);
                    }
                    let check_hit = ui.interact(
                        check_rect.expand(6.0 * s),
                        egui::Id::unique(("settings-source-enabled", index)),
                        Sense::click(),
                    );
                    let response = if cut_off { response.on_hover_text(&device.name) } else { response };
                    if check_hit.clicked() {
                        actions.push(SourcesAction::ToggleEnabled(index));
                    } else if response.clicked() {
                        actions.push(SourcesAction::Select(index));
                    }
                }
                // "+ Add source": placeholder row for the card settings story.
                let (rect, response) = ui.allocate_exact_size(Vec2::new(row_w, row_h), Sense::click());
                if response.hovered() {
                    ui.painter().rect_filled(rect, 8.0 * s, Color32::from_white_alpha(14));
                }
                ui.painter().text(
                    Pos2::new(rect.left() + 16.0 * s, rect.center().y),
                    egui::Align2::LEFT_CENTER,
                    "+ Add source",
                    FontId::proportional(22.0 * s),
                    ACCENT,
                );
                if response.clicked() {
                    actions.push(SourcesAction::Add);
                }
            });

        // Action buttons under the list.
        let has_selection = selected.is_some();
        let can_up = selected.is_some_and(|i| i > 0);
        let can_down = selected.is_some_and(|i| i + 1 < self.working.devices.len());
        let btn = |label: &str| egui::Button::new(egui::RichText::new(label.to_string()).size(19.0 * s));
        let size = Vec2::new(112.0 * s, 40.0 * s);
        if self.sources.confirm_remove {
            let name = selected
                .and_then(|i| self.working.devices.get(i))
                .map(|d| d.name.as_str())
                .unwrap_or("");
            ui.horizontal_wrapped(|ui| {
                ui.label(egui::RichText::new(format!("Remove '{name}'?")).size(20.0 * s).color(ACCENT));
                if ui.add(btn("Remove").min_size(size)).clicked() {
                    actions.push(SourcesAction::ConfirmRemove);
                }
                if ui.add(btn("Cancel").min_size(size)).clicked() {
                    actions.push(SourcesAction::CancelRemove);
                }
            });
            return;
        }
        ui.horizontal(|ui| {
            if ui.add_enabled(can_up, btn("Move up").min_size(size)).clicked() {
                actions.push(SourcesAction::MoveUp);
            }
            if ui.add_enabled(can_down, btn("Move down").min_size(Vec2::new(126.0 * s, 40.0 * s))).clicked() {
                actions.push(SourcesAction::MoveDown);
            }
            if ui.add_enabled(has_selection, btn("Duplicate").min_size(size)).clicked() {
                actions.push(SourcesAction::Duplicate);
            }
        });
        ui.horizontal(|ui| {
            if ui.add_enabled(has_selection, btn("Remove").min_size(size)).clicked() {
                actions.push(SourcesAction::AskRemove);
            }
            if ui
                .add_enabled(self.sources.removed.is_some(), btn("Undo remove").min_size(Vec2::new(150.0 * s, 40.0 * s)))
                .clicked()
            {
                actions.push(SourcesAction::UndoRemove);
            }
        });
    }

    fn render_source_detail(&mut self, ui: &mut egui::Ui, s: f32) {
        // The add chooser replaces the detail pane while it is open.
        if self.sources.adding.is_some() {
            self.render_add_chooser(ui, s);
            return;
        }
        let Some(index) = self.selected_index() else {
            ui.label(
                egui::RichText::new("No sources yet.")
                    .size(20.0 * s)
                    .color(OVERLAY_TEXT_DIM),
            );
            return;
        };
        // Reload the Name buffer when the selection changed under it.
        if self.sources.name_for != Some(index) {
            self.sources.name_text = self.working.devices[index].name.clone();
            self.sources.name_for = Some(index);
            self.sources.name_error = None;
        }
        ui.label(egui::RichText::new("Name").size(20.0 * s).color(OVERLAY_TEXT));
        let id = egui::Id::unique("settings-source-name");
        let response = ui.add(
            crate::egui_look::text_field(
                egui::TextEdit::singleline(&mut self.sources.name_text)
                    .id(id)
                    .font(FontId::proportional(22.0 * s))
                    .desired_width(f32::INFINITY),
            ),
        );
        if response.changed() {
            self.sources.name_error = None;
        }
        let enter = response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        if response.lost_focus() || enter {
            self.commit_name();
        }
        // Live feedback on the pending text.
        let pending = self.sources.name_text.as_str();
        let live_error = if pending.trim().is_empty() {
            Some("name must not be empty".to_string())
        } else if self
            .working
            .devices
            .iter()
            .enumerate()
            .any(|(i, d)| i != index && d.name == pending)
        {
            Some("another source already has this name".to_string())
        } else {
            self.sources.name_error.clone()
        };
        if let Some(message) = live_error {
            ui.label(egui::RichText::new(message).size(17.0 * s).color(ERROR_COLOR));
        }
        // Validation problems of this source (by_id, kvm, gamestream ...).
        for error in self
            .errors
            .iter()
            .filter(|e| device_index_of_path(&e.path) == Some(index))
        {
            ui.label(egui::RichText::new(error.message.as_str()).size(17.0 * s).color(ERROR_COLOR));
        }
        ui.add_space(12.0 * s);
        // Card editor + KVM block in one scroll area sized to the space
        // left above the footer, so nothing overflows into it. The shared
        // port warning comes from the edit-time cache, not per frame.
        self.editor_ui.sync_for(index);
        let warning = self
            .kvm_warnings
            .iter()
            .find(|(i, _)| *i == index)
            .map(|(_, message)| message.clone());
        // Which editor this source gets: the card editor, the GameStream
        // remote editor, the VNC editor (story 9.2, task 4), or the SPICE
        // editor (story 10, task 3b). Exhaustive on SourceKind so a new
        // source kind cannot silently fall into the wrong editor.
        let editor_kind = match self.working.devices[index].kind() {
            SourceKind::Capture => SourceEditorKind::Card,
            SourceKind::GameStream(_) => SourceEditorKind::Remote,
            SourceKind::Vnc(_) => SourceEditorKind::Vnc,
            SourceKind::Spice(_) => SourceEditorKind::Spice,
            SourceKind::Rdp(_) => SourceEditorKind::Rdp,
        };
        let avail_height = ui.available_height();
        let mut changed = false;
        let Self {
            working,
            editor_ui,
            picker,
            modes,
            streaming_by_id,
            remote,
            password,
            ca,
            certificate,
            ..
        } = self;
        let dev = &mut working.devices[index];
        // The card that is streaming right now must not be opened for modes.
        let in_use = streaming_by_id.as_deref() == Some(dev.by_id.as_str());
        let mode_state = modes.get(&dev.by_id, in_use);
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .max_height(avail_height)
            .show(ui, |ui| {
                match editor_kind {
                    SourceEditorKind::Card => {
                        changed |= crate::source_editor::render_capture_editor(
                            ui, s, dev, picker, mode_state, editor_ui,
                        );
                    }
                    SourceEditorKind::Remote => {
                        changed |=
                            crate::remote_editor::render_remote_editor(ui, s, index, dev, remote);
                    }
                    SourceEditorKind::Vnc => {
                        changed |= crate::vnc_editor::render_vnc_editor(
                            ui,
                            s,
                            index,
                            dev,
                            &mut working.secrets.store,
                            password,
                        );
                    }
                    SourceEditorKind::Spice => {
                        changed |= crate::spice_editor::render_spice_editor(
                            ui,
                            s,
                            index,
                            dev,
                            &mut working.secrets.store,
                            password,
                            ca,
                        );
                    }
                    SourceEditorKind::Rdp => {
                        changed |= crate::rdp_editor::render_rdp_editor(
                            ui,
                            s,
                            index,
                            dev,
                            &mut working.secrets.store,
                            password,
                            certificate,
                        );
                    }
                }
                changed |= crate::source_editor::render_kvm_block(
                    ui,
                    s,
                    dev,
                    picker,
                    warning.as_deref(),
                    cfg!(target_os = "linux"),
                );
            });
        // Story 9.2 review C: a password save that started under an id the
        // baseline config does not have — the id was assigned during this
        // edit session (the VNC and SPICE editors assign it on the first
        // save). If
        // the edits are discarded or closed without saving, the source (and
        // its id) disappears from the config and the stored password would
        // be orphaned; discard / close removes it through the same worker.
        // A save that never stored anything makes that removal a no-op. An
        // existing source's id is in the baseline — its overwrite is a
        // normal overwrite and is not tracked.
        if has_password_section(editor_kind)
            && self.password.bound() == Some(index)
            && matches!(self.password.state(), crate::password_editor::PasswordState::Saving)
        {
            if let Some(id) = self.working.devices.get(index).and_then(|d| d.id.as_deref()) {
                let in_baseline = self
                    .original
                    .devices
                    .iter()
                    .any(|d| d.id.as_deref() == Some(id));
                if !in_baseline && !self.session_password_ids.iter().any(|x| x == id) {
                    self.session_password_ids.push(id.to_string());
                }
            }
        }
        if changed {
            self.mark_edited();
        }
    }

    /// Render the add-source chooser: a list of source types, then the cards
    /// or VMs to pick from or an address to fill in, plus Add and Cancel.
    /// Actions are applied after the widgets are laid out.
    fn render_add_chooser(&mut self, ui: &mut egui::Ui, s: f32) {
        let mut action: Option<AddChooserAction> = None;
        settings_sections::apply_form_style(ui, s);

        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Type").size(20.0 * s));
            let shown = self.sources.adding.as_ref().map(|chooser| chooser.tab).unwrap_or_default();
            settings_sections::combo_box("settings-add-type", s)
                .width(380.0 * s)
                .selected_text(shown.label())
                .show_ui(ui, |ui| {
                    for tab in AddChooserTab::ALL {
                        if ui.selectable_label(tab == shown, tab.label()).clicked() && tab != shown {
                            action = Some(AddChooserAction::SelectTab(tab));
                        }
                    }
                });
        });
        ui.add_space(4.0 * s);

        let on_card_tab = self
            .sources
            .adding
            .as_ref()
            .is_some_and(|chooser| chooser.tab == AddChooserTab::CaptureCard);
        if on_card_tab {
            if self.picker.loading {
                ui.label(
                    egui::RichText::new("Scanning…")
                        .size(18.0 * s)
                        .color(OVERLAY_TEXT_DIM),
                );
            }
            let selected_card = self
                .sources
                .adding
                .as_ref()
                .and_then(|chooser| chooser.selected_card.clone());
            let row_h = SOURCE_ROW_HEIGHT * s;
            let mut card_click: Option<String> = None;
            egui::ScrollArea::vertical()
                .id_salt("settings-add-cards")
                .max_height(300.0 * s)
                .show(ui, |ui| {
                    let row_w = ui.available_width();
                    // Iterate the cache by reference — no per-frame clone.
                    for card in &self.picker.cards {
                        let (rect, response) =
                            ui.allocate_exact_size(Vec2::new(row_w, row_h), Sense::click());
                        let selectable = card.connected && card.configured_as.is_none();
                        let is_selected =
                            selectable && selected_card.as_deref() == Some(card.by_id.as_str());
                        let tail = card.by_id.rsplit('/').next().unwrap_or(card.by_id.as_str());
                        let mut label = format!("{} — {}", card.display_name, tail);
                        let dim = match card.configured_as {
                            Some(index) => {
                                label.push_str(&format!(" · Already source {}", index + 1));
                                true
                            }
                            None if !card.connected => {
                                label.push_str(" · not connected");
                                true
                            }
                            None => false,
                        };
                        paint_chooser_row(ui, (rect, &response), label, (selectable, is_selected, dim), s);
                        if selectable && response.clicked() {
                            card_click = Some(card.by_id.clone());
                        }
                    }
                });
            if let Some(by_id) = card_click {
                action = Some(AddChooserAction::SelectCard(by_id));
            }
            if ui
                .button(egui::RichText::new("Refresh").size(18.0 * s))
                .clicked()
            {
                action = Some(AddChooserAction::Refresh);
            }
        }

        if let Some(chooser) = self.sources.adding.as_mut() {
            // The lowest port: a GameStream host uses ports below its own.
            let form = match chooser.tab {
                AddChooserTab::RemotePc => {
                    Some(("settings-add-remote-host", &mut chooser.host, &mut chooser.port, 6))
                }
                AddChooserTab::Vnc => {
                    Some(("settings-add-vnc-host", &mut chooser.vnc_host, &mut chooser.vnc_port, 1))
                }
                AddChooserTab::Spice => {
                    Some(("settings-add-spice-host", &mut chooser.spice_host, &mut chooser.spice_port, 1))
                }
                AddChooserTab::Rdp => {
                    Some(("settings-add-rdp-host", &mut chooser.rdp_host, &mut chooser.rdp_port, 1))
                }
                AddChooserTab::CaptureCard | AddChooserTab::Incus => None,
            };
            if let Some((field, host, port, lowest_port)) = form {
                render_add_address(ui, s, field, host, port, lowest_port);
            }
        }

        let on_incus_tab = self
            .sources
            .adding
            .as_ref()
            .is_some_and(|chooser| chooser.tab == AddChooserTab::Incus);
        if on_incus_tab {
            if self.incus.is_loading() {
                ui.label(
                    egui::RichText::new("Asking the Incus servers…")
                        .size(18.0 * s)
                        .color(OVERLAY_TEXT_DIM),
                );
                // The reply arrives on a channel; repaint so it shows without input.
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(200));
            }
            if let Some(message) = self.incus.message() {
                ui.label(egui::RichText::new(message).size(18.0 * s).color(OVERLAY_TEXT_DIM));
            }
            let selected_vm = self
                .sources
                .adding
                .as_ref()
                .and_then(|chooser| chooser.selected_vm.as_ref());
            let row_h = SOURCE_ROW_HEIGHT * s;
            let mut vm_click = None;
            egui::ScrollArea::vertical()
                .id_salt("settings-add-vms")
                .max_height(300.0 * s)
                .show_rows(ui, row_h, self.incus.rows().len(), |ui, shown| {
                    let row_w = ui.available_width();
                    for row in &self.incus.rows()[shown] {
                        let (rect, response) =
                            ui.allocate_exact_size(Vec2::new(row_w, row_h), Sense::click());
                        let vm = match row {
                            PickerRow::Vm { remote, project, instance, added_as: None, .. } => {
                                Some((remote, project, instance))
                            }
                            _ => None,
                        };
                        let selectable = vm.is_some();
                        let is_selected = vm.is_some_and(|(r, p, i)| {
                            selected_vm.is_some_and(|sel| (&sel.0, &sel.1, &sel.2) == (r, p, i))
                        });
                        paint_chooser_row(
                            ui,
                            (rect, &response),
                            vm_label(row),
                            (selectable, is_selected, !selectable),
                            s,
                        );
                        if let Some((r, p, i)) = vm.filter(|_| response.clicked()) {
                            vm_click =
                                Some(AddChooserAction::SelectVm(r.clone(), p.clone(), i.clone()));
                        }
                    }
                });
            if vm_click.is_some() {
                action = vm_click;
            }
            if ui
                .button(egui::RichText::new("Refresh").size(18.0 * s))
                .clicked()
            {
                action = Some(AddChooserAction::Refresh);
            }
        }

        // Add / Cancel.
        ui.add_space(8.0 * s);
        let can_add = match self.sources.adding.as_ref() {
            Some(chooser) => match chooser.tab {
                AddChooserTab::CaptureCard => chooser.selected_card.as_deref().is_some_and(|by_id| {
                    self.picker.cards.iter().any(|card| {
                        card.by_id == by_id && card.connected && card.configured_as.is_none()
                    })
                }),
                AddChooserTab::RemotePc => settings_sections::usable_host(&chooser.host),
                AddChooserTab::Vnc => settings_sections::usable_host(&chooser.vnc_host),
                AddChooserTab::Spice => settings_sections::usable_host(&chooser.spice_host),
                AddChooserTab::Rdp => settings_sections::usable_host(&chooser.rdp_host),
                AddChooserTab::Incus => {
                    chooser.selected_vm.as_ref().is_some_and(|vm| self.vm_addable(vm))
                }
            },
            None => false,
        };
        ui.horizontal(|ui| {
            let btn =
                |label: &str| egui::Button::new(egui::RichText::new(label.to_string()).size(19.0 * s));
            let size = Vec2::new(112.0 * s, 40.0 * s);
            if ui.add_enabled(can_add, btn("Add").min_size(size)).clicked() {
                action = Some(AddChooserAction::Add);
            }
            if ui.add(btn("Cancel").min_size(size)).clicked() {
                action = Some(AddChooserAction::Cancel);
            }
        });

        if let Some(action) = action {
            self.apply_add_chooser_action(action);
        }
    }
}

/// Whether this key press opens the settings panel: it matches the
/// configured key and KVM forwarding is off (with KVM on the key belongs to
/// the target, like F2/F3). Exception (plan E4): while the VNC feed waits
/// for a password (`password_wait`), the key opens the panel even with KVM
/// on — the key would otherwise go to an offline sink. Pure so it can be
/// tested without a window.
pub fn settings_key_opens(
    key: Option<ParsedKey>,
    code: Option<KeyCode>,
    mods: ModifiersState,
    kvm_active: bool,
    password_wait: bool,
) -> bool {
    let (Some(key), Some(code)) = (key, code) else {
        return false;
    };
    if key.code != code {
        return false;
    }
    if kvm_active && !password_wait {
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
#[path = "settings_snapshot_tests.rs"]
mod snapshot_tests;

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
    fn sources_generation_raises_on_list_and_selection_changes() {
        // K3: the counter behind the clipboard paste token moves whenever
        // the source list or the selection changes — removing, moving,
        // duplicating or undoing a row must not leave a paste in flight
        // landing in another source under the same row number.
        let mut base = AppConfig::default();
        base.devices.push(
            crate::source_editor::new_remote_source("host-a", 47989, &[]).expect("valid host"),
        );
        base.devices.push(
            crate::source_editor::new_remote_source("host-b", 47989, &["host-a".to_string()])
                .expect("valid host"),
        );
        let mut panel = SettingsPanel::default();
        panel.open(&base, Section::Sources);

        let g = panel.sources_generation();
        // Selecting a row moves the selection: the generation rises.
        panel.select_source(1);
        assert_eq!(panel.selected_source(), 1);
        assert!(panel.sources_generation() > g, "a selection change raises the generation");
        let mut g = panel.sources_generation();

        // Duplicating changes the list.
        panel.apply_sources_action(SourcesAction::Duplicate);
        assert_eq!(panel.working().devices.len(), 3);
        assert!(panel.sources_generation() > g, "duplicating raises the generation");
        g = panel.sources_generation();

        // Removing the first source shifts every row up.
        panel.select_source(0);
        panel.apply_sources_action(SourcesAction::AskRemove);
        panel.apply_sources_action(SourcesAction::ConfirmRemove);
        assert_eq!(panel.working().devices.len(), 2);
        assert!(panel.sources_generation() > g, "removing raises the generation");
        g = panel.sources_generation();

        // Undo brings the list back — and raises the generation again.
        panel.apply_sources_action(SourcesAction::UndoRemove);
        assert_eq!(panel.working().devices.len(), 3);
        assert!(panel.sources_generation() > g, "undo raises the generation");
        g = panel.sources_generation();

        // Moving a row raises it too.
        panel.apply_sources_action(SourcesAction::MoveDown);
        assert!(panel.sources_generation() > g, "moving raises the generation");

        // A reload working (a save landed, or an external config was adopted)
        // replaces the whole list.
        let g = panel.sources_generation();
        panel.reload_working(&base);
        assert!(panel.sources_generation() > g, "reload raises the generation");

        // Discarding edits reverts the list.
        panel.working_mut().input.cursor_dot = false;
        panel.mark_edited();
        let g = panel.sources_generation();
        panel.discard_edits();
        assert!(panel.sources_generation() > g, "discard raises the generation");

        // The add chooser opening alone changes nothing.
        let g = panel.sources_generation();
        panel.apply_sources_action(SourcesAction::Add);
        assert_eq!(panel.sources_generation(), g, "opening the chooser raises nothing");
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
        assert_eq!(panel.on_save_result(Ok(()), ApplyReport::default()), PanelAction::Closed);
        assert!(!panel.is_open());
    }

    // ---- save flow ----

    pub(super) fn config_abc() -> AppConfig {
        let mut cfg = AppConfig::default();
        cfg.devices = vec![
            pouncelot_config::ConfigDevice::with_defaults("A", "/dev/v4l/by-id/a"),
            pouncelot_config::ConfigDevice::with_defaults("B", "/dev/v4l/by-id/b"),
            pouncelot_config::ConfigDevice::with_defaults("C", "/dev/v4l/by-id/c"),
        ];
        cfg
    }

    pub(super) fn opened_abc() -> SettingsPanel {
        let mut panel = SettingsPanel::default();
        panel.open(&config_abc(), Section::Sources);
        panel
    }

    #[test]
    fn errors_block_save_and_map_to_sections() {
        let mut panel = opened_abc();
        panel.working_mut().devices[1].name.clear();
        panel.mark_edited();
        assert!(!panel.errors().is_empty());
        assert!(panel.section_has_errors(Section::Sources));
        assert!(!panel.section_has_errors(Section::Audio));
        assert_eq!(panel.request_save(), PanelAction::None);
        panel.working_mut().devices[1].name = "B".to_string();
        panel.mark_edited();
        assert!(panel.errors().is_empty());
        // Back to the original: clean, so still nothing to save.
        assert_eq!(panel.request_save(), PanelAction::None);
        panel.working_mut().devices[1].enabled = false;
        panel.mark_edited();
        assert_eq!(panel.request_save(), PanelAction::SaveRequested);
    }

    #[test]
    fn section_for_path_maps_prefixes() {
        assert_eq!(section_for_path("devices[0]"), Section::Sources);
        assert_eq!(section_for_path("devices[2].name"), Section::Sources);
        assert_eq!(section_for_path("devices[2].gamestream"), Section::Sources);
        assert_eq!(section_for_path("devices[2].kvm"), Section::Kvm);
        assert_eq!(section_for_path("audio"), Section::Audio);
        assert_eq!(section_for_path("pipeline"), Section::Advanced);
        assert_eq!(device_index_of_path("devices[12].by_id"), Some(12));
        assert_eq!(device_index_of_path("audio"), None);
    }

    #[test]
    fn saving_blocks_a_second_save_and_result_clears_it() {
        let mut panel = opened_abc();
        panel.working_mut().devices[0].enabled = false;
        panel.mark_edited();
        panel.set_saving();
        assert!(panel.is_saving());
        assert_eq!(panel.request_save(), PanelAction::None);
        let report = ApplyReport {
            applied: vec!["hotkeys".to_string()],
            restart: vec!["sources changed".to_string()],
        };
        assert_eq!(panel.on_save_result(Ok(()), report.clone()), PanelAction::None);
        assert!(!panel.is_saving() && !panel.is_dirty());
        assert!(panel.restart_needed());
        assert_eq!(panel.apply_report(), &report);
        assert_eq!(panel.status(), Some(&Ok(())));
    }

    #[test]
    fn save_without_pending_restart_needs_no_restart_prompt() {
        let mut panel = opened_abc();
        panel.working_mut().devices[0].target_fps = Some(30);
        panel.mark_edited();
        panel.set_saving();
        let report = ApplyReport { applied: vec!["hotkeys".to_string()], restart: Vec::new() };
        assert_eq!(panel.on_save_result(Ok(()), report), PanelAction::None);
        assert!(!panel.restart_needed());
        assert_eq!(panel.status(), Some(&Ok(())));
    }

    #[test]
    fn failed_save_keeps_the_pending_restart_from_an_earlier_save() {
        let mut panel = opened_abc();
        panel.working_mut().devices[0].enabled = false;
        panel.mark_edited();
        panel.set_saving();
        let report = ApplyReport { applied: Vec::new(), restart: vec!["pipeline".to_string()] };
        panel.on_save_result(Ok(()), report.clone());
        panel.working_mut().devices[1].enabled = false;
        panel.mark_edited();
        panel.set_saving();
        panel.on_save_result(Err("disk full".to_string()), ApplyReport::default());
        assert_eq!(panel.apply_report(), &report);
        assert!(panel.restart_needed());
    }

    #[test]
    fn restart_summary_lists_three_reasons_then_counts_the_rest() {
        let r = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(restart_summary(&r(&["a"])), "Restart needed for: a");
        assert_eq!(restart_summary(&r(&["a", "b", "c"])), "Restart needed for: a, b, c");
        assert_eq!(restart_summary(&r(&["a", "b", "c", "d", "e"])), "Restart needed for: a, b, c +2 more");
    }

    #[test]
    fn external_change_dirty_panel_keeps_edits_and_prompt() {
        let mut panel = opened_abc();
        panel.working_mut().devices[0].name = "mine".to_string();
        panel.mark_edited();
        let mut other = config_abc();
        other.devices[0].name = "theirs".to_string();

        // Ticket 12: the edits stay and the "Reload / Keep editing" prompt
        // shows.
        panel.on_external_change(&other);
        assert!(panel.is_external_prompt());
        assert_eq!(panel.working().devices[0].name, "mine");
        assert!(panel.is_dirty());

        // "Keep editing" dismisses the prompt and keeps the edits.
        panel.resolve_external(false);
        assert!(!panel.is_external_prompt());
        assert_eq!(panel.working().devices[0].name, "mine");
        assert!(panel.is_dirty());

        // Esc dismisses it too (stays open, keeps editing).
        panel.on_external_change(&other);
        assert_eq!(panel.request_close(), PanelAction::None);
        assert!(!panel.is_external_prompt());
        assert!(panel.is_open() && panel.is_dirty());

        // "Reload" discards the edits and adopts the other window's config.
        panel.on_external_change(&other);
        panel.resolve_external(true);
        assert!(!panel.is_external_prompt());
        assert_eq!(panel.working().devices[0].name, "theirs");
        assert!(!panel.is_dirty());
    }

    /// Review fix: starting a save while the "Settings changed in another
    /// window" prompt shows clears the prompt — pressing save means the user
    /// chose to keep their edits; the save-side conflict check still guards
    /// the file on disk.
    #[test]
    fn starting_a_save_clears_the_external_prompt() {
        let mut panel = opened_abc();
        panel.working_mut().devices[0].name = "mine".to_string();
        panel.mark_edited();
        let mut other = config_abc();
        other.devices[0].name = "theirs".to_string();
        panel.on_external_change(&other);
        assert!(panel.is_external_prompt());

        panel.set_saving();
        assert!(!panel.is_external_prompt(), "saving clears the external prompt");
        // The edits survive the prompt clearing — the save proceeds with them.
        assert_eq!(panel.working().devices[0].name, "mine");
    }

    #[test]
    fn external_change_clean_panel_reloads_and_closed_panel_ignores() {
        let mut panel = opened_abc();
        let mut other = config_abc();
        other.input.settings_key = "F7".to_string();
        // A clean panel adopts the new config outright (window.rs calls this
        // instead of raising the prompt).
        panel.reload_working(&other);
        assert!(!panel.is_dirty());
        assert_eq!(panel.working().input.settings_key, "F7");
        assert_eq!(panel.working().devices.len(), 3);
        // A closed panel never raises the prompt.
        let mut closed = SettingsPanel::default();
        closed.on_external_change(&other);
        assert!(!closed.is_external_prompt());
    }

    #[test]
    fn conflict_prompt_overwrite_or_cancel() {
        let mut panel = opened_abc();
        panel.working_mut().devices[0].enabled = false;
        panel.mark_edited();
        panel.set_saving();
        panel.on_save_conflict();
        assert!(panel.is_conflict() && !panel.is_saving());
        assert_eq!(panel.resolve_conflict(false), PanelAction::None);
        assert!(!panel.is_conflict());
        // Nothing to resolve any more.
        assert_eq!(panel.resolve_conflict(true), PanelAction::None);
        panel.set_saving();
        panel.on_save_conflict();
        assert_eq!(panel.resolve_conflict(true), PanelAction::SaveOverwriteRequested);
        assert!(panel.is_dirty());
    }

    // ---- sources section ----

    #[test]
    fn move_follows_selection_and_marks_dirty() {
        let mut panel = opened_abc();
        panel.select_source(2);
        panel.apply_sources_action(SourcesAction::MoveUp);
        assert_eq!(panel.selected_source(), 1);
        let names: Vec<&str> = panel.working().devices.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, ["A", "C", "B"]);
        assert!(panel.is_dirty());
        // Moving back restores the original order and a clean panel.
        panel.apply_sources_action(SourcesAction::MoveDown);
        assert_eq!(panel.selected_source(), 2);
        assert!(!panel.is_dirty());
        // No-op at the edge.
        panel.apply_sources_action(SourcesAction::MoveDown);
        assert_eq!(panel.selected_source(), 2);
    }

    #[test]
    fn duplicate_selects_the_copy() {
        let mut panel = opened_abc();
        panel.apply_sources_action(SourcesAction::Duplicate);
        assert_eq!(panel.selected_source(), 1);
        assert_eq!(panel.working().devices[1].name, "A (copy)");
        assert!(panel.is_dirty());
    }

    #[test]
    fn remove_needs_confirm_and_undo_restores() {
        let mut panel = opened_abc();
        panel.select_source(1);
        panel.apply_sources_action(SourcesAction::AskRemove);
        assert_eq!(panel.working().devices.len(), 3);
        panel.apply_sources_action(SourcesAction::CancelRemove);
        assert!(!panel.sources.confirm_remove);
        panel.apply_sources_action(SourcesAction::AskRemove);
        panel.apply_sources_action(SourcesAction::ConfirmRemove);
        assert_eq!(panel.working().devices.len(), 2);
        assert!(panel.is_dirty());
        panel.apply_sources_action(SourcesAction::UndoRemove);
        assert_eq!(panel.working().devices[1].name, "B");
        assert_eq!(panel.selected_source(), 1);
        assert!(!panel.is_dirty());
    }

    /// Records the (store, id) pairs a password removal was asked about.
    #[derive(Debug)]
    struct RecordingBackend {
        removes: std::sync::Mutex<Vec<(pouncelot_config::SecretStoreKind, String)>>,
    }

    impl crate::password_editor::PasswordBackend for RecordingBackend {
        fn save(
            &self,
            _kind: pouncelot_config::SecretStoreKind,
            _id: &str,
            _password: &device_manager::Password,
        ) -> Result<(), device_manager::SecretError> {
            Ok(())
        }
        fn remove(
            &self,
            kind: pouncelot_config::SecretStoreKind,
            id: &str,
        ) -> Result<(), device_manager::SecretError> {
            self.removes.lock().expect("removes").push((kind, id.to_string()));
            Ok(())
        }
    }

    /// Coerce the concrete recorder to the trait object at the call site
    /// (`Arc::clone` cannot infer the upcast itself).
    fn jobs_with(backend: std::sync::Arc<RecordingBackend>) -> crate::password_editor::PasswordJobs {
        crate::password_editor::PasswordJobs::with_backend(backend)
    }

    // E09-REQ-05: removing a source removes its stored password. The job
    // lives outside the VNC editor, so the editor reset that the list edit
    // triggers cannot lose it, and it sweeps both stores — the store choice
    // does not matter at removal time.
    #[test]
    fn confirm_remove_deletes_the_stored_password() {
        let fake = std::sync::Arc::new(RecordingBackend {
            removes: std::sync::Mutex::new(Vec::new()),
        });
        let mut panel = opened_abc();
        panel.secret_jobs = jobs_with(std::sync::Arc::clone(&fake));
        // Source 0 carries an id, as a first password save would have left.
        panel.working_mut().devices[0].ensure_id();
        let id = panel.working_mut().devices[0].id.clone().expect("id assigned");
        panel.select_source(0);
        panel.apply_sources_action(SourcesAction::ConfirmRemove);
        assert_eq!(panel.working().devices.len(), 2);
        // Story 9.2 review B: removing the source only QUEUES the removal —
        // the edit is not committed yet, so nothing touches the store.
        assert_eq!(panel.secret_jobs.pending(), &[id.as_str()]);
        assert!(
            fake.removes.lock().expect("removes").is_empty(),
            "an unsaved removal must not delete the password yet"
        );
        // The save commits the edit — now the queued removal starts.
        panel.on_save_result(Ok(()), ApplyReport::default());
        assert!(panel.secret_jobs.pending().is_empty());
        // The removal runs on a worker thread; wait for it to report.
        // Both store sweeps are recorded before the job reports, so wait
        // for both entries — breaking on the first races the second.
        for _ in 0..1000 {
            panel.secret_jobs.poll();
            if fake.removes.lock().expect("removes").len() >= 2 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let removed = fake.removes.lock().expect("removes").clone();
        assert_eq!(
            removed,
            vec![
                (pouncelot_config::SecretStoreKind::Keyring, id.clone()),
                (pouncelot_config::SecretStoreKind::File, id),
            ],
            "the job sweeps both stores under the source's id"
        );
        // The list edit reset the VNC editor (after_sources_edit); the job
        // survived it — that is why it lives outside the editor.
        assert_eq!(panel.password.bound(), None);
    }

    #[test]
    fn undo_drops_the_queued_removal() {
        // Story 9.2 review B: Undo puts the source back, so its password
        // must survive — the queued removal is dropped, and a later save
        // starts nothing for that id.
        let fake = std::sync::Arc::new(RecordingBackend {
            removes: std::sync::Mutex::new(Vec::new()),
        });
        let mut panel = opened_abc();
        panel.secret_jobs = jobs_with(std::sync::Arc::clone(&fake));
        panel.working_mut().devices[0].ensure_id();
        let id = panel.working_mut().devices[0].id.clone().expect("id assigned");
        panel.select_source(0);
        panel.apply_sources_action(SourcesAction::ConfirmRemove);
        assert_eq!(panel.secret_jobs.pending(), &[id.as_str()]);
        panel.apply_sources_action(SourcesAction::UndoRemove);
        assert!(panel.secret_jobs.pending().is_empty(), "Undo drops the queued removal");
        assert_eq!(panel.working().devices.len(), 3);
        panel.on_save_result(Ok(()), ApplyReport::default());
        panel.secret_jobs.poll();
        assert!(fake.removes.lock().expect("removes").is_empty());
    }

    #[test]
    fn discard_drops_the_queued_removal() {
        // Story 9.2 review B: Discard throws the whole edit away — the
        // removed source is back, so the queue is cleared and a later save
        // starts nothing for that id.
        let fake = std::sync::Arc::new(RecordingBackend {
            removes: std::sync::Mutex::new(Vec::new()),
        });
        let mut panel = opened_abc();
        panel.secret_jobs = jobs_with(std::sync::Arc::clone(&fake));
        panel.working_mut().devices[0].ensure_id();
        panel.select_source(0);
        panel.apply_sources_action(SourcesAction::ConfirmRemove);
        assert!(!panel.secret_jobs.pending().is_empty());
        panel.discard_edits();
        assert!(panel.secret_jobs.pending().is_empty(), "Discard clears the queue");
        assert_eq!(panel.working().devices.len(), 3);
        panel.on_save_result(Ok(()), ApplyReport::default());
        panel.secret_jobs.poll();
        assert!(fake.removes.lock().expect("removes").is_empty());
    }

    /// Wait until the removal worker recorded both store sweeps for `id`
    /// (the sweep is one worker doing keyring then file, then reporting).
    fn wait_for_both_removals(panel: &mut SettingsPanel, fake: &RecordingBackend, id: &str) {
        for _ in 0..1000 {
            panel.secret_jobs.poll();
            // The guard must not outlive the check: the worker blocks on
            // this very mutex, and holding it across the sleep starves it
            // (it loses every unlock/relock race) until the loop gives up.
            let done = {
                let removes = fake.removes.lock().expect("removes");
                removes.len() >= 2 && removes.iter().all(|(_, rid)| rid == id)
            };
            if done {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("the removal worker did not finish");
    }

    #[test]
    fn discard_removes_passwords_saved_under_session_ids() {
        // Story 9.2 review C: a password saved under an id assigned during
        // this edit session is orphaned by Discard — the source disappears
        // from the config — so Discard removes it through the same worker.
        let fake = std::sync::Arc::new(RecordingBackend {
            removes: std::sync::Mutex::new(Vec::new()),
        });
        let mut panel = opened_abc();
        panel.secret_jobs = jobs_with(std::sync::Arc::clone(&fake));
        // The render capture (a save started under a baseline-absent id)
        // is exercised through the field it writes.
        let id = "ab".repeat(16);
        panel.session_password_ids.push(id.clone());
        panel.discard_edits();
        assert!(panel.session_password_ids.is_empty(), "the tracking stops at the flush");
        wait_for_both_removals(&mut panel, &fake, &id);
        let removed = fake.removes.lock().expect("removes").clone();
        assert_eq!(
            removed,
            vec![
                (pouncelot_config::SecretStoreKind::Keyring, id.clone()),
                (pouncelot_config::SecretStoreKind::File, id),
            ],
            "the orphaned password is swept from both stores"
        );
    }

    #[test]
    fn discard_removes_password_saved_for_a_new_spice_source() {
        // Story 9.2 review C, for SPICE (task 3b): a password saved under
        // an id assigned during this edit session is orphaned by Discard —
        // the source disappears from the config — so Discard removes it
        // through the same worker as the VNC case.
        let fake = std::sync::Arc::new(RecordingBackend {
            removes: std::sync::Mutex::new(Vec::new()),
        });
        let mut panel = opened_abc();
        panel.secret_jobs = jobs_with(std::sync::Arc::clone(&fake));
        // A SPICE source added through the chooser during this session.
        panel.apply_sources_action(SourcesAction::Add);
        panel.apply_add_chooser_action(AddChooserAction::SelectTab(AddChooserTab::Spice));
        if let Some(chooser) = panel.sources.adding.as_mut() {
            chooser.spice_host = "Farm".to_string();
        }
        panel.apply_add_chooser_action(AddChooserAction::Add);
        let index = panel.working().devices.len() - 1;
        panel.select_source(index);
        // The id a first password save assigns, tracked through the field
        // the render capture writes (as the VNC test does).
        panel.working_mut().devices[index].ensure_id();
        let id = panel.working().devices[index].id.clone().expect("id assigned");
        panel.session_password_ids.push(id.clone());
        panel.discard_edits();
        assert!(panel.session_password_ids.is_empty(), "the tracking stops at the flush");
        wait_for_both_removals(&mut panel, &fake, &id);
        let removed = fake.removes.lock().expect("removes").clone();
        assert_eq!(
            removed,
            vec![
                (pouncelot_config::SecretStoreKind::Keyring, id.clone()),
                (pouncelot_config::SecretStoreKind::File, id),
            ],
            "the orphaned SPICE password is swept from both stores"
        );
    }

    #[test]
    fn a_password_saved_after_the_discard_is_removed_again() {
        let fake = std::sync::Arc::new(RecordingBackend {
            removes: std::sync::Mutex::new(Vec::new()),
        });
        let mut panel = opened_abc();
        panel.secret_jobs = jobs_with(std::sync::Arc::clone(&fake));
        panel.session_password_ids.push("late".to_string());
        panel.discard_edits();
        wait_for_both_removals(&mut panel, &fake, "late");
        fake.removes.lock().expect("removes").clear();
        // The keyring prompt is answered only now.
        panel.relay_saved_passwords(vec!["late".to_string(), "kept".to_string()]);
        wait_for_both_removals(&mut panel, &fake, "late");
        assert_eq!(panel.take_password_saved(), ["kept"], "only the kept source retries");
    }

    /// The keyring prompt can be answered after the panel closed, when
    /// nothing is drawn: the event loop's own call must still see the save.
    #[test]
    fn a_password_saved_after_the_panel_closed_is_relayed_without_a_redraw() {
        let fake = std::sync::Arc::new(RecordingBackend {
            removes: std::sync::Mutex::new(Vec::new()),
        });
        let mut panel = opened_abc();
        panel.password = crate::password_editor::PasswordEditor::with_backend(fake);
        panel.password.type_password("secret");
        panel.password.start_save(pouncelot_config::SecretStoreKind::Keyring, "kept");
        panel.open = false;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut saved = Vec::new();
        while saved.is_empty() && std::time::Instant::now() < deadline {
            saved = panel.take_password_saved();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(saved, ["kept"]);
    }

    #[test]
    fn close_without_save_removes_session_passwords() {
        // Story 9.2 review C: closing without saving orphans the same
        // passwords — close removes them too.
        let fake = std::sync::Arc::new(RecordingBackend {
            removes: std::sync::Mutex::new(Vec::new()),
        });
        let mut panel = opened_abc();
        panel.secret_jobs = jobs_with(std::sync::Arc::clone(&fake));
        let id = "cd".repeat(16);
        panel.session_password_ids.push(id.clone());
        // Clean panel: close goes straight through (no prompt).
        assert_eq!(panel.request_close(), PanelAction::Closed);
        assert!(panel.session_password_ids.is_empty());
        wait_for_both_removals(&mut panel, &fake, &id);
        let removed = fake.removes.lock().expect("removes").clone();
        assert_eq!(removed.len(), 2, "both stores swept under the orphaned id");
        assert!(removed.iter().all(|(_, rid)| rid == &id));
    }

    #[test]
    fn save_success_stops_tracking_session_ids() {
        // Story 9.2 review C: after a successful save the id is part of the
        // config — its password belongs to the source, so tracking stops
        // and a later discard must NOT remove it.
        let fake = std::sync::Arc::new(RecordingBackend {
            removes: std::sync::Mutex::new(Vec::new()),
        });
        let mut panel = opened_abc();
        panel.secret_jobs = jobs_with(std::sync::Arc::clone(&fake));
        let id = "ef".repeat(16);
        panel.session_password_ids.push(id.clone());
        panel.on_save_result(Ok(()), ApplyReport::default());
        assert!(panel.session_password_ids.is_empty(), "a saved id is tracked no more");
        panel.discard_edits();
        panel.secret_jobs.poll();
        assert!(
            fake.removes.lock().expect("removes").is_empty(),
            "a saved source's password survives a later discard"
        );
    }

    #[test]
    fn confirm_remove_without_an_id_starts_no_job() {
        let fake = std::sync::Arc::new(RecordingBackend {
            removes: std::sync::Mutex::new(Vec::new()),
        });
        let mut panel = opened_abc();
        panel.secret_jobs = jobs_with(std::sync::Arc::clone(&fake));
        // No source in config_abc has an id: none ever stored a password.
        panel.select_source(0);
        panel.apply_sources_action(SourcesAction::ConfirmRemove);
        panel.secret_jobs.poll();
        assert!(fake.removes.lock().expect("removes").is_empty());
    }

    #[test]
    fn undo_is_dropped_by_discard_and_by_save() {
        let mut panel = opened_abc();
        panel.apply_sources_action(SourcesAction::ConfirmRemove);
        assert!(panel.sources.removed.is_some());
        panel.discard_edits();
        assert!(panel.sources.removed.is_none());
        assert_eq!(panel.working().devices.len(), 3);

        panel.apply_sources_action(SourcesAction::ConfirmRemove);
        panel.on_save_result(Ok(()), ApplyReport::default());
        assert!(panel.sources.removed.is_none());
        assert_eq!(panel.working().devices.len(), 2);
    }

    #[test]
    fn removing_the_last_row_selects_the_new_last() {
        let mut panel = opened_abc();
        panel.select_source(2);
        panel.apply_sources_action(SourcesAction::ConfirmRemove);
        assert_eq!(panel.selected_source(), 1);
        for _ in 0..2 {
            panel.apply_sources_action(SourcesAction::ConfirmRemove);
        }
        assert!(panel.working().devices.is_empty());
        // Empty list: only Add does anything — it opens the chooser.
        panel.apply_sources_action(SourcesAction::MoveUp);
        panel.apply_sources_action(SourcesAction::Add);
        assert!(panel.sources.adding.is_some());
        assert!(panel.working().devices.is_empty());
    }

    #[test]
    fn toggle_enabled_changes_numbers_and_dirty() {
        let mut panel = opened_abc();
        panel.apply_sources_action(SourcesAction::ToggleEnabled(0));
        assert!(!panel.working().devices[0].enabled);
        assert!(panel.is_dirty());
        assert_eq!(sources_list::enabled_number(&panel.working().devices, 1), Some(1));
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
    fn add_opens_the_chooser_and_cancel_closes_it() {
        let mut panel = opened_abc();
        panel.apply_sources_action(SourcesAction::Add);
        assert!(panel.sources.adding.is_some());
        assert_eq!(panel.working().devices.len(), 3, "the chooser adds nothing yet");
        assert!(!panel.is_dirty());
        // Selecting a row closes the chooser.
        panel.apply_sources_action(SourcesAction::Add);
        panel.apply_sources_action(SourcesAction::Select(1));
        assert!(panel.sources.adding.is_none());
        // Cancel closes it too.
        panel.apply_sources_action(SourcesAction::Add);
        panel.apply_add_chooser_action(AddChooserAction::Cancel);
        assert!(panel.sources.adding.is_none());
        assert_eq!(panel.working().devices.len(), 3);
        // Reopening starts from a fresh chooser.
        panel.apply_sources_action(SourcesAction::Add);
        let chooser = panel.sources.adding.as_ref().expect("chooser open");
        assert_eq!(chooser.tab, AddChooserTab::CaptureCard);
        assert!(chooser.selected_card.is_none());
        assert!(chooser.host.is_empty());
        assert_eq!(chooser.port, DEFAULT_REMOTE_PORT);
    }

    #[test]
    fn chooser_adds_an_enabled_capture_source() {
        let mut panel = opened_abc();
        // Pretend discovery found two cards: one free, one already a source.
        panel.picker.cards = vec![
            candidate("/dev/v4l/by-id/usb-cam-x", "Elgato", None),
            candidate("/dev/v4l/by-id/usb-cam-y", "Taken", Some(0)),
        ];
        panel.apply_sources_action(SourcesAction::Add);
        // Nothing highlighted: Add does nothing.
        panel.apply_add_chooser_action(AddChooserAction::Add);
        assert!(panel.sources.adding.is_some());
        assert_eq!(panel.working().devices.len(), 3);
        // A configured card cannot be added.
        panel.apply_add_chooser_action(AddChooserAction::SelectCard(
            "/dev/v4l/by-id/usb-cam-y".to_string(),
        ));
        panel.apply_add_chooser_action(AddChooserAction::Add);
        assert!(panel.sources.adding.is_some());
        // The free card adds an enabled, valid source and selects it.
        panel.apply_add_chooser_action(AddChooserAction::SelectCard(
            "/dev/v4l/by-id/usb-cam-x".to_string(),
        ));
        panel.apply_add_chooser_action(AddChooserAction::Add);
        assert!(panel.sources.adding.is_none());
        assert_eq!(panel.working().devices.len(), 4);
        let added = &panel.working().devices[3];
        assert_eq!(added.name, "Elgato");
        assert_eq!(added.by_id, "/dev/v4l/by-id/usb-cam-x");
        assert!(!added.kvm.as_ref().is_some_and(|kvm| kvm.enabled), "a card starts as watch-only");
        assert!(added.enabled);
        assert_eq!(panel.selected_source(), 3);
        assert!(panel.is_dirty());
        assert!(panel.errors().is_empty(), "a real card validates");
        assert_eq!(panel.request_save(), PanelAction::SaveRequested);
    }

    #[test]
    fn chooser_adds_a_remote_source_and_refuses_empty_host() {
        let mut panel = opened_abc();
        panel.apply_sources_action(SourcesAction::Add);
        panel.apply_add_chooser_action(AddChooserAction::SelectTab(AddChooserTab::RemotePc));
        // Empty host: Add does nothing, the chooser stays open.
        panel.apply_add_chooser_action(AddChooserAction::Add);
        assert!(panel.sources.adding.is_some());
        assert_eq!(panel.working().devices.len(), 3);
        // Type a host through the chooser state (the TextEdit writes here).
        if let Some(chooser) = panel.sources.adding.as_mut() {
            chooser.host = "Living Room PC".to_string();
            chooser.port = 47990;
        }
        panel.apply_add_chooser_action(AddChooserAction::Add);
        assert!(panel.sources.adding.is_none());
        assert_eq!(panel.working().devices.len(), 4);
        let added = &panel.working().devices[3];
        assert_eq!(added.name, "Living Room PC");
        assert!(added.by_id.is_empty());
        assert!(added.enabled);
        let gs = added.gamestream.as_ref().expect("gamestream block");
        assert_eq!(gs.host, "Living Room PC");
        assert_eq!(gs.port, 47990);
        assert_eq!(panel.selected_source(), 3);
        assert!(panel.is_dirty());
        assert!(panel.errors().is_empty());
    }

    // Story 9.2, task 4: the chooser grows a VNC tab beside Capture card
    // and Remote PC. Same contract as the Remote PC tab: an empty host is
    // refused (it would fail validation and block every other save), the
    // port starts at the standard VNC port, and the added source validates.
    #[test]
    fn chooser_adds_a_vnc_source_and_refuses_empty_host() {
        let mut panel = opened_abc();
        panel.apply_sources_action(SourcesAction::Add);
        panel.apply_add_chooser_action(AddChooserAction::SelectTab(AddChooserTab::Vnc));
        // Empty host: Add does nothing, the chooser stays open.
        panel.apply_add_chooser_action(AddChooserAction::Add);
        assert!(panel.sources.adding.is_some());
        assert_eq!(panel.working().devices.len(), 3);
        // Type a host through the chooser state (the TextEdit writes here).
        if let Some(chooser) = panel.sources.adding.as_mut() {
            chooser.vnc_host = "Mac mini".to_string();
            // The port buffer starts at the standard VNC port.
            assert_eq!(chooser.vnc_port, crate::vnc_editor::DEFAULT_VNC_PORT);
        }
        panel.apply_add_chooser_action(AddChooserAction::Add);
        assert!(panel.sources.adding.is_none());
        assert_eq!(panel.working().devices.len(), 4);
        let added = &panel.working().devices[3];
        assert_eq!(added.name, "Mac mini");
        assert!(added.by_id.is_empty());
        assert!(added.enabled);
        let vnc = added.vnc.as_ref().expect("vnc block");
        assert_eq!(vnc.host, "Mac mini");
        assert_eq!(vnc.port, crate::vnc_editor::DEFAULT_VNC_PORT);
        // A fresh VNC source starts at the login defaults and can be controlled.
        assert_eq!(vnc.login, pouncelot_config::VncLoginKind::default());
        assert!(added.kvm.as_ref().is_some_and(|kvm| kvm.enabled));
        assert_eq!(panel.selected_source(), 3);
        assert!(panel.is_dirty());
        assert!(panel.errors().is_empty(), "a real host validates");
    }

    #[test]
    fn chooser_adds_a_windows_machine_and_refuses_empty_host() {
        let mut panel = opened_abc();
        panel.apply_sources_action(SourcesAction::Add);
        panel.apply_add_chooser_action(AddChooserAction::SelectTab(AddChooserTab::Rdp));
        panel.apply_add_chooser_action(AddChooserAction::Add);
        assert!(panel.sources.adding.is_some());
        if let Some(chooser) = panel.sources.adding.as_mut() {
            chooser.rdp_host = " Office ".to_string();
            assert_eq!(chooser.rdp_port, 3389);
        }
        panel.apply_add_chooser_action(AddChooserAction::Add);
        let added = &panel.working().devices[3];
        let rdp = added.rdp.as_ref().expect("rdp block");
        assert_eq!((added.name.as_str(), rdp.host.as_str(), rdp.port), ("Office", "Office", 3389));
        assert_eq!(rdp.certificate, None, "nothing is trusted unasked");
        assert!(panel.errors().is_empty(), "it does not block saving other changes");
        assert!(has_password_section(SourceEditorKind::Rdp));
    }

    // Story 10, task 3b: the chooser grows a SPICE tab beside Capture
    // card, Remote PC and VNC. Same contract as the VNC tab: an empty host
    // is refused, the port starts at the standard SPICE port, and the
    // added source validates.
    #[test]
    fn chooser_adds_a_spice_source_and_refuses_empty_host() {
        let mut panel = opened_abc();
        panel.apply_sources_action(SourcesAction::Add);
        panel.apply_add_chooser_action(AddChooserAction::SelectTab(AddChooserTab::Spice));
        // Empty host: Add does nothing, the chooser stays open.
        panel.apply_add_chooser_action(AddChooserAction::Add);
        assert!(panel.sources.adding.is_some());
        assert_eq!(panel.working().devices.len(), 3);
        // Type a host through the chooser state (the TextEdit writes here).
        if let Some(chooser) = panel.sources.adding.as_mut() {
            chooser.spice_host = "Farm".to_string();
            // The port buffer starts at the standard SPICE port.
            assert_eq!(chooser.spice_port, crate::spice_editor::DEFAULT_SPICE_PORT);
        }
        panel.apply_add_chooser_action(AddChooserAction::Add);
        assert!(panel.sources.adding.is_none());
        assert_eq!(panel.working().devices.len(), 4);
        let added = &panel.working().devices[3];
        assert_eq!(added.name, "Farm");
        assert!(added.by_id.is_empty());
        assert!(added.enabled);
        let spice = added.spice.as_ref().expect("spice block");
        assert_eq!(spice.host, "Farm");
        assert_eq!(spice.port, Some(crate::spice_editor::DEFAULT_SPICE_PORT));
        assert_eq!(spice.tls_port, None);
        // A fresh SPICE source starts at the login defaults and can be controlled.
        assert_eq!(spice.login, pouncelot_config::SpiceLoginKind::default());
        assert!(added.kvm.as_ref().is_some_and(|kvm| kvm.enabled));
        assert_eq!(panel.selected_source(), 3);
        assert!(panel.is_dirty());
        assert!(panel.errors().is_empty(), "a real host validates");
    }

    /// The Incus tab over one VM, `app` on `lab`, already listed.
    pub(super) fn incus_tab(panel: &mut SettingsPanel) {
        use incus_client::api::{Vm, VmState};
        use incus_client::files::{Access, Remote};
        panel.incus = IncusPicker::with_lister(std::sync::Arc::new(|| {
            let remote = Remote {
                name: "lab".to_string(),
                project: "default".to_string(),
                access: Access::Usable {
                    url: "https://example.invalid:8443".parse().expect("url"),
                },
            };
            let vm = Vm {
                name: "app".to_string(),
                project: "default".to_string(),
                state: VmState::Stopped,
            };
            Ok(vec![(remote, Some(Ok(vec![vm])))])
        }));
        panel.apply_sources_action(SourcesAction::Add);
        panel.apply_add_chooser_action(AddChooserAction::SelectTab(AddChooserTab::Incus));
        let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !panel.incus.poll(&panel.working.devices) {
            assert!(std::time::Instant::now() < end, "no reply");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    pub(super) fn select_app() -> AddChooserAction {
        AddChooserAction::SelectVm("lab".into(), "default".into(), "app".into())
    }

    #[test]
    fn chooser_adds_an_incus_source_from_the_list() {
        let mut panel = opened_abc();
        incus_tab(&mut panel);
        panel.apply_add_chooser_action(AddChooserAction::Add);
        assert!(panel.sources.adding.is_some(), "nothing selected");
        panel.apply_add_chooser_action(select_app());
        panel.apply_add_chooser_action(AddChooserAction::Add);
        assert!(panel.sources.adding.is_none());
        assert!(panel.incus.rows().is_empty(), "the picker is closed");
        let added = &panel.working().devices[3];
        let incus = added.spice.as_ref().and_then(|spice| spice.incus.as_ref()).expect("incus");
        assert_eq!((incus.remote.as_str(), incus.instance.as_str()), ("lab", "app"));
        assert_eq!(panel.selected_source(), 3);
        assert!(panel.is_dirty());
    }

    #[test]
    fn chooser_makes_no_copy_of_an_added_vm() {
        let mut panel = opened_abc();
        incus_tab(&mut panel);
        panel.apply_add_chooser_action(select_app());
        let copy = crate::source_editor::new_incus_source("lab", "default", "app", &[]);
        panel.working.devices.push(copy.expect("source"));
        panel.apply_add_chooser_action(AddChooserAction::Add);
        assert!(panel.sources.adding.is_some());
        assert_eq!(panel.working().devices.len(), 4);
    }

    #[test]
    fn chooser_cancel_closes_the_incus_picker() {
        let mut panel = opened_abc();
        incus_tab(&mut panel);
        panel.apply_add_chooser_action(AddChooserAction::Cancel);
        assert!(panel.sources.adding.is_none());
        assert!(panel.incus.rows().is_empty() && !panel.incus.is_loading());
    }

    #[test]
    fn refresh_on_the_incus_tab_does_not_rescan_cards() {
        let mut panel = opened_abc();
        incus_tab(&mut panel);
        let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while panel.picker.loading {
            assert!(std::time::Instant::now() < end, "no card scan reply");
            panel.picker.poll();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panel.apply_add_chooser_action(AddChooserAction::Refresh);
        assert!(panel.incus.is_loading());
        assert!(!panel.picker.loading);
    }

    // Story 9.2 review C applies to every kind with a password section;
    // the exhaustive table so a new kind cannot be forgotten.
    #[test]
    fn has_password_section_covers_every_editor_kind() {
        assert!(!has_password_section(SourceEditorKind::Card));
        assert!(!has_password_section(SourceEditorKind::Remote));
        assert!(has_password_section(SourceEditorKind::Vnc));
        assert!(has_password_section(SourceEditorKind::Spice));
    }

    #[test]
    fn rename_commits_migrates_audio_and_reverts_bad_names() {
        let mut cfg = config_abc();
        cfg.audio.per_device.insert("B".to_string(), Default::default());
        let mut panel = SettingsPanel::default();
        panel.open(&cfg, Section::Sources);
        panel.select_source(1);
        panel.sources.name_for = Some(1);
        panel.sources.name_text = "Bee".to_string();
        panel.commit_name();
        assert_eq!(panel.working().devices[1].name, "Bee");
        assert!(panel.working().audio.per_device.contains_key("Bee"));
        assert!(!panel.working().audio.per_device.contains_key("B"));
        assert!(panel.is_dirty());

        // Duplicate name: refused, text reverted, error kept.
        panel.sources.name_text = "A".to_string();
        panel.commit_name();
        assert_eq!(panel.working().devices[1].name, "Bee");
        assert_eq!(panel.sources.name_text, "Bee");
        assert!(panel.sources.name_error.is_some());

        // A pending rename is committed before an action and by request_save.
        panel.sources.name_text = "Bee2".to_string();
        panel.apply_sources_action(SourcesAction::MoveDown);
        assert_eq!(panel.working().devices[2].name, "Bee2");
        panel.sources.name_for = Some(2);
        panel.sources.name_text = "Bee3".to_string();
        assert_eq!(panel.request_save(), PanelAction::SaveRequested);
        assert_eq!(panel.working().devices[2].name, "Bee3");
    }

    #[test]
    fn open_resets_sources_state() {
        let mut panel = opened_abc();
        panel.select_source(2);
        panel.apply_sources_action(SourcesAction::ConfirmRemove);
        panel.discard_edits();
        panel.request_close();
        panel.open(&config_abc(), Section::Sources);
        assert_eq!(panel.selected_source(), 0);
        assert!(panel.sources.removed.is_none());
    }

    #[test]
    fn failed_save_keeps_panel_open_and_dirty() {
        let mut panel = opened();
        panel.working_mut().input.cursor_dot = false;
        panel.mark_edited();
        panel.request_close();
        panel.confirm(ConfirmChoice::Save);
        assert_eq!(panel.on_save_result(Err("bad".to_string()), ApplyReport::default()), PanelAction::None);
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
        assert_eq!(panel.on_save_result(Ok(()), ApplyReport::default()), PanelAction::None);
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

    /// The three things that replace the panel's device list, each of which
    /// must drop what an editor still holds for the old one.
    const RESET_TRIGGERS: [(&str, fn(&mut SettingsPanel)); 3] = [
        ("open", |panel| {
            panel.request_close();
            panel.open(&config_abc(), Section::Sources);
        }),
        ("discard", |panel| panel.discard_edits()),
        ("sources", |panel| {
            // Duplicate edits the device list, which must drop the stale state.
            panel.select_source(0);
            panel.apply_sources_action(SourcesAction::Duplicate);
        }),
    ];

    // Opening the panel again, discarding edits and editing the source list
    // all drop the custom-mode editor state, which belonged to the old list.
    #[test]
    fn open_discard_and_sources_edit_reset_custom_editor_state() {
        for (name, trigger) in RESET_TRIGGERS {
            let mut panel = opened_abc();
            panel.editor_ui.custom_resolution = true;
            panel.editor_ui.custom_fps = true;
            trigger(&mut panel);
            assert!(!panel.editor_ui.custom_resolution, "{name}: custom resolution is reset");
            assert!(!panel.editor_ui.custom_fps, "{name}: custom fps is reset");
        }
    }

    /// A backend that is always offline, for panel-level reset tests.
    #[derive(Debug)]
    struct OfflineBackend;

    impl crate::remote_editor::RemoteBackend for OfflineBackend {
        fn probe(&self, _host: &str, _port: u16) -> gamestream_client::HostProbe {
            gamestream_client::HostProbe {
                status: gamestream_client::HostStatus::Unreachable("offline".to_string()),
                apps: Vec::new(),
            }
        }
        fn generate_pin(&self) -> Result<String, String> {
            Ok("0000".to_string())
        }
        fn already_paired(&self, _host: &str, _port: u16) -> bool {
            false
        }
        fn pair(
            &self,
            _host: &str,
            _port: u16,
            _pin: &str,
            _progress: &mut dyn FnMut(&str),
        ) -> Result<gamestream_client::PairOutcome, String> {
            Err("offline".to_string())
        }
        fn unpair(&self, _host: &str) -> Result<bool, String> {
            Ok(false)
        }
    }

    /// A panel whose Remote PC editor was bound to a source (status
    /// "Checking"), for the reset tests below.
    fn panel_with_bound_remote() -> SettingsPanel {
        use crate::remote_editor::{RemoteEditor, StatusPill};
        let mut panel = opened_abc();
        panel.remote = RemoteEditor::with_backend(std::sync::Arc::new(OfflineBackend));
        let gs = pouncelot_config::GameStreamConfig { host: "pc.lan".to_string(), ..Default::default() };
        panel.remote.sync_for(0, &gs);
        assert_eq!(*panel.remote.status(), StatusPill::Checking);
        panel
    }

    // The same three triggers drop the Remote editor's binding: after any
    // of them the status pill is back to Unknown.
    #[test]
    fn open_discard_and_sources_edit_reset_remote_editor_state() {
        use crate::remote_editor::StatusPill;
        for (name, trigger) in RESET_TRIGGERS {
            let mut panel = panel_with_bound_remote();
            trigger(&mut panel);
            assert_eq!(
                *panel.remote.status(),
                StatusPill::Unknown,
                "{name}: the remote editor is unbound"
            );
        }
    }

    /// A panel whose VNC editor was bound to a source, for the reset tests
    /// below (the observable binding state, like the Remote editor's
    /// "Checking" pill).
    fn panel_with_bound_password() -> SettingsPanel {
        let mut panel = opened_abc();
        panel.password.sync_for(0);
        assert_eq!(panel.password.bound(), Some(0));
        panel
    }

    // The same three triggers drop the password editor's binding.
    #[test]
    fn open_discard_and_sources_edit_reset_password_state() {
        for (name, trigger) in RESET_TRIGGERS {
            let mut panel = panel_with_bound_password();
            trigger(&mut panel);
            assert_eq!(panel.password.bound(), None, "{name}: the password binding is dropped");
        }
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
        assert!(settings_key_opens(key, Some(KeyCode::F12), no_mods(), false, false));
        assert!(!settings_key_opens(key, Some(KeyCode::F12), no_mods(), true, false));
        // Plan E4: while the feed waits for a password the key opens the
        // panel even with KVM on — otherwise it would go to an offline sink.
        assert!(settings_key_opens(key, Some(KeyCode::F12), no_mods(), true, true));
        assert!(!settings_key_opens(key, Some(KeyCode::F11), no_mods(), false, false));
        assert!(!settings_key_opens(None, Some(KeyCode::F12), no_mods(), false, false));
        assert!(!settings_key_opens(key, None, no_mods(), false, false));
        let shifted = parse_key_name("Shift+F11");
        assert_eq!(shifted.and_then(|k| k.required_modifier), Some(Modifier::Shift));
        assert!(!settings_key_opens(shifted, Some(KeyCode::F11), no_mods(), false, false));
        assert!(settings_key_opens(
            shifted,
            Some(KeyCode::F11),
            ModifiersState::new(true, false, false, false),
            false,
            false
        ));
    }

    #[test]
    fn undo_works_after_the_last_source_is_removed() {
        let mut cfg = AppConfig::default();
        cfg.devices = vec![pouncelot_config::ConfigDevice::with_defaults("A", "/dev/v4l/by-id/a")];
        let mut panel = SettingsPanel::default();
        panel.open(&cfg, Section::Sources);
        panel.apply_sources_action(SourcesAction::ConfirmRemove);
        assert!(panel.working().devices.is_empty());
        assert!(panel.is_dirty());
        panel.apply_sources_action(SourcesAction::UndoRemove);
        assert_eq!(panel.working().devices.len(), 1);
        assert_eq!(panel.working().devices[0].name, "A");
        assert!(!panel.is_dirty());
    }

    #[test]
    fn close_is_ignored_while_saving() {
        let mut panel = opened_abc();
        panel.working_mut().input.cursor_dot = !panel.working().input.cursor_dot;
        panel.mark_edited();
        panel.set_saving();
        assert_eq!(panel.request_close(), PanelAction::None);
        assert!(!panel.is_confirming(), "no hidden prompt appears");
        assert!(panel.is_open() && panel.is_dirty());
    }

    #[test]
    fn esc_during_a_conflict_cancels_it_without_a_hidden_prompt() {
        let mut panel = opened_abc();
        panel.working_mut().input.cursor_dot = !panel.working().input.cursor_dot;
        panel.mark_edited();
        panel.set_saving();
        panel.on_save_conflict();
        assert!(panel.is_conflict());
        assert_eq!(panel.request_close(), PanelAction::None);
        assert!(!panel.is_conflict());
        assert!(!panel.is_confirming());
        assert!(panel.is_open() && panel.is_dirty());
    }

    /// Regression: the panel lived in Order::Tooltip, and egui puts combo
    /// popups in Order::Foreground, so dropdowns opened behind the panel.
    /// A popup-like Foreground area shown after the panel (also after a
    /// close and re-open) must be the topmost layer at the panel's centre.
    #[test]
    fn card_names_fit_and_longer_ones_end_in_dots() {
        let long = "A capture card with a very long name indeed";
        let mut config = config_abc();
        config.devices[0].name = "MacroSilicon Camera 1".to_string();
        config.devices[1].name = long.to_string();
        let mut panel = SettingsPanel::default();
        panel.open(&config, Section::Sources);
        panel.select_source(2);
        let ctx = crate::egui_look::new_context();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1920.0, 1080.0));
        let mut cut_off = Vec::new();
        for _ in 0..2 {
            let input = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
            let output = crate::egui_look::run_frame(&ctx, input, |ui| {
                panel.render(ui.ctx());
            });
            cut_off = output
                .shapes
                .iter()
                .filter_map(|clipped| match &clipped.shape {
                    egui::Shape::Text(t) => Some((t.galley.text().to_string(), t.galley.elided)),
                    _ => None,
                })
                .collect();
        }
        assert!(cut_off.contains(&("MacroSilicon Camera 1".to_string(), false)), "{cut_off:?}");
        assert!(cut_off.contains(&(long.to_string(), true)), "{cut_off:?}");
    }

    /// Every text of the panel on a 4K-high screen, where the scale is 2 and
    /// unscaled widgets stand out. The screen is extra tall, so that nothing
    /// is scrolled out of sight.
    fn painted(panel: &mut SettingsPanel) -> Vec<(String, f32)> {
        let ctx = crate::egui_look::new_context();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(3840.0, 8000.0));
        let mut texts = Vec::new();
        // Twice: some widgets only know their size in the second frame.
        for _ in 0..2 {
            let input = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
            let output = crate::egui_look::run_frame(&ctx, input, |ui| {
                panel.render(ui.ctx());
            });
            texts = settings_sections::painted_texts(&output);
        }
        texts
    }

    /// Like `painted`, but scrolls the source detail pane down first: the KVM
    /// block sits at the end of a long page, below the fold, and paints only
    /// after scrolling to it.
    fn painted_scrolled(panel: &mut SettingsPanel) -> Vec<(String, f32)> {
        let ctx = crate::egui_look::new_context();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(3840.0, 8000.0));
        let mut texts = Vec::new();
        for frame in 0..6 {
            let mut input = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
            if frame < 4 {
                // Hover the detail pane (right of the 40% source list) so
                // the wheel scrolls its ScrollArea, then scroll down.
                input.events.push(egui::Event::PointerMoved(egui::Pos2 { x: 2500.0, y: 4000.0 }));
                input.events.push(egui::Event::MouseWheel {
                    source: egui::MouseWheelSource::Unknown,
                    unit: egui::MouseWheelUnit::Line,
                    delta: egui::Vec2 { x: 0.0, y: -20.0 },
                    phase: egui::TouchPhase::Move,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            let output = crate::egui_look::run_frame(&ctx, input, |ui| {
                panel.render(ui.ctx());
            });
            texts = settings_sections::painted_texts(&output);
        }
        texts
    }

    /// Task H: the auto-control switch shows only for a source that can take
    /// control, and hiding it keeps the stored value.
    #[test]
    fn the_auto_control_switch_shows_only_for_control_capable_sources() {
        let switch = "Take control when I pick this source";
        let mut device = crate::source_editor::new_vnc_source("office.example", 5900, &[]).expect("a source");
        device.auto_control = true;

        // KVM on: the source can take control, the switch shows.
        let mut config = AppConfig::default();
        config.devices = vec![device.clone()];
        let mut panel = SettingsPanel::default();
        panel.open(&config, Section::Sources);
        let texts = painted(&mut panel);
        assert!(texts.iter().any(|(t, _)| t.contains(switch)), "a controllable source has the switch: {texts:?}");
        assert!(panel.working().devices[0].auto_control);

        // KVM off: watch-only. The switch is hidden and the value survives.
        panel.working_mut().devices[0].kvm.as_mut().expect("kvm").enabled = false;
        let texts = painted(&mut panel);
        assert!(!texts.iter().any(|(t, _)| t.contains(switch)), "a watch-only source has no switch: {texts:?}");
        assert!(panel.working().devices[0].auto_control, "hiding the switch must not lose the value");
    }

    /// The rule for text sizes: no text in the settings is smaller than
    /// `MIN_TEXT_SIZE` times the scale. egui draws everything that is not told
    /// otherwise at 12 to 14 points, unreadable on a large screen. A failure
    /// here usually means that a form does not call `apply_form_style`.
    #[test]
    fn no_text_in_the_settings_is_too_small() {
        let check = |panel: &mut SettingsPanel, page: &str, must_show: &str| {
            let texts = painted(panel);
            assert!(texts.iter().any(|(t, _)| t.contains(must_show)), "{page}: no {must_show:?} in {texts:?}");
            let small: Vec<_> =
                texts.iter().filter(|(_, size)| *size < 2.0 * settings_sections::MIN_TEXT_SIZE).collect();
            assert!(small.is_empty(), "{page}: too small: {small:?}");
        };
        for section in Section::ALL {
            let mut panel = opened_abc();
            panel.select_section(section);
            check(&mut panel, section.label(), section.label());
        }
        // The waiting time of a lost source has its own row on the input page.
        let mut panel = opened_abc();
        panel.select_section(Section::InputHotkeys);
        check(&mut panel, "Input & hotkeys", "Wait for a lost source");

        // The Advanced page names the program version in its last row.
        let mut panel = opened_abc();
        panel.select_section(Section::Advanced);
        assert!(!painted(&mut panel).iter().any(|(t, _)| t == "Version"), "no version, no row");
        panel.set_version("9.9.9-test".to_string());
        check(&mut panel, "Advanced", "9.9.9-test");
        // The version stays when the panel is closed and opened again.
        let _ = panel.request_close();
        panel.open(&config_abc(), Section::Advanced);
        check(&mut panel, "Advanced", "Version");
        check(&mut panel, "Advanced", "9.9.9-test");

        for tab in AddChooserTab::ALL {
            let mut panel = opened_abc();
            if tab == AddChooserTab::Incus {
                incus_tab(&mut panel);
            } else {
                panel.apply_sources_action(SourcesAction::Add);
                panel.apply_add_chooser_action(AddChooserAction::SelectTab(tab));
            }
            if let Some(chooser) = panel.sources.adding.as_mut() {
                for host in [&mut chooser.host, &mut chooser.vnc_host, &mut chooser.spice_host, &mut chooser.rdp_host] {
                    *host = "192..168.1.20".to_string();
                }
            }
            let must_show = match tab {
                AddChooserTab::CaptureCard => "Refresh",
                AddChooserTab::Incus => "app",
                _ => "two dots",
            };
            check(&mut panel, tab.label(), must_show);
        }
        use crate::source_editor as new;
        let host = "192..168.1.20";
        let sources = [
            (new::new_remote_source(host, 47989, &[]), "two dots"),
            (new::new_vnc_source(host, 5900, &[]), "two dots"),
            (new::new_spice_source(host, 5900, &[]), "two dots"),
            (new::new_rdp_source(host, 3389, &[]), "two dots"),
            (new::new_incus_source("lab", "web", "build-vm", &[]), "build-vm"),
        ];
        for (source, must_show) in sources {
            let mut config = AppConfig::default();
            config.devices = vec![source.expect("a source")];
            let page = format!("{:?}", config.devices[0].kind());
            let mut panel = SettingsPanel::default();
            panel.open(&config, Section::Sources);
            check(&mut panel, &page, must_show);
        }

        // A capture card with KVM and a serial port can take control, so its
        // page ends in the KVM block with the auto-control switch - below the
        // fold on a long page, so scroll to it and measure every text there.
        let mut card = pouncelot_config::ConfigDevice::with_defaults("card", "");
        card.kvm = Some(pouncelot_config::KvmConfig {
            enabled: true,
            serial_port: Some("/dev/ttyUSB0".to_string()),
            ..Default::default()
        });
        let mut config = AppConfig::default();
        config.devices = vec![card];
        let mut panel = SettingsPanel::default();
        panel.open(&config, Section::Sources);
        let texts = painted_scrolled(&mut panel);
        assert!(
            texts.iter().any(|(t, _)| t.contains("Take control when I pick this source")),
            "card: no auto-control switch in {texts:?}"
        );
        let small: Vec<_> =
            texts.iter().filter(|(_, size)| *size < 2.0 * settings_sections::MIN_TEXT_SIZE).collect();
        assert!(small.is_empty(), "card: too small: {small:?}");
    }

    /// The panel passes serial_supported = cfg!(target_os = "linux") to the
    /// KVM block and the overview: the serial fields show exactly on Linux,
    /// and both pages say the CH9329 is alpha on every system.
    #[test]
    fn the_panel_shows_serial_fields_only_on_linux() {
        let linux = cfg!(target_os = "linux");
        let mut config = config_abc();
        config.devices[0].kvm = Some(pouncelot_config::KvmConfig {
            enabled: true,
            serial_port: Some("/dev/ttyUSB0".to_string()),
            ..Default::default()
        });

        let mut panel = SettingsPanel::default();
        panel.open(&config, Section::Sources);
        panel.select_source(0);
        let source_texts = painted_scrolled(&mut panel);
        let shown: Vec<&str> = source_texts.iter().map(|(t, _)| t.as_str()).collect();
        assert_eq!(
            shown.iter().any(|t| t.contains("Serial port")),
            linux,
            "the source page shows the serial fields exactly on Linux: {shown:?}"
        );
        assert!(
            shown.iter().any(|t| t.to_lowercase().contains("alpha")),
            "the source page says alpha on every system: {shown:?}"
        );

        let mut panel = SettingsPanel::default();
        panel.open(&config, Section::Kvm);
        let kvm_texts = painted_scrolled(&mut panel);
        let shown: Vec<&str> = kvm_texts.iter().map(|(t, _)| t.as_str()).collect();
        assert_eq!(
            shown.iter().any(|t| t.contains("Serial port")),
            linux,
            "the control section shows the serial column exactly on Linux: {shown:?}"
        );
        assert!(
            shown.iter().any(|t| t.to_lowercase().contains("alpha")),
            "the control section says alpha on every system: {shown:?}"
        );
    }

    #[test]
    fn a_mistyped_address_cannot_be_added() {
        for (host, ok) in [("", false), ("192..168.1.20", false), ("192.168.1", false), ("192.168.1.20", true), ("pc", true)] {
            assert_eq!(settings_sections::usable_host(host), ok, "{host}");
        }
    }

    #[test]
    fn popups_open_above_the_panel() {
        let ctx = crate::egui_look::new_context();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1920.0, 1080.0));
        let centre = screen.center();
        let frame = |panel: &mut SettingsPanel, popup: bool| {
            let input = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
            let _ = crate::egui_look::run_frame(&ctx, input, |ui| {
                panel.render(ui.ctx());
                if popup {
                    egui::Area::new(egui::Id::unique("probe-popup"))
                        .order(Order::Foreground)
                        .fixed_pos(centre - Vec2::splat(20.0))
                        .show(ui.ctx(), |ui| {
                            ui.allocate_exact_size(Vec2::splat(40.0), Sense::click());
                        });
                }
            });
        };
        let probe = egui::LayerId::new(Order::Foreground, egui::Id::unique("probe-popup"));
        let mut panel = opened();
        frame(&mut panel, false);
        frame(&mut panel, true);
        frame(&mut panel, true);
        assert_eq!(ctx.layer_id_at(centre), Some(probe), "popup must draw above the panel");

        // Re-open: the panel is raised once, then a newly opened popup still wins.
        panel.close();
        frame(&mut panel, false);
        panel.open(&AppConfig::default(), Section::Sources);
        frame(&mut panel, false);
        assert_eq!(
            ctx.layer_id_at(centre),
            Some(egui::LayerId::new(Order::Foreground, egui::Id::unique("settings-panel"))),
            "a re-opened panel is above stale layers"
        );
    }

    /// Regression: with panel and backdrop in the same Order, a click on the
    /// backdrop made egui raise it above the panel, locking the panel.
    #[test]
    fn clicking_the_backdrop_keeps_the_panel_on_top() {
        let ctx = crate::egui_look::new_context();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1920.0, 1080.0));
        let corner = Pos2::new(5.0, 5.0);
        let mut panel = opened();
        let mut frame = |events: Vec<egui::Event>| {
            let input = egui::RawInput { screen_rect: Some(screen), events, ..Default::default() };
            let _ = crate::egui_look::run_frame(&ctx, input, |ui| {
                panel.render(ui.ctx());
            });
        };
        let button = |pressed| egui::Event::PointerButton {
            pos: corner,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(vec![]);
        frame(vec![egui::Event::PointerMoved(corner), button(true)]);
        frame(vec![button(false)]);
        frame(vec![]);
        assert_eq!(
            ctx.layer_id_at(screen.center()),
            Some(egui::LayerId::new(Order::Foreground, egui::Id::unique("settings-panel"))),
        );
    }

    #[test]
    fn delete_key_asks_before_removing() {
        let delete = |panel: &mut SettingsPanel| {
            let ctx = crate::egui_look::new_context();
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1920.0, 1080.0))),
                events: vec![egui::Event::Key {
                    key: egui::Key::Delete,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            };
            let _ = crate::egui_look::run_frame(&ctx, input, |ui| {
                panel.render(ui.ctx());
            });
        };
        let mut panel = opened_abc();
        delete(&mut panel);
        assert!(panel.sources.confirm_remove, "Delete only asks");
        assert_eq!(panel.working().devices.len(), 3);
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
