//! `vnc_client` — the VNC source driver (epic 9, story 9.2, ticket 5).
//!
//! One connection per thread: [`VncProvider::connect`] starts a driver
//! thread that connects to a VNC server, keeps the whole remote screen as
//! RGBA8 pixels, and hands whole pictures to the existing pipeline through
//! the full-colour provider path (story 9.1). All network and decoding work
//! happens on the driver thread (INV-1); this crate's caller side only ever
//! touches a `bounded(1)` channel, an atomic stop flag and one shared error
//! slot (story 9.5 review G).
//!
//! Input (story 9.3): the window side sends keys, pointer moves, buttons
//! and wheel through one [`input::VncInputSlot`] per source; the driver
//! drains that slot from its event loop and is the only task that calls
//! `client.input` (plan P12). There is still no config block or reconnect
//! (story 9.2 ticket 4). The server draws its own pointer into the picture —
//! the cursor pseudo-encoding is never requested (E09-REQ-22).

mod driver;
pub mod input;
mod screen;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use core_pipeline::{RgbaOutcome, VideoCaptureProvider};
use crossbeam::channel::{Receiver, RecvTimeoutError};
use device_manager::Password;

use crate::input::VncInputSlot;
// The trait's next_frame signature names ffmpeg::Error; core_pipeline does
// the same alias (the ffmpeg-next package provides the `ffmpeg` library).
use ffmpeg_next as ffmpeg;
use pouncelot_types::PoolBuffer;

/// How long [`VncProvider::next_frame_rgba`] waits for a frame before
/// reporting "no frame" (the plan's provider design; the same 100 ms the
/// GameStream provider uses).
const FRAME_WAIT: Duration = Duration::from_millis(100);

/// Story 9.3 review C12: how long [`VncProvider::drop`] waits for the driver
/// thread to end after setting the stop flag. The driver notices the flag
/// within its 100 ms event wait and signals as its last act, so 300 ms is
/// generous; past it the thread is left detached rather than blocking the
/// app.
const DRIVER_JOIN_TIMEOUT: Duration = Duration::from_millis(300);

/// What to connect to and how.
#[derive(Debug)]
pub struct VncTarget {
    /// Host name or address of the VNC server.
    pub host: String,
    /// TCP port (5900 + display number conventionally).
    pub port: u16,
    /// Login method and credentials.
    pub login: VncLogin,
    /// Cap on the driver's refresh requests and frames per second, in
    /// frames per second (story 9.2 review R2): the driver paces both at
    /// `1 / max_fps` so the pull matches the rate Pouncelot displays at —
    /// callers pass `app_config.pipeline.fps` (default 60). The driver
    /// clamps the value into 1..=120 itself, so an out-of-range field can
    /// never divide by zero or run the pull loose.
    pub max_fps: u32,
    /// The input slot and generation this driver claims when it connects
    /// (story 9.3 task 3). `None` keeps the source view-only — the driver
    /// sends no input and never touches a slot. `Some((slot, gen))` makes
    /// the driver release everything the previous connection may have left
    /// down, bring `gen` online, and drain the window's input from the
    /// event loop (plan P12). The capture side calls
    /// [`VncInputSlot::begin_connection`] before building the target, so
    /// `gen` is the generation this connection must go online under.
    pub input: Option<(Arc<VncInputSlot>, u64)>,
}

/// The login method of a [`VncTarget`].
///
/// Passwords are held as [`Password`]: redacted in `Debug` and `Display`,
/// not cloneable, and its stored bytes are wiped on drop. The driver
/// copies the plaintext into `Zeroizing` strings it wipes itself and hands
/// the VNC library clones; those clones are owned by the library for the
/// handshake and cannot be wiped from here (INV-3, INV-10).
#[derive(Debug)]
pub enum VncLogin {
    /// No credentials. A server that demands a password ends the session
    /// with a "login refused" error.
    None,
    /// Classic VNC authentication (security type 2) with a password.
    Password(Password),
    /// Apple Remote Desktop (security type 30, RFB 003.889) with a user
    /// name and password, as on macOS screen sharing.
    Apple {
        /// The account name presented to the server.
        user: String,
        /// The account password.
        password: Password,
    },
}

/// Why a VNC session ended.
///
/// Every variant says what to check. No variant ever carries the password
/// (INV-3): reasons come from the server's failure strings or from text
/// this crate writes, never from credentials.
///
/// `Clone` so the error can live in the shared slot behind
/// [`VncProvider::error_handle`] (story 9.5 review G).
#[derive(Debug, Clone, thiserror::Error)]
pub enum VncError {
    /// The TCP connection could not be made: refused, timed out (5 s) or
    /// no route. Distinct from [`VncError::LoginRefused`] — the server was
    /// never reached, so it could not refuse anything.
    #[error("cannot reach the VNC server at {host}:{port} — check the address and port, and that the server runs ({reason})")]
    CannotReachHost {
        /// The host that could not be reached.
        host: String,
        /// The port that could not be reached.
        port: u16,
        /// What the OS or the deadline said.
        reason: String,
    },
    /// The server was reached but refused the login: wrong password, no
    /// password configured where one is required, or a security-type the
    /// client will not use.
    #[error("login to the VNC server at {host} was refused — check the credentials ({reason})")]
    LoginRefused {
        /// The host that refused.
        host: String,
        /// The server's refusal reason, or what this crate knows about it.
        reason: String,
    },
    /// Apple Remote Desktop authentication failed or is not available.
    #[error("Apple login to the VNC server at {host} failed — check the Apple Remote Desktop credentials ({reason})")]
    ArdLoginFailed {
        /// The host that refused.
        host: String,
        /// The ARD failure reason.
        reason: String,
    },
    /// The host offers no VNC password login (plan L4): a password
    /// source can never log in here, so retrying or typing a VNC password
    /// cannot help — the fix is to change the source's login kind.
    #[error("the VNC server at {host} does not offer a VNC password login")]
    PasswordLoginUnavailable {
        /// The host that offers no VNC password login.
        host: String,
        /// True when the host is a Mac that wants the Apple Screen
        /// Sharing login.
        apple: bool,
    },
    /// The server asked for a password and this source has none saved
    /// (plan E1/E2): the source is configured for a "No password" login,
    /// but the host wants one — VNC auth was demanded, or the host only
    /// offers an Apple login this client cannot complete without ARD
    /// credentials. Distinct from [`VncError::LoginRefused`]: nothing was
    /// refused, the credential is simply missing. The feed parks and the
    /// overlay asks for the password; saving one restarts the feed.
    #[error("the VNC server at {host} is waiting for a password — none is saved for this source ({reason})")]
    PasswordRequired {
        /// The host that asked for a password.
        host: String,
        /// What the server asked for: VNC auth, or a security type the
        /// client cannot negotiate without Apple credentials.
        reason: String,
    },
    /// The server's desktop size is not supported: zero, wider or taller
    /// than 8192, or more than 8,294,400 pixels (e.g. 7680x4320).
    #[error("the VNC server's screen size is not supported — it is zero, wider or taller than 8192, or more than 8,294,400 pixels; shrink the server's desktop resolution")]
    ScreenTooLarge,
    /// Anything else: a broken connection, undecodable server data, a
    /// missing runtime. The message says what happened.
    #[error("VNC protocol error: {0}")]
    Protocol(String),
}

/// A handle to the error that ended a VNC session, decoupled from the
/// [`VncProvider`] itself (story 9.5 review G).
///
/// Story 9.2 boxes the provider in a `VideoCapture` and loses access to
/// [`VncProvider::last_error`]; a handle taken before that keeps the error
/// reachable. The handle and the provider read the same shared slot, which
/// the driver writes as soon as the session fails.
#[derive(Debug, Clone)]
pub struct VncErrorHandle {
    error: Arc<Mutex<Option<VncError>>>,
}

impl VncErrorHandle {
    /// The error that ended the session, if there was one. Never contains
    /// the password (INV-3).
    pub fn last_error(&self) -> Option<VncError> {
        self.error.lock().ok().and_then(|slot| slot.clone())
    }
}

/// A message from the driver thread to the provider.
///
/// `Frame` swaps out an unread frame when the channel is full — the
/// provider always ends up with the newest picture. `Failed` is sent once,
/// when the session ends with an error, and is never swapped away.
#[derive(Debug)]
pub(crate) enum DriverMessage {
    /// A whole picture: width, height, tightly packed RGBA8 bytes.
    Frame {
        /// Frame width in pixels.
        width: u32,
        /// Frame height in pixels.
        height: u32,
        /// `width * height * 4` bytes, row major, alpha 255.
        rgba: Vec<u8>,
    },
    /// The session ended with an error.
    Failed(VncError),
}

/// A VNC source for the capture pipeline, fed by one driver thread.
///
/// [`VncProvider::connect`] starts the driver at once and returns; connection
/// and login failures arrive through the provider like any other outcome —
/// `next_frame_rgba` reports "no frame" with [`VncProvider::is_end_of_stream`]
/// true, and the error itself stays available through
/// [`VncProvider::last_error`] for story 9.2's status line.
///
/// Dropping the provider sets the stop flag; the driver thread notices
/// within its 100 ms event wait and ends — well inside INV-1's one second.
pub struct VncProvider {
    rx: Receiver<DriverMessage>,
    stop: Arc<AtomicBool>,
    /// The shared error slot (story 9.5 review G): the driver writes the
    /// failure here as soon as the session ends with one, so the error stays
    /// reachable through [`VncProvider::error_handle`] after this provider
    /// has been moved or boxed in a `VideoCapture`.
    error: Arc<Mutex<Option<VncError>>>,
    end_of_stream: bool,
    /// The driver thread's handle and its done-signal (story 9.3 review
    /// C12), so [`Drop`] can bound the wait for the thread to end instead
    /// of leaving it running after the provider is gone.
    driver: Option<(std::thread::JoinHandle<()>, Receiver<()>)>,
}

impl VncProvider {
    /// Start a VNC session against `target` on its own driver thread and
    /// return the provider. Returns at once — connecting, logging in and
    /// the first frame all happen on the driver thread (INV-1).
    pub fn connect(target: VncTarget) -> Self {
        let (tx, rx) = driver::frame_channel();
        let stop = Arc::new(AtomicBool::new(false));
        let error = Arc::new(Mutex::new(None));
        let driver = driver::spawn(
            target,
            tx.clone(),
            rx.clone(),
            Arc::clone(&stop),
            Arc::clone(&error),
        );
        Self {
            rx,
            stop,
            error,
            end_of_stream: false,
            driver,
        }
    }

    /// The error that ended the session, if there was one. Kept for story
    /// 9.2 to show; never contains the password (INV-3). Reads the shared
    /// slot the driver writes (story 9.5 review G).
    pub fn last_error(&self) -> Option<VncError> {
        self.error.lock().ok().and_then(|slot| slot.clone())
    }

    /// A handle to the driver's last error, readable after this provider has
    /// been moved or boxed (story 9.5 review G). The handle and
    /// [`VncProvider::last_error`] read the same shared slot.
    pub fn error_handle(&self) -> VncErrorHandle {
        VncErrorHandle {
            error: Arc::clone(&self.error),
        }
    }
}

impl Drop for VncProvider {
    fn drop(&mut self) {
        // INV-1: the driver checks this flag within its 100 ms event wait
        // and ends well inside the one-second bound.
        self.stop.store(true, Ordering::Relaxed);
        // Story 9.3 review C12: give the driver thread a bounded chance to
        // finish. It signals on `done` as its last act — after the session
        // runtime (and the TCP socket) is already gone — so 300 ms is
        // generous over its 100 ms event wait. If it is wedged on something
        // that ignores the stop flag, never block the app on it: leave the
        // thread detached and move on.
        if let Some((handle, done)) = self.driver.take() {
            match done.recv_timeout(DRIVER_JOIN_TIMEOUT) {
                // The driver signalled it is done, or it ended without
                // signalling. Either way it is no longer running, so reap
                // it; the join returns at once.
                Ok(()) | Err(RecvTimeoutError::Disconnected) => {
                    let _ = handle.join();
                }
                // The driver did not end within the bound. Never block the
                // app on a wedged thread.
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }
}

impl VideoCaptureProvider for VncProvider {
    fn next_frame(&mut self) -> Result<Option<PoolBuffer>, ffmpeg::Error> {
        // The VNC source has no Video-frame path — the full-colour path
        // carries everything. Ok(None) keeps the generic loop quiet.
        Ok(None)
    }

    fn next_frame_rgba(&mut self) -> RgbaOutcome {
        match self.rx.recv_timeout(FRAME_WAIT) {
            Ok(DriverMessage::Frame {
                width,
                height,
                rgba,
            }) => RgbaOutcome::Frame(width, height, rgba),
            // The session ended with an error. The driver records it in the
            // shared slot as soon as the session fails (story 9.5 review
            // G); the message carries the same error as a fallback so the
            // slot is filled even if that write were ever lost. The provider
            // flags end-of-stream so the capture loop sees it instead of a
            // failure string (the plan's provider design).
            Ok(DriverMessage::Failed(error)) => {
                if let Ok(mut slot) = self.error.lock() {
                    if slot.is_none() {
                        *slot = Some(error);
                    }
                }
                self.end_of_stream = true;
                RgbaOutcome::NoFrame
            }
            // Still screen: the driver sends nothing while the screen has
            // not changed, so waiting 100 ms and reporting "no frame" is
            // the whole story (E09-REQ-06, "Still screen").
            Err(RecvTimeoutError::Timeout) => RgbaOutcome::NoFrame,
            // The driver ended and dropped its sender: nothing more will
            // ever arrive. A `Failed` message sent before that would have
            // been delivered above instead.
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
        // The driver thread paces its own reads (refresh requests and
        // frames at the target's `max_fps`; story 9.2 review R2); the
        // capture loop must not add its idle sleep on top (plan Code Map).
        true
    }
}