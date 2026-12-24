//! Tests against a real Windows machine. They log in, move the pointer and
//! type into the Start menu, and change nothing. Someone who is logged in
//! there with the same account loses the screen to them.
//!
//! ```text
//! POUNCELOT_TEST_RDP_HOST=... POUNCELOT_TEST_RDP_USER=... \
//! POUNCELOT_TEST_RDP_PASSWORD=... \
//! cargo test -p rdp_client --test windows -- --ignored --test-threads=1
//! ```
//!
//! With POUNCELOT_TEST_RDP_PICTURES set to a folder, the pictures are saved
//! there.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use core_pipeline::{RgbaOutcome, VideoCaptureProvider as _};
use device_manager::Password;
use rdp_client::{fetch_certificate, LoginRefusal, RdpError, RdpErrorHandle, RdpProvider, RdpTarget};
use remote_input::{InputSlot, RemoteInput};

const PORT: u16 = 3389;
const WIDTH: u16 = 1280;
const HEIGHT: u16 = 800;

fn variable(name: &str) -> String {
    let name = format!("POUNCELOT_TEST_RDP_{name}");
    std::env::var(&name).unwrap_or_else(|_| panic!("{name} is not set"))
}

fn certificate() -> String {
    fetch_certificate(&variable("HOST"), PORT, Duration::from_secs(10)).unwrap()
}

fn target(certificate: Option<String>) -> RdpTarget {
    RdpTarget {
        host: variable("HOST"),
        port: PORT,
        user: variable("USER"),
        domain: None,
        password: Password::new(&variable("PASSWORD")),
        width: WIDTH,
        height: HEIGHT,
        max_fps: 60,
        certificate,
        input: None,
    }
}

struct Picture {
    width: usize,
    height: usize,
    rgba: Vec<u8>,
}

impl Picture {
    fn pixels(&self) -> impl Iterator<Item = &[u8]> {
        self.rgba.chunks_exact(4)
    }

    /// How many pixels differ inside the given square around a position.
    fn changes_near(&self, other: &Picture, x: usize, y: usize, reach: usize) -> usize {
        let near = |i: usize| {
            (i % self.width).abs_diff(x) <= reach && (i / self.width).abs_diff(y) <= reach
        };
        let pairs = self.pixels().zip(other.pixels()).enumerate();
        pairs.filter(|(i, (a, b))| near(*i) && a != b).count()
    }

    fn changes(&self, other: &Picture) -> usize {
        self.pixels().zip(other.pixels()).filter(|(a, b)| a != b).count()
    }

    fn save(&self, name: &str) {
        let Ok(folder) = std::env::var("POUNCELOT_TEST_RDP_PICTURES") else { return };
        let file = std::fs::File::create(format!("{folder}/{name}.png")).unwrap();
        let mut encoder = png::Encoder::new(file, self.width as u32, self.height as u32);
        encoder.set_color(png::ColorType::Rgba);
        encoder.write_header().unwrap().write_image_data(&self.rgba).unwrap();
    }
}

struct Session {
    provider: RdpProvider,
    errors: RdpErrorHandle,
    slot: Arc<InputSlot>,
    gen: u64,
}

impl Session {
    fn open() -> Self {
        let slot = Arc::new(InputSlot::new());
        let gen = slot.begin_connection();
        let mut target = target(Some(certificate()));
        target.input = Some((Arc::clone(&slot), gen));
        let provider = RdpProvider::connect(target);
        let errors = provider.error_handle();
        Self { provider, errors, slot, gen }
    }

    /// The newest picture once the screen has been still for `quiet`, or
    /// after ten seconds.
    fn settle(&mut self, quiet: Duration) -> Picture {
        let mut picture = None;
        let mut last_change = Instant::now();
        let start = Instant::now();
        while picture.is_none() || last_change.elapsed() < quiet {
            assert!(start.elapsed() < Duration::from_secs(30), "no picture");
            if picture.is_some() && start.elapsed() > Duration::from_secs(10) {
                break;
            }
            match self.provider.next_frame_rgba() {
                RgbaOutcome::Frame(width, height, rgba) => {
                    let (width, height) = (width as usize, height as usize);
                    assert_eq!(rgba.len(), width * height * 4);
                    picture = Some(Picture { width, height, rgba });
                    last_change = Instant::now();
                }
                RgbaOutcome::NoFrame => {
                    assert!(!self.provider.is_end_of_stream(), "{:?}", self.errors.last_error());
                }
                other => panic!("{other:?}"),
            }
        }
        picture.unwrap()
    }

    fn send(&self, message: RemoteInput) {
        self.slot.try_send(self.gen, message).unwrap();
    }

    fn move_to(&self, x: u16, y: u16) {
        self.send(RemoteInput::Pointer { x, y, ref_w: WIDTH, ref_h: HEIGHT });
    }

    fn tap(&self, code: u32) {
        for down in [true, false] {
            self.send(RemoteInput::Key { code, down });
            std::thread::sleep(Duration::from_millis(40));
        }
    }
}

fn end_of(mut provider: RdpProvider) -> RdpError {
    let deadline = Instant::now() + Duration::from_secs(40);
    while !provider.is_end_of_stream() {
        assert!(Instant::now() < deadline, "the session did not end");
        provider.next_frame_rgba();
    }
    provider.last_error().expect("a reason")
}

const STILL: Duration = Duration::from_millis(1500);

#[test]
#[ignore = "needs a real Windows machine"]
fn the_certificate_decides_whether_it_logs_in() {
    let shown = certificate();
    assert_eq!(shown, certificate(), "the same machine shows the same certificate");
    assert_eq!(
        end_of(RdpProvider::connect(target(None))),
        RdpError::UnknownCertificate { fingerprint: shown.clone() }
    );
    let other = format!("sha256:{}", "0".repeat(64));
    assert_eq!(
        end_of(RdpProvider::connect(target(Some(other)))),
        RdpError::CertificateChanged { fingerprint: shown }
    );
}

/// One attempt only: more would lock the account.
#[test]
#[ignore = "needs a real Windows machine"]
fn a_wrong_password_is_refused() {
    let mut target = target(Some(certificate()));
    target.password = Password::new("certainly-not-the-password");
    assert_eq!(
        end_of(RdpProvider::connect(target)),
        RdpError::LoginRefused { reason: LoginRefusal::WrongPassword }
    );
}

#[test]
#[ignore = "needs a real Windows machine"]
fn the_desktop_arrives_and_the_pointer_moves_in_it() {
    let mut session = Session::open();
    let first = session.settle(STILL);
    assert_eq!((first.width, first.height), (usize::from(WIDTH), usize::from(HEIGHT)));
    assert!(first.pixels().any(|pixel| pixel != &first.rgba[..4]), "only one colour");
    assert!(first.pixels().all(|pixel| pixel[3] == 255));

    session.move_to(400, 300);
    let before = session.settle(STILL);
    session.move_to(700, 450);
    let after = session.settle(STILL);
    before.save("pointer-at-400-300");
    after.save("pointer-at-700-450");
    assert!(before.changes_near(&after, 400, 300, 24) > 20, "still at the old place");
    assert!(before.changes_near(&after, 700, 450, 24) > 20, "not at the new place");
}

#[test]
#[ignore = "needs a real Windows machine"]
fn keys_reach_the_start_menu() {
    let mut session = Session::open();
    let desktop = session.settle(STILL);
    session.tap(0x15b);
    let menu = session.settle(STILL);
    // h e l l o
    for code in [0x23, 0x12, 0x26, 0x26, 0x18] {
        session.tap(code);
    }
    let typed = session.settle(STILL);
    session.tap(0x01);
    session.tap(0x01);
    let closed = session.settle(STILL);
    menu.save("start-menu");
    typed.save("typed-hello");
    closed.save("closed-again");
    assert!(desktop.changes(&menu) > 10_000, "Start did not open");
    assert!(menu.changes(&typed) > 1_000, "the text did not arrive");
    assert!(typed.changes(&closed) > 10_000, "Escape did not close it");
}

#[test]
#[ignore = "needs a real Windows machine"]
fn a_second_connection_takes_over() {
    let mut first = Session::open();
    first.settle(STILL);
    let mut second = Session::open();
    assert_eq!(end_of(first.provider), RdpError::TakenOver);
    second.settle(STILL);
}

/// Keeps every line in memory; nothing is printed.
struct Lines(Mutex<Vec<String>>);

/// As in the app: everything but the lines it drops.
impl log::Log for Lines {
    fn enabled(&self, _: &log::Metadata) -> bool {
        true
    }
    fn log(&self, record: &log::Record) {
        if record.level() > log::Level::Info && rdp_client::is_login_target(record.target()) {
            return;
        }
        let line = format!("{} {} {}", record.level(), record.target(), record.args());
        self.0.lock().unwrap().push(line);
    }
    fn flush(&self) {}
}

static LINES: Lines = Lines(Mutex::new(Vec::new()));

#[test]
#[ignore = "needs a real Windows machine"]
fn the_password_stays_out_of_the_fullest_log() {
    log::set_logger(&LINES).unwrap();
    log::set_max_level(log::LevelFilter::Trace);
    let mut session = Session::open();
    session.settle(STILL);
    let start = Instant::now();
    drop(session.provider);
    let closed_after = start.elapsed();
    log::set_max_level(log::LevelFilter::Off);

    let password = variable("PASSWORD");
    let list = |bytes: Vec<u8>| {
        let numbers: Vec<String> = bytes.iter().map(u8::to_string).collect();
        numbers.join(", ")
    };
    let wide = list(password.encode_utf16().flat_map(u16::to_le_bytes).collect());
    let narrow = list(password.bytes().collect());
    let lines = LINES.0.lock().unwrap();
    // Without the libraries' lines this would prove nothing.
    assert!(lines.iter().any(|line| line.starts_with("TRACE ironrdp")), "no library lines");
    // Only the number of the line, so that a failure does not show it either.
    let found = lines
        .iter()
        .position(|line| [&password, &wide, &narrow].iter().any(|form| line.contains(*form)));
    assert_eq!(found, None);
    assert!(closed_after < Duration::from_millis(300), "{closed_after:?}");
}
