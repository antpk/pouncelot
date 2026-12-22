//! QEMU integration tests for the SPICE source (plan task 4a: P1, P3, P5).
//!
//! Each test boots a throwaway VM from `tests/guest/out` (build it with
//! `spice_client/tests/guest/build-guest.sh`), talks SPICE to it through
//! [`SpiceProvider`], and compares the pictures with QMP `screendump`s. The
//! guest (tests/guest/init.c) paints a known ramp picture, takes commands on
//! its second serial port, and shows a magenta 16x16 hardware cursor that
//! QEMU's screenshot does not contain.
//!
//! Run with: `cargo test -p spice_client --test qemu -- --ignored`

use core_pipeline::{RgbaOutcome, VideoCaptureProvider};
use spice_client::{SpiceError, SpiceProvider, SpiceTarget};
use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use tempfile::TempDir;

/// The guest's cursor: a solid magenta square QEMU's screendump omits.
const MAGENTA: [u8; 3] = [0xFF, 0x00, 0xFF];
/// A 16x16 cursor square, the most magenta pixels one may differ by.
const MAX_POINTER_PIXELS: usize = 16 * 16;

/// Connect to `127.0.0.1:port`, retrying until `within` has passed.
fn connect(port: u16, within: Duration) -> TcpStream {
    let deadline = Instant::now() + within;
    loop {
        match TcpStream::connect(("127.0.0.1", port)) {
            Ok(stream) => return stream,
            Err(_) => {
                assert!(
                    Instant::now() < deadline,
                    "cannot connect to 127.0.0.1:{port}"
                );
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }
}

/// Send one QMP command line and return the reply line, skipping events.
fn qmp_send(qmp: &mut BufReader<TcpStream>, json: &str) -> String {
    writeln!(qmp.get_ref(), "{json}").expect("write to QMP");
    qmp.get_ref().flush().expect("flush QMP");
    loop {
        let mut line = String::new();
        let read = qmp.read_line(&mut line).expect("read the QMP reply");
        assert!(read > 0, "QEMU closed the QMP connection");
        if line.contains("\"return\"") || line.contains("\"error\"") {
            return line;
        }
        // Event and greeting lines are skipped.
    }
}

/// A throwaway VM: QEMU child, the SPICE port, QMP, the guest command port,
/// and a temp dir with the serial log and QEMU output. Dropping kills the
/// child, so no QEMU survives a failed test.
struct Guest {
    child: Child,
    spice_port: u16,
    qmp: BufReader<TcpStream>,
    commands: TcpStream,
    dir: TempDir,
    serial: PathBuf,
}

impl Drop for Guest {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Guest {
    /// Boot the guest exactly like tests/guest/run.sh, on three ports
    /// reserved at once so parallel tests never collide.
    fn start() -> Guest {
        let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let kernel = manifest.join("tests/guest/out/vmlinuz");
        let initrd = manifest.join("tests/guest/out/initrd");
        for file in [&kernel, &initrd] {
            assert!(
                file.exists(),
                "{} is missing — build the guest with spice_client/tests/guest/build-guest.sh first",
                file.display()
            );
        }
        let listeners = [
            TcpListener::bind("127.0.0.1:0").expect("bind a free port"),
            TcpListener::bind("127.0.0.1:0").expect("bind a free port"),
            TcpListener::bind("127.0.0.1:0").expect("bind a free port"),
        ];
        let mut ports = Vec::new();
        for listener in &listeners {
            ports.push(listener.local_addr().expect("local addr").port());
        }
        drop(listeners);
        let (spice_port, qmp_port, cmd_port) = (ports[0], ports[1], ports[2]);

        let dir = TempDir::new().expect("temp dir for the guest");
        let serial = dir.path().join("serial.log");
        let qemu_log = dir.path().join("qemu.log");
        let log = File::create(&qemu_log).expect("create the QEMU output file");
        let mut child = Command::new("qemu-system-x86_64")
            .args([
                "-enable-kvm",
                "-cpu",
                "host",
                "-m",
                "256",
                "-display",
                "none",
                "-nodefaults",
                "-vga",
                "qxl",
                "-kernel",
                kernel.to_str().expect("kernel path is UTF-8"),
                "-initrd",
                initrd.to_str().expect("initrd path is UTF-8"),
                "-append",
                "console=ttyS0 quiet loglevel=3",
                "-serial",
                format!("file:{}", serial.display()).as_str(),
                "-serial",
                format!("tcp:127.0.0.1:{cmd_port},server=on,wait=off").as_str(),
                "-device",
                "qemu-xhci",
                "-device",
                "usb-tablet",
                "-spice",
                format!(
                    "port={spice_port},addr=127.0.0.1,disable-ticketing=on,\
                     streaming-video=off,jpeg-wan-compression=never,\
                     zlib-glz-wan-compression=never"
                )
                .as_str(),
                "-qmp",
                format!("tcp:127.0.0.1:{qmp_port},server=on,wait=off").as_str(),
            ])
            .stdout(Stdio::from(log.try_clone().expect("clone the QEMU log")))
            .stderr(Stdio::from(log))
            .spawn()
            .expect("start qemu-system-x86_64 — is QEMU installed?");

        // Wait up to 20 s for the guest; fail early with QEMU's output.
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(status) = child.try_wait().expect("check QEMU") {
                let output = std::fs::read_to_string(&qemu_log).unwrap_or_default();
                panic!("QEMU ended early with {status}:\n{output}");
            }
            let ready = std::fs::read_to_string(&serial)
                .map(|log| log.contains("READY"))
                .unwrap_or(false);
            if ready {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the guest did not print READY within 20 s"
            );
            std::thread::sleep(Duration::from_millis(100));
        }

        // QMP: connect, greeting, capabilities.
        let mut qmp = BufReader::new(connect(qmp_port, Duration::from_secs(5)));
        let mut greeting = String::new();
        qmp.read_line(&mut greeting).expect("the QMP greeting");
        assert!(greeting.contains("QMP"), "not a QMP greeting: {greeting}");
        let reply = qmp_send(&mut qmp, r#"{"execute":"qmp_capabilities"}"#);
        assert!(
            reply.contains("\"return\""),
            "qmp_capabilities failed: {reply}"
        );

        Guest {
            child,
            spice_port,
            qmp,
            commands: connect(cmd_port, Duration::from_secs(10)),
            dir,
            serial,
        }
    }

    /// Run one QMP command; an error reply fails the test.
    fn qmp(&mut self, json: &str) {
        let reply = qmp_send(&mut self.qmp, json);
        assert!(
            reply.contains("\"return\""),
            "QMP command failed: {reply}"
        );
    }

    /// How many "DONE <line>" the serial log holds so far.
    fn done_count(&self, line: &str) -> usize {
        let target = format!("DONE {line}");
        std::fs::read_to_string(&self.serial)
            .map(|log| log.lines().filter(|l| *l == target).count())
            .unwrap_or(0)
    }

    /// Send one guest command and wait up to 5 s for its DONE line.
    fn command(&mut self, line: &str) {
        let before = self.done_count(line);
        writeln!(self.commands, "{line}").expect("write the guest command");
        self.commands.flush().expect("flush the guest command");
        let deadline = Instant::now() + Duration::from_secs(5);
        while self.done_count(line) <= before {
            assert!(
                Instant::now() < deadline,
                "the guest never finished \"{line}\""
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// QMP screendump, parsed into (width, height, RGB bytes).
    fn screenshot(&mut self) -> (u32, u32, Vec<u8>) {
        let file = self.dir.path().join("shot.ppm");
        let _ = std::fs::remove_file(&file);
        self.qmp(&format!(
            r#"{{"execute":"screendump","arguments":{{"filename":"{}"}}}}"#,
            file.display()
        ));
        // The dump lands just after the reply; wait for a complete file.
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Ok(bytes) = std::fs::read(&file) {
                if let Some(shot) = parse_ppm(&bytes) {
                    return shot;
                }
            }
            assert!(
                Instant::now() < deadline,
                "screendump never wrote a full {}",
                file.display()
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// A [`SpiceProvider`] against this guest.
    fn connect(&self) -> SpiceProvider {
        SpiceProvider::connect(SpiceTarget {
            host: "127.0.0.1".to_string(),
            port: Some(self.spice_port),
            tls_port: None,
            password: None,
            ca_file: None,
            max_fps: 30,
        })
    }
}

/// Parse a P6 PPM: "P6\n<w> <h>\n255\n" then RGB bytes. None while the
/// file is still being written.
fn parse_ppm(bytes: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let mut ends = [0usize; 3];
    let mut pos = 0;
    for end in &mut ends {
        *end = pos + bytes[pos..].iter().position(|b| *b == b'\n')?;
        pos = *end + 1;
    }
    assert_eq!(
        &bytes[..ends[0]],
        &b"P6"[..],
        "screendump is not a P6 file"
    );
    let mut dims = std::str::from_utf8(&bytes[ends[0] + 1..ends[1]])
        .ok()?
        .split_whitespace();
    let w: u32 = dims.next()?.parse().ok()?;
    let h: u32 = dims.next()?.parse().ok()?;
    assert_eq!(
        &bytes[ends[1] + 1..ends[2]],
        &b"255"[..],
        "unexpected PPM maxval"
    );
    let rgb = &bytes[pos..];
    let len = w as usize * h as usize * 3;
    if rgb.len() < len {
        return None;
    }
    Some((w, h, rgb[..len].to_vec()))
}

/// Collect every frame for `time`, failing on end of stream.
fn frames_for(provider: &mut SpiceProvider, time: Duration) -> Vec<(u32, u32, Vec<u8>)> {
    let mut frames = Vec::new();
    let start = Instant::now();
    let deadline = start + time;
    while Instant::now() < deadline {
        match provider.next_frame_rgba() {
            RgbaOutcome::Frame(w, h, rgba) => {
                frames.push((w, h, rgba));
            }
            RgbaOutcome::Failed(reason) => {
                panic!("the SPICE session failed: {reason}");
            }
            RgbaOutcome::NoFrame | RgbaOutcome::Unavailable => {
                if provider.is_end_of_stream() {
                    panic!(
                        "the SPICE session ended: {:?}",
                        provider.last_error()
                    );
                }
            }
        }
    }
    frames
}

/// Assert a frame equals a screendump. With `skip_pointer`, pixels may differ
/// only where the frame is magenta (the hardware cursor), at most 256 of them.
fn assert_same(
    frame: &(u32, u32, Vec<u8>),
    shot: &(u32, u32, Vec<u8>),
    skip_pointer: bool,
) {
    let (fw, fh, fp) = frame;
    let (sw, sh, sp) = shot;
    assert!(
        (fw, fh) == (sw, sh),
        "size mismatch: frame {fw}x{fh}, screenshot {sw}x{sh}"
    );
    let pixels = (*fw as usize) * (*fh as usize);
    assert_eq!(fp.len(), pixels * 4, "the frame is not RGBA8");
    assert_eq!(sp.len(), pixels * 3, "the screenshot is not RGB8");
    let mut diffs = 0usize;
    let mut first = Vec::new();
    let mut magenta = 0usize;
    for i in 0..pixels {
        let x = i as u32 % fw;
        let y = i as u32 / fw;
        let fa = i * 4;
        let sa = i * 3;
        assert_eq!(fp[fa + 3], 255, "alpha is not 255 at pixel ({x}, {y})");
        if fp[fa..fa + 3] != sp[sa..sa + 3] {
            diffs += 1;
            if fp[fa..fa + 3] == MAGENTA {
                magenta += 1;
            }
            if first.len() < 5 {
                first.push(format!(
                    "pixel ({x}, {y}): frame {:02X?}, screenshot {:02X?}",
                    &fp[fa..fa + 3],
                    &sp[sa..sa + 3]
                ));
            }
        }
    }
    let ok = if skip_pointer {
        diffs == magenta && magenta <= MAX_POINTER_PIXELS
    } else {
        diffs == 0
    };
    assert!(
        ok,
        "{} pixels differ{}:\n{}",
        diffs,
        if skip_pointer {
            format!(" ({} of them magenta)", magenta)
        } else {
            String::new()
        },
        first.join("\n")
    );
}

/// P1: the first picture the guest paints matches the screendump.
#[test]
#[ignore = "needs QEMU and the test guest"]
fn p1_first_picture_matches() {
    let mut guest = Guest::start();
    let mut provider = guest.connect();
    let frames = frames_for(&mut provider, Duration::from_secs(2));
    assert!(
        (1..=3).contains(&frames.len()),
        "expected 1..=3 frames in 2 s, got {}",
        frames.len()
    );
    let shot = guest.screenshot();
    assert_same(frames.last().expect("at least one frame"), &shot, true);
}

/// P5: a still screen sends nothing; a change sends one picture.
#[test]
#[ignore = "needs QEMU and the test guest"]
fn p5_still_then_change() {
    let mut guest = Guest::start();
    let mut provider = guest.connect();
    let first = frames_for(&mut provider, Duration::from_secs(2));
    assert!(
        (1..=3).contains(&first.len()),
        "expected 1..=3 frames in the first 2 s, got {}",
        first.len()
    );
    let still = frames_for(&mut provider, Duration::from_secs(1));
    assert_eq!(still.len(), 0, "a still screen sent {} frames", still.len());

    guest.command("fill 100 100 50 40 FF8000");
    let after = frames_for(&mut provider, Duration::from_secs(1));
    assert!(
        (1..=2).contains(&after.len()),
        "expected 1..=2 frames after the fill, got {}",
        after.len()
    );
    let last = after.last().expect("at least one frame");
    let shot = guest.screenshot();
    assert_same(last, &shot, true);
    let (w, _, rgba) = last;
    let at = (110 + 110 * *w) as usize * 4;
    assert_eq!(
        &rgba[at..at + 3],
        &[0xFF, 0x80, 0x00],
        "the filled pixel at (110, 110) is not FF8000"
    );
}

/// P3: a resize delivers new-size pictures, none of them black.
#[test]
#[ignore = "needs QEMU and the test guest"]
fn p3_resize() {
    let mut guest = Guest::start();
    let mut provider = guest.connect();
    let before = frames_for(&mut provider, Duration::from_secs(2));
    assert!(
        !before.is_empty(),
        "no frame at the original size within 2 s"
    );

    guest.command("resize 800x600");
    let after = frames_for(&mut provider, Duration::from_secs(2));
    assert!(!after.is_empty(), "no frame within 2 s after the resize");
    for (w, h, rgba) in &after {
        assert!(
            rgba.chunks(4).any(|px| px[..3] != [0, 0, 0]),
            "a frame after the resize is all black ({w}x{h})"
        );
    }
    let last = after.last().expect("at least one frame");
    assert_eq!(
        (last.0, last.1),
        (800, 600),
        "the last frame is {}x{}, not 800x600",
        last.0,
        last.1
    );
    let shot = guest.screenshot();
    assert_same(last, &shot, true);

    // A fill still works at the new size.
    guest.command("fill 10 10 30 30 00FF00");
    let filled = frames_for(&mut provider, Duration::from_secs(1));
    assert!(
        (1..=2).contains(&filled.len()),
        "expected 1..=2 frames after the fill, got {}",
        filled.len()
    );
    let last = filled.last().expect("at least one frame");
    let shot = guest.screenshot();
    assert_same(last, &shot, true);
    let (w, _, rgba) = last;
    let at = (10 + 10 * *w) as usize * 4;
    assert_eq!(
        &rgba[at..at + 3],
        &[0x00, 0xFF, 0x00],
        "the filled pixel at (10, 10) is not 00FF00"
    );
}
/// A server that moves the session elsewhere ends it, and the other host
/// never hears from us: the library would give it the password (E3).
#[test]
#[ignore = "needs QEMU and the test guest"]
fn e3_a_migration_ends_the_session_and_connects_nowhere() {
    let guest = Guest::start();
    let mut provider = guest.connect();
    assert!(!frames_for(&mut provider, Duration::from_secs(1)).is_empty());
    let other = TcpListener::bind("127.0.0.1:0").expect("bind the other host");
    let port = other.local_addr().expect("local addr").port();
    other.set_nonblocking(true).expect("nonblocking");
    writeln!(
        guest.qmp.get_ref(),
        r#"{{"execute":"client_migrate_info","arguments":{{"protocol":"spice","hostname":"127.0.0.1","port":{port}}}}}"#
    )
    .expect("ask QEMU to move its client");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !provider.is_end_of_stream() {
        assert!(Instant::now() < deadline, "the session went on");
        let _ = provider.next_frame_rgba();
    }
    assert!(
        matches!(provider.last_error(), Some(SpiceError::ConnectionLost { .. })),
        "unexpected end: {:?}",
        provider.last_error()
    );
    std::thread::sleep(Duration::from_secs(1));
    assert!(other.accept().is_err(), "the other host saw a connection");
    // The first session is really gone: the server takes a new one.
    drop(provider);
    let mut again = guest.connect();
    assert!(!frames_for(&mut again, Duration::from_secs(1)).is_empty());
}

/// D2: a new session right after a drop, several times in a row.
#[test]
#[ignore = "needs QEMU and the test guest"]
fn d2_dropping_and_connecting_again_works_every_time() {
    let guest = Guest::start();
    let mut provider = guest.connect();
    for round in 0..5 {
        let frames = frames_for(&mut provider, Duration::from_millis(700));
        assert!(!frames.is_empty(), "no picture in round {round}");
        drop(provider);
        provider = guest.connect();
    }
}
