//! The driver thread: one VNC connection, its own current-thread tokio
//! runtime, its own kept screen image (story 9.2, ticket 5).
//!
//! INV-1: all network and decoding work happens here, never on the caller's
//! thread. The provider side only ever touches a `bounded(1)` crossbeam
//! channel and an atomic stop flag.
//!
//! Frame batching: vnc-rs emits one event per rectangle; with
//! `notify_update_end(true)` (vnc-rs PR #26, pulled in through the root
//! `[patch.crates-io]`) it also emits `FramebufferUpdateEnd` after the last
//! rectangle of every update. A picture is handed out only between updates,
//! so an update split across TCP reads is never shown half-drawn, however
//! long the gap (story 9.5 review D). If the screen is dirty, no update is
//! in progress and at least one pixel rectangle has arrived since connect
//! (story 9.5 review F), hand out exactly one frame (at most `max_fps` per
//! second). Update requests follow the updates (story 9.2 review R, paced
//! per story 9.2 review R2): one request stays outstanding — vnc-rs' own
//! connect-time full-screen one first — and the next `X11Event::Refresh`
//! goes out when the update ends, never sooner than `1 / max_fps` after the
//! previous request and never skipped: an end that arrives early waits out
//! the remainder. `max_fps` comes from the target (callers pass
//! `app_config.pipeline.fps`, the rate Pouncelot displays at) and is
//! clamped into 1..=120 here. While a request is outstanding and nothing
//! has arrived for 1 s, it is re-sent (keepalive), so a dropped request or
//! a server that ignores requests on a still screen cannot stall the pull.
//! While the screen is still nothing is sent.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crossbeam::channel::{bounded, Receiver, Sender, TrySendError};
use log::{debug, info, warn};
use tokio::net::TcpStream;
use vnc::{
    PixelFormat, VncConnector, VncEncoding, VncError as VncLibraryError, VncEvent, X11Event,
};
use zeroize::Zeroizing;

use crate::screen::ScreenImage;
use crate::{DriverMessage, VncError, VncLogin, VncTarget};

/// TCP connect deadline (plan: 5 s; matrix row "Port refused").
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// How long the driver blocks for the first event of a batch before it
/// re-checks the stop flag. INV-1 needs the thread to end within 1 s of the
/// provider being dropped; this bounds the blind window at 100 ms.
const EVENT_WAIT: Duration = Duration::from_millis(100);
/// The rate range [`clamp_max_fps`] accepts (story 9.2 review R2): the
/// pipeline config validates `pipeline.fps` into 1..=120, and the driver
/// clamps into the same range itself so a bad value can never divide by
/// zero (0) or pace the pull to a crawl (an oversized value).
const MAX_FPS_RANGE: std::ops::RangeInclusive<u32> = 1..=120;
/// Keepalive for the outstanding update request (story 9.2 review R):
/// while a request is outstanding and no answer to it has arrived since it
/// went out, it is re-sent this long after the last send — a dropped request or
/// a server that does not answer incremental requests on a still screen
/// must not stall the pull. Long enough that a slow-but-alive server (the
/// 2011 Mac answers in ~600 ms) is never double-booked with a re-send.
const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(1);

/// Clamp a configured frame rate into the driver's supported range
/// (story 9.2 review R2), so the interval below can never divide by zero.
fn clamp_max_fps(max_fps: u32) -> u32 {
    max_fps.clamp(*MAX_FPS_RANGE.start(), *MAX_FPS_RANGE.end())
}

/// The per-session pacing interval (story 9.2 review R2): one second over
/// the clamped `max_fps`. It is both the minimum gap between refresh
/// requests and the minimum gap between frames — the pull is paced at the
/// rate Pouncelot displays at (the caller passes
/// `app_config.pipeline.fps`), replacing story 9.2 review R's fixed 30/s.
/// A frame or request withheld by the cap stays pending and goes out with
/// the next batch — nothing is lost, only paced.
fn session_interval(max_fps: u32) -> Duration {
    Duration::from_secs(1) / clamp_max_fps(max_fps)
}
/// RFB handshake deadline (story 9.5 review A): vnc-rs' `try_start()` has no
/// timeout of its own, so a server that accepts the TCP connection but never
/// sends its greeting would hang the driver thread forever. After this long
/// without a completed handshake the session ends "cannot reach host".
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// A `Refresh` request must be answered within this long (story 9.5 review
/// B): if the server stops reading, `client.input(Refresh)` would otherwise
/// block forever and the thread would never notice the provider was dropped.
const REFRESH_TIMEOUT: Duration = Duration::from_secs(1);

/// Create the driver↔provider channel: capacity 1, the latest frame wins.
pub(crate) fn frame_channel() -> (Sender<DriverMessage>, Receiver<DriverMessage>) {
    bounded(1)
}

/// Spawn the driver thread for `target`. The thread builds a current-thread
/// tokio runtime, runs the session on it, and drops the runtime when the
/// session ends — dropping it closes the TCP socket and cancels the
/// vnc-rs tasks with it.
pub(crate) fn spawn(
    target: VncTarget,
    tx: Sender<DriverMessage>,
    rx: Receiver<DriverMessage>,
    stop: Arc<AtomicBool>,
    error_slot: Arc<Mutex<Option<VncError>>>,
) {
    // Clone for the thread; the original stays here so a failed spawn can
    // still record the error through the provider (story 9.5 review G).
    let thread_error_slot = Arc::clone(&error_slot);
    let spawned = std::thread::Builder::new()
        .name("vnc-driver".to_string())
        .spawn({
            // Clones for the thread; the originals stay here so a failed
            // spawn can still report through the provider.
            let tx = tx.clone();
            let rx = rx.clone();
            move || {
                let runtime =
                    match tokio::runtime::Builder::new_current_thread()
                        // The session paces itself with `tokio::time::timeout`
                        // (connect deadline, event waits) and vnc-rs reads
                        // and writes the socket through tokio; without the
                        // timer and IO drivers those calls panic instead of
                        // firing.
                        .enable_time()
                        .enable_io()
                        .build() {
                        Ok(runtime) => runtime,
                        Err(e) => {
                            // A runtime that will not build is a genuine
                            // failure; report it through the provider like
                            // any other.
                            let error = VncError::Protocol(format!(
                                "could not start the VNC driver runtime: {e}"
                            ));
                            record_error(&thread_error_slot, &error);
                            send_latest(&tx, &rx, DriverMessage::Failed(error));
                            return;
                        }
                    };
                runtime.block_on(run_session(
                    target, tx, rx, stop, thread_error_slot,
                ));
                // `runtime` drops here: socket closed, vnc-rs tasks
                // cancelled.
            }
        });
    if let Err(e) = spawned {
        // Thread spawn only fails under resource exhaustion, but a failed
        // spawn must still surface through the provider, never panic.
        let error = VncError::Protocol(format!(
            "could not start the VNC driver thread: {e}"
        ));
        record_error(&error_slot, &error);
        send_latest(&tx, &rx, DriverMessage::Failed(error));
    }
}

/// Record the session's error in the provider's shared slot (story 9.5
/// review G) so it stays reachable through `VncProvider::error_handle()`
/// after the provider has been boxed. Best-effort: a poisoned lock never
/// panics the driver.
fn record_error(error_slot: &Mutex<Option<VncError>>, error: &VncError) {
    if let Ok(mut slot) = error_slot.lock() {
        *slot = Some(error.clone());
    }
}

/// Resolve when the provider is dropped (story 9.5 review A). Polled at most
/// every 100 ms so the connect/handshake phase can watch the stop flag
/// without a wakeup channel: a silent server must not be able to hang the
/// driver thread past a provider drop (INV-1).
async fn stop_watcher(stop: &AtomicBool) {
    loop {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// How long the event loop blocks for the next batch's first event (story
/// 9.5 review C): the plain event wait, capped by the soonest deadline that
/// needs a wakeup — while no request is outstanding, the time until the
/// next one is due; while one is outstanding and nothing has arrived since
/// it went out, the keepalive re-send; and — while the screen is dirty —
/// the time until the next frame is due. Waking at the soonest deadline
/// keeps a responsive server at the configured `max_fps` pace instead of
/// the fixed 100 ms poll.
fn next_event_wait(
    last_request: Instant,
    last_frame: Instant,
    request_outstanding: bool,
    quiet_since_send: bool,
    dirty: bool,
    interval: Duration,
) -> Duration {
    let mut wait = EVENT_WAIT;
    if request_outstanding {
        // Keepalive (story 9.2 review R): while the outstanding request
        // has had no answer at all since it went out, wake up for its
        // re-send deadline. Once an answer starts arriving the flag
        // clears and this cap drops away.
        if quiet_since_send {
            if let Some(until) = KEEPALIVE_INTERVAL.checked_sub(last_request.elapsed()) {
                wait = wait.min(until);
            }
        }
    } else if let Some(until) = interval.checked_sub(last_request.elapsed()) {
        // The next request is due this long after the previous one.
        wait = wait.min(until);
    }
    if dirty {
        if let Some(until) = interval.checked_sub(last_frame.elapsed()) {
            wait = wait.min(until);
        }
    }
    wait
}

/// Connect, log in, then run the event loop until the connection ends, the
/// provider is dropped, or the server goes away. Every failure ends the
/// session with [`DriverMessage::Failed`] on the channel.
async fn run_session(
    target: VncTarget,
    tx: Sender<DriverMessage>,
    rx: Receiver<DriverMessage>,
    stop: Arc<AtomicBool>,
    error_slot: Arc<Mutex<Option<VncError>>>,
) {
    let host = target.host.clone();
    let port = target.port;
    // The pacing cap (story 9.2 review R2) is read before `login` moves the
    // target: the driver paces its requests and frames at this rate.
    let max_fps = target.max_fps;
    // Clones for the failure path: the session moves the originals into
    // `stream_session`, and a session that failed before (or inside) it must
    // still report through the channel.
    let tx_for_fail = tx.clone();
    let rx_for_fail = rx.clone();

    // Story 9.5 review A: the connect and the RFB handshake watch the stop
    // flag and run under a deadline. vnc-rs' `try_start()` has no timeout of
    // its own, so without this a server that accepts the TCP connection but
    // never sends its greeting hangs the thread forever, and a provider drop
    // mid-handshake would not end it (INV-1).
    let handshake = async {
        let stream = connect(&host, port).await?;
        login(target, stream).await
    };
    let handshake_result = tokio::select! {
        result = handshake => result,
        _ = stop_watcher(&stop) => {
            debug!("VNC driver stopping during the handshake: provider dropped");
            return;
        }
        _ = tokio::time::sleep(HANDSHAKE_TIMEOUT) => Err(VncError::CannotReachHost {
            host: host.clone(),
            port,
            reason: format!("no VNC greeting within {} s", HANDSHAKE_TIMEOUT.as_secs()),
        }),
    };

    let client = match handshake_result {
        Ok(client) => client,
        Err(e) => {
            warn!("VNC driver for {host}:{port} failed: {e}");
            // Record in the shared slot first (story 9.5 review G) so the
            // error is reachable through the handle even if the provider is
            // boxed and nobody reads the channel.
            record_error(&error_slot, &e);
            // Non-blocking: an unread frame is swapped out rather than the
            // failure waiting forever behind a provider that stopped
            // reading. The provider may already be gone; best-effort.
            send_latest(&tx_for_fail, &rx_for_fail, DriverMessage::Failed(e));
            return;
        }
    };

    match stream_session(client, tx, rx, stop, max_fps).await {
        Ok(()) => {
            debug!("VNC driver for {host}:{port} ended cleanly");
        }
        Err(e) => {
            warn!("VNC driver for {host}:{port} failed: {e}");
            record_error(&error_slot, &e);
            send_latest(&tx_for_fail, &rx_for_fail, DriverMessage::Failed(e));
        }
    }
    // Every channel handle drops here: the provider's receiver then reports
    // disconnect once the queue is empty, even if a `Failed` message could
    // not be delivered.
}

/// TCP connect with the 5 s deadline. Refused, timed out and no-route all
/// surface here as IO errors and become "cannot reach host" — distinct
/// from a login refusal (matrix rows "Port refused" vs "Wrong password").
async fn connect(host: &str, port: u16) -> Result<TcpStream, VncError> {
    let addr = format!("{host}:{port}");
    let stream = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(&addr))
        .await
        .map_err(|_| VncError::CannotReachHost {
            host: host.to_string(),
            port,
            reason: format!("no connection within {} s", CONNECT_TIMEOUT.as_secs()),
        })?
        .map_err(|e| VncError::CannotReachHost {
            host: host.to_string(),
            port,
            reason: e.to_string(),
        })?;
    // The host was reached (the connect above succeeded), so a socket
    // option failure here is not "cannot reach host" — it is a protocol /
    // local-socket problem (story 9.5 review Q).
    stream.set_nodelay(true).map_err(|e| VncError::Protocol(format!(
        "could not set TCP_NODELAY on the VNC connection: {e}"
    )))?;
    Ok(stream)
}

/// Run the RFB handshake and login for the target's login type, then finish
/// the connection. Errors map onto the frozen `VncError` variants; the
/// password itself never enters an error, a log or a `Display`.
async fn login(
    target: VncTarget,
    stream: TcpStream,
) -> Result<vnc::VncClient, VncError> {
    let host = target.host.clone();
    match target.login {
        VncLogin::None => {
            // No credentials. The auth future is still required to pin the
            // connector's type parameter (vnc-rs gives `F` no default); it
            // is only ever awaited when the server demands VNC auth despite
            // our having no password, and then it refuses rather than send
            // an empty password — the server's refusal becomes "login
            // refused" with NoPassword's reason.
            handshake_and_login(
                stream,
                &host,
                None,
                async { Err(VncLibraryError::NoPassword) },
            )
            .await
        }
        VncLogin::Password(password) => {
            // The one place the secret leaves the type. vnc-rs takes the
            // password as an owned `String` and keeps it for the handshake,
            // so a copy the library owns is unavoidable. Hold ours in
            // `Zeroizing` so the copy this crate makes is wiped when the
            // future is dropped, and hand the library a clone through
            // `Deref` (story 9.5 review P, INV-3). Never logged, never in an
            // error.
            let secret = Zeroizing::new(password.expose().to_string());
            handshake_and_login(stream, &host, None, async move {
                Ok((*secret).clone())
            })
            .await
        }
        VncLogin::Apple { user, password } => {
            // ARD carries its own crypto; the auth future is the fallback
            // for servers that drop ARD in favour of legacy VNC auth
            // (macOS keeps the same password for both). vnc-rs takes owned
            // `String`s and keeps them, so the copies the library owns are
            // unavoidable; hold ours in `Zeroizing` so the copy this crate
            // makes is wiped, and hand the library clones through `Deref`
            // (story 9.5 review P, INV-3).
            let secret = Zeroizing::new(password.expose().to_string());
            handshake_and_login(
                stream,
                &host,
                Some((user, (*secret).clone())),
                async move { Ok((*secret).clone()) },
            )
            .await
        }
    }
}

/// Build the connector with the negotiated settings, run the handshake and
/// login, and return the client. `ard` carries Apple Remote Desktop
/// credentials when the target is a macOS server; `auth` is the password
/// future for VNC-auth servers (see [`login`] for what each login type
/// passes).
async fn handshake_and_login<F>(
    stream: TcpStream,
    host: &str,
    ard: Option<(String, String)>,
    auth: F,
) -> Result<vnc::VncClient, VncError>
where
    F: std::future::Future<Output = Result<String, VncLibraryError>>
        + Send
        + Sync
        + 'static,
{
    let mut connector = VncConnector::new(stream)
        .set_pixel_format(PixelFormat::rgba())
        .allow_shared(true)
        // RFC 6143 §7.5.2: the list is a preference order, and Raw is
        // always implicitly allowed even when absent, so Raw goes last —
        // a server that honours the order picks a compressed encoding.
        // (Story 9.2 review O: listing Raw first made Mac Screen Sharing
        // send uncompressed pixels, capping the stream at 1-2 fps.)
        // No CursorPseudo: the server draws the pointer into the picture
        // (E09-REQ-22).
        .add_encoding(VncEncoding::CopyRect)
        .add_encoding(VncEncoding::Zrle)
        .add_encoding(VncEncoding::Raw)
        .add_encoding(VncEncoding::DesktopSizePseudo)
        .add_encoding(VncEncoding::ExtendedDesktopSizePseudo)
        // vnc-rs PR #26: emit `FramebufferUpdateEnd` after each update so a
        // picture is never handed out half-drawn (story 9.5 review D).
        // TODO: drop the root `[patch.crates-io]` entry once PR #26 is
        // merged and released, and require that release here.
        .notify_update_end(true);
    if let Some((user, password)) = ard {
        connector = connector.set_ard_credentials(user, password);
    }
    let connector = connector.set_auth_method(auth);
    let result = async {
        let state = connector.build()?;
        let state = state.try_start().await?;
        state.finish()
    }
    .await;
    result.map_err(|e| map_connect_error(e, host))
}

/// Map a vnc-rs error from the connect/login phase onto `VncError`.
///
/// Wrong password and RFB failure reasons become "login refused"; the ARD
/// errors become "Apple login failed"; the library's size rejection becomes
/// "screen too large" (at connect time the only source of
/// `InvalidImageData` is the screen-size check); everything else is
/// "protocol". No variant carries the password.
fn map_connect_error(err: VncLibraryError, host: &str) -> VncError {
    match err {
        VncLibraryError::WrongPassword => VncError::LoginRefused {
            host: host.to_string(),
            reason: "the server rejected the password".to_string(),
        },
        VncLibraryError::NoPassword => VncError::LoginRefused {
            host: host.to_string(),
            reason: "the server requires a password, but none is configured"
                .to_string(),
        },
        // Row H (story 9.5): vnc-rs reuses `General` for both the server's
        // refusal reason and its own internal failures. The known
        // internal-failure strings become `Protocol`; anything else is the
        // server's refusal reason (a 3.7/3.8 server sends a reason string
        // when it refuses the security negotiation or the credentials) and
        // stays a login refusal.
        VncLibraryError::General(reason) => {
            if is_library_internal_error(&reason) {
                VncError::Protocol(reason)
            } else {
                VncError::LoginRefused {
                    host: host.to_string(),
                    reason,
                }
            }
        }
        VncLibraryError::ArdAuthFailed(reason) => VncError::ArdLoginFailed {
            host: host.to_string(),
            reason,
        },
        VncLibraryError::ArdNotOffered => VncError::ArdLoginFailed {
            host: host.to_string(),
            reason: "the server does not offer Apple Remote Desktop authentication"
                .to_string(),
        },
        VncLibraryError::ArdVersionConflict(limit) => VncError::ArdLoginFailed {
            host: host.to_string(),
            reason: format!(
                "Apple login needs the RFB 3.8 handshake, but the connection is limited to {limit:?}"
            ),
        },
        VncLibraryError::ArdProtocol(reason) => VncError::ArdLoginFailed {
            host: host.to_string(),
            reason,
        },
        // At connect time the library only produces InvalidImageData from
        // the screen-size check (7680x4320 exceeds 8,294,400 pixels).
        VncLibraryError::InvalidImageData => VncError::ScreenTooLarge,
        // Story 9.5 review Q: `ConnectError` is vnc-rs' "unknown reason"
        // connect failure — it can be a refusal as much as a close, so the
        // message must not claim only the latter.
        VncLibraryError::ConnectError => VncError::Protocol(
            "the server refused or closed the handshake".to_string(),
        ),
        // TCP refused, timed out and no-route surface earlier, in
        // `connect`; an IO error here means the connection broke mid
        // handshake.
        VncLibraryError::IoError(e) => VncError::Protocol(format!(
            "the connection broke during the handshake: {e}"
        )),
        // Story 9.5 review Q: the library's `Display` already says what is
        // wrong; the `Debug` form is noise in a user-facing message.
        other => VncError::Protocol(other.to_string()),
    }
}

/// Whether a [`VncLibraryError::General`] string is one of vnc-rs' own
/// internal failures (story 9.5 review H) rather than a server refusal
/// reason. The library reuses `General` for both, so a blanket mapping to
/// "login refused" would misreport an unsupported security type, a string
/// size limit, a closed channel, ARD randomness trouble or an unknown auth
/// result as a wrong password. Checked against the exact strings vnc-rs
/// 0.6.1 emits (`limits.rs`, `error.rs`, `connector.rs`, `auth.rs`,
/// `security/ard/{dh,creds}.rs`).
fn is_library_internal_error(reason: &str) -> bool {
    reason == "VNC string exceeds size limit"
        || reason == "Channel closed"
        || reason == "Security type apart from Vnc Auth has not been implemented"
        || reason.starts_with("ARD: no randomness available")
        || reason.starts_with("Unknown authentication result")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Story 9.5 review H: the known library-internal `General` strings map
    /// to `Protocol`; a server refusal reason stays a login refusal.
    #[test]
    fn general_internal_strings_map_to_protocol() {
        let internal = [
            "VNC string exceeds size limit",
            "Channel closed",
            "Security type apart from Vnc Auth has not been implemented",
            "ARD: no randomness available: os error 5",
            "Unknown authentication result: 7",
        ];
        for reason in internal {
            let mapped = map_connect_error(
                VncLibraryError::General(reason.to_string()),
                "127.0.0.1",
            );
            assert!(
                matches!(mapped, VncError::Protocol(_)),
                "{reason:?} should map to Protocol, got {mapped:?}"
            );
        }
    }

    #[test]
    fn general_server_reason_stays_login_refused() {
        // A 3.8 server's refusal reason is a real login refusal.
        let mapped = map_connect_error(
            VncLibraryError::General("access denied".to_string()),
            "127.0.0.1",
        );
        match mapped {
            VncError::LoginRefused { host, reason } => {
                assert_eq!(host, "127.0.0.1");
                assert_eq!(reason, "access denied");
            }
            other => panic!("expected a login refusal, got {other:?}"),
        }
    }

    /// Story 9.2 review R2: a configured rate outside the driver's range
    /// is clamped, never used as-is — 0 can never divide by zero and an
    /// oversized value cannot pace the pull to a crawl.
    #[test]
    fn max_fps_is_clamped_into_the_supported_range() {
        assert_eq!(clamp_max_fps(0), 1);
        assert_eq!(clamp_max_fps(500), 120);
        // In-range values pass through untouched.
        assert_eq!(clamp_max_fps(1), 1);
        assert_eq!(clamp_max_fps(60), 60);
        assert_eq!(clamp_max_fps(120), 120);
    }

    /// Story 9.2 review R2: the pacing interval is one second over the
    /// clamped rate, for both the request gap and the frame gap.
    #[test]
    fn session_interval_is_one_second_over_the_clamped_rate() {
        assert_eq!(
            session_interval(60),
            Duration::from_secs(1) / 60,
            "60 fps paces at ~16.7 ms"
        );
        assert_eq!(
            session_interval(20),
            Duration::from_secs(1) / 20,
            "20 fps paces at 50 ms"
        );
        // The clamp keeps the interval finite and sane at the edges.
        assert_eq!(session_interval(0), Duration::from_secs(1));
        assert_eq!(session_interval(500), Duration::from_secs(1) / 120);
    }
}

/// The event loop: batch events, keep the screen, hand out frames, and keep
/// exactly one update request outstanding — the next one follows the end of
/// the previous update, paced at `max_fps` per second (story 9.2 review R,
/// paced per R2). Ends when the connection ends, the provider is dropped
/// (`stop`), or a server error arrives; failures go out as
/// [`DriverMessage::Failed`].
async fn stream_session(
    client: vnc::VncClient,
    tx: Sender<DriverMessage>,
    rx: Receiver<DriverMessage>,
    stop: Arc<AtomicBool>,
    max_fps: u32,
) -> Result<(), VncError> {
    let mut screen = ScreenImage::new();
    // Story 9.5 review F: do not emit a frame until the first pixel
    // rectangle (a `RawImage` or `Copy`) arrives after connect. The initial
    // `SetResolution` clears the screen to opaque black and marks it dirty;
    // handing that out would show the provider a picture that is not yet a
    // picture. A mid-session resize keeps its cleared frame because
    // `pixels_seen` is already true by then.
    let mut pixels_seen = false;
    // True from the first rectangle of an update until its
    // `FramebufferUpdateEnd`: no frame is handed out in between, so a
    // picture is never half-drawn (story 9.5 review D).
    let mut mid_update = false;
    // Story 9.2 review R: one update request outstanding at a time. The
    // first request is vnc-rs' own connect-time full-screen one, already
    // sent by the time the session starts — treat it as outstanding.
    let mut request_outstanding = true;
    // When the last request went out (the connect-time one counts as sent
    // now); the next request is never sooner than `interval` (1 s over the
    // clamped `max_fps`, story 9.2 review R2) after it, so an update that
    // ends early waits out the remainder instead of sending loose or
    // skipping the slot.
    let mut last_request = Instant::now();
    // Story 9.2 review R: the outstanding request has had no answer at
    // all since it went out — no pixel rectangle and no update end. The
    // keepalive re-sends only while this holds, so a slow update still in
    // progress is never stacked on a second request, and handshake events
    // (SetResolution and the like, which do not answer an update request)
    // cannot suppress the keepalive of a request the server never
    // answers.
    let mut quiet_since_send = true;
    // Story 9.2 review R2: one pacing interval for the whole session —
    // 1 s over the clamped `max_fps` — used for both the minimum gap
    // between refresh requests and the minimum gap between frames, so the
    // pull runs at the rate Pouncelot displays at instead of a fixed 30/s.
    let interval = session_interval(max_fps);
    let mut last_frame = Instant::now()
        .checked_sub(interval)
        .unwrap_or_else(Instant::now);

    loop {
        if stop.load(Ordering::Relaxed) {
            debug!("VNC driver stopping: provider dropped");
            return Ok(());
        }
        // Hand out one frame per batch, only when something changed, at
        // least one pixel rectangle has arrived (story 9.5 review F), at
        // most `max_fps`/s (story 9.2 review R2). A frame withheld by the
        // cap stays dirty.
        if screen.is_dirty()
            && pixels_seen
            && !mid_update
            && last_frame.elapsed() >= interval
        {
            if let Some((width, height, rgba)) = screen.take_frame() {
                send_latest(
                    &tx,
                    &rx,
                    DriverMessage::Frame {
                        width,
                        height,
                        rgba,
                    },
                );
                last_frame = Instant::now();
            }
        }
        // Ask for the next update (story 9.2 review R, paced per R2): one
        // request stays outstanding — the next one goes out when the
        // previous update ended, never sooner than `interval` (1 s over the
        // clamped `max_fps`, E09-REQ-06) after the previous request,
        // waiting out the remainder rather than skipping the slot. While
        // the request is outstanding and no answer to it has arrived since
        // it went out, it is re-sent after KEEPALIVE_INTERVAL: a dropped
        // request or a server that ignores incremental requests on a still
        // screen must not stall the pull.
        let request_due = if request_outstanding {
            quiet_since_send && last_request.elapsed() >= KEEPALIVE_INTERVAL
        } else {
            last_request.elapsed() >= interval
        };
        if request_due {
            // Story 9.5 review B: a server that stops reading would make
            // `input(Refresh)` block forever on the channel's backpressure
            // (vnc-rs reserves a permit before sending). Cap the wait and
            // watch the stop flag so the thread still ends on a provider
            // drop.
            let sent = tokio::select! {
                result = client.input(X11Event::Refresh) => result,
                _ = stop_watcher(&stop) => {
                    debug!("VNC driver stopping while the server was not reading: provider dropped");
                    return Ok(());
                }
                _ = tokio::time::sleep(REFRESH_TIMEOUT) => {
                    return Err(VncError::Protocol(
                        "the server stopped responding".to_string(),
                    ));
                }
            };
            match sent {
                Ok(()) => {
                    last_request = Instant::now();
                    request_outstanding = true;
                    // This request has had no answer yet; the keepalive
                    // watches it (story 9.2 review R).
                    quiet_since_send = true;
                }
                // The connection is already gone — flush the last picture
                // (story 9.5 review E) and end cleanly.
                Err(VncLibraryError::ClientNotRunning) => {
                    flush_last_frame(&mut screen, mid_update || !pixels_seen, &tx, &rx);
                    return Ok(());
                }
                Err(e) => {
                    flush_last_frame(&mut screen, mid_update || !pixels_seen, &tx, &rx);
                    return Err(map_stream_error(e));
                }
            }
        }
        // Wait for the first event of the next batch. Story 9.5 review C:
        // the wait is the plain event wait capped by the next request's
        // deadline (the keepalive re-send while one is outstanding) and the
        // frame deadline, so a responsive server is not held to the 100 ms
        // poll and a deferred dirty frame is not delayed past its deadline.
        let wait = next_event_wait(
            last_request,
            last_frame,
            request_outstanding,
            quiet_since_send,
            screen.is_dirty() && !mid_update,
            interval,
        );
        let received = tokio::select! {
            event = client.recv_event() => event,
            _ = stop_watcher(&stop) => {
                debug!("VNC driver stopping while waiting for an event: provider dropped");
                return Ok(());
            }
            _ = tokio::time::sleep(wait) => {
                // No event within the wait window: still screen. Loop.
                continue;
            }
        };
        match received {
            Ok(event) => {
                match update_progress(&event) {
                    UpdateProgress::Rectangle { pixels } => {
                        mid_update = true;
                        // Story 9.5 review F: a pixel rectangle means the
                        // picture is real; from here on frames may be
                        // emitted.
                        if pixels {
                            pixels_seen = true;
                            // Story 9.2 review R: the outstanding request
                            // is being answered — the keepalive's silence
                            // is over.
                            quiet_since_send = false;
                        }
                    }
                    UpdateProgress::End => {
                        mid_update = false;
                        // Story 9.2 review R: the update the outstanding
                        // request asked for is complete. The next request
                        // is due now — at least `interval` after the
                        // previous one, checked at the top of the loop.
                        quiet_since_send = false;
                        request_outstanding = false;
                    }
                    UpdateProgress::Other => {}
                }
                apply_event(&mut screen, event)?;
            }
            // Connection closed: flush the last complete picture (story
            // 9.5 review E) and end cleanly.
            Err(VncLibraryError::ClientNotRunning) => {
                flush_last_frame(&mut screen, mid_update || !pixels_seen, &tx, &rx);
                return Ok(());
            }
            Err(e) => {
                flush_last_frame(&mut screen, mid_update || !pixels_seen, &tx, &rx);
                return Err(map_stream_error(e));
            }
        }
    }
}

/// Flush the last dirty picture before the session ends (story 9.5 review
/// E): when the server closes, the screen may still hold a picture the
/// `max_fps` frame cap withheld. `send_latest` is a no-op if the provider
/// is already gone, so this is safe on every end path.
fn flush_last_frame(
    screen: &mut ScreenImage,
    incomplete: bool,
    tx: &Sender<DriverMessage>,
    rx: &Receiver<DriverMessage>,
) {
    // A picture cut off mid-update is half-drawn, and one with no pixel
    // rectangle yet is only the cleared screen: keep what the provider
    // already has instead (story 9.5 review D and F).
    if incomplete {
        return;
    }
    if let Some((width, height, rgba)) = screen.take_frame() {
        send_latest(
            tx,
            rx,
            DriverMessage::Frame {
                width,
                height,
                rgba,
            },
        );
    }
}

/// Where an event sits in the server's framebuffer updates.
enum UpdateProgress {
    /// Part of an update; `pixels` when it changes pixels (raw or copy).
    Rectangle { pixels: bool },
    /// The last rectangle of the update has been delivered.
    End,
    /// Not part of an update's rectangles (the connect-time resolution,
    /// bell, clipboard text, errors).
    Other,
}

fn update_progress(event: &VncEvent) -> UpdateProgress {
    match event {
        VncEvent::RawImage(..) | VncEvent::Copy(..) => UpdateProgress::Rectangle { pixels: true },
        // A mid-session resize arrives as a pseudo-rectangle inside an
        // update; the connect-time `SetResolution` is followed by the first
        // update, so treating it the same only holds back a black screen.
        VncEvent::SetResolution(_) | VncEvent::DesktopUpdate(_) => {
            UpdateProgress::Rectangle { pixels: false }
        }
        VncEvent::FramebufferUpdateEnd => UpdateProgress::End,
        _ => UpdateProgress::Other,
    }
}

/// Apply one server event to the kept screen. Undecodable or unexpected
/// server data is an error, never a panic; events this view-only driver
/// does not act on (bell, clipboard text, pixel-format echo, cursor) are
/// ignored.
fn apply_event(screen: &mut ScreenImage, event: VncEvent) -> Result<(), VncError> {
    match event {
        VncEvent::SetResolution(resolution) => {
            // Story 9.5 review Q: only log when the size really changed —
            // a same-size re-announcement keeps the pixels and is not a
            // picture change.
            let new_w = u32::from(resolution.width);
            let new_h = u32::from(resolution.height);
            let changed = screen.width() != new_w || screen.height() != new_h;
            screen.set_size(new_w, new_h);
            if changed {
                info!(
                    "VNC screen is {}x{}",
                    screen.width(),
                    screen.height()
                );
            }
        }
        VncEvent::DesktopUpdate(update) => {
            // ExtendedDesktopSize: resize when the announced layout
            // differs. Same-size updates preserve pixels (vnc-rs contract).
            if let Some(layout) = update.layout {
                let new_w = u32::from(layout.width);
                let new_h = u32::from(layout.height);
                let changed =
                    screen.width() != new_w || screen.height() != new_h;
                screen.set_size(new_w, new_h);
                if changed {
                    info!(
                        "VNC screen is now {}x{}",
                        screen.width(),
                        screen.height()
                    );
                }
            }
        }
        VncEvent::RawImage(rect, pixels) => {
            screen.apply_raw(rect, &pixels);
        }
        VncEvent::Copy(dst, src) => {
            screen.apply_copy(dst, src);
        }
        VncEvent::Error(message) => {
            // The decode thread reports undecodable server data here and
            // then closes the channel — the connection is effectively over.
            return Err(VncError::Protocol(message));
        }
        // Bell / clipboard text / pixel-format echo / cursor: this driver
        // is view-only and never asks for the cursor pseudo-encoding, so
        // these carry nothing to do.
        VncEvent::Bell
        | VncEvent::Text(_)
        | VncEvent::SetPixelFormat(_)
        | VncEvent::SetCursor(_, _)
        | VncEvent::JpegImage(_, _)
        | VncEvent::FramebufferUpdateEnd => {}
        // The event enum is non_exhaustive; future variants are ignored.
        _ => {}
    }
    Ok(())
}

/// Map an error from the streaming phase. vnc-rs reports decode failures
/// as `VncEvent::Error` (handled in [`apply_event`]); what reaches here is
/// an IO or client-state error — the connection is gone or broken.
fn map_stream_error(err: VncLibraryError) -> VncError {
    match err {
        VncLibraryError::ClientNotRunning => VncError::Protocol(
            "the VNC connection closed".to_string(),
        ),
        // Story 9.5 review Q: use the library's `Display`, not `Debug`.
        other => VncError::Protocol(other.to_string()),
    }
}

/// Send the latest message, swapping out the unread one when the channel
/// is full — the `LatestFrameSender` rule from story 9.1 (idea copied, not
/// the cli_interface code): the provider always ends up with the newest
/// frame, and a terminal `Failed` message is never swapped away.
fn send_latest(
    tx: &Sender<DriverMessage>,
    rx: &Receiver<DriverMessage>,
    message: DriverMessage,
) {
    let mut current = message;
    loop {
        match tx.try_send(current) {
            Ok(()) => return,
            Err(TrySendError::Full(returned)) => {
                current = returned;
                match rx.try_recv() {
                    Ok(old) => {
                        if let DriverMessage::Frame { .. } = &old {
                            debug!("VNC driver swapped out an unread frame");
                        }
                    }
                    // The window drained the channel between Full and take
                    // — the slot is free; retry the send.
                    Err(crossbeam::channel::TryRecvError::Empty) => continue,
                    // We hold an rx clone, so this cannot happen while the
                    // loop runs; be defensive anyway.
                    Err(crossbeam::channel::TryRecvError::Disconnected) => return,
                }
            }
            Err(TrySendError::Disconnected(_)) => {
                // The provider is gone; nothing left to send to.
                return;
            }
        }
    }
}