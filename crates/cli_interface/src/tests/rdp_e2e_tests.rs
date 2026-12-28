//! RDP through the whole capture loop, against a real Windows machine. The
//! tests log in and change nothing there. Someone who is logged in with the
//! same account loses the screen to them.
//!
//! ```text
//! POUNCELOT_TEST_RDP_HOST=... POUNCELOT_TEST_RDP_USER=... \
//! POUNCELOT_TEST_RDP_PASSWORD=... \
//! cargo test -p cli_interface rdp_e2e_tests -- --ignored --test-threads=1
//! ```

use std::time::{Duration, Instant};

use device_manager::{AppConfig, ConfigDevice, Password};
use pouncelot_config::{RdpConfig, TargetResolution};
use windowing::live_apply::CaptureCommand;
use windowing::NetworkFeedStatus;

use crate::driver_feed::TEST_PASSWORD;
use crate::test_support::TestLoop;

const ID: &str = "rdp-e2e";
const PORT: u16 = 3389;

fn variable(name: &str) -> String {
    let name = format!("POUNCELOT_TEST_RDP_{name}");
    std::env::var(&name).unwrap_or_else(|_| panic!("{name} is not set"))
}

fn config(certificate: Option<String>) -> AppConfig {
    let mut device = ConfigDevice::with_defaults("Windows", "");
    device.id = Some(ID.to_string());
    device.rdp = Some(RdpConfig {
        host: variable("HOST"),
        port: PORT,
        user: variable("USER"),
        resolution: TargetResolution { width: 1280, height: 800 },
        certificate,
        ..Default::default()
    });
    AppConfig { devices: vec![device], ..Default::default() }
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(40), "{what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn shows(running: &TestLoop, words: &str) -> bool {
    let shown = running.statuses().into_iter().last().flatten();
    shown.is_some_and(|status: NetworkFeedStatus| status.display().contains(words))
}

/// The way a person meets a new machine: first its certificate, then the
/// password, then the picture.
#[test]
#[ignore = "needs a real Windows machine"]
fn first_the_certificate_then_the_password_then_the_picture() {
    std::env::remove_var("POUNCELOT_MOCK");

    let running = TestLoop::start(config(None), 0);
    wait_until("asks for the certificate", || shows(&running, "check the certificate"));
    assert!(running.frames.try_recv().is_err(), "a picture without a certificate");
    running.stop();

    let certificate =
        rdp_client::fetch_certificate(&variable("HOST"), PORT, Duration::from_secs(10)).unwrap();
    let running = TestLoop::start(config(Some(certificate)), 0);
    wait_until("asks for the password", || {
        running.statuses().contains(&Some(NetworkFeedStatus::PasswordNeeded))
    });

    // As if saved, but only in memory.
    *TEST_PASSWORD.lock().unwrap() = Some((ID, Password::new(&variable("PASSWORD"))));
    let retry = CaptureCommand::RetrySource { id: ID.to_string(), name: "Windows".to_string() };
    running.commands.send(retry).unwrap();
    let frame = running.frames.recv_timeout(Duration::from_secs(40)).expect("a picture");
    assert_eq!((frame.width, frame.height), (1280, 800));
    running.stop();
    *TEST_PASSWORD.lock().unwrap() = None;
}
