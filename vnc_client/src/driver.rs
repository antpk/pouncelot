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
use tokio::sync::mpsc;
use vnc::{
    ClientKeyEvent, ClientMouseEvent, PixelFormat, VncConnector, VncEncoding,
    VncError as VncLibraryError, VncEvent, X11Event,
};
use zeroize::Zeroizing;

use crate::input::{ConnectionGuard, VncInput, VncInputSlot};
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
/// The modifier keysyms released at the start of every input connection
/// (story 9.3 task 3, E09-REQ-12). A previous session may have left any of
/// them down — a stuck modifier makes every later key come out shifted —
/// and RFB has no way to ask the server what is held, so the driver releases
/// the whole set on every connection. `Meta_L`/`Meta_R` are included even
/// though Linux never emits them (the keysym table maps the legacy `Meta`
/// onto `Super_L`); releasing a key that was never down is a no-op.
const START_RELEASE_MODIFIERS: [u32; 13] = [
    0xffe1, // Shift_L
    0xffe2, // Shift_R
    0xffe3, // Control_L
    0xffe4, // Control_R
    0xffe5, // Caps_Lock
    0xffe7, // Meta_L
    0xffe8, // Meta_R
    0xffe9, // Alt_L
    0xffea, // Alt_R
    0xffeb, // Super_L
    0xffec, // Super_R
    0xfe03, // ISO_Level3_Shift (AltGr)
    0xff7e, // Mode_switch
];
/// The whole stop-path release sequence — release the held set and mask 0,
/// then end — must finish within this long (story 9.3 task 3, plan task 3:
/// "bounded to 250 ms"). A server that stops reading mid-release must not
/// hold the driver thread past the bound; the remaining releases are dropped
/// and the slot is ended regardless.
const STOP_RELEASE_TIMEOUT: Duration = Duration::from_millis(250);

/// Grace period after the stop-path releases are queued (story 9.3 task 6
/// finding): `client.input` returns once vnc-rs has the message queued,
/// not once its network task has written it to the socket. The driver's
/// runtime drops as soon as the session returns, cancelling that task —
/// without this grace the queued releases die with it and the server never
/// sees them. The writes are small buffer copies into a healthy socket,
/// so one poll cycle suffices; this bound is generous and keeps the whole
/// stop path well inside INV-1's one second.
const STOP_FLUSH_GRACE: Duration = Duration::from_millis(50);

/// Create the driver↔provider channel: capacity 1, the latest frame wins.
pub(crate) fn frame_channel() -> (Sender<DriverMessage>, Receiver<DriverMessage>) {
    bounded(1)
}

/// Spawn the driver thread for `target`. The thread builds a current-thread
/// tokio runtime, runs the session on it, and drops the runtime when the
/// session ends — dropping it closes the TCP socket and cancels the
/// vnc-rs tasks with it.
///
/// Returns the thread's [`JoinHandle`](std::thread::JoinHandle) together
/// with a one-shot channel the driver signals on just before it ends, so
/// [`VncProvider`](crate::VncProvider) can bound its wait on drop (story
/// 9.3 review C12) instead of joining the thread blind. `None` when the
/// thread could not be spawned at all — the failure is already recorded in
/// `error_slot` and pushed through `tx`/`rx` like any other.
pub(crate) fn spawn(
    target: VncTarget,
    tx: Sender<DriverMessage>,
    rx: Receiver<DriverMessage>,
    stop: Arc<AtomicBool>,
    error_slot: Arc<Mutex<Option<VncError>>>,
) -> Option<(std::thread::JoinHandle<()>, Receiver<()>)> {
    // Clone for the thread; the original stays here so a failed spawn can
    // still record the error through the provider (story 9.5 review G).
    let thread_error_slot = Arc::clone(&error_slot);
    // Story 9.3 review C12: the driver signals on this channel as its last
    // act, so the provider knows the session runtime (and with it the TCP
    // socket) is already gone before it gives up waiting.
    let (done_tx, done_rx) = bounded::<()>(1);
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
                            let _ = done_tx.send(());
                            return;
                        }
                    };
                runtime.block_on(run_session(
                    target, tx, rx, stop, thread_error_slot,
                ));
                // Drop the runtime now rather than at the end of the
                // closure: that is what closes the TCP socket and cancels
                // the vnc-rs tasks. Only then is the provider told the
                // thread is done, so its bounded join (story 9.3 review
                // C12) never outlives the socket.
                drop(runtime);
                let _ = done_tx.send(());
            }
        });
    match spawned {
        Ok(handle) => Some((handle, done_rx)),
        Err(e) => {
            // Thread spawn only fails under resource exhaustion, but a failed
            // spawn must still surface through the provider, never panic.
            let error = VncError::Protocol(format!(
                "could not start the VNC driver thread: {e}"
            ));
            record_error(&error_slot, &error);
            send_latest(&tx, &rx, DriverMessage::Failed(error));
            None
        }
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
    // The input slot and generation (story 9.3 task 3) are read before
    // `login` moves the target. The `Arc` is shared with the window side, so
    // the clone is a refcount bump, not a copy of any state.
    let input = target.input.clone();
    // An Apple login means a Mac, which names its modifiers differently.
    let apple = matches!(target.login, VncLogin::Apple { .. });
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

    // Story 9.3 task 3: the start-of-connection releases and going online.
    // `None` keeps the source view-only. `Some((slot, gen))` releases
    // everything the previous connection may have left down — the modifier
    // set plus the slot's held keys — then a mask-0 pointer event, and only
    // then brings `gen` online. The releases go out before the input channel
    // exists, so they are necessarily the first messages on the new
    // connection (the matrix's "Drop with Ctrl held" row). A release that
    // fails ends the session without going online (plan task 3): a server
    // with a stuck key is not a source the window should type into.
    let (slot, gen, input_rx, _guard) = match input {
        Some((slot, gen)) => {
            // Story 9.3 review C4: a stop mid-way through the start
            // releases leaves the held record intact — run the stop-path
            // releases for whatever is still held and do NOT go online.
            match send_start_releases(&client, &slot, gen, &stop).await {
                Ok(InputSend::Sent) => {}
                Ok(InputSend::Stopped) => {
                    debug!(
                        "VNC driver for {host}:{port} stopping mid start-of-connection releases: provider dropped"
                    );
                    release_on_stop(&client, Some(&slot), gen).await;
                    return;
                }
                Err(e) => {
                    warn!("VNC driver for {host}:{port} failed to release stuck input: {e}");
                    record_error(&error_slot, &e);
                    send_latest(&tx_for_fail, &rx_for_fail, DriverMessage::Failed(e));
                    return;
                }
            }
            match slot.go_online(gen) {
                Some(rx) => {
                    // The guard ends the slot for this generation when the
                    // session ends, however it ends (plan P2). It is held
                    // until after `stream_session` so the stop-path releases
                    // run first.
                    let guard = ConnectionGuard::new(Arc::clone(&slot), gen);
                    (Some(slot), gen, Some(rx), Some(guard))
                }
                None => {
                    // Stale generation: a newer `begin_connection` ran, so a
                    // newer connection owns this source. Stay view-only —
                    // every slot call this driver makes is a no-op, and no
                    // press from the old window ever reaches the new
                    // connection (INV-2).
                    debug!(
                        "VNC driver for {host}:{port}: input generation {gen} is stale; staying view-only"
                    );
                    (None, gen, None, None)
                }
            }
        }
        None => (None, 0, None, None),
    };

    match stream_session(client, tx, rx, stop, max_fps, slot, gen, input_rx, apple).await {
        Ok(()) => {
            debug!("VNC driver for {host}:{port} ended cleanly");
        }
        Err(e) => {
            warn!("VNC driver for {host}:{port} failed: {e}");
            record_error(&error_slot, &e);
            send_latest(&tx_for_fail, &rx_for_fail, DriverMessage::Failed(e));
        }
    }
    // `_guard` drops here — after `stream_session`, so the stop-path releases
    // have gone out: the slot is ended for this generation and the source is
    // closed to the window side (plan P2).
    // Every channel handle drops here too: the provider's receiver then
    // reports disconnect once the queue is empty, even if a `Failed` message
    // could not be delivered.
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
            // Plan R1: a Mac greets with `RFB 003.889`. Without ARD
            // credentials vnc-rs falls back to the 3.3 handshake, where
            // the Apple login cannot be offered, so a real Mac would end
            // this in `ConnectError`, an IO error, a timeout or the
            // unimplemented-security-type string — an endless retry or
            // "Login refused" today. Peek the greeting first (nothing
            // consumed): on an Apple greeting this login has nothing it
            // can complete, so ask for a password at once, without a
            // handshake. A failed peek carries on into the normal
            // handshake.
            if is_apple_server(&stream).await.unwrap_or(false) {
                return Err(VncError::PasswordRequired {
                    host,
                    reason: NO_PASSWORD_REASON.to_string(),
                });
            }
            // No credentials. The auth future is still required to pin the
            // connector's type parameter (vnc-rs gives `F` no default); it
            // is only ever awaited when the server demands VNC auth despite
            // our having no password, and then it refuses rather than send
            // an empty password.
            let result = handshake_and_login(stream, None, async {
                Err(VncLibraryError::NoPassword)
            })
            .await;
            match result {
                Ok(client) => Ok(client),
                // Plan E1/E2: the host wants a password this source does
                // not have — VNC auth was demanded, or the host offers only
                // an Apple login the client cannot negotiate without ARD
                // credentials. Either way the fix is the same: save a
                // password. Ask for one (PasswordNeeded) instead of
                // reporting a login refusal (E3, wrong password) or looping
                // on an "invalid protocol response" retry. The extra
                // `General` string is mapped HERE only — the global mapping
                // in `map_connect_error` and its test stay for the other
                // login types.
                Err(VncLibraryError::NoPassword) => Err(VncError::PasswordRequired {
                    host,
                    reason: NO_PASSWORD_REASON.to_string(),
                }),
                Err(VncLibraryError::General(reason))
                    if reason == SECURITY_TYPE_UNIMPLEMENTED =>
                {
                    Err(VncError::PasswordRequired { host, reason })
                }
                Err(e) => Err(map_connect_error(e, &host)),
            }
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
            // Plan R1: an Apple greeting does not skip the handshake — a
            // Mac can carry a classic VNC password too (type 2 as a u32
            // in the 3.3 fallback). But the failures that mean "this Mac
            // wants the Apple Screen Sharing login" park with a clear
            // reason instead of retrying forever; on any other host only
            // the unimplemented-security-type string parks. IO errors keep
            // retrying: a restarting Mac must not park the feed. A failed
            // peek carries on as a non-Apple host.
            let apple = is_apple_server(&stream).await.unwrap_or(false);
            let result =
                handshake_and_login(stream, None, async move { Ok((*secret).clone()) }).await;
            match result {
                Ok(client) => Ok(client),
                Err(e) if apple && means_ard_login_needed(&e) => Err(VncError::ArdLoginFailed {
                    host,
                    reason: MAC_NEEDS_APPLE_LOGIN_REASON.to_string(),
                }),
                Err(VncLibraryError::General(reason))
                    if reason == SECURITY_TYPE_UNIMPLEMENTED =>
                {
                    Err(VncError::ArdLoginFailed {
                        host,
                        reason: NO_VNC_PASSWORD_LOGIN_REASON.to_string(),
                    })
                }
                Err(e) => Err(map_connect_error(e, &host)),
            }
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
                Some((user, (*secret).clone())),
                async move { Ok((*secret).clone()) },
            )
            .await
            .map_err(|e| map_connect_error(e, &host))
        }
    }
}

/// Build the connector with the negotiated settings, run the handshake and
/// login, and return the client. `ard` carries Apple Remote Desktop
/// credentials when the target is a macOS server; `auth` is the password
/// future for VNC-auth servers (see [`login`] for what each login type
/// passes). The library error is returned raw: each login type maps it
/// itself (the no-password arm remaps before [`map_connect_error`]).
async fn handshake_and_login<F>(
    stream: TcpStream,
    ard: Option<(String, String)>,
    auth: F,
) -> Result<vnc::VncClient, VncLibraryError>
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
    result
}

/// The reason given when the server demands a password and the source has
/// none configured: shared by the global [`map_connect_error`] mapping and
/// the no-password arm of [`login`] (plan E1/E2).
const NO_PASSWORD_REASON: &str = "the server requires a password, but none is configured";

/// vnc-rs' `General` reason when the host offers no security type this
/// client can use without ARD credentials — e.g. an Apple-login-only
/// host. In the no-password arm of [`login`] it means "the host wants a
/// password", never a protocol error (plan E2).
const SECURITY_TYPE_UNIMPLEMENTED: &str =
    "Security type apart from Vnc Auth has not been implemented";

/// Apple's non-standard RFB version string (plan R1). A server that
/// greets with it — a Mac's Screen Sharing — offers the ARD login, which
/// this client cannot complete without ARD credentials: vnc-rs falls
/// back to the 3.3 handshake, where the Apple login cannot even be
/// offered.
const APPLE_RFB_VERSION: &[u8; 12] = b"RFB 003.889\n";

/// How long [`is_apple_server`] waits between peeks while fewer than 12
/// greeting bytes have arrived (plan R1). The wait yields to the runtime,
/// so the handshake deadline and the stop watcher keep firing while the
/// greeting dribbles in.
const GREETING_PEEK_INTERVAL: Duration = Duration::from_millis(10);

/// Why a password source parks on an Apple-only host (plan R1): the Mac
/// wants the Apple Screen Sharing login, so the fix is to change the
/// source's login kind, not to retry or to type a VNC password.
const MAC_NEEDS_APPLE_LOGIN_REASON: &str = "this Mac needs the Apple Screen Sharing login";

/// Why a password source parks on a non-Apple host that offers no VNC
/// password login (plan R1): only the Apple login (or another method
/// this client has) is on offer, so there is no VNC password to type.
const NO_VNC_PASSWORD_LOGIN_REASON: &str = "the host does not offer a VNC password login";

/// Peek the server's 12-byte RFB greeting without consuming it and say
/// whether it is Apple's `RFB 003.889` (plan R1).
///
/// `peek` returns as soon as any byte is there, so a greeting that arrives
/// in parts needs the loop; it waits [`GREETING_PEEK_INTERVAL`] between
/// attempts. Every wait yields, so this runs inside the handshake timeout
/// and the stop watcher of [`run_session`] — a silent server ends the
/// session there, not here. 0 bytes means the peer closed: false, and the
/// normal handshake reports the close. Nothing is consumed — the handshake
/// reads the greeting itself.
async fn is_apple_server(stream: &TcpStream) -> std::io::Result<bool> {
    let mut buf = [0u8; 12];
    loop {
        match stream.peek(&mut buf).await? {
            // The peer closed without sending a greeting.
            0 => return Ok(false),
            n if n >= buf.len() => return Ok(&buf == APPLE_RFB_VERSION),
            _ => tokio::time::sleep(GREETING_PEEK_INTERVAL).await,
        }
    }
}

/// The library errors that mean "this host wants the Apple Screen Sharing
/// login" for a password source that met an Apple greeting (plan R1):
///
/// - `ConnectError` — in the 3.3 fallback the security word said a type
///   this client refuses (an ARD-only Mac says 30, which 3.3 rejects);
/// - `ArdNotOffered` — ARD was not on offer and no legacy method could
///   complete;
/// - the unimplemented-security-type string — the host offers only types
///   this client will not use without ARD credentials.
///
/// IO errors are deliberately absent: a restarting Mac must not park the
/// feed, it must retry.
fn means_ard_login_needed(err: &VncLibraryError) -> bool {
    match err {
        VncLibraryError::ConnectError | VncLibraryError::ArdNotOffered => true,
        VncLibraryError::General(reason) => reason == SECURITY_TYPE_UNIMPLEMENTED,
        _ => false,
    }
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
            reason: NO_PASSWORD_REASON.to_string(),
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

    /// Alt becomes Meta (Option on a Mac) for press and release alike; every
    /// other key, Super (Command) included, is untouched.
    #[test]
    fn alt_becomes_option_for_a_mac() {
        for (from, to) in [(0xffe9, 0xffe7), (0xffea, 0xffe8), (0xffeb, 0xffeb), (0x61, 0x61)] {
            for down in [true, false] {
                let mut message = VncInput::Key { keysym: from, down };
                alt_to_option(&mut message);
                assert_eq!(message, VncInput::Key { keysym: to, down });
            }
        }
    }

    /// Row V5: for an Apple login the AltGr messages (0xfe03, press and
    /// release) are dropped — the server gets the finished character — and
    /// the character itself passes through untouched. An empty batch is
    /// harmless.
    #[test]
    fn altgr_is_dropped_for_a_mac() {
        let mut batch = vec![
            VncInput::Key { keysym: 0xfe03, down: true },
            VncInput::Key { keysym: 0x0100_20ac, down: true },
            VncInput::Key { keysym: 0x0100_20ac, down: false },
            VncInput::Key { keysym: 0xfe03, down: false },
        ];
        keys_for_a_mac(&mut batch);
        assert_eq!(
            batch,
            vec![
                VncInput::Key { keysym: 0x0100_20ac, down: true },
                VncInput::Key { keysym: 0x0100_20ac, down: false },
            ]
        );
        let mut empty: Vec<VncInput> = Vec::new();
        keys_for_a_mac(&mut empty);
        assert!(empty.is_empty());
    }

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

    /// Story 9.3 review C16: the scale multiply saturates instead of
    /// overflowing. A window position times a remote width large enough to
    /// push the product past `u32::MAX` overflowed the old plain multiply —
    /// a panic in debug builds, a wrap in release that would land the pointer
    /// at a random spot. `saturating_mul` clamps the product so the call always
    /// returns; the result is then clamped to the remote extent and cast to
    /// `u16` exactly as before. (Normal-range scaling is covered by the
    /// fake-server pointer tests; this pins only the overflow edge.)
    #[test]
    fn scale_pointer_saturates_instead_of_overflowing() {
        // 65535 * 100_000 = 6_553_500_000 > u32::MAX: the overflow case the
        // old plain multiply could not handle (a panic in debug builds, a wrap
        // in release). `saturating_mul` clamps the product, so this call
        // returns; the coordinate is then clamped to the remote extent and cast
        // to `u16` exactly as before. Reaching the line below at all is the
        // assertion — the old code overflowed here.
        let (_rx, _ry) = scale_pointer(65535, 65535, 1_000, 1_000, 100_000, 100_000);
    }
}

/// The event loop: batch events, keep the screen, hand out frames, and keep
/// exactly one update request outstanding — the next one follows the end of
/// the previous update, paced at `max_fps` per second (story 9.2 review R,
/// paced per R2). Ends when the connection ends, the provider is dropped
/// (`stop`), or a server error arrives; failures go out as
/// [`DriverMessage::Failed`].
// Eight arguments is the honest shape: the VNC connection, the frame channel
// (tx/rx), the stop flag, the frame pacing and the input session (slot,
// generation, receiver). Precedent: overlay.rs.
#[allow(clippy::too_many_arguments)]
async fn stream_session(
    client: vnc::VncClient,
    tx: Sender<DriverMessage>,
    rx: Receiver<DriverMessage>,
    stop: Arc<AtomicBool>,
    max_fps: u32,
    slot: Option<Arc<VncInputSlot>>,
    gen: u64,
    mut input_rx: Option<mpsc::Receiver<VncInput>>,
    apple: bool,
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
    // Story 9.3 task 3: the most recent pointer position the window sent in
    // remote-screen coordinates, so a button event can carry the position it
    // belongs to (matrix row "Buttons") and the slot's record stays fresh.
    // Story 9.3 review C6: seed it from the slot's record — the position the
    // window last sent, which survives reconnects — so a Buttons/Wheel or a
    // ReleaseAll right after connect does not fall back to (0,0), the macOS
    // hot corner plan P10 avoids.
    let mut last_pointer: Option<(u16, u16)> = slot
        .as_ref()
        .and_then(|s| s.last_pointer(gen));

    loop {
        if stop.load(Ordering::Relaxed) {
            debug!("VNC driver stopping: provider dropped");
            // Story 9.3 task 3: release everything this connection may have
            // left down before ending (the "Switch away" row), bounded.
            release_on_stop(&client, slot.as_deref(), gen).await;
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
                    // Story 9.3 review C9: a session that ends in error must
                    // still release whatever it may have left held,
                    // best-effort and bounded (the same 250 ms the stop path
                    // uses).
                    release_on_stop(&client, slot.as_deref(), gen).await;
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
                    // Story 9.3 review C9: release before ending.
                    release_on_stop(&client, slot.as_deref(), gen).await;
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
        // Story 9.3 task 3 (plan P12): input is sent only from this task —
        // the one that also receives events — because vnc-rs' `recv_event`
        // holds the client mutex across its await. The receiver arm wakes the
        // loop when the window has something to send; with no channel the arm
        // never fires and the session stays view-only.
        let received = tokio::select! {
            event = client.recv_event() => SelectOutcome::Event(event),
            input = async {
                match input_rx.as_mut() {
                    Some(rx) => rx.recv().await,
                    // No channel: never fire, keep the session view-only.
                    None => std::future::pending().await,
                }
            } => SelectOutcome::Input(input),
            _ = stop_watcher(&stop) => {
                debug!("VNC driver stopping while waiting for an event: provider dropped");
                release_on_stop(&client, slot.as_deref(), gen).await;
                return Ok(());
            }
            _ = tokio::time::sleep(wait) => {
                // No event within the wait window: still screen. Loop.
                continue;
            }
        };
        match received {
            SelectOutcome::Input(input) => {
                match input {
                    Some(first) => {
                        // A burst of window messages may already be queued
                        // (fast pointer moves, a paste of keys). Drain what is
                        // buffered now so adjacent pointer moves coalesce to
                        // the newest (plan task 3: "coalesce adjacent Pointer
                        // messages only"); keys, buttons and wheel are each
                        // sent in order. Anything still queued is picked up on
                        // a later wake-up.
                        let mut batch = vec![first];
                        while let Some(rx) = input_rx.as_mut() {
                            match rx.try_recv() {
                                Ok(next) => batch.push(next),
                                Err(_) => break,
                            }
                        }
                        // The batch left the channel: keep the slot's queue
                        // count honest so the sink's half-full move refusal
                        // (plan P8) tracks what is actually queued.
                        if let Some(slot) = slot.as_deref() {
                            slot.note_received(gen, batch.len());
                        }
                        if apple {
                            keys_for_a_mac(&mut batch);
                        }
                        if let Err(e) = send_input_batch(
                            &client,
                            slot.as_deref(),
                            gen,
                            &screen,
                            &mut last_pointer,
                            &stop,
                            batch,
                        )
                        .await
                        {
                            // Story 9.3 review C9: release before ending.
                            release_on_stop(&client, slot.as_deref(), gen).await;
                            return Err(e);
                        }
                    }
                    // The channel closed (the slot was ended or superseded):
                    // stop polling it and carry on view-only. A `None` here is
                    // not a failure — the window simply went away.
                    None => {
                        input_rx = None;
                    }
                }
                continue;
            }
            SelectOutcome::Event(received) => match received {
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
                    if let Err(e) = apply_event(&mut screen, event) {
                        // Story 9.3 review C9: release before ending.
                        release_on_stop(&client, slot.as_deref(), gen).await;
                        return Err(e);
                    }
                }
                // Connection closed: flush the last complete picture (story
                // 9.5 review E) and end cleanly.
                Err(VncLibraryError::ClientNotRunning) => {
                    flush_last_frame(&mut screen, mid_update || !pixels_seen, &tx, &rx);
                    return Ok(());
                }
                Err(e) => {
                    flush_last_frame(&mut screen, mid_update || !pixels_seen, &tx, &rx);
                    // Story 9.3 review C9: release before ending.
                    release_on_stop(&client, slot.as_deref(), gen).await;
                    return Err(map_stream_error(e));
                }
            },
        }
    }
}

/// What woke the event loop: a server event, or a message from the window
/// side's input channel (story 9.3 task 3). Keeping both in one `select!`
/// means input is only ever sent from the task that also receives events
/// (plan P12), and a wake-up is never misread as the other kind.
enum SelectOutcome {
    /// One server event from `client.recv_event()`.
    Event(Result<VncEvent, VncLibraryError>),
    /// One message from the window's input channel, or `None` when that
    /// channel has closed (the slot was ended or superseded).
    Input(Option<VncInput>),
}

/// How long one input send may wait for the server to read it before the
/// driver gives up (story 9.3 task 3). vnc-rs reserves a permit before
/// sending, so a server that stops reading would otherwise block the driver
/// thread forever; this mirrors [`REFRESH_TIMEOUT`]'s guard for the input
/// path.
const INPUT_SEND_TIMEOUT: Duration = Duration::from_secs(1);

/// The outcome of one input send ([`send_input_event`]): the event was
/// queued on the client ([`InputSend::Sent`]), or the provider was dropped
/// mid-send and the event's fate is unknown ([`InputSend::Stopped`]).
/// Story 9.3 review C4: callers must not treat the two alike — held
/// records are only updated for a send that actually went out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InputSend {
    /// The event was queued on the client.
    Sent,
    /// The stop watcher won the race: the session is ending, and the event
    /// may or may not have reached the server.
    Stopped,
}

/// Send one input event, bounded by [`INPUT_SEND_TIMEOUT`] and watched for
/// the provider being dropped. A stop while the send is in flight is not a
/// failure — the session is ending anyway — so it resolves
/// [`InputSend::Stopped`] instead of `Ok(())` (story 9.3 review C4: the
/// caller must know the event did not necessarily go out).
async fn send_input_event(
    client: &vnc::VncClient,
    event: X11Event,
    stop: &AtomicBool,
) -> Result<InputSend, VncError> {
    let outcome = tokio::select! {
        result = client.input(event) => result.map_err(map_stream_error),
        _ = stop_watcher(stop) => return Ok(InputSend::Stopped),
        _ = tokio::time::sleep(INPUT_SEND_TIMEOUT) => {
            return Err(VncError::Protocol(
                "the server stopped reading input".to_string(),
            ))
        }
    };
    outcome?;
    Ok(InputSend::Sent)
}

/// Send one input event on the stop path: unlike [`send_input_event`],
/// this does NOT watch the stop flag. The stop path runs precisely
/// because the provider is gone, so a stop watcher there would defeat
/// every release it tries to send (story 9.3 task 6 finding: the
/// E09-REQ-12 tests saw releases race away). Bounded per send by
/// [`INPUT_SEND_TIMEOUT`]; the caller's [`STOP_RELEASE_TIMEOUT`] bounds
/// the whole sequence.
async fn send_stop_input(client: &vnc::VncClient, event: X11Event) -> Result<(), VncError> {
    tokio::time::timeout(INPUT_SEND_TIMEOUT, client.input(event))
        .await
        .map_err(|_| {
            VncError::Protocol("the server stopped reading input".to_string())
        })?
        .map_err(map_stream_error)
}

/// Send one key press (`down`) or release (`!down`) as an X11 keysym.
async fn send_key(
    client: &vnc::VncClient,
    keysym: u32,
    down: bool,
    stop: &AtomicBool,
) -> Result<InputSend, VncError> {
    send_input_event(
        client,
        X11Event::KeyEvent(ClientKeyEvent { keycode: keysym, down }),
        stop,
    )
    .await
}

/// Send one pointer event: a move to (`x`, `y`) with button state `mask`
/// (RFB bit order: left 1, middle 2, right 4).
async fn send_pointer(
    client: &vnc::VncClient,
    x: u16,
    y: u16,
    mask: u8,
    stop: &AtomicBool,
) -> Result<InputSend, VncError> {
    send_input_event(
        client,
        X11Event::PointerEvent(ClientMouseEvent {
            position_x: x,
            position_y: y,
            // vnc-rs' field really is spelled `bottons`.
            bottons: mask,
        }),
        stop,
    )
    .await
}

/// The start-of-connection releases (story 9.3 task 3, E09-REQ-12): every
/// modifier keysym, every keysym the slot records as possibly held, and a
/// mask-0 pointer event at the last recorded position. These go out before
/// the input channel exists, so they are necessarily the first messages on
/// the new connection (the matrix's "Drop with Ctrl held" row). A send that
/// fails is an error — the caller then ends the session without going
/// online, because a server with a stuck key is not a source the window
/// should type into.
///
/// The mask-0 pointer event is skipped when no position was ever recorded:
/// the remote screen size is not known yet at this point (it arrives with
/// the first `SetResolution`), and placing the pointer at an unknown
/// position risks the (0,0) hot corner plan P10 warns about. With no
/// recorded position there is also no recorded drag, so no button is left
/// down to lift.
///
/// Resolves [`InputSend::Stopped`] when the provider is dropped mid-way
/// (story 9.3 review C4): the held record is left intact, the caller runs
/// the stop-path releases for whatever is still held, and the generation
/// never goes online.
async fn send_start_releases(
    client: &vnc::VncClient,
    slot: &VncInputSlot,
    gen: u64,
    stop: &AtomicBool,
) -> Result<InputSend, VncError> {
    // A stale generation means a newer connection owns this source: send
    // nothing. `go_online` will keep this driver view-only.
    let held = match slot.held_state(gen) {
        Some(held) => held,
        None => return Ok(InputSend::Sent),
    };

    // Modifiers first — a stuck Shift or Ctrl wraps every key that follows.
    for &keysym in START_RELEASE_MODIFIERS.iter() {
        if send_key(client, keysym, false, stop).await? == InputSend::Stopped {
            return Ok(InputSend::Stopped);
        }
    }
    // Then whatever ordinary keys the slot says may still be down.
    for &keysym in held.0.iter() {
        if send_key(client, keysym, false, stop).await? == InputSend::Stopped {
            return Ok(InputSend::Stopped);
        }
    }
    // Then lift every button with a mask-0 pointer event, at the last
    // position the slot recorded (plan P10: never (0,0) by default).
    if let Some((x, y)) = slot.last_pointer(gen) {
        if send_pointer(client, x, y, 0, stop).await? == InputSend::Stopped {
            return Ok(InputSend::Stopped);
        }
    }

    // Everything the previous connection may have left down has now been
    // released: clear the record so the slot starts clean. Only after every
    // release actually went out — a stop mid-way leaves the record for the
    // stop path to release (story 9.3 review C4).
    slot.clear_held(gen);
    Ok(InputSend::Sent)
}

/// Scale a window-relative pointer position to the remote screen (matrix
/// row "Pointer"): `x * remote_w / ref_w`, clamped into the remote bounds so
/// a position at or past the window edge lands on the remote edge instead of
/// wrapping. Both reference and remote dimensions are non-zero here (the
/// caller refuses degenerate sizes).
fn scale_pointer(x: u16, y: u16, ref_w: u16, ref_h: u16, remote_w: u32, remote_h: u32) -> (u16, u16) {
    // Story 9.3 review C16: `saturating_mul` — a huge server size times a
    // large reference position must not overflow (the release profile runs
    // with overflow checks off, and a wrap would land the pointer at a
    // random position).
    let rx = u32::from(x).saturating_mul(remote_w) / u32::from(ref_w);
    let ry = u32::from(y).saturating_mul(remote_h) / u32::from(ref_h);
    let rx = rx.min(remote_w.saturating_sub(1)) as u16;
    let ry = ry.min(remote_h.saturating_sub(1)) as u16;
    (rx, ry)
}

/// Collapse a batch of window input messages: adjacent pointer moves reduce
/// to the newest (plan task 3: "coalesce adjacent Pointer messages ONLY"),
/// because a burst of moves only ever matters at its final position. Keys,
/// buttons, wheel bursts and release commands are each kept, in order —
/// every one of them carries state the server must see.
fn coalesce_input(batch: Vec<VncInput>) -> Vec<VncInput> {
    let mut out = Vec::with_capacity(batch.len());
    for (index, message) in batch.iter().enumerate() {
        if matches!(message, VncInput::Pointer { .. }) {
            // Keep this pointer only when the next message is not another
            // pointer: a following pointer supersedes it.
            let superseded = batch
                .get(index + 1)
                .is_some_and(|next| matches!(next, VncInput::Pointer { .. }));
            if !superseded {
                out.push(message.clone());
            }
        } else {
            out.push(message.clone());
        }
    }
    out
}

/// Name the Alt keys the way a Mac expects. Measured on macOS 15.8: its VNC
/// server takes both Super and Alt as Command, and only Meta as Option. Alt
/// sits where Option does, so it becomes Meta; Super stays Command. Done
/// before the key is recorded as held, so its release matches.
fn alt_to_option(message: &mut VncInput) {
    if let VncInput::Key { keysym, .. } = message {
        *keysym = match *keysym {
            0xffe9 => 0xffe7, // Alt_L -> Meta_L
            0xffea => 0xffe8, // Alt_R -> Meta_R
            other => other,
        };
    }
}

/// The keys a Mac expects (matrix row V5). With an Apple login the server
/// gets the finished character, so AltGr (`ISO_Level3_Shift`, 0xfe03) means
/// nothing to it: its press and release are dropped before the batch is sent.
/// Alt then becomes Meta (Option), as [`alt_to_option`] does. An empty batch is
/// harmless.
fn keys_for_a_mac(batch: &mut Vec<VncInput>) {
    batch.retain(|msg| !matches!(msg, VncInput::Key { keysym: 0xfe03, .. }));
    batch.iter_mut().for_each(alt_to_option);
}

/// Send one batch of window input messages (story 9.3 task 3). Adjacent
/// pointer moves are coalesced first; everything else is sent in order. The
/// slot's held record follows the I/O matrix: a key is marked held *before*
/// its press is sent and cleared only after its release goes out (plan P3);
/// the button mask and last pointer are recorded as they are sent. Every
/// send is bounded; a failure ends the session.
async fn send_input_batch(
    client: &vnc::VncClient,
    slot: Option<&VncInputSlot>,
    gen: u64,
    screen: &ScreenImage,
    last_pointer: &mut Option<(u16, u16)>,
    stop: &AtomicBool,
    batch: Vec<VncInput>,
) -> Result<(), VncError> {
    // The button mask currently down, kept in step with the slot so a pointer
    // move during a drag carries it instead of silently lifting the button.
    let mut mask = slot.and_then(|s| s.held_state(gen)).map_or(0, |(_, m)| m);
    // Story 9.3 review C6: the position a button or wheel event carries when
    // no pointer position was ever recorded — the screen centre, never
    // (0,0) (the macOS hot corner plan P10 avoids). With the screen size not
    // known yet this is (0,0), the same fallback the old code used; input
    // only arrives after the first `SetResolution` in practice.
    let centre: (u16, u16) = (
        (screen.width() / 2).min(u16::MAX as u32) as u16,
        (screen.height() / 2).min(u16::MAX as u32) as u16,
    );

    for message in coalesce_input(batch) {
        // Story 9.3 review C5: once stop is set the session is ending, and
        // a stale generation owns nothing — a newer connection took over
        // the source. INV-2 says an old generation sends releases only, so
        // key presses and button-downs are skipped entirely; the release
        // commands below still go out (they clean up what this generation
        // held before it went stale).
        let stale =
            stop.load(Ordering::Relaxed) || slot.is_some_and(|s| s.current_gen() != gen);
        match message {
            VncInput::Key { keysym, down } => {
                if down {
                    if stale {
                        continue;
                    }
                    // Mark held BEFORE the send (plan P3): a send that
                    // stops or fails may still have reached the server.
                    // Releasing a key that was never pressed is harmless;
                    // forgetting one that was leaves it stuck.
                    if let Some(slot) = slot {
                        slot.record_key_held(gen, keysym);
                    }
                    if send_key(client, keysym, true, stop).await? == InputSend::Stopped {
                        break;
                    }
                } else {
                    // A release still goes out on a stopping or stale
                    // driver (INV-2 allows releases), but the held record
                    // is cleared only after it actually went out (C4).
                    if send_key(client, keysym, false, stop).await? == InputSend::Stopped {
                        break;
                    }
                    if let Some(slot) = slot {
                        slot.clear_key_held(gen, keysym);
                    }
                }
            }
            VncInput::Pointer { x, y, ref_w, ref_h } => {
                // A degenerate reference size means "ignore" (matrix row
                // "Pointer"); so does a screen size not known yet.
                if ref_w == 0 || ref_h == 0 || screen.width() == 0 || screen.height() == 0 {
                    continue;
                }
                let (rx, ry) = scale_pointer(
                    x,
                    y,
                    ref_w,
                    ref_h,
                    screen.width(),
                    screen.height(),
                );
                *last_pointer = Some((rx, ry));
                if let Some(slot) = slot {
                    slot.record_pointer(gen, rx, ry);
                }
                // Carry the mask currently down so a move during a drag does
                // not lift the button.
                if send_pointer(client, rx, ry, mask, stop).await? == InputSend::Stopped {
                    break;
                }
            }
            VncInput::Buttons { rfb_mask, pointer } => {
                // The move that carried the position, if the channel was full
                // when the buttons changed (plan P8): send it with the mask.
                if let Some(pos) = pointer {
                    if pos.ref_w != 0 && pos.ref_h != 0 && screen.width() > 0 && screen.height() > 0 {
                        let (rx, ry) = scale_pointer(
                            pos.x,
                            pos.y,
                            pos.ref_w,
                            pos.ref_h,
                            screen.width(),
                            screen.height(),
                        );
                        *last_pointer = Some((rx, ry));
                        if let Some(slot) = slot {
                            slot.record_pointer(gen, rx, ry);
                        }
                    }
                }
                // Story 9.3 review C5: a button-DOWN (non-zero mask) is a
                // press — a stopping or stale driver never sends it. A
                // mask-0 lift is a release and still goes out.
                if stale && rfb_mask != 0 {
                    continue;
                }
                // Story 9.3 review C6: never (0,0) — the screen centre when
                // no position was recorded.
                let at = last_pointer.unwrap_or(centre);
                // Record the superset BEFORE the send (story 9.3 review
                // C4): a `Stopped` send may or may not have reached the
                // server, and the stop path must still lift every button
                // that might be down.
                mask |= rfb_mask;
                if let Some(slot) = slot {
                    slot.record_mask(gen, mask);
                }
                if send_pointer(client, at.0, at.1, rfb_mask, stop).await? == InputSend::Stopped {
                    break;
                }
                // The send went out: the mask is exactly `rfb_mask` now.
                mask = rfb_mask;
                if let Some(slot) = slot {
                    slot.record_mask(gen, rfb_mask);
                }
            }
            VncInput::Wheel { notches } => {
                // RFB has no wheel message: press and release button 4 (up) or
                // 5 (down) per notch, keeping the current mask. The window
                // maps `max(1, |wheel| / 4)`; clamp to 1..=10 here too.
                if notches == 0 {
                    continue;
                }
                // RFB bit n-1 is button n, and vnc-rs writes `bottons`
                // straight to the wire (story 9.3 review C1): button 4
                // (up) is mask 0x08 and button 5 (down) is 0x10 — the
                // bare numbers 4 and 5 are the right and left+right
                // buttons instead.
                // A wheel notch presses a button (story 9.3 review C5):
                // a stopping or stale driver never sends it.
                if stale {
                    continue;
                }
                let button: u8 = if notches > 0 { 0x08 } else { 0x10 };
                let count = notches.unsigned_abs().min(10);
                // Story 9.3 review C6: never (0,0) — the screen centre when
                // no position was recorded.
                let at = last_pointer.unwrap_or(centre);
                for _ in 0..count {
                    let down_mask = mask | button;
                    if send_pointer(client, at.0, at.1, down_mask, stop).await? == InputSend::Stopped {
                        break;
                    }
                    if send_pointer(client, at.0, at.1, mask, stop).await? == InputSend::Stopped {
                        break;
                    }
                }
            }
            VncInput::ReleaseKeys => {
                // Release every key the slot records as held, then clear the
                // held keys (the window sent this after a refused release).
                // The button mask stays: a `ReleaseKeys` says nothing about
                // buttons, and forgetting a drag here would leave the stop
                // path (and the next connection's start releases) unable to
                // lift the button (story 9.3 review C2).
                // The releases go out even on a stopping or stale driver
                // (INV-2), but the record is cleared only after every one
                // actually went out (story 9.3 review C4) — a `Stopped`
                // send leaves the keys recorded for the stop path.
                if let Some(slot) = slot {
                    let (keys, _) = slot.held_state(gen).unwrap_or_default();
                    let mut all_sent = true;
                    for keysym in keys {
                        if send_key(client, keysym, false, stop).await? == InputSend::Stopped {
                            all_sent = false;
                            break;
                        }
                    }
                    if all_sent {
                        slot.clear_held_keys(gen);
                    }
                }
            }
            VncInput::ReleaseAll => {
                // Everything: modifiers, held keys and the button mask.
                // The releases go out even on a stopping or stale driver
                // (INV-2); the mask-0 lift goes BEFORE the record is
                // cleared, and the record is cleared only after every send
                // actually went out (story 9.3 review C4).
                let mut all_sent = true;
                for &keysym in START_RELEASE_MODIFIERS.iter() {
                    if send_key(client, keysym, false, stop).await? == InputSend::Stopped {
                        all_sent = false;
                        break;
                    }
                }
                if all_sent {
                    if let Some(slot) = slot {
                        let (keys, _) = slot.held_state(gen).unwrap_or_default();
                        for keysym in keys {
                            if send_key(client, keysym, false, stop).await? == InputSend::Stopped {
                                all_sent = false;
                                break;
                            }
                        }
                    }
                }
                if all_sent {
                    // Story 9.3 review C6: the mask-0 lift only matters when
                    // a button may be down; with no button held there is
                    // nothing to lift, and sending a pointer event anyway
                    // would risk the (0,0) hot corner. When a button is held
                    // and no position was recorded, lift at the screen
                    // centre.
                    if mask != 0 {
                        let at = last_pointer.unwrap_or(centre);
                        if send_pointer(client, at.0, at.1, 0, stop).await? == InputSend::Stopped {
                            all_sent = false;
                        }
                    }
                    mask = 0;
                }
                if all_sent {
                    if let Some(slot) = slot {
                        slot.clear_held(gen);
                    }
                }
            }
        }
    }
    Ok(())
}

/// The stop-path releases (story 9.3 task 3, the "Switch away" row): release
/// the held set and the button mask, bounded to [`STOP_RELEASE_TIMEOUT`]. A
/// server that stops reading mid-release must not hold the driver thread
/// past the bound; the remaining releases are dropped and the slot is ended
/// regardless (the caller's `ConnectionGuard` does that). Releases only —
/// queued presses are never sent on the way out.
async fn release_on_stop(
    client: &vnc::VncClient,
    slot: Option<&VncInputSlot>,
    gen: u64,
) {
    // Story 9.3 review C10: `held_state(gen) == None` means this generation
    // is no longer the owner — a newer connection took over the source. On a
    // shared X keyboard the old driver's 13 modifier releases could lift a
    // key the new connection just pressed, so a stale driver sends nothing.
    let Some(slot) = slot else {
        debug!("VNC stop path: no input slot — nothing to release");
        return;
    };
    let Some((keys, mask)) = slot.held_state(gen) else {
        debug!("VNC stop path: generation {gen} is stale — sending nothing");
        return;
    };
    // The whole sequence — releases AND the flush grace — runs under one
    // [`STOP_RELEASE_TIMEOUT`] deadline (story 9.3 review C11): the old
    // shape let the 50 ms grace run after the timeout, so the stop path
    // could take 300 ms.
    let outcome = tokio::time::timeout(STOP_RELEASE_TIMEOUT, async {
        debug!(
            "VNC stop path: releasing {} held keys, mask {mask:#04x}",
            keys.len()
        );
        // The stop path ignores the stop flag on every send (see
        // [`send_stop_input`]): the provider is already gone, and watching
        // for that here would skip the releases themselves.
        for &keysym in START_RELEASE_MODIFIERS.iter() {
            send_stop_input(
                client,
                X11Event::KeyEvent(ClientKeyEvent { keycode: keysym, down: false }),
            )
            .await?;
        }
        for keysym in keys {
            send_stop_input(
                client,
                X11Event::KeyEvent(ClientKeyEvent { keycode: keysym, down: false }),
            )
            .await?;
        }
        if mask != 0 {
            // Lifting a stuck button outranks the (0,0) hot-corner worry
            // (plan P10): a position is recorded whenever a button went
            // down, so this fallback is the rare no-position drag.
            let at = slot.last_pointer(gen).unwrap_or((0, 0));
            send_stop_input(
                client,
                X11Event::PointerEvent(ClientMouseEvent {
                    position_x: at.0,
                    position_y: at.1,
                    // vnc-rs' field really is spelled `bottons`.
                    bottons: 0,
                }),
            )
            .await?;
        }
        // The held record is NOT cleared here: `client.input` only queues,
        // and on the error paths (C9) the connection is usually dead, so
        // these releases may never arrive. The next connection's start
        // releases send them again; a repeated release is harmless.
        // Let vnc-rs' network task write the queued releases to the socket
        // before the driver's runtime drops and cancels it (see
        // [`STOP_FLUSH_GRACE`]). Inside the timeout so the grace counts
        // against the same 250 ms bound (story 9.3 review C11).
        tokio::time::sleep(STOP_FLUSH_GRACE).await;
        Ok::<(), VncError>(())
    })
    .await;
    match outcome {
        Ok(Ok(())) => debug!("VNC stop path: releases sent"),
        Ok(Err(e)) => warn!("VNC stop path: a release failed: {e}"),
        Err(_) => warn!("VNC stop path: the release sequence timed out"),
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