//! QEMU integration test for the view-only VNC driver (story 9.5, task 4).
//!
//! Boots `qemu-system-x86_64` headless with no disk, connects the real
//! [`VncProvider`] to its VNC server and checks the first frame arrives at
//! the guest's announced size — E09-REQ-06 against a real server, the one
//! row the in-process fake cannot cover.
//!
//! Ignored by default because it needs a QEMU binary and a few seconds of
//! wall clock. Run it with:
//!
//! ```text
//! CARGO_TARGET_DIR=target/host cargo test -p vnc_client --test qemu -- --ignored --test-threads=1
//! ```

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use core_pipeline::{RgbaOutcome, VideoCaptureProvider};
use vnc_client::{VncLogin, VncProvider, VncTarget};

/// Kills the QEMU child when the test ends, however it ends.
struct QemuGuard {
    child: Child,
}

impl Drop for QemuGuard {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Find a free VNC display number by testing the port it would use
/// (5900 + display). The bind is dropped before QEMU starts, so there is a
/// small race window; QEMU exiting on a busy port would fail the test
/// loudly, never silently.
fn free_display() -> u16 {
    for display in 90..200u16 {
        let port = 5900 + display;
        if TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return display;
        }
    }
    panic!("no free VNC display number in 90..200 (ports 5990..6100)");
}

fn read_full(stream: &mut TcpStream, buf: &mut [u8]) {
    let mut filled = 0;
    while filled < buf.len() {
        match stream.read(&mut buf[filled..]) {
            Ok(0) => panic!("QEMU closed the connection during the handshake"),
            Ok(n) => filled += n,
            Err(e) => panic!("handshake read failed: {e}"),
        }
    }
}

/// Read the framebuffer size QEMU announces in ServerInit.
///
/// QEMU 11.x sends ServerInit only after the client has sent ClientInit —
/// the reverse of the usual order — so this writes the one-byte ClientInit
/// before reading. The announced size is the "guest size" the frame is
/// checked against, so the test never hardcodes a resolution.
fn announced_size(port: u16) -> (u16, u16) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect to QEMU");
    stream
        .set_read_timeout(Some(Duration::from_secs(20)))
        .expect("read timeout");

    // Version exchange.
    let mut version = [0u8; 12];
    read_full(&mut stream, &mut version);
    assert_eq!(&version, b"RFB 003.008\n", "QEMU did not speak RFB 3.8");
    stream
        .write_all(b"RFB 003.008\n")
        .expect("write client version");

    // Security types: pick None (1). QEMU with no password offers only it.
    let mut count = [0u8; 1];
    read_full(&mut stream, &mut count);
    let mut types = vec![0u8; usize::from(count[0])];
    read_full(&mut stream, &mut types);
    assert!(types.contains(&1), "QEMU did not offer None auth");
    stream.write_all(&[1]).expect("select None");

    // Security result.
    let mut result = [0u8; 4];
    read_full(&mut stream, &mut result);
    assert_eq!(
        u32::from_be_bytes(result),
        0,
        "QEMU refused the None authentication"
    );

    // ClientInit (shared flag) — QEMU sends ServerInit only after this.
    stream.write_all(&[1]).expect("write ClientInit");

    // ServerInit: width(2), height(2), pixel format(16), name length(4).
    let mut header = [0u8; 24];
    read_full(&mut stream, &mut header);
    let width = u16::from_be_bytes([header[0], header[1]]);
    let height = u16::from_be_bytes([header[2], header[3]]);
    (width, height)
}

/// E09-REQ-06 "First picture" against a real server: QEMU's headless VNC
/// delivers a first frame that matches the guest's announced geometry and
/// carries real (non-black) pixels, never the all-black clear frame a
/// SetResolution event used to produce (story 9.5 review row F).
#[test]
#[ignore]
fn qemu_delivers_the_first_frame_at_the_guest_size() {
    let display = free_display();
    let port = 5900 + display;

    // Boot headless with no disk. QEMU reaches SeaBIOS's "no bootable
    // device" screen; the VNC server serves that framebuffer. The guard
    // kills QEMU when this test ends.
    let child = Command::new("qemu-system-x86_64")
        .args(["-display", "none", "-vnc", &format!("127.0.0.1:{display}")])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn qemu-system-x86_64 — is it installed?");
    let _qemu = QemuGuard { child };

    // Wait for the VNC port to come up.
    let addr = format!("127.0.0.1:{port}")
        .parse()
        .expect("valid loopback address");
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if TcpStream::connect_timeout(&addr, Duration::from_millis(500)).is_ok() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "QEMU's VNC port never came up on {addr}"
        );
        std::thread::sleep(Duration::from_millis(250));
    }

    // The guest size QEMU announces, read before the provider connects so
    // the frame can be checked against it instead of a hardcoded value.
    let (guest_w, guest_h) = announced_size(port);
    assert!(guest_w > 0 && guest_h > 0, "QEMU announced a degenerate size");

    // Connect the real provider and wait for the first frame.
    let target = VncTarget {
        host: "127.0.0.1".to_string(),
        port,
        login: VncLogin::None,
        // The app's default display rate (story 9.2 review R2); this test
        // only checks that a frame arrives.
        max_fps: 60,
        // View-only: this test only checks that a frame arrives.
        input: None,
    };
    let mut provider = VncProvider::connect(target);

    // Story 9.5 review row F: wait for a frame that actually carries pixels.
    // The driver no longer emits the all-black picture a SetResolution event
    // used to produce, but an all-black frame can still arrive early (the
    // framebuffer before SeaBIOS draws its "no bootable device" screen), and
    // this test must never pass on one. Any non-zero R/G/B byte counts.
    let frame_deadline = Instant::now() + Duration::from_secs(30);
    let frame = loop {
        match provider.next_frame_rgba() {
            RgbaOutcome::Frame(width, height, rgba) => {
                let has_pixels = rgba
                    .chunks_exact(4)
                    .any(|px| px[0] != 0 || px[1] != 0 || px[2] != 0);
                if has_pixels {
                    break (width, height, rgba);
                }
                // All black: keep waiting for real content.
            }
            RgbaOutcome::NoFrame => {}
            other => panic!("unexpected outcome from QEMU: {other:?}"),
        }
        assert!(
            Instant::now() < frame_deadline,
            "QEMU never delivered a frame with real (non-black) pixels"
        );
        std::thread::sleep(Duration::from_millis(50));
    };

    let (width, height, rgba) = frame;
    assert_eq!(
        (width, height),
        (u32::from(guest_w), u32::from(guest_h)),
        "the first frame must be the guest's announced size"
    );
    let expected_len = usize::try_from(width)
        .expect("width fits")
        .checked_mul(usize::try_from(height).expect("height fits"))
        .and_then(|n| n.checked_mul(4))
        .expect("frame size fits");
    assert_eq!(
        rgba.len(),
        expected_len,
        "the frame buffer must be width * height * 4 bytes"
    );
    // E09-REQ-21: alpha is forced to 255 on the way in.
    assert!(
        rgba.chunks_exact(4).all(|px| px[3] == 255),
        "every alpha byte must be 255"
    );
    // The session is healthy: no error, not at end of stream.
    assert!(!provider.is_end_of_stream());
    assert!(provider.last_error().is_none());
}