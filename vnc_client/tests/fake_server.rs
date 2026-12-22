//! An in-process RFB server driving the real [`VncProvider`] through every
//! server-driven row of the story 9.5 I/O matrix (task 3).
//!
//! The server is a plain `std::net::TcpListener` on 127.0.0.1:0 with one
//! blocking thread per connection — the pattern vnc-rs' own
//! `tests/authentication.rs` uses, translated to real sockets so the
//! driver's tokio runtime sees an honest TCP peer. Each test scripts the
//! handshake (version string, security types, accept/refuse), the desktop
//! size and the update sequence; the server records what the client asked
//! for (encodings, update requests, auth response) so the tests can assert
//! on the wire behaviour, not just the picture.
//!
//! Wire facts checked against the vnc-rs 0.6.1 sources:
//! - version exchange: 12 bytes each way; `RFB 003.008\n` negotiates 3.8,
//!   `RFB 003.889\n` is Apple's and switches the client onto the ARD flow;
//! - security list: `u8 count` + `count` type bytes; 0 types means the
//!   following reason string is the error (not exercised here);
//! - VNC auth (type 2): server sends a 16-byte challenge, client answers
//!   with 16 DES-encrypted bytes, server answers `u32` — and on 3.8 a
//!   refused login carries a reason string (`u32 length` + bytes);
//! - ARD (type 30): server sends `u16 generator`, `u16 key length`, prime
//!   and server key, client answers with 128 encrypted credential bytes +
//!   its public key; refusal is `u32 1` + reason string;
//! - ServerInit: `u16 w`, `u16 h`, 16-byte pixel format, `u32 name length`;
//!   the client (which set `PixelFormat::rgba()`) then sends its own
//!   SetPixelFormat (20 bytes) and SetEncodings before the first
//!   FramebufferUpdateRequest;
//! - raw rectangles carry `w*h*4` bytes in the negotiated RGBA order; the
//!   driver forces the padding alpha byte to 255, so the server may send 0.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use core_pipeline::{RgbaOutcome, VideoCaptureProvider};
use device_manager::Password;
use vnc_client::input::{VncInput, VncInputSlot};
use vnc_client::{VncLogin, VncProvider, VncTarget};

/// Encoding numbers on the wire (vnc-rs `VncEncoding` as `i32`).
const ENC_RAW: i32 = 0;
const ENC_COPY_RECT: i32 = 1;
const ENC_ZRLE: i32 = 16;
const ENC_CURSOR_PSEUDO: i32 = -239;
const ENC_DESKTOP_SIZE_PSEUDO: i32 = -223;
const ENC_EXTENDED_DESKTOP_SIZE_PSEUDO: i32 = -308;

/// The standard RFB 3.8 version string.
const VERSION_38: &[u8; 12] = b"RFB 003.008\n";
/// Apple's non-standard version string; presence selects the ARD flow.
const VERSION_APPLE: &[u8; 12] = b"RFB 003.889\n";

/// How long a test waits for a frame that satisfies its predicate before
/// giving up. The driver paces frames at 60/s and refreshes at 30/s on a
/// local connection, so anything past a couple of seconds is a hang.
const FRAME_DEADLINE: Duration = Duration::from_secs(8);
/// Poll interval of the frame-waiting helpers.
const FRAME_POLL: Duration = Duration::from_millis(20);

/// One scripted server update, sent in response to the next
/// FramebufferUpdateRequest (the first request is the initial full-screen
/// one vnc-rs sends right after the handshake).
#[derive(Clone)]
enum Update {
    /// A raw rectangle: `pixels` are `w * h * 4` RGBA bytes.
    Raw {
        x: u16,
        y: u16,
        w: u16,
        h: u16,
        pixels: Vec<u8>,
    },
    /// CopyRect: copy the `w * h` source rectangle onto the destination.
    Copy {
        dst_x: u16,
        dst_y: u16,
        src_x: u16,
        src_y: u16,
        w: u16,
        h: u16,
    },
    /// A ZRLE rectangle (story 9.5 review M): `data` is the zlib-compressed
    /// tile stream exactly as it goes on the wire after the encoding field
    /// (the decoder reads a u32 length prefix, which `send_update` writes).
    Zrle {
        x: u16,
        y: u16,
        w: u16,
        h: u16,
        data: Vec<u8>,
    },
    /// One update whose two raw rectangles go out as two separate TCP writes
    /// with `gap` between them (story 9.5 review D). A regression that ends a
    /// batch on "no event right now" instead of on a quiet period would hand
    /// out the first rectangle as a half-drawn frame.
    SplitRaw {
        gap: Duration,
        first: (u16, u16, u16, u16, Vec<u8>),
        second: (u16, u16, u16, u16, Vec<u8>),
    },
    /// DesktopSizePseudo: announce a new desktop size.
    Resize { w: u16, h: u16 },
    /// ExtendedDesktopSizePseudo with one server-initiated screen.
    ExtendedResize { w: u16, h: u16 },
}

/// What the fake server does during a connection.
struct Script {
    /// 12-byte version string announced to the client.
    version: &'static [u8; 12],
    /// Security types offered, in order (1 = None, 2 = VncAuth, 30 = ARD).
    security_types: Vec<u8>,
    /// Desktop width announced in ServerInit.
    width: u16,
    /// Desktop height announced in ServerInit.
    height: u16,
    /// Whether the offered authentication is accepted.
    auth_accept: bool,
    /// Reason string sent with a refusal (RFB 3.8).
    auth_reason: &'static str,
    /// Updates to answer the update requests with, in order.
    updates: Vec<Update>,
    /// Close the connection after the scripted updates ran out.
    close_after_updates: bool,
    /// Hold every update after the first until the test opens the
    /// server's gate. The driver emits at most one frame per 17 ms and
    /// swaps unread frames out, so without the gate a fast second
    /// update can replace the picture the test is still waiting to
    /// read.
    gate_updates: bool,
    /// Accept the TCP connection but never send the RFB greeting
    /// (story 9.5 review A): the driver must time the handshake out
    /// rather than hang, and a provider drop must still end it.
    silent: bool,
    /// Pause this long before answering each update request (story 9.2
    /// review R): a slow server like the 2011 Mac, which takes ~600 ms to
    /// answer. The driver must keep one request outstanding instead of
    /// flooding the server while it waits.
    reply_delay: Duration,
    /// Speak the real RFB 3.3 security step (plan R1): the chosen type
    /// goes out as a single big-endian u32 — the shape an `RFB 003.889`
    /// host uses once the client falls back to 3.3 — and the client
    /// sends no selection byte back. Without this the offer is the
    /// 3.7/3.8 `u8 count + type bytes` list.
    rfb33_security: bool,
    /// Send the greeting as two writes with this gap between them (plan
    /// R1): a driver that peeks the greeting must not judge it until all
    /// 12 bytes have arrived.
    greeting_split: Option<Duration>,
}

impl Script {
    fn new() -> Self {
        Self {
            version: VERSION_38,
            security_types: vec![1],
            width: 64,
            height: 48,
            auth_accept: true,
            auth_reason: "",
            updates: Vec::new(),
            close_after_updates: false,
            gate_updates: false,
            silent: false,
            reply_delay: Duration::ZERO,
            rfb33_security: false,
            greeting_split: None,
        }
    }
}

/// What the server observed; the tests assert on this.
#[derive(Default)]
struct ServerState {
    /// Encodings the client asked for (SetEncodings, wire order).
    encodings: Vec<i32>,
    /// Arrival times of every FramebufferUpdateRequest.
    request_times: Vec<Instant>,
    /// How many scripted updates were sent.
    updates_sent: usize,
    /// The client's 16-byte VNC-auth response, if any.
    auth_response: Option<Vec<u8>>,
    /// When the server saw the connection end (client gone or scripted).
    closed_at: Option<Instant>,
    /// The handshake (through ServerInit + encodings) completed.
    handshake_done: bool,
    /// The server accepted a TCP connection (set before any byte is sent).
    /// Lets a test drop the provider at a known point — e.g. mid-handshake
    /// against a silent server — without racing the accept.
    accepted: bool,
    /// Client key events received, in wire order, as (keysym, down).
    /// Story 9.3 task 3: the driver is no longer view-only, so the fake
    /// server records them instead of treating them as a violation.
    key_events: Vec<(u32, bool)>,
    /// Client pointer events received, in wire order, as (mask, x, y).
    /// Story 9.3 task 3.
    pointer_events: Vec<(u8, u16, u16)>,
}

/// A running fake server. Dropping it stops the thread and closes the
/// listener; the connection thread ends on its own once the client goes
/// away or the script finishes.
struct FakeServer {
    port: u16,
    state: Arc<Mutex<ServerState>>,
    shutdown: Arc<AtomicBool>,
    /// Opened by `open_gate`; releases the gated updates.
    gate: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl FakeServer {
    /// Bind 127.0.0.1:0 and serve exactly one connection with `script`.
    fn start(script: Script) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let port = listener.local_addr().expect("local addr").port();
        let state = Arc::new(Mutex::new(ServerState::default()));
        let shutdown = Arc::new(AtomicBool::new(false));
        let gate = Arc::new(AtomicBool::new(false));
        let thread_state = Arc::clone(&state);
        let thread_shutdown = Arc::clone(&shutdown);
        let thread_gate = Arc::clone(&gate);
        // A second handle for the panic path below: the serving closure
        // consumes `thread_state`, so the error record needs its own.
        let panic_state = Arc::clone(&state);
        let handle = std::thread::spawn(move || {
            // A scripted refusal or a client that hangs up ends the thread
            // with an error record, never a panic: a panicking server thread
            // would turn every test failure into a hang.
            let result = std::panic::catch_unwind(|| {
                if let Ok((stream, _)) = listener.accept() {
                    serve(stream, script, thread_state, thread_shutdown, thread_gate);
                }
            });
            if result.is_err() {
                // Record the panic site for the test's benefit, then fail
                // the connection like any other error.
                let mut guard = panic_state.lock().expect("state lock");
                guard.closed_at = Some(Instant::now());
            }
        });
        Self {
            port,
            state,
            shutdown,
            gate,
            handle: Some(handle),
        }
    }

    /// Release the gated updates (see `Script::gate_updates`).
    fn open_gate(&self) {
        self.gate.store(true, Ordering::Relaxed);
    }

    /// The default target for the functional tests: the app's default
    /// display rate (`pipeline.fps` defaults to 60, story 9.2 review R2).
    /// Tests that assert a specific request or frame rate pin an explicit
    /// cap with [`FakeServer::target_with_max_fps`].
    fn target(&self, login: VncLogin) -> VncTarget {
        self.target_with_max_fps(login, 60)
    }

    /// A target paced at an explicit `max_fps` (story 9.2 review R2): the
    /// driver paces its refresh requests and frames at `1 / max_fps`,
    /// clamped into 1..=120 inside the driver.
    fn target_with_max_fps(&self, login: VncLogin, max_fps: u32) -> VncTarget {
        VncTarget {
            host: "127.0.0.1".to_string(),
            port: self.port,
            login,
            max_fps,
            // Story 9.3 task 3: the input wiring tests build their own
            // target with a slot; the shared helper stays view-only.
            input: None,
        }
    }

    fn state(&self) -> Arc<Mutex<ServerState>> {
        Arc::clone(&self.state)
    }
}

impl Drop for FakeServer {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            // The connection thread polls the shutdown flag between reads;
            // a client that never disconnects is waited out here rather
            // than leaking a thread into the next test.
            let _ = handle.join();
        }
    }
}

/// The deterministic picture pattern used across the tests:
/// pixel (x, y) is `[x, y, x + y, 0]` — alpha 0 on the wire because real
/// servers send 0 in the padding byte and the driver forces it to 255.
fn pattern(w: u16, h: u16) -> Vec<u8> {
    let mut pixels = vec![0u8; usize::from(w) * usize::from(h) * 4];
    for y in 0..h {
        for x in 0..w {
            let i = (usize::from(y) * usize::from(w) + usize::from(x)) * 4;
            pixels[i] = u8::try_from(x).expect("pattern x fits u8");
            pixels[i + 1] = u8::try_from(y).expect("pattern y fits u8");
            pixels[i + 2] = u8::try_from(x + y).expect("pattern sum fits u8");
            pixels[i + 3] = 0;
        }
    }
    pixels
}

/// The 16-byte pixel format announced in ServerInit: 32bpp true colour,
/// little endian, RGBA shifts — the same layout the driver negotiates.
fn server_pixel_format() -> [u8; 16] {
    let mut pf = [0u8; 16];
    pf[0] = 32; // bits per pixel
    pf[1] = 24; // depth
    pf[2] = 0; // little endian
    pf[3] = 1; // true colour
    pf[4..6].copy_from_slice(&255u16.to_be_bytes()); // red max
    pf[6..8].copy_from_slice(&255u16.to_be_bytes()); // green max
    pf[8..10].copy_from_slice(&255u16.to_be_bytes()); // blue max
    pf[10] = 0; // red shift
    pf[11] = 8; // green shift
    pf[12] = 16; // blue shift
    pf
}

/// A fixed 16-byte VNC-auth challenge. The value does not matter: the
/// tests accept whatever the client encrypts.
const AUTH_CHALLENGE: [u8; 16] = [
    1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16,
];

/// Serve one connection. Every failure path records `closed_at` and
/// returns; the connection thread never panics on client behaviour.
fn serve(
    mut stream: TcpStream,
    script: Script,
    state: Arc<Mutex<ServerState>>,
    shutdown: Arc<AtomicBool>,
    gate: Arc<AtomicBool>,
) {
    // A read timeout keeps the shutdown flag responsive while the client
    // is idle (the still-screen tests leave the connection open for a
    // second or more).
    stream.set_nodelay(true).ok();
    stream.set_read_timeout(Some(Duration::from_millis(100))).ok();
    // The TCP connection is up (story 9.5 review A): from here the driver
    // is inside the handshake. A test that drops its provider at this point
    // is testing a known state, not racing the accept.
    state.lock().expect("state lock").accepted = true;

    let outcome = run_connection(&mut stream, &script, &state, &shutdown, &gate);
    let _ = outcome;
    let mut guard = state.lock().expect("state lock");
    guard.closed_at = Some(Instant::now());
    // `stream` drops here: the client sees EOF.
}

/// The connection conversation. Returns when the script ran its course,
/// the client hung up, or the server was shut down.
fn run_connection(
    stream: &mut TcpStream,
    script: &Script,
    state: &Arc<Mutex<ServerState>>,
    shutdown: &AtomicBool,
    gate: &AtomicBool,
) -> Result<(), std::io::Error> {
    // --- silent server (story 9.5 review A) ---
    // Accept but never send the greeting. Read and discard so a client
    // hang-up is seen as EOF (the driver sends nothing until it is
    // greeted); otherwise just wait out the shutdown flag.
    if script.silent {
        loop {
            if shutdown.load(Ordering::Relaxed) {
                return Ok(());
            }
            let mut buf = [0u8; 64];
            match stream.read(&mut buf) {
                // Client hung up: EOF. Let the connection end so the test
                // can observe `closed_at`.
                Ok(0) => return Ok(()),
                Ok(_) => {}
                Err(e) => {
                    if is_timeout(&e) {
                        continue;
                    }
                    return Ok(());
                }
            }
        }
    }

    // --- version exchange ---
    // Plan R1: a split greeting goes out as two writes with a gap, so a
    // driver peeking the first 12 bytes sees a short read at first.
    match script.greeting_split {
        Some(gap) => {
            stream.write_all(&script.version[..8])?;
            std::thread::sleep(gap);
            stream.write_all(&script.version[8..])?;
        }
        None => {
            stream.write_all(script.version)?;
        }
    }
    let mut client_version = [0u8; 12];
    read_full(stream, &mut client_version)?;

    // --- security types offered ---
    // Plan R1: with `rfb33_security` the server speaks the real RFB 3.3
    // step — one big-endian u32 choosing the type, and the client sends
    // no selection byte back. Otherwise the 3.7/3.8 list (u8 count +
    // type bytes) and the client picks one.
    let selection = if script.rfb33_security {
        let chosen = *script
            .security_types
            .first()
            .expect("rfb33_security needs one security type");
        write_u32(stream, u32::from(chosen))?;
        chosen
    } else {
        let mut offer = vec![u8::try_from(script.security_types.len()).expect("few types")];
        offer.extend_from_slice(&script.security_types);
        stream.write_all(&offer)?;
        read_u8(stream)?
    };

    // --- authentication ---
    match selection {
        1 => {
            // None: RFB 3.8 still carries a security result word. The
            // 3.3 step has none — the server goes straight on to the
            // client init (plan R1).
            if !script.rfb33_security {
                if !script.auth_accept {
                    write_u32(stream, 1)?;
                    write_reason(stream, script.auth_reason)?;
                    return Ok(());
                }
                write_u32(stream, 0)?;
            }
        }
        2 => {
            // VNC auth: challenge, client response, result word.
            stream.write_all(&AUTH_CHALLENGE)?;
            let mut response = [0u8; 16];
            read_full(stream, &mut response)?;
            state.lock().expect("state lock").auth_response = Some(response.to_vec());
            if !script.auth_accept {
                write_u32(stream, 1)?;
                write_reason(stream, script.auth_reason)?;
                return Ok(());
            }
            write_u32(stream, 0)?;
        }
        30 => {
            // ARD: generator 2, key length 16, prime 2^127 - 1, key 2.
            // The client does the Diffie-Hellman maths itself; the server
            // only needs valid parameters and reads the answer.
            write_u16(stream, 2)?;
            write_u16(stream, 16)?;
            let mut prime = [0u8; 16];
            prime[0] = 0x7f;
            for byte in &mut prime[1..] {
                *byte = 0xff;
            }
            stream.write_all(&prime)?;
            let mut server_key = [0u8; 16];
            server_key[15] = 2;
            stream.write_all(&server_key)?;
            let mut client_answer = vec![0u8; 128 + 16];
            read_full(stream, &mut client_answer)?;
            if !script.auth_accept {
                write_u32(stream, 1)?;
                write_reason(stream, script.auth_reason)?;
                return Ok(());
            }
            write_u32(stream, 0)?;
        }
        other => {
            // The client picked something we never offered.
            state.lock().expect("state lock").closed_at = Some(Instant::now());
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("unexpected security selection {other}"),
            ));
        }
    }

    // --- shared flag ---
    let _shared = read_u8(stream)?;

    // --- ServerInit ---
    write_u16(stream, script.width)?;
    write_u16(stream, script.height)?;
    stream.write_all(&server_pixel_format())?;
    write_u32(stream, 0)?; // desktop name: empty
    state.lock().expect("state lock").handshake_done = true;

    // --- client SetPixelFormat (the driver sets its own: 20 bytes) ---
    let mut set_pixel_format = [0u8; 20];
    read_full(stream, &mut set_pixel_format)?;

    // --- client SetEncodings ---
    let msg_type = read_u8(stream)?;
    if msg_type != 2 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("expected SetEncodings (2), got {msg_type}"),
        ));
    }
    let _padding = read_u8(stream)?;
    let count = read_u16(stream)?;
    let mut encodings = Vec::with_capacity(usize::from(count));
    for _ in 0..count {
        encodings.push(read_u32(stream)? as i32);
    }
    state.lock().expect("state lock").encodings = encodings;

    // --- update request loop ---
    let mut updates = script.updates.iter();
    loop {
        if shutdown.load(Ordering::Relaxed) {
            return Ok(());
        }
        let msg_type = match read_u8(stream) {
            Ok(byte) => byte,
            Err(e) => {
                // A read timeout is not a failure while the client is
                // idle; anything else ends the conversation.
                if is_timeout(&e) {
                    continue;
                }
                return Err(e);
            }
        };
        match msg_type {
            3 => {
                // FramebufferUpdateRequest: incremental flag + rectangle.
                let mut rest = [0u8; 9];
                read_full(stream, &mut rest)?;
                state.lock().expect("state lock").request_times.push(Instant::now());
                if let Some(update) = updates.next() {
                    // Gated scripts hold every update after the first
                    // until the test opens the gate, so the picture the
                    // test reads first is still the one on screen when
                    // the next update lands.
                    if script.gate_updates
                        && state.lock().expect("state lock").updates_sent > 0
                        && !wait_for_gate(gate, shutdown)
                    {
                        return Ok(());
                    }
                    // A slow server (story 9.2 review R): answer this
                    // request only after the scripted reply delay.
                    if !script.reply_delay.is_zero()
                        && !wait_reply_delay(script.reply_delay, shutdown)
                    {
                        return Ok(());
                    }
                    send_update(stream, update)?;
                    state.lock().expect("state lock").updates_sent += 1;
                    if script.close_after_updates {
                        // Close right away (story 9.5 review E). The old
                        // 400 ms pause masked a real bug: the driver ended
                        // the session with the last dirty frame still
                        // un-emitted. The driver now flushes the last
                        // picture through `send_latest` before it ends, so
                        // the frame survives an immediate close and the
                        // test can still read it — which is exactly what
                        // this variant exists to prove.
                        return Ok(());
                    }
                }
            }
            4 => {
                // KeyEvent (story 9.3 task 3): down u8, two pad bytes,
                // key u32 big-endian. Record it for the input tests; the
                // driver is no longer view-only.
                let mut body = [0u8; 7];
                read_full(stream, &mut body)?;
                let down = body[0] != 0;
                let keysym = u32::from_be_bytes([body[3], body[4], body[5], body[6]]);
                state
                    .lock()
                    .expect("state lock")
                    .key_events
                    .push((keysym, down));
            }
            5 => {
                // PointerEvent (story 9.3 task 3): mask u8, x u16
                // big-endian, y u16 big-endian.
                let mut body = [0u8; 5];
                read_full(stream, &mut body)?;
                let mask = body[0];
                let x = u16::from_be_bytes([body[1], body[2]]);
                let y = u16::from_be_bytes([body[3], body[4]]);
                state
                    .lock()
                    .expect("state lock")
                    .pointer_events
                    .push((mask, x, y));
            }
            6 => {
                // Cut text: the driver never sends it, so it stays a
                // protocol violation.
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!("view-only client sent message type {msg_type}"),
                ));
            }
            other => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!("unexpected client message type {other}"),
                ));
            }
        }
    }
}

/// Write one scripted update as a single-rectangle FramebufferUpdate.
fn send_update(stream: &mut TcpStream, update: &Update) -> Result<(), std::io::Error> {
    // The split update carries two rectangles in one FramebufferUpdate but
    // goes out as two separate writes with a gap between them, so it needs
    // its own header and write sequence.
    if let Update::SplitRaw {
        gap,
        first,
        second,
    } = update
    {
        return send_split_raw(stream, *gap, first, second);
    }
    // Message header: type 0, padding, one rectangle.
    stream.write_all(&[0, 0, 0, 1])?;
    match update {
        Update::Raw { x, y, w, h, pixels } => {
            write_u16(stream, *x)?;
            write_u16(stream, *y)?;
            write_u16(stream, *w)?;
            write_u16(stream, *h)?;
            write_u32(stream, ENC_RAW as u32)?;
            stream.write_all(pixels)?;
        }
        Update::Copy {
            dst_x,
            dst_y,
            src_x,
            src_y,
            w,
            h,
        } => {
            write_u16(stream, *dst_x)?;
            write_u16(stream, *dst_y)?;
            write_u16(stream, *w)?;
            write_u16(stream, *h)?;
            write_u32(stream, ENC_COPY_RECT as u32)?;
            write_u16(stream, *src_x)?;
            write_u16(stream, *src_y)?;
        }
        Update::Zrle {
            x,
            y,
            w,
            h,
            data,
        } => {
            write_u16(stream, *x)?;
            write_u16(stream, *y)?;
            write_u16(stream, *w)?;
            write_u16(stream, *h)?;
            write_u32(stream, ENC_ZRLE as u32)?;
            // ZRLE payload: a u32 length, then the zlib stream itself.
            write_u32(stream, data.len() as u32)?;
            stream.write_all(data)?;
        }
        Update::Resize { w, h } => {
            // DesktopSizePseudo: position must be 0,0; size is the new
            // desktop; no payload.
            write_u16(stream, 0)?;
            write_u16(stream, 0)?;
            write_u16(stream, *w)?;
            write_u16(stream, *h)?;
            write_u32(stream, ENC_DESKTOP_SIZE_PSEUDO as u32)?;
        }
        Update::ExtendedResize { w, h } => {
            // ExtendedDesktopSizePseudo: rect x carries the reason (0 =
            // server), rect y the status (0 = success), w/h the desktop
            // size, then one screen entry covering the whole desktop.
            write_u16(stream, 0)?; // reason: server
            write_u16(stream, 0)?; // status: success
            write_u16(stream, *w)?;
            write_u16(stream, *h)?;
            write_u32(stream, ENC_EXTENDED_DESKTOP_SIZE_PSEUDO as u32)?;
            stream.write_all(&[1, 0, 0, 0])?; // one screen, padding
            write_u32(stream, 0)?; // screen id
            write_u16(stream, 0)?; // screen x
            write_u16(stream, 0)?; // screen y
            write_u16(stream, *w)?; // screen width
            write_u16(stream, *h)?; // screen height
            write_u32(stream, 0)?; // flags
        }
        // Handled above by `send_split_raw`.
        Update::SplitRaw { .. } => unreachable!("SplitRaw is dispatched before the match"),
    }
    Ok(())
}

/// Write one FramebufferUpdate carrying two raw rectangles, split across two
/// separate TCP writes with `gap` between them (story 9.5 review D). Each
/// rectangle is `(x, y, w, h, pixels)`.
fn send_split_raw(
    stream: &mut TcpStream,
    gap: Duration,
    first: &(u16, u16, u16, u16, Vec<u8>),
    second: &(u16, u16, u16, u16, Vec<u8>),
) -> Result<(), std::io::Error> {
    // Message header: type 0, padding, two rectangles.
    stream.write_all(&[0, 0, 0, 2])?;
    let (x, y, w, h, pixels) = first;
    write_u16(stream, *x)?;
    write_u16(stream, *y)?;
    write_u16(stream, *w)?;
    write_u16(stream, *h)?;
    write_u32(stream, ENC_RAW as u32)?;
    stream.write_all(pixels)?;
    stream.flush()?;
    // The gap is the whole point: the second rectangle's bytes are not on
    // the wire yet when the first one lands.
    std::thread::sleep(gap);
    let (x, y, w, h, pixels) = second;
    write_u16(stream, *x)?;
    write_u16(stream, *y)?;
    write_u16(stream, *w)?;
    write_u16(stream, *h)?;
    write_u32(stream, ENC_RAW as u32)?;
    stream.write_all(pixels)?;
    stream.flush()?;
    Ok(())
}

/// zlib-compress `data` the way a ZRLE rectangle carries it (story 9.5
/// review M). flate2 is already in the tree — vnc-rs decodes ZRLE with it —
/// so this only adds the compressing side for the fake server.
fn zlib_compress(data: &[u8]) -> Vec<u8> {
    // Match vnc-rs's own ZRLE test helper byte-for-byte: a streaming
    // `flate2::Compress` in zlib mode flushed with `FlushCompress::Sync`.
    let mut compressor = flate2::Compress::new(flate2::Compression::fast(), true);
    // `compress_vec` writes only into spare capacity, so leave room for
    // incompressible input (deflate adds at most a few bytes per 16 KiB).
    let mut output = Vec::with_capacity(data.len() + data.len() / 8 + 1024);
    compressor
        .compress_vec(data, &mut output, flate2::FlushCompress::Sync)
        .expect("zlib compress");
    output
}

/// RFB 3.8 refusal reason: `u32` length, then the bytes.
fn write_reason(stream: &mut TcpStream, reason: &str) -> Result<(), std::io::Error> {
    write_u32(stream, reason.len() as u32)?;
    stream.write_all(reason.as_bytes())
}

fn write_u16(stream: &mut TcpStream, value: u16) -> Result<(), std::io::Error> {
    stream.write_all(&value.to_be_bytes())
}

fn write_u32(stream: &mut TcpStream, value: u32) -> Result<(), std::io::Error> {
    stream.write_all(&value.to_be_bytes())
}

fn read_u8(stream: &mut TcpStream) -> Result<u8, std::io::Error> {
    let mut byte = [0u8; 1];
    read_full(stream, &mut byte)?;
    Ok(byte[0])
}

fn read_u16(stream: &mut TcpStream) -> Result<u16, std::io::Error> {
    let mut bytes = [0u8; 2];
    read_full(stream, &mut bytes)?;
    Ok(u16::from_be_bytes(bytes))
}

fn read_u32(stream: &mut TcpStream) -> Result<u32, std::io::Error> {
    let mut bytes = [0u8; 4];
    read_full(stream, &mut bytes)?;
    Ok(u32::from_be_bytes(bytes))
}

/// `read_exact` that treats a clean EOF as end-of-input and surfaces the
/// read timeout as `WouldBlock` for the caller to decide about.
fn read_full(stream: &mut TcpStream, buf: &mut [u8]) -> Result<(), std::io::Error> {
    let mut filled = 0;
    while filled < buf.len() {
        match stream.read(&mut buf[filled..]) {
            Ok(0) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "client closed the connection",
                ));
            }
            Ok(n) => filled += n,
            Err(e) if is_timeout(&e) => return Err(e),
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// Wait for the test to open the gate, or for shutdown. Returns false
/// when the server was shut down while waiting.
fn wait_for_gate(gate: &AtomicBool, shutdown: &AtomicBool) -> bool {
    loop {
        if gate.load(Ordering::Relaxed) {
            return true;
        }
        if shutdown.load(Ordering::Relaxed) {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Sleep out a scripted reply delay in small slices so the shutdown flag
/// stays responsive (story 9.2 review R). Returns false when the server
/// was shut down while waiting.
fn wait_reply_delay(delay: Duration, shutdown: &AtomicBool) -> bool {
    let start = Instant::now();
    while start.elapsed() < delay {
        if shutdown.load(Ordering::Relaxed) {
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    true
}

fn is_timeout(e: &std::io::Error) -> bool {
    matches!(
        e.kind(),
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
    )
}

// ---------------------------------------------------------------------------
// Provider-side helpers
// ---------------------------------------------------------------------------

/// One picture taken from a provider.
struct Frame {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

/// Collect frames from `provider` until `predicate` matches one, or the
/// deadline passes. Intermediate frames (for example the cleared screen
/// the driver hands out when the first SetResolution arrives) are dropped
/// on the floor — the tests care that the expected picture arrives.
fn wait_for_frame(
    provider: &mut VncProvider,
    deadline: Duration,
    predicate: impl Fn(&Frame) -> bool,
) -> Option<Frame> {
    let start = Instant::now();
    loop {
        match provider.next_frame_rgba() {
            RgbaOutcome::Frame(width, height, rgba) => {
                let frame = Frame {
                    width,
                    height,
                    rgba,
                };
                if predicate(&frame) {
                    return Some(frame);
                }
            }
            RgbaOutcome::NoFrame => {}
            // The VNC provider always has a full-colour path; these two
            // variants are unreachable here and would mean a driver bug.
            other => panic!("unexpected outcome while waiting for a frame: {other:?}"),
        }
        if provider.is_end_of_stream() {
            return None;
        }
        if start.elapsed() >= deadline {
            return None;
        }
        std::thread::sleep(FRAME_POLL);
    }
}

/// Wait for a frame that is exactly `w * h` with these bytes (alpha
/// already forced to 255 by the driver).
fn wait_for_exact_frame(provider: &mut VncProvider, expected: &Frame) -> Option<Frame> {
    wait_for_frame(provider, FRAME_DEADLINE, |frame| {
        frame.width == expected.width
            && frame.height == expected.height
            && frame.rgba == expected.rgba
    })
}

/// The expected frame for a raw update: the pattern bytes with every
/// alpha byte at 255 (the driver's forced padding).
fn expected_frame(w: u16, h: u16, pixels: &[u8]) -> Frame {
    let mut rgba = pixels.to_vec();
    for alpha in rgba.chunks_exact_mut(4) {
        alpha[3] = 255;
    }
    Frame {
        width: u32::from(w),
        height: u32::from(h),
        rgba,
    }
}

/// Poll until the predicate on the shared server state holds.
fn wait_for_state(
    state: &Arc<Mutex<ServerState>>,
    deadline: Duration,
    predicate: impl Fn(&ServerState) -> bool,
) -> bool {
    let start = Instant::now();
    loop {
        if predicate(&state.lock().expect("state lock")) {
            return true;
        }
        if start.elapsed() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The largest number of timestamps falling in any sliding one-second
/// window — the pacing bound the rate tests assert on (story 9.2 reviews
/// R and R2).
fn worst_one_second_window(times: &[Instant]) -> usize {
    let mut worst = 0usize;
    for window_start in times {
        let window_end = *window_start + Duration::from_secs(1);
        let count = times
            .iter()
            .filter(|t| **t >= *window_start && **t < window_end)
            .count();
        worst = worst.max(count);
    }
    worst
}

// ---------------------------------------------------------------------------
// The matrix rows
// ---------------------------------------------------------------------------

/// E09-REQ-06 "First picture" + E09-REQ-07 "No login" + E09-REQ-22
/// (the driver never asks for the cursor pseudo-encoding).
///
/// Server offers security type None, 64x48, one full raw update. The
/// provider must hand out a 64x48 frame whose bytes are the server's
/// pixels as RGBA with alpha 255.
#[test]
fn first_picture_arrives_without_login() {
    let pixels = pattern(64, 48);
    let script = Script {
        security_types: vec![1],
        updates: vec![Update::Raw {
            x: 0,
            y: 0,
            w: 64,
            h: 48,
            pixels: pixels.clone(),
        }],
        ..Script::new()
    };
    let server = FakeServer::start(script);
    let mut provider = VncProvider::connect(server.target(VncLogin::None));

    let expected = expected_frame(64, 48, &pixels);
    let frame = wait_for_exact_frame(&mut provider, &expected)
        .expect("the server's picture must arrive as a frame");
    assert_eq!(frame.width, 64);
    assert_eq!(frame.height, 48);
    // Every alpha byte is 255, never the 0 the server sent.
    for chunk in frame.rgba.chunks_exact(4) {
        assert_eq!(chunk[3], 255, "alpha padding forced to 255");
    }
    assert!(!provider.is_end_of_stream(), "a live session is not over");
    assert!(provider.last_error().is_none());

    // The driver never asks for the cursor: the server draws the pointer
    // into the picture itself (E09-REQ-22).
    let state = server.state();
    let guard = state.lock().expect("state lock");
    assert!(
        !guard.encodings.contains(&ENC_CURSOR_PSEUDO),
        "cursor pseudo-encoding requested: {:?}",
        guard.encodings
    );
    assert!(guard.encodings.contains(&ENC_RAW), "raw must be offered");
    assert!(guard.encodings.contains(&ENC_ZRLE), "zrle must be offered");
    // Story 9.2 review O: the list is a preference order (RFC 6143
    // §7.5.2), so Zrle must be offered before Raw — otherwise servers
    // that honour the order send uncompressed pixels.
    let zrle_at = guard.encodings.iter().position(|&e| e == ENC_ZRLE);
    let raw_at = guard.encodings.iter().position(|&e| e == ENC_RAW);
    assert!(
        zrle_at.map_or(false, |z| raw_at.map_or(false, |r| z < r)),
        "zrle must come before raw in the preference order: {:?}",
        guard.encodings
    );
    assert!(
        guard.encodings.contains(&ENC_COPY_RECT),
        "copy-rect must be offered"
    );
    assert!(
        guard.encodings.contains(&ENC_DESKTOP_SIZE_PSEUDO),
        "desktop-size must be offered so resizes arrive"
    );
    assert!(
        guard.encodings.contains(&ENC_EXTENDED_DESKTOP_SIZE_PSEUDO),
        "extended desktop-size must be offered so resizes arrive"
    );
}

/// E09-REQ-06 "Partial change": one 8x8 rectangle changes; the next
/// frame differs only inside that rectangle.
#[test]
fn partial_update_changes_only_that_rectangle() {
    let base = pattern(64, 48);
    // A distinct 8x8 patch at (16, 16): solid magenta-ish, alpha 0.
    let mut patch = vec![0u8; 8 * 8 * 4];
    for i in 0..8 * 8 {
        patch[i * 4] = 200;
        patch[i * 4 + 1] = 20;
        patch[i * 4 + 2] = 200;
        patch[i * 4 + 3] = 0;
    }
    let script = Script {
        updates: vec![
            Update::Raw {
                x: 0,
                y: 0,
                w: 64,
                h: 48,
                pixels: base.clone(),
            },
            Update::Raw {
                x: 16,
                y: 16,
                w: 8,
                h: 8,
                pixels: patch.clone(),
            },
        ],
        gate_updates: true,
        ..Script::new()
    };
    let server = FakeServer::start(script);
    let mut provider = VncProvider::connect(server.target(VncLogin::None));

    let base_frame = expected_frame(64, 48, &base);
    let frame = wait_for_exact_frame(&mut provider, &base_frame)
        .expect("the full picture must arrive first");
    // The base picture is read; let the patch through.
    server.open_gate();

    // The next frame carries the patch and nothing else changed.
    let mut expected_after = frame.rgba.clone();
    for row in 0..8u32 {
        let start = ((16 + row) * 64 + 16) as usize * 4;
        expected_after[start..start + 8 * 4].copy_from_slice(&patch[..8 * 4]);
        for alpha in expected_after[start..start + 8 * 4].chunks_exact_mut(4) {
            alpha[3] = 255;
        }
    }
    let after = wait_for_exact_frame(&mut provider, &Frame {
        width: 64,
        height: 48,
        rgba: expected_after,
    })
    .expect("the patched frame must arrive");
    assert_eq!(after.width, 64);
    assert_eq!(after.height, 48);
    // Sanity: the patch really differs from the base inside the rectangle.
    let patch_start = (16 * 64 + 16) * 4;
    let patch_area = &after.rgba[patch_start..patch_start + 8 * 8 * 4];
    assert_ne!(patch_area, &base_frame.rgba[patch_start..patch_start + 8 * 8 * 4]);
}

/// E09-REQ-06 "CopyRect": the server copies a rectangle; the next frame
/// shows the copied pixels.
#[test]
fn copy_rect_moves_pixels() {
    let base = pattern(64, 48);
    // Copy the top-left 16x16 onto (32, 24) — inside the 64x48 screen.
    let script = Script {
        updates: vec![
            Update::Raw {
                x: 0,
                y: 0,
                w: 64,
                h: 48,
                pixels: base.clone(),
            },
            Update::Copy {
                dst_x: 32,
                dst_y: 24,
                src_x: 0,
                src_y: 0,
                w: 16,
                h: 16,
            },
        ],
        gate_updates: true,
        ..Script::new()
    };
    let server = FakeServer::start(script);
    let mut provider = VncProvider::connect(server.target(VncLogin::None));

    let base_frame = expected_frame(64, 48, &base);
    let frame = wait_for_exact_frame(&mut provider, &base_frame)
        .expect("the full picture must arrive first");
    // The base picture is read; let the copy through.
    server.open_gate();

    // The copied pixels: base (0,0)-(15,15) now sit at (32,24)-(47,39).
    let mut expected_after = frame.rgba.clone();
    for row in 0..16u32 {
        let src = (row * 64) as usize * 4;
        let dst = ((24 + row) * 64 + 32) as usize * 4;
        expected_after[dst..dst + 16 * 4].copy_from_slice(&frame.rgba[src..src + 16 * 4]);
    }
    let after = wait_for_exact_frame(&mut provider, &Frame {
        width: 64,
        height: 48,
        rgba: expected_after,
    })
    .expect("the copied frame must arrive");
    // The destination region really changed.
    let dst_start = (24 * 64 + 32) * 4;
    let dst_before = &frame.rgba[dst_start..dst_start + 16 * 4 * 16];
    let dst_after = &after.rgba[dst_start..dst_start + 16 * 4 * 16];
    assert_ne!(dst_before, dst_after, "the copy must change pixels");
}

/// E09-REQ-06 "Resize": the server announces 32x24 (DesktopSizePseudo);
/// the next frame is 32x24.
#[test]
fn resize_announces_new_size() {
    let base = pattern(64, 48);
    let script = Script {
        updates: vec![
            Update::Raw {
                x: 0,
                y: 0,
                w: 64,
                h: 48,
                pixels: base.clone(),
            },
            Update::Resize { w: 32, h: 24 },
        ],
        gate_updates: true,
        ..Script::new()
    };
    let server = FakeServer::start(script);
    let mut provider = VncProvider::connect(server.target(VncLogin::None));

    let base_frame = expected_frame(64, 48, &base);
    wait_for_exact_frame(&mut provider, &base_frame)
        .expect("the full picture must arrive first");
    // The base picture is read; let the resize announcement through.
    server.open_gate();

    // The resize clears the kept screen to opaque black; the next frame
    // is the new geometry.
    let resized = wait_for_frame(&mut provider, FRAME_DEADLINE, |frame| {
        frame.width == 32 && frame.height == 24
    })
    .expect("a 32x24 frame must follow the resize announcement");
    assert_eq!(resized.rgba.len(), 32 * 24 * 4);
    for chunk in resized.rgba.chunks_exact(4) {
        assert_eq!(chunk[3], 255, "alpha stays 255 after a resize");
    }
    assert!(!provider.is_end_of_stream());
    assert!(provider.last_error().is_none());
}

/// E09-REQ-06 "Resize" over the extended pseudo-encoding (what wayvnc
/// and QEMU actually use): same expectation, different wire message.
#[test]
fn extended_resize_announces_new_size() {
    let base = pattern(64, 48);
    let script = Script {
        updates: vec![
            Update::Raw {
                x: 0,
                y: 0,
                w: 64,
                h: 48,
                pixels: base.clone(),
            },
            Update::ExtendedResize { w: 32, h: 24 },
        ],
        gate_updates: true,
        ..Script::new()
    };
    let server = FakeServer::start(script);
    let mut provider = VncProvider::connect(server.target(VncLogin::None));

    let base_frame = expected_frame(64, 48, &base);
    wait_for_exact_frame(&mut provider, &base_frame)
        .expect("the full picture must arrive first");
    // The base picture is read; let the resize announcement through.
    server.open_gate();

    let resized = wait_for_frame(&mut provider, FRAME_DEADLINE, |frame| {
        frame.width == 32 && frame.height == 24
    })
    .expect("a 32x24 frame must follow the extended resize announcement");
    assert_eq!(resized.rgba.len(), 32 * 24 * 4);
}

/// E09-REQ-06 "Still screen" + the E09-REQ-06 acceptance criterion:
/// while nothing changes, no frame is sent and update requests stay at
/// or below 30 per second.
#[test]
fn still_screen_sends_nothing_and_paces_refreshes() {
    let pixels = pattern(64, 48);
    let script = Script {
        updates: vec![Update::Raw {
            x: 0,
            y: 0,
            w: 64,
            h: 48,
            pixels: pixels.clone(),
        }],
        ..Script::new()
    };
    let server = FakeServer::start(script);
    // An explicit max_fps = 30 (story 9.2 review R2): this test's pacing
    // bound below is written for the 30/s rate.
    let mut provider =
        VncProvider::connect(server.target_with_max_fps(VncLogin::None, 30));

    // Wait for the picture first, then measure the quiet period.
    let state = server.state();
    let expected = expected_frame(64, 48, &pixels);
    wait_for_exact_frame(&mut provider, &expected)
        .expect("the first picture must arrive");

    // Quiet period: one second of polling must yield no frames.
    let quiet_start = Instant::now();
    let mut frames_during_quiet = 0usize;
    while quiet_start.elapsed() < Duration::from_millis(1000) {
        match provider.next_frame_rgba() {
            RgbaOutcome::Frame(_, _, _) => frames_during_quiet += 1,
            RgbaOutcome::NoFrame => {}
            // The VNC provider always has a full-colour path; these two
            // variants are unreachable here and would mean a driver bug.
            other => panic!("unexpected outcome on a still screen: {other:?}"),
        }
    }
    assert_eq!(
        frames_during_quiet, 0,
        "a still screen must not produce frames"
    );
    assert!(!provider.is_end_of_stream());

    // Refresh pacing at the test's explicit max_fps = 30 (story 9.2
    // review R2): the driver paces at 1/30 s = 33.3 ms = 30/s. The bound
    // is 31 — one jitter slot above — so a pacing regression that let the
    // requests run loose still fails (story 9.5 review N).
    let guard = state.lock().expect("state lock");
    let times = &guard.request_times;
    assert!(!times.is_empty(), "the driver must keep pulling");
    let worst = worst_one_second_window(times);
    assert!(
        worst <= 31,
        "update requests exceeded 30/s pacing: {worst} in the busiest second"
    );
}

/// E09-REQ-07 "Password": the server asks VNC auth, the client has a
/// password, the server accepts — the session connects and pictures flow.
#[test]
fn vnc_password_accepted() {
    let pixels = pattern(64, 48);
    let script = Script {
        security_types: vec![2],
        auth_accept: true,
        updates: vec![Update::Raw {
            x: 0,
            y: 0,
            w: 64,
            h: 48,
            pixels,
        }],
        ..Script::new()
    };
    let server = FakeServer::start(script);
    let password = Password::new("s3cret-pw");
    let mut provider = VncProvider::connect(server.target(VncLogin::Password(password)));

    let expected = expected_frame(64, 48, &pattern(64, 48));
    wait_for_exact_frame(&mut provider, &expected)
        .expect("the session must connect and the picture must arrive");
    assert!(provider.last_error().is_none());

    // The server really received a 16-byte auth response.
    let state = server.state();
    let guard = state.lock().expect("state lock");
    let response = guard.auth_response.as_ref().expect("auth response");
    assert_eq!(response.len(), 16);
}

/// E09-REQ-07 "Wrong password": the server refuses; the session ends
/// with a "login refused" error and the error carries no password.
#[test]
fn vnc_password_refused_is_a_login_refusal() {
    let script = Script {
        security_types: vec![2],
        auth_accept: false,
        auth_reason: "access denied",
        ..Script::new()
    };
    let server = FakeServer::start(script);
    let secret = "s3cret-pw";
    let password = Password::new(secret);
    let mut provider = VncProvider::connect(server.target(VncLogin::Password(password)));

    // The failure arrives through the provider: no frame, end of stream,
    // a login-refused error naming the server's reason.
    let deadline = Instant::now() + FRAME_DEADLINE;
    loop {
        match provider.next_frame_rgba() {
            RgbaOutcome::Frame(..) => panic!("a refused session must not produce frames"),
            RgbaOutcome::NoFrame => {}
            other => panic!("unexpected outcome on a refused session: {other:?}"),
        }
        if provider.is_end_of_stream() {
            break;
        }
        assert!(Instant::now() < deadline, "the refusal never arrived");
        std::thread::sleep(FRAME_POLL);
    }
    let frame = provider.last_error().expect("the refusal must be recorded");
    match &frame {
        vnc_client::VncError::LoginRefused { host, reason } => {
            assert_eq!(host, "127.0.0.1");
            assert_eq!(reason, "access denied");
        }
        other => panic!("expected a login refusal, got {other:?}"),
    }
    // INV-3: the password appears nowhere in the error.
    let shown = format!("{frame}");
    assert!(!shown.contains(secret), "the error must not carry the password");
    assert!(
        !format!("{:?}", frame).contains(secret),
        "the debug form must not carry the password"
    );
}

/// Plan E1/E2: a "No password" source whose host demands VNC auth. The
/// driver's no-password arm maps the library's `NoPassword` to
/// `PasswordRequired` — the feed parks with a request for the password,
/// not with a login refusal (nothing was refused) and not with an endless
/// protocol-error retry.
#[test]
fn password_required_when_host_wants_vnc_auth_and_login_is_none() {
    let script = Script {
        security_types: vec![2],
        ..Script::new()
    };
    let server = FakeServer::start(script);
    let mut provider = VncProvider::connect(server.target(VncLogin::None));

    let deadline = Instant::now() + FRAME_DEADLINE;
    loop {
        match provider.next_frame_rgba() {
            RgbaOutcome::Frame(..) => {
                panic!("a session waiting for a password must not produce frames")
            }
            RgbaOutcome::NoFrame => {}
            other => panic!("unexpected outcome on a waiting session: {other:?}"),
        }
        if provider.is_end_of_stream() {
            break;
        }
        assert!(Instant::now() < deadline, "the password request never arrived");
        std::thread::sleep(FRAME_POLL);
    }
    let error = provider.last_error().expect("the password request must be recorded");
    match &error {
        vnc_client::VncError::PasswordRequired { host, reason } => {
            assert_eq!(host, "127.0.0.1");
            assert_eq!(reason, "the server requires a password, but none is configured");
        }
        other => panic!("expected a password request, got {other:?}"),
    }
}

/// Plan E2: a host that offers only the Apple login (security type 30)
/// on the standard RFB 3.8 handshake. The client cannot negotiate ARD
/// without credentials, so vnc-rs's legacy security path fails with its
/// `General("Security type apart from Vnc Auth has not been
/// implemented")` — which the no-password arm maps to `PasswordRequired`,
/// never to a protocol error. The global mapping stays for the other
/// login types.
///
/// (An Apple `RFB 003.889` server with ARD credentials on offer is the
/// `apple_login_failure_names_ard` case; without credentials the version
/// would fall back to 3.3 and the handshake would break at the security
/// list, which is a different failure this test deliberately avoids.)
#[test]
fn password_required_when_host_offers_only_apple_login() {
    let script = Script {
        security_types: vec![30],
        ..Script::new()
    };
    let server = FakeServer::start(script);
    let mut provider = VncProvider::connect(server.target(VncLogin::None));

    let deadline = Instant::now() + FRAME_DEADLINE;
    loop {
        match provider.next_frame_rgba() {
            RgbaOutcome::Frame(..) => {
                panic!("a session waiting for a password must not produce frames")
            }
            RgbaOutcome::NoFrame => {}
            other => panic!("unexpected outcome on a waiting session: {other:?}"),
        }
        if provider.is_end_of_stream() {
            break;
        }
        assert!(Instant::now() < deadline, "the password request never arrived");
        std::thread::sleep(FRAME_POLL);
    }
    let error = provider.last_error().expect("the password request must be recorded");
    match &error {
        vnc_client::VncError::PasswordRequired { host, reason } => {
            assert_eq!(host, "127.0.0.1");
            assert_eq!(reason, "Security type apart from Vnc Auth has not been implemented");
        }
        other => panic!("expected a password request, got {other:?}"),
    }
}

/// Plan R1: a real Mac greets with `RFB 003.889`. Without ARD
/// credentials vnc-rs falls back to the 3.3 handshake, where the Apple
/// login cannot be offered, so the handshake would end in `ConnectError`,
/// an IO error, a timeout or the unimplemented-security-type string — an
/// endless retry or "Login refused" today. The driver peeks the greeting
/// (nothing consumed) and, on an Apple greeting with a "No password"
/// login, asks for a password at once — without a handshake at all.
#[test]
fn apple_greeting_with_login_none_asks_for_a_password_without_a_handshake() {
    let script = Script {
        version: VERSION_APPLE,
        security_types: vec![30],
        ..Script::new()
    };
    let server = FakeServer::start(script);
    let mut provider = VncProvider::connect(server.target(VncLogin::None));

    let deadline = Instant::now() + FRAME_DEADLINE;
    loop {
        match provider.next_frame_rgba() {
            RgbaOutcome::Frame(..) => {
                panic!("a session waiting for a password must not produce frames")
            }
            RgbaOutcome::NoFrame => {}
            other => panic!("unexpected outcome on a waiting session: {other:?}"),
        }
        if provider.is_end_of_stream() {
            break;
        }
        assert!(Instant::now() < deadline, "the password request never arrived");
        std::thread::sleep(FRAME_POLL);
    }
    let error = provider.last_error().expect("the password request must be recorded");
    match &error {
        vnc_client::VncError::PasswordRequired { host, reason } => {
            assert_eq!(host, "127.0.0.1");
            assert_eq!(reason, "the server requires a password, but none is configured");
        }
        other => panic!("expected a password request, got {other:?}"),
    }
    // No handshake happened: the peek answered before any RFB message was
    // exchanged, so the server never reached ServerInit.
    let state = server.state();
    assert!(
        !state.lock().expect("state lock").handshake_done,
        "the password request must come without a handshake"
    );
}

/// Plan R1: the Apple greeting carries both security types — ARD (30) and
/// classic VNC auth (2). A "No password" login can complete neither (the
/// ARD login needs ARD credentials), so the answer is still the
/// password request, at once and without a handshake.
#[test]
fn apple_greeting_with_ard_and_vnc_auth_login_none_asks_for_a_password() {
    let script = Script {
        version: VERSION_APPLE,
        security_types: vec![30, 2],
        ..Script::new()
    };
    let server = FakeServer::start(script);
    let mut provider = VncProvider::connect(server.target(VncLogin::None));

    let deadline = Instant::now() + FRAME_DEADLINE;
    loop {
        match provider.next_frame_rgba() {
            RgbaOutcome::Frame(..) => {
                panic!("a session waiting for a password must not produce frames")
            }
            RgbaOutcome::NoFrame => {}
            other => panic!("unexpected outcome on a waiting session: {other:?}"),
        }
        if provider.is_end_of_stream() {
            break;
        }
        assert!(Instant::now() < deadline, "the password request never arrived");
        std::thread::sleep(FRAME_POLL);
    }
    let error = provider.last_error().expect("the password request must be recorded");
    match &error {
        vnc_client::VncError::PasswordRequired { host, .. } => {
            assert_eq!(host, "127.0.0.1");
        }
        other => panic!("expected a password request, got {other:?}"),
    }
}

/// Plan R1: the Apple greeting arrives in two parts. A driver that peeks
/// it must not judge the greeting until all 12 bytes have arrived — a
/// short read is "not yet", never "not Apple" (judging it early would
/// fall into the 3.3 handshake and end in a protocol error).
#[test]
fn split_apple_greeting_is_not_judged_half_arrived() {
    let script = Script {
        version: VERSION_APPLE,
        security_types: vec![30],
        // Long enough that the driver's first peek (and several retries)
        // happen while only the first part has arrived.
        greeting_split: Some(Duration::from_millis(100)),
        ..Script::new()
    };
    let server = FakeServer::start(script);
    let mut provider = VncProvider::connect(server.target(VncLogin::None));

    let deadline = Instant::now() + FRAME_DEADLINE;
    loop {
        match provider.next_frame_rgba() {
            RgbaOutcome::Frame(..) => {
                panic!("a session waiting for a password must not produce frames")
            }
            RgbaOutcome::NoFrame => {}
            other => panic!("unexpected outcome on a waiting session: {other:?}"),
        }
        if provider.is_end_of_stream() {
            break;
        }
        assert!(Instant::now() < deadline, "the password request never arrived");
        std::thread::sleep(FRAME_POLL);
    }
    let error = provider.last_error().expect("the password request must be recorded");
    match &error {
        vnc_client::VncError::PasswordRequired { host, .. } => {
            assert_eq!(host, "127.0.0.1");
        }
        other => panic!(
            "a half-arrived Apple greeting must still be judged Apple, got {other:?}"
        ),
    }
}

/// Plan R1: a password login against a standard 3.8 host that offers only
/// the Apple login (security type 30). vnc-rs ends in its
/// unimplemented-security-type string; on a non-Apple host that alone
/// parks the feed with a clear reason instead of retrying forever or
/// showing a bare "Login refused".
#[test]
fn password_login_against_apple_only_host_parks_with_a_clear_reason() {
    let script = Script {
        security_types: vec![30],
        ..Script::new()
    };
    let server = FakeServer::start(script);
    let password = Password::new("s3cret-pw");
    let mut provider = VncProvider::connect(server.target(VncLogin::Password(password)));

    let deadline = Instant::now() + FRAME_DEADLINE;
    loop {
        match provider.next_frame_rgba() {
            RgbaOutcome::Frame(..) => panic!("a parked session must not produce frames"),
            RgbaOutcome::NoFrame => {}
            other => panic!("unexpected outcome on a parked session: {other:?}"),
        }
        if provider.is_end_of_stream() {
            break;
        }
        assert!(Instant::now() < deadline, "the parked session never ended");
        std::thread::sleep(FRAME_POLL);
    }
    let error = provider.last_error().expect("the parking error must be recorded");
    match &error {
        vnc_client::VncError::ArdLoginFailed { host, reason } => {
            assert_eq!(host, "127.0.0.1");
            assert_eq!(reason, "the host does not offer a VNC password login");
        }
        other => panic!("expected the no-VNC-password parking error, got {other:?}"),
    }
}

/// L5: a real Mac without a VNC password greets `RFB 003.889` and then
/// answers a 3.3 client with security type 30 as a u32. The library ends
/// in its `ConnectError`; the driver must park the feed with the "this
/// Mac needs the Apple Screen Sharing login" reason — not retry, and not
/// a bare refusal.
#[test]
fn password_login_against_a_mac_without_a_vnc_password_needs_apple_login() {
    let script = Script {
        version: VERSION_APPLE,
        security_types: vec![30],
        rfb33_security: true,
        ..Script::new()
    };
    let server = FakeServer::start(script);
    let password = Password::new("s3cret-pw");
    let mut provider = VncProvider::connect(server.target(VncLogin::Password(password)));

    let deadline = Instant::now() + FRAME_DEADLINE;
    loop {
        match provider.next_frame_rgba() {
            RgbaOutcome::Frame(..) => panic!("a parked session must not produce frames"),
            RgbaOutcome::NoFrame => {}
            other => panic!("unexpected outcome on a parked session: {other:?}"),
        }
        if provider.is_end_of_stream() {
            break;
        }
        assert!(Instant::now() < deadline, "the parked session never ended");
        std::thread::sleep(FRAME_POLL);
    }
    let error = provider.last_error().expect("the parking error must be recorded");
    match &error {
        vnc_client::VncError::ArdLoginFailed { host, reason } => {
            assert_eq!(host, "127.0.0.1");
            // The text of driver.rs's MAC_NEEDS_APPLE_LOGIN_REASON, a
            // private constant the test cannot name.
            assert_eq!(reason, "this Mac needs the Apple Screen Sharing login");
        }
        other => panic!("expected the Apple-login parking error, got {other:?}"),
    }
}

/// Plan R1: a Mac that says `RFB 003.889` but then speaks the real 3.3
/// handshake with classic VNC auth (the u32 2) — a Mac with a VNC password
/// set. A password login must still log in: the Apple peek must not skip
/// the handshake.
#[test]
fn password_login_against_a_mac_that_speaks_33_still_logs_in() {
    let script = Script {
        version: VERSION_APPLE,
        security_types: vec![2],
        rfb33_security: true,
        updates: vec![Update::Raw {
            x: 0,
            y: 0,
            w: 64,
            h: 48,
            pixels: pattern(64, 48),
        }],
        ..Script::new()
    };
    let server = FakeServer::start(script);
    let password = Password::new("s3cret-pw");
    let mut provider = VncProvider::connect(server.target(VncLogin::Password(password)));

    let expected = expected_frame(64, 48, &pattern(64, 48));
    wait_for_exact_frame(&mut provider, &expected)
        .expect("a Mac speaking real 3.3 VNC auth must still log in");
    assert!(provider.last_error().is_none());

    // The server really received a 16-byte auth response, and the
    // handshake ran to ServerInit.
    let state = server.state();
    let guard = state.lock().expect("state lock");
    let response = guard.auth_response.as_ref().expect("auth response");
    assert_eq!(response.len(), 16);
    assert!(guard.handshake_done);
}

/// E09-REQ-07 "Apple login" (failure mapping): the server is an ARD
/// server (`RFB 003.889`, security type 30) that refuses; the error must
/// name ARD and carry the server's reason — and never the password.
///
/// The success path needs a real macOS server (story 9.2 manual check);
/// the failure path is fully server-driven, so it belongs here.
#[test]
fn apple_login_failure_names_ard() {
    let script = Script {
        version: VERSION_APPLE,
        security_types: vec![30],
        auth_accept: false,
        auth_reason: "authentication failed",
        ..Script::new()
    };
    let server = FakeServer::start(script);
    let secret = "apple-s3cret";
    let password = Password::new(secret);
    let mut provider = VncProvider::connect(server.target(VncLogin::Apple {
        user: "ant".to_string(),
        password,
    }));

    let deadline = Instant::now() + FRAME_DEADLINE;
    loop {
        match provider.next_frame_rgba() {
            RgbaOutcome::Frame(..) => panic!("a refused ARD session must not produce frames"),
            RgbaOutcome::NoFrame => {}
            other => panic!("unexpected outcome on a refused ARD session: {other:?}"),
        }
        if provider.is_end_of_stream() {
            break;
        }
        assert!(Instant::now() < deadline, "the ARD refusal never arrived");
        std::thread::sleep(FRAME_POLL);
    }
    let error = provider.last_error().expect("the ARD refusal must be recorded");
    match &error {
        vnc_client::VncError::ArdLoginFailed { host, reason } => {
            assert_eq!(host, "127.0.0.1");
            assert_eq!(reason, "authentication failed");
        }
        other => panic!("expected an ARD failure, got {other:?}"),
    }
    let shown = format!("{error}");
    assert!(!shown.contains(secret), "the error must not carry the password");
    // Story 9.5 review O: the Debug form must not carry the password either.
    assert!(
        !format!("{error:?}").contains(secret),
        "the debug form must not carry the password"
    );
}

/// E09-REQ-07 "Port refused": nothing listens; the error is "cannot
/// reach host" — distinct from a login refusal.
#[test]
fn port_refused_is_cannot_reach_host() {
    // Grab a free port and release it again so nothing listens on it.
    let port = {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        listener.local_addr().expect("local addr").port()
    };
    let mut provider = VncProvider::connect(VncTarget {
        host: "127.0.0.1".to_string(),
        port,
        login: VncLogin::None,
        // Never used: nothing listens, so the session never starts.
        max_fps: 60,
        input: None,
    });

    let deadline = Instant::now() + FRAME_DEADLINE;
    loop {
        match provider.next_frame_rgba() {
            RgbaOutcome::Frame(..) => panic!("nothing listens; no frame can arrive"),
            RgbaOutcome::NoFrame => {}
            other => panic!("unexpected outcome with no server listening: {other:?}"),
        }
        if provider.is_end_of_stream() {
            break;
        }
        assert!(Instant::now() < deadline, "the connect failure never arrived");
        std::thread::sleep(FRAME_POLL);
    }
    let error = provider.last_error().expect("the refusal must be recorded");
    match &error {
        vnc_client::VncError::CannotReachHost { host, port: p, .. } => {
            assert_eq!(host, "127.0.0.1");
            assert_eq!(*p, port);
        }
        other => panic!("expected cannot-reach-host, got {other:?}"),
    }
    // Distinct from a login refusal: the server was never reached.
    assert!(!matches!(error, vnc_client::VncError::LoginRefused { .. }));
}

/// E09-REQ-06 "Screen too large": the server announces 7680x4320
/// (33,177,600 pixels > the 8,294,400 limit); the error says so clearly.
#[test]
fn screen_too_large_is_reported_clearly() {
    let script = Script {
        width: 7680,
        height: 4320,
        ..Script::new()
    };
    let server = FakeServer::start(script);
    let mut provider = VncProvider::connect(server.target(VncLogin::None));

    let deadline = Instant::now() + FRAME_DEADLINE;
    loop {
        match provider.next_frame_rgba() {
            RgbaOutcome::Frame(..) => panic!("an oversized screen must not produce frames"),
            RgbaOutcome::NoFrame => {}
            other => panic!("unexpected outcome on an oversized screen: {other:?}"),
        }
        if provider.is_end_of_stream() {
            break;
        }
        assert!(Instant::now() < deadline, "the size rejection never arrived");
        std::thread::sleep(FRAME_POLL);
    }
    let error = provider.last_error().expect("the size rejection must be recorded");
    assert!(
        matches!(error, vnc_client::VncError::ScreenTooLarge),
        "expected screen-too-large, got {error:?}"
    );
    let shown = format!("{error}");
    assert!(
        shown.contains("not supported"),
        "the message must say what is wrong: {shown}"
    );
    // The reworded message must name all three rejection cases (story 9.5
    // review I): zero, sides over 8192, and the pixel cap.
    assert!(
        shown.contains("8192") && shown.contains("8,294,400"),
        "the message must name the limits: {shown}"
    );
}

/// Server drops the connection after the first picture: the provider
/// must end cleanly — no hang, no spurious error — well inside a second.
#[test]
fn server_drop_ends_the_session_cleanly() {
    let pixels = pattern(64, 48);
    let script = Script {
        updates: vec![Update::Raw {
            x: 0,
            y: 0,
            w: 64,
            h: 48,
            pixels,
        }],
        close_after_updates: true,
        ..Script::new()
    };
    let server = FakeServer::start(script);
    let mut provider = VncProvider::connect(server.target(VncLogin::None));

    let expected = expected_frame(64, 48, &pattern(64, 48));
    wait_for_exact_frame(&mut provider, &expected)
        .expect("the picture must arrive before the server hangs up");

    // The server closed the connection right after the update. The driver
    // sees EOF, ends cleanly, and the provider reports end of stream
    // without an error — within one second (no hang).
    let deadline = Instant::now() + Duration::from_secs(2);
    while !provider.is_end_of_stream() {
        assert!(
            Instant::now() < deadline,
            "the provider never noticed the dropped connection"
        );
        provider.next_frame_rgba();
    }
    assert!(
        provider.last_error().is_none(),
        "a server hang-up is a clean end, got {:?}",
        provider.last_error()
    );
}

/// Newest-frame-wins: while the provider does not read, the driver keeps
/// the newest picture and swaps the unread one out; the reader ends up
/// with the latest frame, not a stale one.
#[test]
fn newest_frame_wins_while_unread() {
    let first = pattern(64, 48);
    let mut second = pattern(64, 48);
    // Make the second picture unmistakably different: invert every byte.
    for byte in &mut second {
        *byte = !*byte;
    }
    let script = Script {
        updates: vec![
            Update::Raw {
                x: 0,
                y: 0,
                w: 64,
                h: 48,
                pixels: first.clone(),
            },
            Update::Raw {
                x: 0,
                y: 0,
                w: 64,
                h: 48,
                pixels: second.clone(),
            },
        ],
        ..Script::new()
    };
    let server = FakeServer::start(script);
    let mut provider = VncProvider::connect(server.target(VncLogin::None));

    // Wait until the server has sent both updates, then give the driver
    // time to apply them and swap the channel's stale frame out.
    let state = server.state();
    assert!(
        wait_for_state(&state, FRAME_DEADLINE, |s| s.updates_sent >= 2),
        "the server never sent both updates"
    );
    std::thread::sleep(Duration::from_millis(250));

    // The FIRST frame the reader takes must be the newest picture (story
    // 9.5 review L). The old version used `wait_for_exact_frame`, which
    // skips any frame that is not the expected one — so it could not fail
    // even if a stale frame were delivered in front. `NoFrame` only means
    // "not ready yet", so keep polling until a frame actually arrives, but
    // never skip a frame that did.
    let expected_second = expected_frame(64, 48, &second);
    let start = Instant::now();
    let mut took_frame = false;
    while !took_frame {
        assert!(
            start.elapsed() < FRAME_DEADLINE,
            "no frame ever arrived for the reader to take"
        );
        match provider.next_frame_rgba() {
            RgbaOutcome::Frame(width, height, rgba) => {
                assert_eq!(width, 64);
                assert_eq!(height, 48);
                assert_eq!(
                    rgba, expected_second.rgba,
                    "the first frame taken must be the newest picture, not a stale one"
                );
                took_frame = true;
            }
            RgbaOutcome::NoFrame => std::thread::sleep(FRAME_POLL),
            other => panic!("unexpected outcome while waiting for the first frame: {other:?}"),
        }
    }
    // And no stale first picture follows afterwards.
    let first_frame = expected_frame(64, 48, &first);
    let stale = wait_for_frame(&mut provider, Duration::from_millis(300), |f| {
        f.rgba == first_frame.rgba
    });
    assert!(stale.is_none(), "a stale frame must not be delivered");
}

/// INV-1 "Drop": the provider is dropped while connected; the driver
/// thread ends within one second — observed as the server seeing EOF.
#[test]
fn provider_drop_ends_the_driver_within_one_second() {
    let pixels = pattern(64, 48);
    let script = Script {
        updates: vec![Update::Raw {
            x: 0,
            y: 0,
            w: 64,
            h: 48,
            pixels,
        }],
        ..Script::new()
    };
    let server = FakeServer::start(script);
    let mut provider = VncProvider::connect(server.target(VncLogin::None));

    let expected = expected_frame(64, 48, &pattern(64, 48));
    wait_for_exact_frame(&mut provider, &expected)
        .expect("the session must be up and picture-flowing");

    let state = server.state();
    let dropped_at = Instant::now();
    drop(provider);

    // The driver thread ends within 1 s of the drop: the runtime drops,
    // the socket closes, and the server reads EOF. The bound is INV-1's one
    // second (story 9.5 review N) — the driver watches the stop flag every
    // 100 ms, so it ends well inside this.
    let saw_eof = wait_for_state(&state, Duration::from_secs(1), |s| {
        s.closed_at.is_some()
    });
    assert!(
        saw_eof,
        "the driver thread outlived the provider by more than one second"
    );
    let guard = state.lock().expect("state lock");
    if let Some(closed_at) = guard.closed_at {
        assert!(
            closed_at >= dropped_at,
            "the connection closed before the provider was dropped"
        );
    }
}

/// Story 9.5 review A: a server that accepts the TCP connection but never
/// sends the RFB greeting must not hang the driver thread. With the provider
/// dropped mid-handshake the driver watches the stop flag and ends within
/// one second — observed as the server seeing EOF.
#[test]
fn silent_server_dropped_provider_closes_the_socket_within_one_second() {
    let script = Script {
        silent: true,
        ..Script::new()
    };
    let server = FakeServer::start(script);
    let provider = VncProvider::connect(server.target(VncLogin::None));

    // Wait until the server has accepted, so the driver is definitely inside
    // the handshake (blocked on the greeting that never comes) and not
    // merely racing the accept. Dropping before that could leave the server
    // thread blocked in `accept()` forever.
    let state = server.state();
    assert!(
        wait_for_state(&state, FRAME_DEADLINE, |s| s.accepted),
        "the server never accepted the connection"
    );

    let dropped_at = Instant::now();
    drop(provider);

    // The driver must notice the drop and close the socket within one second
    // (INV-1) — not wait out the 10 s handshake deadline.
    let saw_eof = wait_for_state(&state, Duration::from_secs(1), |s| {
        s.closed_at.is_some()
    });
    assert!(
        saw_eof,
        "the driver thread outlived the provider by more than one second during the handshake"
    );
    let guard = state.lock().expect("state lock");
    if let Some(closed_at) = guard.closed_at {
        assert!(
            closed_at >= dropped_at,
            "the connection closed before the provider was dropped"
        );
    }
}

/// Story 9.5 review A: a silent server on its own ends the session with a
/// "cannot reach host" error once the 10 s handshake deadline passes — it
/// does not hang. (Slow: this waits out the real deadline.)
#[test]
fn silent_server_alone_times_out_the_handshake() {
    let script = Script {
        silent: true,
        ..Script::new()
    };
    let server = FakeServer::start(script);
    let mut provider = VncProvider::connect(server.target(VncLogin::None));

    // The handshake deadline is 10 s; allow slack for scheduling.
    let deadline = Instant::now() + Duration::from_secs(13);
    while !provider.is_end_of_stream() {
        assert!(
            Instant::now() < deadline,
            "the silent server never ended the session"
        );
        provider.next_frame_rgba();
    }
    let error = provider
        .last_error()
        .expect("the session must end with an error");
    match &error {
        vnc_client::VncError::CannotReachHost { reason, .. } => assert!(
            reason.contains("no VNC greeting"),
            "unexpected greeting-deadline reason: {reason}"
        ),
        other => panic!("a silent server must time out as cannot-reach-host, got {other:?}"),
    }
}

/// Story 9.5 review C: a server that answers every refresh at once is no
/// longer capped at the 100 ms event wait (~10 fps). The driver paces
/// refreshes at 34 ms, so a responsive server yields ~29 frames/s; the
/// lower bound is 20.
#[test]
fn responsive_server_yields_at_least_twenty_frames_per_second() {
    let pixels = pattern(64, 48);
    // An explicit max_fps = 30 (story 9.2 review R2): enough updates to
    // outlast the one-second counting window at the driver's 33.3 ms
    // refresh pace (45 * 33.3 ms = 1.5 s).
    let updates: Vec<Update> = (0..45)
        .map(|_| Update::Raw {
            x: 0,
            y: 0,
            w: 64,
            h: 48,
            pixels: pixels.clone(),
        })
        .collect();
    let script = Script {
        updates,
        ..Script::new()
    };
    let server = FakeServer::start(script);
    let mut provider =
        VncProvider::connect(server.target_with_max_fps(VncLogin::None, 30));

    let start = Instant::now();
    let mut frames = 0usize;
    while start.elapsed() < Duration::from_secs(1) {
        match provider.next_frame_rgba() {
            RgbaOutcome::Frame(..) => frames += 1,
            RgbaOutcome::NoFrame => {}
            other => panic!("unexpected outcome while counting frames: {other:?}"),
        }
        if provider.is_end_of_stream() {
            break;
        }
    }
    assert!(
        frames >= 20,
        "a responsive server yielded only {frames} frames/s (lower bound 20)"
    );
}

/// Story 9.5 review D: one update split over two TCP writes must not be
/// handed out half-drawn. The two rectangles land 40 ms apart; the driver
/// waits for vnc-rs's `FramebufferUpdateEnd` (PR #26) before emitting.
/// A torn frame would show the left half green and the right half still red.
#[test]
fn split_raw_update_never_yields_a_torn_frame() {
    let solid = |r: u8, g: u8, b: u8, count: usize| {
        let mut px = vec![0u8; count * 4];
        for chunk in px.chunks_exact_mut(4) {
            chunk[0] = r;
            chunk[1] = g;
            chunk[2] = b;
            chunk[3] = 0;
        }
        px
    };
    let red = solid(255, 0, 0, 64 * 48);
    let left_green = solid(0, 255, 0, 32 * 48);
    let right_blue = solid(0, 0, 255, 32 * 48);

    let script = Script {
        updates: vec![
            Update::Raw {
                x: 0,
                y: 0,
                w: 64,
                h: 48,
                pixels: red.clone(),
            },
            // One FramebufferUpdate message, two rects, two writes 40 ms apart —
            // far longer than any quiet-period guess could cover.
            Update::SplitRaw {
                gap: Duration::from_millis(40),
                first: (0, 0, 32, 48, left_green),
                second: (32, 0, 32, 48, right_blue),
            },
        ],
        // Keep the connection open: `close_after_updates` closes after the
        // FIRST update, which would drop the split before it is sent. This
        // test is about batching, not about the close path (row E).
        close_after_updates: false,
        ..Script::new()
    };
    let server = FakeServer::start(script);
    let mut provider = VncProvider::connect(server.target(VncLogin::None));

    // Poll every frame from the start; do NOT pre-wait on the red picture,
    // because a wait that only accepts red would consume-and-discard the
    // split frame that lands behind it (latest-wins keeps the newest, and
    // the split is the only frame after the screen goes clean again).
    //
    // Every frame read must be whole: a torn frame has the left half green
    // but the right half still red, which means a batch ended before the
    // second rectangle landed. The split must eventually appear as one
    // fully-applied picture (left green, right blue).
    let mut saw_split = false;
    let deadline = Instant::now() + FRAME_DEADLINE;
    while Instant::now() < deadline {
        match provider.next_frame_rgba() {
            RgbaOutcome::Frame(w, h, rgba) => {
                assert_eq!((w, h), (64, 48));
                let left = [rgba[0], rgba[1], rgba[2]];
                let right = [rgba[32 * 4], rgba[32 * 4 + 1], rgba[32 * 4 + 2]];
                match (left, right) {
                    ([0, 255, 0], [0, 0, 255]) => {
                        saw_split = true;
                        break;
                    }
                    ([0, 255, 0], [255, 0, 0]) => {
                        panic!("torn frame: left half green, right half still red")
                    }
                    _ => {} // the all-red picture or another whole frame; keep polling
                }
            }
            RgbaOutcome::NoFrame => {}
            other => panic!("unexpected outcome while checking for torn frames: {other:?}"),
        }
        if provider.is_end_of_stream() {
            break;
        }
    }
    assert!(
        saw_split,
        "the split update must produce a fully-applied (untorn) frame"
    );
}

#[test]
fn zrle_rectangle_is_decoded_to_the_expected_picture() {
    // Story 9.5 review row M: one ZRLE update through `VncProvider`, checked
    // pixel for pixel. The rectangle is 130x70, so it spans six tiles with
    // partial ones on the right and bottom edges, and the pixels are a busy
    // pattern that compresses to well over 1 KiB, as a real desktop would.
    let (w, h) = (130u16, 70u16);
    let mut pixels = vec![0u8; w as usize * h as usize * 4];
    for (i, chunk) in pixels.chunks_exact_mut(4).enumerate() {
        let v = (i as u32).wrapping_mul(2_654_435_761);
        chunk[0] = v as u8;
        chunk[1] = (v >> 8) as u8;
        chunk[2] = (v >> 16) as u8;
        chunk[3] = 0;
    }
    // ZRLE: tiles of 64x64 left to right, top to bottom; each is a raw
    // subencoding tile, control byte 0x00 then 3 bytes per pixel.
    let mut stream = Vec::new();
    for ty in (0..h).step_by(64) {
        for tx in (0..w).step_by(64) {
            stream.push(0x00u8);
            for y in ty..(ty + 64).min(h) {
                for x in tx..(tx + 64).min(w) {
                    let at = (y as usize * w as usize + x as usize) * 4;
                    stream.extend_from_slice(&pixels[at..at + 3]);
                }
            }
        }
    }
    let data = zlib_compress(&stream);
    assert!(
        data.len() > 4096,
        "the test must exercise a large zlib stream, got {} bytes",
        data.len()
    );

    let script = Script {
        width: w,
        height: h,
        updates: vec![Update::Zrle { x: 0, y: 0, w, h, data }],
        ..Script::new()
    };
    let server = FakeServer::start(script);
    let mut provider = VncProvider::connect(server.target(VncLogin::None));

    let expected = expected_frame(w, h, &pixels);
    let frame = wait_for_exact_frame(&mut provider, &expected).unwrap_or_else(|| {
        panic!(
            "the ZRLE rectangle must decode to the expected picture (eos={}, err={:?})",
            provider.is_end_of_stream(),
            provider.last_error()
        )
    });
    assert_eq!((frame.width, frame.height), (w as u32, h as u32));
}

/// Story 9.2 review R: with a server that answers each request only after
/// ~100 ms (the slow-Mac case, scaled down), the driver keeps exactly one
/// request outstanding — a request follows each update's end, never a flood
/// on its own timer. Under the old free-running 34 ms timer this server
/// would have seen ~35 requests for the 10 updates; the end-driven driver
/// sends 11 at most.
#[test]
fn slow_server_sees_one_request_per_update() {
    let pixels = pattern(64, 48);
    const UPDATES: usize = 10;
    let updates: Vec<Update> = (0..UPDATES)
        .map(|_| Update::Raw {
            x: 0,
            y: 0,
            w: 64,
            h: 48,
            pixels: pixels.clone(),
        })
        .collect();
    let script = Script {
        updates,
        reply_delay: Duration::from_millis(100),
        ..Script::new()
    };
    let server = FakeServer::start(script);
    let mut provider = VncProvider::connect(server.target(VncLogin::None));

    // The first picture must arrive — the session is really live.
    let state = server.state();
    let expected = expected_frame(64, 48, &pixels);
    wait_for_exact_frame(&mut provider, &expected)
        .expect("the first picture must arrive from the slow server");

    // Let every scripted update run its course (10 * ~134 ms at the
    // driver's pace; the generous deadline keeps this off the timing
    // edge).
    let all_answered = wait_for_state(
        &state,
        Duration::from_secs(8),
        |s| s.updates_sent >= UPDATES,
    );
    assert!(
        all_answered,
        "the slow server must answer all {UPDATES} updates"
    );
    // Give the driver a moment to send the request after the last update
    // ended — far less than the 1 s keepalive, so no re-send can land in
    // the window below.
    std::thread::sleep(Duration::from_millis(200));

    let guard = state.lock().expect("state lock");
    let requests = guard.request_times.len();
    let answered = guard.updates_sent;
    // One request outstanding: every update was pulled by one request,
    // plus at most the one scheduled after the last update ended. A
    // free-running timer would have pushed dozens of requests through
    // this server.
    assert!(
        requests >= answered,
        "every update needs a request: {requests} requests for {answered} updates"
    );
    assert!(
        requests <= answered + 1,
        "the driver must keep one request outstanding, not flood: {requests} requests for {answered} updates"
    );
}

/// Story 9.2 review R + E09-REQ-06, paced per review R2: a server that
/// answers every request at once must still see at most the configured
/// rate — here an explicit max_fps = 30 — per second. The end-driven
/// schedule paces the next request at least 1/max_fps after the previous
/// one, waiting out the remainder instead of sending loose.
#[test]
fn instant_server_stays_under_thirty_requests_per_second() {
    let pixels = pattern(64, 48);
    // Enough updates to outlast the counting window at the 33.3 ms pace
    // (60 * 33.3 ms ≈ 2 s).
    let updates: Vec<Update> = (0..60)
        .map(|_| Update::Raw {
            x: 0,
            y: 0,
            w: 64,
            h: 48,
            pixels: pixels.clone(),
        })
        .collect();
    let script = Script {
        updates,
        ..Script::new()
    };
    let server = FakeServer::start(script);
    let mut provider =
        VncProvider::connect(server.target_with_max_fps(VncLogin::None, 30));

    // Let the pull run for a good second and a half, reading frames so
    // the session is exercised the way the pipeline uses it.
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(1500) {
        match provider.next_frame_rgba() {
            RgbaOutcome::Frame(..) | RgbaOutcome::NoFrame => {}
            other => panic!("unexpected outcome while pacing requests: {other:?}"),
        }
        if provider.is_end_of_stream() {
            break;
        }
    }

    let state = server.state();
    let guard = state.lock().expect("state lock");
    let times = &guard.request_times;
    assert!(
        times.len() >= 25,
        "the driver must keep pulling against an instant server: only {} requests in 1.5 s",
        times.len()
    );
    // Sliding 1 s windows: at the 33.3 ms pace the busiest window holds
    // 30; 31 leaves one jitter slot above, the same bound the still-screen
    // test uses, so a pacing regression that let the requests run loose
    // still fails.
    let worst = worst_one_second_window(times);
    assert!(
        worst <= 31,
        "update requests exceeded 30/s pacing: {worst} in the busiest second"
    );
}

/// Story 9.2 review R2: with an explicit `max_fps = 20`, an instantly
/// answered server sees at most 20 refresh requests and 20 frames per
/// second — the pull is paced at the configured display rate, not at a
/// fixed 30/s. Both bounds are one jitter slot above the cap.
#[test]
fn max_fps_20_caps_requests_and_frames_at_the_configured_rate() {
    let pixels = pattern(64, 48);
    // Enough updates to outlast the counting window at the 50 ms pace
    // (45 * 50 ms = 2.25 s).
    let updates: Vec<Update> = (0..45)
        .map(|_| Update::Raw {
            x: 0,
            y: 0,
            w: 64,
            h: 48,
            pixels: pixels.clone(),
        })
        .collect();
    let script = Script {
        updates,
        ..Script::new()
    };
    let server = FakeServer::start(script);
    let mut provider =
        VncProvider::connect(server.target_with_max_fps(VncLogin::None, 20));

    // Let the pull run for a second and a half, recording when frames
    // arrive so the frame cap is checked the way the pipeline sees it.
    let mut frame_times: Vec<Instant> = Vec::new();
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(1500) {
        match provider.next_frame_rgba() {
            RgbaOutcome::Frame(..) => frame_times.push(Instant::now()),
            RgbaOutcome::NoFrame => {}
            other => panic!("unexpected outcome while pacing requests: {other:?}"),
        }
        if provider.is_end_of_stream() {
            break;
        }
    }

    let state = server.state();
    let guard = state.lock().expect("state lock");
    let requests = guard.request_times.len();
    // The pull keeps flowing at the configured rate (20/s ≈ 30 in 1.5 s);
    // the loose lower bound only guards against a stalled pull.
    assert!(
        requests >= 15,
        "the driver must keep pulling at max_fps = 20: only {requests} requests in 1.5 s"
    );
    let worst_requests = worst_one_second_window(&guard.request_times);
    assert!(
        worst_requests <= 21,
        "refresh requests exceeded the max_fps = 20 cap: {worst_requests} in the busiest second"
    );
    let worst_frames = worst_one_second_window(&frame_times);
    assert!(
        worst_frames <= 21,
        "frames exceeded the max_fps = 20 cap: {worst_frames} in the busiest second"
    );
    assert!(
        frame_times.len() >= 10,
        "frames must flow at the configured rate: only {} in 1.5 s",
        frame_times.len()
    );
}

/// Story 9.2 review R2: with the app's default display rate
/// (`max_fps = 60`), an instantly answered server sees clearly more than
/// 30 requests in a second and a half — the pull is no longer capped at
/// the old fixed 30/s — while the busiest sliding second still stays at
/// or under the configured cap.
#[test]
fn max_fps_60_keeps_the_pull_flowing_above_thirty_per_second() {
    let pixels = pattern(64, 48);
    // Enough updates to outlast the counting window at the 16.7 ms pace
    // (120 * 16.7 ms ≈ 2 s).
    let updates: Vec<Update> = (0..120)
        .map(|_| Update::Raw {
            x: 0,
            y: 0,
            w: 64,
            h: 48,
            pixels: pixels.clone(),
        })
        .collect();
    let script = Script {
        updates,
        ..Script::new()
    };
    let server = FakeServer::start(script);
    let mut provider =
        VncProvider::connect(server.target_with_max_fps(VncLogin::None, 60));

    // Let the pull run for a second and a half, reading frames so the
    // session is exercised the way the pipeline uses it.
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(1500) {
        match provider.next_frame_rgba() {
            RgbaOutcome::Frame(..) | RgbaOutcome::NoFrame => {}
            other => panic!("unexpected outcome while pacing requests: {other:?}"),
        }
        if provider.is_end_of_stream() {
            break;
        }
    }

    let state = server.state();
    let guard = state.lock().expect("state lock");
    let times = &guard.request_times;
    // At the 60/s pace the busiest 1.5 s holds ~90 requests; the old
    // fixed 30/s cap would only reach ~45, so this lower bound clearly
    // separates the two — with slack for a loaded machine.
    assert!(
        times.len() >= 60,
        "the driver must pull above the old 30/s cap at max_fps = 60: only {} requests in 1.5 s",
        times.len()
    );
    let worst = worst_one_second_window(times);
    assert!(
        worst <= 61,
        "update requests exceeded the max_fps = 60 cap: {worst} in the busiest second"
    );
}

/// Story 9.2 review R: a server that never answers an incremental request
/// — the still-screen case, or a request lost on the wire — must not stall
/// the pull. The driver re-sends the outstanding request after the 1 s
/// keepalive, but never before it.
#[test]
fn silent_server_gets_a_re_request_after_the_keepalive() {
    // No scripted updates: the handshake completes and the server stays
    // silent about every request afterwards.
    let script = Script::new();
    let server = FakeServer::start(script);
    let provider = VncProvider::connect(server.target(VncLogin::None));

    let state = server.state();
    // The first request is vnc-rs' connect-time one; the keepalive must
    // bring a second about a second later. The generous deadline only
    // guards against a hang — the assertions below carry the timing.
    let re_requested = wait_for_state(
        &state,
        Duration::from_secs(6),
        |s| s.request_times.len() >= 2,
    );
    assert!(
        re_requested,
        "the driver must re-request after the keepalive, but the silent server saw no second request"
    );
    // One more keepalive must follow on the next second: the re-send
    // itself was not answered either.
    let third = wait_for_state(&state, Duration::from_secs(3), |s| {
        s.request_times.len() >= 3
    });
    assert!(
        third,
        "an unanswered re-request must be re-sent again after the next keepalive"
    );

    let guard = state.lock().expect("state lock");
    let times = &guard.request_times;
    // `duration_since` saturates at zero, so a reversed ordering would
    // fail the lower-bound assertion below rather than panic here.
    let first_gap = times[1].duration_since(times[0]);
    // Never before the keepalive interval (minus a slack for clock
    // granularity), and not much later than it plus the driver's event-wait
    // granularity: the re-request lands at ~1 s, not loose and not early.
    assert!(
        first_gap >= Duration::from_millis(900),
        "the re-request came too early — the keepalive must wait out its interval: {} ms",
        first_gap.as_millis()
    );
    assert!(
        first_gap <= Duration::from_millis(2000),
        "the re-request came too late — a silent server must not stall the pull: {} ms",
        first_gap.as_millis()
    );
    // The session is still healthy: no error, not at end of stream.
    assert!(!provider.is_end_of_stream());
    assert!(provider.last_error().is_none());
}

// ---------------------------------------------------------------------------
// Story 9.3 task 3: the driver-side input matrix.
//
// These tests wire a `VncInputSlot` into the target, bring the driver online,
// then send window input through the slot and assert on the KeyEvent (type 4)
// and PointerEvent (type 5) messages the fake server recorded. Every
// connection begins with the start-of-connection releases (the modifier set,
// plus the slot's held keys and, when a position was recorded, a mask-0
// pointer lift), so the helpers below fold those known releases into the
// expected sequence instead of treating them as noise.
// ---------------------------------------------------------------------------

/// The modifier keysyms every connection releases first — a copy of the
/// driver's `START_RELEASE_MODIFIERS` so the tests can account for the
/// start-of-connection releases without reaching into the crate.
const START_RELEASE_MODIFIERS: [u32; 13] = [
    0xffe1, 0xffe2, 0xffe3, 0xffe4, 0xffe5, 0xffe7, 0xffe8, 0xffe9, 0xffea, 0xffeb, 0xffec,
    0xfe03, 0xff7e,
];

/// The key events of a fresh connection's start-of-connection releases: every
/// modifier released, in order. A slot with nothing held and no recorded
/// position adds no ordinary keys and no pointer event.
fn fresh_start_releases() -> Vec<(u32, bool)> {
    START_RELEASE_MODIFIERS.iter().map(|&k| (k, false)).collect()
}

/// A target wired to `slot` at generation `gen` (story 9.3 task 3), paced at
/// the default rate. The shared `target` helpers stay view-only.
fn input_target(server: &FakeServer, slot: Arc<VncInputSlot>, gen: u64) -> VncTarget {
    VncTarget {
        host: "127.0.0.1".to_string(),
        port: server.port,
        login: VncLogin::None,
        max_fps: 60,
        input: Some((slot, gen)),
    }
}

/// Wait until the driver has logged in, sent its start-of-connection releases
/// and gone online. The first frame is the observable signal: the driver only
/// emits one after `go_online`.
fn wait_online(provider: &mut VncProvider) {
    wait_for_frame(provider, FRAME_DEADLINE, |_| true)
        .expect("the session must come up (first frame) before an input test sends anything");
}

/// Send `msgs` to the live generation, then wait until the server has recorded
/// at least `key_floor` key events and `pointer_floor` pointer events. The
/// floors let each test wait past the start-of-connection releases plus the
/// input it just sent.
fn send_and_wait(
    slot: &Arc<VncInputSlot>,
    gen: u64,
    state: &Arc<Mutex<ServerState>>,
    msgs: &[VncInput],
    key_floor: usize,
    pointer_floor: usize,
) {
    for msg in msgs {
        slot.try_send(gen, msg.clone())
            .expect("the live generation accepts window input");
    }
    let arrived = wait_for_state(state, FRAME_DEADLINE, |s| {
        s.key_events.len() >= key_floor && s.pointer_events.len() >= pointer_floor
    });
    assert!(
        arrived,
        "the server never recorded the input the window sent (key {} / {})",
        key_floor,
        pointer_floor
    );
}

/// E09-REQ-11 "Type": a key press and release reach the server as a KeyEvent
/// down then up, after the start-of-connection releases.
#[test]
fn type_press_and_release_reach_the_server() {
    let slot = Arc::new(VncInputSlot::new());
    let gen = slot.begin_connection();
    let server = FakeServer::start(Script {
        updates: vec![Update::Raw {
            x: 0,
            y: 0,
            w: 64,
            h: 48,
            pixels: pattern(64, 48),
        }],
        ..Script::new()
    });
    let mut provider = VncProvider::connect(input_target(&server, Arc::clone(&slot), gen));
    wait_online(&mut provider);

    send_and_wait(
        &slot,
        gen,
        &server.state(),
        &[
            VncInput::Key {
                keysym: 0x61,
                down: true,
            },
            VncInput::Key {
                keysym: 0x61,
                down: false,
            },
        ],
        fresh_start_releases().len() + 2,
        0,
    );

    let state = server.state();
    let guard = state.lock().expect("state lock");
    let mut expected = fresh_start_releases();
    expected.push((0x61, true));
    expected.push((0x61, false));
    assert_eq!(guard.key_events, expected);
}

/// E09-REQ-11 "Modifier": Shift down, the key, Shift up — in that order, so
/// the server applies the shift to the key it wraps.
#[test]
fn modifier_wraps_the_key() {
    const SHIFT_L: u32 = 0xffe1;
    let slot = Arc::new(VncInputSlot::new());
    let gen = slot.begin_connection();
    let server = FakeServer::start(Script {
        updates: vec![Update::Raw {
            x: 0,
            y: 0,
            w: 64,
            h: 48,
            pixels: pattern(64, 48),
        }],
        ..Script::new()
    });
    let mut provider = VncProvider::connect(input_target(&server, Arc::clone(&slot), gen));
    wait_online(&mut provider);

    send_and_wait(
        &slot,
        gen,
        &server.state(),
        &[
            VncInput::Key {
                keysym: SHIFT_L,
                down: true,
            },
            VncInput::Key {
                keysym: 0x61,
                down: true,
            },
            VncInput::Key {
                keysym: 0x61,
                down: false,
            },
            VncInput::Key {
                keysym: SHIFT_L,
                down: false,
            },
        ],
        fresh_start_releases().len() + 4,
        0,
    );

    let state = server.state();
    let guard = state.lock().expect("state lock");
    let mut expected = fresh_start_releases();
    expected.push((SHIFT_L, true));
    expected.push((0x61, true));
    expected.push((0x61, false));
    expected.push((SHIFT_L, false));
    assert_eq!(guard.key_events, expected);
}

/// Row V5: AltGr on an `apple` login. The server is an ARD server
/// (`RFB 003.889`, security type 30) that accepts the login. AltGr
/// (`ISO_Level3_Shift`, 0xfe03) means nothing to the server — it gets the
/// finished character — so its press and release never reach it; Alt goes
/// out as Meta (Option on a Mac). The `€` between them passes through.
#[test]
fn altgr_is_dropped_and_alt_becomes_meta_on_an_apple_login() {
    const ALT_GRAPH: u32 = 0xfe03;
    const EURO: u32 = 0x0100_20ac;
    const ALT_L: u32 = 0xffe9;
    const META_L: u32 = 0xffe7;
    let slot = Arc::new(VncInputSlot::new());
    let gen = slot.begin_connection();
    let server = FakeServer::start(Script {
        version: VERSION_APPLE,
        security_types: vec![30],
        updates: vec![Update::Raw {
            x: 0,
            y: 0,
            w: 64,
            h: 48,
            pixels: pattern(64, 48),
        }],
        ..Script::new()
    });
    // An Apple login with the input wiring: the driver names its modifiers
    // the way a Mac expects (keys_for_a_mac).
    let mut provider = VncProvider::connect(VncTarget {
        host: "127.0.0.1".to_string(),
        port: server.port,
        login: VncLogin::Apple {
            user: "ant".to_string(),
            password: Password::new("x"),
        },
        max_fps: 60,
        input: Some((Arc::clone(&slot), gen)),
    });
    wait_online(&mut provider);

    // AltGr down, '€' down and up, AltGr up, then Alt_L down and up.
    send_and_wait(
        &slot,
        gen,
        &server.state(),
        &[
            VncInput::Key {
                keysym: ALT_GRAPH,
                down: true,
            },
            VncInput::Key {
                keysym: EURO,
                down: true,
            },
            VncInput::Key {
                keysym: EURO,
                down: false,
            },
            VncInput::Key {
                keysym: ALT_GRAPH,
                down: false,
            },
            VncInput::Key {
                keysym: ALT_L,
                down: true,
            },
            VncInput::Key {
                keysym: ALT_L,
                down: false,
            },
        ],
        fresh_start_releases().len() + 4,
        0,
    );

    let state = server.state();
    let guard = state.lock().expect("state lock");
    // The two AltGr messages are gone; Alt_L went out as Meta_L.
    let mut expected = fresh_start_releases();
    expected.push((EURO, true));
    expected.push((EURO, false));
    expected.push((META_L, true));
    expected.push((META_L, false));
    assert_eq!(guard.key_events, expected);
}

/// E09-REQ-11 "Pointer": an absolute move is scaled to the remote screen and
/// sent with the current (empty) button mask. The 64x48 desktop scales a
/// half-window position to (32, 24), and a position at the window edge clamps
/// to the remote edge instead of wrapping. The two moves go in separate sends:
/// adjacent pointer messages in one batch coalesce to the newest, which would
/// hide the first.
#[test]
fn pointer_move_is_scaled_to_the_remote_screen() {
    let slot = Arc::new(VncInputSlot::new());
    let gen = slot.begin_connection();
    let server = FakeServer::start(Script {
        updates: vec![Update::Raw {
            x: 0,
            y: 0,
            w: 64,
            h: 48,
            pixels: pattern(64, 48),
        }],
        ..Script::new()
    });
    let mut provider = VncProvider::connect(input_target(&server, Arc::clone(&slot), gen));
    wait_online(&mut provider);

    // Half of a 128x96 window onto a 64x48 screen -> (32, 24).
    send_and_wait(
        &slot,
        gen,
        &server.state(),
        &[VncInput::Pointer {
            x: 64,
            y: 48,
            ref_w: 128,
            ref_h: 96,
        }],
        fresh_start_releases().len(),
        1,
    );
    // Past the window edge -> clamped to the remote edge (63, 47).
    send_and_wait(
        &slot,
        gen,
        &server.state(),
        &[VncInput::Pointer {
            x: 200,
            y: 200,
            ref_w: 128,
            ref_h: 96,
        }],
        fresh_start_releases().len(),
        2,
    );

    let state = server.state();
    let guard = state.lock().expect("state lock");
    // A fresh slot records no start pointer event, so only the two valid moves
    // are on the wire, each with the empty mask.
    assert_eq!(guard.pointer_events, vec![(0, 32, 24), (0, 63, 47)]);
}

/// E09-REQ-11 "Pointer" (degenerate): a move whose reference size is zero is
/// ignored — no pointer event reaches the server and the session stays healthy.
#[test]
fn degenerate_pointer_reference_size_is_ignored() {
    let slot = Arc::new(VncInputSlot::new());
    let gen = slot.begin_connection();
    let server = FakeServer::start(Script {
        updates: vec![Update::Raw {
            x: 0,
            y: 0,
            w: 64,
            h: 48,
            pixels: pattern(64, 48),
        }],
        ..Script::new()
    });
    let mut provider = VncProvider::connect(input_target(&server, Arc::clone(&slot), gen));
    wait_online(&mut provider);

    slot.try_send(gen, VncInput::Pointer {
        x: 10,
        y: 10,
        ref_w: 0,
        ref_h: 96,
    })
    .expect("the live generation accepts window input");
    // Give a (wrong) delivery a chance to arrive before asserting its absence.
    std::thread::sleep(Duration::from_millis(300));

    let state = server.state();
    let guard = state.lock().expect("state lock");
    assert!(
        guard.pointer_events.is_empty(),
        "a zero reference size must ignore the move, got {:?}",
        guard.pointer_events
    );
    assert!(!provider.is_end_of_stream());
    assert!(provider.last_error().is_none());
}

/// E09-REQ-11 "Buttons": a button report carries its RFB mask at the last
/// pointer position. Left is mask 1, right mask 4, middle mask 2 (the window
/// swaps the HID bits; the driver passes the RFB mask through).
#[test]
fn buttons_send_rfb_masks_at_the_last_pointer_position() {
    let slot = Arc::new(VncInputSlot::new());
    let gen = slot.begin_connection();
    let server = FakeServer::start(Script {
        updates: vec![Update::Raw {
            x: 0,
            y: 0,
            w: 64,
            h: 48,
            pixels: pattern(64, 48),
        }],
        ..Script::new()
    });
    let mut provider = VncProvider::connect(input_target(&server, Arc::clone(&slot), gen));
    wait_online(&mut provider);

    send_and_wait(
        &slot,
        gen,
        &server.state(),
        &[
            // Establish the last pointer position first.
            VncInput::Pointer {
                x: 32,
                y: 24,
                ref_w: 64,
                ref_h: 48,
            },
            VncInput::Buttons {
                rfb_mask: 1,
                pointer: None,
            },
            VncInput::Buttons {
                rfb_mask: 4,
                pointer: None,
            },
            VncInput::Buttons {
                rfb_mask: 2,
                pointer: None,
            },
        ],
        fresh_start_releases().len(),
        4,
    );

    let state = server.state();
    let guard = state.lock().expect("state lock");
    // The move, then each button at (32, 24) with its own mask.
    assert_eq!(
        guard.pointer_events,
        vec![(0, 32, 24), (1, 32, 24), (4, 32, 24), (2, 32, 24)]
    );
}

/// E09-REQ-11 "Wheel": RFB has no wheel message, so the driver presses and
/// releases button 4 (up) or 5 (down) once per notch, keeping the empty mask
/// between notches. On the wire an RFB pointer event carries the button
/// MASK, where bit n-1 is button n (story 9.3 review C1): button 4 is
/// 0x08 and button 5 is 0x10 — the bare numbers 4 and 5 would be the
/// right and left+right buttons.
#[test]
fn wheel_sends_rfb_masks_0x08_and_0x10_for_up_and_down() {
    let slot = Arc::new(VncInputSlot::new());
    let gen = slot.begin_connection();
    let server = FakeServer::start(Script {
        updates: vec![Update::Raw {
            x: 0,
            y: 0,
            w: 64,
            h: 48,
            pixels: pattern(64, 48),
        }],
        ..Script::new()
    });
    let mut provider = VncProvider::connect(input_target(&server, Arc::clone(&slot), gen));
    wait_online(&mut provider);

    send_and_wait(
        &slot,
        gen,
        &server.state(),
        &[
            VncInput::Pointer {
                x: 32,
                y: 24,
                ref_w: 64,
                ref_h: 48,
            },
            VncInput::Wheel { notches: 1 },
            VncInput::Wheel { notches: -1 },
        ],
        fresh_start_releases().len(),
        5,
    );

    let state = server.state();
    let guard = state.lock().expect("state lock");
    // The move, then one press+release of button 4 (mask 0x08), then one
    // of button 5 (mask 0x10).
    assert_eq!(
        guard.pointer_events,
        vec![
            (0, 32, 24),
            (8, 32, 24),
            (0, 32, 24),
            (16, 32, 24),
            (0, 32, 24),
        ]
    );
}

/// Story 9.3 review C2: a `ReleaseKeys` (the window's retry after a refused
/// release) releases the held keys but says nothing about buttons — a drag
/// in progress keeps its mask, so the stop path still lifts the button when
/// the connection ends. Before the fix the arm called `clear_held`, which
/// zeroed the mask and the lift never went out.
#[test]
fn release_keys_keeps_a_drag_mask_for_the_stop_path() {
    const CONTROL_R: u32 = 0xffe4;
    let slot = Arc::new(VncInputSlot::new());
    let gen = slot.begin_connection();
    let server = FakeServer::start(Script {
        updates: vec![Update::Raw {
            x: 0,
            y: 0,
            w: 64,
            h: 48,
            pixels: pattern(64, 48),
        }],
        ..Script::new()
    });
    let mut provider =
        VncProvider::connect(input_target(&server, Arc::clone(&slot), gen));
    wait_online(&mut provider);

    // Move, press the left button, hold a key: a drag in progress.
    send_and_wait(
        &slot,
        gen,
        &server.state(),
        &[
            VncInput::Pointer {
                x: 32,
                y: 24,
                ref_w: 64,
                ref_h: 48,
            },
            VncInput::Buttons {
                rfb_mask: 1,
                pointer: None,
            },
            VncInput::Key {
                keysym: CONTROL_R,
                down: true,
            },
        ],
        fresh_start_releases().len() + 1,
        2,
    );

    // The window's retry: release the held keys, keep the drag.
    slot.try_send(gen, VncInput::ReleaseKeys).expect("the source is online");
    // The key release lands on the server — 13 start releases plus the
    // press plus this release.
    wait_for_state(&server.state(), FRAME_DEADLINE, |s| {
        s.key_events.len() >= fresh_start_releases().len() + 2
    });
    // ...and the drag mask survives (the server having seen the release
    // proves the send completed, so the record was updated after it).
    assert_eq!(
        slot.held_state(gen).map(|(_, mask)| mask),
        Some(1),
        "ReleaseKeys must keep a drag in progress (story 9.3 review C2)"
    );

    // Switch away: the stop path still lifts the drag at the last position.
    drop(provider);
    let lifted = wait_for_state(&server.state(), FRAME_DEADLINE, |s| {
        s.pointer_events.len() >= 3 && s.pointer_events[2] == (0, 32, 24)
    });
    assert!(
        lifted,
        "the stop path must lift the drag a ReleaseKeys kept (story 9.3 review C2)"
    );
}

/// E09-REQ-12 "Drop with Ctrl held": Ctrl is held when the connection drops;
/// the next connection's FIRST messages are the modifier releases and the held
/// key's release, and only then any new input.
#[test]
fn drop_with_ctrl_held_releases_modifiers_and_held_key_first() {
    // 0xffe3 is Control_L; 0xffe4 is Control_R (review C13).
    const CONTROL_L: u32 = 0xffe3;
    let slot = Arc::new(VncInputSlot::new());
    let gen1 = slot.begin_connection();
    let server_a = FakeServer::start(Script {
        updates: vec![Update::Raw {
            x: 0,
            y: 0,
            w: 64,
            h: 48,
            pixels: pattern(64, 48),
        }],
        ..Script::new()
    });
    let mut provider_a =
        VncProvider::connect(input_target(&server_a, Arc::clone(&slot), gen1));
    wait_online(&mut provider_a);

    // Hold Ctrl down on the first connection; the slot records it as held.
    send_and_wait(
        &slot,
        gen1,
        &server_a.state(),
        &[VncInput::Key {
            keysym: CONTROL_L,
            down: true,
        }],
        fresh_start_releases().len() + 1,
        0,
    );

    // The connection drops and a new generation takes over.
    drop(provider_a);
    let gen2 = slot.begin_connection();
    let server_b = FakeServer::start(Script {
        updates: vec![Update::Raw {
            x: 0,
            y: 0,
            w: 64,
            h: 48,
            pixels: pattern(64, 48),
        }],
        ..Script::new()
    });
    let mut provider_b =
        VncProvider::connect(input_target(&server_b, Arc::clone(&slot), gen2));
    wait_online(&mut provider_b);

    // The new connection's releases are already on the wire; send one new
    // press afterwards and assert it lands only after every release.
    let mut expected = fresh_start_releases();
    // The held Ctrl is released a second time as part of the held set.
    expected.push((CONTROL_L, false));

    send_and_wait(
        &slot,
        gen2,
        &server_b.state(),
        &[VncInput::Key {
            keysym: 0x61,
            down: true,
        }],
        expected.len() + 1,
        0,
    );

    let state = server_b.state();
    let guard = state.lock().expect("state lock");
    expected.push((0x61, true));
    assert_eq!(guard.key_events, expected);
}

/// Story 9.3 review C9: the server vanishes while an ordinary key and the
/// left button are down. Nothing can be released on the dead connection, so
/// the held record must survive for the next one, which releases both.
#[test]
fn server_cut_while_held_is_released_by_the_next_connection() {
    const KEY_A: u32 = 0x61;
    let script = || Script {
        updates: vec![Update::Raw {
            x: 0,
            y: 0,
            w: 64,
            h: 48,
            pixels: pattern(64, 48),
        }],
        ..Script::new()
    };
    let slot = Arc::new(VncInputSlot::new());
    let gen1 = slot.begin_connection();
    let server_a = FakeServer::start(script());
    let mut provider_a =
        VncProvider::connect(input_target(&server_a, Arc::clone(&slot), gen1));
    wait_online(&mut provider_a);
    send_and_wait(
        &slot,
        gen1,
        &server_a.state(),
        &[
            VncInput::Key { keysym: KEY_A, down: true },
            VncInput::Pointer { x: 32, y: 24, ref_w: 64, ref_h: 48 },
            VncInput::Buttons { rfb_mask: 1, pointer: None },
        ],
        fresh_start_releases().len() + 1,
        2,
    );

    // Cut the connection from the server's side and let the driver end.
    drop(server_a);
    let start = Instant::now();
    // A zero reference size makes this a no-op probe for "still online".
    let probe = VncInput::Pointer { x: 0, y: 0, ref_w: 0, ref_h: 0 };
    while slot.try_send(gen1, probe.clone()).is_ok() {
        assert!(start.elapsed() < FRAME_DEADLINE, "the cut session never ended");
        std::thread::sleep(Duration::from_millis(10));
    }
    drop(provider_a);

    let gen2 = slot.begin_connection();
    let server_b = FakeServer::start(script());
    let mut provider_b =
        VncProvider::connect(input_target(&server_b, Arc::clone(&slot), gen2));
    wait_online(&mut provider_b);
    let state = server_b.state();
    assert!(
        wait_for_state(&state, FRAME_DEADLINE, |s| {
            s.key_events.contains(&(KEY_A, false))
                && s.pointer_events.contains(&(0, 32, 24))
        }),
        "the next connection must release the key and button held at the cut"
    );
}

/// E09-REQ-12 "Drop mid-drag": the left button is down when the connection
/// drops; the next connection lifts it with a mask-0 pointer event at the last
/// recorded position.
#[test]
fn drop_mid_drag_lifts_the_button_at_the_last_position() {
    let slot = Arc::new(VncInputSlot::new());
    let gen1 = slot.begin_connection();
    let server_a = FakeServer::start(Script {
        updates: vec![Update::Raw {
            x: 0,
            y: 0,
            w: 64,
            h: 48,
            pixels: pattern(64, 48),
        }],
        ..Script::new()
    });
    let mut provider_a =
        VncProvider::connect(input_target(&server_a, Arc::clone(&slot), gen1));
    wait_online(&mut provider_a);

    // Move, then press the left button: the slot records the position and a
    // non-zero mask.
    send_and_wait(
        &slot,
        gen1,
        &server_a.state(),
        &[
            VncInput::Pointer {
                x: 32,
                y: 24,
                ref_w: 64,
                ref_h: 48,
            },
            VncInput::Buttons {
                rfb_mask: 1,
                pointer: None,
            },
        ],
        fresh_start_releases().len(),
        2,
    );

    drop(provider_a);
    let gen2 = slot.begin_connection();
    let server_b = FakeServer::start(Script {
        updates: vec![Update::Raw {
            x: 0,
            y: 0,
            w: 64,
            h: 48,
            pixels: pattern(64, 48),
        }],
        ..Script::new()
    });
    let mut provider_b =
        VncProvider::connect(input_target(&server_b, Arc::clone(&slot), gen2));
    wait_online(&mut provider_b);

    // The new connection lifts the button at the last position (32, 24) with
    // mask 0, on top of the modifier releases.
    let lifted = wait_for_state(&server_b.state(), FRAME_DEADLINE, |s| {
        s.pointer_events.contains(&(0, 32, 24))
    });
    assert!(
        lifted,
        "the new connection must lift the dragged button at its last position"
    );

    let state = server_b.state();
    let guard = state.lock().expect("state lock");
    // A fresh drag lift: exactly one pointer event, mask 0 at (32, 24).
    assert_eq!(guard.pointer_events, vec![(0, 32, 24)]);
    // Only the modifier releases went out as keys — nothing was held.
    assert_eq!(guard.key_events, fresh_start_releases());
}

/// INV-2 "Stale driver": a newer connection goes online, then the old driver
/// ends. The new connection stays online and keeps taking input; the old
/// driver's generation is stale, so its slot calls cannot end the new one.
#[test]
fn stale_driver_after_new_go_online_stays_view_only() {
    let slot = Arc::new(VncInputSlot::new());
    let gen1 = slot.begin_connection();
    let server_a = FakeServer::start(Script {
        updates: vec![Update::Raw {
            x: 0,
            y: 0,
            w: 64,
            h: 48,
            pixels: pattern(64, 48),
        }],
        ..Script::new()
    });
    let mut provider_a =
        VncProvider::connect(input_target(&server_a, Arc::clone(&slot), gen1));
    wait_online(&mut provider_a);

    // A newer generation supersedes the first; it goes online on its own
    // connection.
    let gen2 = slot.begin_connection();
    let server_b = FakeServer::start(Script {
        updates: vec![Update::Raw {
            x: 0,
            y: 0,
            w: 64,
            h: 48,
            pixels: pattern(64, 48),
        }],
        ..Script::new()
    });
    let mut provider_b =
        VncProvider::connect(input_target(&server_b, Arc::clone(&slot), gen2));
    wait_online(&mut provider_b);

    // The old driver ends now (its generation is already stale).
    drop(provider_a);
    // Give the old driver a moment to run its (no-op) end path.
    std::thread::sleep(Duration::from_millis(300));

    // The new connection is still online and still takes input.
    assert!(
        slot.held_state(gen2).is_some(),
        "the stale driver's end must not close the new generation"
    );
    send_and_wait(
        &slot,
        gen2,
        &server_b.state(),
        &[VncInput::Key {
            keysym: 0x61,
            down: true,
        }],
        fresh_start_releases().len() + 1,
        0,
    );
    let state = server_b.state();
    let guard = state.lock().expect("state lock");
    assert!(guard.key_events.contains(&(0x61, true)));
}

/// INV-2 "Old input after reconnect": presses sent on a connection that then
/// drops never reach the next connection. The new channel is fresh, so anything
/// still queued on the old generation is discarded rather than delivered.
#[test]
fn presses_queued_before_a_drop_never_reach_the_next_connection() {
    // Distinctive, non-modifier keysyms: none of them is part of the
    // start-of-connection releases, so any of them on the new connection would
    // be a leak.
    let burst_keys = [0x100u32, 0x101, 0x102, 0x103, 0x104];
    let slot = Arc::new(VncInputSlot::new());
    let gen1 = slot.begin_connection();
    let server_a = FakeServer::start(Script {
        updates: vec![Update::Raw {
            x: 0,
            y: 0,
            w: 64,
            h: 48,
            pixels: pattern(64, 48),
        }],
        ..Script::new()
    });
    let mut provider_a =
        VncProvider::connect(input_target(&server_a, Arc::clone(&slot), gen1));
    wait_online(&mut provider_a);

    // Queue a burst of presses on the first connection, then drop it before
    // the driver can necessarily drain them.
    let burst: Vec<VncInput> = burst_keys
        .iter()
        .map(|&k| VncInput::Key {
            keysym: k,
            down: true,
        })
        .collect();
    for msg in &burst {
        let _ = slot.try_send(gen1, msg.clone());
    }
    drop(provider_a);

    let gen2 = slot.begin_connection();
    let server_b = FakeServer::start(Script {
        updates: vec![Update::Raw {
            x: 0,
            y: 0,
            w: 64,
            h: 48,
            pixels: pattern(64, 48),
        }],
        ..Script::new()
    });
    let mut provider_b =
        VncProvider::connect(input_target(&server_b, Arc::clone(&slot), gen2));
    wait_online(&mut provider_b);
    // Let any (incorrect) delivery have a chance to arrive before asserting.
    std::thread::sleep(Duration::from_millis(300));

    let state = server_b.state();
    let guard = state.lock().expect("state lock");
    for &k in &burst_keys {
        assert!(
            !guard.key_events.iter().any(|&(keysym, down)| keysym == k && down),
            "a press queued on the dropped connection leaked to the new one: {k:#x}"
        );
    }
    // The new connection only sent its own start-of-connection releases.
    assert_eq!(guard.key_events, fresh_start_releases());
}

/// E09-REQ-12 "Switch away": a source with Ctrl and the left button held is
/// stopped (the provider is dropped). Its driver sends the held key's release
/// and a mask-0 pointer lift before closing, within the stop bound.
#[test]
fn switch_away_stop_releases_the_held_set() {
    // 0xffe3 is Control_L; 0xffe4 is Control_R (review C13).
    const CONTROL_L: u32 = 0xffe3;
    let slot = Arc::new(VncInputSlot::new());
    let gen1 = slot.begin_connection();
    let server = FakeServer::start(Script {
        updates: vec![Update::Raw {
            x: 0,
            y: 0,
            w: 64,
            h: 48,
            pixels: pattern(64, 48),
        }],
        ..Script::new()
    });
    let mut provider =
        VncProvider::connect(input_target(&server, Arc::clone(&slot), gen1));
    wait_online(&mut provider);

    // Hold Ctrl and the left button, with a recorded pointer position.
    send_and_wait(
        &slot,
        gen1,
        &server.state(),
        &[
            VncInput::Pointer {
                x: 32,
                y: 24,
                ref_w: 64,
                ref_h: 48,
            },
            VncInput::Buttons {
                rfb_mask: 1,
                pointer: None,
            },
            VncInput::Key {
                keysym: CONTROL_L,
                down: true,
            },
        ],
        fresh_start_releases().len() + 1,
        2,
    );

    // Switch away: stopping the driver must release the held key and lift the
    // button before it closes. Count only events after this point: the start
    // releases already hold the same entries (review C13).
    let state = server.state();
    let (keys_before, pointers_before) = {
        let s = state.lock().expect("state lock");
        (s.key_events.len(), s.pointer_events.len())
    };
    drop(provider);

    let released = wait_for_state(&state, Duration::from_secs(2), |s| {
        s.key_events[keys_before..].contains(&(CONTROL_L, false))
            && s.pointer_events[pointers_before..].contains(&(0, 32, 24))
    });
    assert!(
        released,
        "the stopped driver must release the held Ctrl and lift the button before closing"
    );

    // The stop path keeps the held record: its releases are only queued, so
    // on a dying link they may never arrive. The next connection's start
    // releases send them again (a repeated release is harmless).
    assert_eq!(
        slot.held_state(gen1),
        Some((vec![CONTROL_L], 1)),
        "the stop path must keep the held record for the next connection"
    );
}
