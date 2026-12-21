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

    /// The standard RFB 3.8 version string.
    const VERSION: &[u8; 12] = b"RFB 003.008\n";
    /// Raw encoding number on the wire (vnc-rs `VncEncoding::Raw`).
    const ENC_RAW: u32 = 0;

    /// How long the test waits for the first frame before failing. The
    /// driver paces frames at 60/s and refreshes at 30/s on a local
    /// connection, so anything past a couple of seconds is a hang.
    const FRAME_DEADLINE: Duration = Duration::from_secs(10);
    /// Poll interval of the frame-waiting loop.
    const FRAME_POLL: Duration = Duration::from_millis(20);

    // ------------------------------------------------------------------
    // The fake server
    // ------------------------------------------------------------------

    /// A running minimal no-auth RFB server. Dropping it stops the thread
    /// and closes the listener; the connection thread ends on its own
    /// once the client goes away or the shutdown flag is set.
    struct FakeServer {
        port: u16,
        shutdown: Arc<AtomicBool>,
        handle: Option<JoinHandle<()>>,
    }

    impl FakeServer {
        /// Bind 127.0.0.1:0 and serve exactly one connection: no auth,
        /// `width`x`height`, one full-screen raw update (`pixels`,
        /// `w*h*4` RGBA bytes) answered to every update request.
        fn start(width: u16, height: u16, pixels: Vec<u8>) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
            let port = listener.local_addr().expect("local addr").port();
            let shutdown = Arc::new(AtomicBool::new(false));
            let thread_shutdown = Arc::clone(&shutdown);
            let handle = std::thread::spawn(move || {
                // A client that hangs up ends the thread with a return,
                // never a panic: a panicking server thread would turn
                // every test failure into a hang.
                if let Ok((stream, _)) = listener.accept() {
                    serve(stream, width, height, &pixels, &thread_shutdown);
                }
            });
            Self {
                port,
                shutdown,
                handle: Some(handle),
            }
        }
    }

    impl Drop for FakeServer {
        fn drop(&mut self) {
            self.shutdown.store(true, Ordering::Relaxed);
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

    /// Serve one connection: the full no-auth handshake, then one
    /// full-screen raw update per update request until the client hangs
    /// up or the server is shut down.
    fn serve(stream: TcpStream, width: u16, height: u16, pixels: &[u8], shutdown: &AtomicBool) {
        let mut stream = stream;
        // A read timeout keeps the shutdown flag responsive while the
        // client is idle.
        stream.set_nodelay(true).ok();
        stream.set_read_timeout(Some(Duration::from_millis(100))).ok();

        // --- version exchange ---
        if stream.write_all(VERSION).is_err() || read_full(&mut stream, &mut [0u8; 12]).is_err() {
            return;
        }
        // --- security types: offer None (1) only ---
        if stream.write_all(&[1, 1]).is_err() || read_u8(&mut stream).is_err() {
            return;
        }
        // None on 3.8 still carries a security result word.
        if write_u32(&mut stream, 0).is_err() {
            return;
        }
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
            if shutdown.load(Ordering::Relaxed) {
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
            if msg_type != 3 {
                // EOF (0) or anything else ends the conversation.
                return;
            }
            // FramebufferUpdateRequest: incremental flag + rectangle.
            if read_full(&mut stream, &mut [0u8; 9]).is_err() {
                return;
            }
            // Answer with the full picture, raw: message header (type 0,
            // padding, one rectangle), the rectangle, then the pixels.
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
        //    one (`vnc_feed::login_outcome`).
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
        let crate::ClaimedCapture {
            mut capture,
            claim,
        } = crate::create_capture_for_feed(
            &config,
            0,
            &mut network_feed,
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
}
