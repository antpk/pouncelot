//! Live apply of settings-panel saves (ticket 8, stages A and B1).
//!
//! Pure functions, no window and no I/O. [`plan`] compares what the process
//! is *running* with what was just *saved* and says which differences can
//! take effect now ([`LiveChange`]) and which still need a restart
//! ([`ApplyPlan::restart_reasons`]).
//!
//! # Safe by default
//!
//! The classifier never lists restart-only fields. [`merge_live`] copies
//! exactly the fields known to apply live from `new` onto a clone of
//! `running`; whatever then still differs from `new` needs a restart. A field
//! added to the config later is not copied, so it lands in "restart" until
//! somebody classifies it here. The `every_*_field_is_classified` tests
//! destructure each config struct exhaustively so that such an addition also
//! fails to compile there.
//!
//! The merged config is also the baseline for the next save
//! ([`merge_live`] result becomes `WindowManager::running_config`), so
//! restart reasons stay accurate across several saves.
//!
//! # Stage B1
//!
//! [`diff_sources`] and the helpers at the bottom are unwired groundwork for
//! live source changes; nothing calls them outside tests yet.

use pouncelot_config::{
    AppConfig, ConfigDevice, KVM_HOLD_SECONDS_RANGE, KVM_LOST_TIMEOUT_RANGE, YuvColorMatrix,
    YuvColorRange,
};

use crate::feed_menu::{FeedInfo, FeedKind};

/// One thing that changed and takes effect without a restart.
#[derive(Debug, Clone, PartialEq)]
pub enum LiveChange {
    /// `input.feed_menu_key`, `app_menu_key`, `settings_key` or `fullscreen_key`.
    Hotkeys,
    /// Numeric keys, cycling keys, edge detection, pulse confirmation, and
    /// the control gesture (`input.kvm_gesture`, `input.kvm_hold_seconds`,
    /// `input.kvm_lost_timeout_seconds`).
    InputRouting,
    /// `input.cursor_dot`, `input.cursor_dot_in_kvm`.
    CursorDot,
    /// `window.screenshot_directory`.
    ScreenshotDir,
    /// `window.show_frame_rate`.
    FrameRate,
    /// The Triple-Ctrl window (seconds) of the first running source.
    ToggleWindow(f64),
    /// Per-source YUV matrix / range.
    ColorSettings,
    /// The runtime source list changed (add/remove/reorder/enable/disable or
    /// capture settings of kept sources); the capture thread applies it live.
    Sources,
}

impl LiveChange {
    /// Short label for the log.
    pub fn label(&self) -> &'static str {
        match self {
            LiveChange::Hotkeys => "hotkeys",
            LiveChange::InputRouting => "input routing",
            LiveChange::CursorDot => "cursor dot",
            LiveChange::ScreenshotDir => "screenshot folder",
            LiveChange::FrameRate => "frame rate display",
            LiveChange::ToggleWindow(_) => "Right Ctrl press window",
            LiveChange::ColorSettings => "colour settings",
            LiveChange::Sources => "Sources",
        }
    }
}

/// What a save changed, split into "apply now" and "needs a restart".
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ApplyPlan {
    pub live: Vec<LiveChange>,
    /// Human-readable, deduplicated, stable order. Empty = nothing pending.
    pub restart_reasons: Vec<String>,
}

/// What a save did, for the settings panel footer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ApplyReport {
    /// Labels of the changes that took effect immediately.
    pub applied: Vec<String>,
    /// Reasons a restart is still needed; empty means nothing is pending.
    pub restart: Vec<String>,
}

/// Live source changes are on unless `POUNCELOT_LIVE_SOURCES` is exactly "0".
pub fn live_sources_enabled() -> bool {
    device_manager::app_paths::ENV_LIVE_SOURCES.get().as_deref() != Some("0")
}

/// Restart reason used when the runtime source list differs from the saved one.
pub const REASON_SOURCES: &str = "sources changed";
pub const REASON_BRIGHTNESS_CONTRAST: &str = "brightness/contrast";
pub const REASON_WINDOW: &str = "window settings";
pub const REASON_PIPELINE: &str = "pipeline";
pub const REASON_AUDIO: &str = "audio";
pub const REASON_MONITOR: &str = "device monitor interval";
/// Story 9.2 review L: the feeds read the password store at connect time —
/// a store switch needs a restart, and it gets its own reason so it is not
/// hidden behind the generic backstop when another reason is present.
pub const REASON_PASSWORD_STORE: &str = "password store";

/// The sources the runtime actually uses: enabled ones, in order.
pub fn runtime_devices(config: &AppConfig) -> Vec<&ConfigDevice> {
    config.devices.iter().filter(|d| d.enabled).collect()
}

/// Classify the difference between the running config and a saved one.
pub fn plan(running: &AppConfig, new: &AppConfig) -> ApplyPlan {
    plan_with(running, new, live_sources_enabled())
}

/// [`plan`] with the live-sources switch spelled out.
pub fn plan_with(running: &AppConfig, new: &AppConfig, live_sources: bool) -> ApplyPlan {
    let sources_live = live_sources && sources_apply_live(running, new);
    let merged = merge_live_with(running, new, sources_live);
    let live = live_changes(running, &merged, sources_live && runtime_list_changed(running, new));
    let mut restart_reasons = restart_reasons(&merged, new);
    if sources_live {
        // A new capture card with audio on needs a restart: its audio input
        // cannot be opened by the live path yet.
        let mut new_audio: Vec<String> = Vec::new();
        for name in diff_sources(&running.devices, &new.devices, None).added {
            let Some(d) = new.devices.iter().find(|d| d.name == name) else {
                continue;
            };
            let is_local = d.caps().local_device;
            if is_local && d.is_audio_enabled() {
                add_reason(&mut restart_reasons, format!("audio for new source \"{name}\""));
                new_audio.push(name);
            }
        }
        // merge_live records a new card's audio as off (it plays silence),
        // which also shows up as the generic audio reason. Keep only the
        // specific one unless another source's audio changed too.
        let other_audio_change = merged.audio != new.audio || runtime_devices(&merged).iter().any(|m| {
            !new_audio.contains(&m.name)
                && new.devices.iter().find(|n| n.enabled && n.name == m.name).is_some_and(|n| {
                    m.audio_enabled != n.audio_enabled || m.audio_input_device != n.audio_input_device
                })
        });
        if !new_audio.is_empty() && !other_audio_change {
            restart_reasons.retain(|r| r != REASON_AUDIO);
        }
    }
    ApplyPlan { live, restart_reasons }
}

/// True when `d` is a capture card driven through a CH9329 serial bridge.
/// Opening or closing such a worker live is not proven on hardware yet, so
/// adding or removing one of these still needs a restart.
fn serial_kvm(d: &ConfigDevice) -> bool {
    let is_local = d.caps().local_device;
    is_local && d.kvm.as_ref().is_some_and(|k| k.enabled && k.serial_port.is_some())
}

/// Does the capture thread's view of the source list actually change: a
/// source added/removed, the order changed, or a kept source's capture
/// pipeline (everything [`same_pipeline_config`] covers) edited? Colour,
/// brightness/contrast, audio and KVM changes do not count — they have their
/// own live changes or restart reasons.
fn runtime_list_changed(running: &AppConfig, new: &AppConfig) -> bool {
    let diff = diff_sources(&running.devices, &new.devices, None);
    // A rename alone changes the names the window and capture thread use.
    if !diff.added.is_empty() || !diff.removed.is_empty() || !diff.renamed.is_empty() || diff.reordered {
        return true;
    }
    let pipeline_changed = |old: &ConfigDevice, kept: &ConfigDevice| {
        !same_pipeline_config(old, kept) || driver_id_changed(old, kept)
    };
    let (old_rt, new_rt) = (runtime_devices(running), runtime_devices(new));
    old_rt.iter().any(|o| {
        let kept = new_rt.iter().find(|n| {
            n.name == o.name
                || diff
                    .renamed
                    .iter()
                    .any(|(from, to)| from == &o.name && to == &n.name)
        });
        kept.is_some_and(|n| pipeline_changed(o, n))
    })
}

/// May the enabled-source list be replaced by `new` without a restart?
///
/// All of these must hold:
/// - no added or removed source uses serial KVM (those restart until the
///   CH9329 worker lifecycle is tested on real hardware);
/// - every kept source (same name, or a renamed pair) keeps its KVM block —
///   a KVM change keeps its own restart reason. Only SPICE sources may switch
///   KVM on or off: their session is simply opened again.
fn sources_apply_live(running: &AppConfig, new: &AppConfig) -> bool {
    let diff = diff_sources(&running.devices, &new.devices, None);
    let in_new = |name: &str| new.devices.iter().find(|d| d.name == name);
    let in_running = |name: &str| running.devices.iter().find(|d| d.name == name);
    let serial = diff
        .added
        .iter()
        .filter_map(|n| in_new(n))
        .chain(diff.removed.iter().filter_map(|n| in_running(n)))
        .any(|d| serial_kvm(d));
    if serial {
        return false;
    }
    let rt_new = runtime_devices(new);
    runtime_devices(running).iter().all(|o| {
        let kept = rt_new.iter().find(|n| {
            n.name == o.name
                || diff
                    .renamed
                    .iter()
                    .any(|(from, to)| from == &o.name && to == &n.name)
        });
        // Removed sources carry no KVM requirement (the serial check above
        // already excluded the dangerous ones).
        kept.is_none_or(|n| o.kvm == n.kvm || only_spice_kvm_switched(o, n))
    })
}

/// `running` with every live-applicable field of `new` copied over, using the
/// [`live_sources_enabled`] switch for the source list.
pub fn merge_live(running: &AppConfig, new: &AppConfig) -> AppConfig {
    merge_live_with(running, new, live_sources_enabled())
}

/// [`merge_live`] with the live-sources switch spelled out.
pub fn merge_live_with(running: &AppConfig, new: &AppConfig, live_sources: bool) -> AppConfig {
    let mut merged = running.clone();

    // ---- input: every field is read at use or has no runtime reader ----
    let ri = &mut merged.input;
    let ni = &new.input;
    ri.feed_menu_key = ni.feed_menu_key.clone();
    ri.app_menu_key = ni.app_menu_key.clone();
    ri.settings_key = ni.settings_key.clone();
    ri.fullscreen_key = ni.fullscreen_key.clone();
    ri.numeric_keys = ni.numeric_keys.clone();
    ri.cycling = ni.cycling.clone();
    ri.edge_detection = ni.edge_detection.clone();
    ri.pulse_confirmation = ni.pulse_confirmation.clone();
    ri.cursor_dot = ni.cursor_dot;
    ri.cursor_dot_in_kvm = ni.cursor_dot_in_kvm;
    ri.kvm_gesture = ni.kvm_gesture;
    // Only a hold time inside the accepted range becomes the baseline.
    if KVM_HOLD_SECONDS_RANGE.contains(&ni.kvm_hold_seconds) {
        ri.kvm_hold_seconds = ni.kvm_hold_seconds;
    }
    // The same for the waiting time of a lost source.
    if KVM_LOST_TIMEOUT_RANGE.contains(&ni.kvm_lost_timeout_seconds) {
        ri.kvm_lost_timeout_seconds = ni.kvm_lost_timeout_seconds;
    }

    // ---- window: the screenshot folder and the frame-rate display are
    // read at use ----
    merged.window.screenshot_directory = new.window.screenshot_directory.clone();
    merged.window.show_frame_rate = new.window.show_frame_rate;

    // ---- state: nothing reads `AppConfig::state` (state.yaml is separate) ----
    merged.state = new.state;

    // ---- devices ----
    // The first running source is the one whose brightness/contrast were
    // baked into the renderer at startup.
    let first_running = running.first_enabled_device().map(|d| d.name.clone());
    if live_sources && sources_apply_live(running, new) {
        // The whole source list applies live: take `new`'s list (all devices,
        // in the new order) and copy the restart-only fields back from the
        // running source they belong to.
        let diff = diff_sources(&running.devices, &new.devices, None);
        merged.devices = new.devices.clone();
        for dev in merged.devices.iter_mut() {
            let rd = running
                .devices
                .iter()
                .find(|d| d.name == dev.name)
                .or_else(|| {
                    diff.renamed
                        .iter()
                        .find(|(_, to)| *to == dev.name)
                        .and_then(|(from, _)| running.devices.iter().find(|d| &d.name == from))
                });
            // A card that was not running before (new, or just enabled) has
            // no audio stream until restart; it plays silence. Record audio
            // as off in the running baseline so the restart reason persists
            // across later saves instead of vanishing after one.
            let dev_is_local = dev.caps().local_device;
            if rd.map_or(true, |r| !r.enabled) && dev.enabled && dev_is_local && dev.is_audio_enabled() {
                dev.audio_enabled = Some(false);
            }
            let Some(rd) = rd else {
                continue; // genuinely new source: everything else comes from `new`
            };
            if !rd.enabled {
                continue; // was not running: nothing of it was read at startup
            }
            // Audio selection is read per source: keep the running value so a
            // pending change stays pending.
            dev.audio_enabled = rd.audio_enabled;
            dev.audio_input_device = rd.audio_input_device.clone();
            if first_running.as_deref() == Some(rd.name.as_str()) {
                // Brightness/contrast are read only for the first source, at
                // startup; other sources' values are unread and `new`'s just
                // apply (same as the restart path below).
                dev.brightness_offset = rd.brightness_offset;
                dev.contrast = rd.contrast;
            }
        }
        return merged;
    }
    for dev in merged.devices.iter_mut() {
        let Some(nd) = new.devices.iter().find(|d| d.name == dev.name) else {
            continue;
        };
        if dev.enabled != nd.enabled {
            // Enable/disable changes the runtime list: restart (sources changed).
            continue;
        }
        if !dev.enabled {
            // Disabled in both: no runtime effect at all, a pure config edit.
            *dev = nd.clone();
            continue;
        }
        // The password-store id is a config identifier, not a runtime
        // value: it follows the source, as the live path does (review F).
        dev.id = nd.id.clone();
        // T12b: "take control when picked" is read at use and applies live.
        dev.auto_control = nd.auto_control;
        dev.yuv_color_range = nd.yuv_color_range;
        dev.yuv_color_matrix = nd.yuv_color_matrix;
        if first_running.as_deref() != Some(dev.name.as_str()) {
            // Read only for the first source, at startup.
            dev.brightness_offset = nd.brightness_offset;
            dev.contrast = nd.contrast;
        }
        if let (Some(rk), Some(nk)) = (dev.kvm.as_mut(), nd.kvm.as_ref()) {
            // Only a value the gesture detector accepts becomes the baseline.
            if std::time::Duration::try_from_secs_f64(nk.toggle_window).is_ok() {
                rk.toggle_window = nk.toggle_window;
            }
            rk.default_mode = nk.default_mode.clone();
            rk.keyboard_release_delay_ms = nk.keyboard_release_delay_ms;
        }
    }
    merged
}

fn live_changes(running: &AppConfig, merged: &AppConfig, sources_live: bool) -> Vec<LiveChange> {
    let mut live = Vec::new();
    let (r, m) = (&running.input, &merged.input);
    if (&r.feed_menu_key, &r.app_menu_key, &r.settings_key, &r.fullscreen_key)
        != (&m.feed_menu_key, &m.app_menu_key, &m.settings_key, &m.fullscreen_key)
    {
        live.push(LiveChange::Hotkeys);
    }
    if (&r.numeric_keys, &r.cycling, &r.edge_detection, &r.pulse_confirmation, r.kvm_gesture, r.kvm_hold_seconds, r.kvm_lost_timeout_seconds)
        != (&m.numeric_keys, &m.cycling, &m.edge_detection, &m.pulse_confirmation, m.kvm_gesture, m.kvm_hold_seconds, m.kvm_lost_timeout_seconds)
    {
        live.push(LiveChange::InputRouting);
    }
    if (r.cursor_dot, r.cursor_dot_in_kvm) != (m.cursor_dot, m.cursor_dot_in_kvm) {
        live.push(LiveChange::CursorDot);
    }
    if running.window.screenshot_directory != merged.window.screenshot_directory {
        live.push(LiveChange::ScreenshotDir);
    }
    if running.window.show_frame_rate != merged.window.show_frame_rate {
        live.push(LiveChange::FrameRate);
    }
    let (old_toggle, new_toggle) = (toggle_window_secs(running), toggle_window_secs(merged));
    if old_toggle != new_toggle {
        live.push(LiveChange::ToggleWindow(new_toggle));
    }
    let colors = |c: &AppConfig| -> Vec<(YuvColorMatrix, YuvColorRange)> {
        // As the renderer sees them: GameStream feeds are forced to BT.709 limited.
        runtime_devices(c).iter().map(|d| feed_color_override(d)).collect()
    };
    if colors(running) != colors(merged) {
        live.push(LiveChange::ColorSettings);
    }
    if sources_live {
        live.push(LiveChange::Sources);
    }
    live
}

/// Triple-Ctrl window of the first enabled source (default 1.0 s), exactly as
/// `main` derives it at startup.
pub fn toggle_window_secs(config: &AppConfig) -> f64 {
    config
        .first_enabled_device()
        .and_then(|d| d.kvm.as_ref())
        .map(|k| k.toggle_window)
        .unwrap_or(1.0)
}

/// Everything in `new` that `merged` (running + live changes) does not match.
fn restart_reasons(merged: &AppConfig, new: &AppConfig) -> Vec<String> {
    let mut reasons: Vec<String> = Vec::new();

    let merged_rt = runtime_devices(merged);
    let new_rt = runtime_devices(new);
    let names = |l: &[&ConfigDevice]| l.iter().map(|d| d.name.clone()).collect::<Vec<_>>();
    if names(&merged_rt) != names(&new_rt) {
        add_reason(&mut reasons, REASON_SOURCES.to_string());
    }
    // Existing sources that stay in the runtime list: which group of fields
    // still differs.
    for m in &merged_rt {
        let Some(n) = new_rt.iter().find(|d| d.name == m.name) else {
            continue;
        };
        if m.brightness_offset != n.brightness_offset || m.contrast != n.contrast {
            add_reason(&mut reasons, REASON_BRIGHTNESS_CONTRAST.to_string());
        }
        if m.kvm != n.kvm {
            add_reason(&mut reasons, format!("Serial port of \"{}\"", m.name));
        }
        if m.audio_enabled != n.audio_enabled || m.audio_input_device != n.audio_input_device {
            add_reason(&mut reasons, REASON_AUDIO.to_string());
        }
        // Whatever else differs (including a field added later) is capture.
        let mut rest = (*n).clone();
        rest.brightness_offset = m.brightness_offset;
        rest.contrast = m.contrast;
        rest.kvm = m.kvm.clone();
        rest.audio_enabled = m.audio_enabled;
        rest.audio_input_device = m.audio_input_device.clone();
        // The password-store id identifies the source, like the name does;
        // it is not a capture setting (review F).
        rest.id = m.id.clone();
        if rest != **m {
            add_reason(&mut reasons, format!("capture settings of \"{}\"", m.name));
        }
    }

    if merged.window != new.window {
        add_reason(&mut reasons, REASON_WINDOW.to_string());
    }
    if merged.pipeline != new.pipeline {
        add_reason(&mut reasons, REASON_PIPELINE.to_string());
    }
    if merged.audio != new.audio {
        add_reason(&mut reasons, REASON_AUDIO.to_string());
    }
    if merged.monitor != new.monitor {
        add_reason(&mut reasons, REASON_MONITOR.to_string());
    }
    // Story 9.2 review L: the password store is restart-only (the feeds load
    // their passwords at connect time); it gets its own reason instead of
    // the generic backstop.
    if merged.secrets != new.secrets {
        add_reason(&mut reasons, REASON_PASSWORD_STORE.to_string());
    }
    // Backstop for sections not named above (`input` is fully merged, device
    // lists were handled per source): any leftover difference needs a restart.
    if reasons.is_empty() && !same_ignoring_disabled(merged, new) {
        add_reason(&mut reasons, "other settings".to_string());
    }
    reasons
}

fn add_reason(reasons: &mut Vec<String>, reason: String) {
    if !reasons.contains(&reason) {
        reasons.push(reason);
    }
}

/// Equality of two configs that ignores devices outside the runtime list
/// (disabled sources have no runtime effect).
fn same_ignoring_disabled(a: &AppConfig, b: &AppConfig) -> bool {
    let strip = |c: &AppConfig| {
        let mut c = c.clone();
        c.devices.retain(|d| d.enabled);
        c
    };
    strip(a) == strip(b)
}

// ============================================================
// Stage B1 — pure groundwork for live source changes (unwired)
// ============================================================

/// How the enabled-source list changed between two configs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SourceDiff {
    /// Enabled source names before / after, in order.
    pub old: Vec<String>,
    pub new: Vec<String>,
    /// Names only in `new` (and not a rename).
    pub added: Vec<String>,
    /// Names only in `old` (and not a rename).
    pub removed: Vec<String>,
    /// `(old name, new name)` pairs recognised as the same source: same
    /// non-empty `by_id`, or same GameStream/VNC/SPICE host and port.
    pub renamed: Vec<(String, String)>,
    /// Surviving sources (kept or renamed) appear in a different order.
    pub reordered: bool,
    /// The active source survives (kept or renamed) but its capture/network
    /// settings changed, so its pipeline must be rebuilt.
    pub active_reconfigured: bool,
}

impl SourceDiff {
    /// Nothing about the enabled list changed.
    pub fn is_empty(&self) -> bool {
        self.added.is_empty()
            && self.removed.is_empty()
            && self.renamed.is_empty()
            && !self.reordered
            && !self.active_reconfigured
    }
}

/// Same physical/network source under another name? The config crate names
/// each source's endpoint; two sources with the same key are one source.
fn same_endpoint(a: &ConfigDevice, b: &ConfigDevice) -> bool {
    a.endpoint_key().is_some_and(|key| b.endpoint_key() == Some(key))
}

/// True when `a` and `b` would build the identical capture/network pipeline:
/// every field except the name, enable flag, colours, brightness/contrast,
/// KVM and audio selection is equal. A field added to `ConfigDevice` later
/// counts as a pipeline field until listed here. Two SPICE sources also
/// compare their KVM on/off state, because it decides how the session is
/// opened (story 10.5 task 5b); every other KVM field stays ignored.
pub fn same_pipeline_config(a: &ConfigDevice, b: &ConfigDevice) -> bool {
    let mut rest = b.clone();
    rest.name = a.name.clone();
    // The stable password-store id follows the source across renames and is
    // not a pipeline setting (story 9.4).
    rest.id = a.id.clone();
    // T12b: the auto-control wish is not a capture pipeline setting.
    rest.auto_control = a.auto_control;
    rest.enabled = a.enabled;
    rest.yuv_color_range = a.yuv_color_range;
    rest.yuv_color_matrix = a.yuv_color_matrix;
    rest.brightness_offset = a.brightness_offset;
    rest.contrast = a.contrast;
    rest.kvm = a.kvm.clone();
    rest.audio_enabled = a.audio_enabled;
    rest.audio_input_device = a.audio_input_device.clone();
    rest == *a && !spice_kvm_switched(a, b)
}

/// True when KVM was switched on or off between two SPICE sources. It decides
/// whether the session takes input, so the session must be opened again.
fn spice_kvm_switched(a: &ConfigDevice, b: &ConfigDevice) -> bool {
    let kvm_on = |d: &ConfigDevice| d.kvm.as_ref().is_some_and(|k| k.enabled);
    let needs_reopen = |d: &ConfigDevice| d.caps().reopen_on_kvm_switch;
    needs_reopen(a) && needs_reopen(b) && kvm_on(a) != kvm_on(b)
}

/// [`spice_kvm_switched`] and no field changed that needs a restart of its
/// own. No KVM block at all is one with every default.
fn only_spice_kvm_switched(a: &ConfigDevice, b: &ConfigDevice) -> bool {
    let rest = |d: &ConfigDevice| pouncelot_config::KvmConfig {
        enabled: false,
        toggle_window: 0.0,
        default_mode: String::new(),
        keyboard_release_delay_ms: 0,
        ..d.kvm.clone().unwrap_or_default()
    };
    // An unusable toggle window is not taken over live.
    let window_ok = b.kvm.as_ref().is_none_or(|k| {
        std::time::Duration::try_from_secs_f64(k.toggle_window).is_ok()
    });
    spice_kvm_switched(a, b) && rest(a) == rest(b) && window_ok
}

/// True when the id of a VNC or SPICE source changed, which a first saved
/// password does. The capture thread finds the password and the input slot
/// by that id, so the source must be started again with the new one.
fn driver_id_changed(a: &ConfigDevice, b: &ConfigDevice) -> bool {
    b.caps().saved_password && a.id != b.id
}

/// Compare two device lists (only enabled sources count, in order). `active`
/// is the running active source's name in `old`.
pub fn diff_sources(old: &[ConfigDevice], new: &[ConfigDevice], active: Option<&str>) -> SourceDiff {
    let old: Vec<&ConfigDevice> = old.iter().filter(|d| d.enabled).collect();
    let new: Vec<&ConfigDevice> = new.iter().filter(|d| d.enabled).collect();

    // Pair every old source with its new identity.
    let mut renamed: Vec<(String, String)> = Vec::new();
    let mut removed: Vec<String> = Vec::new();
    let mut claimed: Vec<&str> = Vec::new();
    for o in &old {
        if let Some(n) = new.iter().find(|n| n.name == o.name) {
            claimed.push(n.name.as_str());
        }
    }
    for o in &old {
        if new.iter().any(|n| n.name == o.name) {
            continue;
        }
        let candidate = new.iter().find(|n| {
            !claimed.contains(&n.name.as_str())
                && !old.iter().any(|x| x.name == n.name)
                && same_endpoint(o, n)
        });
        match candidate {
            Some(n) => {
                claimed.push(n.name.as_str());
                renamed.push((o.name.clone(), n.name.clone()));
            }
            None => removed.push(o.name.clone()),
        }
    }
    // Survivors in old order, as their new names.
    let survivors_old_order: Vec<String> = old
        .iter()
        .filter_map(|o| {
            if new.iter().any(|n| n.name == o.name) {
                Some(o.name.clone())
            } else {
                renamed.iter().find(|(from, _)| *from == o.name).map(|(_, to)| to.clone())
            }
        })
        .collect();
    let added: Vec<String> = new
        .iter()
        .filter(|n| !claimed.contains(&n.name.as_str()))
        .map(|n| n.name.clone())
        .collect();
    let survivors_new_order: Vec<String> = new
        .iter()
        .filter(|n| claimed.contains(&n.name.as_str()))
        .map(|n| n.name.clone())
        .collect();
    let reordered = survivors_old_order != survivors_new_order;

    let active_reconfigured = active
        .and_then(|name| old.iter().find(|d| d.name == name))
        .map(|o| {
            let new_name = renamed
                .iter()
                .find(|(from, _)| *from == o.name)
                .map(|(_, to)| to.as_str())
                .unwrap_or(o.name.as_str());
            new.iter()
                .find(|n| n.name == new_name)
                .map(|n| !same_pipeline_config(o, n))
                .unwrap_or(false)
        })
        .unwrap_or(false);

    SourceDiff {
        old: old.iter().map(|d| d.name.clone()).collect(),
        new: new.iter().map(|d| d.name.clone()).collect(),
        added,
        removed,
        renamed,
        reordered,
        active_reconfigured,
    }
}

/// Matrix and range the renderer should use for `device`: a local capture
/// card uses the configured values; every network source gets the neutral
/// default — GameStream feeds are decoded to limited-range BT.709, VNC and
/// SPICE arrive as RGB and bypass the YUV path.
pub fn feed_color_override(device: &ConfigDevice) -> (YuvColorMatrix, YuvColorRange) {
    if device.caps().local_device {
        (device.yuv_color_matrix, device.yuv_color_range)
    } else {
        (YuvColorMatrix::Bt709, YuvColorRange::Limited)
    }
}

/// Name and kind of one configured feed, as the overlay's feeds list shows
/// it: a card, or a network source with the address a reachability check
/// would connect to and the codec pinned in the settings.
pub fn feed_info(device: &ConfigDevice) -> FeedInfo {
    let kind = if device.caps().local_device {
        FeedKind::Capture
    } else {
        FeedKind::Network {
            address: device.address().map(|(host, port)| (host.to_string(), port)),
            codec: device.codec_label().map(str::to_string),
        }
    };
    FeedInfo { name: device.name.clone(), kind }
}

/// Story 9.2 review P: is the source the panel just saved a password for
/// (`saved`, from the working copy — a save always assigns the source an
/// id, so it always carries the id the password was stored under) the
/// source the current feed shows (`current`, from the runtime list)?
///
/// The runtime list learns a source's id only through a saved config
/// (an id-only change never triggers an apply — the id is not
/// pipeline-relevant), so the common case is `current.id == None`: the
/// id was only just assigned by this very save, and the two are matched
/// by name. A rename made in the panel without saving the config breaks
/// the name match: no signal is sent and the feed stays parked until the
/// config is saved — deliberate, because attaching a wrong id would
/// connect the feed with another source's password.
pub fn saved_source_is_current(saved: &ConfigDevice, current: Option<&ConfigDevice>) -> bool {
    let Some(current) = current else {
        return false;
    };
    match (saved.id.as_deref(), current.id.as_deref()) {
        // Both lists know the id: the same id is the same source.
        (Some(saved_id), Some(current_id)) => saved_id == current_id,
        // The runtime list has not seen the id yet (the first password
        // save assigns it): match by name.
        (Some(_), None) => saved.name == current.name,
        // A save always assigns an id; a source without one was never
        // saved a password, so there is nothing to signal.
        (None, _) => false,
    }
}

// ============================================================
// Stage B2 — capture-thread protocol
// ============================================================

/// One ordered window→capture channel: a `Switch` sent after an
/// `ApplySources` is read against the new list, never the old one.
#[derive(Debug, Clone, PartialEq)]
pub enum CaptureCommand {
    /// Switch to this index of the capture thread's CURRENT list. `seq`
    /// numbers the switch against the window's switch counter so a
    /// rejection can be told apart from switches superseded by a newer
    /// switch or an apply (review fix: a late `SwitchRejected` must not
    /// revert a later successful switch).
    Switch { feed: usize, seq: u64 },
    /// Replace the whole runtime source list (enabled sources only, in
    /// order) and make `active` the active feed (None only when empty).
    /// Idempotent; the newest epoch wins.
    ApplySources { epoch: u64, devices: Vec<ConfigDevice>, active: Option<usize> },
    /// Story 9.2 review P: a VNC password was just saved under this store
    /// id. A password save changes nothing in the runtime list (the id is
    /// not pipeline-relevant), so no apply would ever reach the capture
    /// thread — a feed parked on the missing password would stay parked
    /// until the app restarts. This command carries the id so the capture
    /// thread can un-park and retry the feed whose source owns it. It is
    /// independent of the switch/apply ordering: every one is kept, in
    /// order. `name` is the source's name in the runtime list: that list may
    /// not know the id yet, or know one whose edit was discarded.
    RetrySource { id: String, name: String },
    /// The user pressed "Start VM" or "Resume VM" for the Incus VM
    /// "remote/project/instance". It goes to the current source's driver,
    /// which acts only if it still offers that action for that VM.
    ChangeVm { vm: String, action: crate::VmAction },
}

/// What the capture thread does with its running pipeline after an
/// [`CaptureCommand::ApplySources`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureApply {
    /// The list is empty: drop the capture and idle.
    Idle,
    /// The running pipeline is still right; only its index changed.
    Retarget(usize),
    /// Open a new capture for this index (active removed, changed, or idle before).
    Recreate(usize),
}

/// Decide how the capture thread reacts to a new runtime list.
///
/// `old` / `current` describe what runs now (the runtime list and the active
/// index, `None` while idle); `new` / `active` are the requested list and
/// active index. An empty `new` means idle; a `None` or out-of-range `active`
/// falls back to the first source when `new` is non-empty. The running
/// pipeline is kept only when the active source is the same physical source
/// (same name, or a [`diff_sources`] rename pair) and its pipeline config is
/// unchanged.
pub fn plan_capture_apply(
    old: &[ConfigDevice],
    current: Option<usize>,
    new: &[ConfigDevice],
    active: Option<usize>,
) -> CaptureApply {
    if new.is_empty() {
        return CaptureApply::Idle;
    }
    let active = active.filter(|a| *a < new.len()).unwrap_or(0);
    let Some(current) = current.filter(|c| *c < old.len()) else {
        return CaptureApply::Recreate(active);
    };
    let o = &old[current];
    let n = &new[active];
    let same_source = o.name == n.name
        || diff_sources(old, new, Some(&o.name))
            .renamed
            .iter()
            .any(|(from, to)| *from == o.name && *to == n.name);
    if same_source && same_pipeline_config(o, n) && !driver_id_changed(o, n) {
        CaptureApply::Retarget(active)
    } else {
        CaptureApply::Recreate(active)
    }
}

/// Drain an ordered command batch in one pass: an [`CaptureCommand::ApplySources`]
/// discards every [`CaptureCommand::Switch`] sent before it (those targeted the
/// old list) and replaces an earlier apply whose epoch is lower or equal
/// (newest epoch wins; equal epoch: the later command wins). Switches after
/// the kept apply are returned in order.
///
/// Story 9.2 review P: [`CaptureCommand::RetrySource`] commands are neither
/// switches nor applies — they are kept in order, independent of the
/// switch/apply folding, and returned as the third element.
pub fn latest_apply(
    cmds: Vec<CaptureCommand>,
) -> (
    Vec<(usize, u64)>,
    Option<(u64, Vec<ConfigDevice>, Option<usize>)>,
    Vec<(String, String)>,
) {
    let mut best: Option<(u64, usize, Vec<ConfigDevice>, Option<usize>)> = None; // (epoch, position, devices, active)
    let mut switches: Vec<(usize, usize, u64)> = Vec::new(); // (position, index, seq)
    let mut retries: Vec<(String, String)> = Vec::new();
    for (pos, cmd) in cmds.into_iter().enumerate() {
        match cmd {
            CaptureCommand::Switch { feed, seq } => switches.push((pos, feed, seq)),
            CaptureCommand::RetrySource { id, name } => retries.push((id, name)),
            // Taken out of the batch by the capture thread itself.
            CaptureCommand::ChangeVm { .. } => {}
            CaptureCommand::ApplySources { epoch, devices, active } => {
                let keeps = match &best {
                    Some((best_epoch, ..)) => epoch >= *best_epoch,
                    None => true,
                };
                if keeps {
                    best = Some((epoch, pos, devices, active));
                }
            }
        }
    }
    match best {
        None => (
            switches.into_iter().map(|(_, i, s)| (i, s)).collect(),
            None,
            retries,
        ),
        Some((epoch, pos, devices, active)) => (
            switches
                .into_iter()
                .filter(|(p, _, _)| *p > pos)
                .map(|(_, i, s)| (i, s))
                .collect(),
            Some((epoch, devices, active)),
            retries,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pouncelot_config::{
        CaptureFormat, GameStreamConfig, KvmConfig, SecretStoreKind, TargetResolution,
    };

    fn dev(name: &str, by_id: &str) -> ConfigDevice {
        ConfigDevice::with_defaults(name, by_id)
    }

    fn cfg(devices: Vec<ConfigDevice>) -> AppConfig {
        AppConfig { devices, ..AppConfig::default() }
    }

    fn base() -> AppConfig {
        cfg(vec![dev("PC", "/dev/v4l/by-id/a"), dev("Console", "/dev/v4l/by-id/b")])
    }

    fn assert_nothing(p: &ApplyPlan) {
        assert_eq!(p, &ApplyPlan::default());
    }

    // ---- review fixes (live sources) ----

    // T12b task A: a saved change of only `auto_control` applies live and
    // never asks for a restart, on either the live or the restart path.
    #[test]
    fn auto_control_only_change_needs_no_restart() {
        for live_sources in [true, false] {
            let mut new = base();
            new.devices[0].auto_control = true;
            let p = plan_with(&base(), &new, live_sources);
            assert!(
                p.restart_reasons.is_empty(),
                "live_sources={live_sources}: {:?}",
                p.restart_reasons
            );
            let merged = merge_live_with(&base(), &new, live_sources);
            assert!(
                merged.devices[0].auto_control,
                "live_sources={live_sources}: merged lost the new value"
            );
            // The running source's pipeline is not reconfigured by it.
            let diff = diff_sources(&base().devices, &new.devices, Some("PC"));
            assert!(!diff.active_reconfigured, "live_sources={live_sources}");
            assert!(diff.is_empty(), "live_sources={live_sources}: {diff:?}");
        }
    }

    #[test]
    fn rename_alone_applies_sources_live() {
        let mut new = base();
        new.devices[1].name = "Xbox".into();
        let p = plan_with(&base(), &new, true);
        assert!(p.live.contains(&LiveChange::Sources), "{p:?}");
        assert!(p.restart_reasons.is_empty(), "{p:?}");
        assert_eq!(merge_live_with(&base(), &new, true).devices[1].name, "Xbox");
    }

    // Review F: the password-store id is a config identifier, not a
    // capture setting. A change of only `id` must not ask for a restart,
    // on either path.
    #[test]
    fn id_only_change_needs_no_restart() {
        let mut new = base();
        new.devices[0].id = Some("stable-id".into());
        new.devices[1].id = Some("other-id".into());

        // Non-live path: `id` is copied into the merged baseline and
        // excluded from the capture-settings catch-all.
        let p = plan_with(&base(), &new, false);
        assert_nothing(&p);
        assert_eq!(
            merge_live_with(&base(), &new, false).devices[0].id.as_deref(),
            Some("stable-id")
        );

        // Live path: the source list applies as-is.
        let p = plan_with(&base(), &new, true);
        assert_nothing(&p);
    }

    #[test]
    fn new_card_audio_reason_survives_a_later_save() {
        let mut new = base();
        new.devices.push(dev("Cam", "/dev/v4l/by-id/c"));
        let p1 = plan_with(&base(), &new, true);
        assert!(p1.restart_reasons.iter().any(|r| r.contains("Cam")), "{p1:?}");
        // The running baseline after that save, then an unrelated save.
        let running = merge_live_with(&base(), &new, true);
        let mut later = new.clone();
        later.input.feed_menu_key = "F4".into();
        let p2 = plan_with(&running, &later, true);
        assert!(!p2.restart_reasons.is_empty(), "audio of the new card still needs a restart: {p2:?}");
    }

    #[test]
    fn global_audio_change_with_a_new_card_keeps_the_audio_reason() {
        let mut new = base();
        new.devices.push(dev("Cam", "/dev/v4l/by-id/c"));
        new.audio.sample_rate = 44_100;
        let p = plan_with(&base(), &new, true);
        assert!(p.restart_reasons.contains(&REASON_AUDIO.to_string()), "{p:?}");
    }

    #[test]
    fn renaming_the_first_source_keeps_its_brightness_reason() {
        let mut new = base();
        new.devices[0].name = "Desk".into();
        new.devices[0].contrast = Some(1.5);
        let p = plan_with(&base(), &new, true);
        assert!(p.restart_reasons.contains(&REASON_BRIGHTNESS_CONTRAST.to_string()), "{p:?}");
    }

    // ---- Stage A: classifier ----

    #[test]
    fn identical_configs_plan_nothing() {
        assert_nothing(&plan(&base(), &base()));
    }

    #[test]
    fn hotkeys_are_live() {
        let mut new = base();
        new.input.feed_menu_key = "F4".into();
        let p = plan(&base(), &new);
        assert_eq!(p.live, vec![LiveChange::Hotkeys]);
        assert!(p.restart_reasons.is_empty());
        let mut new = base();
        new.input.app_menu_key = "F5".into();
        new.input.settings_key = "F6".into();
        assert_eq!(plan(&base(), &new).live, vec![LiveChange::Hotkeys]);
        let mut new = base();
        new.input.fullscreen_key = "F11".into();
        let p = plan(&base(), &new);
        assert_eq!(p.live, vec![LiveChange::Hotkeys]);
        assert!(p.restart_reasons.is_empty());
    }

    #[test]
    fn input_routing_fields_are_live() {
        let mut n = base();
        n.input.numeric_keys.enabled = false;
        let mut c = base();
        c.input.cycling.next_key = "F9".into();
        let mut e = base();
        e.input.edge_detection.sensitivity = 40;
        let mut pulse = base();
        pulse.input.pulse_confirmation.duration_ms = 10;
        let mut edges = base();
        edges.input.edge_detection.trigger_action = "other".into();
        for new in [n, c, e, pulse, edges] {
            let p = plan(&base(), &new);
            assert_eq!(p.live, vec![LiveChange::InputRouting]);
            assert!(p.restart_reasons.is_empty());
        }
    }

    #[test]
    fn cursor_dot_options_are_live() {
        let mut new = base();
        new.input.cursor_dot = false;
        assert_eq!(plan(&base(), &new).live, vec![LiveChange::CursorDot]);
        let mut new = base();
        new.input.cursor_dot_in_kvm = false;
        assert_eq!(plan(&base(), &new).live, vec![LiveChange::CursorDot]);
    }

    #[test]
    fn kvm_gesture_and_hold_time_are_live() {
        let mut new = base();
        new.input.kvm_gesture = pouncelot_config::KvmGesture::HoldMouseButtons;
        let p = plan(&base(), &new);
        assert_eq!(p.live, vec![LiveChange::InputRouting]);
        assert!(p.restart_reasons.is_empty());

        let mut new = base();
        new.input.kvm_hold_seconds = 2.5;
        let p = plan(&base(), &new);
        assert_eq!(p.live, vec![LiveChange::InputRouting]);
        assert!(p.restart_reasons.is_empty());

        // An out-of-range hold time is not taken over live; it stays pending
        // (a restart reason), like every unclassified field.
        let mut new = base();
        new.input.kvm_hold_seconds = 9.0;
        let merged = merge_live_with(&base(), &new, false);
        assert_eq!(merged.input.kvm_hold_seconds, 1.0);
        assert!(!plan(&base(), &new).restart_reasons.is_empty());

        // The waiting time for a lost source behaves the same way: a value
        // inside the range is live, one outside is not taken over.
        let mut new = base();
        new.input.kvm_lost_timeout_seconds = 12.5;
        let p = plan(&base(), &new);
        assert_eq!(p.live, vec![LiveChange::InputRouting]);
        assert!(p.restart_reasons.is_empty());
        assert_eq!(merge_live_with(&base(), &new, false).input.kvm_lost_timeout_seconds, 12.5);

        let mut new = base();
        new.input.kvm_lost_timeout_seconds = 61.0;
        let merged = merge_live_with(&base(), &new, false);
        assert_eq!(merged.input.kvm_lost_timeout_seconds, 5.0);
        assert!(!plan(&base(), &new).restart_reasons.is_empty());
    }

    #[test]
    fn screenshot_directory_is_live_other_window_fields_restart() {
        let mut new = base();
        new.window.screenshot_directory = Some("/tmp/shots".into());
        let p = plan(&base(), &new);
        assert_eq!(p.live, vec![LiveChange::ScreenshotDir]);
        assert!(p.restart_reasons.is_empty());

        let mut new = base();
        new.window.show_frame_rate = true;
        let p = plan(&base(), &new);
        assert_eq!(p.live, vec![LiveChange::FrameRate]);
        assert!(p.restart_reasons.is_empty());

        for edit in [
            (|w: &mut pouncelot_config::WindowConfig| w.width = 800) as fn(&mut pouncelot_config::WindowConfig),
            |w| w.height = 600,
            |w| w.x = 5,
            |w| w.y = 5,
            |w| w.title = "t".into(),
            |w| w.monitor_index = Some(1),
            |w| w.decorationless = false,
            |w| w.transparent = true,
            |w| w.resizable = true,
        ] {
            let mut new = base();
            edit(&mut new.window);
            let p = plan(&base(), &new);
            assert!(p.live.is_empty());
            assert_eq!(p.restart_reasons, vec![REASON_WINDOW.to_string()]);
        }
    }

    #[test]
    fn first_source_toggle_window_is_live() {
        let mut running = base();
        running.devices[0].kvm = Some(KvmConfig::default());
        let mut new = running.clone();
        new.devices[0].kvm.as_mut().unwrap().toggle_window = 2.5;
        let p = plan(&running, &new);
        assert_eq!(p.live, vec![LiveChange::ToggleWindow(2.5)]);
        assert!(p.restart_reasons.is_empty());
    }

    #[test]
    fn second_source_toggle_window_is_unread_so_no_live_change_and_no_restart() {
        let mut running = base();
        running.devices[1].kvm = Some(KvmConfig::default());
        let mut new = running.clone();
        new.devices[1].kvm.as_mut().unwrap().toggle_window = 2.5;
        assert_nothing(&plan(&running, &new));
    }

    #[test]
    fn kvm_unread_fields_are_noops() {
        let mut running = base();
        running.devices[0].kvm = Some(KvmConfig::default());
        let mut new = running.clone();
        let k = new.devices[0].kvm.as_mut().unwrap();
        k.default_mode = "absolute".into();
        k.keyboard_release_delay_ms = 9;
        assert_nothing(&plan(&running, &new));
    }

    #[test]
    fn kvm_port_edit_needs_restart_naming_the_source() {
        let mut running = base();
        running.devices[0].kvm = Some(KvmConfig::default());
        for edit in [
            (|k: &mut KvmConfig| k.enabled = true) as fn(&mut KvmConfig),
            |k| k.serial_port = Some("/dev/ttyUSB0".into()),
            |k| k.baud_rate = 115200,
        ] {
            let mut new = running.clone();
            edit(new.devices[0].kvm.as_mut().unwrap());
            let p = plan(&running, &new);
            assert!(p.live.is_empty());
            assert_eq!(p.restart_reasons, vec!["Serial port of \"PC\"".to_string()]);
        }
        // Adding a KVM block to a source that had none is a port change too.
        let mut new = base();
        new.devices[0].kvm = Some(KvmConfig::default());
        assert_eq!(plan(&base(), &new).restart_reasons, vec!["Serial port of \"PC\"".to_string()]);
    }

    #[test]
    fn colour_settings_are_live_per_source() {
        let mut new = base();
        new.devices[1].yuv_color_matrix = YuvColorMatrix::Bt709;
        new.devices[1].yuv_color_range = YuvColorRange::Limited;
        // Colour alone is a live change; the source list (and its capture
        // pipelines) is untouched, so no Sources entry.
        let p = plan(&base(), &new);
        assert_eq!(p.live, vec![LiveChange::ColorSettings]);
        assert!(p.restart_reasons.is_empty());
    }

    #[test]
    fn brightness_contrast_of_first_source_restarts_others_are_unread() {
        let mut new = base();
        new.devices[0].brightness_offset = Some(0.1);
        assert_eq!(plan(&base(), &new).restart_reasons, vec![REASON_BRIGHTNESS_CONTRAST.to_string()]);
        let mut new = base();
        new.devices[0].contrast = Some(1.2);
        assert_eq!(plan(&base(), &new).restart_reasons, vec![REASON_BRIGHTNESS_CONTRAST.to_string()]);
        let mut new = base();
        new.devices[1].brightness_offset = Some(0.1);
        new.devices[1].contrast = Some(1.2);
        assert_nothing(&plan(&base(), &new));
    }

    #[test]
    fn capture_edits_restart_naming_the_source() {
        for edit in [
            (|d: &mut ConfigDevice| d.by_id = "/dev/v4l/by-id/z".into()) as fn(&mut ConfigDevice),
            |d| d.video_node = Some("/dev/video9".into()),
            |d| d.preferred_format = Some(pouncelot_config::CaptureFormat::MJPG),
            |d| d.target_fps = Some(30),
            |d| d.target_resolution = Some("1280x720".parse().unwrap()),
            |d| d.controls = Some(pouncelot_config::V4l2Controls { brightness: Some(3), ..Default::default() }),
            |d| d.gamestream = Some(GameStreamConfig { host: "h".into(), ..Default::default() }),
        ] {
            let mut new = base();
            edit(&mut new.devices[1]);
            // Restart path (live sources disabled).
            let p = plan_with(&base(), &new, false);
            assert!(p.live.is_empty());
            assert_eq!(p.restart_reasons, vec!["capture settings of \"Console\"".to_string()]);
        }
    }

    #[test]
    fn audio_edits_restart() {
        let mut new = base();
        new.audio.sample_rate = 44_100;
        assert_eq!(plan(&base(), &new).restart_reasons, vec![REASON_AUDIO.to_string()]);
        let mut new = base();
        new.devices[0].audio_enabled = Some(false);
        assert_eq!(plan(&base(), &new).restart_reasons, vec![REASON_AUDIO.to_string()]);
        let mut new = base();
        new.devices[0].audio_input_device = Some("hw:1".into());
        new.audio.channels = 1;
        // one label for both
        assert_eq!(plan(&base(), &new).restart_reasons, vec![REASON_AUDIO.to_string()]);
    }

    #[test]
    fn pipeline_and_monitor_restart() {
        let mut new = base();
        new.pipeline.fps = 30;
        assert_eq!(plan(&base(), &new).restart_reasons, vec![REASON_PIPELINE.to_string()]);
        let mut new = base();
        new.monitor.poll_interval_ms = 5000;
        assert_eq!(plan(&base(), &new).restart_reasons, vec![REASON_MONITOR.to_string()]);
    }

    #[test]
    fn state_section_is_a_noop() {
        let mut new = base();
        new.state = Some(pouncelot_config::State { active_feed: Some(1) });
        assert_nothing(&plan(&base(), &new));
    }

    #[test]
    fn source_list_changes_restart_with_explicit_reason() {
        // add
        let mut add = base();
        add.devices.push(dev("New", "/dev/v4l/by-id/c"));
        // remove
        let mut remove = base();
        remove.devices.pop();
        // reorder
        let mut reorder = base();
        reorder.devices.reverse();
        // disable
        let mut disable = base();
        disable.devices[1].enabled = false;
        // rename
        let mut rename = base();
        rename.devices[0].name = "Gaming PC".into();
        for new in [add, remove, reorder, disable, rename] {
            // Restart path (live sources disabled).
            let p = plan_with(&base(), &new, false);
            assert_eq!(p.restart_reasons, vec![REASON_SOURCES.to_string()]);
        }
    }

    #[test]
    fn enabling_a_disabled_source_restarts() {
        let mut running = base();
        running.devices[1].enabled = false;
        // Restart path (live sources disabled).
        let p = plan_with(&running, &base(), false);
        assert_eq!(p.restart_reasons, vec![REASON_SOURCES.to_string()]);
    }

    #[test]
    fn editing_a_disabled_source_is_a_pure_config_change() {
        let mut running = base();
        running.devices[1].enabled = false;
        let mut new = running.clone();
        new.devices[1].by_id = "/dev/v4l/by-id/changed".into();
        new.devices[1].target_fps = Some(24);
        new.devices[1].kvm = Some(KvmConfig { enabled: true, ..KvmConfig::default() });
        assert_nothing(&plan(&running, &new));
        // Adding or removing an already-disabled source does not matter either.
        let mut new = running.clone();
        new.devices.push({
            let mut d = dev("Spare", "/dev/v4l/by-id/s");
            d.enabled = false;
            d
        });
        assert_nothing(&plan(&running, &new));
        let mut new = running.clone();
        new.devices.pop();
        assert_nothing(&plan(&running, &new));
    }

    #[test]
    fn live_and_restart_changes_in_one_save_are_both_reported() {
        let mut new = base();
        new.input.feed_menu_key = "F4".into();
        new.window.width = 800;
        new.pipeline.fps = 30;
        let p = plan(&base(), &new);
        assert_eq!(p.live, vec![LiveChange::Hotkeys]);
        assert_eq!(p.restart_reasons, vec![REASON_WINDOW.to_string(), REASON_PIPELINE.to_string()]);
    }

    #[test]
    fn restart_reasons_persist_across_saves_via_merged_baseline() {
        let running0 = base();
        // Save 1: window width (restart) + hotkey (live).
        let mut save1 = base();
        save1.window.width = 800;
        save1.input.feed_menu_key = "F4".into();
        let p1 = plan(&running0, &save1);
        assert_eq!(p1.restart_reasons, vec![REASON_WINDOW.to_string()]);
        let running1 = merge_live(&running0, &save1);
        // The live field was adopted, the restart-only one was not.
        assert_eq!(running1.input.feed_menu_key, "F4");
        assert_eq!(running1.window.width, running0.window.width);

        // Save 2: only a hotkey change. The window reason must persist.
        let mut save2 = save1.clone();
        save2.input.app_menu_key = "F5".into();
        let p2 = plan(&running1, &save2);
        assert_eq!(p2.live, vec![LiveChange::Hotkeys]);
        assert_eq!(p2.restart_reasons, vec![REASON_WINDOW.to_string()]);
        let running2 = merge_live(&running1, &save2);

        // Save 3: reverting the width clears the reason.
        let mut save3 = save2.clone();
        save3.window.width = running0.window.width;
        assert!(plan(&running2, &save3).restart_reasons.is_empty());
    }

    #[test]
    fn merged_baseline_keeps_running_source_order_after_a_source_change() {
        let running = base();
        let mut save = base();
        save.devices.reverse();
        save.devices[0].yuv_color_matrix = YuvColorMatrix::Bt709; // "Console"
        // Restart path (live sources disabled).
        let p = plan_with(&running, &save, false);
        assert_eq!(p.restart_reasons, vec![REASON_SOURCES.to_string()]);
        // Colour is applied by name even though the list order is pending.
        assert_eq!(p.live, vec![LiveChange::ColorSettings]);
        let merged = merge_live_with(&running, &save, false);
        let names: Vec<_> = merged.devices.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, vec!["PC", "Console"]);
        assert_eq!(merged.devices[1].yuv_color_matrix, YuvColorMatrix::Bt709);
        // A later unrelated save still reports the pending source change.
        let mut next = save.clone();
        next.input.cursor_dot = false;
        assert_eq!(
            plan_with(&merged, &next, false).restart_reasons,
            vec![REASON_SOURCES.to_string()]
        );
    }

    #[test]
    fn restart_reasons_are_deduplicated_and_stable() {
        let mut new = base();
        new.devices[0].audio_enabled = Some(false);
        new.devices[1].audio_enabled = Some(false);
        new.audio.channels = 1;
        let p = plan(&base(), &new);
        assert_eq!(p.restart_reasons, vec![REASON_AUDIO.to_string()]);
    }

    // ---- live source changes ----

    fn kvm_card(name: &str, by_id: &str) -> ConfigDevice {
        let mut d = dev(name, by_id);
        d.kvm = Some(KvmConfig {
            enabled: true,
            serial_port: Some("/dev/ttyUSB0".into()),
            ..KvmConfig::default()
        });
        d
    }

    #[test]
    fn add_see_only_card_is_live_sources_with_audio_restart_reason() {
        let mut new = base();
        new.devices.push(dev("New", "/dev/v4l/by-id/c"));
        let p = plan_with(&base(), &new, true);
        assert!(p.live.contains(&LiveChange::Sources));
        assert!(!p.restart_reasons.contains(&REASON_SOURCES.to_string()));
        assert_eq!(p.restart_reasons, vec!["audio for new source \"New\"".to_string()]);
        // The merged baseline adopts the new list.
        let merged = merge_live_with(&base(), &new, true);
        let names: Vec<_> = merged.devices.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, vec!["PC", "Console", "New"]);

        // Restart path unchanged.
        let p = plan_with(&base(), &new, false);
        assert!(p.live.is_empty());
        assert_eq!(p.restart_reasons, vec![REASON_SOURCES.to_string()]);
    }

    #[test]
    fn add_gamestream_feed_or_muted_card_has_no_audio_reason() {
        let mut new = base();
        new.devices.push(gs("Remote", "10.0.0.9", 47989));
        let p = plan_with(&base(), &new, true);
        assert!(p.live.contains(&LiveChange::Sources));
        assert!(p.restart_reasons.is_empty(), "network feed: no audio reason");

        let mut new = base();
        let mut muted = dev("Muted", "/dev/v4l/by-id/m");
        muted.audio_enabled = Some(false);
        new.devices.push(muted);
        let p = plan_with(&base(), &new, true);
        assert!(p.restart_reasons.is_empty(), "audio disabled on the new card");
    }

    #[test]
    fn remove_reorder_disable_are_live_sources_without_restart() {
        // (The colour comparison is positional, so list membership/order
        // changes also carry a ColorSettings entry; harmless — the window
        // rebuilds its per-device vectors from the merged config.)
        let mut remove = base();
        remove.devices.pop();
        let p = plan_with(&base(), &remove, true);
        assert!(p.live.contains(&LiveChange::Sources));
        assert!(p.restart_reasons.is_empty());

        let mut reorder = base();
        reorder.devices.reverse();
        let p = plan_with(&base(), &reorder, true);
        assert!(p.live.contains(&LiveChange::Sources));
        assert!(p.restart_reasons.is_empty());

        let mut disable = base();
        disable.devices[1].enabled = false;
        let p = plan_with(&base(), &disable, true);
        assert!(p.live.contains(&LiveChange::Sources));
        assert!(p.restart_reasons.is_empty());

        // Re-enabling a disabled source is an addition: live, but the card's
        // audio still needs a restart.
        let mut running = base();
        running.devices[1].enabled = false;
        let p = plan_with(&running, &base(), true);
        assert!(p.live.contains(&LiveChange::Sources));
        assert_eq!(p.restart_reasons, vec!["audio for new source \"Console\"".to_string()]);
    }

    #[test]
    fn serial_kvm_add_or_remove_still_restarts() {
        let mut running = base();
        running.devices.push(kvm_card("KvmCard", "/dev/v4l/by-id/k"));

        // Add: not live, REASON_SOURCES as before.
        let mut new = base();
        new.devices.push(kvm_card("KvmCard", "/dev/v4l/by-id/k"));
        let p = plan_with(&base(), &new, true);
        assert!(!p.live.contains(&LiveChange::Sources));
        assert_eq!(p.restart_reasons, vec![REASON_SOURCES.to_string()]);

        // Remove: not live either.
        let p = plan_with(&running, &base(), true);
        assert!(!p.live.contains(&LiveChange::Sources));
        assert!(p.restart_reasons.contains(&REASON_SOURCES.to_string()));
    }

    #[test]
    fn capture_setting_edit_of_kept_source_is_live() {
        let mut new = base();
        new.devices[1].target_resolution = Some("1280x720".parse().unwrap());
        let p = plan_with(&base(), &new, true);
        assert_eq!(p.live, vec![LiveChange::Sources]);
        assert!(
            !p.restart_reasons.iter().any(|r| r.starts_with("capture settings")),
            "got {:?}",
            p.restart_reasons
        );
        assert!(p.restart_reasons.is_empty());
    }

    #[test]
    fn contrast_edit_with_reorder_keeps_reason_and_running_value() {
        let mut running = base();
        running.devices[0].contrast = Some(1.0);
        let mut new = base();
        new.devices.reverse();
        new.devices[1].contrast = Some(1.5); // "PC" after the reorder
        let p = plan_with(&running, &new, true);
        assert!(p.live.contains(&LiveChange::Sources));
        assert_eq!(p.restart_reasons, vec![REASON_BRIGHTNESS_CONTRAST.to_string()]);
        // The merged baseline keeps the running (baked-in) contrast.
        let merged = merge_live_with(&running, &new, true);
        let pc = merged.devices.iter().find(|d| d.name == "PC").unwrap();
        assert_eq!(pc.contrast, Some(1.0));
    }

    // ---- exhaustive guards: a new config field must be classified here ----

    #[test]
    fn every_app_config_section_is_classified() {
        // Fails to compile when a section is added to AppConfig.
        let AppConfig { devices: _, window: _, input: _, pipeline: _, audio: _, monitor: _, secrets: _, state: _ } =
            AppConfig::default();
    }

    #[test]
    fn every_input_field_is_classified() {
        // Fails to compile when InputConfig grows; then add the field to
        // `merge_live` (if it is read at use) or leave it restart-only and
        // extend this list.
        let pouncelot_config::InputConfig {
            numeric_keys: _, cycling: _, edge_detection: _, pulse_confirmation: _,
            feed_menu_key: _, app_menu_key: _, settings_key: _, cursor_dot: _, cursor_dot_in_kvm: _,
            kvm_gesture: _, kvm_hold_seconds: _, kvm_lost_timeout_seconds: _, fullscreen_key: _,
        } = pouncelot_config::InputConfig::default();
    }

    #[test]
    fn every_window_field_is_classified() {
        let pouncelot_config::WindowConfig {
            title: _, width: _, height: _, x: _, y: _, monitor_index: _, decorationless: _,
            transparent: _, resizable: _, screenshot_directory: _, show_frame_rate: _,
        } = pouncelot_config::WindowConfig::default();
    }

    #[test]
    fn every_device_field_is_classified() {
        let ConfigDevice {
            name: _, id: _, enabled: _, auto_control: _, by_id: _, video_node: _, yuv_color_range: _,
            yuv_color_matrix: _, brightness_offset: _, contrast: _, preferred_format: _,
            target_resolution: _, target_fps: _, audio_enabled: _, audio_input_device: _,
            controls: _, kvm: _, gamestream: _, vnc: _, spice: _, rdp: _, unknown: _,
        } = dev("x", "y");
    }

    #[test]
    fn every_kvm_field_is_classified() {
        let KvmConfig {
            enabled: _, serial_port: _, baud_rate: _, toggle_window: _, default_mode: _,
            keyboard_release_delay_ms: _,
        } = KvmConfig::default();
    }

    #[test]
    fn unlisted_pipeline_audio_monitor_fields_default_to_restart() {
        // Each top-level section other than input/window/state/devices is
        // wholly restart-only: any field change in it must be reported.
        let mut new = base();
        new.pipeline.buffer_count = 8;
        assert!(!plan(&base(), &new).restart_reasons.is_empty());
        let mut new = base();
        new.pipeline.latency_target_ms = 30;
        assert!(!plan(&base(), &new).restart_reasons.is_empty());
        let mut new = base();
        new.audio.output_device = Some("x".into());
        assert!(!plan(&base(), &new).restart_reasons.is_empty());
        let mut new = base();
        new.audio.enabled = false;
        assert!(!plan(&base(), &new).restart_reasons.is_empty());
        let mut new = base();
        new.audio.per_device.insert("PC".into(), Default::default());
        assert!(!plan(&base(), &new).restart_reasons.is_empty());
        // Story 9.4: the secrets section is restart-only too. Story 9.2
        // review L gave it its own reason instead of the generic backstop.
        let mut new = base();
        new.secrets.store = SecretStoreKind::File;
        assert_eq!(
            plan(&base(), &new).restart_reasons,
            vec![REASON_PASSWORD_STORE.to_string()]
        );
    }

    #[test]
    fn password_store_reason_lists_alongside_others() {
        // Story 9.2 review L: the backstop only fires when no reason is
        // listed yet, so a secrets change alongside another one used to be
        // invisible — now both are listed.
        let mut new = base();
        new.secrets.store = SecretStoreKind::File;
        new.window.width = 800;
        let p = plan(&base(), &new);
        assert!(
            p.restart_reasons.contains(&REASON_PASSWORD_STORE.to_string()),
            "got: {:?}",
            p.restart_reasons
        );
        assert!(p.restart_reasons.contains(&REASON_WINDOW.to_string()));
    }

    // ---- Stage B1: diff_sources ----

    fn gs(name: &str, host: &str, port: u16) -> ConfigDevice {
        let mut d = dev(name, "");
        d.gamestream = Some(GameStreamConfig { host: host.into(), port, ..GameStreamConfig::default() });
        d
    }

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn diff_identical_lists_is_empty() {
        let l = base().devices;
        let d = diff_sources(&l, &l, Some("PC"));
        assert!(d.is_empty());
        assert_eq!(d.old, names(&["PC", "Console"]));
        assert_eq!(d.new, d.old);
    }

    #[test]
    fn diff_added_and_removed() {
        let old = base().devices;
        let mut new = base().devices;
        new.push(dev("Third", "/dev/v4l/by-id/c"));
        let d = diff_sources(&old, &new, Some("PC"));
        assert_eq!(d.added, names(&["Third"]));
        assert!(d.removed.is_empty() && d.renamed.is_empty() && !d.reordered);

        let d = diff_sources(&new, &old, Some("PC"));
        assert_eq!(d.removed, names(&["Third"]));
        assert!(d.added.is_empty());
    }

    #[test]
    fn diff_reorder() {
        let old = base().devices;
        let mut new = base().devices;
        new.reverse();
        let d = diff_sources(&old, &new, Some("PC"));
        assert!(d.reordered);
        assert!(d.added.is_empty() && d.removed.is_empty());
        assert!(!d.is_empty());
    }

    #[test]
    fn diff_add_in_front_is_not_a_reorder() {
        let old = base().devices;
        let mut new = base().devices;
        new.insert(0, dev("Front", "/dev/v4l/by-id/f"));
        let d = diff_sources(&old, &new, None);
        assert_eq!(d.added, names(&["Front"]));
        assert!(!d.reordered);
    }

    #[test]
    fn diff_remove_does_not_count_as_reorder() {
        let old = vec![dev("A", "a"), dev("B", "b"), dev("C", "c")];
        let new = vec![dev("A", "a"), dev("C", "c")];
        let d = diff_sources(&old, &new, None);
        assert_eq!(d.removed, names(&["B"]));
        assert!(!d.reordered);
    }

    #[test]
    fn diff_rename_by_by_id() {
        let old = base().devices;
        let mut new = base().devices;
        new[0].name = "Gaming PC".into();
        let d = diff_sources(&old, &new, Some("PC"));
        assert_eq!(d.renamed, vec![("PC".to_string(), "Gaming PC".to_string())]);
        assert!(d.added.is_empty() && d.removed.is_empty() && !d.reordered);
        assert!(!d.active_reconfigured, "a pure rename keeps the capture");
    }

    #[test]
    fn diff_rename_by_gamestream_host_and_port() {
        let old = vec![gs("Remote", "10.0.0.5", 47989)];
        let new = vec![gs("Remote PC", "10.0.0.5", 47989)];
        let d = diff_sources(&old, &new, Some("Remote"));
        assert_eq!(d.renamed, vec![("Remote".to_string(), "Remote PC".to_string())]);
        assert!(d.added.is_empty() && d.removed.is_empty());
        // Different host: remove + add, not a rename.
        let new = vec![gs("Remote PC", "10.0.0.6", 47989)];
        let d = diff_sources(&old, &new, Some("Remote"));
        assert!(d.renamed.is_empty());
        assert_eq!(d.removed, names(&["Remote"]));
        assert_eq!(d.added, names(&["Remote PC"]));
        // Empty host never pairs.
        let d = diff_sources(&[gs("A", "", 1)], &[gs("B", "", 1)], None);
        assert!(d.renamed.is_empty());
    }

    #[test]
    fn diff_empty_by_id_never_pairs_a_rename() {
        let d = diff_sources(&[dev("A", "")], &[dev("B", "")], None);
        assert!(d.renamed.is_empty());
        assert_eq!(d.removed, names(&["A"]));
        assert_eq!(d.added, names(&["B"]));
    }

    #[test]
    fn diff_rename_plus_reorder() {
        let old = vec![dev("A", "a"), dev("B", "b")];
        let new = vec![dev("B2", "b"), dev("A", "a")];
        let d = diff_sources(&old, &new, None);
        assert_eq!(d.renamed, vec![("B".to_string(), "B2".to_string())]);
        assert!(d.reordered);
    }

    #[test]
    fn diff_ignores_disabled_sources() {
        let mut old = base().devices;
        old[1].enabled = false;
        let new = vec![base().devices.remove(0)];
        assert!(diff_sources(&old, &new, Some("PC")).is_empty());
        // Enabling it again is an addition.
        let d = diff_sources(&old, &base().devices, Some("PC"));
        assert_eq!(d.added, names(&["Console"]));
    }

    #[test]
    fn diff_active_reconfigured() {
        let old = base().devices;
        // Capture edit on the active source.
        let mut new = base().devices;
        new[0].target_fps = Some(30);
        assert!(diff_sources(&old, &new, Some("PC")).active_reconfigured);
        // The same edit on a non-active source does not flag.
        assert!(!diff_sources(&old, &new, Some("Console")).active_reconfigured);
        // Colour/KVM/audio/brightness edits do not rebuild the pipeline.
        let mut new = base().devices;
        new[0].yuv_color_matrix = YuvColorMatrix::Bt709;
        new[0].kvm = Some(KvmConfig::default());
        new[0].audio_enabled = Some(false);
        new[0].brightness_offset = Some(0.2);
        assert!(!diff_sources(&old, &new, Some("PC")).active_reconfigured);
        // Removed active: reported as removed, not reconfigured.
        let d = diff_sources(&old, &old[1..], Some("PC"));
        assert!(!d.active_reconfigured);
        assert_eq!(d.removed, names(&["PC"]));
        // Unknown active name.
        assert!(!diff_sources(&old, &new, None).active_reconfigured);
        // Renamed and edited active source.
        let mut new = base().devices;
        new[0].name = "PC2".into();
        new[0].target_fps = Some(30);
        let d = diff_sources(&old, &new, Some("PC"));
        assert_eq!(d.renamed.len(), 1);
        assert!(d.active_reconfigured);
    }

    #[test]
    fn same_pipeline_config_ignores_non_pipeline_fields() {
        let a = dev("A", "a");
        let mut b = a.clone();
        b.name = "other".into();
        b.yuv_color_range = YuvColorRange::Limited;
        b.audio_input_device = Some("x".into());
        assert!(same_pipeline_config(&a, &b));
        b.target_fps = Some(1);
        assert!(!same_pipeline_config(&a, &b));
    }

    // Saving Settings with KVM switched on or off for a running SPICE source
    // applies at once; for a VNC source it still asks for a restart.
    #[test]
    fn switching_kvm_of_a_spice_source_applies_live() {
        let with = |spice: bool, on: Option<bool>| {
            let mut c = base();
            let mut d = dev("VM", "");
            if spice {
                d.spice = Some(pouncelot_config::SpiceConfig { host: "vm".into(), ..Default::default() });
            } else {
                d.vnc = Some(pouncelot_config::VncConfig { host: "vm".into(), ..Default::default() });
            }
            d.kvm = on.map(|enabled| KvmConfig { enabled, ..Default::default() });
            c.devices.push(d);
            c
        };
        for (from, to) in [(None, Some(true)), (Some(false), Some(true)), (Some(true), Some(false))] {
            let (running, new) = (with(true, from), with(true, to));
            let p = plan_with(&running, &new, true);
            assert_eq!(p.live, vec![LiveChange::Sources], "{from:?} → {to:?}");
            assert!(p.restart_reasons.is_empty(), "{:?}", p.restart_reasons);
            let merged = merge_live_with(&running, &new, true);
            assert_eq!(merged.devices, new.devices, "{from:?} → {to:?}");

            let p = plan_with(&with(false, from), &with(false, to), true);
            assert_eq!(p.restart_reasons, vec!["Serial port of \"VM\"".to_string()]);
        }
        // Another KVM field changed along with the switch: a restart, as
        // when it changes alone.
        let mut new = with(true, Some(false));
        if let Some(kvm) = new.devices.last_mut().and_then(|d| d.kvm.as_mut()) {
            kvm.baud_rate += 1;
        }
        let p = plan_with(&with(true, Some(true)), &new, true);
        assert!(!p.restart_reasons.is_empty());
        // A field that is live by itself does not get in the way.
        for (window, live) in [(2.5, true), (-1.0, false)] {
            let mut new = with(true, Some(false));
            if let Some(kvm) = new.devices.last_mut().and_then(|d| d.kvm.as_mut()) {
                kvm.toggle_window = window;
            }
            let p = plan_with(&with(true, Some(true)), &new, true);
            assert_eq!(p.live.contains(&LiveChange::Sources), live, "{window}");
        }
    }

    // Story 10.5 task 5b: a SPICE source's KVM on/off state decides how
    // its session is opened, so it counts as a pipeline change; every other
    // KVM field — and KVM on any other kind — stays ignored.
    #[test]
    fn spice_kvm_on_off_is_a_pipeline_change_but_other_kvm_fields_are_not() {
        fn spice(kvm: Option<KvmConfig>) -> ConfigDevice {
            let mut d = dev("VM", "");
            d.spice = Some(pouncelot_config::SpiceConfig { host: "vm".into(), ..Default::default() });
            d.kvm = kvm;
            d
        }
        fn vnc(kvm: Option<KvmConfig>) -> ConfigDevice {
            let mut d = dev("Mac", "");
            d.vnc = Some(pouncelot_config::VncConfig { host: "mac".into(), ..Default::default() });
            d.kvm = kvm;
            d
        }
        fn kvm_on() -> KvmConfig {
            KvmConfig { enabled: true, ..Default::default() }
        }
        // (running, saved, runtime list changed?, capture-thread step)
        let cases = [
            // SPICE KVM off→on: the session opens differently — recreate.
            (spice(None), spice(Some(kvm_on())), true, CaptureApply::Recreate(0)),
            // SPICE toggle_window alone: not a pipeline field — retarget.
            (
                spice(Some(kvm_on())),
                spice(Some(KvmConfig { enabled: true, toggle_window: 2.5, ..Default::default() })),
                false,
                CaptureApply::Retarget(0),
            ),
            // The same KVM change on a VNC source stays ignored — retarget.
            (vnc(None), vnc(Some(kvm_on())), false, CaptureApply::Retarget(0)),
        ];
        for (old_dev, new_dev, list_changed, step) in cases {
            let what = format!("{} → {}", old_dev.name, new_dev.name);
            let (old, new) = (cfg(vec![old_dev]), cfg(vec![new_dev]));
            assert_eq!(runtime_list_changed(&old, &new), list_changed);
            assert_eq!(
                plan_capture_apply(&old.devices, Some(0), &new.devices, Some(0)),
                step,
                "{what}"
            );
        }
    }

    #[test]
    fn same_endpoint_spice_table() {
        fn incus(remote: &str, project: &str, instance: &str) -> ConfigDevice {
            let mut d = dev("I", "");
            d.spice = Some(pouncelot_config::SpiceConfig {
                incus: Some(pouncelot_config::SpiceIncusConfig {
                    remote: remote.into(),
                    project: project.into(),
                    instance: instance.into(),
                }),
                ..Default::default()
            });
            d
        }
        let vm = incus("lab", "default", "vm");
        assert!(same_endpoint(&vm, &incus("lab", "default", "vm")));
        for other in [incus("x", "default", "vm"), incus("lab", "x", "vm"), incus("lab", "default", "x")] {
            assert!(!same_endpoint(&vm, &other));
        }
        // An Incus VM is a network feed with no address to check.
        assert_eq!(feed_info(&vm).kind, FeedKind::Network { address: None, codec: None });

        fn spice(host: &str, port: Option<u16>, tls_port: Option<u16>) -> ConfigDevice {
            let mut d = dev("S", "");
            d.spice = Some(pouncelot_config::SpiceConfig {
                host: host.into(),
                port,
                tls_port,
                ..Default::default()
            });
            d
        }
        let a = spice("192.0.2.9", Some(5900), None);
        assert!(!same_endpoint(&a, &vm) && !same_endpoint(&vm, &a));
        // Equal SPICE sources: same host and both ports.
        assert!(same_endpoint(&a, &spice("192.0.2.9", Some(5900), None)));
        // Different port, tls_port or host — and an empty host — differ.
        assert!(!same_endpoint(&a, &spice("192.0.2.9", Some(5901), None)));
        assert!(!same_endpoint(&spice("h", None, Some(5901)), &spice("h", None, Some(5902))));
        assert!(!same_endpoint(&a, &spice("192.0.2.10", Some(5900), None)));
        assert!(!same_endpoint(&spice("", Some(5900), None), &spice("", Some(5900), None)));
        // SPICE against VNC on the same address: never the same source.
        let mut v = dev("V", "");
        v.vnc = Some(pouncelot_config::VncConfig {
            host: "192.0.2.9".into(),
            port: 5900,
            ..Default::default()
        });
        assert!(!same_endpoint(&a, &v));
        assert!(!same_endpoint(&v, &a));
    }

    #[test]
    fn feed_helpers_match_the_old_main_versions() {
        let (m, r) = feed_color_override(&gs("G", "h", 1));
        assert_eq!((m, r), (YuvColorMatrix::Bt709, YuvColorRange::Limited));
        let mut d = dev("C", "x");
        d.yuv_color_matrix = YuvColorMatrix::Bt709;
        assert_eq!(feed_color_override(&d), (YuvColorMatrix::Bt709, YuvColorRange::Full));
        assert_eq!(feed_info(&d).kind, FeedKind::Capture);
        let mut g = gs("G", "host", 47989);
        g.gamestream.as_mut().unwrap().codec = pouncelot_config::GameStreamCodec::Hevc;
        match feed_info(&g).kind {
            FeedKind::Network { address, codec } => {
                let (host, port) = address.expect("a GameStream feed has an address");
                assert_eq!((host.as_str(), port, codec.as_deref()), ("host", 47989, Some("HEVC")));
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn runtime_devices_keeps_enabled_in_order() {
        let mut c = base();
        c.devices[0].enabled = false;
        c.devices.push(dev("Z", "z"));
        let names: Vec<_> = runtime_devices(&c).iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, vec!["Console", "Z"]);
    }

    // ---- Stage B2: capture-thread protocol ----

    fn apply(epoch: u64, devices: Vec<ConfigDevice>, active: Option<usize>) -> CaptureCommand {
        CaptureCommand::ApplySources { epoch, devices, active }
    }

    #[test]
    fn capture_apply_empty_new_list_is_idle() {
        let old = base().devices;
        assert_eq!(plan_capture_apply(&old, Some(0), &[], None), CaptureApply::Idle);
        assert_eq!(plan_capture_apply(&[], None, &[], Some(3)), CaptureApply::Idle);
    }

    #[test]
    fn capture_apply_idle_or_stale_current_recreates() {
        let new = base().devices;
        // Thread was idle.
        assert_eq!(plan_capture_apply(&[], None, &new, Some(1)), CaptureApply::Recreate(1));
        // `current` out of range behaves like idle.
        assert_eq!(plan_capture_apply(&new, Some(5), &new, Some(0)), CaptureApply::Recreate(0));
    }

    /// A first saved password gives the source an id. Whether the source is
    /// on screen or not, the capture thread has to learn it.
    #[test]
    fn a_new_id_reaches_the_capture_thread_for_driver_sources_only() {
        let mut spice = dev("VM", "");
        spice.spice = Some(pouncelot_config::SpiceConfig { host: "vm".into(), ..Default::default() });
        let mut vnc = dev("Mac", "");
        vnc.vnc = Some(pouncelot_config::VncConfig { host: "mac".into(), ..Default::default() });
        for (source, starts_again) in [(spice, true), (vnc, true), (dev("Card", "a"), false)] {
            let mut with_id = source.clone();
            with_id.ensure_id();
            let (old, new) = (cfg(vec![dev("PC", "p"), source]), cfg(vec![dev("PC", "p"), with_id]));
            assert_eq!(runtime_list_changed(&old, &new), starts_again);
            let step = plan_capture_apply(&old.devices, Some(1), &new.devices, Some(1));
            assert_eq!(step == CaptureApply::Recreate(1), starts_again, "{step:?}");
            // Another source on screen goes on undisturbed.
            assert_eq!(
                plan_capture_apply(&old.devices, Some(0), &new.devices, Some(0)),
                CaptureApply::Retarget(0)
            );
        }
    }

    #[test]
    fn capture_apply_reorder_only_retargets() {
        let old = vec![dev("PC", "a"), dev("Console", "b"), dev("Third", "c")];
        let mut new = old.clone();
        new.reverse(); // PC moved from index 0 to 2
        assert_eq!(plan_capture_apply(&old, Some(0), &new, Some(2)), CaptureApply::Retarget(2));
    }

    #[test]
    fn capture_apply_rename_with_same_config_retargets() {
        let old = vec![dev("PC", "/dev/v4l/by-id/a"), dev("Console", "/dev/v4l/by-id/b")];
        let new = vec![dev("PC v2", "/dev/v4l/by-id/a"), dev("Console", "/dev/v4l/by-id/b")];
        assert_eq!(plan_capture_apply(&old, Some(0), &new, Some(0)), CaptureApply::Retarget(0));

        // Rename that also moves the source to another index.
        let new2 = vec![dev("Console", "/dev/v4l/by-id/b"), dev("PC v2", "/dev/v4l/by-id/a")];
        assert_eq!(plan_capture_apply(&old, Some(0), &new2, Some(1)), CaptureApply::Retarget(1));
    }

    #[test]
    fn capture_apply_active_removed_recreates() {
        let old = vec![dev("PC", "a"), dev("Console", "b")];
        // Active source gone; the replacement list has a different source at 0.
        let new = vec![dev("Third", "c")];
        assert_eq!(plan_capture_apply(&old, Some(0), &new, Some(0)), CaptureApply::Recreate(0));
        // Active index None falls back to 0, which is a different source → recreate.
        assert_eq!(plan_capture_apply(&old, Some(0), &new, None), CaptureApply::Recreate(0));
        // Active survives at a new index with an unchanged pipeline → retarget.
        let new2 = vec![dev("Console", "b")];
        assert_eq!(plan_capture_apply(&old, Some(1), &new2, Some(0)), CaptureApply::Retarget(0));
    }

    #[test]
    fn capture_apply_active_reconfigured_recreates() {
        let old = base().devices;
        // Resolution changed.
        let mut new = base().devices;
        new[0].target_resolution = Some(TargetResolution { width: 1280, height: 720 });
        assert_eq!(plan_capture_apply(&old, Some(0), &new, Some(0)), CaptureApply::Recreate(0));
        // Capture format changed.
        let mut new2 = base().devices;
        new2[0].preferred_format = Some(CaptureFormat::MJPG);
        assert_eq!(plan_capture_apply(&old, Some(0), &new2, Some(0)), CaptureApply::Recreate(0));
    }

    #[test]
    fn capture_apply_none_or_oob_active_defaults_to_zero() {
        let old = vec![dev("PC", "a")];
        let new = vec![dev("PC", "a"), dev("Console", "b")];
        assert_eq!(plan_capture_apply(&old, Some(0), &new, None), CaptureApply::Retarget(0));
        // Out-of-range active is treated as 0 (same source here → retarget).
        assert_eq!(plan_capture_apply(&old, Some(0), &new, Some(7)), CaptureApply::Retarget(0));
    }

    #[test]
    fn latest_apply_switches_before_the_apply_are_dropped() {
        let d = vec![dev("PC", "a")];
        let cmds = vec![
            CaptureCommand::Switch { feed: 1, seq: 10 },
            apply(1, d.clone(), Some(0)),
            CaptureCommand::Switch { feed: 2, seq: 11 },
        ];
        let (switches, kept, retries) = latest_apply(cmds);
        assert_eq!(switches, vec![(2, 11)]);
        assert_eq!(kept, Some((1, d, Some(0))));
        assert!(retries.is_empty());
    }

    #[test]
    fn latest_apply_newest_epoch_wins() {
        let d1 = vec![dev("PC", "a")];
        let d2 = vec![dev("PC", "a"), dev("Console", "b")];
        let cmds = vec![apply(2, d2.clone(), Some(1)), apply(1, d1, Some(0))];
        let (switches, kept, retries) = latest_apply(cmds);
        assert!(switches.is_empty());
        assert_eq!(kept, Some((2, d2, Some(1))));
        assert!(retries.is_empty());
    }

    #[test]
    fn latest_apply_equal_epoch_later_wins_and_drops_earlier_switches() {
        let d = vec![dev("PC", "a")];
        let cmds = vec![
            apply(1, d.clone(), Some(0)),
            CaptureCommand::Switch { feed: 3, seq: 5 },
            apply(1, d.clone(), Some(0)),
        ];
        let (switches, kept, retries) = latest_apply(cmds);
        assert!(switches.is_empty());
        assert_eq!(kept, Some((1, d, Some(0))));
        assert!(retries.is_empty());
    }

    #[test]
    fn latest_apply_without_apply_keeps_all_switches() {
        let cmds = vec![
            CaptureCommand::Switch { feed: 0, seq: 1 },
            CaptureCommand::Switch { feed: 2, seq: 2 },
            CaptureCommand::Switch { feed: 1, seq: 3 },
        ];
        let (switches, kept, retries) = latest_apply(cmds);
        assert_eq!(switches, vec![(0, 1), (2, 2), (1, 3)]);
        assert_eq!(kept, None);
        assert!(retries.is_empty());
    }

    /// Story 9.2 review P: retry signals survive the batch in order, and
    /// are neither dropped by an apply nor folded.
    #[test]
    fn latest_apply_keeps_retry_signals_in_order() {
        let d = vec![dev("PC", "a")];
        let cmds = vec![
            CaptureCommand::RetrySource { id: "one".into(), name: "n".into() },
            apply(1, d, Some(0)),
            CaptureCommand::RetrySource { id: "two".into(), name: "n".into() },
            CaptureCommand::RetrySource { id: "three".into(), name: "n".into() },
        ];
        let (switches, kept, retries) = latest_apply(cmds);
        assert!(switches.is_empty());
        assert!(kept.is_some());
        assert_eq!(retries, ["one", "two", "three"].map(|id| (id.to_string(), "n".to_string())));
    }

    /// Story 9.2 review P: a retry signal alone (no apply, no switch) is
    /// kept — the common case is a batch with just the password-save
    /// signal.
    #[test]
    fn latest_apply_retry_signal_without_apply() {
        let cmds = vec![CaptureCommand::RetrySource { id: "abc".into(), name: "n".into() }];
        let (switches, kept, retries) = latest_apply(cmds);
        assert!(switches.is_empty());
        assert_eq!(kept, None);
        assert_eq!(retries, [("abc".to_string(), "n".to_string())]);
    }

    // ---- story 9.2 review P: the password-save retry signal ----

    #[test]
    fn saved_source_match_needs_a_current_feed() {
        let saved = dev("Mac", "");
        assert!(!saved_source_is_current(&saved, None));
    }

    #[test]
    fn saved_source_matches_by_id_when_both_lists_know_it() {
        let mut saved = dev("Mac", "");
        saved.id = Some("src-1".into());
        let mut current = dev("Mac", "");
        current.id = Some("src-1".into());
        assert!(saved_source_is_current(&saved, Some(&current)));
        // A different id is a different source — even with the same name.
        let mut other = dev("Mac", "");
        other.id = Some("src-2".into());
        assert!(!saved_source_is_current(&saved, Some(&other)));
    }

    #[test]
    fn saved_source_with_a_fresh_id_matches_the_runtime_list_by_name() {
        // The common case: the first password save assigns the id, the
        // runtime list has not seen it yet — matched by name.
        let mut saved = dev("Mac", "");
        saved.id = Some("src-1".into());
        let current = dev("Mac", "");
        assert!(saved_source_is_current(&saved, Some(&current)));
        // A name that differs (renamed in the panel, config not saved)
        // matches nothing: no signal, the feed stays parked.
        let renamed = dev("iMac", "");
        assert!(!saved_source_is_current(&saved, Some(&renamed)));
    }

    #[test]
    fn saved_source_without_an_id_never_signals() {
        // A save always assigns an id; a source without one was never
        // saved a password.
        let saved = dev("Mac", "");
        let current = dev("Mac", "");
        assert!(!saved_source_is_current(&saved, Some(&current)));
    }
}
