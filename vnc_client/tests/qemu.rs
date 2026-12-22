//! QEMU integration tests for the VNC driver (story 9.5 task 4, story 9.3
//! task 7).
//!
//! Boots `qemu-system-x86_64` headless with no disk, connects the real
//! [`VncProvider`] to its VNC server and checks the first frame arrives at
//! the guest's announced size — E09-REQ-06 against a real server, the one
//! row the in-process fake cannot cover. The story 9.3 test drives the input
//! path through a real server: a mid-drag drop and a follow-up click (E09-
//! REQ-12), which RFB's one-way protocol can only be checked for health, not
//! for the exact bytes (the fake_server tests pin those).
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
use std::sync::Arc;
use std::time::{Duration, Instant};

use core_pipeline::{RgbaOutcome, VideoCaptureProvider};
use vnc_client::input::{VncInput, VncInputSlot};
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

/// The announced size once it has stopped changing. QEMU starts at 640x480
/// and switches to the guest's 720x400 text mode some 30 ms after its VNC
/// port opens, so a single early read can name a size the first real frame
/// no longer has.
fn settled_size(port: u16) -> (u16, u16) {
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut size = announced_size(port);
    let mut since = Instant::now();
    while since.elapsed() < Duration::from_millis(500) {
        assert!(Instant::now() < deadline, "QEMU's screen size never settled");
        std::thread::sleep(Duration::from_millis(50));
        let now = announced_size(port);
        if now != size {
            size = now;
            since = Instant::now();
        }
    }
    size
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
    let (guest_w, guest_h) = settled_size(port);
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
/// Boot headless QEMU with no disk and wait until its VNC port accepts
/// connections. Returns the port and the guard that kills QEMU when the test
/// ends, however it ends.
fn boot_qemu() -> (u16, QemuGuard) {
    let display = free_display();
    let port = 5900 + display;
    let child = Command::new("qemu-system-x86_64")
        .args(["-display", "none", "-vnc", &format!("127.0.0.1:{display}")])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn qemu-system-x86_64 — is it installed?");
    let guard = QemuGuard { child };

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
    (port, guard)
}

/// Connect a provider wired to `slot` at generation `gen` and return it once
/// the first frame with real (non-black) pixels arrives. QEMU serves one VNC
/// client at a time, so right after a client drops it may briefly refuse the
/// next; this retries until the session is up or the deadline passes. A failed
/// attempt is dropped and the next one starts a fresh generation claim.
fn connect_with_input(port: u16, slot: Arc<VncInputSlot>, gen: u64) -> VncProvider {
    let deadline = Instant::now() + Duration::from_secs(40);
    loop {
        let target = VncTarget {
            host: "127.0.0.1".to_string(),
            port,
            login: VncLogin::None,
            max_fps: 60,
            input: Some((Arc::clone(&slot), gen)),
        };
        let mut provider = VncProvider::connect(target);

        // Wait for a real frame; a refused connection ends the stream.
        let frame_deadline = Instant::now() + Duration::from_secs(15);
        loop {
            if let RgbaOutcome::Frame(_w, _h, rgba) = provider.next_frame_rgba() {
                let has_pixels = rgba
                    .chunks_exact(4)
                    .any(|px| px[0] != 0 || px[1] != 0 || px[2] != 0);
                if has_pixels {
                    return provider;
                }
            }
            if provider.is_end_of_stream() || provider.last_error().is_some() {
                break; // this attempt failed; retry below
            }
            if Instant::now() > frame_deadline {
                break; // timed out waiting for a frame; retry below
            }
            std::thread::sleep(Duration::from_millis(50));
        }

        assert!(
            Instant::now() < deadline,
            "QEMU never accepted a VNC connection carrying input within 40 s"
        );
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// Send one absolute pointer move (window coordinates relative to a 64x48
/// window) to the live generation.
fn send_pointer(slot: &VncInputSlot, gen: u64, x: u16, y: u16) {
    slot.try_send(
        gen,
        VncInput::Pointer {
            x,
            y,
            ref_w: 64,
            ref_h: 48,
        },
    )
    .expect("the live generation accepts pointer input");
}

/// Send one button-mask change to the live generation.
fn send_buttons(slot: &VncInputSlot, gen: u64, rfb_mask: u8) {
    slot.try_send(gen, VncInput::Buttons {
        rfb_mask,
        pointer: None,
    })
    .expect("the live generation accepts button input");
}

/// Give the driver a moment to notice any server-side failure, then assert
/// the session is still up and error-free.
fn assert_healthy(provider: &mut VncProvider, stage: &str) {
    let deadline = Instant::now() + Duration::from_millis(600);
    while Instant::now() < deadline && !provider.is_end_of_stream() {
        let _ = provider.next_frame_rgba();
    }
    assert!(
        !provider.is_end_of_stream(),
        "the VNC session ended during {stage}"
    );
    assert!(
        provider.last_error().is_none(),
        "the VNC session errored during {stage}: {:?}",
        provider.last_error()
    );
}

/// E09-REQ-12 "Drop mid-drag" against a real server: the left button is held
/// (a drag), the connection drops, a new connection takes over, and a click
/// elsewhere follows.
///
/// What RFB exposes to the client is one-way: the server never echoes input
/// back and reports no button state, and a diskless guest (SeaBIOS) gives no
/// on-screen response to a click. So the exact releases and QEMU's per-client
/// mask reset — the reason the follow-up click is a fresh press rather than a
/// continuation of the old drag — cannot be asserted through the protocol
/// here; the in-process fake_server tests pin those bytes (type 4/5) exactly.
/// What this test can observe is that the whole sequence is valid against a
/// real server: the drag, the mid-drag drop, the new connection's
/// start-of-connection releases and the follow-up click are all accepted
/// without a protocol error, and the session stays healthy throughout.
#[test]
#[ignore]
fn qemu_mid_drag_drop_then_click_stays_healthy() {
    let (port, _qemu) = boot_qemu();

    let slot = Arc::new(VncInputSlot::new());
    let gen1 = slot.begin_connection();

    // First connection: start a drag — move, press the left button, drag a
    // little with the button still down.
    let mut provider = connect_with_input(port, Arc::clone(&slot), gen1);
    send_pointer(&slot, gen1, 32, 24);
    send_buttons(&slot, gen1, 1); // left down
    send_pointer(&slot, gen1, 40, 30); // drag with the button held
    assert_healthy(&mut provider, "during the drag");

    // Mid-drag drop: the provider goes away with the button still down. The
    // driver's stop path releases the held set on its way out.
    drop(provider);

    // A new generation takes over and clicks elsewhere. QEMU resets its
    // per-client button mask for the new connection, so this is a fresh
    // press+release, not a continuation of the old drag (not observable
    // through RFB — see the doc comment).
    let gen2 = slot.begin_connection();
    let mut provider2 = connect_with_input(port, Arc::clone(&slot), gen2);
    send_pointer(&slot, gen2, 50, 35); // click somewhere else
    send_buttons(&slot, gen2, 1); // press
    send_buttons(&slot, gen2, 0); // release
    assert_healthy(&mut provider2, "after the mid-drag drop and the follow-up click");
}
