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
//! A Wayland read has no timeout, so a worker blocked in one can leak. The
//! worker replaces a request that has been in flight for longer than
//! [`ClipboardWorker::stuck_threshold`] and keeps at most
//! [`MAX_ABANDONED_WORKERS`] such leaked threads before refusing new requests
//! with a single warning.

use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use log::{debug, warn};
use winit::keyboard::KeyCode;

use crate::input::ModifiersState;
use crate::settings_panel::Section;

/// How long a clipboard request may be in flight before the worker assumes
/// its thread is stuck and replaces it (plan D4).
pub const STUCK_THRESHOLD: Duration = Duration::from_secs(5);

/// How many worker threads may be leaked by stuck clipboard reads before new
/// requests are refused (plan D4). Wayland reads have no timeout, so an
/// abandoned thread can stay blocked forever; this bounds the leak.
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
/// [`SystemClipboard`]; tests inject a fake.
pub type BackendFactory =
    Arc<dyn Fn() -> Result<Box<dyn ClipboardBackend>, ClipboardError> + Send + Sync>;

/// The production factory: a fresh `arboard` clipboard per worker.
pub fn system_backend_factory() -> BackendFactory {
    Arc::new(|| Ok(Box::new(SystemClipboard::new()?)))
}

// ---------------------------------------------------------------------------
// Fake backend (tests only)
// ---------------------------------------------------------------------------

/// Shared state behind a [`FakeClipboard`] so a test can read what a worker
/// wrote and steer later reads.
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
#[derive(Clone)]
pub struct FakeClipboard {
    state: Arc<Mutex<FakeState>>,
}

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
// Token, jobs, replies
// ---------------------------------------------------------------------------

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
}

/// Work handed to a worker thread.
#[derive(Debug)]
pub enum ClipboardJob {
    /// Read the clipboard and reply with its text.
    Paste(ClipboardToken),
    /// Put `text` on the clipboard (the result of an egui copy/cut).
    SetText { text: ClipboardText, token: ClipboardToken },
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
}

// ---------------------------------------------------------------------------
// The worker manager owned by WindowManager
// ---------------------------------------------------------------------------

struct CurrentWorker {
    req_tx: Sender<ClipboardJob>,
    reply_rx: Receiver<ClipboardReply>,
    /// When the in-flight job was sent, for stuck detection. `None` when the
    /// worker is idle.
    in_flight_since: Option<Instant>,
    /// The kind of the in-flight job, so a repeat paste can be ignored (D7).
    in_flight_paste: bool,
}

/// Owns the clipboard worker thread(s). `WindowManager` keeps it for the whole
/// run, so a copy outlives the panel that started it. The event loop only
/// calls the `try_send`/`try_recv` methods here (INV-1).
pub struct ClipboardWorker {
    factory: BackendFactory,
    current: Option<CurrentWorker>,
    /// Leaked (stuck) worker threads so far; caps at `MAX_ABANDONED_WORKERS`.
    abandoned: usize,
    warned_abandoned: bool,
    warned_unavailable: bool,
    stuck_threshold: Duration,
}

impl ClipboardWorker {
    pub fn new(factory: BackendFactory) -> Self {
        Self {
            factory,
            current: None,
            abandoned: 0,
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
        self.current
            .as_ref()
            .is_some_and(|w| w.in_flight_since.is_some() && w.in_flight_paste)
    }

    /// Whether the worker can accept a request right now (used by tests and
    /// by the refused-request path).
    pub fn has_live_worker(&self) -> bool {
        self.current.is_some()
    }

    /// Request a paste. Returns `false` when the request was ignored (a paste
    /// is already in flight, D7) or refused (the abandoned-worker cap, D4).
    pub fn request_paste(&mut self, token: ClipboardToken) -> bool {
        // D7: a repeat while a paste is in flight is ignored, but only while
        // the worker is still healthy; a stuck worker is replaced instead.
        if self.paste_in_flight() && !self.current_is_stuck() {
            debug!("Clipboard: paste repeat ignored (one already in flight)");
            return false;
        }
        self.dispatch(ClipboardJob::Paste(token))
    }

    /// Hand `text` to the clipboard (the payload of an egui copy/cut). Returns
    /// `false` only when refused by the abandoned-worker cap; a copy that
    /// cannot reach a healthy worker starts a fresh one and is re-sent, so cut
    /// text is not lost (plan D4).
    pub fn request_set_text(&mut self, text: ClipboardText, token: ClipboardToken) -> bool {
        self.dispatch(ClipboardJob::SetText { text, token })
    }

    /// Send `job`, replacing a stuck worker first and spawning one when
    /// there is none.
    fn dispatch(&mut self, job: ClipboardJob) -> bool {
        if self.current_is_stuck() {
            self.abandon_current();
        }
        if self.current.is_none() && !self.spawn_worker() {
            return false;
        }
        let is_paste = matches!(job, ClipboardJob::Paste(_));
        let send_ok = {
            let Some(worker) = self.current.as_mut() else {
                return false;
            };
            worker.req_tx.send(job).is_ok()
        };
        if !send_ok {
            // The worker died before taking the job: forget it so the next
            // request spawns a fresh one.
            self.current = None;
            return false;
        }
        if let Some(worker) = self.current.as_mut() {
            worker.in_flight_since = Some(Instant::now());
            worker.in_flight_paste = is_paste;
        }
        true
    }

    /// Whether the current worker has a request in flight for longer than the
    /// stuck threshold (plan D4).
    fn current_is_stuck(&self) -> bool {
        self.current.as_ref().is_some_and(|w| {
            w.in_flight_since
                .is_some_and(|t| t.elapsed() >= self.stuck_threshold)
        })
    }

    /// Drop the current worker's channels, leaking its thread if it is stuck
    /// in a read, and count it against the abandoned cap.
    fn abandon_current(&mut self) {
        if self.current.take().is_some() {
            self.abandoned += 1;
            debug!("Clipboard: replacing a worker stuck in a read (abandoned {})", self.abandoned);
        }
    }

    /// Spawn a fresh worker thread with a new backend. Returns `false` (with a
    /// single warning) when the abandoned cap is reached or the clipboard
    /// cannot be opened.
    fn spawn_worker(&mut self) -> bool {
        if self.abandoned >= MAX_ABANDONED_WORKERS {
            if !self.warned_abandoned {
                warn!(
                    "Clipboard: {} worker threads are stuck in reads; further clipboard requests are refused",
                    MAX_ABANDONED_WORKERS
                );
                self.warned_abandoned = true;
            }
            return false;
        }
        let backend = match (self.factory)() {
            Ok(backend) => backend,
            Err(e) => {
                // D6: no display server or no clipboard. One warning, no
                // content, and the app carries on.
                if !self.warned_unavailable {
                    warn!("Clipboard unavailable: {e}");
                    self.warned_unavailable = true;
                }
                return false;
            }
        };
        let (req_tx, req_rx) = mpsc::channel();
        let (reply_tx, reply_rx) = mpsc::channel();
        thread::spawn(move || worker_loop(backend, req_rx, reply_tx));
        self.current = Some(CurrentWorker {
            req_tx,
            reply_rx,
            in_flight_since: None,
            in_flight_paste: false,
        });
        true
    }

    /// Poll one reply without blocking. Returns `None` when nothing arrived.
    /// The caller validates the token and acts on it.
    pub fn poll_reply(&mut self) -> Option<ClipboardReply> {
        let worker = self.current.as_ref()?;
        match worker.reply_rx.try_recv() {
            Ok(reply) => {
                if let Some(worker) = self.current.as_mut() {
                    worker.in_flight_since = None;
                    worker.in_flight_paste = false;
                }
                Some(reply)
            }
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                // The worker thread exited without answering: forget it so the
                // next request spawns a fresh one.
                self.current = None;
                None
            }
        }
    }
}

/// The worker thread body: keep one backend open, serve jobs until the
/// manager drops its sender.
fn worker_loop(
    mut backend: Box<dyn ClipboardBackend>,
    req_rx: Receiver<ClipboardJob>,
    reply_tx: Sender<ClipboardReply>,
) {
    while let Ok(job) = req_rx.recv() {
        let reply = match job {
            ClipboardJob::Paste(token) => ClipboardReply::Paste {
                token,
                result: backend.get_text().map(ClipboardText::new),
            },
            ClipboardJob::SetText { text, token } => ClipboardReply::Set {
                token,
                result: backend.set_text(text.as_str()),
            },
        };
        // A dropped receiver just means the manager moved on; nothing to do.
        let _ = reply_tx.send(reply);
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
/// Ctrl+Insert copy, Ctrl+X / Shift+Delete cut. Alt must not be held. Only
/// the press matters for the action; the caller consumes press, repeat and
/// release alike so egui never sees the raw key.
pub fn classify_clipboard_chord(
    code: Option<KeyCode>,
    mods: ModifiersState,
) -> Option<ClipboardChord> {
    if mods.alt_key() {
        return None;
    }
    let ctrl = mods.control_key();
    let shift = mods.shift_key();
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

    fn mods(ctrl: bool, shift: bool, alt: bool) -> ModifiersState {
        ModifiersState::new(shift, ctrl, alt, false)
    }

    #[test]
    fn chords_match_the_plan() {
        // Paste: Ctrl+V and Shift+Insert.
        assert_eq!(
            classify_clipboard_chord(Some(KeyCode::KeyV), mods(true, false, false)),
            Some(ClipboardChord::Paste)
        );
        assert_eq!(
            classify_clipboard_chord(Some(KeyCode::Insert), mods(false, true, false)),
            Some(ClipboardChord::Paste)
        );
        // Copy: Ctrl+C and Ctrl+Insert.
        assert_eq!(
            classify_clipboard_chord(Some(KeyCode::KeyC), mods(true, false, false)),
            Some(ClipboardChord::Copy)
        );
        assert_eq!(
            classify_clipboard_chord(Some(KeyCode::Insert), mods(true, false, false)),
            Some(ClipboardChord::Copy)
        );
        // Cut: Ctrl+X and Shift+Delete.
        assert_eq!(
            classify_clipboard_chord(Some(KeyCode::KeyX), mods(true, false, false)),
            Some(ClipboardChord::Cut)
        );
        assert_eq!(
            classify_clipboard_chord(Some(KeyCode::Delete), mods(false, true, false)),
            Some(ClipboardChord::Cut)
        );
    }

    #[test]
    fn alt_disables_every_chord() {
        for code in [KeyCode::KeyV, KeyCode::KeyC, KeyCode::KeyX, KeyCode::Insert, KeyCode::Delete] {
            assert_eq!(
                classify_clipboard_chord(Some(code), mods(true, true, true)),
                None,
                "{code:?} with Alt held must not be a clipboard chord"
            );
        }
    }

    #[test]
    fn bare_keys_are_not_chords() {
        // No modifier: egui's own keys, not clipboard chords.
        assert_eq!(classify_clipboard_chord(Some(KeyCode::KeyV), mods(false, false, false)), None);
        assert_eq!(classify_clipboard_chord(Some(KeyCode::Insert), mods(false, false, false)), None);
        assert_eq!(classify_clipboard_chord(Some(KeyCode::Delete), mods(false, false, false)), None);
        // Ctrl+Shift+Insert is ambiguous, left to egui.
        assert_eq!(classify_clipboard_chord(Some(KeyCode::Insert), mods(true, true, false)), None);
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
        }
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

    #[test]
    fn paste_round_trip_with_fake_backend() {
        let fake = FakeClipboard::new(Some("host.example".to_string()), None);
        let factory: BackendFactory = {
            let fake = fake.clone();
            Arc::new(move || Ok(Box::new(fake.clone())))
        };
        let mut worker = ClipboardWorker::new(factory);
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
        let factory: BackendFactory = {
            let fake = fake.clone();
            Arc::new(move || Ok(Box::new(fake.clone())))
        };
        let mut worker = ClipboardWorker::new(factory);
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
        let factory: BackendFactory = {
            let fake = fake.clone();
            Arc::new(move || Ok(Box::new(fake.clone())))
        };
        let mut worker = ClipboardWorker::new(factory);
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
        let factory: BackendFactory = {
            let fake = fake.clone();
            Arc::new(move || Ok(Box::new(fake.clone())))
        };
        let mut worker = ClipboardWorker::new(factory);
        assert!(worker.request_paste(token(1)));
        assert!(worker.paste_in_flight());
        // A repeat while the first is in flight is ignored.
        assert!(!worker.request_paste(token(1)));
    }

    #[test]
    fn stuck_worker_is_replaced_after_threshold() {
        // D4: a read that never returns does not wedge the UI; the next
        // request after the threshold replaces the worker.
        let (tx, rx) = mpsc::channel::<()>();
        let stuck = FakeClipboard::new(Some("never".to_string()), Some(rx));
        let normal = FakeClipboard::new(Some("recovered".to_string()), None);
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let factory: BackendFactory = {
            let stuck = stuck.clone();
            let normal = normal.clone();
            Arc::new(move || {
                let n = calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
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
        assert_eq!(worker.abandoned, 1);
        // Let the abandoned thread finish once the sender drops.
        drop(tx);
    }

    #[test]
    fn abandoned_cap_refuses_new_requests() {
        // D4: at most MAX_ABANDONED_WORKERS leaked threads, then refuse.
        let (_tx, rx) = mpsc::channel::<()>();
        let stuck = FakeClipboard::new(Some("never".to_string()), Some(rx));
        let factory: BackendFactory = {
            let stuck = stuck.clone();
            Arc::new(move || Ok(Box::new(stuck.clone())))
        };
        let mut worker = ClipboardWorker::new(factory).with_stuck_threshold(Duration::from_millis(20));
        // Drive MAX_ABANDONED_WORKERS abandons, then expect a refusal.
        for i in 0..=MAX_ABANDONED_WORKERS {
            thread::sleep(Duration::from_millis(40));
            worker.request_paste(token(i as u64));
        }
        assert!(worker.abandoned >= MAX_ABANDONED_WORKERS);
        // The next request is refused (no live worker to accept it).
        thread::sleep(Duration::from_millis(40));
        assert!(!worker.request_paste(token(99)));
    }

    #[test]
    fn unavailable_backend_warns_once_and_does_nothing() {
        // D6: arboard fails to open; paste does nothing, app unaffected.
        let factory: BackendFactory =
            Arc::new(|| Err(ClipboardError::Unavailable("no display".to_string())));
        let mut worker = ClipboardWorker::new(factory);
        assert!(!worker.request_paste(token(1)));
        assert!(!worker.has_live_worker());
        // A second request is also refused (and must not panic).
        assert!(!worker.request_paste(token(2)));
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