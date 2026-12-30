//! Feeds and apps drop-down lists under the overlay top bar (story 5.5).
//!
//! Both lists share one open-list state ([`ListMenu`], so only one can be open
//! at a time), one hotkey router ([`route_key`]) and one egui renderer
//! ([`render_list`]).
//!
//! Feed names and kinds are passed in at startup. Capture-card presence
//! (device monitor) and network-host reachability (probe workers) arrive as
//! [`FeedStatusEvent`]s over a channel that the window drains with `try_recv`.
//! DNS and TCP happen only on the probe worker threads, never on the winit
//! event-loop thread.

use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

use crossbeam::channel::{Receiver, Sender};
use egui::{Color32, CornerRadius, FontId, Order, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2};
use log::{debug, warn};
use winit::keyboard::KeyCode;

use crate::app_menu::AppMenuState;
use crate::input::{parse_key_name, ModifiersState, ParsedKey};
use crate::overlay;

/// How long one reachability probe may spend connecting to a host.
const PROBE_TIMEOUT: Duration = Duration::from_millis(800);

/// What kind of source a configured feed is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FeedKind {
    /// A capture card on this computer.
    Capture,
    /// A source on the network.
    Network {
        /// What the reachability check connects to; `None` when there is
        /// nothing to check (a SPICE console of an Incus instance, for one).
        address: Option<(String, u16)>,
        /// The codec pinned in the settings, shown in the top bar.
        codec: Option<String>,
    },
}

/// One configured feed, in config order. Passed to the window at startup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeedInfo {
    pub name: String,
    pub kind: FeedKind,
}

/// Status update for a feed, produced off the event-loop thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FeedStatusEvent {
    /// The device monitor saw capture device `name` present or absent.
    Presence { name: String, present: bool },
    /// A probe of the network feed called `name` at `host:port` finished.
    /// Keyed by name and target, not position, so a result that arrives
    /// after the feed list changed (or the feed's host was edited) can never
    /// land on a different feed or target.
    Reachability { name: String, host: String, port: u16, reachable: bool },
    /// Whether a capture feed's device is claimed by another Pouncelot copy
    /// (ticket 10). Sent by the claims worker while the feeds list is open;
    /// this copy's active feed is never reported claimed.
    Claim { name: String, claimed: bool },
}

/// Last known availability of a feed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Availability {
    /// No report yet.
    #[default]
    Unknown,
    /// Plugged in / reachable.
    Up,
    /// Not present / unreachable.
    Down,
}

impl Availability {
    fn from_up(up: bool) -> Self {
        if up {
            Self::Up
        } else {
            Self::Down
        }
    }
}

/// Window-side feed table: the configured feeds, their last known
/// availability, and the wake-up senders of the probe workers.
#[derive(Default)]
pub struct FeedTable {
    feeds: Vec<FeedInfo>,
    status: Vec<Availability>,
    /// Per-feed "claimed by another Pouncelot copy" flag, in feed order
    /// (ticket 10). Only capture feeds are ever marked.
    claimed: Vec<bool>,
    status_rx: Option<Receiver<FeedStatusEvent>>,
    /// One sender per network feed; dropping them ends the workers.
    probes: Vec<Sender<()>>,
    /// Where probe workers report; kept so [`FeedTable::reconfigure`] can
    /// start new ones. `None` for a table that was never built with `new`.
    status_tx: Option<Sender<FeedStatusEvent>>,
}

impl FeedTable {
    /// Build the table and start one probe worker per network feed. The
    /// workers report on `status_tx`; the caller may hand clones of the same
    /// sender to the device monitor for presence reports.
    pub fn new(
        feeds: Vec<FeedInfo>,
        status_tx: Sender<FeedStatusEvent>,
        status_rx: Receiver<FeedStatusEvent>,
    ) -> Self {
        let mut probes = Vec::new();
        for (index, feed) in feeds.iter().enumerate() {
            // Network feeds get a reachability probe worker; capture cards
            // are watched by the device monitor. A network feed with no
            // address (an Incus console) has nothing to probe.
            let target = match &feed.kind {
                FeedKind::Network { address: Some((host, port)), .. } => Some((host, *port)),
                FeedKind::Capture | FeedKind::Network { address: None, .. } => None,
            };
            if let Some((host, port)) = target {
                if let Some(tx) = spawn_probe_worker(index, feed.name.clone(), host.clone(), port, status_tx.clone()) {
                    probes.push(tx);
                }
            }
        }
        Self {
            status: vec![Availability::Unknown; feeds.len()],
            claimed: vec![false; feeds.len()],
            feeds,
            status_rx: Some(status_rx),
            probes,
            status_tx: Some(status_tx),
        }
    }

    /// Replace the feed list (live source changes; not wired yet).
    ///
    /// A feed keeps its last known availability when the new list has a feed
    /// with the same name and the same target (capture card, or network host
    /// and port); anything else starts as `Unknown`. The old probe workers
    /// are stopped (their senders drop) and one new worker is started per
    /// network feed, so a probe result from an old worker is keyed by name and
    /// only ever reaches a network feed of that name. Never blocks.
    pub fn reconfigure(&mut self, feeds: Vec<FeedInfo>) {
        let mut status: Vec<Availability> = Vec::with_capacity(feeds.len());
        let mut claimed: Vec<bool> = Vec::with_capacity(feeds.len());
        for new in feeds.iter() {
            let kept = self
                .feeds
                .iter()
                .zip(self.status.iter())
                .zip(self.claimed.iter())
                .find(|((old, _), _)| old.name == new.name && same_target(&old.kind, &new.kind));
            match kept {
                Some(((_, s), c)) => {
                    status.push(*s);
                    claimed.push(*c);
                }
                None => {
                    status.push(Availability::Unknown);
                    claimed.push(false);
                }
            }
        }
        let mut probes = Vec::new();
        if let Some(status_tx) = &self.status_tx {
            for (index, feed) in feeds.iter().enumerate() {
                let target = match &feed.kind {
                    FeedKind::Network { address: Some((host, port)), .. } => Some((host, *port)),
                    FeedKind::Capture | FeedKind::Network { address: None, .. } => None,
                };
                if let Some((host, port)) = target {
                    if let Some(tx) = spawn_probe_worker(index, feed.name.clone(), host.clone(), port, status_tx.clone()) {
                        probes.push(tx);
                    }
                }
            }
        }
        // Assigning drops the old senders, which ends the old workers.
        self.probes = probes;
        self.feeds = feeds;
        self.status = status;
        self.claimed = claimed;
    }

    pub fn feeds(&self) -> &[FeedInfo] {
        &self.feeds
    }

    pub fn status(&self) -> &[Availability] {
        &self.status
    }

    /// "Claimed elsewhere" per feed, in feed order (ticket 10).
    pub fn claimed(&self) -> &[bool] {
        &self.claimed
    }

    /// Clone of the status sender the table was built with, so the window can
    /// hand it to the claims worker. `None` when the table has no sender.
    pub fn status_tx(&self) -> Option<Sender<FeedStatusEvent>> {
        self.status_tx.clone()
    }

    /// Ask every probe worker for a fresh result. Never blocks: a worker that
    /// already has a request queued (or is stuck in DNS) is skipped.
    pub fn request_probes(&self) {
        for probe in &self.probes {
            let _ = probe.try_send(());
        }
    }

    /// Apply all queued status events. Never blocks. Returns true when at
    /// least one event was applied, so callers can invalidate caches.
    pub fn drain(&mut self) -> bool {
        let Some(rx) = &self.status_rx else {
            return false;
        };
        let mut changed = false;
        while let Ok(event) = rx.try_recv() {
            apply_status_event(&self.feeds, &mut self.status, &mut self.claimed, event);
            changed = true;
        }
        changed
    }
}

/// Same place a feed points at: a capture card, or a network source with
/// the same address (the codec alone does not change what is being probed).
fn same_target(a: &FeedKind, b: &FeedKind) -> bool {
    match (a, b) {
        (FeedKind::Capture, FeedKind::Capture) => true,
        (FeedKind::Network { address: ha, .. }, FeedKind::Network { address: hb, .. }) => ha == hb,
        // The two kinds are never the same place; no catch-all, so a new
        // kind fails to compile.
        (FeedKind::Capture, FeedKind::Network { .. }) | (FeedKind::Network { .. }, FeedKind::Capture) => false,
    }
}

fn apply_status_event(
    feeds: &[FeedInfo],
    status: &mut [Availability],
    claimed: &mut [bool],
    event: FeedStatusEvent,
) {
    match event {
        FeedStatusEvent::Presence { name, present } => {
            for (feed, slot) in feeds.iter().zip(status.iter_mut()) {
                if feed.kind == FeedKind::Capture && feed.name == name {
                    *slot = Availability::from_up(present);
                }
            }
        }
        FeedStatusEvent::Reachability { name, host, port, reachable } => {
            for (feed, slot) in feeds.iter().zip(status.iter_mut()) {
                let same_target = matches!(
                    &feed.kind,
                    FeedKind::Network { address: Some((h, p)), .. }
                        if *h == host && *p == port
                );
                if same_target && feed.name == name {
                    *slot = Availability::from_up(reachable);
                }
            }
        }
        FeedStatusEvent::Claim { name, claimed: other_copy } => {
            for (feed, slot) in feeds.iter().zip(claimed.iter_mut()) {
                if feed.kind == FeedKind::Capture && feed.name == name {
                    *slot = other_copy;
                }
            }
        }
    }
}

/// Start the probe worker for one network feed. It sleeps until woken through
/// the returned sender and exits when that sender is dropped.
fn spawn_probe_worker(
    feed: usize,
    name: String,
    host: String,
    port: u16,
    results: Sender<FeedStatusEvent>,
) -> Option<Sender<()>> {
    let (tx, rx) = crossbeam::channel::bounded::<()>(1);
    let spawned = std::thread::Builder::new()
        .name(format!("feed-probe-{}", feed + 1))
        .spawn(move || {
            while rx.recv().is_ok() {
                let reachable = probe_host(&host, port, PROBE_TIMEOUT);
                let event = FeedStatusEvent::Reachability {
                    name: name.clone(),
                    host: host.clone(),
                    port,
                    reachable,
                };
                if results.send(event).is_err() {
                    break;
                }
            }
        });
    match spawned {
        Ok(_) => Some(tx),
        Err(e) => {
            warn!("Feeds list: could not start reachability probe for feed {}: {}", feed + 1, e);
            None
        }
    }
}

/// Take the exclusive claims on each target device and report [`FeedStatusEvent::Claim`]
/// for them: first immediately (the feeds list just opened), then every 2 s
/// while the list stays open. The worker exits promptly when `stop` is
/// dropped — the window drops its sender on list close (ticket 10).
///
/// `targets` is `(feed name, device path)` for the capture feeds. Only
/// changes are reported, so a steady state does not dirty the list.
/// Returns the sender to drop to stop the worker, or `None` if the thread
/// could not be spawned.
pub fn spawn_claims_worker(
    targets: Vec<(String, String)>,
    results: Sender<FeedStatusEvent>,
) -> Option<Sender<()>> {
    let (stop_tx, stop_rx) = crossbeam::channel::bounded::<()>(1);
    let spawned = std::thread::Builder::new()
        .name("claims-worker".to_string())
        .spawn(move || {
            let mut last: Vec<(String, bool)> = Vec::with_capacity(targets.len());
            loop {
                for (name, path) in &targets {
                    let claimed = device_manager::claims::claimed_elsewhere(path);
                    let changed = match last.iter().position(|(n, _)| n == name) {
                        Some(slot) => {
                            if last[slot].1 == claimed {
                                false
                            } else {
                                last[slot].1 = claimed;
                                true
                            }
                        }
                        None => {
                            last.push((name.clone(), claimed));
                            true
                        }
                    };
                    if !changed {
                        continue;
                    }
                    if results.send(FeedStatusEvent::Claim { name: name.clone(), claimed }).is_err() {
                        return;
                    }
                }
                // Wait up to 2 s for the next sweep; a dropped sender (list
                // closed, app shutting down) ends the worker at once.
                match stop_rx.recv_timeout(Duration::from_secs(2)) {
                    Ok(()) | Err(crossbeam::channel::RecvTimeoutError::Disconnected) => return,
                    Err(crossbeam::channel::RecvTimeoutError::Timeout) => {}
                }
            }
        });
    match spawned {
        Ok(_) => Some(stop_tx),
        Err(e) => {
            warn!("Feeds list: could not start claims worker: {}", e);
            None
        }
    }
}

/// Whether a TCP connection to `host:port` succeeds within `timeout`. Blocking
/// (DNS + connect) — only call from a worker thread.
fn probe_host(host: &str, port: u16, timeout: Duration) -> bool {
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    let addrs = match (bare, port).to_socket_addrs() {
        Ok(addrs) => addrs,
        Err(e) => {
            debug!("Feeds list: probe of {}:{} could not resolve: {}", host, port, e);
            return false;
        }
    };
    let deadline = Instant::now() + timeout;
    for addr in addrs {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        match TcpStream::connect_timeout(&addr, remaining) {
            Ok(_) => return true,
            Err(e) => debug!("Feeds list: probe of {} failed: {}", addr, e),
        }
    }
    false
}

/// Which drop-down list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListKind {
    Feeds,
    Apps,
}

/// The configured list hotkeys. `None` disables that hotkey.
#[derive(Debug, Clone, Default)]
pub struct MenuKeys {
    pub feeds: Option<ParsedKey>,
    pub apps: Option<ParsedKey>,
}

impl MenuKeys {
    pub fn from_names(feeds: &str, apps: &str) -> Self {
        let parse = |field: &str, name: &str| {
            let parsed = parse_key_name(name);
            if parsed.is_none() {
                warn!("Unrecognized key name '{}' for input.{} — hotkey disabled", name, field);
            }
            parsed
        };
        Self {
            feeds: parse("feed_menu_key", feeds),
            apps: parse("app_menu_key", apps),
        }
    }

    /// The list whose hotkey matches this press. A binding that requires a
    /// modifier wins over a bare binding on the same key, so `F2` and
    /// `Shift+F2` can coexist.
    fn matching(&self, code: KeyCode, mods: ModifiersState) -> Option<ListKind> {
        let mut bare = None;
        for (kind, key) in [(ListKind::Feeds, self.feeds), (ListKind::Apps, self.apps)] {
            let Some(key) = key else { continue };
            if key.code != code {
                continue;
            }
            match key.required_modifier {
                Some(m) if m.matches(mods) => return Some(kind),
                Some(_) => {}
                None => bare = bare.or(Some(kind)),
            }
        }
        bare
    }
}

/// What a key press (or a click on one of the bar's hints) does to the lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListAction {
    /// Not ours: the key continues to KVM forwarding / local shortcuts.
    NotHandled,
    /// Ours, but nothing happens.
    Swallow,
    Open(ListKind),
    Close,
    /// Move the selection by this many rows.
    Move(isize),
    /// Activate the selected row.
    Pick,
    /// Open the selected row's source in a new Pouncelot window
    /// (ticket 11): Shift+Enter, or the row's "open in new window" button.
    PickNewWindow,
    /// Toggle the selected source's auto-control setting (task E): the
    /// plain `C` key while the feeds list is open. Only the feeds list
    /// claims the key; whether the selected row offers the toggle is
    /// decided by the window, which knows the rows.
    ToggleAutoControl,
}

/// What asking for list `kind` does, whether by hotkey or by clicking its
/// hint in the bar. While KVM is forwarding a list never opens, but an open
/// one may still be closed.
pub fn route_toggle(
    kind: ListKind,
    kvm_active: bool,
    apps_available: bool,
    open: Option<ListKind>,
) -> ListAction {
    match open {
        Some(current) if current == kind || kvm_active => ListAction::Close,
        None if kvm_active => ListAction::NotHandled,
        _ if kind == ListKind::Apps && !apps_available => ListAction::Swallow,
        _ => ListAction::Open(kind),
    }
}

/// Route a key press. `code` is `None` for keys winit could not identify.
pub fn route_key(
    code: Option<KeyCode>,
    mods: ModifiersState,
    keys: &MenuKeys,
    kvm_active: bool,
    apps_available: bool,
    open: Option<ListKind>,
) -> ListAction {
    if let Some(kind) = code.and_then(|c| keys.matching(c, mods)) {
        return route_toggle(kind, kvm_active, apps_available, open);
    }
    if open.is_none() {
        return ListAction::NotHandled;
    }
    match code {
        Some(KeyCode::Escape) => ListAction::Close,
        Some(KeyCode::ArrowUp) => ListAction::Move(-1),
        Some(KeyCode::ArrowDown) => ListAction::Move(1),
        Some(KeyCode::Enter | KeyCode::NumpadEnter) if mods.shift_key() => ListAction::PickNewWindow,
        Some(KeyCode::Enter | KeyCode::NumpadEnter) => ListAction::Pick,
        // Task E: a plain C (no modifiers) toggles the selected source's
        // auto-control setting. Only the feeds list offers the toggle; the
        // window checks whether the selected row has the button.
        Some(KeyCode::KeyC)
            if open == Some(ListKind::Feeds)
                && !mods.shift_key()
                && !mods.control_key()
                && !mods.alt_key()
                && !mods.logo_key() => ListAction::ToggleAutoControl,
        _ => ListAction::Swallow,
    }
}

/// One selectable row of a list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListRow {
    /// Feed number (the number key that selects the feed); `None` for apps.
    pub number: Option<usize>,
    pub label: String,
    /// Status dot; `None` draws no dot.
    pub dot: Option<Availability>,
    /// The active feed / currently streamed app.
    pub active: bool,
    /// The capture card is held by another Pouncelot copy (ticket 10): the
    /// label carries an "in another window" suffix and the dot is grey.
    pub claimed: bool,
    /// Auto-control toggle button (task E): `None` — the row does not
    /// offer it (an app row, the add-sources row, or a source that cannot
    /// take control); `Some(on)` — the button shows, in state `on`.
    pub auto_control: Option<bool>,
}

/// A group of rows with an optional heading.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListSection {
    pub header: Option<&'static str>,
    pub rows: Vec<ListRow>,
}

/// Rows of the feeds list: all configured feeds in config order, grouped into
/// capture cards and network hosts. Empty groups are left out. `active` is the
/// 0-based index of the active feed; `live` overrides the active row's dot
/// with what the running session knows. `claimed` marks the capture feeds
/// whose device another Pouncelot copy holds (ticket 10); the active feed is
/// never marked, whatever the slice says.
pub fn feed_sections(
    feeds: &[FeedInfo],
    status: &[Availability],
    claimed: &[bool],
    active: usize,
    live: Option<Availability>,
) -> Vec<ListSection> {
    let mut capture = Vec::new();
    let mut network = Vec::new();
    for (index, feed) in feeds.iter().enumerate() {
        let is_active = index == active;
        let known = status.get(index).copied().unwrap_or_default();
        // Ticket 10: a capture card another copy holds is marked in the list;
        // this copy's active feed never is, even if the flag says so.
        let claimed_row =
            feed.kind == FeedKind::Capture && !is_active && claimed.get(index).copied().unwrap_or(false);
        let row = ListRow {
            number: Some(index + 1),
            label: if claimed_row {
                format!("{} · in another window", feed.name)
            } else {
                feed.name.clone()
            },
            dot: Some(match live {
                Some(live) if is_active => live,
                _ => known,
            }),
            active: is_active,
            claimed: claimed_row,
            // Task E: the window stamps the button state from the running
            // config (see `WindowManager::list_sections`).
            auto_control: None,
        };
        match feed.kind {
            FeedKind::Capture => capture.push(row),
            // Every source that is not a card is a network feed; they
            // share the neutral "Network" section (story 9.2, task 4: the
            // header used to say "Network (Sunshine)", which mislabelled VNC).
            FeedKind::Network { .. } => network.push(row),
        }
    }
    let mut sections = Vec::new();
    if !capture.is_empty() {
        sections.push(ListSection { header: Some("Capture cards"), rows: capture });
    }
    if !network.is_empty() {
        sections.push(ListSection { header: Some("Network"), rows: network });
    }
    sections
}

/// Rows of the apps list: one headerless section, the streamed app marked.
pub fn app_sections(apps: &AppMenuState) -> Vec<ListSection> {
    if apps.apps.is_empty() {
        return Vec::new();
    }
    let rows = apps
        .apps
        .iter()
        .map(|app| {
            let active = apps.current.as_deref() == Some(app.title.as_str());
            ListRow {
                number: None,
                label: app.title.clone(),
                dot: active.then_some(Availability::Up),
                active,
                claimed: false,
                auto_control: None,
            }
        })
        .collect();
    vec![ListSection { header: None, rows }]
}

/// The effect of picking a row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pick {
    /// Switch to this 1-based feed number (`WindowCommand::SwitchFeed`).
    Feed(usize),
    /// Stream this app on the active GameStream feed.
    App(String),
    /// Open the settings panel on its Sources section.
    OpenSettings,
    /// Open this 1-based feed number in a new Pouncelot window
    /// (ticket 11). The number counts like [`Pick::Feed`].
    NewWindow(usize),
}

/// What a click inside an open list means: a row was activated, or the
/// "open in new window" button at a row's right edge was pressed
/// (ticket 11). Indices are display-order row indices, headers not counted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListClick {
    Row(usize),
    NewWindow(usize),
    /// The row's auto-control toggle button was pressed (task E).
    AutoControl(usize),
}

/// Whether a row offers "open in a new window" (ticket 11): a source row
/// (capture or network) that is neither this copy's active feed nor a card
/// another Pouncelot copy holds.
pub fn row_allows_new_window(row: &ListRow) -> bool {
    row.number.is_some() && !row.active && !row.claimed
}

/// The "open in new window" button rect at a row's right edge, or `None`
/// when the row does not offer it. Shared by painting and hit testing so
/// the drawn glyph and the clickable area cannot drift apart.
///
/// Task E: when the row also has the auto-control button, that button owns
/// the rightmost column and this one sits to its left; alone it keeps the
/// right edge.
pub(crate) fn new_window_button_rect(row: &ListRow, rect: Rect, s: f32) -> Option<Rect> {
    if !row_allows_new_window(row) {
        return None;
    }
    let size = 36.0 * s;
    let margin = 6.0 * s;
    let right = match auto_control_button_rect(row, rect, s) {
        Some(auto) => auto.left() - margin,
        None => rect.right(),
    };
    Some(Rect::from_min_size(
        Pos2::new(right - size - margin, rect.center().y - size / 2.0),
        Vec2::splat(size),
    ))
}

/// The auto-control toggle button rect of a row (task E), or `None` when
/// the row does not offer it. The button owns the row's rightmost column,
/// so its x is the same whether or not the row also has the "open in new
/// window" button. Shared by painting, hit testing and the hover text.
pub(crate) fn auto_control_button_rect(row: &ListRow, rect: Rect, s: f32) -> Option<Rect> {
    if row.auto_control.is_none() {
        return None;
    }
    let size = 36.0 * s;
    let margin = 6.0 * s;
    Some(Rect::from_min_size(
        Pos2::new(rect.right() - size - margin, rect.center().y - size / 2.0),
        Vec2::splat(size),
    ))
}

/// Label of the last row of the feeds list.
pub const ADD_SOURCES_LABEL: &str = "+ Add or edit sources...";

/// The always-present last section of the feeds list: one row that opens
/// the settings panel on Sources.
pub fn settings_section() -> ListSection {
    ListSection {
        header: None,
        rows: vec![ListRow {
            number: None,
            label: ADD_SOURCES_LABEL.to_string(),
            dot: None,
            active: false,
            claimed: false,
            auto_control: None,
        }],
    }
}

/// Resolve row `index` (display order, headers not counted) of list `kind`.
/// `None` when the row does not exist or picking it changes nothing (the app
/// that is already streaming).
pub fn resolve_pick(kind: ListKind, sections: &[ListSection], index: usize) -> Option<Pick> {
    let row = sections.iter().flat_map(|s| s.rows.iter()).nth(index)?;
    match kind {
        ListKind::Feeds => match row.number {
            Some(number) => Some(Pick::Feed(number)),
            None if row.label == ADD_SOURCES_LABEL => Some(Pick::OpenSettings),
            None => None,
        },
        ListKind::Apps => (!row.active).then(|| Pick::App(row.label.clone())),
    }
}

/// Resolve row `index` of list `kind` as "open in a new window" (ticket 11).
/// `None` when the row does not exist or does not offer it: this copy's
/// active feed, a card another copy holds, an app row, or the add-sources
/// row. Attempting it there does nothing.
pub fn resolve_new_window_pick(
    kind: ListKind,
    sections: &[ListSection],
    index: usize,
) -> Option<Pick> {
    let row = sections.iter().flat_map(|s| s.rows.iter()).nth(index)?;
    match kind {
        ListKind::Feeds if row_allows_new_window(row) => row.number.map(Pick::NewWindow),
        _ => None,
    }
}

/// Resolve row `index` of the feeds list as "toggle auto-control" (task
/// E). `None` when the row does not exist or does not offer the toggle:
/// an app row, the add-sources row, or a source that cannot take control.
/// Attempting it there does nothing.
pub fn resolve_auto_control(sections: &[ListSection], index: usize) -> Option<usize> {
    let row = sections.iter().flat_map(|s| s.rows.iter()).nth(index)?;
    row.auto_control.is_some().then_some(row.number).flatten()
}

fn row_count(sections: &[ListSection]) -> usize {
    sections.iter().map(|s| s.rows.len()).sum()
}

/// Which list is open and which row the keyboard is on.
#[derive(Debug, Default)]
pub struct ListMenu {
    open: Option<ListKind>,
    /// Selected row in display order, headers not counted.
    selected: usize,
    /// The selection moved since the last frame: scroll it into view.
    scroll_to_selected: bool,
    /// Right end of the bar's "Apps" button; `None`: the right end of the bar.
    apps_right: Option<f32>,
    /// The panel's outer rect (points) as the last frame drew it; `None`
    /// while the list is closed or not drawn yet. Item 6.8: a press outside
    /// it closes the list.
    panel_rect: Option<Rect>,
}

impl ListMenu {
    /// Where the apps list ends on the right, to open under its button.
    pub fn set_apps_right(&mut self, x: Option<f32>) {
        self.apps_right = x;
    }

    pub fn open_kind(&self) -> Option<ListKind> {
        self.open
    }

    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }

    pub fn selected(&self) -> usize {
        self.selected
    }

    /// Open `kind` (closing the other list), with the active row selected.
    pub fn open(&mut self, kind: ListKind, sections: &[ListSection]) {
        self.open = Some(kind);
        // The new list has no panel drawn yet; a stale rect must not
        // classify presses until the next frame.
        self.panel_rect = None;
        self.selected = sections
            .iter()
            .flat_map(|s| s.rows.iter())
            .position(|row| row.active)
            .unwrap_or(0);
        self.scroll_to_selected = true;
    }

    pub fn close(&mut self) {
        self.open = None;
        self.selected = 0;
        self.scroll_to_selected = false;
        self.panel_rect = None;
    }

    /// The panel's outer rect (points) as the last frame drew it, or `None`
    /// while the list is closed or not drawn yet (item 6.8).
    pub fn panel_rect(&self) -> Option<Rect> {
        self.panel_rect
    }

    /// Move the selection, wrapping at both ends.
    pub fn move_selection(&mut self, delta: isize, sections: &[ListSection]) {
        let count = row_count(sections);
        if count == 0 {
            self.selected = 0;
            return;
        }
        let current = self.selected.min(count - 1) as isize;
        self.selected = (current + delta).rem_euclid(count as isize) as usize;
        self.scroll_to_selected = true;
    }

    /// Draw the open list, if any. Returns what the user clicked: a row or
    /// that row's "open in new window" button (ticket 11).
    pub fn render(&mut self, ctx: &egui::Context, sections: &[ListSection]) -> Option<ListClick> {
        let kind = self.open?;
        // The list may have shrunk under the selection (new app list).
        self.selected = self.selected.min(row_count(sections).saturating_sub(1));
        let scroll = std::mem::take(&mut self.scroll_to_selected);
        let (clicked, panel_rect) =
            render_list(ctx, kind, sections, self.selected, scroll, self.apps_right);
        self.panel_rect = Some(panel_rect);
        clicked
    }
}

const ROW_ACTIVE_FILL: Color32 = Color32::from_rgba_premultiplied(0, 52, 60, 70);
const ROW_HOVER_FILL: Color32 = Color32::from_rgba_premultiplied(20, 20, 20, 20);
const ROW_SELECTED_STROKE: Color32 = Color32::from_rgb(0, 210, 220);

/// Height of the "Round Table / Your sources" title row at the top of the
/// feeds panel, and of the "Enter: pounce" hint row pinned to its bottom.
/// Both live outside the ScrollArea, so their height comes off the scroll
/// area's share of the panel (see [`render_list`]).
const PANEL_TITLE_H: f32 = 32.0;
const PANEL_HINT_H: f32 = 26.0;

fn dot_color(dot: Availability) -> Color32 {
    match dot {
        Availability::Up => overlay::COLOR_OK,
        Availability::Down | Availability::Unknown => Color32::from_gray(120),
    }
}

/// Paint list `kind` as a drop-down under its button in the top bar: feeds on
/// the left, apps ending at `apps_right`. Returns what the user clicked (display
/// order, headers not counted): a row, or that row's "open in new window"
/// button (ticket 11) — and the panel's outer rect (points), which item 6.8
/// hit-tests presses against.
pub fn render_list(
    ctx: &egui::Context,
    kind: ListKind,
    sections: &[ListSection],
    selected: usize,
    scroll_to_selected: bool,
    apps_right: Option<f32>,
) -> (Option<ListClick>, Rect) {
    let viewport = ctx.content_rect();
    let s = overlay::ui_scale(viewport);
    let margin = overlay::OVERLAY_MARGIN;
    let top = viewport.min.y + overlay::bar_height(viewport) + 6.0 * s;
    let pad = 8.0 * s;
    let wanted_width = match kind {
        ListKind::Feeds => 540.0 * s,
        ListKind::Apps => 460.0 * s,
    };
    let width = wanted_width.min(viewport.width() - 2.0 * (margin + pad)).max(1.0);
    let max_height = (viewport.max.y - top - margin - 2.0 * pad).max(1.0);

    // The feeds panel carries a title row at the top and a hint row at the
    // bottom (only when there is at least one source). Both stay outside the
    // ScrollArea so they remain visible while the list scrolls; subtract
    // their height — plus the item spacing around them — from the scroll
    // area so the panel still fits the viewport.
    let feeds = kind == ListKind::Feeds;
    let title_h = if feeds { PANEL_TITLE_H * s } else { 0.0 };
    let hint_h = if feeds && !sections.is_empty() { PANEL_HINT_H * s } else { 0.0 };
    let spacing = 2.0 * s; // the frame's item_spacing.y
    let mut list_height = max_height;
    if title_h > 0.0 {
        list_height -= title_h + spacing;
    }
    if hint_h > 0.0 {
        list_height -= hint_h + spacing;
    }
    let list_height = list_height.max(1.0);

    let (id, pivot, x) = match kind {
        ListKind::Feeds => ("feeds-list", egui::Align2::LEFT_TOP, viewport.min.x + margin),
        ListKind::Apps => {
            // Under its button, but always wholly in view.
            let (least, most) = (viewport.min.x + margin + width + 2.0 * pad, viewport.max.x - margin);
            let x = apps_right.unwrap_or(most).max(least).min(most);
            ("apps-list", egui::Align2::RIGHT_TOP, x)
        }
    };

    // The panel's outer rect (item 6.8): the Area wraps its Frame exactly,
    // and the Frame is its content plus the inner margin. The content is
    // the title row, the scroll area (exactly `list_height`: its min and max
    // scrolled height are the same) and the hint row, with the frame's item
    // spacing between them.
    let panel_w = width + 2.0 * pad;
    let panel_h = 2.0 * pad
        + title_h
        + hint_h
        + list_height
        + if title_h > 0.0 { spacing } else { 0.0 }
        + if hint_h > 0.0 { spacing } else { 0.0 };
    let panel_min = match kind {
        ListKind::Feeds => Pos2::new(x, top),
        // RIGHT_TOP pivot: the panel ends at `x`.
        ListKind::Apps => Pos2::new(x - panel_w, top),
    };
    let panel_rect = Rect::from_min_size(panel_min, Vec2::new(panel_w, panel_h));

    let mut clicked = None;
    egui::Area::new(egui::Id::unique(id))
        .order(Order::Foreground)
        .pivot(pivot)
        .fixed_pos(Pos2::new(x, top))
        .fade_in(false)
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(overlay::LIST_PANEL_FILL)
                .corner_radius(CornerRadius::same((12.0 * s) as u8))
                .inner_margin(pad)
                .show(ui, |ui| {
                    ui.set_width(width);
                    ui.spacing_mut().item_spacing = Vec2::new(0.0, 2.0 * s);
                    if feeds {
                        let (rect, _) =
                            ui.allocate_exact_size(Vec2::new(width, title_h), Sense::hover());
                        paint_panel_title(ui.painter(), rect, s);
                    }
                    egui::ScrollArea::vertical()
                        .id_salt(id)
                        .max_height(list_height)
                        .min_scrolled_height(list_height)
                        .show(ui, |ui| {
                            if sections.is_empty() {
                                let empty = match kind {
                                    ListKind::Feeds => "No feeds configured",
                                    ListKind::Apps => "No apps available",
                                };
                                let (rect, _) = ui.allocate_exact_size(
                                    Vec2::new(width, 48.0 * s),
                                    Sense::hover(),
                                );
                                paint_label(
                                    ui.painter(),
                                    empty,
                                    24.0 * s,
                                    overlay::OVERLAY_TEXT_DIM,
                                    rect.left() + 16.0 * s,
                                    rect,
                                );
                            }
                            let mut index = 0;
                            for section in sections {
                                if let Some(header) = section.header {
                                    let (rect, _) = ui.allocate_exact_size(
                                        Vec2::new(width, 38.0 * s),
                                        Sense::hover(),
                                    );
                                    paint_label(
                                        ui.painter(),
                                        header,
                                        20.0 * s,
                                        overlay::OVERLAY_TEXT_DIM,
                                        rect.left() + 12.0 * s,
                                        rect,
                                    );
                                }
                                for row in &section.rows {
                                    let (rect, response) = ui.allocate_exact_size(
                                        Vec2::new(width, 48.0 * s),
                                        Sense::click(),
                                    );
                                    paint_row(ui.painter(), row, rect, s, index == selected, response.hovered());
                                    // Task E: the toggle button carries its
                                    // own hover text, over the button only;
                                    // the row around it stays tooltip-free.
                                    if let Some(btn) = auto_control_button_rect(row, rect, s) {
                                        let hover = ui.interact(
                                            btn,
                                            ui.scope_id().with(("auto-control-hover", index)),
                                            Sense::hover(),
                                        );
                                        hover.on_hover_text(match row.auto_control {
                                            Some(true) => "Auto-control on — picking this source starts control (C toggles)",
                                            _ => "Auto-control off — mark this source to take control when picked (C toggles)",
                                        });
                                    }
                                    if index == selected && scroll_to_selected {
                                        ui.scroll_to_rect(rect, None);
                                    }
                                    if response.clicked() {
                                        // The buttons are part of the row's
                                        // click rect; a click inside one
                                        // presses that button instead of
                                        // switching feed (ticket 11, task E).
                                        let pos = response.interact_pointer_pos();
                                        let in_btn = |btn: Option<Rect>| {
                                            btn.is_some_and(|b| pos.is_some_and(|p| b.contains(p)))
                                        };
                                        clicked = Some(
                                            if in_btn(auto_control_button_rect(row, rect, s)) {
                                                ListClick::AutoControl(index)
                                            } else if in_btn(new_window_button_rect(row, rect, s)) {
                                                ListClick::NewWindow(index)
                                            } else {
                                                ListClick::Row(index)
                                            },
                                        );
                                    }
                                    index += 1;
                                }
                            }
                        });
                    if hint_h > 0.0 {
                        let (rect, _) =
                            ui.allocate_exact_size(Vec2::new(width, hint_h), Sense::hover());
                        // Task E: the C hint sits at the right end of the
                        // same row, and only when at least one row offers
                        // the toggle. It is laid out first, so the Enter
                        // hint gets all the room that is left and the two
                        // never overlap, in a narrow window too.
                        let c_hint = sections
                            .iter()
                            .flat_map(|sec| sec.rows.iter())
                            .any(|row| row.auto_control.is_some());
                        let mut enter_rect = rect;
                        if c_hint {
                            let galley = overlay::layout_truncated(
                                ui.painter().ctx(),
                                "C: auto control",
                                FontId::proportional(18.0 * s),
                                overlay::OVERLAY_TEXT_DIM,
                                width / 2.0,
                            );
                            let left = rect.right() - 12.0 * s - galley.size().x;
                            // `paint_label` keeps its own margin at the right.
                            enter_rect.max.x = left;
                            ui.painter().galley(
                                Pos2::new(left, rect.center().y - galley.size().y / 2.0),
                                galley,
                                overlay::OVERLAY_TEXT_DIM,
                            );
                        }
                        paint_label(
                            ui.painter(),
                            "Enter: pounce (switch source)",
                            18.0 * s,
                            overlay::OVERLAY_TEXT_DIM,
                            rect.left() + 12.0 * s,
                            enter_rect,
                        );
                    }
                });
        });
    (clicked, panel_rect)
}

/// The feeds panel's title row: "Round Table" with the plain word
/// "Your sources" beside it, both vertically centred in `rect`. Not
/// clickable, like the hint row — a label, not a row.
fn paint_panel_title(p: &egui::Painter, rect: Rect, s: f32) {
    let x = rect.left() + 12.0 * s; // in line with the section headers
    let title = overlay::layout_truncated(
        p.ctx(),
        "Round Table",
        FontId::proportional(24.0 * s),
        overlay::OVERLAY_TEXT,
        (rect.right() - 8.0 - x).max(0.0),
    );
    let title_w = title.size().x;
    p.galley(
        Pos2::new(x, rect.center().y - title.size().y / 2.0),
        title,
        overlay::OVERLAY_TEXT,
    );
    let x2 = x + title_w + 10.0 * s;
    let hint = overlay::layout_truncated(
        p.ctx(),
        "Your sources",
        FontId::proportional(18.0 * s),
        overlay::OVERLAY_TEXT_DIM,
        (rect.right() - 8.0 - x2).max(0.0),
    );
    p.galley(
        Pos2::new(x2, rect.center().y - hint.size().y / 2.0),
        hint,
        overlay::OVERLAY_TEXT_DIM,
    );
}

fn paint_row(p: &egui::Painter, row: &ListRow, rect: Rect, s: f32, selected: bool, hovered: bool) {
    let radius = 8.0 * s;
    if row.active {
        p.rect_filled(rect, radius, ROW_ACTIVE_FILL);
    }
    if hovered {
        p.rect_filled(rect, radius, ROW_HOVER_FILL);
    }
    if selected {
        p.rect_stroke(rect, radius, Stroke::new(2.0 * s, ROW_SELECTED_STROKE), StrokeKind::Inside);
    }

    let mut x = rect.left() + 16.0 * s;
    if let Some(number) = row.number {
        paint_label(p, &number.to_string(), 20.0 * s, overlay::OVERLAY_TEXT_DIM, x, rect);
        x += 34.0 * s;
    }
    let dot_radius = 7.0 * s;
    if row.claimed {
        // Claimed by another Pouncelot copy: a grey dot regardless of
        // presence (ticket 10).
        let center = Pos2::new(x + dot_radius, rect.center().y);
        p.circle_filled(center, dot_radius, Color32::from_gray(120));
    } else if let Some(dot) = row.dot {
        let center = Pos2::new(x + dot_radius, rect.center().y);
        if dot == Availability::Unknown {
            p.circle_stroke(center, dot_radius - s, Stroke::new(2.0 * s, dot_color(dot)));
        } else {
            p.circle_filled(center, dot_radius, dot_color(dot));
        }
    }
    x += 2.0 * dot_radius + 14.0 * s;
    let color = if row.active { Color32::WHITE } else { overlay::OVERLAY_TEXT };
    // Ticket 11: the label stops before the "open in new window" button.
    // Task E: it stops before whichever button sits furthest left, so a
    // long name never runs under either button, in a narrow window too.
    let label_rect = match [
        new_window_button_rect(row, rect, s),
        auto_control_button_rect(row, rect, s),
    ]
    .into_iter()
    .flatten()
    .map(|btn| btn.left())
    .reduce(f32::min)
    {
        Some(left) => Rect::from_min_max(rect.min, Pos2::new((left - 8.0 * s).max(x), rect.max.y)),
        None => rect,
    };
    paint_label(p, &row.label, 24.0 * s, color, x, label_rect);
    if let Some(btn) = new_window_button_rect(row, rect, s) {
        paint_new_window_glyph(p, btn, color, s);
    }
    if let Some(btn) = auto_control_button_rect(row, rect, s) {
        paint_auto_control_glyph(p, btn, row.auto_control == Some(true), s);
    }
}

/// Paint the "open in new window" glyph (ticket 11): two overlapping
/// outlined squares — the "⧉" shape — centred in `btn`, in the row's label
/// colour (an interactive affordance, not dimmed secondary text). Drawn
/// with the painter rather than as a character: egui's bundled font has no
/// U+29C9, so the text glyph would fall back to a tofu box.
fn paint_new_window_glyph(p: &egui::Painter, btn: Rect, color: Color32, s: f32) {
    let d = 15.0 * s; // square size
    let stroke = Stroke::new(2.0 * s, color);
    let off = 3.5 * s; // offset between the two squares
    let c = btn.center();
    let first = Rect::from_center_size(Pos2::new(c.x - off / 2.0, c.y - off / 2.0), Vec2::splat(d));
    let second = Rect::from_center_size(Pos2::new(c.x + off / 2.0, c.y + off / 2.0), Vec2::splat(d));
    p.rect_stroke(first, CornerRadius::same(2), stroke, StrokeKind::Inside);
    p.rect_stroke(second, CornerRadius::same(2), stroke, StrokeKind::Inside);
}

/// Paint the auto-control toggle (task E): a keyboard with a mouse beside
/// it, centred in `btn`. Off: an outlined button with the glyph in the
/// row's label colour, like the new-window button. On: the button is
/// filled with the selection accent and the glyph in the panel colour — a
/// filled block, clearly different from off, not only a shade of the icon.
/// Drawn with the painter: no image files, no new packages.
fn paint_auto_control_glyph(p: &egui::Painter, btn: Rect, on: bool, s: f32) {
    let radius = CornerRadius::same((8.0 * s) as u8);
    let glyph = if on {
        p.rect_filled(btn, radius, ROW_SELECTED_STROKE);
        overlay::LIST_PANEL_FILL
    } else {
        p.rect_stroke(
            btn,
            radius,
            Stroke::new(1.5 * s, overlay::OVERLAY_TEXT_DIM),
            StrokeKind::Inside,
        );
        overlay::OVERLAY_TEXT
    };
    let c = btn.center();
    let stroke = Stroke::new(1.8 * s, glyph);
    // Keyboard: a wide rounded rectangle with two rows of key lines.
    let kb = Rect::from_center_size(Pos2::new(c.x - 5.0 * s, c.y), Vec2::new(16.0 * s, 13.0 * s));
    p.rect_stroke(kb, CornerRadius::same((2.5 * s) as u8), stroke, StrokeKind::Inside);
    for dy in [4.5 * s, 8.5 * s] {
        p.line_segment(
            [
                Pos2::new(kb.left() + 3.0 * s, kb.top() + dy),
                Pos2::new(kb.right() - 3.0 * s, kb.top() + dy),
            ],
            Stroke::new(1.6 * s, glyph),
        );
    }
    // Mouse: a small rounded rectangle beside the keyboard, split into its
    // two buttons at the top.
    let mouse = Rect::from_center_size(Pos2::new(c.x + 9.5 * s, c.y), Vec2::new(7.0 * s, 13.0 * s));
    p.rect_stroke(mouse, CornerRadius::same((3.5 * s) as u8), stroke, StrokeKind::Inside);
    p.line_segment(
        [
            Pos2::new(mouse.center().x, mouse.top() + 1.5 * s),
            Pos2::new(mouse.center().x, mouse.top() + 6.0 * s),
        ],
        Stroke::new(1.6 * s, glyph),
    );
}

/// One line of text, vertically centred in `row`, starting at `x` and
/// truncated with an ellipsis at the row's right edge.
fn paint_label(p: &egui::Painter, text: &str, size: f32, color: Color32, x: f32, row: Rect) {
    let max_width = (row.right() - 8.0 - x).max(0.0);
    let galley = overlay::layout_truncated(p.ctx(), text, FontId::proportional(size), color, max_width);
    p.galley(Pos2::new(x, row.center().y - galley.size().y / 2.0), galley, color);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_menu::AppMenuItem;

    fn card(name: &str) -> FeedInfo {
        FeedInfo { name: name.to_string(), kind: FeedKind::Capture }
    }

    fn net(name: &str) -> FeedInfo {
        FeedInfo {
            name: name.to_string(),
            kind: FeedKind::Network { address: Some(("127.0.0.1".to_string(), 47989)), codec: None },
        }
    }

    fn vnc(name: &str) -> FeedInfo {
        FeedInfo {
            name: name.to_string(),
            kind: FeedKind::Network { address: Some(("127.0.0.1".to_string(), 5900)), codec: None },
        }
    }

    fn spice(name: &str) -> FeedInfo {
        FeedInfo {
            name: name.to_string(),
            kind: FeedKind::Network { address: Some(("127.0.0.1".to_string(), 61000)), codec: None },
        }
    }

    fn summary(sections: &[ListSection]) -> Vec<(Option<&str>, Vec<(Option<usize>, &str)>)> {
        sections
            .iter()
            .map(|s| (s.header, s.rows.iter().map(|r| (r.number, r.label.as_str())).collect()))
            .collect()
    }

    fn apps(titles: &[&str], current: &str) -> AppMenuState {
        let mut state = AppMenuState::default();
        let items = titles
            .iter()
            .enumerate()
            .map(|(i, t)| AppMenuItem { app_id: i as u32, title: t.to_string() })
            .collect();
        state.set_list(true, items, Some(current.to_string()));
        state
    }

    fn keys() -> MenuKeys {
        MenuKeys::from_names("F2", "F3")
    }

    fn press(code: KeyCode, kvm: bool, apps_available: bool, open: Option<ListKind>) -> ListAction {
        route_key(Some(code), ModifiersState::default(), &keys(), kvm, apps_available, open)
    }

    // R6-01: grouping keeps config order inside each group and config numbers.
    #[test]
    fn feeds_are_grouped_in_config_order_with_config_numbers() {
        let feeds = [card("A"), net("B"), card("C"), net("D")];
        let sections = feed_sections(&feeds, &[], &[], 0, None);
        assert_eq!(
            summary(&sections),
            vec![
                (Some("Capture cards"), vec![(Some(1), "A"), (Some(3), "C")]),
                (Some("Network"), vec![(Some(2), "B"), (Some(4), "D")]),
            ]
        );
    }

    // R6-01: a group with no feeds gets no header.
    #[test]
    fn empty_groups_are_left_out() {
        let sections = feed_sections(&[card("A")], &[], &[], 0, None);
        assert_eq!(summary(&sections), vec![(Some("Capture cards"), vec![(Some(1), "A")])]);
        let sections = feed_sections(&[net("B")], &[], &[], 0, None);
        assert_eq!(summary(&sections), vec![(Some("Network"), vec![(Some(1), "B")])]);
        assert!(feed_sections(&[], &[], &[], 0, None).is_empty());
    }

    // Story 9.2, task 4: VNC feeds sit under the neutral "Network" header,
    // not under a "Network (Sunshine)" one.
    #[test]
    fn vnc_feeds_share_the_neutral_network_header() {
        let feeds = [card("A"), vnc("Mac"), net("B")];
        let sections = feed_sections(&feeds, &[], &[], 0, None);
        assert_eq!(
            summary(&sections),
            vec![
                (Some("Capture cards"), vec![(Some(1), "A")]),
                (Some("Network"), vec![(Some(2), "Mac"), (Some(3), "B")]),
            ]
        );
        // A VNC-only setup still gets the neutral header.
        let sections = feed_sections(&[vnc("Mac")], &[], &[], 0, None);
        assert_eq!(summary(&sections), vec![(Some("Network"), vec![(Some(1), "Mac")])]);
    }

    // R6-02: exactly the active feed's row is marked, wherever grouping put it.
    #[test]
    fn only_the_active_feed_row_is_marked() {
        let feeds = [card("A"), net("B"), card("C")];
        let sections = feed_sections(&feeds, &[], &[], 1, None);
        let active: Vec<_> = sections
            .iter()
            .flat_map(|s| &s.rows)
            .filter(|r| r.active)
            .map(|r| r.label.as_str())
            .collect();
        assert_eq!(active, vec!["B"]);
    }

    // R6-02: the active row is the initial selection, in display order.
    #[test]
    fn opening_selects_the_active_row() {
        let feeds = [card("A"), net("B"), card("C")];
        let mut menu = ListMenu::default();
        menu.open(ListKind::Feeds, &feed_sections(&feeds, &[], &[], 1, None));
        assert_eq!(menu.selected(), 2, "display order is A, C, B");
        menu.open(ListKind::Feeds, &feed_sections(&feeds, &[], &[], 99, None));
        assert_eq!(menu.selected(), 0, "no active row: first row");
    }

    // R6-03: with KVM off the hotkeys open their list.
    #[test]
    fn hotkeys_open_lists_with_kvm_off() {
        assert_eq!(press(KeyCode::F2, false, true, None), ListAction::Open(ListKind::Feeds));
        assert_eq!(press(KeyCode::F3, false, true, None), ListAction::Open(ListKind::Apps));
        assert_eq!(press(KeyCode::F2, false, false, None), ListAction::Open(ListKind::Feeds));
    }

    // R6-03: F3 on a feed without an app list opens nothing.
    #[test]
    fn apps_hotkey_without_an_app_list_opens_nothing() {
        assert_eq!(press(KeyCode::F3, false, false, None), ListAction::Swallow);
        assert_eq!(press(KeyCode::F3, false, false, Some(ListKind::Feeds)), ListAction::Swallow);
    }

    // One list at a time: the other hotkey switches lists, the same one closes.
    #[test]
    fn only_one_list_is_open_at_a_time() {
        assert_eq!(press(KeyCode::F3, false, true, Some(ListKind::Feeds)), ListAction::Open(ListKind::Apps));
        assert_eq!(press(KeyCode::F2, false, true, Some(ListKind::Apps)), ListAction::Open(ListKind::Feeds));
        assert_eq!(press(KeyCode::F2, false, true, Some(ListKind::Feeds)), ListAction::Close);
        assert_eq!(press(KeyCode::F3, false, true, Some(ListKind::Apps)), ListAction::Close);

        let feeds = feed_sections(&[card("A")], &[], &[], 0, None);
        let app_rows = app_sections(&apps(&["Desktop"], "Desktop"));
        let mut menu = ListMenu::default();
        menu.open(ListKind::Feeds, &feeds);
        menu.open(ListKind::Apps, &app_rows);
        assert_eq!(menu.open_kind(), Some(ListKind::Apps));
    }

    // R6-04: with KVM on and no list open, the hotkeys belong to the target.
    #[test]
    fn hotkeys_are_forwarded_with_kvm_on() {
        assert_eq!(press(KeyCode::F2, true, true, None), ListAction::NotHandled);
        assert_eq!(press(KeyCode::F3, true, true, None), ListAction::NotHandled);
        assert_eq!(press(KeyCode::F3, true, false, None), ListAction::NotHandled);
    }

    // R6-05: with KVM on a hotkey may close an open list but never open one.
    #[test]
    fn hotkeys_only_close_with_kvm_on() {
        for open in [ListKind::Feeds, ListKind::Apps] {
            assert_eq!(press(KeyCode::F2, true, true, Some(open)), ListAction::Close);
            assert_eq!(press(KeyCode::F3, true, true, Some(open)), ListAction::Close);
        }
    }

    // R6-06: keys while a list is open.
    #[test]
    fn navigation_keys_while_open() {
        let open = Some(ListKind::Feeds);
        assert_eq!(press(KeyCode::Escape, false, true, open), ListAction::Close);
        assert_eq!(press(KeyCode::ArrowUp, false, true, open), ListAction::Move(-1));
        assert_eq!(press(KeyCode::ArrowDown, false, true, open), ListAction::Move(1));
        assert_eq!(press(KeyCode::Enter, false, true, open), ListAction::Pick);
        assert_eq!(press(KeyCode::NumpadEnter, false, true, open), ListAction::Pick);
        assert_eq!(press(KeyCode::KeyQ, false, true, open), ListAction::Swallow);
        assert_eq!(
            route_key(None, ModifiersState::default(), &keys(), false, true, open),
            ListAction::Swallow
        );
    }

    // With no list open, Escape and friends keep their normal meaning.
    #[test]
    fn navigation_keys_are_not_handled_while_closed() {
        for code in [KeyCode::Escape, KeyCode::ArrowUp, KeyCode::Enter, KeyCode::KeyQ, KeyCode::F9] {
            assert_eq!(press(code, false, true, None), ListAction::NotHandled);
        }
    }

    // R6-06: selection wraps in both directions.
    #[test]
    fn selection_wraps() {
        let sections = feed_sections(&[card("A"), card("B"), net("C")], &[], &[], 0, None);
        let mut menu = ListMenu::default();
        menu.open(ListKind::Feeds, &sections);
        menu.move_selection(-1, &sections);
        assert_eq!(menu.selected(), 2);
        menu.move_selection(1, &sections);
        assert_eq!(menu.selected(), 0);
        menu.move_selection(1, &sections);
        assert_eq!(menu.selected(), 1);
    }

    // R6-06: an empty list has nothing to pick.
    #[test]
    fn empty_list_picks_nothing() {
        let mut menu = ListMenu::default();
        menu.open(ListKind::Apps, &[]);
        menu.move_selection(1, &[]);
        assert_eq!(resolve_pick(ListKind::Apps, &[], menu.selected()), None);
    }

    // R6-07: a feed row resolves to its 1-based config number, not its row.
    #[test]
    fn feed_pick_uses_the_config_number() {
        let sections = feed_sections(&[card("A"), net("B"), card("C")], &[], &[], 0, None);
        assert_eq!(resolve_pick(ListKind::Feeds, &sections, 0), Some(Pick::Feed(1)));
        assert_eq!(resolve_pick(ListKind::Feeds, &sections, 1), Some(Pick::Feed(3)));
        assert_eq!(resolve_pick(ListKind::Feeds, &sections, 2), Some(Pick::Feed(2)));
        assert_eq!(resolve_pick(ListKind::Feeds, &sections, 3), None);
    }

    // R6-08: picking another app switches to it, picking the current one does not.
    #[test]
    fn app_pick_skips_the_streamed_app() {
        let sections = app_sections(&apps(&["Desktop", "Steam"], "Desktop"));
        assert_eq!(resolve_pick(ListKind::Apps, &sections, 0), None);
        assert_eq!(resolve_pick(ListKind::Apps, &sections, 1), Some(Pick::App("Steam".to_string())));
    }

    // R6-09: presence applies to capture cards by name, reachability to hosts by name.
    #[test]
    fn status_events_update_the_matching_feed() {
        let feeds = [card("A"), net("B"), card("C")];
        let mut status = vec![Availability::Unknown; 3];
        let mut claimed = vec![false; 3];
        let presence = |name: &str, present| FeedStatusEvent::Presence { name: name.to_string(), present };
        apply_status_event(&feeds, &mut status, &mut claimed, presence("C", true));
        apply_status_event(&feeds, &mut status, &mut claimed, presence("A", false));
        // The monitor also tracks the (path-less) network entry: ignored.
        apply_status_event(&feeds, &mut status, &mut claimed, presence("B", false));
        assert_eq!(status, [Availability::Down, Availability::Unknown, Availability::Up]);
        let reach = |name: &str| FeedStatusEvent::Reachability {
            name: name.to_string(),
            host: "127.0.0.1".to_string(),
            port: 47989,
            reachable: true,
        };
        apply_status_event(&feeds, &mut status, &mut claimed, reach("B"));
        // A card is never reachability-probed, and an unknown name hits nothing.
        apply_status_event(&feeds, &mut status, &mut claimed, reach("A"));
        apply_status_event(&feeds, &mut status, &mut claimed, reach("gone"));
        assert_eq!(status, [Availability::Down, Availability::Up, Availability::Up]);
    }

    // SPICE feeds are network targets like VNC: equal addresses match, a
    // different one does not. The protocol is gone from the feed kind, so a
    // SPICE feed and a VNC feed on one address are the same target.
    #[test]
    fn same_target_covers_spice() {
        let spice = |host: &str, port: u16| {
            FeedKind::Network { address: Some((host.to_string(), port)), codec: None }
        };
        let vnc = FeedKind::Network { address: Some(("10.0.0.1".to_string(), 5900)), codec: None };
        assert!(same_target(&spice("10.0.0.1", 5900), &spice("10.0.0.1", 5900)));
        assert!(!same_target(&spice("10.0.0.1", 5900), &spice("10.0.0.1", 5901)));
        assert!(same_target(&spice("10.0.0.1", 5900), &vnc));
    }

    /// The feed kind of a SPICE console of an Incus instance: a network
    /// source with no address. Its remote, project and instance are no
    /// longer part of the kind.
    fn incus() -> FeedKind {
        FeedKind::Network { address: None, codec: None }
    }

    // Every Incus feed is a network feed with no address: they are all the
    // same target, and a capture card never is.
    #[test]
    fn same_target_without_an_address() {
        let a = incus();
        assert!(same_target(&a, &a.clone()));
        assert!(same_target(&a, &incus()));
        assert!(!same_target(&a, &FeedKind::Capture) && !same_target(&FeedKind::Capture, &a));
    }

    #[test]
    fn an_incus_feed_is_listed_under_network_and_never_probed() {
        let feed = FeedInfo { name: "I".to_string(), kind: incus() };
        let mut table = table_with_status(vec![feed.clone()]);
        assert!(table.probes.is_empty());
        table.reconfigure(vec![feed.clone()]);
        assert!(table.probes.is_empty());

        let sections = feed_sections(&[feed], &[Availability::Unknown], &[false], 0, None);
        assert_eq!(summary(&sections), vec![(Some("Network"), vec![(Some(1), "I")])]);
    }

    // A SPICE feed gets its availability from reachability events, like the
    // GameStream and VNC feeds above.
    #[test]
    fn reachability_events_update_spice_feeds() {
        let feeds = [card("A"), spice("S"), vnc("V")];
        let mut status = vec![Availability::Unknown; 3];
        let mut claimed = vec![false; 3];
        let reach = FeedStatusEvent::Reachability {
            name: "S".to_string(),
            host: "127.0.0.1".to_string(),
            port: 61000,
            reachable: true,
        };
        apply_status_event(&feeds, &mut status, &mut claimed, reach);
        // Only the named SPICE feed moves; the card is never probed.
        assert_eq!(status, [Availability::Unknown, Availability::Up, Availability::Unknown]);
    }

    // Ticket 10: a Claim event marks the capture feed by name; network feeds
    // and unknown names are untouched.
    #[test]
    fn claim_events_mark_only_the_named_capture_feed() {
        let feeds = [card("A"), net("B"), card("C")];
        let mut status = vec![Availability::Unknown; 3];
        let mut claimed = vec![false; 3];
        let claim = |name: &str, claimed| FeedStatusEvent::Claim { name: name.to_string(), claimed };
        apply_status_event(&feeds, &mut status, &mut claimed, claim("C", true));
        apply_status_event(&feeds, &mut status, &mut claimed, claim("B", true));
        apply_status_event(&feeds, &mut status, &mut claimed, claim("gone", true));
        assert_eq!(claimed, [false, false, true]);
        apply_status_event(&feeds, &mut status, &mut claimed, claim("C", false));
        assert_eq!(claimed, [false, false, false]);
    }

    // Ticket 10: reconfigure keeps the claimed flag of a feed that stays the
    // same place, and resets it for new feeds.
    #[test]
    fn reconfigure_carries_claimed_flags() {
        let (tx, rx) = crossbeam::channel::unbounded();
        let mut table = FeedTable::new(vec![card("A"), card("B")], tx.clone(), rx);
        tx.send(FeedStatusEvent::Claim { name: "B".to_string(), claimed: true }).expect("send");
        assert!(table.drain());
        assert_eq!(table.claimed(), [false, true]);
        // Same feeds, same targets: the flag survives.
        table.reconfigure(vec![card("A"), card("B")]);
        assert_eq!(table.claimed(), [false, true]);
        // A new feed starts unclaimed; a removed one is gone.
        table.reconfigure(vec![card("A"), card("C")]);
        assert_eq!(table.claimed(), [false, false]);
    }

    // Ticket 10: the claims worker reports a held device as claimed and
    // exits promptly when its stop sender is dropped.
    // Linux only: elsewhere the lock would land in the real settings folder.
    #[cfg(target_os = "linux")]
    #[test]
    fn claims_worker_reports_held_devices_and_stops_on_sender_drop() {
        let unique = format!("/dev/v4l/by-id/claims-worker-test-{}-{}", std::process::id(), line!());
        let held = device_manager::claims::try_claim(&unique).expect("claim");
        let (tx, rx) = crossbeam::channel::unbounded();
        let stop_tx = spawn_claims_worker(vec![("Held".to_string(), unique.clone())], tx).expect("spawn");
        // First sweep runs immediately: the held path is claimed elsewhere.
        let event = rx.recv_timeout(Duration::from_secs(5)).expect("first Claim event");
        assert_eq!(event, FeedStatusEvent::Claim { name: "Held".to_string(), claimed: true });
        // Dropping the stop sender ends the worker: after it, a state change
        // on disk must NOT produce another event.
        drop(stop_tx);
        std::thread::sleep(Duration::from_millis(100));
        drop(held);
        assert!(
            rx.recv_timeout(Duration::from_millis(2500)).is_err(),
            "worker must have exited when the stop sender was dropped"
        );
    }

    // Ticket 10: a claimed capture row gets the suffix and the claimed flag;
    // the active feed is never marked, network feeds never are.
    #[test]
    fn claimed_capture_rows_get_the_suffix_and_active_never_does() {
        let feeds = [card("A"), card("B"), net("C")];
        let status = [Availability::Up; 3];
        let claimed = [true, true, true];
        // Active feed is 0 ("A"): only "B" may show the suffix.
        let sections = feed_sections(&feeds, &status, &claimed, 0, None);
        let rows: Vec<&ListRow> = sections.iter().flat_map(|s| s.rows.iter()).collect();
        let a = rows.iter().find(|r| r.label.starts_with('A')).expect("row A");
        assert_eq!(a.label, "A", "active feed is never marked claimed");
        assert!(!a.claimed);
        let b = rows.iter().find(|r| r.label.starts_with('B')).expect("row B");
        assert_eq!(b.label, "B · in another window");
        assert!(b.claimed);
        let c = rows.iter().find(|r| r.label.starts_with('C')).expect("row C");
        assert_eq!(c.label, "C", "network feeds are never marked claimed");
        assert!(!c.claimed);
        // Empty claimed slice (worker not running): nothing marked.
        let sections = feed_sections(&feeds, &status, &[], 0, None);
        let rows: Vec<&ListRow> = sections.iter().flat_map(|s| s.rows.iter()).collect();
        assert!(rows.iter().all(|r| !r.claimed && !r.label.contains("another window")));
    }

    fn table_with_status(feeds: Vec<FeedInfo>) -> FeedTable {
        let (tx, rx) = crossbeam::channel::unbounded();
        FeedTable::new(feeds, tx, rx)
    }

    fn net_at(name: &str, host: &str, port: u16) -> FeedInfo {
        FeedInfo {
            name: name.to_string(),
            kind: FeedKind::Network { address: Some((host.to_string(), port)), codec: None },
        }
    }

    #[test]
    fn reconfigure_keeps_availability_by_name_and_resets_new_feeds() {
        let mut table = table_with_status(vec![card("A"), net_at("B", "127.0.0.1", 9), card("C")]);
        table.status = vec![Availability::Up, Availability::Down, Availability::Up];

        // Reorder, drop C, add D.
        table.reconfigure(vec![net_at("B", "127.0.0.1", 9), card("A"), card("D")]);

        assert_eq!(table.feeds().iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["B", "A", "D"]);
        assert_eq!(table.status(), [Availability::Down, Availability::Up, Availability::Unknown]);
    }

    #[test]
    fn reconfigure_resets_a_feed_whose_target_changed() {
        let mut table = table_with_status(vec![net_at("B", "127.0.0.1", 9), card("C")]);
        table.status = vec![Availability::Up, Availability::Up];
        // B moves to another host; C is now a network feed of the same name.
        table.reconfigure(vec![net_at("B", "127.0.0.2", 9), net_at("C", "127.0.0.1", 9)]);
        assert_eq!(table.status(), [Availability::Unknown, Availability::Unknown]);
        // A codec change alone keeps what was learned about the host.
        let mut table = table_with_status(vec![net_at("B", "127.0.0.1", 9)]);
        table.status = vec![Availability::Up];
        table.reconfigure(vec![FeedInfo {
            name: "B".to_string(),
            kind: FeedKind::Network { address: Some(("127.0.0.1".to_string(), 9)), codec: Some("HEVC".to_string()) },
        }]);
        assert_eq!(table.status(), [Availability::Up]);
    }

    #[test]
    fn reconfigure_restarts_one_probe_worker_per_network_feed() {
        let mut table = table_with_status(vec![net_at("B", "127.0.0.1", 9), net_at("D", "127.0.0.1", 9)]);
        assert_eq!(table.probes.len(), 2);
        table.reconfigure(vec![card("A"), net_at("B", "127.0.0.1", 9)]);
        assert_eq!(table.probes.len(), 1);
        table.reconfigure(Vec::new());
        assert_eq!(table.probes.len(), 0);
        assert!(table.feeds().is_empty() && table.status().is_empty());
    }

    #[test]
    fn reconfigure_on_an_unwired_table_just_replaces_the_list() {
        let mut table = FeedTable::default();
        table.reconfigure(vec![card("A"), net_at("B", "127.0.0.1", 9)]);
        assert_eq!(table.feeds().len(), 2);
        assert!(table.probes.is_empty(), "no status channel, so no probe workers");
    }

    #[test]
    fn late_reachability_for_a_gone_name_is_ignored_after_reconfigure() {
        let (tx, rx) = crossbeam::channel::unbounded();
        let mut table = FeedTable::new(vec![net_at("Old", "127.0.0.1", 9), net_at("Keep", "127.0.0.1", 9)], tx.clone(), rx);
        table.reconfigure(vec![net_at("Keep", "127.0.0.1", 9), net_at("New", "127.0.0.1", 9)]);
        // A result from the old workers, by name, after the list changed.
        let reach = |name: &str, host: &str| FeedStatusEvent::Reachability {
            name: name.to_string(),
            host: host.to_string(),
            port: 9,
            reachable: true,
        };
        let _ = tx.send(reach("Old", "127.0.0.1"));
        let _ = tx.send(reach("Keep", "127.0.0.1"));
        assert!(table.drain());
        assert_eq!(table.status(), [Availability::Up, Availability::Unknown]);
    }

    #[test]
    fn late_reachability_for_an_old_host_is_ignored_after_reconfigure() {
        let (tx, rx) = crossbeam::channel::unbounded();
        let mut table = FeedTable::new(vec![net_at("Remote", "10.0.0.5", 47989)], tx.clone(), rx);
        table.reconfigure(vec![net_at("Remote", "10.0.0.6", 47989)]);
        // The old worker finishes probing the old host after the edit.
        let _ = tx.send(FeedStatusEvent::Reachability {
            name: "Remote".to_string(),
            host: "10.0.0.5".to_string(),
            port: 47989,
            reachable: true,
        });
        table.drain();
        assert_eq!(table.status(), [Availability::Unknown]);
    }

    #[test]
    fn reconfigured_probe_workers_report_under_the_feed_name() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let mut table = table_with_status(vec![card("A")]);
        table.reconfigure(vec![card("A"), net_at("B", "127.0.0.1", port)]);
        table.request_probes();
        let deadline = Instant::now() + Duration::from_secs(5);
        while table.status()[1] == Availability::Unknown && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
            table.drain();
        }
        assert_eq!(table.status(), [Availability::Unknown, Availability::Up]);
    }

    // R6-09: the active row prefers the live session status.
    #[test]
    fn live_status_overrides_only_the_active_row() {
        let feeds = [net("B"), net("D")];
        let status = [Availability::Down, Availability::Down];
        let sections = feed_sections(&feeds, &status, &[], 0, Some(Availability::Up));
        let dots: Vec<_> = sections[0].rows.iter().map(|r| r.dot).collect();
        assert_eq!(dots, vec![Some(Availability::Up), Some(Availability::Down)]);
    }

    // R6-09: the probe itself, against local sockets only.
    #[test]
    fn probe_reports_listening_and_closed_ports() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        assert!(probe_host("127.0.0.1", port, PROBE_TIMEOUT));
        drop(listener);
        assert!(!probe_host("127.0.0.1", port, PROBE_TIMEOUT));
    }

    // R6-09: a name that cannot resolve is unreachable.
    #[test]
    fn probe_treats_resolution_failure_as_unreachable() {
        assert!(!probe_host("", 47989, PROBE_TIMEOUT));
    }

    // R6-09: requesting a probe delivers a result over the channel.
    #[test]
    fn requested_probe_arrives_over_the_channel() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let feeds = vec![
            card("A"),
            FeedInfo {
                name: "B".to_string(),
                kind: FeedKind::Network { address: Some(("127.0.0.1".to_string(), port)), codec: None },
            },
        ];
        let (tx, rx) = crossbeam::channel::unbounded();
        let mut table = FeedTable::new(feeds, tx, rx);
        assert_eq!(table.status(), [Availability::Unknown, Availability::Unknown]);
        table.request_probes();
        let deadline = Instant::now() + Duration::from_secs(5);
        while table.status()[1] == Availability::Unknown && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
            table.drain();
        }
        assert_eq!(table.status(), [Availability::Unknown, Availability::Up]);
    }

    // R6-10: custom names, including a modifier.
    #[test]
    fn custom_hotkeys_honour_their_modifier() {
        let keys = MenuKeys::from_names("Shift+F6", "F6");
        let shift = ModifiersState::new(true, false, false, false);
        let route = |mods| route_key(Some(KeyCode::F6), mods, &keys, false, true, None);
        assert_eq!(route(shift), ListAction::Open(ListKind::Feeds));
        assert_eq!(route(ModifiersState::default()), ListAction::Open(ListKind::Apps));

        let only_shift = MenuKeys::from_names("Shift+F6", "F7");
        assert_eq!(
            route_key(Some(KeyCode::F6), ModifiersState::default(), &only_shift, false, true, None),
            ListAction::NotHandled
        );
    }

    // R6-10: an unknown key name disables that hotkey only.
    #[test]
    fn unknown_hotkey_name_disables_that_hotkey() {
        let keys = MenuKeys::from_names("Nope", "F3");
        assert!(keys.feeds.is_none());
        assert!(keys.apps.is_some());
    }

    /// Runs the list headlessly, with `events` delivered on the last pass, and
    /// returns what was clicked.
    fn click_at(menu: &mut ListMenu, sections: &[ListSection], pos: Pos2) -> Option<ListClick> {
        let ctx = crate::egui_look::new_context();
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::default(),
        };
        let mut clicked = None;
        let frames = [
            vec![],
            vec![egui::Event::PointerMoved(pos)],
            vec![egui::Event::PointerMoved(pos), button(true), button(false)],
        ];
        for (n, events) in frames.into_iter().enumerate() {
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1920.0, 1080.0))),
                time: Some(n as f64 * 0.1),
                events,
                ..Default::default()
            };
            let _ = crate::egui_look::run_frame(&ctx, raw, |ui| {
                if let Some(row) = menu.render(ui.ctx(), sections) {
                    clicked = Some(row);
                }
            });
        }
        clicked
    }

    // The bar has more buttons to the right of "Apps".
    #[test]
    fn apps_list_opens_under_its_button() {
        let mut menu = ListMenu::default();
        let sections = app_sections(&apps(&["Steam"], ""));
        menu.open(ListKind::Apps, &sections);
        menu.set_apps_right(Some(1400.0));
        // The list spans 924..1400: its old place at the right end is empty.
        assert_eq!(click_at(&mut menu, &sections, Pos2::new(1700.0, 100.0)), None);
        assert_eq!(click_at(&mut menu, &sections, Pos2::new(1200.0, 100.0)), Some(ListClick::Row(0)));
        // A button too far left cannot push the list out of view.
        menu.set_apps_right(Some(100.0));
        assert_eq!(click_at(&mut menu, &sections, Pos2::new(300.0, 100.0)), Some(ListClick::Row(0)));
    }

    // R6-07/R6-08: a queued press + release on a row is a click on that row.
    // Row geometry at 1080p: list top 70, padding 8, title row 32, gap 2,
    // header 38, rows 48, gap 2.
    #[test]
    fn click_on_a_feed_row_reports_that_row() {
        let sections = feed_sections(&[card("A"), card("B"), net("C")], &[], &[], 0, None);
        let mut menu = ListMenu::default();
        menu.open(ListKind::Feeds, &sections);
        let second_row = Pos2::new(
            120.0,
            70.0 + 8.0 + 32.0 + 2.0 + 38.0 + 2.0 + 48.0 + 2.0 + 24.0,
        );
        assert_eq!(click_at(&mut menu, &sections, second_row), Some(ListClick::Row(1)));
    }

    #[test]
    fn click_on_an_app_row_reports_that_row() {
        let sections = app_sections(&apps(&["Desktop", "Steam", "Heroic"], "Desktop"));
        let mut menu = ListMenu::default();
        menu.open(ListKind::Apps, &sections);
        let third_row = Pos2::new(1920.0 - 120.0, 70.0 + 8.0 + 2.0 * 50.0 + 24.0);
        assert_eq!(click_at(&mut menu, &sections, third_row), Some(ListClick::Row(2)));
    }

    /// Draws `menu` headlessly (three passes, like [`click_at`]) and returns
    /// the panel rect it ended with.
    fn drawn_panel(menu: &mut ListMenu, sections: &[ListSection]) -> Rect {
        let ctx = crate::egui_look::new_context();
        for n in 0..3 {
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1920.0, 1080.0))),
                time: Some(n as f64 * 0.1),
                ..Default::default()
            };
            let _ = crate::egui_look::run_frame(&ctx, raw, |ui| {
                menu.render(ui.ctx(), sections);
            });
        }
        menu.panel_rect().expect("the list drew a panel")
    }

    // Item 6.8: the drawn panel rect covers the rows and stops at the
    // panel's edges, so a press hit-test against it agrees with what is
    // painted.
    #[test]
    fn the_drawn_panel_rect_covers_the_rows_and_stops_at_its_edges() {
        let sections = feed_sections(&[card("A"), card("B")], &[], &[], 0, None);
        let mut menu = ListMenu::default();
        menu.open(ListKind::Feeds, &sections);
        let panel = drawn_panel(&mut menu, &sections);
        // The feeds panel starts under the bar at the left margin (12):
        // top 70, 540 points of content plus 8 points of padding each side.
        assert_eq!(panel.min, Pos2::new(12.0, 70.0));
        assert_eq!(panel.max.x, 12.0 + 8.0 + 540.0 + 8.0);
        // The panel reaches the bottom margin but not past it.
        assert!(panel.max.y <= 1080.0);
        // Row 1's centre (the click point of click_on_a_feed_row_reports_that_row)
        // and the title row are inside; points past the edges are outside.
        assert!(panel.contains(Pos2::new(120.0, 226.0)));
        assert!(panel.contains(Pos2::new(120.0, 78.0)), "the title row is inside");
        assert!(!panel.contains(Pos2::new(11.0, 200.0)), "left of the panel");
        assert!(!panel.contains(Pos2::new(panel.max.x + 1.0, 200.0)), "right of the panel");
        assert!(!panel.contains(Pos2::new(120.0, panel.max.y + 1.0)), "below the panel");

        // The apps list ends at its button: the rect stops at `apps_right`.
        let apps = app_sections(&apps(&["Steam"], ""));
        let mut menu = ListMenu::default();
        menu.open(ListKind::Apps, &apps);
        menu.set_apps_right(Some(1400.0));
        let panel = drawn_panel(&mut menu, &apps);
        assert_eq!(panel.max.x, 1400.0);
        assert!(panel.contains(Pos2::new(1400.0 - 120.0, 70.0 + 8.0 + 24.0)));
        assert!(!panel.contains(Pos2::new(1400.0 + 1.0, 100.0)));

        // Closing the list clears the rect; a stale rect never hit-tests.
        menu.close();
        assert!(menu.panel_rect().is_none());
    }

    /// Runs `render_list` headlessly and returns every drawn text, joined.
    /// An Area spends its first frames measuring itself, so run three passes
    /// like [`click_at`] does and collect from the last one.
    fn list_texts(kind: ListKind, sections: &[ListSection]) -> String {
        use egui::epaint::Shape;
        fn collect(shape: &Shape, out: &mut Vec<String>) {
            match shape {
                Shape::Text(t) => out.push(t.galley.text().to_string()),
                Shape::Vec(shapes) => {
                    for s in shapes {
                        collect(s, out);
                    }
                }
                _ => {}
            }
        }
        let ctx = crate::egui_look::new_context();
        let mut texts = Vec::new();
        for pass in 0..3 {
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1920.0, 1080.0))),
                time: Some(pass as f64 * 0.1),
                ..Default::default()
            };
            let output = crate::egui_look::run_frame(&ctx, raw, |ui| {
                let _ = render_list(ui.ctx(), kind, sections, 0, false, None);
            });
            texts.clear();
            for clipped in &output.shapes {
                collect(&clipped.shape, &mut texts);
            }
        }
        texts.join("\n")
    }

    // The feeds list is the "Round Table": a title row and the pounce hint
    // frame the sources, and the rows themselves stay clickable.
    #[test]
    fn feeds_list_has_round_table_title_and_pounce_hint() {
        let sections = feed_sections(&[card("A"), card("B")], &[], &[], 0, None);
        let texts = list_texts(ListKind::Feeds, &sections);
        assert!(texts.contains("Round Table"), "texts: {texts}");
        assert!(texts.contains("Your sources"), "texts: {texts}");
        assert!(texts.contains("Enter: pounce (switch source)"), "texts: {texts}");
        // The source rows are still drawn, and row 0 is still clickable at
        // its place (the title row does not change row indices).
        assert!(texts.contains("A"), "texts: {texts}");
        let mut menu = ListMenu::default();
        menu.open(ListKind::Feeds, &sections);
        let first_row = Pos2::new(120.0, 70.0 + 8.0 + 32.0 + 2.0 + 38.0 + 2.0 + 24.0);
        assert_eq!(click_at(&mut menu, &sections, first_row), Some(ListClick::Row(0)));
    }

    // The apps list keeps its plain look: none of the Round Table framing.
    #[test]
    fn apps_list_has_no_round_table_or_pounce_text() {
        let sections = app_sections(&apps(&["Desktop", "Steam"], "Desktop"));
        let texts = list_texts(ListKind::Apps, &sections);
        assert!(!texts.contains("Round Table"), "texts: {texts}");
        assert!(!texts.contains("Your sources"), "texts: {texts}");
        assert!(!texts.contains("pounce"), "texts: {texts}");
    }

    // ---- Ticket 11: open a source in a new window ----

    #[test]
    fn shift_enter_picks_the_selected_row_as_a_new_window() {
        let mods = ModifiersState::new(true, false, false, false);
        let action = route_key(Some(KeyCode::Enter), mods, &keys(), false, false, Some(ListKind::Feeds));
        assert_eq!(action, ListAction::PickNewWindow);
        // Numpad enter with shift too.
        let action = route_key(Some(KeyCode::NumpadEnter), mods, &keys(), false, false, Some(ListKind::Feeds));
        assert_eq!(action, ListAction::PickNewWindow);
        // Bare enter still picks the row.
        assert_eq!(press(KeyCode::Enter, false, false, Some(ListKind::Feeds)), ListAction::Pick);
    }

    #[test]
    fn resolve_new_window_pick_offers_only_eligible_feed_rows() {
        // A active, B claimed by another copy, C eligible; plus add-sources.
        let feeds = [card("A"), card("B"), card("C")];
        let mut sections = feed_sections(&feeds, &[], &[false, true, false], 0, None);
        sections.push(settings_section());
        assert_eq!(resolve_new_window_pick(ListKind::Feeds, &sections, 0), None); // active
        assert_eq!(resolve_new_window_pick(ListKind::Feeds, &sections, 1), None); // claimed
        assert_eq!(resolve_new_window_pick(ListKind::Feeds, &sections, 2), Some(Pick::NewWindow(3)));
        assert_eq!(resolve_new_window_pick(ListKind::Feeds, &sections, 3), None); // add-sources
        assert_eq!(resolve_new_window_pick(ListKind::Feeds, &sections, 9), None); // out of range
        // The apps list never offers it.
        let apps = app_sections(&apps(&["Desktop"], "Desktop"));
        assert_eq!(resolve_new_window_pick(ListKind::Apps, &apps, 0), None);
    }

    #[test]
    fn new_window_button_is_absent_on_active_and_claimed_rows() {
        let feeds = [card("A"), card("B")];
        let sections = feed_sections(&feeds, &[], &[false, true], 0, None);
        let rows: Vec<&ListRow> = sections.iter().flat_map(|s| s.rows.iter()).collect();
        assert!(!row_allows_new_window(rows[0])); // this copy's active feed
        assert!(!row_allows_new_window(rows[1])); // claimed by another copy
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(524.0, 48.0));
        assert!(new_window_button_rect(rows[0], rect, 1.0).is_none());
        assert!(new_window_button_rect(rows[1], rect, 1.0).is_none());
        // An eligible row gets a button inside its rect.
        let sections = feed_sections(&feeds, &[], &[], 99, None);
        let rows: Vec<&ListRow> = sections.iter().flat_map(|s| s.rows.iter()).collect();
        assert!(row_allows_new_window(rows[0]));
        let btn = new_window_button_rect(rows[0], rect, 1.0).expect("button on eligible row");
        assert!(rect.contains(btn.center()));
        assert!(btn.right() <= rect.right());
    }

    #[test]
    fn click_on_the_new_window_button_does_not_switch_feed() {
        // No active row (index 99), no claims: every row offers the button.
        let sections = feed_sections(&[card("A"), card("B")], &[], &[], 99, None);
        let mut menu = ListMenu::default();
        menu.open(ListKind::Feeds, &sections);
        // Row geometry at 1080p: list x 12, padding 8, title row 32, gap 2
        // -> rows span x 20..560; the button sits at the row's right edge
        // (x 518..554 at scale 1).
        let first_row_y = 70.0 + 8.0 + 32.0 + 2.0 + 38.0 + 2.0 + 24.0;
        let on_button = Pos2::new(540.0, first_row_y);
        assert_eq!(click_at(&mut menu, &sections, on_button), Some(ListClick::NewWindow(0)));
        // The rest of the row still switches the feed.
        let mut menu = ListMenu::default();
        menu.open(ListKind::Feeds, &sections);
        let on_label = Pos2::new(120.0, first_row_y);
        assert_eq!(click_at(&mut menu, &sections, on_label), Some(ListClick::Row(0)));
    }

    // ---- Task E: the auto-control toggle in the sources list ----

    #[test]
    fn plain_c_toggles_auto_control_only_in_the_feeds_list() {
        let none = ModifiersState::default();
        // A plain C in the feeds list claims the key.
        assert_eq!(
            route_key(Some(KeyCode::KeyC), none, &keys(), false, false, Some(ListKind::Feeds)),
            ListAction::ToggleAutoControl
        );
        // Not on the apps list, and not with no list open at all.
        assert_eq!(
            route_key(Some(KeyCode::KeyC), none, &keys(), false, false, Some(ListKind::Apps)),
            ListAction::Swallow
        );
        assert_eq!(
            route_key(Some(KeyCode::KeyC), none, &keys(), false, false, None),
            ListAction::NotHandled
        );
        // Every modifier turns it into a swallowed key (copy, paste, ...).
        let mods_all = [
            ModifiersState::new(true, false, false, false),
            ModifiersState::new(false, true, false, false),
            ModifiersState::new(false, false, true, false),
            ModifiersState::new(false, false, false, true),
        ];
        for mods in mods_all {
            assert_eq!(
                route_key(Some(KeyCode::KeyC), mods, &keys(), false, false, Some(ListKind::Feeds)),
                ListAction::Swallow,
                "modifiers {mods:?} must not toggle"
            );
        }
    }

    #[test]
    fn the_auto_control_button_owns_a_stable_rightmost_column() {
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(524.0, 48.0));
        let s = 1.0;
        let mk = |auto: Option<bool>, number: Option<usize>, active: bool| ListRow {
            number,
            label: "X".to_string(),
            dot: None,
            active,
            claimed: false,
            auto_control: auto,
        };
        // A row with both buttons and an active row with only the toggle:
        // the toggle sits at the same x in both.
        let both = mk(Some(false), Some(2), false);
        let only = mk(Some(true), Some(1), true);
        let both_btn = auto_control_button_rect(&both, rect, s).expect("button on both-button row");
        let only_btn = auto_control_button_rect(&only, rect, s).expect("button on auto-only row");
        assert_eq!(both_btn, only_btn);
        assert!(only_btn.right() <= rect.right());
        // The new-window button sits to the left of the toggle when both
        // are present, and keeps the right edge alone.
        let nw = new_window_button_rect(&both, rect, s).expect("button");
        assert!(nw.right() < both_btn.left());
        let plain = mk(None, Some(1), false);
        assert!(auto_control_button_rect(&plain, rect, s).is_none());
        let nw_plain = new_window_button_rect(&plain, rect, s).expect("button");
        assert_eq!(nw_plain.right(), rect.right() - 6.0 * s);
    }

    #[test]
    fn resolve_auto_control_only_offers_rows_with_the_button() {
        let feeds = [card("A"), card("B")];
        let mut sections = feed_sections(&feeds, &[], &[], 99, None);
        // Stamp the button like the window does: B offers it, off.
        sections[0].rows[1].auto_control = Some(false);
        sections.push(settings_section());
        assert_eq!(resolve_auto_control(&sections, 0), None); // A: no button
        assert_eq!(resolve_auto_control(&sections, 1), Some(2)); // B: feed 2
        assert_eq!(resolve_auto_control(&sections, 2), None); // add-sources
        assert_eq!(resolve_auto_control(&sections, 9), None); // out of range
        // The apps list never offers it.
        let apps = app_sections(&apps(&["Desktop"], "Desktop"));
        assert_eq!(resolve_auto_control(&apps, 0), None);
    }

    #[test]
    fn click_on_the_auto_control_button_toggles_it_and_does_not_pick() {
        // No active row (index 99), no claims: every row is a feed row; the
        // first offers the toggle.
        let mut sections = feed_sections(&[card("A"), card("B")], &[], &[], 99, None);
        sections[0].rows[0].auto_control = Some(false);
        let mut menu = ListMenu::default();
        menu.open(ListKind::Feeds, &sections);
        // Same geometry as the new-window test: rows span x 20..560; the
        // toggle owns the rightmost column (x 518..554 at scale 1).
        let first_row_y = 70.0 + 8.0 + 32.0 + 2.0 + 38.0 + 2.0 + 24.0;
        let on_button = Pos2::new(540.0, first_row_y);
        assert_eq!(click_at(&mut menu, &sections, on_button), Some(ListClick::AutoControl(0)));
        // The label still switches the feed.
        let mut menu = ListMenu::default();
        menu.open(ListKind::Feeds, &sections);
        let on_label = Pos2::new(120.0, first_row_y);
        assert_eq!(click_at(&mut menu, &sections, on_label), Some(ListClick::Row(0)));
    }

    #[test]
    fn the_c_hint_shows_only_when_a_row_offers_the_toggle() {
        let mut sections = feed_sections(&[card("A"), card("B")], &[], &[], 99, None);
        let plain = list_texts(ListKind::Feeds, &sections);
        assert!(!plain.contains("C: auto control"), "texts: {plain}");
        sections[0].rows[0].auto_control = Some(false);
        let with_button = list_texts(ListKind::Feeds, &sections);
        assert!(
            with_button.contains("C: auto control"),
            "texts: {with_button}"
        );
        // The Enter hint stays next to it.
        assert!(with_button.contains("Enter: pounce (switch source)"));
    }
}
