//! The driver thread: one VNC connection, its own current-thread tokio
//! runtime, its own kept screen image (story 9.2, ticket 5).
//!
//! INV-1: all network and decoding work happens here, never on the caller's
//! thread. The provider side only ever touches a `bounded(1)` crossbeam
//! channel and an atomic stop flag.
//!
//! Frame batching (vnc-rs emits one event per rectangle and has no
//! end-of-update marker): block for the first event of a batch, then drain
//! with `poll_event` while it keeps returning `Some`; when it returns
//! `None` the batch is done — if the screen is dirty, hand out exactly one
//! frame (at most 60 per second), then ask the server for the next
//! incremental update with `X11Event::Refresh` (at most 30 per second,
//! E09-REQ-06). While the screen is still nothing is sent.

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
/// Refresh requests are paced to at most 30 per second (E09-REQ-06);
/// 34 ms gives 29.4/s, safely under the cap.
const REFRESH_INTERVAL: Duration = Duration::from_millis(34);
/// Frames are sent at most 60 per second (plan Design Notes); 17 ms gives
/// 58.8/s. A frame withheld by this cap stays dirty and goes out with the
/// next batch — nothing is lost, only paced.
const FRAME_INTERVAL: Duration = Duration::from_millis(17);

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
    // Clones for the failure path: the session block below moves the
    // originals into `stream_session`, and a session that failed before
    // (or inside) it must still report through the channel.
    let tx_for_fail = tx.clone();
    let rx_for_fail = rx.clone();
    let session = async {
        let stream = connect(&host, port).await?;
        let client = login(target, stream).await?;
        stream_session(client, tx, rx, stop).await
    };
    match session.await {
        Ok(()) => {
            debug!("VNC driver for {host}:{port} ended cleanly");
        }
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
        // Raw first (RFC 6143 requires it first in the list), then the
        // encodings the plan allows. No CursorPseudo: the server draws the
        // pointer into the picture (E09-REQ-22).
        .add_encoding(VncEncoding::Raw)
        .add_encoding(VncEncoding::Zrle)
        .add_encoding(VncEncoding::CopyRect)
        .add_encoding(VncEncoding::DesktopSizePseudo)
        .add_encoding(VncEncoding::ExtendedDesktopSizePseudo);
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
}

/// The event loop: batch events, keep the screen, hand out frames, pace the
/// refresh requests. Ends when the connection ends, the provider is dropped
/// (`stop`), or a server error arrives; failures go out as
/// [`DriverMessage::Failed`].
async fn stream_session(
    client: vnc::VncClient,
    tx: Sender<DriverMessage>,
    rx: Receiver<DriverMessage>,
    stop: Arc<AtomicBool>,
) -> Result<(), VncError> {
    let mut screen = ScreenImage::new();
    let mut last_refresh = Instant::now()
        .checked_sub(REFRESH_INTERVAL)
        .unwrap_or_else(Instant::now);
    let mut last_frame = Instant::now()
        .checked_sub(FRAME_INTERVAL)
        .unwrap_or_else(Instant::now);

    // The first event of a batch blocks (with a deadline so the stop flag
    // stays live); the rest of the batch is drained non-blocking.
    let first = tokio::time::timeout(EVENT_WAIT, client.recv_event()).await;
    match first {
        Ok(Ok(event)) => {
            apply_event(&mut screen, event)?;
            drain_batch(&client, &mut screen, &stop).await?;
        }
        // Connection closed before any event: clean end, or the failure
        // was already reported through the channel.
        Ok(Err(VncLibraryError::ClientNotRunning)) => return Ok(()),
        Ok(Err(e)) => return Err(map_stream_error(e)),
        // No event within the wait window: still screen — or the provider
        // was dropped while waiting. Fall through to the pacing check.
        Err(_) => {}
    }

    loop {
        if stop.load(Ordering::Relaxed) {
            debug!("VNC driver stopping: provider dropped");
            return Ok(());
        }
        // Hand out one frame per batch, only when something changed, at
        // most 60/s. A frame withheld by the cap stays dirty.
        if screen.is_dirty() && last_frame.elapsed() >= FRAME_INTERVAL {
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
        // Ask for the next incremental update, at most 30/s (E09-REQ-06).
        // Paced, never skipped: a skipped request would stall the pull —
        // the server only sends what was asked for.
        if last_refresh.elapsed() >= REFRESH_INTERVAL {
            match client.input(X11Event::Refresh).await {
                Ok(()) => last_refresh = Instant::now(),
                // The connection is already gone — the same clean end as
                // the closed channel below.
                Err(VncLibraryError::ClientNotRunning) => return Ok(()),
                Err(e) => return Err(map_stream_error(e)),
            }
        }
        // Wait for the first event of the next batch.
        match tokio::time::timeout(EVENT_WAIT, client.recv_event()).await {
            Ok(Ok(event)) => {
                apply_event(&mut screen, event)?;
                drain_batch(&client, &mut screen, &stop).await?;
            }
            Ok(Err(VncLibraryError::ClientNotRunning)) => return Ok(()),
            Ok(Err(e)) => return Err(map_stream_error(e)),
            Err(_) => {}
        }
    }
}

/// Drain the rest of a batch: `poll_event` returns `Some` while events are
/// pending and `None` at the end of a batch. vnc-rs has no end-of-update
/// marker, so `None` is the marker.
async fn drain_batch(
    client: &vnc::VncClient,
    screen: &mut ScreenImage,
    stop: &AtomicBool,
) -> Result<(), VncError> {
    loop {
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        match client.poll_event().await {
            Ok(Some(event)) => apply_event(screen, event)?,
            // End of the batch.
            Ok(None) => return Ok(()),
            // The connection closed mid-batch: clean end (a decode error
            // would have arrived as a `VncEvent::Error` first).
            Err(VncLibraryError::ClientNotRunning) => return Ok(()),
            Err(e) => return Err(map_stream_error(e)),
        }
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
        | VncEvent::JpegImage(_, _) => {}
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