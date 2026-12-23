//! System clipboard for the settings panel and the welcome page (plan D1-D7).
//!
//! egui never touches the system clipboard itself: it emits
//! [`egui::OutputCommand::CopyText`] for copy/cut and expects the integration
//! to feed [`egui::Event::Paste`] back in. This module is that integration.
//!
//! Two rules shape it:
//!
//! * **INV-1 — nothing blocking on the winit thread.** Every `arboard` call
//!   (which can block for seconds on a stuck X11 owner or a Wayland
//!   data-control peer that never answers) runs on a worker thread. The event
//!   loop only ever does `try_send` / `try_recv` through [`ClipboardWorker`].
//! * **INV-3 — clipboard text may be a password.** The payload type
//!   [`ClipboardText`] redacts its `Debug`, and nothing here ever logs the
//!   text itself.
//!
//! The worker has two independent slots ([`ClipboardSlot`]): **paste** reads
//! and **copy** writes, each with its own thread, channels and at most one
//! job in flight, so a cut is never left waiting behind a hung read. The
//! backend factory runs inside the thread, before its first job: a slow or
//! failed open never touches the event loop, and a failure comes back as a
//! [`ClipboardReply::OpenFailed`].
//!
//! A Wayland read has no timeout, so a worker blocked in one can leak. A slot
//! request in flight for longer than [`ClipboardWorker::stuck_threshold`]
//! replaces the worker: the abandoned thread gets a cancelled flag — checked
//! before each job runs, so it never writes over newer text — its
//! [`JoinHandle`] is kept until the thread finishes, and only the still-stuck
//! threads count against [`MAX_ABANDONED_WORKERS`]; once they finish the cap
//! opens again.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::Arc;
#[cfg(test)]
use std::sync::Mutex;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use log::{debug, warn};
use winit::keyboard::{Key, KeyCode};

use crate::input::ModifiersState;
use crate::settings_panel::Section;

/// How long a clipboard request may be in flight before the worker assumes
/// its thread is stuck and replaces it (plan D4).
pub const STUCK_THRESHOLD: Duration = Duration::from_secs(5);

/// How many worker threads may be leaked by stuck clipboard reads before new
/// requests are refused (plan D4). Wayland reads have no timeout, so an
/// abandoned thread can stay blocked forever; this bounds the leak. Only
/// threads that are still stuck count — finished ones are reaped (K1).
pub const MAX_ABANDONED_WORKERS: usize = 3;

/// Clipboard text whose `Debug` never shows the content (INV-3: it may be a
/// password). Use [`ClipboardText::as_str`] / [`ClipboardText::into_string`]
/// at the points that really need the bytes.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct ClipboardText(String);

impl ClipboardText {
    pub fn new(text: String) -> Self {
        Self(text)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn into_string(self) -> String {
        self.0
    }

    /// Remove trailing CR/LF before a paste (plan D2): a line copied from an
    /// editor or a terminal must land as `host`, not `host\n`.
    pub fn sanitize_paste(text: &str) -> String {
        text.trim_end_matches(['\r', '\n']).to_string()
    }
}

impl std::fmt::Debug for ClipboardText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never the content: it may be a password (INV-3).
        f.write_str("ClipboardText(<redacted>)")
    }
}

/// Why a clipboard operation failed. The message is safe to log: it comes
/// from `arboard`/the fake and never contains clipboard content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipboardError {
    /// The clipboard could not be opened (no display server, no owner).
    Unavailable(String),
    /// The clipboard holds no text (only an image, or empty).
    NoText,
}

impl std::fmt::Display for ClipboardError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ClipboardError::Unavailable(m) => write!(f, "clipboard unavailable: {m}"),
            ClipboardError::NoText => write!(f, "clipboard holds no text"),
        }
    }
}

impl std::error::Error for ClipboardError {}

/// The system clipboard, abstracted so tests drive a fake (plan: "a trait
/// with a fake backend for tests"). Implementations are `Send` because each
/// worker thread owns one.
pub trait ClipboardBackend: Send {
    /// Read the current clipboard text. Blocking; may never return on a stuck
    /// owner.
    fn get_text(&mut self) -> Result<String, ClipboardError>;
    /// Write `text` to the clipboard. Blocking.
    fn set_text(&mut self, text: &str) -> Result<(), ClipboardError>;
}

/// The real backend: one `arboard::Clipboard` kept open for the life of a
/// worker thread.
pub struct SystemClipboard {
    clipboard: arboard::Clipboard,
}

impl SystemClipboard {
    pub fn new() -> Result<Self, ClipboardError> {
        arboard::Clipboard::new()
            .map(|clipboard| Self { clipboard })
            .map_err(|e| ClipboardError::Unavailable(e.to_string()))
    }
}

impl ClipboardBackend for SystemClipboard {
    fn get_text(&mut self) -> Result<String, ClipboardError> {
        self.clipboard.get_text().map_err(|e| match e {
            arboard::Error::ContentNotAvailable => ClipboardError::NoText,
            other => ClipboardError::Unavailable(other.to_string()),
        })
    }

    fn set_text(&mut self, text: &str) -> Result<(), ClipboardError> {
        self.clipboard.set_text(text).map_err(|e| match e {
            arboard::Error::ContentNotAvailable => ClipboardError::NoText,
            other => ClipboardError::Unavailable(other.to_string()),
        })
    }
}

/// Builds a fresh backend for a new worker thread. Production wraps
/// [`SystemClipboard`]; tests inject a fake. The factory runs inside the
/// worker thread, before its first job (K1), so it must not assume anything
/// about the calling thread.
pub type BackendFactory =
    Arc<dyn Fn() -> Result<Box<dyn ClipboardBackend>, ClipboardError> + Send + Sync>;

/// The production factory: a fresh `arboard` clipboard per worker.
#[cfg(not(test))]
pub fn system_backend_factory() -> BackendFactory {
    Arc::new(|| Ok(Box::new(SystemClipboard::new()?)))
}

/// Unit tests get an empty fake: opening a modal starts the copy worker, and
/// a test run must never touch the clipboard of the person running it.
#[cfg(test)]
pub fn system_backend_factory() -> BackendFactory {
    Arc::new(|| Ok(Box::new(FakeClipboard::empty())))
}

/// The two independent worker slots (K1): `Paste` reads, `Copy` writes. Each
/// has its own thread, channels and at most one job in flight, so a cut is
/// never left waiting behind a hung read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipboardSlot {
    Paste,
    Copy,
}

/// Identifies the context a clipboard request was made in, so a late reply
/// can be dropped when that context has moved on (plan D5). Every field is
/// public and free of secrets, so `Debug` is safe here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardToken {
    /// Bumped every time a modal (settings panel or welcome page) opens or
    /// closes; a close-and-reopen invalidates in-flight requests.
    pub modal_session: u64,
    /// The settings section open when the request was made.
    pub section: Section,
    /// The selected source row when the request was made.
    pub source: usize,
    /// The egui widget that had focus when the request was made.
    pub focused: Option<egui::Id>,
    /// K3: raised whenever the settings panel's source list or selection
    /// changes, or the welcome page's card rows change — removing, moving,
    /// duplicating or undoing a row must not leave a paste in flight
    /// landing in another source under the same row number.
    pub generation: u64,
}

/// Work handed to a slot thread. A slot carries at most one job at a time;
/// the copy slot keeps its next text outside the channel (K1).
#[derive(Debug)]
enum SlotJob {
    /// Read the clipboard and reply with its text.
    Paste(ClipboardToken),
    /// Put `text` on the clipboard (the result of an egui copy/cut).
    Set { text: ClipboardText, token: ClipboardToken },
}

/// A worker's answer. The paste payload redacts its `Debug` (INV-3).
#[derive(Debug)]
pub enum ClipboardReply {
    /// A paste read finished (successfully or not).
    Paste {
        token: ClipboardToken,
        result: Result<ClipboardText, ClipboardError>,
    },
    /// A set-text finished (successfully or not).
    Set {
        token: ClipboardToken,
        result: Result<(), ClipboardError>,
    },
    /// The slot's backend factory failed to open the clipboard before any
    /// job ran (K1: a failure to open is sent back as a reply). The thread
    /// exits after sending this.
    OpenFailed {
        slot: ClipboardSlot,
        error: ClipboardError,
    },
}

impl ClipboardReply {
    /// Which slot the reply came from.
    pub fn slot(&self) -> ClipboardSlot {
        match self {
            ClipboardReply::Paste { .. } => ClipboardSlot::Paste,
            ClipboardReply::Set { .. } => ClipboardSlot::Copy,
            ClipboardReply::OpenFailed { slot, .. } => *slot,
        }
    }
}

/// One slot's thread: its channels, the join handle and the cancelled flag.
struct SlotWorker {
    job_tx: Sender<SlotJob>,
    reply_rx: Receiver<ClipboardReply>,
    join: JoinHandle<()>,
    /// Set when the worker is abandoned (K1). The thread checks it before
    /// each job runs, so an abandoned worker never writes over newer text.
    cancelled: Arc<AtomicBool>,
    /// When the current in-flight thing began: the worker's open (set at
    /// spawn) or its sent job (reset at send). `None` once a reply arrived
    /// and no job is queued. A finished open sends no reply, so this stays
    /// `Some` while an opened worker sits idle — `opened` and `job_sent`
    /// tell stuck detection whether it is really in flight (L1a).
    in_flight_since: Option<Instant>,
    /// True once a job has been sent to this worker. A pre-warm open that is
    /// still running does not count as a job in flight: a copy still goes
    /// out and queues behind the open.
    job_sent: bool,
    /// Set by the worker thread (SeqCst) right after its backend factory
    /// returned Ok (L1a). A worker that has opened and has no job sent is
    /// idle and healthy: a successful open sends no reply, so `in_flight_since`
    /// alone would wrongly count it as stuck once the threshold passes.
    opened: Arc<AtomicBool>,
}

/// The paste slot: at most one read in flight; a repeat while one is ignored
/// (D7), a stuck one is replaced after the threshold (D4).
#[derive(Default)]
struct PasteSlot {
    worker: Option<SlotWorker>,
    /// L1c: set when this slot's backend open failed. Further requests are
    /// refused without re-opening; the next modal open's pre-warm clears it.
    open_failed: bool,
}

/// The copy slot: keeps the text in flight and one `next` text outside the
/// channel; a newer copy replaces `next`, and `next` goes out on the reply
/// (K1). Text left in `next` when it cannot be sent is dropped, never
/// written later (L1d).
#[derive(Default)]
struct CopySlot {
    worker: Option<SlotWorker>,
    /// The newest copy not yet handed to a worker. A worker stuck behind it
    /// is replaced by [`ClipboardWorker::poll_reply`], and text still here
    /// when the send cannot happen is dropped (L1d).
    next: Option<(ClipboardText, ClipboardToken)>,
    /// L1c: set when this slot's backend open failed. Further copies are
    /// refused without re-opening; the next modal open's pre-warm clears it.
    open_failed: bool,
}

/// Owns the clipboard worker threads. `WindowManager` keeps it for the whole
/// run, so a copy outlives the panel that started it. The event loop only
/// calls the `try_send`/`try_recv` methods here (INV-1).
pub struct ClipboardWorker {
    factory: BackendFactory,
    paste: PasteSlot,
    copy: CopySlot,
    /// Abandoned (stuck) workers. Their join handles are kept and the
    /// finished ones dropped; only the still-stuck threads count against
    /// [`MAX_ABANDONED_WORKERS`] (K1).
    abandoned: Vec<(ClipboardSlot, JoinHandle<()>)>,
    warned_abandoned: bool,
    warned_unavailable: bool,
    stuck_threshold: Duration,
}

impl ClipboardWorker {
    pub fn new(factory: BackendFactory) -> Self {
        Self {
            factory,
            paste: PasteSlot::default(),
            copy: CopySlot::default(),
            abandoned: Vec::new(),
            warned_abandoned: false,
            warned_unavailable: false,
            stuck_threshold: STUCK_THRESHOLD,
        }
    }

    /// Shorten the stuck threshold (tests only; production keeps 5 s).
    #[cfg(test)]
    pub fn with_stuck_threshold(mut self, d: Duration) -> Self {
        self.stuck_threshold = d;
        self
    }

    /// Whether a paste read is currently in flight (plan D7: repeats while a
    /// paste is in flight are ignored).
    pub fn paste_in_flight(&self) -> bool {
        self.paste
            .worker
            .as_ref()
            .is_some_and(|w| w.job_sent && w.in_flight_since.is_some())
    }

    /// Whether any worker exists right now (used by tests and by the
    /// refused-request path).
    pub fn has_live_worker(&self) -> bool {
        self.paste.worker.is_some() || self.copy.worker.is_some()
    }

    /// K4/L1b: whether a cut may push `Event::Cut` right now. True only
    /// when the copy worker has opened (the factory returned Ok), has no
    /// job in flight, its thread is still alive, and no newer text waits in
    /// `next`. While the first open is still running — and after it failed,
    /// which retires the worker — this is false, so the cut chord is
    /// consumed and the field keeps its text instead of losing it.
    pub fn cut_ready(&self) -> bool {
        if self.copy.next.is_some() {
            return false;
        }
        self.copy
            .worker
            .as_ref()
            .is_some_and(|w| w.opened.load(Ordering::SeqCst) && !w.job_sent && !w.join.is_finished())
    }

    /// K4: start the copy worker when a modal opens (plan K4). The factory
    /// runs inside the thread, so the open itself is off the event loop; a
    /// failure comes back as a [`ClipboardReply::OpenFailed`] reply. A
    /// previous failed open does not block this retry: the L1c `open_failed`
    /// flags are cleared here, so every modal open re-probes both slots.
    /// Any `next` text left behind is dropped, not flushed (L1d): opening a
    /// modal never writes old text. Called on every modal open, so a
    /// failed open is only retried then. A worker stuck in its open (or in
    /// a job) is replaced here, within the abandoned cap (L1a).
    pub fn prewarm_copy(&mut self) {
        // L1c: every modal open re-probes; a previous failed open blocks
        // per-request retries only, never the next pre-warm.
        self.paste.open_failed = false;
        self.copy.open_failed = false;
        // L1d: opening a modal never writes old text — a `next` left behind
        // by a stuck worker is dropped here, not flushed onto a fresh one.
        self.copy.next = None;
        self.reap_abandoned();
        if self.is_stuck(&self.copy.worker) && self.live_abandoned() < MAX_ABANDONED_WORKERS {
            self.abandon(ClipboardSlot::Copy);
        }
        if self.copy.worker.is_none() {
            let _ = self.spawn(ClipboardSlot::Copy);
        }
    }

    /// Request a paste. Returns `false` when the request was ignored (a paste
    /// is already in flight, D7) or refused (the abandoned-worker cap, D4,
    /// or the thread could not be started).
    pub fn request_paste(&mut self, token: ClipboardToken) -> bool {
        self.reap_abandoned();
        // D7: a repeat while a paste is in flight is ignored, but only while
        // the worker is still healthy; a stuck worker is replaced instead.
        if self.paste_in_flight() {
            if !self.is_stuck(&self.paste.worker) {
                debug!("Clipboard: paste repeat ignored (one already in flight)");
                return false;
            }
            // D4: the worker is stuck; replace it — but only while the cap
            // allows a new worker. At the cap the stuck worker stays and the
            // request is refused (the leak stays bounded).
            if self.live_abandoned() >= MAX_ABANDONED_WORKERS {
                return false;
            }
            self.abandon(ClipboardSlot::Paste);
        }
        self.paste_send(token)
    }

    /// Hand `text` to the clipboard (the payload of an egui copy/cut). The
    /// copy slot keeps the text in flight and one `next` text: a newer copy
    /// replaces `next`, and `next` goes out on the reply (K1). Returns
    /// `false` when the text was dropped instead of sent (L1d): the copy
    /// open failed earlier in this modal session (L1c), the worker is stuck
    /// at the abandoned cap, or no worker could be had and the send failed.
    pub fn request_set_text(&mut self, text: ClipboardText, token: ClipboardToken) -> bool {
        self.reap_abandoned();
        // L1c: the copy open failed and only the next modal open retries it;
        // do not queue the text for a worker that will never come.
        if self.copy.open_failed {
            return false;
        }
        // K1: the newest copy wins; it replaces any `next` still waiting.
        self.copy.next = Some((text, token));
        self.copy_flush()
    }

    /// Send the queued `next` text when the copy worker can take a job
    /// (K1): at most one job in flight, a stuck worker replaced, a gone
    /// thread restarted and sent again. Text that cannot be sent now is
    /// dropped, not kept for later (L1d).
    fn copy_flush(&mut self) -> bool {
        // A stuck worker is replaced; the newest text goes to a fresh one.
        // At the abandoned cap the stuck worker stays (bounded leak) and the
        // text is dropped: it is never written later over newer text (L1d).
        if self.is_stuck(&self.copy.worker) {
            if self.live_abandoned() >= MAX_ABANDONED_WORKERS {
                self.copy.next = None;
                return false;
            }
            self.abandon(ClipboardSlot::Copy);
        }
        let Some((text, token)) = self.copy.next.take() else {
            return true; // nothing queued
        };
        // At most one job in flight: keep `next` until the reply arrives. A
        // pre-warm open still running does not block the send — the job
        // queues behind it (the thread runs jobs after its open).
        if self
            .copy
            .worker
            .as_ref()
            .is_some_and(|w| w.job_sent && w.in_flight_since.is_some())
        {
            self.copy.next = Some((text, token));
            return true;
        }
        // No worker, or its thread is gone: start one and send again (K1) —
        // once. A spawn refusal or a second failed send drops the text (L1d).
        let mut pending = (text, token);
        for attempt in 0..2 {
            if self.copy.worker.is_none() && !self.spawn(ClipboardSlot::Copy) {
                // L1d: the text goes with `pending`, dropped — not put back.
                return false;
            }
            // Move the text into this attempt; the `Err` arm puts it back.
            let (text, token) = pending;
            // The check above spawns a worker when the slot is empty, so
            // this is Some in practice; without a worker there is nothing
            // to send to and the text is dropped (L1d).
            let Some(worker) = self.copy.worker.as_mut() else {
                return false;
            };
            let sent = worker.job_tx.send(SlotJob::Set { text, token });
            match sent {
                Ok(()) => {
                    worker.job_sent = true;
                    worker.in_flight_since = Some(Instant::now());
                    return true;
                }
                // `SendError` carries the job back: the thread is gone.
                Err(mpsc::SendError(job)) => {
                    // The copy slot only sends Set jobs; anything else is
                    // not ours to send, and the text goes with it (L1d).
                    let SlotJob::Set { text, token } = job else {
                        return false;
                    };
                    // It may have gone because the open failed, with that
                    // answer not polled yet: then there is no retry (L1c).
                    let answer = worker.reply_rx.try_recv();
                    self.copy.worker = None;
                    if let Ok(ClipboardReply::OpenFailed { slot, error }) = answer {
                        self.note_open_failed(slot, &error);
                        return false;
                    }
                    pending = (text, token);
                    if attempt == 1 {
                        // L1d: the second attempt failed too — the text is
                        // dropped, not put back into `next`.
                        return false;
                    }
                }
            }
        }
        false
    }

    /// Send a paste job, spawning a worker when there is none.
    fn paste_send(&mut self, token: ClipboardToken) -> bool {
        if self.paste.worker.is_none() && !self.spawn(ClipboardSlot::Paste) {
            return false;
        }
        if self.paste_dispatch(&token) {
            return true;
        }
        // The thread is gone before taking the job: start a new one and send
        // again — once (K1).
        self.paste.worker = None;
        if !self.spawn(ClipboardSlot::Paste) {
            return false;
        }
        self.paste_dispatch(&token)
    }

    /// Hand one paste job to the existing worker.
    fn paste_dispatch(&mut self, token: &ClipboardToken) -> bool {
        // Callers spawn a worker when the slot is empty, so this is Some in
        // practice; without one the job is not sent and the caller retries.
        let Some(worker) = self.paste.worker.as_mut() else {
            return false;
        };
        let sent = worker.job_tx.send(SlotJob::Paste(token.clone())).is_ok();
        if sent {
            worker.job_sent = true;
            worker.in_flight_since = Some(Instant::now());
        }
        sent
    }

    /// Whether the worker has had something in flight for longer than the
    /// stuck threshold (plan D4). An open that never returns counts: it is
    /// replaced like a stuck job. A worker that has opened and has no job
    /// sent is idle and healthy, never stuck (L1a) — a successful open sends
    /// no reply, so `in_flight_since` alone would count it as stuck.
    fn is_stuck(&self, worker: &Option<SlotWorker>) -> bool {
        worker.as_ref().is_some_and(|w| {
            if w.opened.load(Ordering::SeqCst) && !w.job_sent {
                return false;
            }
            w.in_flight_since
                .is_some_and(|t| t.elapsed() >= self.stuck_threshold)
        })
    }

    /// Drop finished abandoned workers; only the threads that are still
    /// stuck count against the cap, so it opens again once they end (K1).
    fn reap_abandoned(&mut self) {
        let before = self.abandoned.len();
        self.abandoned.retain(|(_, join)| !join.is_finished());
        if self.abandoned.len() < MAX_ABANDONED_WORKERS && self.abandoned.len() < before {
            // The cap opened again: a later refusal warns once more.
            self.warned_abandoned = false;
        }
    }

    fn live_abandoned(&self) -> usize {
        self.abandoned
            .iter()
            .filter(|(_, join)| !join.is_finished())
            .count()
    }

    /// Abandon a slot's worker: set its cancelled flag (the thread checks it
    /// before each job runs, K1), drop its channels and keep the join handle
    /// until the thread finishes. The stuck worker's in-flight work is gone;
    /// the copy slot's newest `next` (if any) goes to the fresh worker.
    fn abandon(&mut self, slot: ClipboardSlot) {
        let worker = match slot {
            ClipboardSlot::Paste => self.paste.worker.take(),
            ClipboardSlot::Copy => self.copy.worker.take(),
        };
        if let Some(worker) = worker {
            worker.cancelled.store(true, Ordering::SeqCst);
            self.abandoned.push((slot, worker.join));
            debug!(
                "Clipboard: replacing a {:?} worker stuck in a read (abandoned {})",
                slot,
                self.live_abandoned()
            );
        }
    }

    /// Spawn a fresh worker thread for `slot`. The factory runs inside the
    /// thread (K1), so nothing blocking happens here. Returns `false` (with
    /// a single warning) when the abandoned cap is reached or the thread
    /// could not be started.
    fn spawn(&mut self, slot: ClipboardSlot) -> bool {
        // L1c: a slot whose open failed is not re-opened per request; only
        // the next modal open's pre-warm clears the flag. No log line: the
        // failure was already warned about when the reply arrived.
        let failed = match slot {
            ClipboardSlot::Paste => self.paste.open_failed,
            ClipboardSlot::Copy => self.copy.open_failed,
        };
        if failed {
            return false;
        }
        if self.live_abandoned() >= MAX_ABANDONED_WORKERS {
            if !self.warned_abandoned {
                warn!(
                    "Clipboard: {} worker threads are stuck in reads; further clipboard requests are refused",
                    MAX_ABANDONED_WORKERS
                );
                self.warned_abandoned = true;
            }
            return false;
        }
        let (job_tx, job_rx) = mpsc::channel();
        let (reply_tx, reply_rx) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let opened = Arc::new(AtomicBool::new(false));
        let factory = Arc::clone(&self.factory);
        let cancelled_thread = Arc::clone(&cancelled);
        let opened_thread = Arc::clone(&opened);
        let name = match slot {
            ClipboardSlot::Paste => "clipboard-paste",
            ClipboardSlot::Copy => "clipboard-copy",
        };
        // `thread::spawn` panics on failure; the builder's error is handled
        // instead (K1).
        let join = match thread::Builder::new()
            .name(name.to_string())
            .spawn(move || slot_thread(slot, factory, job_rx, reply_tx, cancelled_thread, opened_thread))
        {
            Ok(join) => join,
            Err(e) => {
                warn!("Clipboard: could not start the {name} worker thread: {e}");
                return false;
            }
        };
        let worker = SlotWorker {
            job_tx,
            reply_rx,
            join,
            cancelled,
            // The open is in flight from now: an open that never returns is
            // replaced like a stuck job (K1). The thread flips `opened` once
            // the factory succeeds (L1a).
            in_flight_since: Some(Instant::now()),
            job_sent: false,
            opened,
        };
        match slot {
            ClipboardSlot::Paste => self.paste.worker = Some(worker),
            ClipboardSlot::Copy => self.copy.worker = Some(worker),
        }
        true
    }

    /// Poll one reply without blocking, from either slot. Returns `None`
    /// when nothing arrived. The caller validates the token and acts on it.
    /// Side effects of the reply happen here: a `Set` reply flushes the
    /// queued `next` text (K1), and even with no reply a `next` stuck behind
    /// a stuck copy worker is flushed here — the stuck worker is replaced and
    /// `next` goes to a fresh one, so the copy is written promptly without
    /// another key press or modal open (L1d). The first failed open warns
    /// once (plan D6),
    /// and an `OpenFailed` reply sets the slot's `open_failed` flag (L1c):
    /// further requests for that slot are refused without re-opening until
    /// the next modal open's [`ClipboardWorker::prewarm_copy`] clears it.
    /// The failed copy slot's queued `next` is dropped here, before anything
    /// could flush it onto a fresh worker, so [`ClipboardWorker::cut_ready`]
    /// stays false until the next pre-warm opens a fresh one (L1b).
    pub fn poll_reply(&mut self) -> Option<ClipboardReply> {
        let reply = match Self::poll_slot(&mut self.paste.worker) {
            Some(reply) => Some(reply),
            None => Self::poll_slot(&mut self.copy.worker),
        };
        if let Some(reply) = &reply {
            match reply {
                ClipboardReply::Set { .. } => {
                    // K1: the copy worker is idle again — send `next`.
                    self.copy_flush();
                }
                ClipboardReply::OpenFailed { slot, error } => {
                    self.note_open_failed(*slot, error);
                }
                ClipboardReply::Paste { .. } => {}
            }
        }
        if self.copy.next.is_some() && self.is_stuck(&self.copy.worker) {
            // L1d: a copy waiting behind a stuck worker is sent by polling
            // alone. `copy_flush` replaces the stuck worker (within the cap)
            // and hands `next` to a fresh one; text it cannot send is
            // dropped, not kept for later.
            self.reap_abandoned();
            self.copy_flush();
        }
        reply
    }

    /// Mark a slot whose worker could not open the clipboard (L1c): it is not
    /// tried again until the next modal open, and a waiting copy is dropped.
    /// Warns the first time only.
    fn note_open_failed(&mut self, slot: ClipboardSlot, error: &ClipboardError) {
        match slot {
            ClipboardSlot::Paste => self.paste.open_failed = true,
            ClipboardSlot::Copy => {
                self.copy.open_failed = true;
                self.copy.next = None;
            }
        }
        if self.warned_unavailable {
            debug!("Clipboard: the {slot:?} worker could not open the clipboard: {error}");
        } else {
            warn!("Clipboard: the {slot:?} worker could not open the clipboard: {error}");
            self.warned_unavailable = true;
        }
    }

    /// Poll one slot. A worker whose thread died without answering is
    /// forgotten, so the next request spawns a fresh one; an `OpenFailed`
    /// reply likewise retires its worker (the thread exits after sending).
    fn poll_slot(worker_opt: &mut Option<SlotWorker>) -> Option<ClipboardReply> {
        let mut retire = false;
        let reply = {
            let worker = worker_opt.as_mut()?;
            match worker.reply_rx.try_recv() {
                Ok(reply) => {
                    worker.in_flight_since = None;
                    worker.job_sent = false;
                    if matches!(reply, ClipboardReply::OpenFailed { .. }) {
                        // The thread exits after this; retire it.
                        retire = true;
                    }
                    Some(reply)
                }
                Err(TryRecvError::Empty) => return None,
                Err(TryRecvError::Disconnected) => {
                    // The worker thread exited without answering: forget it
                    // so the next request spawns a fresh one.
                    retire = true;
                    None
                }
            }
        };
        if retire {
            *worker_opt = None;
        }
        reply
    }
}

/// The slot thread body: open the backend (the factory runs here, K1), then
/// serve jobs until the manager drops its sender. A cancelled worker stops
/// before running any job it picks up.
fn slot_thread(
    slot: ClipboardSlot,
    factory: BackendFactory,
    job_rx: Receiver<SlotJob>,
    reply_tx: Sender<ClipboardReply>,
    cancelled: Arc<AtomicBool>,
    opened: Arc<AtomicBool>,
) {
    let mut backend = match factory() {
        Ok(backend) => backend,
        Err(e) => {
            // K1: a failure to open is sent back as a reply; the thread exits.
            let _ = reply_tx.send(ClipboardReply::OpenFailed { slot, error: e });
            return;
        }
    };
    // L1a: the open succeeded and sends no reply, so mark it here before the
    // job loop: stuck detection must not count this idle worker as stuck.
    opened.store(true, Ordering::SeqCst);
    while let Ok(job) = job_rx.recv() {
        // A cancelled worker does not run jobs it picked up after being
        // abandoned (K1): it must never write over newer text.
        if cancelled.load(Ordering::SeqCst) {
            return;
        }
        let reply = match job {
            SlotJob::Paste(token) => ClipboardReply::Paste {
                token,
                result: backend.get_text().map(ClipboardText::new),
            },
            SlotJob::Set { text, token } => {
                // L1d: a failed write is retried once with the same text;
                // the second result is the one sent back.
                let result = backend.set_text(text.as_str());
                let result = if result.is_err() {
                    // A worker cancelled meanwhile stops instead of writing
                    // a second time.
                    if cancelled.load(Ordering::SeqCst) {
                        return;
                    }
                    backend.set_text(text.as_str())
                } else {
                    result
                };
                ClipboardReply::Set { token, result }
            }
        };
        // A dropped receiver just means the manager moved on; nothing to do.
        let _ = reply_tx.send(reply);
    }
}

// ---------------------------------------------------------------------------
// Fake backend (tests only)
// ---------------------------------------------------------------------------

/// Shared state behind a [`FakeClipboard`] so a test can read what a worker
/// wrote and steer later reads.
#[cfg(test)]
#[derive(Debug, Default)]
pub struct FakeState {
    /// The clipboard's text; `None` means "holds no text".
    pub contents: Option<String>,
    /// When set, the next `get_text` blocks until the sender is dropped or a
    /// value arrives (plan D4: a stuck clipboard owner).
    pub unblock: Option<Receiver<()>>,
    /// When true, `get_text` returns [`ClipboardError::NoText`].
    pub no_text: bool,
}

/// A [`ClipboardBackend`] for tests. Cloning shares the same [`FakeState`],
/// so a factory can hand every worker a view of one clipboard.
#[cfg(test)]
#[derive(Clone)]
pub struct FakeClipboard {
    state: Arc<Mutex<FakeState>>,
}

#[cfg(test)]
impl FakeClipboard {
    /// A fake holding `contents`, with an optional one-shot "stuck" receiver
    /// that blocks the next read.
    pub fn new(contents: Option<String>, unblock: Option<Receiver<()>>) -> Self {
        Self {
            state: Arc::new(Mutex::new(FakeState {
                contents,
                unblock,
                no_text: false,
            })),
        }
    }

    /// A fake that reports "holds no text".
    pub fn empty() -> Self {
        Self::new(None, None)
    }

    /// The shared state, for assertions and steering.
    pub fn state(&self) -> Arc<Mutex<FakeState>> {
        Arc::clone(&self.state)
    }
}

#[cfg(test)]
impl ClipboardBackend for FakeClipboard {
    fn get_text(&mut self) -> Result<String, ClipboardError> {
        // Take the one-shot blocker without holding the lock across the wait.
        let blocker = self.state.lock().expect("fake clipboard lock").unblock.take();
        if let Some(rx) = blocker {
            // Block like a stuck Wayland read; the test drops the sender (or
            // sends) to release it.
            let _ = rx.recv();
        }
        let state = self.state.lock().expect("fake clipboard lock");
        if state.no_text {
            return Err(ClipboardError::NoText);
        }
        match state.contents.clone() {
            Some(text) => Ok(text),
            None => Err(ClipboardError::NoText),
        }
    }

    fn set_text(&mut self, text: &str) -> Result<(), ClipboardError> {
        self.state.lock().expect("fake clipboard lock").contents = Some(text.to_string());
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Key chords (plan D1-D3, D7)
// ---------------------------------------------------------------------------

/// The clipboard chord a key event matched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipboardChord {
    Paste,
    Copy,
    Cut,
}

/// Classify a clipboard chord: Ctrl+V / Shift+Insert paste, Ctrl+C /
/// Ctrl+Insert copy, Ctrl+X / Shift+Delete cut. Alt must not be held.
///
/// C, V and X match on the **logical** key (the character actually typed),
/// any case, so a Dvorak layout's physical KeyK with logical "v" pastes and
/// a physical KeyV with logical "k" does not. The physical key is consulted
/// only when the logical key is not a Latin letter (Cyrillic, Greek, …).
/// Insert and Delete match on the physical key, as before.
///
/// Only the press matters for the action; the caller consumes press, repeat
/// and release alike so egui never sees the raw key.
pub fn classify_clipboard_chord(
    logical: Option<&Key>,
    code: Option<KeyCode>,
    mods: ModifiersState,
) -> Option<ClipboardChord> {
    if mods.alt_key() {
        return None;
    }
    let ctrl = mods.control_key();
    let shift = mods.shift_key();
    // A single Latin letter decides on the logical key alone: the physical
    // key must not second-guess the layout (K2).
    if let Some(Key::Character(ch)) = logical {
        let mut chars = ch.chars();
        if let Some(c) = chars.next() {
            if chars.next().is_none() && c.is_ascii_alphabetic() {
                return match c.to_ascii_lowercase() {
                    'v' if ctrl => Some(ClipboardChord::Paste),
                    'c' if ctrl => Some(ClipboardChord::Copy),
                    'x' if ctrl => Some(ClipboardChord::Cut),
                    _ => None,
                };
            }
        }
    }
    // Not a Latin letter (Cyrillic, Greek, …) or no logical key: the
    // physical key decides. Insert and Delete stay as they are.
    let code = code?;
    let chord = match code {
        KeyCode::KeyV if ctrl => ClipboardChord::Paste,
        KeyCode::KeyC if ctrl => ClipboardChord::Copy,
        KeyCode::KeyX if ctrl => ClipboardChord::Cut,
        KeyCode::Insert if ctrl && !shift => ClipboardChord::Copy,
        KeyCode::Insert if shift && !ctrl => ClipboardChord::Paste,
        KeyCode::Delete if shift && !ctrl => ClipboardChord::Cut,
        _ => return None,
    };
    Some(chord)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    fn mods(ctrl: bool, shift: bool, alt: bool) -> ModifiersState {
        ModifiersState::new(shift, ctrl, alt, false)
    }

    /// A winit logical key from one character.
    fn logical(ch: &str) -> Key {
        Key::Character(ch.into())
    }

    #[test]
    fn chords_match_the_plan() {
        // Paste: Ctrl+V and Shift+Insert.
        assert_eq!(
            classify_clipboard_chord(Some(&logical("v")), Some(KeyCode::KeyV), mods(true, false, false)),
            Some(ClipboardChord::Paste)
        );
        assert_eq!(
            classify_clipboard_chord(None, Some(KeyCode::Insert), mods(false, true, false)),
            Some(ClipboardChord::Paste)
        );
        // Copy: Ctrl+C and Ctrl+Insert.
        assert_eq!(
            classify_clipboard_chord(Some(&logical("c")), Some(KeyCode::KeyC), mods(true, false, false)),
            Some(ClipboardChord::Copy)
        );
        assert_eq!(
            classify_clipboard_chord(None, Some(KeyCode::Insert), mods(true, false, false)),
            Some(ClipboardChord::Copy)
        );
        // Cut: Ctrl+X and Shift+Delete.
        assert_eq!(
            classify_clipboard_chord(Some(&logical("x")), Some(KeyCode::KeyX), mods(true, false, false)),
            Some(ClipboardChord::Cut)
        );
        assert_eq!(
            classify_clipboard_chord(None, Some(KeyCode::Delete), mods(false, true, false)),
            Some(ClipboardChord::Cut)
        );
    }

    #[test]
    fn layout_aware_letters() {
        // K2: C, V and X match on the logical key, any case.
        // Dvorak: the logical key decides — physical KeyK, logical "v".
        assert_eq!(
            classify_clipboard_chord(Some(&logical("v")), Some(KeyCode::KeyK), mods(true, false, false)),
            Some(ClipboardChord::Paste)
        );
        // Physical KeyV with logical "k": not a chord — the logical key is
        // a Latin letter and says so; the physical key is not consulted.
        assert_eq!(
            classify_clipboard_chord(Some(&logical("k")), Some(KeyCode::KeyV), mods(true, false, false)),
            None
        );
        // Any case: "V" with Ctrl pastes.
        assert_eq!(
            classify_clipboard_chord(Some(&logical("V")), Some(KeyCode::KeyV), mods(true, false, false)),
            Some(ClipboardChord::Paste)
        );
        // Cyrillic: the logical key is not a Latin letter, so the physical
        // one decides — physical KeyV, logical "м" pastes.
        assert_eq!(
            classify_clipboard_chord(Some(&logical("м")), Some(KeyCode::KeyV), mods(true, false, false)),
            Some(ClipboardChord::Paste)
        );
        // Greek layout too: physical KeyC, logical "ς" (Greek final sigma)
        // is not Latin, so the physical key copies.
        assert_eq!(
            classify_clipboard_chord(Some(&logical("ς")), Some(KeyCode::KeyC), mods(true, false, false)),
            Some(ClipboardChord::Copy)
        );
        // A non-Latin logical key on a non-chord physical key is no chord.
        assert_eq!(
            classify_clipboard_chord(Some(&logical("м")), Some(KeyCode::KeyK), mods(true, false, false)),
            None
        );
    }

    #[test]
    fn alt_disables_every_chord() {
        for code in [KeyCode::KeyV, KeyCode::KeyC, KeyCode::KeyX, KeyCode::Insert, KeyCode::Delete] {
            assert_eq!(
                classify_clipboard_chord(None, Some(code), mods(true, true, true)),
                None,
                "{code:?} with Alt held must not be a clipboard chord"
            );
        }
        // Even a Latin logical key: Alt disarms.
        assert_eq!(
            classify_clipboard_chord(Some(&logical("v")), Some(KeyCode::KeyV), mods(true, false, true)),
            None
        );
    }

    #[test]
    fn bare_keys_are_not_chords() {
        // No modifier: egui's own keys, not clipboard chords.
        assert_eq!(classify_clipboard_chord(Some(&logical("v")), Some(KeyCode::KeyV), mods(false, false, false)), None);
        assert_eq!(classify_clipboard_chord(None, Some(KeyCode::Insert), mods(false, false, false)), None);
        assert_eq!(classify_clipboard_chord(None, Some(KeyCode::Delete), mods(false, false, false)), None);
        // Ctrl+Shift+Insert is ambiguous, left to egui.
        assert_eq!(classify_clipboard_chord(None, Some(KeyCode::Insert), mods(true, true, false)), None);
    }

    #[test]
    fn paste_text_drops_trailing_newlines() {
        assert_eq!(ClipboardText::sanitize_paste("host\n"), "host");
        assert_eq!(ClipboardText::sanitize_paste("host\r\n"), "host");
        assert_eq!(ClipboardText::sanitize_paste("host\r\n\n"), "host");
        assert_eq!(ClipboardText::sanitize_paste("host"), "host");
        // Internal newlines survive; only the trailing ones go.
        assert_eq!(ClipboardText::sanitize_paste("a\nb\n"), "a\nb");
    }

    #[test]
    fn clipboard_text_debug_is_redacted() {
        // INV-3: a password on the clipboard must never reach a log.
        let text = ClipboardText::new("hunter2".to_string());
        let debug = format!("{text:?}");
        assert!(!debug.contains("hunter2"), "Debug leaked the content: {debug}");
        assert_eq!(text.as_str(), "hunter2");
    }

    fn token(session: u64) -> ClipboardToken {
        ClipboardToken {
            modal_session: session,
            section: Section::Sources,
            source: 0,
            focused: None,
            generation: 0,
        }
    }

    /// A factory handing out clones of one fake.
    fn fake_factory(fake: FakeClipboard) -> BackendFactory {
        Arc::new(move || Ok(Box::new(fake.clone())))
    }

    /// Drain replies until one arrives or `tries` polls pass.
    fn poll_until(worker: &mut ClipboardWorker, tries: usize) -> Option<ClipboardReply> {
        for _ in 0..tries {
            if let Some(reply) = worker.poll_reply() {
                return Some(reply);
            }
            thread::sleep(Duration::from_millis(5));
        }
        None
    }

    /// Wait until the copy worker exists and its factory has returned Ok
    /// (the thread flipped `opened`).
    fn wait_copy_opened(worker: &ClipboardWorker) {
        for _ in 0..200 {
            let opened = worker
                .copy
                .worker
                .as_ref()
                .is_some_and(|w| w.opened.load(Ordering::SeqCst));
            if opened {
                return;
            }
            thread::sleep(Duration::from_millis(5));
        }
        panic!("the copy worker never opened");
    }

    #[test]
    fn paste_round_trip_with_fake_backend() {
        let fake = FakeClipboard::new(Some("host.example".to_string()), None);
        let mut worker = ClipboardWorker::new(fake_factory(fake));
        assert!(worker.request_paste(token(1)));
        match poll_until(&mut worker, 200) {
            Some(ClipboardReply::Paste { token: t, result }) => {
                assert_eq!(t, token(1));
                assert_eq!(result.expect("paste").as_str(), "host.example");
            }
            other => panic!("expected a paste reply, got {other:?}"),
        }
    }

    #[test]
    fn empty_clipboard_pastes_nothing() {
        // D1: an empty or non-text clipboard does nothing.
        let fake = FakeClipboard::empty();
        let mut worker = ClipboardWorker::new(fake_factory(fake));
        assert!(worker.request_paste(token(1)));
        match poll_until(&mut worker, 200) {
            Some(ClipboardReply::Paste { result, .. }) => {
                assert_eq!(result, Err(ClipboardError::NoText));
            }
            other => panic!("expected a paste reply, got {other:?}"),
        }
    }

    #[test]
    fn copy_puts_text_on_the_clipboard() {
        // D3: the copied text lands on the clipboard (cut removes in egui).
        let fake = FakeClipboard::new(None, None);
        let mut worker = ClipboardWorker::new(fake_factory(fake.clone()));
        assert!(worker.request_set_text(ClipboardText::new("selected".to_string()), token(1)));
        match poll_until(&mut worker, 200) {
            Some(ClipboardReply::Set { result, .. }) => assert!(result.is_ok()),
            other => panic!("expected a set reply, got {other:?}"),
        }
        assert_eq!(fake.state().lock().unwrap().contents.as_deref(), Some("selected"));
    }

    #[test]
    fn repeat_paste_while_in_flight_is_ignored() {
        // D7: a held-down Ctrl+V does not queue a second read.
        let fake = FakeClipboard::new(Some("x".to_string()), None);
        let mut worker = ClipboardWorker::new(fake_factory(fake));
        assert!(worker.request_paste(token(1)));
        assert!(worker.paste_in_flight());
        // A repeat while the first is in flight is ignored.
        assert!(!worker.request_paste(token(1)));
    }

    #[test]
    fn factory_runs_on_another_thread() {
        // K1: the factory runs inside the worker thread, before its first
        // job — the event loop never opens the clipboard.
        let factory_thread = Arc::new(Mutex::new(None));
        let recorded = Arc::clone(&factory_thread);
        let fake = FakeClipboard::new(Some("x".to_string()), None);
        let factory: BackendFactory = {
            let fake = fake.clone();
            Arc::new(move || {
                *recorded.lock().unwrap() = Some(thread::current().id());
                Ok(Box::new(fake.clone()))
            })
        };
        let main_thread = thread::current().id();
        let mut worker = ClipboardWorker::new(factory);
        assert!(worker.request_paste(token(1)));
        match poll_until(&mut worker, 200) {
            Some(ClipboardReply::Paste { result, .. }) => assert!(result.is_ok()),
            other => panic!("expected a paste reply, got {other:?}"),
        }
        let ran_on = *factory_thread.lock().unwrap();
        let ran_on = ran_on.expect("the factory ran");
        assert_ne!(ran_on, main_thread, "the factory must not run on the caller's thread");
    }

    #[test]
    fn cut_during_a_hung_paste_arrives() {
        // K1: the copy slot is independent — a read stuck on a hung owner
        // must not hold up a cut's write.
        let (tx, rx) = mpsc::channel::<()>();
        let stuck = FakeClipboard::new(Some("never".to_string()), Some(rx));
        let normal = FakeClipboard::new(None, None);
        let calls = AtomicUsize::new(0);
        let factory: BackendFactory = {
            let stuck = stuck.clone();
            let normal = normal.clone();
            Arc::new(move || {
                let n = calls.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    Ok(Box::new(stuck.clone()))
                } else {
                    Ok(Box::new(normal.clone()))
                }
            })
        };
        let mut worker = ClipboardWorker::new(factory);
        // The paste hangs in its read (its worker's open returned, the read
        // itself blocks on the one-shot blocker).
        assert!(worker.request_paste(token(1)));
        thread::sleep(Duration::from_millis(50));
        // The cut goes to its own slot and lands, even though the paste is
        // still in flight.
        assert!(worker.request_set_text(ClipboardText::new("cut-text".to_string()), token(2)));
        match poll_until(&mut worker, 200) {
            Some(ClipboardReply::Set { result, .. }) => assert!(result.is_ok()),
            other => panic!("expected a set reply while the paste hangs, got {other:?}"),
        }
        assert_eq!(normal.state().lock().unwrap().contents.as_deref(), Some("cut-text"));
        assert!(worker.paste_in_flight(), "the hung paste is still in flight");
        drop(tx);
    }

    #[test]
    fn cancelled_worker_does_not_write_after_release() {
        // K1: the first open hangs; a copy replaces the stuck worker; when
        // the hung thread is released it must not run its queued job and
        // write over the newer text.
        let (tx, rx) = mpsc::channel::<()>();
        // The closure must be Send + Sync: hold the receiver in a Mutex.
        let rx = Mutex::new(rx);
        let fake = FakeClipboard::new(None, None);
        let calls = AtomicUsize::new(0);
        let factory: BackendFactory = {
            let fake = fake.clone();
            Arc::new(move || {
                // The first open blocks until the test releases it; later
                // opens return at once.
                if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                    let _ = rx.lock().unwrap().recv();
                }
                Ok(Box::new(fake.clone()))
            })
        };
        let mut worker = ClipboardWorker::new(factory).with_stuck_threshold(Duration::from_millis(40));
        // The copy's worker hangs in its open.
        assert!(worker.request_set_text(ClipboardText::new("stale".to_string()), token(1)));
        thread::sleep(Duration::from_millis(80));
        // The stuck worker is replaced; the newer text goes to a fresh one.
        assert!(worker.request_set_text(ClipboardText::new("fresh".to_string()), token(2)));
        match poll_until(&mut worker, 200) {
            Some(ClipboardReply::Set { result, .. }) => assert!(result.is_ok()),
            other => panic!("expected a set reply from the fresh worker, got {other:?}"),
        }
        assert_eq!(fake.state().lock().unwrap().contents.as_deref(), Some("fresh"));
        // Release the hung open: the cancelled worker must not write "stale".
        drop(tx);
        thread::sleep(Duration::from_millis(100));
        assert_eq!(
            fake.state().lock().unwrap().contents.as_deref(),
            Some("fresh"),
            "a cancelled worker wrote over the newer text"
        );
    }

    #[test]
    fn newest_of_three_quick_copies_wins() {
        // K1: the copy slot keeps one `next`; a newer copy replaces it, and
        // the last text is the one on the clipboard. The first worker hangs
        // in its open, so the first copy stays queued until the stuck worker
        // is replaced; the second and third replace it in `next`.
        let (btx, brx) = mpsc::channel::<()>();
        // The closure must be Send + Sync: hold the receiver in a Mutex.
        let brx = Mutex::new(brx);
        let fake = FakeClipboard::new(None, None);
        let calls = AtomicUsize::new(0);
        let factory: BackendFactory = {
            let fake = fake.clone();
            Arc::new(move || {
                // The first open hangs until the test releases it; the rest
                // return at once.
                if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                    let _ = brx.lock().unwrap().recv();
                }
                Ok(Box::new(fake.clone()))
            })
        };
        let mut worker = ClipboardWorker::new(factory).with_stuck_threshold(Duration::from_millis(40));
        // The first copy goes to the worker that hangs in its open.
        assert!(worker.request_set_text(ClipboardText::new("first".to_string()), token(1)));
        thread::sleep(Duration::from_millis(80));
        // The second copy replaces the stuck worker's queued text.
        assert!(worker.request_set_text(ClipboardText::new("second".to_string()), token(2)));
        // The third replaces `second` in `next` while that write is in
        // flight; the second's reply flushes it.
        assert!(worker.request_set_text(ClipboardText::new("third".to_string()), token(3)));
        // Drain until the clipboard holds the newest text: the second copy's
        // write, then the third flushed by its reply.
        let mut contents = None;
        for _ in 0..200 {
            if let Some(reply) = worker.poll_reply() {
                assert!(matches!(reply, ClipboardReply::Set { .. }), "unexpected reply: {reply:?}");
            }
            contents = fake.state().lock().unwrap().contents.clone();
            if contents.as_deref() == Some("third") {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            contents.as_deref(),
            Some("third"),
            "the newest of three quick copies must win"
        );
        drop(btx);
    }

    #[test]
    fn stuck_worker_is_replaced_after_threshold() {
        // D4: a read that never returns does not wedge the UI; the next
        // request after the threshold replaces the worker.
        let (tx, rx) = mpsc::channel::<()>();
        let stuck = FakeClipboard::new(Some("never".to_string()), Some(rx));
        let normal = FakeClipboard::new(Some("recovered".to_string()), None);
        let calls = AtomicUsize::new(0);
        let factory: BackendFactory = {
            let stuck = stuck.clone();
            let normal = normal.clone();
            Arc::new(move || {
                let n = calls.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    Ok(Box::new(stuck.clone()))
                } else {
                    Ok(Box::new(normal.clone()))
                }
            })
        };
        let mut worker = ClipboardWorker::new(factory).with_stuck_threshold(Duration::from_millis(40));
        // First paste goes to the worker that will hang.
        assert!(worker.request_paste(token(1)));
        thread::sleep(Duration::from_millis(80));
        // Second paste: the first worker is stuck, so it is replaced.
        assert!(worker.request_paste(token(2)));
        match poll_until(&mut worker, 200) {
            Some(ClipboardReply::Paste { token: t, result }) => {
                assert_eq!(t, token(2));
                assert_eq!(result.expect("paste").as_str(), "recovered");
            }
            other => panic!("expected a paste reply from the fresh worker, got {other:?}"),
        }
        assert_eq!(worker.live_abandoned(), 1);
        // Let the abandoned thread finish once the sender drops.
        drop(tx);
    }

    #[test]
    fn cap_counts_only_stuck_threads_and_opens_when_they_end() {
        // K1: the cap counts only the still-stuck threads. Stick workers
        // until the cap is reached, get a refusal, then release them: the
        // cap opens again and a fresh request is accepted.
        //
        // Every open hangs on one shared blocker; the test holds the sender.
        let (tx, rx) = mpsc::channel::<()>();
        // The closure must be Send + Sync: hold the receiver in a Mutex.
        let rx = Mutex::new(rx);
        let factory: BackendFactory = {
            Arc::new(move || {
                // Every open hangs until the test releases the blocker.
                let _ = rx.lock().unwrap().recv();
                Ok(Box::new(FakeClipboard::new(Some("never".to_string()), None)))
            })
        };
        let mut worker = ClipboardWorker::new(factory).with_stuck_threshold(Duration::from_millis(20));
        // The first request sticks a worker; each later request abandons the
        // previous stuck one and spawns a fresh one. After MAX requests
        // MAX - 1 threads are abandoned and one is still in flight.
        for i in 0..MAX_ABANDONED_WORKERS {
            thread::sleep(Duration::from_millis(40));
            assert!(worker.request_paste(token(i as u64)));
        }
        assert_eq!(worker.live_abandoned(), MAX_ABANDONED_WORKERS - 1);
        // The next request abandons the last in-flight worker (now at the
        // cap) and is refused: the spawn inside finds the cap reached.
        thread::sleep(Duration::from_millis(40));
        assert!(
            !worker.request_paste(token(99)),
            "the cap must refuse while {MAX_ABANDONED_WORKERS} threads are stuck"
        );
        assert_eq!(worker.live_abandoned(), MAX_ABANDONED_WORKERS);
        // Release every stuck thread; the cap opens again.
        drop(tx);
        thread::sleep(Duration::from_millis(150));
        worker.reap_abandoned();
        assert_eq!(worker.live_abandoned(), 0, "finished threads must be reaped");
        // A fresh request is accepted again (the new worker's open hangs
        // again, but the request itself was accepted — the cap is open).
        assert!(worker.request_paste(token(100)), "the cap must open again");
    }

    #[test]
    fn unavailable_backend_reports_open_failed() {
        // D6: arboard fails to open; the request is accepted (the open runs
        // on the worker thread) and the failure comes back as a reply (K1).
        let factory: BackendFactory =
            Arc::new(|| Err(ClipboardError::Unavailable("no display".to_string())));
        let mut worker = ClipboardWorker::new(factory);
        assert!(worker.request_paste(token(1)));
        match poll_until(&mut worker, 200) {
            Some(ClipboardReply::OpenFailed { slot, error }) => {
                assert_eq!(slot, ClipboardSlot::Paste);
                assert_eq!(error, ClipboardError::Unavailable("no display".to_string()));
            }
            other => panic!("expected an OpenFailed reply, got {other:?}"),
        }
        assert!(!worker.has_live_worker(), "the failed worker is retired");
        // L1c: a failed open is not retried per request — the next modal
        // open's pre-warm is what re-probes the slot.
        assert!(
            !worker.request_paste(token(2)),
            "a failed open must not be retried per request"
        );
        worker.prewarm_copy();
        // After the pre-warm the slot is probed again: the request is
        // accepted and the (still failing) open is reported again.
        assert!(worker.request_paste(token(3)));
        match poll_until(&mut worker, 200) {
            Some(ClipboardReply::OpenFailed { .. }) => {}
            other => panic!("expected an OpenFailed reply, got {other:?}"),
        }
    }

    #[test]
    fn failed_open_is_not_retried_until_the_next_prewarm() {
        // L1c: after a slot's open failed, every further copy and paste is
        // refused without re-opening — arboard's own warnings must not
        // repeat per keypress. Only the next modal open's pre-warm re-probes.
        let calls = Arc::new(AtomicUsize::new(0));
        // Opens wait until the paste is requested: one that failed before
        // would refuse it, which is right but not what is tested here.
        let requested = Arc::new(AtomicBool::new(false));
        let factory: BackendFactory = {
            let (calls, requested) = (Arc::clone(&calls), Arc::clone(&requested));
            Arc::new(move || {
                calls.fetch_add(1, Ordering::SeqCst);
                while !requested.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(1));
                }
                Err(ClipboardError::Unavailable("no display".to_string()))
            })
        };
        let mut worker = ClipboardWorker::new(factory);
        // One modal open and one paste request: two opens, both fail.
        worker.prewarm_copy();
        let sent = worker.request_paste(token(1));
        requested.store(true, Ordering::SeqCst);
        assert!(sent);
        for _ in 0..2 {
            match poll_until(&mut worker, 200) {
                Some(ClipboardReply::OpenFailed { .. }) => {}
                other => panic!("expected an OpenFailed reply, got {other:?}"),
            }
        }
        assert_eq!(calls.load(Ordering::SeqCst), 2, "one open per slot");
        // Three copies and three pastes: all refused, and no re-open happens.
        for i in 0..3 {
            assert!(
                !worker.request_set_text(ClipboardText::new("t".to_string()), token(i)),
                "a copy after a failed open must be refused"
            );
            for _ in 0..5 {
                worker.poll_reply();
            }
            assert!(
                !worker.request_paste(token(i)),
                "a paste after a failed open must be refused"
            );
            for _ in 0..5 {
                worker.poll_reply();
            }
        }
        assert_eq!(calls.load(Ordering::SeqCst), 2, "no re-open after the failure");
        assert!(worker.copy.next.is_none(), "the refused copy text is not queued");
        // The next modal open re-probes: a third factory call happens.
        worker.prewarm_copy();
        match poll_until(&mut worker, 200) {
            Some(ClipboardReply::OpenFailed { .. }) => {}
            other => panic!("expected an OpenFailed reply, got {other:?}"),
        }
        assert_eq!(calls.load(Ordering::SeqCst), 3, "the pre-warm re-probes the copy slot");
        // A paste after the re-probe makes a fourth call: the pre-warm
        // cleared the paste slot's flag too.
        assert!(worker.request_paste(token(9)));
        match poll_until(&mut worker, 200) {
            Some(ClipboardReply::OpenFailed { .. }) => {}
            other => panic!("expected an OpenFailed reply, got {other:?}"),
        }
        assert_eq!(calls.load(Ordering::SeqCst), 4, "the paste slot re-probes after the pre-warm");
    }

    #[test]
    fn failed_open_is_retried_by_the_next_prewarm() {
        // L1c: a factory that fails once and then works — after the failure
        // the next modal open re-probes, and the copy lands on the fake.
        let fake = FakeClipboard::new(None, None);
        let calls = Arc::new(AtomicUsize::new(0));
        let factory: BackendFactory = {
            let fake = fake.clone();
            let calls = Arc::clone(&calls);
            Arc::new(move || {
                if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                    return Err(ClipboardError::Unavailable("no display".to_string()));
                }
                Ok(Box::new(fake.clone()))
            })
        };
        let mut worker = ClipboardWorker::new(factory);
        worker.prewarm_copy();
        match poll_until(&mut worker, 200) {
            Some(ClipboardReply::OpenFailed { slot, .. }) => {
                assert_eq!(slot, ClipboardSlot::Copy);
            }
            other => panic!("expected an OpenFailed reply, got {other:?}"),
        }
        // A copy right after the failure is refused: no re-open per request.
        assert!(!worker.request_set_text(ClipboardText::new("dropped".to_string()), token(1)));
        // The next modal open re-probes: the copy now lands on the fake.
        worker.prewarm_copy();
        wait_copy_opened(&worker);
        assert!(worker.request_set_text(ClipboardText::new("landed".to_string()), token(2)));
        match poll_until(&mut worker, 200) {
            Some(ClipboardReply::Set { result, .. }) => assert!(result.is_ok()),
            other => panic!("expected a set reply, got {other:?}"),
        }
        assert_eq!(fake.state().lock().unwrap().contents.as_deref(), Some("landed"));
        assert_eq!(calls.load(Ordering::SeqCst), 2, "one failed open, one successful");
    }

    #[test]
    fn prewarm_opens_the_copy_slot_and_a_failed_open_keeps_cut_unready() {
        // K4/L1b: the modal open pre-warms the copy worker; a failed open
        // comes back as a reply and retires the worker. A cut is ready only
        // when the worker has opened and is idle, so while the open runs —
        // and after it failed — the cut chord stays consumed.
        let factory: BackendFactory =
            Arc::new(|| Err(ClipboardError::Unavailable("no display".to_string())));
        let mut worker = ClipboardWorker::new(factory);
        assert!(!worker.cut_ready(), "no worker yet: a cut is not ready");
        worker.prewarm_copy();
        assert!(!worker.cut_ready(), "the cut stays consumed while the open runs");
        match poll_until(&mut worker, 200) {
            Some(ClipboardReply::OpenFailed { slot, .. }) => {
                assert_eq!(slot, ClipboardSlot::Copy);
            }
            other => panic!("expected an OpenFailed reply, got {other:?}"),
        }
        assert!(!worker.cut_ready(), "the failed open must keep the cut chord consumed");
        // The next modal open pre-warms again: the open is retried (and
        // fails again here); the cut stays consumed while it runs.
        worker.prewarm_copy();
        assert!(!worker.cut_ready(), "the cut stays consumed while the re-probe open runs");
        match poll_until(&mut worker, 200) {
            Some(ClipboardReply::OpenFailed { .. }) => {}
            other => panic!("expected an OpenFailed reply, got {other:?}"),
        }
        assert!(!worker.cut_ready());
    }

    #[test]
    fn idle_opened_worker_is_not_stuck() {
        // L1a: a healthy idle worker (opened, no job sent) is not stuck once
        // the threshold passes: the copy still goes to it, the factory ran
        // once and nothing was abandoned.
        let fake = FakeClipboard::new(None, None);
        let calls = Arc::new(AtomicUsize::new(0));
        let factory: BackendFactory = {
            let fake = fake.clone();
            let calls = Arc::clone(&calls);
            Arc::new(move || {
                calls.fetch_add(1, Ordering::SeqCst);
                Ok(Box::new(fake.clone()))
            })
        };
        let mut worker = ClipboardWorker::new(factory).with_stuck_threshold(Duration::from_millis(50));
        worker.prewarm_copy();
        wait_copy_opened(&worker);
        // Sleep past the threshold: without the `opened` check this worker
        // would count as stuck and be thrown away.
        thread::sleep(Duration::from_millis(120));
        assert!(worker.request_set_text(ClipboardText::new("kept".to_string()), token(1)));
        match poll_until(&mut worker, 200) {
            Some(ClipboardReply::Set { result, .. }) => assert!(result.is_ok()),
            other => panic!("expected a set reply, got {other:?}"),
        }
        assert_eq!(fake.state().lock().unwrap().contents.as_deref(), Some("kept"));
        assert_eq!(calls.load(Ordering::SeqCst), 1, "the factory must run once");
        assert_eq!(worker.live_abandoned(), 0, "nothing may be abandoned");
    }

    #[test]
    fn second_prewarm_keeps_the_idle_opened_worker() {
        // L1a: a second modal open keeps the healthy idle worker — the
        // factory ran once and nothing was abandoned.
        let fake = FakeClipboard::new(None, None);
        let calls = Arc::new(AtomicUsize::new(0));
        let factory: BackendFactory = {
            let fake = fake.clone();
            let calls = Arc::clone(&calls);
            Arc::new(move || {
                calls.fetch_add(1, Ordering::SeqCst);
                Ok(Box::new(fake.clone()))
            })
        };
        let mut worker = ClipboardWorker::new(factory).with_stuck_threshold(Duration::from_millis(50));
        worker.prewarm_copy();
        wait_copy_opened(&worker);
        thread::sleep(Duration::from_millis(120));
        worker.prewarm_copy();
        assert_eq!(calls.load(Ordering::SeqCst), 1, "the same worker is kept");
        assert_eq!(worker.live_abandoned(), 0, "nothing may be abandoned");
        assert!(worker.has_live_worker());
    }

    #[test]
    fn prewarm_replaces_a_worker_stuck_in_its_open() {
        // L1a: an open that never returns is stuck; the next modal open
        // replaces it (within the cap) and the copy lands on a fresh worker.
        let (tx, rx) = mpsc::channel::<()>();
        // The closure must be Send + Sync: hold the receiver in a Mutex.
        let rx = Mutex::new(rx);
        let fake = FakeClipboard::new(None, None);
        let calls = Arc::new(AtomicUsize::new(0));
        let factory: BackendFactory = {
            let fake = fake.clone();
            let calls = Arc::clone(&calls);
            Arc::new(move || {
                // The first open hangs until the test releases it; later
                // opens return at once.
                if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                    let _ = rx.lock().unwrap().recv();
                }
                Ok(Box::new(fake.clone()))
            })
        };
        let mut worker = ClipboardWorker::new(factory).with_stuck_threshold(Duration::from_millis(50));
        // The first pre-warm's worker hangs in its open.
        worker.prewarm_copy();
        thread::sleep(Duration::from_millis(120));
        // The second pre-warm replaces the stuck worker; a fresh one opens.
        worker.prewarm_copy();
        wait_copy_opened(&worker);
        assert_eq!(calls.load(Ordering::SeqCst), 2, "a fresh worker must be started");
        assert_eq!(worker.live_abandoned(), 1, "the stuck open is abandoned");
        // The copy lands on the fresh worker.
        assert!(worker.request_set_text(ClipboardText::new("fresh".to_string()), token(1)));
        match poll_until(&mut worker, 200) {
            Some(ClipboardReply::Set { result, .. }) => assert!(result.is_ok()),
            other => panic!("expected a set reply from the fresh worker, got {other:?}"),
        }
        assert_eq!(fake.state().lock().unwrap().contents.as_deref(), Some("fresh"));
        // Release the hung open; the abandoned thread finishes and is reaped.
        drop(tx);
        thread::sleep(Duration::from_millis(50));
        worker.reap_abandoned();
        assert_eq!(worker.live_abandoned(), 0, "the released thread finishes");
    }

    /// A backend whose `set_text` blocks on a one-shot receiver, so a copy
    /// stays in flight until the test releases it (L1b).
    #[derive(Clone)]
    struct BlockingSetBackend {
        unblock: Arc<Mutex<Option<Receiver<()>>>>,
    }

    impl ClipboardBackend for BlockingSetBackend {
        fn get_text(&mut self) -> Result<String, ClipboardError> {
            Err(ClipboardError::NoText)
        }

        fn set_text(&mut self, _text: &str) -> Result<(), ClipboardError> {
            // Take the one-shot blocker without holding the lock across the
            // wait, then block like a slow clipboard owner.
            let blocker = self.unblock.lock().expect("blocking backend lock").take();
            if let Some(rx) = blocker {
                let _ = rx.recv();
            }
            Ok(())
        }
    }

    #[test]
    fn a_running_set_text_keeps_cut_unready_until_the_reply_lands() {
        // L1b: while a set_text is still running the copy worker has a job
        // in flight, so cut_ready() is false and the cut chord is consumed;
        // once the reply is polled the worker is idle again and the cut is
        // ready.
        let (tx, rx) = mpsc::channel::<()>();
        let backend = BlockingSetBackend {
            unblock: Arc::new(Mutex::new(Some(rx))),
        };
        let factory: BackendFactory = Arc::new(move || Ok(Box::new(backend.clone())));
        let mut worker = ClipboardWorker::new(factory);
        worker.prewarm_copy();
        wait_copy_opened(&worker);
        assert!(worker.cut_ready(), "an opened idle worker is ready for a cut");
        assert!(worker.request_set_text(ClipboardText::new("cut".to_string()), token(1)));
        assert!(!worker.cut_ready(), "a set_text still running keeps the cut unready");
        // The worker blocks in set_text: no reply arrives while it runs.
        for _ in 0..50 {
            worker.poll_reply();
            assert!(!worker.cut_ready(), "the copy is still in flight");
            thread::sleep(Duration::from_millis(5));
        }
        // Release the blocker: the Set reply lands and the worker is idle.
        drop(tx);
        match poll_until(&mut worker, 200) {
            Some(ClipboardReply::Set { result, .. }) => assert!(result.is_ok()),
            other => panic!("expected a set reply, got {other:?}"),
        }
        assert!(worker.cut_ready(), "the cut is ready again after the reply");
    }

    /// A backend whose `set_text` blocks until released and then returns
    /// without writing (L1d test a): models a hung copy write.
    #[derive(Clone)]
    struct HangingSetBackend {
        unblock: Arc<Mutex<Option<Receiver<()>>>>,
        started: Arc<AtomicUsize>,
    }

    impl ClipboardBackend for HangingSetBackend {
        fn get_text(&mut self) -> Result<String, ClipboardError> {
            Err(ClipboardError::NoText)
        }

        fn set_text(&mut self, _text: &str) -> Result<(), ClipboardError> {
            self.started.fetch_add(1, Ordering::SeqCst);
            // Take the one-shot blocker without holding the lock across the
            // wait, then block like a hung clipboard owner.
            let blocker = self.unblock.lock().expect("hanging backend lock").take();
            if let Some(rx) = blocker {
                let _ = rx.recv();
            }
            // Released: the write never lands.
            Ok(())
        }
    }

    /// A backend whose `set_text` blocks on its first call (writing nothing),
    /// then writes through to the shared fake (L1d test c).
    #[derive(Clone)]
    struct BlockThenWriteBackend {
        unblock: Arc<Mutex<Option<Receiver<()>>>>,
        started: Arc<AtomicUsize>,
        target: FakeClipboard,
    }

    impl ClipboardBackend for BlockThenWriteBackend {
        fn get_text(&mut self) -> Result<String, ClipboardError> {
            self.target.get_text()
        }

        fn set_text(&mut self, text: &str) -> Result<(), ClipboardError> {
            self.started.fetch_add(1, Ordering::SeqCst);
            let blocker = self.unblock.lock().expect("block-then-write lock").take();
            if let Some(rx) = blocker {
                let _ = rx.recv();
                // The hung write never lands.
                return Ok(());
            }
            self.target.set_text(text)
        }
    }

    /// A backend whose `set_text` fails its first `fails_left` calls, then
    /// writes through to the shared fake; `calls` counts every attempt
    /// (L1d retry tests).
    #[derive(Clone)]
    struct FailFirstSetBackend {
        fails_left: Arc<AtomicUsize>,
        calls: Arc<AtomicUsize>,
        target: FakeClipboard,
    }

    impl ClipboardBackend for FailFirstSetBackend {
        fn get_text(&mut self) -> Result<String, ClipboardError> {
            self.target.get_text()
        }

        fn set_text(&mut self, text: &str) -> Result<(), ClipboardError> {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            if n < self.fails_left.load(Ordering::SeqCst) {
                return Err(ClipboardError::Unavailable("test: write refused".into()));
            }
            self.target.set_text(text)
        }
    }

    #[test]
    fn a_copy_waiting_behind_a_hung_write_is_sent_by_polling() {
        // L1d: the first set_text hangs; the second copy waits in `next`.
        // Polling alone must get it written by a fresh worker — no further
        // key press or modal open. Releasing the hung worker at the end
        // must not change the text.
        let (tx, rx) = mpsc::channel::<()>();
        let fake = FakeClipboard::new(None, None);
        let hanging = HangingSetBackend {
            unblock: Arc::new(Mutex::new(Some(rx))),
            started: Arc::new(AtomicUsize::new(0)),
        };
        let started = hanging.started.clone();
        let calls = AtomicUsize::new(0);
        let factory: BackendFactory = {
            let fake = fake.clone();
            let hanging = hanging.clone();
            Arc::new(move || {
                // The first worker hangs in its write; later ones write
                // through to the fake.
                if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                    Ok(Box::new(hanging.clone()))
                } else {
                    Ok(Box::new(fake.clone()))
                }
            })
        };
        let mut worker = ClipboardWorker::new(factory).with_stuck_threshold(Duration::from_millis(50));
        worker.prewarm_copy();
        wait_copy_opened(&worker);
        // The first copy hangs inside set_text.
        assert!(worker.request_set_text(ClipboardText::new("first".to_string()), token(1)));
        for _ in 0..200 {
            if started.load(Ordering::SeqCst) > 0 {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(started.load(Ordering::SeqCst), 1, "the first write started");
        // The second copy waits in `next` behind the hung write.
        assert!(worker.request_set_text(ClipboardText::new("second".to_string()), token(2)));
        assert!(worker.copy.next.is_some(), "the second copy waits in next");
        // Let the hung worker pass the stuck threshold.
        thread::sleep(Duration::from_millis(80));
        // Polling alone must now write the second text.
        let mut contents = None;
        for _ in 0..200 {
            worker.poll_reply();
            contents = fake.state().lock().unwrap().contents.clone();
            if contents.as_deref() == Some("second") {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            contents.as_deref(),
            Some("second"),
            "polling alone must send the copy waiting in next"
        );
        // Release the hung write: it never lands, and the text stays.
        drop(tx);
        thread::sleep(Duration::from_millis(50));
        for _ in 0..50 {
            worker.poll_reply();
        }
        assert_eq!(
            fake.state().lock().unwrap().contents.as_deref(),
            Some("second"),
            "the released hung write must not change the text"
        );
    }

    #[test]
    fn a_failed_write_is_retried_once_and_the_second_result_wins() {
        // L1d: set_text fails once, then works — the reply is Ok and the
        // text is written; set_text ran twice.
        let fake = FakeClipboard::new(None, None);
        let backend = FailFirstSetBackend {
            fails_left: Arc::new(AtomicUsize::new(1)),
            calls: Arc::new(AtomicUsize::new(0)),
            target: fake.clone(),
        };
        let calls = backend.calls.clone();
        let factory: BackendFactory = {
            let backend = backend.clone();
            Arc::new(move || Ok(Box::new(backend.clone())))
        };
        let mut worker = ClipboardWorker::new(factory);
        worker.prewarm_copy();
        wait_copy_opened(&worker);
        assert!(worker.request_set_text(ClipboardText::new("landed".to_string()), token(1)));
        match poll_until(&mut worker, 200) {
            Some(ClipboardReply::Set { result, .. }) => assert!(result.is_ok()),
            other => panic!("expected an Ok set reply, got {other:?}"),
        }
        assert_eq!(fake.state().lock().unwrap().contents.as_deref(), Some("landed"));
        assert_eq!(calls.load(Ordering::SeqCst), 2, "set_text ran twice: fail, then write");
    }

    #[test]
    fn an_always_failing_write_reports_err_after_exactly_two_attempts() {
        // L1d: a set_text that always fails reports Err after exactly two
        // calls; the text never lands.
        let fake = FakeClipboard::new(None, None);
        let backend = FailFirstSetBackend {
            fails_left: Arc::new(AtomicUsize::new(usize::MAX)),
            calls: Arc::new(AtomicUsize::new(0)),
            target: fake.clone(),
        };
        let calls = backend.calls.clone();
        let factory: BackendFactory = {
            let backend = backend.clone();
            Arc::new(move || Ok(Box::new(backend.clone())))
        };
        let mut worker = ClipboardWorker::new(factory);
        worker.prewarm_copy();
        wait_copy_opened(&worker);
        assert!(worker.request_set_text(ClipboardText::new("lost".to_string()), token(1)));
        match poll_until(&mut worker, 200) {
            Some(ClipboardReply::Set { result: Err(_), .. }) => {}
            other => panic!("expected an Err set reply, got {other:?}"),
        }
        assert_eq!(calls.load(Ordering::SeqCst), 2, "exactly two attempts");
        assert!(fake.state().lock().unwrap().contents.is_none(), "the text never landed");
    }

    #[test]
    fn while_one_copy_is_in_flight_only_the_newest_next_is_written() {
        // L1d: while one copy is in flight, three more arrive; only the
        // last of the three is written after the in-flight one ends.
        let (tx, rx) = mpsc::channel::<()>();
        let fake = FakeClipboard::new(None, None);
        let backend = BlockThenWriteBackend {
            unblock: Arc::new(Mutex::new(Some(rx))),
            started: Arc::new(AtomicUsize::new(0)),
            target: fake.clone(),
        };
        let started = backend.started.clone();
        let factory: BackendFactory = {
            let backend = backend.clone();
            Arc::new(move || Ok(Box::new(backend.clone())))
        };
        let mut worker = ClipboardWorker::new(factory);
        worker.prewarm_copy();
        wait_copy_opened(&worker);
        // The first copy hangs inside set_text.
        assert!(worker.request_set_text(ClipboardText::new("first".to_string()), token(1)));
        for _ in 0..200 {
            if started.load(Ordering::SeqCst) > 0 {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(started.load(Ordering::SeqCst), 1, "the first write started");
        // Three more arrive while it is in flight: each replaces `next`.
        assert!(worker.request_set_text(ClipboardText::new("second".to_string()), token(2)));
        assert!(worker.request_set_text(ClipboardText::new("third".to_string()), token(3)));
        assert!(worker.request_set_text(ClipboardText::new("fourth".to_string()), token(4)));
        assert!(worker.copy.next.is_some(), "a copy still waits in next");
        assert!(fake.state().lock().unwrap().contents.is_none(), "nothing has landed yet");
        // Release the hung write: its reply flushes `next` — only the last
        // of the three is sent.
        drop(tx);
        let mut contents = None;
        for _ in 0..200 {
            if let Some(reply) = worker.poll_reply() {
                assert!(matches!(reply, ClipboardReply::Set { .. }), "unexpected reply: {reply:?}");
            }
            contents = fake.state().lock().unwrap().contents.clone();
            if contents.as_deref() == Some("fourth") {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            contents.as_deref(),
            Some("fourth"),
            "only the last of the three may be written after the in-flight one"
        );
        assert_eq!(started.load(Ordering::SeqCst), 2, "the second and third were never written");
    }

    /// The open failed, but the user copies before the window polls: the copy
    /// is refused and the clipboard is not opened a second time.
    #[test]
    fn a_copy_before_the_failed_open_is_polled_does_not_open_again() {
        let calls = Arc::new(AtomicUsize::new(0));
        let factory: BackendFactory = {
            let calls = Arc::clone(&calls);
            Arc::new(move || {
                calls.fetch_add(1, Ordering::SeqCst);
                Err(ClipboardError::Unavailable("no display".to_string()))
            })
        };
        let mut worker = ClipboardWorker::new(factory);
        worker.prewarm_copy();
        for _ in 0..1000 {
            if worker.copy.worker.as_ref().is_some_and(|w| w.join.is_finished()) {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert!(!worker.request_set_text(ClipboardText::new("text".to_string()), token(1)));
        assert!(worker.copy.open_failed);
        assert!(!worker.request_set_text(ClipboardText::new("text".to_string()), token(2)));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn prewarm_does_not_write_a_text_left_in_next() {
        // L1d: opening a modal never writes old text — a `next` left behind
        // by a stuck worker is dropped, not flushed onto a fresh one.
        let (tx, rx) = mpsc::channel::<()>();
        let fake = FakeClipboard::new(None, None);
        let hanging = HangingSetBackend {
            unblock: Arc::new(Mutex::new(Some(rx))),
            started: Arc::new(AtomicUsize::new(0)),
        };
        let started = hanging.started.clone();
        let calls = AtomicUsize::new(0);
        let factory: BackendFactory = {
            let fake = fake.clone();
            let hanging = hanging.clone();
            Arc::new(move || {
                if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                    Ok(Box::new(hanging.clone()))
                } else {
                    Ok(Box::new(fake.clone()))
                }
            })
        };
        let mut worker = ClipboardWorker::new(factory).with_stuck_threshold(Duration::from_millis(50));
        worker.prewarm_copy();
        wait_copy_opened(&worker);
        // The first copy hangs in its write; the second waits in `next`.
        assert!(worker.request_set_text(ClipboardText::new("first".to_string()), token(1)));
        for _ in 0..200 {
            if started.load(Ordering::SeqCst) > 0 {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert!(worker.request_set_text(ClipboardText::new("stale".to_string()), token(2)));
        assert!(worker.copy.next.is_some(), "the copy waits in next behind the hung write");
        thread::sleep(Duration::from_millis(80));
        // Opening a modal must drop the leftover text, not flush it.
        worker.prewarm_copy();
        assert!(worker.copy.next.is_none(), "prewarm drops the leftover text");
        // Nothing writes it: the clipboard stays empty, poll or no poll.
        for _ in 0..50 {
            worker.poll_reply();
            thread::sleep(Duration::from_millis(5));
        }
        assert!(fake.state().lock().unwrap().contents.is_none(), "the leftover text must never be written");
        // Releasing the hung write changes nothing either.
        drop(tx);
        thread::sleep(Duration::from_millis(50));
        for _ in 0..50 {
            worker.poll_reply();
        }
        assert!(fake.state().lock().unwrap().contents.is_none(), "releasing the hung write changes nothing");
    }

    #[test]
    fn tokens_compare_by_value() {
        // D5: a reply whose token no longer matches is dropped by the caller.
        let a = token(1);
        let mut b = token(1);
        assert_eq!(a, b);
        b.modal_session += 1;
        assert_ne!(a, b);
    }
}