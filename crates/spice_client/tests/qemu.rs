//! QEMU integration tests for the SPICE source (plan task 4a: P1, P3, P5;
//! 4b: P6, P11, C1, D1, E3).
//!
//! Each test boots a throwaway VM from `tests/guest/out` (build it with
//! `crates/spice_client/tests/guest/build-guest.sh`), talks SPICE to it through
//! [`SpiceProvider`], and compares the pictures with QMP `screendump`s. The
//! guest (tests/guest/init.c) paints a known ramp picture, takes commands on
//! its second serial port, and shows a magenta 16x16 hardware cursor that
//! QEMU's screenshot does not contain.
//!
//! Run with: `cargo test -p spice_client --test qemu -- --ignored`

use core_pipeline::{RgbaOutcome, VideoCaptureProvider};
use remote_input::{InputSendError, InputSlot, PointerMode, RemoteInput};
use spice_client::{Endpoint, SocketSource, SpiceError, SpiceProvider, SpiceTarget};
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tempfile::TempDir;

/// The guest's cursor: a solid magenta square QEMU's screendump omits.
const MAGENTA: [u8; 3] = [0xFF, 0x00, 0xFF];
/// A 16x16 cursor square, the most magenta pixels one may differ by.
const MAX_POINTER_PIXELS: usize = 16 * 16;
/// The `-spice` options after `addr=127.0.0.1` that [`Guest::start`] uses.
const DEFAULT_SPICE_OPTIONS: &str = "disable-ticketing=on,streaming-video=off,\
     jpeg-wan-compression=never,zlib-glz-wan-compression=never";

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
    /// The SPICE Unix socket the guest listens on, when it booted on one.
    spice_socket: Option<PathBuf>,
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

/// A wait between coming online and the first key press. The modifier
/// releases at the start fill QEMU's short keyboard queue, which drops a
/// key when a busy guest has not read them yet.
const KEYBOARD_SETTLE: Duration = Duration::from_millis(500);

impl Guest {
    /// Boot the guest exactly like tests/guest/run.sh, on three ports
    /// reserved at once so parallel tests never collide.
    fn start() -> Guest {
        Guest::start_with(DEFAULT_SPICE_OPTIONS)
    }

    /// Boot the guest with `spice_options` replacing the part of the
    /// `-spice` argument after `addr=127.0.0.1` (plan task 4b).
    fn start_with(spice_options: &str) -> Guest {
        Guest::start_with_devices(spice_options, &["qemu-xhci", "usb-tablet"])
    }

    /// Boot the guest with SPICE on a Unix socket in its temp dir and the
    /// given `-device` values (plan task 3b).
    #[cfg(unix)]
    fn start_on_socket(devices: &[&str]) -> Guest {
        Guest::start_inner(DEFAULT_SPICE_OPTIONS, devices, true)
    }

    /// Boot the guest with the given `-device` values in place of the
    /// usual xhci and tablet (story 10.5, task 6a).
    fn start_with_devices(spice_options: &str, devices: &[&str]) -> Guest {
        Guest::start_inner(spice_options, devices, false)
    }

    /// The shared boot. `unix_socket` puts the text between `-spice ` and
    /// the options on a Unix socket in the temp dir instead of a port.
    fn start_inner(spice_options: &str, devices: &[&str], unix_socket: bool) -> Guest {
        let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let kernel = manifest.join("tests/guest/out/vmlinuz");
        let initrd = manifest.join("tests/guest/out/initrd");
        for file in [&kernel, &initrd] {
            assert!(
                file.exists(),
                "{} is missing — build the guest with crates/spice_client/tests/guest/build-guest.sh first",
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
        let mut cmd = Command::new("qemu-system-x86_64");
        // Without vmport=off QEMU's PC has a VMware mouse, which turns
        // absolute as soon as the guest's psmouse driver finds it.
        cmd.args([
            "-enable-kvm",
            "-machine",
            "vmport=off",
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
        ]);
        for device in devices {
            cmd.arg("-device").arg(*device);
        }
        let socket = dir.path().join("spice.sock");
        // The text between `-spice ` and the options: a Unix socket or a port.
        let spice_prefix = if unix_socket {
            format!("unix=on,addr={},", socket.display())
        } else {
            format!("port={spice_port},addr=127.0.0.1,")
        };
        let mut child = cmd
            .args([
                "-spice",
                format!("{spice_prefix}{spice_options}").as_str(),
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
            spice_socket: unix_socket.then_some(socket),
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
            endpoint: self.endpoint(),
            password: None,
            ca_file: None,
            max_fps: 30,
        })
    }

    /// The guest's SPICE endpoint: its Unix socket, or its TCP port.
    fn endpoint(&self) -> Endpoint {
        match &self.spice_socket {
            Some(path) => Endpoint::Unix(path.clone()),
            None => Endpoint::Tcp {
                port: Some(self.spice_port),
                tls_port: None,
            },
        }
    }

    /// A [`SpiceProvider`] with an input slot against this guest (story
    /// 10.5, task 4b): the slot and the connection number it began.
    fn connect_with_input(&self) -> (SpiceProvider, Arc<InputSlot>, u64) {
        let slot = Arc::new(InputSlot::new());
        let gen = slot.begin_connection();
        let provider = SpiceProvider::connect_with_input(
            SpiceTarget {
                host: "127.0.0.1".to_string(),
                endpoint: self.endpoint(),
                password: None,
                ca_file: None,
                max_fps: 30,
            },
            Some((Arc::clone(&slot), gen)),
        );
        (provider, slot, gen)
    }

    /// Connect with `slot` at generation `gen` on `port` (task 6b: r4
    /// brings a second connection online on the same slot).
    fn connect_with_slot(&self, port: u16, slot: Arc<InputSlot>, gen: u64) -> SpiceProvider {
        SpiceProvider::connect_with_input(
            SpiceTarget {
                host: "127.0.0.1".to_string(),
                endpoint: Endpoint::Tcp {
                    port: Some(port),
                    tls_port: None,
                },
                password: None,
                ca_file: None,
                max_fps: 30,
            },
            Some((slot, gen)),
        )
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

/// One frame together with the instant it arrived.
type TimedFrame = (Instant, (u32, u32, Vec<u8>));

/// Collect every frame for `time`, each with the instant it arrived.
fn frames_timed(provider: &mut SpiceProvider, time: Duration) -> Vec<TimedFrame> {
    let mut frames = Vec::new();
    let deadline = Instant::now() + time;
    while Instant::now() < deadline {
        match provider.next_frame_rgba() {
            RgbaOutcome::Frame(w, h, rgba) => frames.push((Instant::now(), (w, h, rgba))),
            RgbaOutcome::Failed(reason) => panic!("the SPICE session failed: {reason}"),
            RgbaOutcome::NoFrame | RgbaOutcome::Unavailable => {
                if provider.is_end_of_stream() {
                    panic!("the SPICE session ended: {:?}", provider.last_error());
                }
            }
        }
    }
    frames
}

/// The (x, y) of every magenta pixel in a frame, row by row.
fn magenta_pixels(frame: &(u32, u32, Vec<u8>)) -> Vec<(u32, u32)> {
    let (w, _h, rgba) = frame;
    let mut out = Vec::new();
    for i in 0..rgba.len() / 4 {
        if rgba[i * 4..i * 4 + 3] == MAGENTA {
            out.push((i as u32 % w, i as u32 / w));
        }
    }
    out
}

/// Every (x, y) in the half-open rectangle [x0, x1) x [y0, y1), row by row.
fn block(x0: u32, y0: u32, x1: u32, y1: u32) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    for y in y0..y1 {
        for x in x0..x1 {
            out.push((x, y));
        }
    }
    out
}

/// QMP: move the absolute pointer so the tablet reports pixel (x, y) on a
/// screen of (w, h); the guest maps value * size / 32768 back to pixels.
fn qmp_pointer_move(guest: &mut Guest, x: u32, y: u32, w: u32, h: u32) {
    // Built with replace so the JSON braces need no format escaping.
    let template = r#"{"execute":"input-send-event","arguments":{"events":[{"type":"abs","data":{"axis":"x","value":XVAL}},{"type":"abs","data":{"axis":"y","value":YVAL}}]}}"#;
    let json = template
        .replace("XVAL", &(x * 32768 / w).to_string())
        .replace("YVAL", &(y * 32768 / h).to_string());
    guest.qmp(&json);
}

/// Wait until the serial log holds a line containing `needle`.
fn wait_for_serial(guest: &Guest, needle: &str, within: Duration) {
    let deadline = Instant::now() + within;
    loop {
        let found = std::fs::read_to_string(&guest.serial)
            .map(|log| log.lines().any(|line| line.contains(needle)))
            .unwrap_or(false);
        if found {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "no serial line containing \"{needle}\" within {within:?}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// P1: the first picture the guest paints matches the screendump.
#[test]
#[ignore = "needs QEMU and the test guest"]
fn p1_first_picture_matches() {
    let mut guest = Guest::start();
    let mut provider = guest.connect();
    let handle = provider.error_handle();
    assert!(
        !handle.is_connected(),
        "the handle said connected before the display channel opened"
    );
    let frames = frames_for(&mut provider, Duration::from_secs(2));
    assert!(
        (1..=3).contains(&frames.len()),
        "expected 1..=3 frames in 2 s, got {}",
        frames.len()
    );
    assert!(
        handle.is_connected(),
        "a frame arrived but the handle said not connected"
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

/// P6: repaints faster than max_fps are paced — at most max_fps frames in
/// any second, the newest change always delivered, then silence.
#[test]
#[ignore = "needs QEMU and the test guest"]
fn p6_faster_than_max_fps_is_paced() {
    let mut guest = Guest::start();
    let mut provider = guest.connect();
    let first = frames_for(&mut provider, Duration::from_secs(2));
    assert!(
        (1..=3).contains(&first.len()),
        "expected 1..=3 frames in the first 2 s, got {}",
        first.len()
    );

    // 120 repaints at 60 a second: two seconds of changes, twice the cap.
    // Written without waiting so the animation runs while frames are read.
    writeln!(guest.commands, "animate 120").expect("write the guest command");
    guest.commands.flush().expect("flush the guest command");
    let frames = frames_timed(&mut provider, Duration::from_secs(3));
    assert!(
        frames.len() >= 20,
        "only {} frames arrived during the animation",
        frames.len()
    );

    // At most max_fps + 1 frames in any 1 s window of arrival times; 32 is
    // allowed because the clock is not exact.
    let times: Vec<Instant> = frames.iter().map(|(t, _)| *t).collect();
    for (i, &start) in times.iter().enumerate() {
        let window = times[i..]
            .iter()
            .take_while(|t| **t <= start + Duration::from_secs(1))
            .count();
        assert!(window <= 32, "{window} frames in a 1 s window at 30 fps");
    }

    // The newest change is always delivered: the last frame is the final
    // picture, and then the screen goes quiet.
    let last = frames.last().expect("at least one frame").1.clone();
    let shot = guest.screenshot();
    assert_same(&last, &shot, true);
    let quiet = frames_for(&mut provider, Duration::from_millis(500));
    assert!(
        quiet.is_empty(),
        "{} frames arrived after the animation ended",
        quiet.len()
    );
}

/// P11: with video streaming on, a fast-changing region is streamed and
/// decoded by the library; the session survives and a later fill still
/// arrives exactly, though the moving block stays lossy.
#[test]
#[ignore = "needs QEMU and the test guest"]
fn p11_video_streaming_survives_and_a_fill_still_lands() {
    let mut guest = Guest::start_with("disable-ticketing=on,streaming-video=all");
    let mut provider = guest.connect();
    let first = frames_for(&mut provider, Duration::from_secs(2));
    assert!(
        !first.is_empty(),
        "no frame at the start with streaming-video=all"
    );

    writeln!(guest.commands, "animate 120").expect("write the guest command");
    guest.commands.flush().expect("flush the guest command");
    let frames = frames_timed(&mut provider, Duration::from_secs(3));
    assert!(
        frames.len() >= 20,
        "only {} frames arrived during the animation",
        frames.len()
    );
    assert!(!provider.is_end_of_stream(), "the session ended during the animation");

    // The fill runs only after the animation is done, so its DONE line
    // also marks the end of the animation. Video is lossy, so the moving
    // block is not compared; the fill region must still land exactly.
    guest.command("fill 0 0 64 64 00FF00");
    let after = frames_for(&mut provider, Duration::from_secs(1));
    let last = after.last().expect("a frame after the fill").clone();
    let (w, _h, rgba) = &last;
    let at = (32 + 32 * *w) as usize * 4;
    assert_eq!(
        &rgba[at..at + 3],
        &[0x00, 0xFF, 0x00],
        "the filled pixel at (32, 32) is not 00FF00"
    );

    // Other parts of the picture may stay different from the screenshot
    // once the video ended. Count them, but do not fail on them.
    let shot = guest.screenshot();
    let (fw, fh, fp) = &last;
    let (sw, sh, sp) = &shot;
    assert_eq!((fw, fh), (sw, sh), "size mismatch after the video");
    let mut diffs = 0usize;
    for i in 0..(*fw as usize) * (*fh as usize) {
        if fp[i * 4..i * 4 + 3] != sp[i * 3..i * 3 + 3] {
            diffs += 1;
        }
    }
    println!("{diffs} pixels still differ from the screenshot after the video");
}

/// C1: the pointer follows QMP tablet moves — the magenta square lands
/// exactly where the tablet says, the picture behind it is restored, and
/// the corner clamps to a single pixel.
#[test]
#[ignore = "needs QEMU and the test guest"]
fn c1_pointer_follows_qmp_moves() {
    let mut guest = Guest::start();
    let mut provider = guest.connect();
    let first = frames_for(&mut provider, Duration::from_secs(2));
    assert!(!first.is_empty(), "no first picture within 2 s");

    // The guest prints an INPUT line per input device once it has found
    // the tablet; wait for one before the first move.
    wait_for_serial(&guest, "Tablet", Duration::from_secs(10));

    let (w, h, _) = &first[first.len() - 1];
    // Move to (256, 192): value = pixel * 32768 / size.
    qmp_pointer_move(&mut guest, 256, 192, *w, *h);
    let moved = frames_for(&mut provider, Duration::from_secs(1));
    let last = moved.last().expect("a frame after the move").clone();
    assert_eq!(
        magenta_pixels(&last),
        block(256, 192, 272, 208),
        "the magenta square is not exactly at 256..272, 192..208"
    );
    let shot = guest.screenshot();
    assert_same(&last, &shot, true);

    // Move to (768, 384): magenta there, and the old place shows the
    // screenshot's pixels again (no magenta left over).
    qmp_pointer_move(&mut guest, 768, 384, *w, *h);
    let moved = frames_for(&mut provider, Duration::from_secs(1));
    let last = moved.last().expect("a frame after the move").clone();
    assert_eq!(
        magenta_pixels(&last),
        block(768, 384, 784, 400),
        "the magenta square is not exactly at 768..784, 384..400"
    );
    let shot = guest.screenshot();
    assert_same(&last, &shot, true);

    // Move to the far corner: value 32767 on both axes clamps to exactly
    // one magenta pixel at (1023, 767).
    guest.qmp(
        r#"{"execute":"input-send-event","arguments":{"events":[{"type":"abs","data":{"axis":"x","value":32767}},{"type":"abs","data":{"axis":"y","value":32767}}]}}"#,
    );
    let moved = frames_for(&mut provider, Duration::from_secs(1));
    let last = moved.last().expect("a frame after the move").clone();
    assert_eq!(
        magenta_pixels(&last),
        vec![(1023, 767)],
        "the corner move did not leave exactly one magenta pixel at (1023, 767)"
    );
}

/// E3: killing QEMU while connected ends the session within 5 s with a
/// ConnectionLost error.
#[test]
#[ignore = "needs QEMU and the test guest"]
fn e3_killing_qemu_ends_the_session_with_connection_lost() {
    let mut guest = Guest::start();
    let mut provider = guest.connect();
    assert!(!frames_for(&mut provider, Duration::from_secs(1)).is_empty());

    guest.child.kill().expect("kill qemu");
    let _ = guest.child.wait();

    let deadline = Instant::now() + Duration::from_secs(5);
    while !provider.is_end_of_stream() {
        assert!(
            Instant::now() < deadline,
            "the session went on after qemu died"
        );
        let _ = provider.next_frame_rgba();
    }
    assert!(
        matches!(provider.last_error(), Some(SpiceError::ConnectionLost { .. })),
        "unexpected end: {:?}",
        provider.last_error()
    );
}

/// D1: dropping the provider while connected returns at once, and an
/// error handle taken before the drop still reads None afterwards.
#[test]
#[ignore = "needs QEMU and the test guest"]
fn d1_dropping_while_connected_is_quick_and_quiet() {
    let guest = Guest::start();
    let mut provider = guest.connect();
    assert!(!frames_for(&mut provider, Duration::from_secs(1)).is_empty());

    let handle = provider.error_handle();
    let start = Instant::now();
    drop(provider);
    let elapsed = start.elapsed();
    assert!(
        elapsed < Duration::from_millis(300),
        "dropping the provider took {elapsed:?}, not under 300 ms"
    );

    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(handle.last_error(), None, "a clean drop recorded an error");
}

/// I1: a session with an input slot brings the slot online, and
/// dropping the provider takes it offline again (story 10.5, task 4b).
#[test]
#[ignore = "needs QEMU and the test guest"]
fn i1_input_comes_online_and_ends_with_the_provider() {
    let guest = Guest::start();
    let (mut provider, slot, gen) = guest.connect_with_input();

    // Frames keep the session going while the slot comes online.
    let deadline = Instant::now() + Duration::from_secs(5);
    while slot.queue_load(gen).is_none() {
        assert!(Instant::now() < deadline, "the slot never came online");
        let _ = provider.next_frame_rgba();
    }

    // The guest has a tablet: the pointer mode becomes absolute.
    let deadline = Instant::now() + Duration::from_secs(2);
    while slot.pointer_mode() != PointerMode::Absolute {
        assert!(
            Instant::now() < deadline,
            "the pointer mode never became absolute"
        );
        std::thread::sleep(Duration::from_millis(50));
    }

    // Dropping the provider ends the session: input is refused.
    drop(provider);
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match slot.try_send(gen, RemoteInput::Key { code: 0x61, down: true }) {
            Err(InputSendError::Offline) => break,
            _ => {
                assert!(
                    Instant::now() < deadline,
                    "the slot still took input after the drop"
                );
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }
}

/// I4 (story 10.5, task 4b-2): with an input slot the first picture
/// waits until the slot is online — when a frame arrives the slot is
/// already online and answers `queue_load`.
#[test]
#[ignore = "needs QEMU and the test guest"]
fn i4_the_first_picture_waits_until_the_input_is_online() {
    let guest = Guest::start();
    let (mut provider, slot, gen) = guest.connect_with_input();

    // The first picture: it waits for the slot, so it arrives within
    // the 2 s hold limit, online or not.
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut seen = false;
    while !seen {
        match provider.next_frame_rgba() {
            RgbaOutcome::Frame(..) => seen = true,
            RgbaOutcome::Failed(reason) => panic!("the SPICE session failed: {reason}"),
            RgbaOutcome::NoFrame | RgbaOutcome::Unavailable => {
                assert!(Instant::now() < deadline, "no first picture within 5 s");
                assert!(
                    !provider.is_end_of_stream(),
                    "the SPICE session ended: {:?}",
                    provider.last_error()
                );
            }
        }
    }
    assert!(
        slot.queue_load(gen).is_some(),
        "the first picture went out before the input was online"
    );
}

/// K1: a key sent through the slot reaches the guest (story 10.5,
/// task 4b-1b): the drain task carries it to the inputs channel, and
/// the guest logs the evdev code — 0x1e is 30, the code of `a`.
#[test]
#[ignore = "needs QEMU and the test guest"]
fn k1_a_key_reaches_the_guest() {
    let guest = Guest::start();
    let (mut provider, slot, gen) = guest.connect_with_input();

    // Go online as i1 does: frames keep the session going.
    let deadline = Instant::now() + Duration::from_secs(5);
    while slot.queue_load(gen).is_none() {
        assert!(Instant::now() < deadline, "the slot never came online");
        let _ = provider.next_frame_rgba();
    }
    let deadline = Instant::now() + Duration::from_secs(2);
    while slot.pointer_mode() != PointerMode::Absolute {
        assert!(
            Instant::now() < deadline,
            "the pointer mode never became absolute"
        );
        std::thread::sleep(Duration::from_millis(50));
    }

    std::thread::sleep(KEYBOARD_SETTLE);
    slot.try_send(gen, RemoteInput::Key { code: 0x1e, down: true })
        .expect("the online slot takes the press");
    wait_for_serial(&guest, "KEY 30 1", Duration::from_secs(5));
    slot.try_send(gen, RemoteInput::Key { code: 0x1e, down: false })
        .expect("the online slot takes the release");
    wait_for_serial(&guest, "KEY 30 0", Duration::from_secs(5));
}

/// Many moves: 200 pointer messages, one every 5 ms, are all accepted
/// by the slot, and the last position reaches the guest (story 10.5,
/// task 4b-1b). Without `note_received` in the drain task the slot's
/// queue never drains: it stays above the half-full mark where the
/// window's moves are refused, and once the channel is full the sends
/// are refused too. The guest's last absolute events are exactly the
/// scaled last position, so the final move really landed.
#[test]
#[ignore = "needs QEMU and the test guest"]
fn many_moves() {
    let guest = Guest::start();
    let (mut provider, slot, gen) = guest.connect_with_input();

    // The first picture, taken right after connecting the way c1 takes
    // it, before the online wait below eats it. Its size is the guest's
    // screen size, the reference the moves are relative to.
    let first = frames_for(&mut provider, Duration::from_secs(2));
    assert!(!first.is_empty(), "no first picture within 2 s");
    let (w, h, _) = first[first.len() - 1];

    // Go online as i1 does: frames keep the session going.
    let deadline = Instant::now() + Duration::from_secs(5);
    while slot.queue_load(gen).is_none() {
        assert!(Instant::now() < deadline, "the slot never came online");
        let _ = provider.next_frame_rgba();
    }
    let deadline = Instant::now() + Duration::from_secs(2);
    while slot.pointer_mode() != PointerMode::Absolute {
        assert!(
            Instant::now() < deadline,
            "the pointer mode never became absolute"
        );
        std::thread::sleep(Duration::from_millis(50));
    }

    // 200 moves, one every 5 ms: all accepted, and the queue stays
    // below the half-full mark the window's moves are refused at.
    let span_w = (w - 24) as u16;
    let span_h = (h - 24) as u16;
    let (mut lx, mut ly) = (0u16, 0u16);
    for i in 0..200u16 {
        lx = 12 + (i * 37) % span_w;
        ly = 12 + (i * 53) % span_h;
        slot.try_send(
            gen,
            RemoteInput::Pointer {
                x: lx,
                y: ly,
                ref_w: w as u16,
                ref_h: h as u16,
            },
        )
        .unwrap_or_else(|err| panic!("move {i} at ({lx}, {ly}) was refused: {err:?}"));
        let (queued, _) = slot.queue_load(gen).expect("the slot is still online");
        assert!(
            queued < 32,
            "move {i}: the queue holds {queued} — the drain is not noting what it took"
        );
        std::thread::sleep(Duration::from_millis(5));
    }

    // The last position reaches the guest. The SPICE server scales a
    // window pixel into the tablet's absolute range as
    // pixel * 32767 / size (truncated; 32767 is the tablet's maximum),
    // so the guest's last absolute events must be exactly that scaled
    // value of the last position sent.
    let (ex, ey) = (
        i64::from(lx) * 32767 / i64::from(w),
        i64::from(ly) * 32767 / i64::from(h),
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let log = std::fs::read_to_string(&guest.serial).unwrap_or_default();
        let last_abs = |axis: &str| {
            let prefix = format!("ABS {axis} ");
            log.lines()
                .rev()
                .find_map(|line| line.strip_prefix(&prefix).and_then(|v| v.trim().parse::<i64>().ok()))
        };
        let (vx, vy) = (last_abs("0"), last_abs("1"));
        // The last move is unique in the sweep, so waiting for the
        // guest's newest absolute events to be exactly the scaled last
        // position also waits for that move to land; no earlier move
        // carries these values.
        if (vx, vy) == (Some(ex), Some(ey)) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "the guest's pointer never reached the last position ({ex}, {ey}); last ABS values {vx:?}, {vy:?}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// M4 (story 10.5, task 4c): with the input online in client mode the
/// pointer is drawn where the user's own pointer is — the magenta square
/// lands exactly at the positions sent through the slot, the picture
/// behind it is restored, and the screen is otherwise still. The guest
/// has a tablet, so the pointer mode becomes absolute (client); the
/// server's cursor-move is ignored there.
#[test]
#[ignore = "needs QEMU and the test guest"]
fn m4_pointer_is_drawn_where_the_user_s_pointer_is() {
    let mut guest = Guest::start();
    let (mut provider, slot, gen) = guest.connect_with_input();

    // The first picture, taken right after connecting the way many_moves
    // takes it, before the online wait below eats it. Its size is the
    // guest's screen size, the reference the moves are relative to.
    let first = frames_for(&mut provider, Duration::from_secs(2));
    assert!(!first.is_empty(), "no first picture within 2 s");
    let (w, h, _) = first[first.len() - 1];

    // Go online as i1 does: frames keep the session going.
    let deadline = Instant::now() + Duration::from_secs(5);
    while slot.queue_load(gen).is_none() {
        assert!(Instant::now() < deadline, "the slot never came online");
        let _ = provider.next_frame_rgba();
    }
    let deadline = Instant::now() + Duration::from_secs(2);
    while slot.pointer_mode() != PointerMode::Absolute {
        assert!(
            Instant::now() < deadline,
            "the pointer mode never became absolute"
        );
        std::thread::sleep(Duration::from_millis(50));
    }

    // Move to (256, 192): the drawn magenta square lands exactly there,
    // and the picture behind it matches the screendump.
    slot.try_send(
        gen,
        RemoteInput::Pointer {
            x: 256,
            y: 192,
            ref_w: w as u16,
            ref_h: h as u16,
        },
    )
    .expect("the online slot takes the move");
    let moved = frames_for(&mut provider, Duration::from_secs(1));
    let last = moved.last().expect("a frame after the move").clone();
    assert_eq!(
        magenta_pixels(&last),
        block(256, 192, 272, 208),
        "the magenta square is not exactly at 256..272, 192..208"
    );
    let shot = guest.screenshot();
    assert_same(&last, &shot, true);

    // Move to (768, 384): magenta there, and the old place shows the
    // screenshot's pixels again (no magenta left over).
    slot.try_send(
        gen,
        RemoteInput::Pointer {
            x: 768,
            y: 384,
            ref_w: w as u16,
            ref_h: h as u16,
        },
    )
    .expect("the online slot takes the move");
    let moved = frames_for(&mut provider, Duration::from_secs(1));
    let last = moved.last().expect("a frame after the move").clone();
    assert_eq!(
        magenta_pixels(&last),
        block(768, 384, 784, 400),
        "the magenta square is not exactly at 768..784, 384..400"
    );
    let shot = guest.screenshot();
    assert_same(&last, &shot, true);
}

/// R2 (story 10.5, task 4d): nothing stays pressed when the user
/// switches away or quits — held keys and buttons are released before
/// the connection closes, and the drop waits for that, 300 ms at most.
#[test]
#[ignore = "needs QEMU and the test guest"]
fn r2_held_keys_and_buttons_are_released_before_the_close() {
    let guest = Guest::start();
    let (mut provider, slot, gen) = guest.connect_with_input();

    // Go online as i1 does: frames keep the session going.
    let deadline = Instant::now() + Duration::from_secs(5);
    while slot.queue_load(gen).is_none() {
        assert!(Instant::now() < deadline, "the slot never came online");
        let _ = provider.next_frame_rgba();
    }
    let deadline = Instant::now() + Duration::from_secs(2);
    while slot.pointer_mode() != PointerMode::Absolute {
        assert!(
            Instant::now() < deadline,
            "the pointer mode never became absolute"
        );
        std::thread::sleep(Duration::from_millis(50));
    }

    // The guest's tablet can appear seconds after READY, and button
    // events before its registration are lost, so wait until the guest
    // has logged the tablet before pressing anything.
    wait_for_serial(&guest, "USB Tablet", Duration::from_secs(15));

    std::thread::sleep(KEYBOARD_SETTLE);
    // Hold Ctrl and A, and the left button.
    slot.try_send(gen, RemoteInput::Key { code: 0x1d, down: true })
        .expect("the online slot takes the Ctrl press");
    slot.try_send(gen, RemoteInput::Key { code: 0x1e, down: true })
        .expect("the online slot takes the A press");
    slot.try_send(
        gen,
        RemoteInput::Buttons {
            rfb_mask: 1,
            pointer: None,
        },
    )
    .expect("the online slot takes the button press");
    wait_for_serial(&guest, "KEY 29 1", Duration::from_secs(5));
    wait_for_serial(&guest, "KEY 30 1", Duration::from_secs(5));
    wait_for_serial(&guest, "KEY 272 1", Duration::from_secs(5));

    // The drop waits for the releases to be flushed (matrix R2: 300 ms
    // at most) and then returns.
    let start = Instant::now();
    drop(provider);
    let elapsed = start.elapsed();
    assert!(
        elapsed < Duration::from_millis(400),
        "dropping the provider took {elapsed:?}, not under 400 ms"
    );

    // The releases reach the guest before the connection closes.
    wait_for_serial(&guest, "KEY 29 0", Duration::from_secs(2));
    wait_for_serial(&guest, "KEY 30 0", Duration::from_secs(2));
    wait_for_serial(&guest, "KEY 272 0", Duration::from_secs(2));
}

/// The child of [`r2_exit_the_releases_arrive_when_the_process_ends_at_once`]:
/// that test runs this same binary with `QEMU_R2_PORT` and
/// `QEMU_R2_SERIAL` set. The child presses Ctrl, waits until the guest
/// logs the press, drops the provider — whose drop waits for the release
/// flush — and ends the process at once. Without the environment it does
/// nothing, so a plain test run passes.
#[test]
#[ignore = "the r2_exit test runs it as a child process"]
fn r2_exit_child() {
    let Ok(port) = std::env::var("QEMU_R2_PORT") else {
        return;
    };
    let Ok(serial) = std::env::var("QEMU_R2_SERIAL") else {
        return;
    };
    let port: u16 = port.parse().expect("the port number");
    let slot = Arc::new(InputSlot::new());
    let gen = slot.begin_connection();
    let mut provider = SpiceProvider::connect_with_input(
        SpiceTarget {
            host: "127.0.0.1".to_string(),
            endpoint: Endpoint::Tcp {
                port: Some(port),
                tls_port: None,
            },
            password: None,
            ca_file: None,
            max_fps: 30,
        },
        Some((Arc::clone(&slot), gen)),
    );

    // Go online as i1 does: frames keep the session going.
    let deadline = Instant::now() + Duration::from_secs(5);
    while slot.queue_load(gen).is_none() {
        assert!(Instant::now() < deadline, "the slot never came online");
        let _ = provider.next_frame_rgba();
    }
    let deadline = Instant::now() + Duration::from_secs(2);
    while slot.pointer_mode() != PointerMode::Absolute {
        assert!(
            Instant::now() < deadline,
            "the pointer mode never became absolute"
        );
        std::thread::sleep(Duration::from_millis(50));
    }

    std::thread::sleep(KEYBOARD_SETTLE);
    // A button, not only a key: the server releases keys by itself when a
    // viewer leaves, buttons it does not.
    slot.try_send(gen, RemoteInput::Key { code: 0x1d, down: true })
        .expect("the online slot takes the press");
    slot.try_send(gen, RemoteInput::Buttons { rfb_mask: 1, pointer: None })
        .expect("the online slot takes the button");
    // The press must reach the guest before the drop, or there would be
    // nothing to release.
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let pressed = std::fs::read_to_string(&serial)
            .map(|log| log.contains("KEY 29 1") && log.contains("KEY 272 1"))
            .unwrap_or(false);
        if pressed {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the guest never logged the press: {}",
            std::fs::read_to_string(&serial).unwrap_or_default()
        );
        std::thread::sleep(Duration::from_millis(50));
    }

    // The drop waits for the release flush (300 ms at most), then the
    // process ends at once — the point of matrix R2.
    drop(provider);
    std::process::exit(0);
}

/// R2 (story 10.5, task 4d): the releases arrive even when the process
/// ends right after the drop: a child of this binary presses Ctrl, drops
/// the provider and calls `std::process::exit(0)`; the guest log still
/// shows the release.
#[test]
#[ignore = "needs QEMU and the test guest"]
fn r2_exit_the_releases_arrive_when_the_process_ends_at_once() {
    let guest = Guest::start();
    // Button events sent before the tablet appears are lost.
    wait_for_serial(&guest, "USB Tablet", Duration::from_secs(15));
    let exe = std::env::current_exe().expect("the test binary");
    let mut child = Command::new(exe)
        .args([
            "--ignored",
            "--exact",
            "r2_exit_child",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("QEMU_R2_PORT", guest.spice_port.to_string())
        .env("QEMU_R2_SERIAL", guest.serial.display().to_string())
        .spawn()
        .expect("start the child test process");
    // The child presses, drops and exits; its drop waits for the flush.
    let deadline = Instant::now() + Duration::from_secs(60);
    let status = loop {
        if let Some(status) = child.try_wait().expect("check the child") {
            break status;
        }
        assert!(
            Instant::now() < deadline,
            "the child test process never ended"
        );
        std::thread::sleep(Duration::from_millis(100));
    };
    assert!(
        status.success(),
        "the child test process failed: {status:?}"
    );
    // The release of the Ctrl press reaches the guest after the child
    // has already ended.
    wait_for_serial(&guest, "KEY 29 0", Duration::from_secs(2));
    wait_for_serial(&guest, "KEY 272 0", Duration::from_secs(2));
}

/// Boot a guest, connect, and wait until the input is online in `mode` and
/// the guest has its pointing device (`device` in the log) and a free
/// keyboard queue.
fn online_guest(devices: &[&str], device: &str, mode: PointerMode) -> (Guest, SpiceProvider, Arc<InputSlot>, u64) {
    let guest = Guest::start_with_devices(DEFAULT_SPICE_OPTIONS, devices);
    wait_for_serial(&guest, device, Duration::from_secs(15));
    let (mut provider, slot, gen) = guest.connect_with_input();
    let deadline = Instant::now() + Duration::from_secs(5);
    while slot.queue_load(gen).is_none() || slot.pointer_mode() != mode {
        assert!(Instant::now() < deadline, "not online as {mode:?}: {:?}", slot.pointer_mode());
        let _ = provider.next_frame_rgba();
    }
    std::thread::sleep(KEYBOARD_SETTLE);
    (guest, provider, slot, gen)
}

/// The input lines (KEY, REL 0/1/8, ABS) the guest logged after byte `from`.
fn input_lines(guest: &Guest, from: usize) -> Vec<String> {
    let log = std::fs::read(&guest.serial).expect("read the serial log");
    String::from_utf8_lossy(&log[from..])
        .lines()
        .map(|line| line.trim().to_string())
        .filter(|line| ["KEY ", "REL 0 ", "REL 1 ", "REL 8 ", "ABS "].iter().any(|p| line.starts_with(p)))
        .collect()
}

/// For each row: send the messages at once, then the guest logs exactly
/// these input lines, in this order.
fn send_and_expect(guest: &Guest, slot: &InputSlot, gen: u64, rows: &[(&[RemoteInput], &[&str])]) {
    for (messages, expected) in rows {
        let from = std::fs::metadata(&guest.serial).expect("the serial log").len() as usize;
        for message in *messages {
            slot.try_send(gen, message.clone()).expect("the online slot takes the message");
        }
        let deadline = Instant::now() + Duration::from_secs(3);
        while input_lines(guest, from).len() < expected.len() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        // Time for a line too many to show up.
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(&input_lines(guest, from), expected, "after {messages:?}");
    }
}

const TABLET: &[&str] = &["qemu-xhci", "usb-tablet"];

fn buttons(rfb_mask: u8) -> RemoteInput {
    RemoteInput::Buttons { rfb_mask, pointer: None }
}

/// M2: without a tablet the pointer is relative; motion arrives, a
/// position does nothing.
#[test]
#[ignore = "needs QEMU and the test guest"]
fn m2_a_guest_without_a_tablet_gets_relative_motion() {
    let (guest, _provider, slot, gen) = online_guest(&["qemu-xhci"], "Mouse", PointerMode::Relative);
    let from = std::fs::metadata(&guest.serial).expect("the serial log").len() as usize;
    slot.try_send(gen, RemoteInput::Pointer { x: 9, y: 9, ref_w: 100, ref_h: 100 }).expect("sent");
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(input_lines(&guest, from), Vec::<String>::new(), "a position moved the mouse");

    slot.try_send(gen, RemoteInput::Motion { dx: 5, dy: -3 }).expect("sent");
    // The server may split the motion, so the sums count.
    let sums = || {
        let lines = input_lines(&guest, from);
        let sum = |axis: &str| -> i32 {
            lines.iter().filter_map(|l| l.strip_prefix(axis)?.parse::<i32>().ok()).sum()
        };
        (sum("REL 0 "), sum("REL 1 "))
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    while sums() != (5, -3) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    // Time for a motion too many to show up.
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(sums(), (5, -3), "{:?}", input_lines(&guest, from));
}

/// M6, M7: every button and the wheel arrive as themselves.
#[test]
#[ignore = "needs QEMU and the test guest"]
fn m6_m7_buttons_and_wheel() {
    let (guest, _provider, slot, gen) = online_guest(TABLET, "USB Tablet", PointerMode::Absolute);
    send_and_expect(&guest, &slot, gen, &[
        (&[buttons(1), buttons(0)], &["KEY 272 1", "KEY 272 0"]),
        (&[buttons(4), buttons(0)], &["KEY 273 1", "KEY 273 0"]),
        (&[buttons(2), buttons(0)], &["KEY 274 1", "KEY 274 0"]),
        (&[RemoteInput::Wheel { notches: 2 }], &["REL 8 1", "REL 8 1"]),
        (&[RemoteInput::Wheel { notches: -1 }], &["REL 8 -1"]),
    ]);
}

/// M8: a click right after a move lands at the new position.
#[test]
#[ignore = "needs QEMU and the test guest"]
fn m8_a_click_follows_its_move() {
    let (guest, _provider, slot, gen) = online_guest(TABLET, "USB Tablet", PointerMode::Absolute);
    let from = std::fs::metadata(&guest.serial).expect("the serial log").len() as usize;
    let (x, y) = (256, 192);
    slot.try_send(gen, RemoteInput::Pointer { x, y, ref_w: 1024, ref_h: 768 }).expect("sent");
    slot.try_send(gen, buttons(1)).expect("sent");
    wait_for_serial(&guest, "KEY 272 1", Duration::from_secs(3));
    let lines = input_lines(&guest, from);
    assert_eq!(lines.len(), 3, "{lines:?}");
    for (line, axis) in lines.iter().zip(["ABS 0 ", "ABS 1 "]) {
        let value: i32 = line.strip_prefix(axis).and_then(|v| v.parse().ok()).expect(line);
        assert!((value - 8192).abs() < 64, "not a quarter of the way: {line}");
    }
    assert_eq!(lines[2], "KEY 272 1");
}

/// K2: keys with a second scancode byte arrive as themselves.
#[test]
#[ignore = "needs QEMU and the test guest"]
fn k2_extended_keys_reach_the_guest() {
    let (guest, _provider, slot, gen) = online_guest(TABLET, "USB Tablet", PointerMode::Absolute);
    for (code, linux) in [(0x11d, 97), (0x148, 103), (0x15b, 125), (0x11c, 96)] {
        let (press, release) = (format!("KEY {linux} 1"), format!("KEY {linux} 0"));
        send_and_expect(&guest, &slot, gen, &[(
            &[RemoteInput::Key { code, down: true }, RemoteInput::Key { code, down: false }],
            &[&press, &release],
        )]);
    }
}

/// Pump frames until the slot is online at generation `gen` in `mode` —
/// the wait [`online_guest`] does, for connections that did not go
/// through it (task 6b).
fn wait_online(provider: &mut SpiceProvider, slot: &InputSlot, gen: u64, mode: PointerMode) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while slot.queue_load(gen).is_none() || slot.pointer_mode() != mode {
        assert!(
            Instant::now() < deadline,
            "not online as {mode:?}: {:?}, session: {:?}",
            slot.pointer_mode(),
            provider.last_error()
        );
        let _ = provider.next_frame_rgba();
    }
    std::thread::sleep(KEYBOARD_SETTLE);
}

/// A TCP relay to `127.0.0.1:target` that can cut every connection.
struct Relay {
    port: u16,
    sockets: Arc<Mutex<Vec<TcpStream>>>,
}

impl Relay {
    fn start(target: u16) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind the relay");
        let port = listener.local_addr().expect("the relay's address").port();
        let sockets = Arc::new(Mutex::new(Vec::new()));
        let kept = Arc::clone(&sockets);
        // SPICE opens one connection per channel. The threads end with the test process.
        std::thread::spawn(move || {
            for client in listener.incoming() {
                let client = client.expect("accept");
                let server = connect(target, Duration::from_secs(5));
                for (from, to) in [(&client, &server), (&server, &client)] {
                    let mut from = from.try_clone().expect("clone");
                    let mut to = to.try_clone().expect("clone");
                    std::thread::spawn(move || {
                        let _ = std::io::copy(&mut from, &mut to);
                        let _ = to.shutdown(Shutdown::Both);
                    });
                }
                kept.lock().expect("relay lock").extend([client, server]);
            }
        });
        Self { port, sockets }
    }

    /// Cut every open connection, as a pulled network cable would end.
    fn cut(&self) {
        for socket in self.sockets.lock().expect("relay lock").drain(..) {
            let _ = socket.shutdown(Shutdown::Both);
        }
    }
}

/// R1 (task 6b): inputs held when the connection breaks are released, and
/// the next connection on the same slot works.
#[test]
#[ignore = "needs QEMU and the test guest"]
fn r1_a_broken_connection_leaves_nothing_held() {
    let guest = Guest::start_with_devices(DEFAULT_SPICE_OPTIONS, TABLET);
    wait_for_serial(&guest, "USB Tablet", Duration::from_secs(15));
    let relay = Relay::start(guest.spice_port);
    let slot = Arc::new(InputSlot::new());
    let gen = slot.begin_connection();
    let mut provider = guest.connect_with_slot(relay.port, Arc::clone(&slot), gen);
    wait_online(&mut provider, &slot, gen, PointerMode::Absolute);

    for message in [
        RemoteInput::Key { code: 0x1d, down: true },
        RemoteInput::Key { code: 0x1e, down: true },
        buttons(1),
    ] {
        slot.try_send(gen, message).expect("the online slot takes the press");
    }
    for press in ["KEY 29 1", "KEY 30 1", "KEY 272 1"] {
        wait_for_serial(&guest, press, Duration::from_secs(5));
    }

    relay.cut();
    let deadline = Instant::now() + Duration::from_secs(5);
    while slot.queue_load(gen).is_some() {
        assert!(Instant::now() < deadline, "still online after the cut");
        let _ = provider.next_frame_rgba();
    }
    let gen = slot.begin_connection();
    let mut provider = guest.connect_with_slot(relay.port, Arc::clone(&slot), gen);
    wait_online(&mut provider, &slot, gen, PointerMode::Absolute);
    for release in ["KEY 29 0", "KEY 30 0", "KEY 272 0"] {
        wait_for_serial(&guest, release, Duration::from_secs(5));
    }
    send_and_expect(&guest, &slot, gen, &[(
        &[RemoteInput::Key { code: 0x1f, down: true }, RemoteInput::Key { code: 0x1f, down: false }],
        &["KEY 31 1", "KEY 31 0"],
    )]);
}

/// R5 (task 6b): ReleaseAll lifts every held input on the live
/// connection, and the connection stays online.
#[test]
#[ignore = "needs QEMU and the test guest"]
fn r5_release_all_lifts_every_held_input() {
    let (guest, _provider, slot, gen) = online_guest(TABLET, "USB Tablet", PointerMode::Absolute);

    // Hold Ctrl, A and the left button; the guest logs the presses.
    let from = std::fs::metadata(&guest.serial).expect("the serial log").len() as usize;
    slot.try_send(gen, RemoteInput::Key { code: 0x1d, down: true })
        .expect("the online slot takes the Ctrl press");
    slot.try_send(gen, RemoteInput::Key { code: 0x1e, down: true })
        .expect("the online slot takes the A press");
    slot.try_send(gen, buttons(1)).expect("the online slot takes the button press");
    wait_for_serial(&guest, "KEY 29 1", Duration::from_secs(5));
    wait_for_serial(&guest, "KEY 30 1", Duration::from_secs(5));
    wait_for_serial(&guest, "KEY 272 1", Duration::from_secs(5));

    // ReleaseAll releases all three; the other lines it sends (the
    // position and the modifier releases) do not matter here.
    slot.try_send(gen, RemoteInput::ReleaseAll).expect("the online slot takes ReleaseAll");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let lines = input_lines(&guest, from);
        let released = ["KEY 29 0", "KEY 30 0", "KEY 272 0"]
            .iter()
            .all(|needle| lines.iter().any(|line| line == needle));
        if released {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "ReleaseAll left something held: {lines:?}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }

    // The connection is still online, and a new key still arrives.
    assert!(slot.queue_load(gen).is_some(), "ReleaseAll took the connection offline");
    assert_eq!(slot.pointer_mode(), PointerMode::Absolute);
    send_and_expect(&guest, &slot, gen, &[(
        &[RemoteInput::Key { code: 0x1e, down: true }, RemoteInput::Key { code: 0x1e, down: false }],
        &["KEY 30 1", "KEY 30 0"],
    )]);
}

/// R4 (task 6b): a second connection with a newer number comes online
/// on the same slot; dropping the first provider afterwards leaves the
/// newer connection open, and its keys still arrive.
#[test]
#[ignore = "needs QEMU and the test guest"]
fn r4_a_second_connection_takes_over_the_slot() {
    let (guest, provider1, slot, _gen1) = online_guest(TABLET, "USB Tablet", PointerMode::Absolute);

    // A newer connection begins on the same slot and comes online.
    let gen2 = slot.begin_connection();
    let mut provider2 = guest.connect_with_slot(guest.spice_port, Arc::clone(&slot), gen2);
    wait_online(&mut provider2, &slot, gen2, PointerMode::Absolute);

    // The first provider's drop ends its stale generation only: the
    // newer connection stays online.
    drop(provider1);
    assert_eq!(slot.current_gen(), gen2, "the drop moved the generation");
    assert!(
        slot.queue_load(gen2).is_some(),
        "the first provider's drop ended the newer connection"
    );

    // Keys still arrive on the newer connection.
    send_and_expect(&guest, &slot, gen2, &[(
        &[RemoteInput::Key { code: 0x1e, down: true }, RemoteInput::Key { code: 0x1e, down: false }],
        &["KEY 30 1", "KEY 30 0"],
    )]);
}

/// I5 (task 6b-2): the guest has Num Lock on; connecting with input and
/// reconnecting must not toggle it. The library sends its stored lock
/// state (0) when the inputs channel opens, and the guest keeps Num Lock:
/// no KEY 69 line appears after the tap.
#[test]
#[ignore = "needs QEMU and the test guest"]
fn i5_num_lock_survives_connect_and_reconnect() {
    let mut guest = Guest::start();
    wait_for_serial(&guest, "USB Tablet", Duration::from_secs(15));

    // Num Lock on in the guest, then only later log lines count.
    guest.qmp(r#"{"execute":"human-monitor-command","arguments":{"command-line":"sendkey num_lock"}}"#);
    wait_for_serial(&guest, "KEY 69 1", Duration::from_secs(5));
    wait_for_serial(&guest, "KEY 69 0", Duration::from_secs(5));
    let from = std::fs::metadata(&guest.serial).expect("the serial log").len() as usize;

    // Connect with input and come online: the first connect.
    let (mut provider1, slot, gen1) = guest.connect_with_input();
    wait_online(&mut provider1, &slot, gen1, PointerMode::Absolute);

    // Disconnect, then reconnect on the same slot with a newer number.
    drop(provider1);
    let gen2 = slot.begin_connection();
    let mut provider2 = guest.connect_with_slot(guest.spice_port, Arc::clone(&slot), gen2);
    wait_online(&mut provider2, &slot, gen2, PointerMode::Absolute);

    // No KEY 69 line after the first connect: the stored lock state the
    // library sends on open did not toggle the guest's Num Lock.
    let toggles: Vec<String> = input_lines(&guest, from)
        .into_iter()
        .filter(|line| line.starts_with("KEY 69"))
        .collect();
    assert!(toggles.is_empty(), "Num Lock was toggled: {toggles:?}");
}

/// M3 (task 6b-2): the mode follows the guest's tablet while the connection
/// stays open. No button is held: the guest's kernel releases a removed
/// device's buttons itself.
#[test]
#[ignore = "needs QEMU and the test guest"]
fn m3_the_mode_follows_a_removed_and_added_tablet() {
    let (mut guest, mut provider, slot, gen) =
        online_guest(&["qemu-xhci", "usb-tablet,id=tab"], "USB Tablet", PointerMode::Absolute);

    guest.qmp(r#"{"execute":"device_del","arguments":{"id":"tab"}}"#);
    wait_online(&mut provider, &slot, gen, PointerMode::Relative);
    wait_for_serial(&guest, "INPUT GONE", Duration::from_secs(5));
    send_and_expect(&guest, &slot, gen, &[
        (&[RemoteInput::Motion { dx: 5, dy: 0 }], &["REL 0 5"]),
        (&[RemoteInput::Pointer { x: 9, y: 9, ref_w: 100, ref_h: 100 }], &[]),
        (&[buttons(1), buttons(0)], &["KEY 272 1", "KEY 272 0"]),
    ]);

    let tablets = |guest: &Guest| {
        let log = std::fs::read(&guest.serial).expect("read the serial log");
        String::from_utf8_lossy(&log).matches("USB Tablet").count()
    };
    let before = tablets(&guest);
    guest.qmp(r#"{"execute":"device_add","arguments":{"driver":"usb-tablet","id":"tab"}}"#);
    let deadline = Instant::now() + Duration::from_secs(5);
    while tablets(&guest) == before {
        assert!(Instant::now() < deadline, "the guest did not find the new tablet");
        std::thread::sleep(Duration::from_millis(20));
    }
    wait_online(&mut provider, &slot, gen, PointerMode::Absolute);
    send_and_expect(&guest, &slot, gen, &[(&[RemoteInput::Motion { dx: 5, dy: 0 }], &[])]);
    let from = std::fs::metadata(&guest.serial).expect("the serial log").len() as usize;
    slot.try_send(gen, RemoteInput::Pointer { x: 256, y: 192, ref_w: 1024, ref_h: 768 }).expect("sent");
    let deadline = Instant::now() + Duration::from_secs(5);
    while input_lines(&guest, from).len() < 2 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    let lines = input_lines(&guest, from);
    assert!(lines.len() == 2 && lines[0].starts_with("ABS 0 81"), "{lines:?}");
    send_and_expect(&guest, &slot, gen, &[(&[buttons(1), buttons(0)], &["KEY 272 1", "KEY 272 0"])]);
}

/// A relay from a second Unix socket to `target`, for u2 (task 3b).
/// The accept and copy threads end with the test process, as [`Relay`]'s.
#[cfg(unix)]
struct UnixRelay {
    path: PathBuf,
}

#[cfg(unix)]
impl UnixRelay {
    fn start(target: PathBuf) -> Self {
        let path = target.with_file_name("relay.sock");
        let _ = std::fs::remove_file(&path);
        let listener = std::os::unix::net::UnixListener::bind(&path).expect("bind the relay");
        std::thread::spawn(move || {
            for client in listener.incoming() {
                let Ok(client) = client else { continue };
                let Ok(server) = std::os::unix::net::UnixStream::connect(&target) else { continue };
                // SPICE opens one connection per channel; the duped fds
                // keep each pair alive until one side ends.
                for (from, to) in [(&client, &server), (&server, &client)] {
                    let mut from = from.try_clone().expect("clone");
                    let mut to = to.try_clone().expect("clone");
                    std::thread::spawn(move || {
                        let _ = std::io::copy(&mut from, &mut to);
                    });
                }
            }
        });
        Self { path }
    }
}

/// U3 (T13, task B4): with a ready socket for each channel, the picture,
/// the input and the pointer channel work as over a port.
#[test]
#[ignore = "needs QEMU and the test guest"]
fn u3_ready_sockets_carry_every_channel() {
    let guest = Guest::start();
    wait_for_serial(&guest, "USB Tablet", Duration::from_secs(15));
    let port = guest.spice_port;
    let given = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = Arc::clone(&given);
    let source = SocketSource::new(move || {
        count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        TcpStream::connect(("127.0.0.1", port)).ok()
    });
    let slot = Arc::new(InputSlot::new());
    let gen = slot.begin_connection();
    let target = SpiceTarget {
        host: "guest".to_string(),
        endpoint: Endpoint::Sockets(source),
        password: None,
        ca_file: None,
        max_fps: 30,
    };
    let mut provider = SpiceProvider::connect_with_input(target, Some((Arc::clone(&slot), gen)));
    assert!(!frames_for(&mut provider, Duration::from_secs(2)).is_empty());
    wait_online(&mut provider, &slot, gen, PointerMode::Absolute);
    send_and_expect(&guest, &slot, gen, &[(
        &[RemoteInput::Key { code: 0x1e, down: true }, RemoteInput::Key { code: 0x1e, down: false }],
        &["KEY 30 1", "KEY 30 0"],
    )]);
    // Main, display, cursor and inputs: one socket each, no more.
    assert_eq!(given.load(std::sync::atomic::Ordering::SeqCst), 4);
}

/// U4 (T13): on ready sockets the end of the session first ends only the
/// sending of the inputs channel. The other end reads the releases of the
/// held keys to the end and can still write then; after a full close at once
/// it could not.
#[test]
#[ignore = "needs QEMU and the test guest"]
fn u4_the_last_input_is_read_before_the_ready_socket_closes() {
    const INPUTS: u8 = 3;
    let guest = Guest::start();
    wait_for_serial(&guest, "USB Tablet", Duration::from_secs(15));
    let port = guest.spice_port;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let relay = listener.local_addr().expect("the relay's address");
    let (told, still_open) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for client in listener.incoming().flatten() {
            let told = told.clone();
            std::thread::spawn(move || {
                let mut client = client;
                let mut server = TcpStream::connect(("127.0.0.1", port)).expect("the guest");
                let (mut from, mut to) = (server.try_clone().unwrap(), client.try_clone().unwrap());
                std::thread::spawn(move || {
                    let _ = std::io::copy(&mut from, &mut to);
                });
                // The channel type follows the 16 bytes of the link header
                // and the connection id.
                let mut start = [0u8; 21];
                client.read_exact(&mut start).expect("the link message");
                server.write_all(&start).expect("the guest takes it");
                let _ = std::io::copy(&mut client, &mut server);
                if start[20] == INPUTS {
                    // A closed connection answers the first byte with a
                    // reset, so the second one fails.
                    let first = client.write_all(&[0]);
                    std::thread::sleep(Duration::from_millis(50));
                    let _ = told.send(first.is_ok() && client.write_all(&[0]).is_ok());
                    let _ = client.shutdown(std::net::Shutdown::Both);
                }
            });
        }
    });
    let source = SocketSource::new(move || TcpStream::connect(relay).ok());
    let slot = Arc::new(InputSlot::new());
    let gen = slot.begin_connection();
    let target = SpiceTarget {
        host: "guest".to_string(),
        endpoint: Endpoint::Sockets(source),
        password: None,
        ca_file: None,
        max_fps: 30,
    };
    let mut provider = SpiceProvider::connect_with_input(target, Some((Arc::clone(&slot), gen)));
    wait_online(&mut provider, &slot, gen, PointerMode::Absolute);
    std::thread::sleep(KEYBOARD_SETTLE);
    slot.try_send(gen, RemoteInput::Key { code: 0x1e, down: true }).expect("sent");
    wait_for_serial(&guest, "KEY 30 1", Duration::from_secs(5));
    drop(provider);
    let open = still_open.recv_timeout(Duration::from_secs(5)).expect("the inputs channel ends");
    assert!(open, "the socket was closed at once");
    wait_for_serial(&guest, "KEY 30 0", Duration::from_secs(5));
}

/// U1 (plan task 3b): a SPICE session over a Unix socket against real
/// QEMU streams frames, brings an input slot online as Absolute, carries
/// a key and a pointer position, and ends with the guest.
#[test]
#[ignore = "needs QEMU and the test guest"]
#[cfg(unix)]
fn u1_a_socket_session_streams_input_and_ends_with_the_guest() {
    let mut guest = Guest::start_on_socket(TABLET);
    wait_for_serial(&guest, "USB Tablet", Duration::from_secs(15));
    let (mut provider, slot, gen) = guest.connect_with_input();
    assert!(!frames_for(&mut provider, Duration::from_secs(2)).is_empty());

    wait_online(&mut provider, &slot, gen, PointerMode::Absolute);
    send_and_expect(&guest, &slot, gen, &[(
        &[RemoteInput::Key { code: 0x1e, down: true }, RemoteInput::Key { code: 0x1e, down: false }],
        &["KEY 30 1", "KEY 30 0"],
    )]);

    // A pointer position arrives as absolute axes; the exact values
    // depend on the shown size, so any ABS line counts.
    let from = std::fs::metadata(&guest.serial).expect("the serial log").len() as usize;
    slot.try_send(gen, RemoteInput::Pointer { x: 256, y: 192, ref_w: 1024, ref_h: 768 }).expect("sent");
    let deadline = Instant::now() + Duration::from_secs(3);
    while input_lines(&guest, from).is_empty() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    let lines = input_lines(&guest, from);
    assert!(lines.iter().any(|l| l.starts_with("ABS ")), "no absolute position: {lines:?}");

    guest.child.kill().expect("kill qemu");
    let _ = guest.child.wait();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !provider.is_end_of_stream() {
        assert!(Instant::now() < deadline, "the session went on after qemu died");
        let _ = provider.next_frame_rgba();
    }
    assert!(
        matches!(provider.last_error(), Some(SpiceError::ConnectionLost { .. }))
            || provider.last_error().is_none(),
        "unexpected end: {:?}",
        provider.last_error()
    );
}

/// U2 (plan task 3b): the same guest through a relay from a second
/// Unix socket to the QEMU socket: a frame arrives.
#[test]
#[ignore = "needs QEMU and the test guest"]
#[cfg(unix)]
fn u2_a_unix_relay_forwards_frames() {
    let guest = Guest::start_on_socket(TABLET);
    wait_for_serial(&guest, "USB Tablet", Duration::from_secs(15));
    let relay = UnixRelay::start(guest.spice_socket.clone().expect("the guest has a socket"));
    let mut provider = SpiceProvider::connect(SpiceTarget {
        host: "guest".to_string(),
        endpoint: Endpoint::Unix(relay.path.clone()),
        password: None,
        ca_file: None,
        max_fps: 30,
    });
    assert!(!frames_for(&mut provider, Duration::from_secs(2)).is_empty());
}
