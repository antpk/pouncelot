//! `rdp_client` — the RDP source driver (epic 11, story 11.2).
//!
//! Shaped like `vnc_client`: [`RdpProvider::connect`] starts one driver
//! thread that connects, logs in, keeps the whole remote screen as RGBA8 and
//! hands whole pictures to the pipeline. The caller's side only touches a
//! `bounded(1)` channel, a stop signal and one shared error slot (INV-1).
//!
//! The server's certificate is compared with the saved fingerprint before
//! the user name or the password is sent; there is no way to switch that off.
//! [`fetch_certificate`] reads the fingerprint for the editor to show.
//!
//! The driver never reconnects: the capture loop does that.

mod arrow;
mod certificate;
// The RDPDR device channel (plan T11b task A1); the driver wires it in
// beside the sound channel (task B).
mod devices;
mod driver;
mod error;
mod input;
// The capturing logger for this crate's unit tests (plan T11b task C).
#[cfg(test)]
mod log_capture_tests;
mod login_log;
// The RDPSND sound handler and channel (plan T11 task B1); the driver
// wires it in through [`RdpProvider::connect_with_sound`] (task B2).
mod sound;

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use core_pipeline::{CaptureError, RgbaOutcome, VideoCaptureProvider};
use crossbeam::channel::{Receiver, RecvTimeoutError};
use device_manager::Password;
use pouncelot_types::PoolBuffer;
use remote_input::InputSlot;
use tokio::sync::watch;

pub use certificate::fetch_certificate;
pub use core_pipeline::{SoundEvent, SoundSink};
pub use login_log::is_login_target;
pub use error::{EndReason, LoginRefusal, RdpError};

/// How long [`RdpProvider::next_frame_rgba`] waits before reporting "no
/// frame"; the same as the other network sources.
const FRAME_WAIT: Duration = Duration::from_millis(100);

/// How long dropping the provider waits for the driver to release the keys
/// and close. Past it the thread is left to end by itself.
const DRIVER_JOIN_TIMEOUT: Duration = Duration::from_millis(300);

/// What to connect to and how.
#[derive(Debug)]
pub struct RdpTarget {
    /// Host name or address.
    pub host: String,
    /// TCP port, 3389 by default on Windows.
    pub port: u16,
    /// The account name.
    pub user: String,
    /// The Windows domain, if the account belongs to one.
    pub domain: Option<String>,
    /// The account password.
    pub password: Password,
    /// Desktop width to ask for; the server may choose another one.
    pub width: u16,
    /// Desktop height to ask for.
    pub height: u16,
    /// Most pictures per second, clamped to 1..=120.
    pub max_fps: u32,
    /// The trusted certificate as [`fetch_certificate`] returned it. `None`
    /// ends the session with [`RdpError::UnknownCertificate`].
    pub certificate: Option<String>,
    /// The input slot and the generation from
    /// [`InputSlot::begin_connection`]; `None` is view-only.
    pub input: Option<(Arc<InputSlot>, u64)>,
}

/// A handle to the error that ended a session. It outlives the provider.
#[derive(Debug, Clone, Default)]
pub struct RdpErrorHandle {
    error: Arc<Mutex<Option<RdpError>>>,
}

impl RdpErrorHandle {
    /// The error that ended the session, if there was one. Never contains
    /// the password (INV-3).
    pub fn last_error(&self) -> Option<RdpError> {
        self.error
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub(crate) fn record(&self, error: RdpError) {
        *self.error.lock().unwrap_or_else(PoisonError::into_inner) = Some(error);
    }
}

/// One whole picture: tightly packed RGBA8, alpha 255.
#[derive(Debug)]
pub(crate) struct Frame {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) rgba: Vec<u8>,
}

/// An RDP source for the capture pipeline, fed by one driver thread.
///
/// Failures arrive as the end of the stream; the reason is in
/// [`RdpProvider::last_error`] and [`RdpProvider::error_handle`].
pub struct RdpProvider {
    rx: Receiver<Frame>,
    error: RdpErrorHandle,
    end_of_stream: bool,
    /// Setting it to `true`, or dropping it, stops the driver.
    stop: watch::Sender<bool>,
    driver: Option<driver::Driver>,
}

impl RdpProvider {
    /// Start a session on its own thread. Returns at once.
    pub fn connect(target: RdpTarget) -> Self {
        Self::connect_with_sound(target, None)
    }

    /// Start a session on its own thread with a sound sink: the server's
    /// audio is redirected to this machine and plays through it. `None`
    /// is the same as [`connect`](Self::connect): no audio at all.
    pub fn connect_with_sound(target: RdpTarget, sound: Option<SoundSink>) -> Self {
        let (stop, stopped) = watch::channel(false);
        let error = RdpErrorHandle::default();
        let (rx, driver) = driver::spawn(target, sound, stopped, error.clone());
        Self {
            rx,
            error,
            end_of_stream: false,
            stop,
            driver,
        }
    }

    /// The error that ended the session, if there was one.
    pub fn last_error(&self) -> Option<RdpError> {
        self.error.last_error()
    }

    /// A handle that stays readable after this provider is boxed or dropped.
    pub fn error_handle(&self) -> RdpErrorHandle {
        self.error.clone()
    }
}

impl Drop for RdpProvider {
    fn drop(&mut self) {
        self.stop.send_replace(true);
        if let Some((thread, done)) = self.driver.take() {
            // Only a finished thread is joined, so this never blocks longer
            // than the timeout.
            if done.recv_timeout(DRIVER_JOIN_TIMEOUT) != Err(RecvTimeoutError::Timeout) {
                let _ = thread.join();
            }
        }
    }
}

impl VideoCaptureProvider for RdpProvider {
    fn next_frame(&mut self) -> Result<Option<PoolBuffer>, CaptureError> {
        // Everything goes through the full-colour path.
        Ok(None)
    }

    fn next_frame_rgba(&mut self) -> RgbaOutcome {
        match self.rx.recv_timeout(FRAME_WAIT) {
            Ok(frame) => RgbaOutcome::Frame(frame.width, frame.height, frame.rgba),
            // Nothing changed on the screen.
            Err(RecvTimeoutError::Timeout) => RgbaOutcome::NoFrame,
            // The driver ended. It records its error before it lets go of
            // the channel, so the reason is there by now.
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
