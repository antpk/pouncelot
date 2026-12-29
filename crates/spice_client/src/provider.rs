//! The provider's outside shape: one `spice-glib` session per provider,
//! whole pictures out through a channel, the end reason in a shared slot.
//!
//! [`SpiceProvider::connect`] returns at once; connection and login
//! failures arrive through the provider like any other outcome, and stay
//! reachable through [`SpiceProvider::last_error`] or a
//! [`SpiceErrorHandle`] taken before the provider is boxed. Dropping the
//! provider drops its [`SessionHandle`], which ends the session and
//! returns at once, so no `Drop` impl is needed here.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use core_pipeline::{CaptureError, RgbaOutcome, VideoCaptureProvider};
use crossbeam::channel::{bounded, Receiver, RecvTimeoutError, Sender, TrySendError};
use pouncelot_types::PoolBuffer;
use remote_input::{ConnectionGuard, InputSlot};

use crate::playback_sound::SoundSink;
use crate::screen::Frame;
use crate::session::{self, Limits, SessionHandle};
use crate::target::{SpiceError, SpiceTarget};

/// How long [`SpiceProvider::next_frame_rgba`] waits for a frame.
const FRAME_WAIT: Duration = Duration::from_millis(100);

/// One message from the session to the provider.
///
/// `Frame` swaps out an unread frame when the channel is full — the
/// provider always ends up with the newest picture. `Failed` is sent
/// once, last: the session sends no frame after its end.
enum Message {
    /// A whole picture.
    Frame(Frame),
    /// The session ended with an error.
    Failed(SpiceError),
}

/// Put `message` into the channel, replacing whatever is unread, so the
/// newest wins. Never blocks; returns at once when the receiver is gone.
fn push(tx: &Sender<Message>, rx: &Receiver<Message>, message: Message) {
    let mut current = message;
    loop {
        match tx.try_send(current) {
            Ok(()) => return,
            Err(TrySendError::Full(replaced)) => {
                current = replaced;
                // Make room for the newest message, then try again.
                match rx.try_recv() {
                    Ok(_) => {}
                    Err(crossbeam::channel::TryRecvError::Empty) => continue,
                    // The receiver is gone: nobody will read it.
                    Err(crossbeam::channel::TryRecvError::Disconnected) => return,
                }
            }
            Err(TrySendError::Disconnected(_)) => return,
        }
    }
}

/// A handle to the error that ended a SPICE session, decoupled from the
/// [`SpiceProvider`] itself, as `VncErrorHandle` is for VNC.
///
/// The handle and the provider read the same shared slot, which the
/// session writes as soon as it fails, and the same flag that says
/// whether the session connected.
#[derive(Debug, Clone)]
pub struct SpiceErrorHandle {
    error: Arc<Mutex<Option<SpiceError>>>,
    connected: Arc<AtomicBool>,
}

impl SpiceErrorHandle {
    /// The error that ended the session, if there was one. Never contains
    /// the password (INV-3).
    pub fn last_error(&self) -> Option<SpiceError> {
        self.error.lock().ok().and_then(|slot| slot.clone())
    }

    /// Whether the display channel is open: the session connected. It
    /// stays true after the session ended.
    pub fn is_connected(&self) -> bool {
        self.connected.load(Ordering::Relaxed)
    }
}

/// A SPICE source for the capture pipeline, fed by one `spice-glib`
/// session.
///
/// [`SpiceProvider::connect`] starts the session at once and returns;
/// connection and login failures arrive through the provider like any
/// other outcome — [`SpiceProvider::next_frame_rgba`] reports "no frame"
/// with [`SpiceProvider::is_end_of_stream`] true, and the error itself
/// stays available through [`SpiceProvider::last_error`].
///
/// No `Drop` impl is needed: dropping the provider drops its
/// [`SessionHandle`], which only queues the teardown on the `spice-glib`
/// thread and returns at once, well inside the one-second bound (INV-1).
pub struct SpiceProvider {
    rx: Receiver<Message>,
    /// The shared error slot: the session writes the failure here as soon
    /// as it ends with one, so the error stays reachable through
    /// [`SpiceProvider::error_handle`] after this provider is boxed.
    error: Arc<Mutex<Option<SpiceError>>>,
    /// Set once the display channel opens; shared with the error handle.
    connected: Arc<AtomicBool>,
    end_of_stream: bool,
    /// The session's hold on its running session. Dropped with the
    /// provider, which ends the session at once; the underscore keeps it
    /// from warning about never being read.
    _session: Option<SessionHandle>,
}

impl SpiceProvider {
    /// Start a SPICE session against `target` and return the provider.
    /// Returns at once — connecting, logging in and the first frame all
    /// happen on the `spice-glib` thread (INV-1). Never returns an error
    /// itself: a failed check or a thread that cannot start is recorded
    /// in the error slot and pushed as a `Failed` message.
    pub fn connect(target: SpiceTarget) -> Self {
        Self::connect_with_input(target, None)
    }

    /// [`connect`] with the input of the session: `input` is the slot and
    /// the connection number the caller's [`InputSlot::begin_connection`]
    /// made. The guard is made first: every early return below drops it,
    /// and the slot ends with it, so a failed check never leaves the slot
    /// online (story 10.5, task 4b).
    pub fn connect_with_input(target: SpiceTarget, input: Option<(Arc<InputSlot>, u64)>) -> Self {
        Self::connect_with_sound(target, input, None)
    }

    /// [`connect`] with the input and the sound sink of the session.
    /// `sound` is `None` when the caller does not want sound; the session
    /// then keeps `enable-audio` false and never keeps a playback channel
    /// (task A3, rows S1/S2).
    pub fn connect_with_sound(
        target: SpiceTarget,
        input: Option<(Arc<InputSlot>, u64)>,
        sound: Option<SoundSink>,
    ) -> Self {
        let guard = input
            .as_ref()
            .map(|(slot, gen)| ConnectionGuard::new(Arc::clone(slot), *gen));
        let session_input = input.zip(guard).map(|((slot, gen), guard)| (slot, gen, guard));
        let (tx, rx) = bounded(1);
        let error = Arc::new(Mutex::new(None));
        let connected = Arc::new(AtomicBool::new(false));
        match target.check() {
            Err(spice_error) => {
                record(&error, &spice_error);
                push(&tx, &rx, Message::Failed(spice_error));
                Self {
                    rx,
                    error,
                    connected,
                    end_of_stream: false,
                    _session: None,
                }
            }
            Ok(ca) => {
                // Each closure owns its own clones of the channel ends.
                let on_frame_tx = tx.clone();
                let on_frame_rx = rx.clone();
                let on_end_tx = tx.clone();
                let on_end_rx = rx.clone();
                let on_end_error = Arc::clone(&error);
                let on_connected = Arc::clone(&connected);
                let opened = session::open(
                    target,
                    ca,
                    Limits::default(),
                    session_input,
                    sound,
                    move |frame| push(&on_frame_tx, &on_frame_rx, Message::Frame(frame)),
                    move || on_connected.store(true, Ordering::Relaxed),
                    move |spice_error| {
                        // Slot first, so the error is readable even
                        // before the message is received.
                        record(&on_end_error, &spice_error);
                        push(&on_end_tx, &on_end_rx, Message::Failed(spice_error));
                    },
                );
                match opened {
                    Ok(handle) => Self {
                        rx,
                        error,
                        connected,
                        end_of_stream: false,
                        _session: Some(handle),
                    },
                    Err(glib_error) => {
                        let spice_error = SpiceError::Protocol(glib_error.to_string());
                        record(&error, &spice_error);
                        push(&tx, &rx, Message::Failed(spice_error));
                        Self {
                            rx,
                            error,
                            connected,
                            end_of_stream: false,
                            _session: None,
                        }
                    }
                }
            }
        }
    }

    /// The error that ended the session, if there was one. Never contains
    /// the password (INV-3). Reads the shared slot the session writes.
    pub fn last_error(&self) -> Option<SpiceError> {
        self.error.lock().ok().and_then(|slot| slot.clone())
    }

    /// A handle to the session's last error, readable after this provider
    /// has been moved or boxed. The handle and [`SpiceProvider::last_error`]
    /// read the same shared slot.
    pub fn error_handle(&self) -> SpiceErrorHandle {
        SpiceErrorHandle {
            error: Arc::clone(&self.error),
            connected: Arc::clone(&self.connected),
        }
    }
}

/// Write `spice_error` into the slot when it is still empty. A poisoned
/// lock is skipped, never unwrapped.
fn record(error: &Arc<Mutex<Option<SpiceError>>>, spice_error: &SpiceError) {
    if let Ok(mut slot) = error.lock() {
        if slot.is_none() {
            *slot = Some(spice_error.clone());
        }
    }
}

impl VideoCaptureProvider for SpiceProvider {
    fn next_frame(&mut self) -> Result<Option<PoolBuffer>, CaptureError> {
        // The provider has no NV12 or generic path; the RGBA path below
        // is the only one.
        Ok(None)
    }

    fn next_frame_rgba(&mut self) -> RgbaOutcome {
        match self.rx.recv_timeout(FRAME_WAIT) {
            Ok(Message::Frame(frame)) => RgbaOutcome::Frame(frame.width, frame.height, frame.rgba),
            Ok(Message::Failed(spice_error)) => {
                // The slot normally holds it already; write it if not.
                record(&self.error, &spice_error);
                self.end_of_stream = true;
                RgbaOutcome::NoFrame
            }
            Err(RecvTimeoutError::Timeout) => RgbaOutcome::NoFrame,
            Err(RecvTimeoutError::Disconnected) => {
                self.end_of_stream = true;
                RgbaOutcome::NoFrame
            }
        }
    }

    fn is_end_of_stream(&self) -> bool {
        self.end_of_stream
    }

    fn waits_for_frames(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::target::Endpoint;
    use device_manager::secret_store::Password;
    use std::io::Read;
    use std::net::TcpListener;
    use std::sync::Once;
    use std::time::Instant;

    /// A target on 127.0.0.1 with only the plain port set.
    fn target(port: u16) -> SpiceTarget {
        SpiceTarget {
            host: "127.0.0.1".to_string(),
            endpoint: Endpoint::Tcp {
                port: Some(port),
                tls_port: None,
            },
            password: None,
            ca_file: None,
            max_fps: 30,
        }
    }

    /// A port nothing listens on: bind, read the port, close it again.
    fn closed_port() -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("local addr").port();
        drop(listener);
        port
    }

    /// What a silent listener saw: a connection arrived, or it closed.
    #[derive(Debug, PartialEq)]
    enum Note {
        Accepted,
        Closed,
    }

    /// A listener on 127.0.0.1:0 that accepts connections, never answers
    /// and reports every close. Its thread loops forever and is left
    /// detached, as in session.rs's tests.
    fn silent_listener(notes: std::sync::mpsc::Sender<Note>) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("local addr").port();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = match stream {
                    Ok(stream) => stream,
                    Err(_) => return,
                };
                let _ = notes.send(Note::Accepted);
                let mut buffer = [0u8; 256];
                loop {
                    match stream.read(&mut buffer) {
                        Ok(0) | Err(_) => {
                            let _ = notes.send(Note::Closed);
                            break;
                        }
                        Ok(_) => {}
                    }
                }
            }
        });
        port
    }

    /// A frame of `width` pixels, one row tall.
    fn frame(width: u32) -> Message {
        Message::Frame(Frame {
            width,
            height: 1,
            rgba: vec![0u8; width as usize * 4],
        })
    }

    #[test]
    fn no_port_set_fails_at_once() {
        let target = SpiceTarget {
            host: "127.0.0.1".to_string(),
            endpoint: Endpoint::Tcp {
                port: None,
                tls_port: None,
            },
            password: None,
            ca_file: None,
            max_fps: 30,
        };
        let mut provider = SpiceProvider::connect(target);
        let handle = provider.error_handle();
        assert!(matches!(provider.next_frame_rgba(), RgbaOutcome::NoFrame));
        assert!(provider.is_end_of_stream());
        assert!(matches!(
            provider.last_error(),
            Some(SpiceError::Protocol(_))
        ));
        assert!(matches!(handle.last_error(), Some(SpiceError::Protocol(_))));
        assert!(!handle.is_connected(), "a failed check never connected");
    }

    #[test]
    fn closed_port_reaches_with_its_reason() {
        let port = closed_port();
        let mut provider = SpiceProvider::connect(target(port));
        let deadline = Instant::now() + Duration::from_secs(5);
        while !provider.is_end_of_stream() && Instant::now() < deadline {
            assert!(matches!(provider.next_frame_rgba(), RgbaOutcome::NoFrame));
        }
        assert!(provider.is_end_of_stream());
        assert!(matches!(
            provider.last_error(),
            Some(SpiceError::CannotReachHost { .. })
        ));
        assert!(
            !provider.error_handle().is_connected(),
            "a closed port never connected"
        );
    }

    #[test]
    fn push_keeps_the_newest_and_never_blocks() {
        let (tx, rx) = bounded(1);
        // Two frames without reading: only the second is received.
        push(&tx, &rx, frame(2));
        push(&tx, &rx, frame(4));
        match rx.try_recv() {
            Ok(Message::Frame(frame)) => assert_eq!(frame.width, 4),
            _ => panic!("expected the newest frame"),
        }
        // A frame then a Failed: the Failed is received.
        push(&tx, &rx, frame(6));
        push(&tx, &rx, Message::Failed(SpiceError::Protocol("ended".to_string())));
        match rx.try_recv() {
            Ok(Message::Failed(_)) => {}
            _ => panic!("expected the Failed message"),
        }
        // Pushing into a full channel never blocks.
        let started = Instant::now();
        for width in 1..=1000u32 {
            push(&tx, &rx, frame(width));
        }
        assert!(started.elapsed() < Duration::from_secs(1));
        match rx.try_recv() {
            Ok(Message::Frame(frame)) => assert_eq!(frame.width, 1000),
            _ => panic!("expected the last frame"),
        }
    }

    #[test]
    fn silent_listener_stays_open_and_drops_quickly() {
        let (notes_tx, notes_rx) = std::sync::mpsc::channel();
        let port = silent_listener(notes_tx);
        let started = Instant::now();
        let mut provider = SpiceProvider::connect(target(port));
        assert!(started.elapsed() < Duration::from_millis(100));
        for _ in 0..3 {
            assert!(matches!(provider.next_frame_rgba(), RgbaOutcome::NoFrame));
            assert!(!provider.is_end_of_stream());
        }
        let started = Instant::now();
        drop(provider);
        assert!(started.elapsed() < Duration::from_millis(300));
        // The listener sees the connection and its close within a second.
        assert_eq!(
            notes_rx.recv_timeout(Duration::from_secs(1)),
            Ok(Note::Accepted)
        );
        assert_eq!(
            notes_rx.recv_timeout(Duration::from_secs(1)),
            Ok(Note::Closed)
        );
        // The listener thread loops on `incoming()` forever, as in
        // session.rs's tests: left detached, never joined.
    }

    /// A test logger that stores every line in a static vector.
    struct LineLogger;

    static LINES: Mutex<Vec<String>> = Mutex::new(Vec::new());
    static LOGGER: Once = Once::new();

    impl log::Log for LineLogger {
        fn enabled(&self, _metadata: &log::Metadata) -> bool {
            true
        }
        fn log(&self, record: &log::Record) {
            if let Ok(mut lines) = LINES.lock() {
                lines.push(record.args().to_string());
            }
        }
        fn flush(&self) {}
    }

    #[test]
    fn password_never_reaches_the_log() {
        // Installed once; other tests may log meanwhile, which is fine.
        LOGGER.call_once(|| {
            log::set_logger(&LineLogger).expect("the logger is set once");
            log::set_max_level(log::LevelFilter::Trace);
        });
        let secret = "p4ss-w0rd-∆-never-logged-9271";
        let target = SpiceTarget {
            host: "127.0.0.1".to_string(),
            endpoint: Endpoint::Tcp {
                port: Some(closed_port()),
                tls_port: None,
            },
            password: Some(Password::new(secret)),
            ca_file: None,
            max_fps: 30,
        };
        let mut provider = SpiceProvider::connect(target);
        let deadline = Instant::now() + Duration::from_secs(5);
        while !provider.is_end_of_stream() && Instant::now() < deadline {
            provider.next_frame_rgba();
        }
        assert!(provider.is_end_of_stream());
        let error = provider.last_error().expect("the session ended");
        assert!(!format!("{error:?}").contains(secret));
        assert!(!error.to_string().contains(secret));
        let lines = LINES.lock().expect("the lines are readable");
        for line in lines.iter() {
            assert!(!line.contains(secret), "the log holds the password: {line}");
        }
    }
}