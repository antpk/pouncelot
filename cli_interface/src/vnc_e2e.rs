//! End-to-end VNC capture test (story 9.2, task 5).
//!
//! A config with a `vnc:` source pointed at an in-process fake RFB server
//! must produce frames through the real capture path:
//! `create_capture_for_feed` → `VideoCapture` → `capture_and_split_planes`
//! — the same calls the capture thread makes.
//!
//! The fake server is a minimal no-auth subset of
//! `vnc_client/tests/fake_server.rs` (which stays the full matrix). Wire
//! facts, checked there against the vnc-rs 0.6.1 sources:
//! - version exchange: 12 bytes each way; `RFB 003.008\n` negotiates 3.8;
//! - security list: `u8 count` + type bytes; type 1 (None) still carries
//!   a `u32` security result on 3.8;
//! - ServerInit: `u16 w`, `u16 h`, 16-byte pixel format, `u32 name length`;
//!   the client (which set `PixelFormat::rgba()`) then sends its own
//!   SetPixelFormat (20 bytes) and SetEncodings before the first
//!   FramebufferUpdateRequest;
//! - raw rectangles carry `w*h*4` bytes in the negotiated RGBA order; the
//!   driver forces the padding alpha byte to 255, so the server may send 0.

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread::JoinHandle;
    use std::time::{Duration, Instant};

    use core_pipeline::CaptureOutcome;
    use std::sync::atomic::{AtomicU64, AtomicUsize};
    use remote_input::{RemoteInput, InputRegistry};
    use crate::driver_feed::{DriverErrorHandle, TEST_SETTINGS_FOLDER};

    /// The standard RFB 3.8 version string.
    const VERSION: &[u8; 12] = b"RFB 003.008\n";
    /// Raw encoding number on the wire (vnc-rs `VncEncoding::Raw`).
    const ENC_RAW: u32 = 0;
    /// The 16-byte challenge a VNC-auth server sends. The content does
    /// not matter: the client's response is never checked (see [`Auth`]).
    const AUTH_CHALLENGE: [u8; 16] = [0u8; 16];
    /// The reason string a refused VNC auth carries — 3.8 carries one and
    /// the driver maps a non-internal reason to `LoginRefused`.
    const AUTH_DENIAL: &str = "access denied";

    /// The authentication a connection must pass.
    #[derive(Clone)]
    enum Auth {
        /// Offer security type 1 (None): no credentials on the wire.
        None,
        /// Offer security type 2 (VncAuth): the server sends a challenge,
        /// reads the client's response and accepts or refuses per the
        /// shared flag. The response itself is never checked — the test
        /// controls the flag between connections, which is what a "wrong
        /// password first, right password after" story needs.
        VncAuth { accept: Arc<AtomicBool> },
    }

    /// How long the test waits for the first frame before failing. The
    /// driver paces frames at 60/s and refreshes at 30/s on a local
    /// connection, so anything past a couple of seconds is a hang.
    const FRAME_DEADLINE: Duration = Duration::from_secs(10);
    /// Poll interval of the frame-waiting loop.
    const FRAME_POLL: Duration = Duration::from_millis(20);

    // ------------------------------------------------------------------
    // The fake server
    // ------------------------------------------------------------------

    /// An input message the driver sent to the server (story 9.3): the
    /// wire fact behind "everything was released".
    #[derive(Debug, Clone, PartialEq, Eq)]
    enum ServerInput {
        /// A KeyEvent: the X11 keysym and the down flag (RFB bit 0).
        Key { keysym: u32, down: bool },
        /// A PointerEvent: the RFB button mask and position.
        Pointer { mask: u8, x: u16, y: u16 },
    }

    /// State every connection of a [`FakeServer`] shares: the auth
    /// script, the test-observation counters and the recorded input.
    struct ServerShared {
        auth: Auth,
        shutdown: AtomicBool,
        /// Connections that completed the security handshake.
        connections: AtomicUsize,
        /// Connections refused at VNC auth.
        refusals: AtomicUsize,
        /// Every input message the driver sent, in order (story 9.3).
        inputs: Mutex<Vec<ServerInput>>,
    }

    /// A running minimal RFB server. Dropping it stops the thread and
    /// closes the listener; the connection thread ends on its own once
    /// the shutdown flag is set.
    struct FakeServer {
        port: u16,
        shared: Arc<ServerShared>,
        handle: Option<JoinHandle<()>>,
    }

    impl FakeServer {
        /// Bind 127.0.0.1:0 and serve connections: no auth,
        /// `width`x`height`, one full-screen raw update (`pixels`,
        /// `w*h*4` RGBA bytes) answered to every update request.
        fn start(width: u16, height: u16, pixels: Vec<u8>) -> Self {
            Self::start_inner(width, height, pixels, Auth::None)
        }

        /// Story 9.2 review P: the same server with a scripted
        /// authentication — every connection is served until shutdown.
        fn start_with_auth(width: u16, height: u16, pixels: Vec<u8>, auth: Auth) -> Self {
            Self::start_inner(width, height, pixels, auth)
        }

        fn start_inner(width: u16, height: u16, pixels: Vec<u8>, auth: Auth) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
            let port = listener.local_addr().expect("local addr").port();
            // Shared by every connection thread (story 9.3): each needs
            // the picture, and a thread must not borrow the accept loop's
            // environment.
            let pixels = Arc::new(pixels);
            let shared = Arc::new(ServerShared {
                auth,
                shutdown: AtomicBool::new(false),
                connections: AtomicUsize::new(0),
                refusals: AtomicUsize::new(0),
                inputs: Mutex::new(Vec::new()),
            });
            // Non-blocking accepts: the shutdown flag ends the loop even
            // while the thread waits for the next connection.
            listener.set_nonblocking(true).expect("non-blocking listener");
            let thread_shared = Arc::clone(&shared);
            let handle = std::thread::spawn(move || {
                // A client that hangs up ends its connection with a
                // return, never a panic: a panicking server thread would
                // turn every test failure into a hang.
                loop {
                    if thread_shared.shutdown.load(Ordering::Relaxed) {
                        return;
                    }
                    match listener.accept() {
                        Ok((stream, _)) => {
                            // On Windows it inherits the listener's
                            // non-blocking mode.
                            stream.set_nonblocking(false).expect("blocking stream");
                            // One thread per connection (story 9.3): a
                            // real VNC server serves several clients at
                            // once, and the stale-driver test needs a
                            // second connection while the first is still
                            // open. Each thread ends on the client's
                            // hang-up, on EOF, or on the shutdown flag.
                            let shared = Arc::clone(&thread_shared);
                            let pixels = Arc::clone(&pixels);
                            std::thread::spawn(move || {
                                serve_connection(stream, width, height, pixels.as_slice(), &shared);
                            });
                        }
                        Err(e) if is_timeout(&e) => {
                            std::thread::sleep(Duration::from_millis(10));
                        }
                        Err(_) => return,
                    }
                }
            });
            Self {
                port,
                shared,
                handle: Some(handle),
            }
        }

        /// Connections that completed the security handshake.
        fn connections(&self) -> usize {
            self.shared.connections.load(Ordering::Relaxed)
        }

        /// Connections refused at VNC auth.
        fn refusals(&self) -> usize {
            self.shared.refusals.load(Ordering::Relaxed)
        }

        /// Every input message the driver has sent so far, in order
        /// (story 9.3). A poisoned lock only means a test panicked
        /// earlier; the recorded messages are still readable.
        fn inputs(&self) -> Vec<ServerInput> {
            self.shared
                .inputs
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
        }
    }

    impl Drop for FakeServer {
        fn drop(&mut self) {
            self.shared.shutdown.store(true, Ordering::Relaxed);
            if let Some(handle) = self.handle.take() {
                // The connection thread polls the shutdown flag between
                // reads; a client that never disconnects is waited out
                // here rather than leaking a thread into the next test.
                let _ = handle.join();
            }
        }
    }

    /// The deterministic picture pattern (same as the full fake server):
    /// pixel (x, y) is `[x, y, x + y, 0]` — alpha 0 on the wire because
    /// real servers send 0 in the padding byte and the driver forces it
    /// to 255.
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

    /// The 16-byte pixel format announced in ServerInit: 32bpp true
    /// colour, little endian, RGBA shifts — the layout the driver
    /// negotiates.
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

    /// Serve one connection: the handshake for the shared auth script,
    /// then one full-screen raw update per update request until the
    /// client hangs up or the server is shut down.
    fn serve_connection(
        stream: TcpStream,
        width: u16,
        height: u16,
        pixels: &[u8],
        shared: &ServerShared,
    ) {
        let mut stream = stream;
        // A read timeout keeps the shutdown flag responsive while the
        // client is idle.
        stream.set_nodelay(true).ok();
        stream.set_read_timeout(Some(Duration::from_millis(100))).ok();

        // --- version exchange ---
        if stream.write_all(VERSION).is_err() || read_full(&mut stream, &mut [0u8; 12]).is_err() {
            return;
        }
        // --- security types ---
        match &shared.auth {
            Auth::None => {
                // Offer None (1) only.
                if stream.write_all(&[1, 1]).is_err() || read_u8(&mut stream).is_err() {
                    return;
                }
                // None on 3.8 still carries a security result word.
                if write_u32(&mut stream, 0).is_err() {
                    return;
                }
            }
            Auth::VncAuth { accept } => {
                // Offer VncAuth (2) only.
                if stream.write_all(&[1, 2]).is_err() || read_u8(&mut stream).is_err() {
                    return;
                }
                // Challenge, the client's response (never checked — the
                // test controls `accept`), then the result word.
                if stream.write_all(&AUTH_CHALLENGE).is_err() {
                    return;
                }
                if read_full(&mut stream, &mut [0u8; 16]).is_err() {
                    return;
                }
                if accept.load(Ordering::Relaxed) {
                    if write_u32(&mut stream, 0).is_err() {
                        return;
                    }
                } else {
                    // Refusal: the result word 1, then the reason string
                    // (3.8 carries it), then close — the driver maps the
                    // reason to `LoginRefused`.
                    if write_u32(&mut stream, 1).is_err()
                        || write_u32(&mut stream, AUTH_DENIAL.len() as u32).is_err()
                        || stream.write_all(AUTH_DENIAL.as_bytes()).is_err()
                    {
                        return;
                    }
                    shared.refusals.fetch_add(1, Ordering::Relaxed);
                    return;
                }
            }
        }
        shared.connections.fetch_add(1, Ordering::Relaxed);
        // --- shared flag ---
        if read_u8(&mut stream).is_err() {
            return;
        }
        // --- ServerInit ---
        if write_u16(&mut stream, width).is_err()
            || write_u16(&mut stream, height).is_err()
            || stream.write_all(&server_pixel_format()).is_err()
            || write_u32(&mut stream, 0).is_err() // desktop name: empty
        {
            return;
        }
        // --- client SetPixelFormat (the driver sets its own: 20 bytes) ---
        if read_full(&mut stream, &mut [0u8; 20]).is_err() {
            return;
        }
        // --- client SetEncodings ---
        let msg_type = match read_u8(&mut stream) {
            Ok(byte) => byte,
            Err(_) => return,
        };
        if msg_type != 2 {
            return;
        }
        if read_u8(&mut stream).is_err() {
            return; // padding
        }
        let count = match read_u16(&mut stream) {
            Ok(count) => count,
            Err(_) => return,
        };
        if read_full(&mut stream, &mut vec![0u8; usize::from(count) * 4]).is_err() {
            return;
        }

        // --- update request loop ---
        loop {
            if shared.shutdown.load(Ordering::Relaxed) {
                return;
            }
            let msg_type = match read_u8(&mut stream) {
                Ok(byte) => byte,
                Err(e) => {
                    // A read timeout is not a failure while the client
                    // is idle; anything else ends the conversation.
                    if is_timeout(&e) {
                        continue;
                    }
                    return;
                }
            };
            match msg_type {
                3 => {
                    // FramebufferUpdateRequest: incremental flag +
                    // rectangle. Answer with the full picture, raw: message
                    // header (type 0, padding, one rectangle), the
                    // rectangle, then the pixels.
                    if read_full(&mut stream, &mut [0u8; 9]).is_err() {
                        return;
                    }
                    let mut update = Vec::with_capacity(16 + pixels.len());
                    update.extend_from_slice(&[0, 0, 0, 1]);
                    update.extend_from_slice(&0u16.to_be_bytes()); // x
                    update.extend_from_slice(&0u16.to_be_bytes()); // y
                    update.extend_from_slice(&width.to_be_bytes());
                    update.extend_from_slice(&height.to_be_bytes());
                    update.extend_from_slice(&ENC_RAW.to_be_bytes());
                    update.extend_from_slice(pixels);
                    if stream.write_all(&update).is_err() {
                        return;
                    }
                }
                // Story 9.3: the driver's input messages. Record and keep
                // the conversation going — a server does not hang up on
                // input.
                4 => {
                    // KeyEvent: down-flag u8 + 2 padding bytes + key u32.
                    let mut body = [0u8; 7];
                    if read_full(&mut stream, &mut body).is_err() {
                        return;
                    }
                    let down = body[0] == 1;
                    let keysym =
                        u32::from_be_bytes([body[3], body[4], body[5], body[6]]);
                    shared
                        .inputs
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push(ServerInput::Key { keysym, down });
                }
                5 => {
                    // PointerEvent: button-mask u8 + x u16 + y u16.
                    let mut body = [0u8; 5];
                    if read_full(&mut stream, &mut body).is_err() {
                        return;
                    }
                    let mask = body[0];
                    let x = u16::from_be_bytes([body[1], body[2]]);
                    let y = u16::from_be_bytes([body[3], body[4]]);
                    shared
                        .inputs
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push(ServerInput::Pointer { mask, x, y });
                }
                // EOF (0) or anything else ends the conversation.
                _ => return,
            }
        }
    }

    fn write_u16(stream: &mut TcpStream, value: u16) -> std::io::Result<()> {
        stream.write_all(&value.to_be_bytes())
    }

    fn write_u32(stream: &mut TcpStream, value: u32) -> std::io::Result<()> {
        stream.write_all(&value.to_be_bytes())
    }

    fn read_u8(stream: &mut TcpStream) -> std::io::Result<u8> {
        let mut byte = [0u8; 1];
        read_full(stream, &mut byte)?;
        Ok(byte[0])
    }

    fn read_u16(stream: &mut TcpStream) -> std::io::Result<u16> {
        let mut bytes = [0u8; 2];
        read_full(stream, &mut bytes)?;
        Ok(u16::from_be_bytes(bytes))
    }

    fn read_full(stream: &mut TcpStream, buf: &mut [u8]) -> std::io::Result<()> {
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
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    fn is_timeout(e: &std::io::Error) -> bool {
        matches!(
            e.kind(),
            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
        )
    }

    // ------------------------------------------------------------------
    // The end-to-end test
    // ------------------------------------------------------------------

    /// Story 9.2 task 5: a config with a `vnc:` source pointed at the
    /// fake server produces frames through the real capture path.
    ///
    /// The config is written as YAML and parsed through device_manager's
    /// loader (story 9.2 review N), so the test also covers the
    /// parse-and-validate path the app takes at startup. What it proves
    /// is the wiring story 9.2 adds — a `vnc:` source goes through
    /// `create_capture_for_feed` (the same call the capture thread
    /// makes), the provider starts through the secret-store login
    /// decision, and `capture_and_split_planes` hands out the server's
    /// picture as an RGBA frame.
    #[test]
    fn vnc_config_source_feeds_frames_through_the_capture_path() {
        // 1. The fake server: no auth, 64x48, one known picture.
        let pixels = pattern(64, 48);
        let server = FakeServer::start(64, 48, pixels.clone());

        // 2. A config with one `vnc:` source, parsed from YAML through
        //    device_manager's loader. The device carries no `id`: a
        //    `none` login never touches the secret store, so the test
        //    needs no keyring — and the login decision is still the real
        //    one (`driver_feed::login_outcome`).
        let yaml = format!(
            "devices:\n  - name: Fake VNC\n    vnc:\n      host: 127.0.0.1\n      port: {}\n      login: none\n",
            server.port
        );
        let config_file = tempfile::NamedTempFile::new().expect("temp config file");
        std::fs::write(config_file.path(), &yaml).expect("write temp config");
        let config = device_manager::load_config(
            config_file.path().to_str().expect("temp config path is utf-8"),
        )
        .expect("the YAML config must load and validate");
        assert_eq!(config.devices.len(), 1, "the YAML holds exactly one device");

        // 3. Through the capture path the app itself uses. A None proxy
        //    is the poison-free "no window" case: publishing is a no-op.
        let proxy = Arc::new(Mutex::new(None));
        let (status_tx, _status_rx) = crossbeam::channel::unbounded();
        let mut network_feed = None;
        let mut vnc_error = None;
        let app_overrides = HashMap::new();
        let mut park_reconnect = false;
        // Story 9.2 review A: the capture thread's VNC liveness flag —
        // installing a live VNC provider must set it, or the gates read
        // the feed as dead.
        let mut vnc_session_live = false;
        let vnc_registry = InputRegistry::new();
        let crate::ClaimedCapture {
            mut capture,
            claim,
        } = crate::create_capture_for_feed(
            &config,
            0,
            &mut network_feed,
            &vnc_registry,
            &mut vnc_error,
            &status_tx,
            &proxy,
            &app_overrides,
            &mut park_reconnect,
            &mut vnc_session_live,
            #[cfg(feature = "telemetry")]
            Arc::new(Mutex::new(core_pipeline::telemetry::LatencyLogger::new())),
        )
        .expect("a live VNC source must start");
        assert!(claim.is_none(), "a network feed never takes a device claim");
        assert!(!park_reconnect, "a live source must not park the reconnect");
        assert!(
            vnc_session_live,
            "a live VNC provider must set the session-liveness flag"
        );
        assert!(
            network_feed.is_none(),
            "the VNC feed must not start a GameStream session"
        );
        // Plan Change Log C1: the error handle outlives the boxed
        // provider — it was taken before the provider moved into the
        // capture, so the capture loop can still read why a session ends.
        assert!(
            vnc_error.is_some(),
            "the VNC error handle must be taken at start"
        );

        // 4. Poll the same call the capture loop makes until the frame
        //    arrives: the server's pattern, alpha forced to 255, in the
        //    Y slot with an empty UV plane (the RGBA marker).
        let mut expected = pixels;
        for alpha in expected.chunks_exact_mut(4) {
            alpha[3] = 255;
        }
        let deadline = Instant::now() + FRAME_DEADLINE;
        let (width, height, y_plane, uv_plane) = loop {
            match core_pipeline::capture_and_split_planes(&mut capture) {
                Ok(CaptureOutcome::Frame(width, height, y_plane, uv_plane)) => {
                    break (width, height, y_plane, uv_plane);
                }
                Ok(CaptureOutcome::NoFrameYet) => {}
                Ok(CaptureOutcome::EndOfStream) => {
                    panic!("the fake server is still up — the session must not end");
                }
                Err(e) => panic!("capture failed: {e}"),
            }
            assert!(
                Instant::now() < deadline,
                "the fake server's picture never arrived through the capture path"
            );
            std::thread::sleep(FRAME_POLL);
        };
        assert_eq!((width, height), (64, 48), "the frame is the server's desktop");
        assert!(uv_plane.is_empty(), "an empty UV plane marks the RGBA payload");
        assert_eq!(y_plane, expected, "the frame is exactly the server's picture");

        // 5. Teardown: dropping the capture ends the session (the
        //    provider's drop stops the driver thread); the server thread
        //    ends on the client's hang-up or the shutdown flag. Drop the
        //    server after the capture so the hang-up is seen first.
        drop(capture);
        drop(vnc_error);
        drop(server);
    }

    // ------------------------------------------------------------------
    // Story 9.2 review P: the password-save retry at capture-loop level
    // ------------------------------------------------------------------

    /// The variables that move the settings folder: the first on Linux, the
    /// second elsewhere.
    const FOLDER_VARS: [&str; 2] = ["XDG_CONFIG_HOME", "POUNCELOT_HOME"];

    /// Restores [`FOLDER_VARS`] when the test ends (even on panic): the
    /// file secret store resolves through them, and the variables are
    /// process-wide (tests run single-threaded).
    struct XdgGuard {
        saved: [Option<std::ffi::OsString>; 2],
    }

    impl XdgGuard {
        /// Point the settings folder at `dir` for the duration.
        fn set(dir: &std::path::Path) -> Self {
            let saved = FOLDER_VARS.map(|name| std::env::var_os(name));
            for name in FOLDER_VARS {
                std::env::set_var(name, dir);
            }
            TEST_SETTINGS_FOLDER.store(true, Ordering::SeqCst);
            Self { saved }
        }
    }

    impl Drop for XdgGuard {
        fn drop(&mut self) {
            TEST_SETTINGS_FOLDER.store(false, Ordering::SeqCst);
            for (name, saved) in FOLDER_VARS.iter().zip(&self.saved) {
                match saved {
                    Some(value) => std::env::set_var(name, value),
                    None => std::env::remove_var(name),
                }
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_file_store_is_empty_until_the_settings_folder_is_moved() {
        use pouncelot_config::SecretStoreKind::File;
        let load = || crate::driver_feed::load_stored_password(File, "review-11").expect("load");
        let xdg = tempfile::TempDir::new().expect("temp xdg dir");
        let _xdg_guard = XdgGuard::set(xdg.path());
        device_manager::SecretStore::new(File)
            .and_then(|store| store.save("review-11", &device_manager::Password::new("secret")))
            .expect("save");
        assert!(load().is_some());
        TEST_SETTINGS_FOLDER.store(false, Ordering::SeqCst);
        assert!(load().is_none(), "a folder no test moved is out of reach");
    }

    /// Start a capture thread with the real (non-mock) VNC path for
    /// `devices` — the same wiring main.rs's capture-thread tests use,
    /// minus the mock switch, and with the file secret store configured
    /// (the tests resolve it through `$XDG_CONFIG_HOME`).
    fn spawn_vnc_capture_thread(
        devices: Vec<device_manager::ConfigDevice>,
    ) -> (
        std::thread::JoinHandle<()>,
        crossbeam::channel::Sender<windowing::live_apply::CaptureCommand>,
        crossbeam::channel::Receiver<windowing::IncomingFrame>,
        Arc<AtomicBool>,
        Arc<InputRegistry>,
    ) {
        let _ = env_logger::Builder::from_default_env().try_init();
        // The mock switch must be off: these tests drive the real VNC
        // path. (Tests run single-threaded; other tests that use the
        // mock set or remove the variable themselves.)
        std::env::remove_var("POUNCELOT_MOCK");
        let shutdown = Arc::new(AtomicBool::new(false));
        let drop_counter = Arc::new(AtomicU64::new(0));
        let (frame_tx, frame_rx) = crossbeam::channel::bounded::<windowing::IncomingFrame>(2);
        let (cmd_tx, feed_switch_rx) =
            crossbeam::channel::bounded::<windowing::live_apply::CaptureCommand>(16);
        let (_app_switch_tx, app_switch_rx) = crossbeam::channel::bounded(1);
        let (status_tx, status_rx) =
            crossbeam::channel::bounded::<gamestream_client::SessionEvent>(1);
        let app_config = device_manager::AppConfig {
            devices,
            // The password lives in the file store under the test's
            // $XDG_CONFIG_HOME — never the real keyring or config dir.
            secrets: pouncelot_config::SecretsConfig {
                store: pouncelot_config::SecretStoreKind::File,
            },
            ..Default::default()
        };
        let redraw_holder: Arc<Mutex<Option<winit::event_loop::EventLoopProxy<windowing::WindowCommand>>>> =
            Arc::new(Mutex::new(None));
        #[cfg(feature = "audio")]
        let audio_pipeline: Arc<std::sync::Mutex<core_pipeline::audio::AudioPipeline>> =
            Arc::new(std::sync::Mutex::new(
                core_pipeline::audio::AudioPipeline::new(core_pipeline::audio::AudioConfig::default()),
            ));
        #[cfg(feature = "telemetry")]
        let telemetry_logger = Arc::new(Mutex::new(core_pipeline::telemetry::LatencyLogger::new()));
        // The input registry main.rs shares between the capture thread
        // and the window's KvmManager (story 9.3): the test inspects it
        // to see what the driver claimed and released.
        let vnc_registry = Arc::new(InputRegistry::new());
        let handle = crate::spawn_capture_thread(
            crate::LatestFrameSender::new(frame_tx, frame_rx.clone()),
            app_config,
            0,
            shutdown.clone(),
            drop_counter,
            redraw_holder,
            feed_switch_rx,
            app_switch_rx,
            status_tx,
            status_rx,
            Arc::clone(&vnc_registry),
            #[cfg(feature = "audio")]
            audio_pipeline,
            #[cfg(feature = "telemetry")]
            telemetry_logger,
        );
        (handle, cmd_tx, frame_rx, shutdown, vnc_registry)
    }

    /// The server's picture as the capture loop delivers it: RGBA with
    /// the padding alpha forced to 255 (same expectation as the
    /// task-5 end-to-end test).
    fn expected_frame(pixels: &[u8]) -> Vec<u8> {
        let mut expected = pixels.to_vec();
        for alpha in expected.chunks_exact_mut(4) {
            alpha[3] = 255;
        }
        expected
    }

    /// Poll `frame_rx` until a frame arrives or the deadline passes.
    fn wait_for_frame(
        frame_rx: &crossbeam::channel::Receiver<windowing::IncomingFrame>,
    ) -> windowing::IncomingFrame {
        let deadline = Instant::now() + FRAME_DEADLINE;
        loop {
            match frame_rx.recv_timeout(FRAME_POLL) {
                Ok(frame) => return frame,
                Err(crossbeam::channel::RecvTimeoutError::Timeout) => {
                    assert!(
                        Instant::now() < deadline,
                        "the retried feed never produced a frame"
                    );
                }
                Err(crossbeam::channel::RecvTimeoutError::Disconnected) => {
                    panic!("the capture thread disconnected before a frame arrived");
                }
            }
        }
    }

    /// Story 9.2 review P: a feed parked on a missing password restarts
    /// when the password-save signal arrives — the capture thread un-parks
    /// it and the reconnect path connects and streams. This is the
    /// owner's "no password saved" state fixed without an app restart.
    // Saves to the private file, which only Unix has so far.
    #[cfg(unix)]
    #[test]
    fn password_save_signal_restarts_a_feed_parked_on_a_missing_password() {
        // The file store resolves through $XDG_CONFIG_HOME: point it at a
        // temp dir so the test never touches the real config directory.
        let xdg = tempfile::TempDir::new().expect("temp xdg dir");
        let _xdg_guard = XdgGuard::set(xdg.path());

        // 1. The fake server: no auth, 64x48, one known picture.
        let pixels = pattern(64, 48);
        let server = FakeServer::start(64, 48, pixels.clone());

        // 2. The source: a VNC feed with a password login and nothing
        //    stored yet — and no id yet (the first password save assigns
        //    it), exactly the owner's "no password saved" state. The
        //    capture thread parks it on start without ever connecting.
        let mut device = device_manager::ConfigDevice::with_defaults("Fake VNC", "");
        device.vnc = Some(pouncelot_config::VncConfig {
            host: "127.0.0.1".to_string(),
            port: server.port,
            login: pouncelot_config::VncLoginKind::Password,
            user: String::new(),
        });
        let (handle, cmd_tx, frame_rx, shutdown, _registry) =
            spawn_vnc_capture_thread(vec![device]);

        // 3. The park: wait long enough that the start attempt definitely
        //    happened, then assert the server saw no connection and no
        //    frame arrived.
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(
            server.connections(),
            0,
            "a missing password must park before connecting"
        );
        assert!(frame_rx.try_recv().is_err(), "a parked feed produces no frames");

        // 4. The password save: store the password under the source's id
        //    and send the signal the window would send. The id arrives
        //    with the signal — the capture thread attaches it (the
        //    runtime list has not seen it yet).
        let store =
            device_manager::SecretStore::new(pouncelot_config::SecretStoreKind::File)
                .expect("file store in the temp config dir");
        store
            .save("test-src", &device_manager::Password::new("hunter2"))
            .expect("save the password");
        cmd_tx
            .send(windowing::live_apply::CaptureCommand::RetrySource {
                id: "test-src".to_string(),
                name: "Fake VNC".to_string(),
            })
            .expect("send the retry signal");

        // 5. The capture thread un-parks and retries: the server's
        //    picture arrives through the capture loop.
        let frame = wait_for_frame(&frame_rx);
        assert_eq!(
            (frame.width, frame.height),
            (64, 48),
            "the frame is the server's desktop"
        );
        assert!(frame.uv_plane.is_empty(), "an empty UV plane marks the RGBA payload");
        assert_eq!(frame.y_plane, expected_frame(&pixels));

        // 6. Teardown.
        shutdown.store(true, Ordering::Relaxed);
        let _ = handle.join();
        drop(server);
    }

    /// Story 9.2 review P: a feed parked on a refused login (wrong
    /// password) also retries after a new password is saved — the signal
    /// un-parks it and the reconnect connects with the new credentials.
    // Saves to the private file, which only Unix has so far.
    #[cfg(unix)]
    #[test]
    fn password_save_signal_retries_a_feed_parked_on_a_refused_login() {
        let xdg = tempfile::TempDir::new().expect("temp xdg dir");
        let _xdg_guard = XdgGuard::set(xdg.path());

        // 1. The server refuses VNC auth until the test says otherwise.
        let accept = Arc::new(AtomicBool::new(false));
        let pixels = pattern(64, 48);
        let server = FakeServer::start_with_auth(
            64,
            48,
            pixels.clone(),
            Auth::VncAuth {
                accept: Arc::clone(&accept),
            },
        );

        // 2. The source: a VNC feed with a password login and a WRONG
        //    password stored under its id.
        let store =
            device_manager::SecretStore::new(pouncelot_config::SecretStoreKind::File)
                .expect("file store in the temp config dir");
        store
            .save("test-src", &device_manager::Password::new("wrong-password"))
            .expect("save the wrong password");
        let mut device = device_manager::ConfigDevice::with_defaults("Fake VNC", "");
        device.id = Some("test-src".to_string());
        device.vnc = Some(pouncelot_config::VncConfig {
            host: "127.0.0.1".to_string(),
            port: server.port,
            login: pouncelot_config::VncLoginKind::Password,
            user: String::new(),
        });
        let (handle, cmd_tx, frame_rx, shutdown, _registry) =
            spawn_vnc_capture_thread(vec![device]);

        // 3. The refusal: the server saw exactly one connection and
        //    refused it. Wait for the refusal, then give the capture
        //    thread a moment to record it and park.
        let deadline = Instant::now() + FRAME_DEADLINE;
        while server.refusals() == 0 {
            assert!(Instant::now() < deadline, "the first session was never refused");
            std::thread::sleep(FRAME_POLL);
        }
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(server.connections(), 0, "a refused connection never streams");
        assert!(frame_rx.try_recv().is_err(), "a refused feed produces no frames");

        // 4. The new password: accept the next connection, overwrite the
        //    stored one, and send the signal.
        accept.store(true, Ordering::Relaxed);
        store
            .save("test-src", &device_manager::Password::new("hunter2"))
            .expect("overwrite the password");
        cmd_tx
            .send(windowing::live_apply::CaptureCommand::RetrySource {
                id: "test-src".to_string(),
                name: "Fake VNC".to_string(),
            })
            .expect("send the retry signal");

        // 5. The retry connects with the new credentials and the picture
        //    arrives.
        let frame = wait_for_frame(&frame_rx);
        assert_eq!(
            (frame.width, frame.height),
            (64, 48),
            "the frame is the server's desktop"
        );
        assert!(frame.uv_plane.is_empty(), "an empty UV plane marks the RGBA payload");
        assert_eq!(frame.y_plane, expected_frame(&pixels));

        // 6. Teardown.
        shutdown.store(true, Ordering::Relaxed);
        let _ = handle.join();
        drop(server);
    }

    /// A VNC source for the fake server on `port`, with the given login
    /// kind and a stable id — the password-save signals carry the id.
    fn vnc_source(
        id: &str,
        name: &str,
        port: u16,
        login: pouncelot_config::VncLoginKind,
    ) -> device_manager::ConfigDevice {
        let mut device = device_manager::ConfigDevice::with_defaults(name, "");
        device.id = Some(id.to_string());
        device.vnc = Some(pouncelot_config::VncConfig {
            host: "127.0.0.1".to_string(),
            port,
            login,
            user: String::new(),
        });
        device
    }

    /// Plan E5b (review R5): the owner's "enter a password for a source
    /// that had none" story, end to end on the real capture thread — a
    /// server demanding VNC auth, the config save (`ApplySources`) and
    /// the password save's retry signal (`RetrySource`) in both orders.
    /// The feed connects only after the second one has landed: a retry
    /// with the config still "No password" reconnects without credentials
    /// and the host demands one again; an apply that changes the login to
    /// "Password" with nothing stored parks on the missing password.
    /// Replaces the pure `e5b_password_and_config_saves_in_either_order`
    /// unit test, which asserted the decision functions rather than the
    /// thread.
    // Saves to the private file, which only Unix has so far.
    #[cfg(unix)]
    #[test]
    fn e5b_config_and_password_saves_in_either_order_connect_only_after_the_second() {
        let xdg = tempfile::TempDir::new().expect("temp xdg dir");
        let _xdg_guard = XdgGuard::set(xdg.path());
        let pixels = pattern(64, 48);

        // ---- Order A: the config save lands first ------------------------

        // 1. The server demands VNC auth and accepts whatever response it
        //    receives — the gating is on the client side.
        let server = FakeServer::start_with_auth(
            64,
            48,
            pixels.clone(),
            Auth::VncAuth {
                accept: Arc::new(AtomicBool::new(true)),
            },
        );

        // 2. The source starts on "No password": the start attempt
        //    connects, the host demands one and the driver parks — no
        //    completed connection, no frame.
        let (handle, cmd_tx, frame_rx, shutdown, _registry) = spawn_vnc_capture_thread(vec![
            vnc_source(
                "order-a-src",
                "Fake VNC",
                server.port,
                pouncelot_config::VncLoginKind::None,
            ),
        ]);
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(
            server.connections(),
            0,
            "the demanded password parks before connecting"
        );
        assert!(frame_rx.try_recv().is_err(), "a parked feed produces no frames");

        // 3. The config save: login -> "Password", nothing stored yet. The
        //    restart parks on the missing password — still no connection.
        cmd_tx
            .send(windowing::live_apply::CaptureCommand::ApplySources {
                epoch: 1,
                devices: vec![vnc_source(
                    "order-a-src",
                    "Fake VNC",
                    server.port,
                    pouncelot_config::VncLoginKind::Password,
                )],
                active: Some(0),
            })
            .expect("send the config save");
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(
            server.connections(),
            0,
            "an apply with nothing stored parks on the missing password"
        );
        assert!(frame_rx.try_recv().is_err(), "no frame before the password");

        // 4. The password save: store it, then send the retry signal. The
        //    feed reconnects with credentials and the picture arrives.
        let store = device_manager::SecretStore::new(pouncelot_config::SecretStoreKind::File)
            .expect("file store in the temp config dir");
        store
            .save("order-a-src", &device_manager::Password::new("hunter2"))
            .expect("save the password");
        cmd_tx
            .send(windowing::live_apply::CaptureCommand::RetrySource {
                id: "order-a-src".to_string(),
                name: "Fake VNC".to_string(),
            })
            .expect("send the retry signal");
        let frame = wait_for_frame(&frame_rx);
        assert_eq!(
            frame.y_plane,
            expected_frame(&pixels),
            "the picture arrives after the second save"
        );
        assert_eq!(
            server.connections(),
            1,
            "exactly one completed connection"
        );

        // 5. Teardown.
        shutdown.store(true, Ordering::Relaxed);
        let _ = handle.join();
        drop(server);

        // ---- Order B: the password save lands first ----------------------

        let server = FakeServer::start_with_auth(
            64,
            48,
            pixels.clone(),
            Auth::VncAuth {
                accept: Arc::new(AtomicBool::new(true)),
            },
        );
        let (handle, cmd_tx, frame_rx, shutdown, _registry) = spawn_vnc_capture_thread(vec![
            vnc_source(
                "order-b-src",
                "Fake VNC",
                server.port,
                pouncelot_config::VncLoginKind::None,
            ),
        ]);
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(
            server.connections(),
            0,
            "the demanded password parks before connecting"
        );

        // 3. The password save lands first — the config still says "No
        //    password". The un-park reconnects without credentials; the
        //    host demands one again and the feed parks anew.
        let store = device_manager::SecretStore::new(pouncelot_config::SecretStoreKind::File)
            .expect("file store in the temp config dir");
        store
            .save("order-b-src", &device_manager::Password::new("hunter2"))
            .expect("save the password");
        cmd_tx
            .send(windowing::live_apply::CaptureCommand::RetrySource {
                id: "order-b-src".to_string(),
                name: "Fake VNC".to_string(),
            })
            .expect("send the retry signal");
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(
            server.connections(),
            0,
            "a retry without credentials never completes a connection"
        );
        assert!(frame_rx.try_recv().is_err(), "no frame before the config save");

        // 4. The config save: login -> "Password". Now the feed has
        //    credentials and the picture arrives.
        cmd_tx
            .send(windowing::live_apply::CaptureCommand::ApplySources {
                epoch: 1,
                devices: vec![vnc_source(
                    "order-b-src",
                    "Fake VNC",
                    server.port,
                    pouncelot_config::VncLoginKind::Password,
                )],
                active: Some(0),
            })
            .expect("send the config save");
        let frame = wait_for_frame(&frame_rx);
        assert_eq!(
            frame.y_plane,
            expected_frame(&pixels),
            "the picture arrives after the second save"
        );
        assert_eq!(
            server.connections(),
            1,
            "exactly one completed connection"
        );

        // 5. Teardown.
        shutdown.store(true, Ordering::Relaxed);
        let _ = handle.join();
        drop(server);
    }

    // ------------------------------------------------------------------
    // Story 9.3: VNC input through the capture loop (E09-REQ-11/12/13,
    // INV-2). Every test here drives the real capture path —
    // `create_capture_for_feed` → driver → fake server — and asserts on
    // the input messages the server saw.
    // ------------------------------------------------------------------

    /// The X11 keysym of left Ctrl — the modifier the "drop with Ctrl
    /// held" case hangs on, and one of the modifiers the driver releases
    /// at every connection start and stop.
    const CTRL_L: u32 = 0xffe3;
    /// The X11 keysym of the `a` key — an ordinary key the tests inject.
    const KEY_A: u32 = 0x61;

    /// Wait until `what` holds or [`FRAME_DEADLINE`] passes.
    fn wait_until(what: &str, cond: impl Fn() -> bool) {
        let deadline = Instant::now() + FRAME_DEADLINE;
        while !cond() {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for {what}"
            );
            std::thread::sleep(FRAME_POLL);
        }
    }

    /// Poll the capture until the server's picture arrives — the same
    /// call the capture loop makes. The first frame proves the driver is
    /// connected and its input channel is live.
    fn wait_for_capture_frame(capture: &mut core_pipeline::VideoCapture) {
        let deadline = Instant::now() + FRAME_DEADLINE;
        loop {
            match core_pipeline::capture_and_split_planes(capture) {
                Ok(CaptureOutcome::Frame(..)) => return,
                Ok(CaptureOutcome::NoFrameYet) => {}
                Ok(CaptureOutcome::EndOfStream) => {
                    panic!("the fake server is still up — the session must not end");
                }
                Err(e) => panic!("capture failed: {e}"),
            }
            assert!(
                Instant::now() < deadline,
                "the fake server's picture never arrived through the capture path"
            );
            std::thread::sleep(FRAME_POLL);
        }
    }

    /// The capture-path harness for the input tests: a config loaded from
    /// YAML with one `none`-login VNC device per fake server, the input
    /// registry main.rs shares between the window and the capture thread,
    /// and the mutable pieces [`crate::create_capture_for_feed`] needs.
    /// [`VncHarness::start`] goes through the real capture path; dropping
    /// the returned capture ends its session exactly like a feed switch
    /// does.
    struct VncHarness {
        /// The temp config file must outlive the loaded config.
        _config_file: tempfile::NamedTempFile,
        config: device_manager::AppConfig,
        registry: Arc<InputRegistry>,
        status_tx: crossbeam::channel::Sender<gamestream_client::SessionEvent>,
        /// The receiver stays alive so the capture thread's session
        /// events never hit a closed channel.
        _status_rx: crossbeam::channel::Receiver<gamestream_client::SessionEvent>,
        network_feed: Option<crate::network_feed::NetworkFeed>,
        vnc_error: Option<DriverErrorHandle>,
        vnc_session_live: bool,
    }

    impl VncHarness {
        /// One config device per `(name, port)` pair, on 127.0.0.1 with a
        /// `none` login — the fake servers. No device carries an id, so a
        /// source's registry key is its `host:port`.
        fn new(servers: &[(String, u16)]) -> Self {
            let devices_yaml: Vec<String> = servers
                .iter()
                .map(|(name, port)| {
                    format!(
                        "  - name: {name}\n    vnc:\n      host: 127.0.0.1\n      port: {port}\n      login: none"
                    )
                })
                .collect();
            let yaml = format!("devices:\n{}\n", devices_yaml.join("\n"));
            let config_file = tempfile::NamedTempFile::new().expect("temp config file");
            std::fs::write(config_file.path(), &yaml).expect("write temp config");
            let config = device_manager::load_config(
                config_file.path().to_str().expect("temp config path is utf-8"),
            )
            .expect("the YAML config must load and validate");
            let (status_tx, status_rx) = crossbeam::channel::unbounded();
            Self {
                _config_file: config_file,
                config,
                registry: Arc::new(InputRegistry::new()),
                status_tx,
                _status_rx: status_rx,
                network_feed: None,
                vnc_error: None,
                vnc_session_live: false,
            }
        }

        /// Start feed `feed_index` through the real capture path.
        fn start(&mut self, feed_index: usize) -> crate::ClaimedCapture {
            let app_overrides = HashMap::new();
            let mut park_reconnect = false;
            crate::create_capture_for_feed(
                &self.config,
                feed_index,
                &mut self.network_feed,
                &self.registry,
                &mut self.vnc_error,
                &self.status_tx,
                &Arc::new(Mutex::new(None)),
                &app_overrides,
                &mut park_reconnect,
                &mut self.vnc_session_live,
                #[cfg(feature = "telemetry")]
                Arc::new(Mutex::new(core_pipeline::telemetry::LatencyLogger::new())),
            )
            .expect("a live VNC source must start")
        }

        /// The registry key of the device on `port` (no ids: `host:port`).
        fn key(port: u16) -> String {
            format!("127.0.0.1:{port}")
        }
    }

    /// Does the server's input log contain this message?
    fn saw(server: &FakeServer, input: &ServerInput) -> bool {
        server.inputs().iter().any(|i| i == input)
    }

    /// Does the server's input log contain this message at or after index
    /// `from`?
    ///
    /// Every connection starts by releasing each modifier — CTRL_L
    /// included — so the log usually already holds a release that a
    /// drop, switch or reconnect is expected to produce. An assertion
    /// about such an action must count only inputs recorded after it:
    /// snapshot `server.inputs().len()` immediately before the action
    /// and pass it here (story 9.3 review C13).
    fn saw_since(server: &FakeServer, from: usize, input: &ServerInput) -> bool {
        server.inputs().iter().skip(from).any(|i| i == input)
    }

    /// E09-REQ-12 "Drop with Ctrl held": keys the user holds when the
    /// capture dies must reach the server as releases — the driver's
    /// stop-path releases go out before the connection closes.
    #[test]
    fn vnc_input_drop_with_ctrl_held_releases_it() {
        let pixels = pattern(64, 48);
        let server = FakeServer::start(64, 48, pixels);
        let mut harness = VncHarness::new(&[("A".to_string(), server.port)]);
        let mut capture = harness.start(0);
        wait_for_capture_frame(&mut capture.capture);

        let slot = harness.registry.slot_for(&VncHarness::key(server.port));
        let gen = slot.current_gen();
        assert_eq!(gen, 1, "the first connection takes generation 1");

        // The user holds Ctrl and presses `a` with it.
        slot.try_send(gen, RemoteInput::Key { code: CTRL_L, down: true })
            .expect("the source is online");
        wait_until("the server to see the Ctrl press", || {
            saw(&server, &ServerInput::Key { keysym: CTRL_L, down: true })
        });
        slot.try_send(gen, RemoteInput::Key { code: KEY_A, down: true })
            .expect("the source is online");
        wait_until("the server to see the `a` press", || {
            saw(&server, &ServerInput::Key { keysym: KEY_A, down: true })
        });

        // The capture dies with both keys still held: the stop path must
        // release them before the connection closes. The connection's
        // start releases already put a CTRL_L release in the log, so
        // count only inputs recorded after the drop (review C13).
        let before_drop = server.inputs().len();
        drop(capture);
        wait_until("the server to see the stop-path Ctrl release", || {
            saw_since(
                &server,
                before_drop,
                &ServerInput::Key { keysym: CTRL_L, down: false },
            )
        });
        wait_until("the server to see the `a` release", || {
            saw(&server, &ServerInput::Key { keysym: KEY_A, down: false })
        });

        drop(server);
    }

    /// E09-REQ-12 "Drop mid-drag": a left-button drag in progress when
    /// the capture dies must be lifted — the stop path sends a mask-0
    /// pointer event at the last position, not at (0, 0).
    #[test]
    fn vnc_input_drop_mid_drag_lifts_the_button() {
        let pixels = pattern(64, 48);
        let server = FakeServer::start(64, 48, pixels);
        let mut harness = VncHarness::new(&[("A".to_string(), server.port)]);
        let mut capture = harness.start(0);
        wait_for_capture_frame(&mut capture.capture);

        let slot = harness.registry.slot_for(&VncHarness::key(server.port));
        let gen = slot.current_gen();

        // Move first so the drag has a position to lift at.
        slot.try_send(
            gen,
            RemoteInput::Pointer { x: 32, y: 24, ref_w: 64, ref_h: 48 },
        )
        .expect("the source is online");
        wait_until("the server to see the move", || {
            saw(&server, &ServerInput::Pointer { mask: 0, x: 32, y: 24 })
        });
        // Press the left button: a drag starts.
        slot.try_send(gen, RemoteInput::Buttons { rfb_mask: 1, pointer: None })
            .expect("the source is online");
        wait_until("the server to see the button press", || {
            server
                .inputs()
                .iter()
                .any(|i| matches!(i, ServerInput::Pointer { mask: 1, .. }))
        });
        // Drag: the move carries the mask so the button stays down.
        slot.try_send(
            gen,
            RemoteInput::Pointer { x: 40, y: 30, ref_w: 64, ref_h: 48 },
        )
        .expect("the source is online");
        wait_until("the server to see the drag move", || {
            saw(&server, &ServerInput::Pointer { mask: 1, x: 40, y: 30 })
        });

        // The capture dies mid-drag: the button must be lifted at the
        // last position. Count only inputs recorded after the drop: the
        // watermark keeps the assertion about the lift under test, not
        // about entries the log already held (review C13).
        let before_drop = server.inputs().len();
        drop(capture);
        wait_until("the server to see the button lift", || {
            saw_since(
                &server,
                before_drop,
                &ServerInput::Pointer { mask: 0, x: 40, y: 30 },
            )
        });

        drop(server);
    }

    /// E09-REQ-12 "Switch away and back": with the input channel
    /// saturated — the release cannot be delivered and the window keeps it
    /// pending — a switch away and back must still end with everything
    /// released and no stale input on the new connection. The fill races
    /// the driver's drain, so the `Full` refusal is best-effort; the
    /// final assertions hold whichever way the race lands (a drained
    /// release simply arrived early).
    #[test]
    fn vnc_input_switch_away_and_back_releases_everything() {
        let pixels = pattern(64, 48);
        let server = FakeServer::start(64, 48, pixels);
        let mut harness = VncHarness::new(&[("A".to_string(), server.port)]);
        let mut capture = harness.start(0);
        wait_for_capture_frame(&mut capture.capture);

        let slot = harness.registry.slot_for(&VncHarness::key(server.port));
        let gen = slot.current_gen();

        // The user holds Ctrl.
        slot.try_send(gen, RemoteInput::Key { code: CTRL_L, down: true })
            .expect("the source is online");
        wait_until("the server to see the Ctrl press", || {
            saw(&server, &ServerInput::Key { keysym: CTRL_L, down: true })
        });

        // Saturate the channel so the release-all is likely refused.
        for _ in 0..64 {
            let _ = slot.try_send(
                gen,
                RemoteInput::Pointer { x: 10, y: 10, ref_w: 64, ref_h: 48 },
            );
        }
        // The fill races the driver's drain (the channel holds 64), so
        // whether this send is refused — the release never arrives
        // through the channel — or delivered is a genuine race the test
        // cannot force. The outcome is therefore not asserted; the
        // invariant asserted below must hold whichever way it lands:
        // the stop path releases the held set no matter what the channel
        // held, and the new connection replays nothing (story 9.3 review
        // C13).
        let _ = slot.try_send(gen, RemoteInput::ReleaseAll);

        // Switch away: the old driver's stop path releases the held set
        // no matter what the channel held. The connection's start
        // releases already put a CTRL_L release in the log, so count
        // only inputs recorded after the drop (review C13).
        let before_drop = server.inputs().len();
        drop(capture);
        wait_until("the server to see the stop-path Ctrl release", || {
            saw_since(
                &server,
                before_drop,
                &ServerInput::Key { keysym: CTRL_L, down: false },
            )
        });

        // Switch back: a fresh connection, a fresh generation.
        let mut capture = harness.start(0);
        wait_for_capture_frame(&mut capture.capture);
        let gen2 = slot.current_gen();
        assert_eq!(gen2, 2, "the reconnect takes generation 2");

        // The new connection's first messages are the releases, before
        // any user input: an `a` press now must arrive on its own, with
        // no replay of the old session's input.
        slot.try_send(gen2, RemoteInput::Key { code: KEY_A, down: true })
            .expect("the new connection is online");
        wait_until("the server to see the `a` press on the new connection", || {
            saw(&server, &ServerInput::Key { keysym: KEY_A, down: true })
        });
        // And nothing stale followed: no second `a` press, no drag.
        let inputs = server.inputs();
        let a_presses = inputs
            .iter()
            .filter(|i| **i == ServerInput::Key { keysym: KEY_A, down: true })
            .count();
        assert_eq!(a_presses, 1, "the new connection replayed stale input");

        drop(capture);
        drop(server);
    }

    /// INV-2 "A→B→A": two sources, each with its own slot. Input on one
    /// never reaches the other, and returning to a source starts it clean
    /// (the held state was released on the way out).
    #[test]
    fn vnc_input_a_b_a_keeps_each_source_clean() {
        let pixels_a = pattern(64, 48);
        let pixels_b = pattern(64, 48);
        let server_a = FakeServer::start(64, 48, pixels_a);
        let server_b = FakeServer::start(64, 48, pixels_b);
        let mut harness = VncHarness::new(&[
            ("A".to_string(), server_a.port),
            ("B".to_string(), server_b.port),
        ]);

        // Feed 0 (A): hold Ctrl.
        let mut capture = harness.start(0);
        wait_for_capture_frame(&mut capture.capture);
        let slot_a = harness.registry.slot_for(&VncHarness::key(server_a.port));
        let gen_a = slot_a.current_gen();
        slot_a.try_send(gen_a, RemoteInput::Key { code: CTRL_L, down: true })
            .expect("source A is online");
        wait_until("server A to see the Ctrl press", || {
            saw(&server_a, &ServerInput::Key { keysym: CTRL_L, down: true })
        });

        // Switch to B: A's stop path releases Ctrl; B starts clean.
        // A's first connection already released CTRL_L at start, so
        // count only inputs recorded after the drop (review C13).
        let before_drop = server_a.inputs().len();
        drop(capture);
        wait_until("server A to see the stop-path Ctrl release", || {
            saw_since(
                &server_a,
                before_drop,
                &ServerInput::Key { keysym: CTRL_L, down: false },
            )
        });
        let mut capture = harness.start(1);
        wait_for_capture_frame(&mut capture.capture);
        let slot_b = harness.registry.slot_for(&VncHarness::key(server_b.port));
        let gen_b = slot_b.current_gen();
        slot_b.try_send(gen_b, RemoteInput::Key { code: KEY_A, down: true })
            .expect("source B is online");
        wait_until("server B to see the `a` press", || {
            saw(&server_b, &ServerInput::Key { keysym: KEY_A, down: true })
        });
        // A never saw B's input.
        assert!(
            !saw(&server_a, &ServerInput::Key { keysym: KEY_A, down: true }),
            "input leaked from source B to source A"
        );

        // Switch back to A: its connection is new, its held state was
        // released on the way out, and B's input never touched it.
        drop(capture);
        let mut capture = harness.start(0);
        wait_for_capture_frame(&mut capture.capture);
        let gen_a2 = slot_a.current_gen();
        assert_eq!(gen_a2, 2, "returning to A takes generation 2");
        slot_a.try_send(gen_a2, RemoteInput::Key { code: KEY_A, down: true })
            .expect("source A is online again");
        wait_until("server A to see the `a` press", || {
            saw(&server_a, &ServerInput::Key { keysym: KEY_A, down: true })
        });
        // B never saw A's return input: exactly the one `a` press the
        // test injected on B, no more.
        assert_eq!(
            server_b
                .inputs()
                .iter()
                .filter(|i| **i == ServerInput::Key { keysym: KEY_A, down: true })
                .count(),
            1,
            "source B replayed input from source A"
        );

        drop(capture);
        drop(server_a);
        drop(server_b);
    }

    /// INV-2 "stale driver": a new connection for a source while the old
    /// driver is still winding down. The new connection releases the held
    /// state at start, and the old driver's end-of-session guard must not
    /// close the new connection's slot — input keeps flowing on it.
    #[test]
    fn vnc_input_stale_driver_cannot_close_the_new_connection() {
        let pixels = pattern(64, 48);
        let server = FakeServer::start(64, 48, pixels);
        let mut harness = VncHarness::new(&[("A".to_string(), server.port)]);
        let mut capture_a = harness.start(0);
        wait_for_capture_frame(&mut capture_a.capture);

        let slot = harness.registry.slot_for(&VncHarness::key(server.port));
        let gen_a = slot.current_gen();

        // The user holds Ctrl on the first connection.
        slot.try_send(gen_a, RemoteInput::Key { code: CTRL_L, down: true })
            .expect("the source is online");
        wait_until("the server to see the Ctrl press", || {
            saw(&server, &ServerInput::Key { keysym: CTRL_L, down: true })
        });

        // A new connection starts while the old capture is still alive
        // (the capture loop builds the new capture before dropping the
        // old one): the new generation takes over, and the new driver
        // releases the held state at start. The first connection's start
        // releases already put a CTRL_L release in the log, so count
        // only inputs recorded after the takeover begins (review C13).
        let before_takeover = server.inputs().len();
        let mut capture_b = harness.start(0);
        wait_for_capture_frame(&mut capture_b.capture);
        let gen_b = slot.current_gen();
        assert_eq!(gen_b, 2, "the new connection takes generation 2");
        wait_until("the server to see the Ctrl release from the new connection", || {
            saw_since(
                &server,
                before_takeover,
                &ServerInput::Key { keysym: CTRL_L, down: false },
            )
        });

        // The old capture drops now: its driver's stop path runs on a
        // stale generation and its guard's `end` must be ignored — the
        // new connection's slot stays open.
        // The drop waits for the driver thread (review C12), so its guard
        // has already run when this returns.
        drop(capture_a);

        // Input on the new generation still flows.
        slot.try_send(gen_b, RemoteInput::Key { code: KEY_A, down: true })
            .expect("the new connection must still be online after the stale driver ended");
        wait_until("the server to see the `a` press", || {
            saw(&server, &ServerInput::Key { keysym: KEY_A, down: true })
        });

        drop(capture_b);
        drop(server);
    }
}
