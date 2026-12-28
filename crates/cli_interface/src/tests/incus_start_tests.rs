//! Start-path tests for Incus sources (story "pick an Incus VM", task 4d):
//! through `the SPICE driver` against the fake Incus server, whose
//! temporary folder stands in for the user's Incus config folder.

#[path = "../../../incus_client/tests/fake_incus/mod.rs"]
pub(crate) mod fake_incus;

use std::net::TcpListener;
use std::time::{Duration, Instant};

use core_pipeline::CaptureOutcome;
use remote_input::InputRegistry;
use windowing::NetworkFeedStatus;

use crate::driver_feed::DriverFeedAction;
use crate::source_driver::OpenContext;
use crate::spice_feed::SpiceDriver;
use crate::spice_start_tests::tests::{spice_config, wait_end_of_stream};
use crate::test_support::TestFeed;
use fake_incus::{FakeIncus, FakeVm};

const DEADLINE: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_millis(20);

/// Starts the Incus VM `vm1` of the remote "fake" with `fake`'s folder.
fn start(fake: &FakeIncus) -> TestFeed {
    let config = spice_config("    spice:\n      incus:\n        remote: fake\n        instance: vm1");
    let driver = SpiceDriver::with_incus_dir(fake.dir.path().to_path_buf());
    let feed = TestFeed::start_with(Box::new(driver), &config, &InputRegistry::new());
    assert!(feed.live && !feed.parks);
    feed
}

pub(crate) fn vm(name: &str, status_code: u16) -> FakeVm {
    FakeVm {
        name: name.to_string(),
        project: "default".to_string(),
        kind: "virtual-machine".to_string(),
        status_code,
    }
}

pub(crate) fn console_requests(fake: &FakeIncus) -> usize {
    let requests = fake.requests();
    let asked = requests
        .iter()
        .filter(|(method, target)| method == "POST" && target.contains("/console"));
    asked.count()
}

fn assert_ends_with(fake: &FakeIncus, expected: DriverFeedAction) {
    let mut feed = start(fake);
    wait_end_of_stream(&mut feed.capture, "the Incus source");
    assert_eq!(feed.end_action(), expected);
}

#[test]
fn a_stopped_vm_is_waited_for_and_asked_about_again() {
    let fake = FakeIncus::start();
    fake.set_vms(vec![vm("vm1", 102)]);
    let mut feed = start(&fake);
    let mut shown = None;
    let mut settled = false;
    let deadline = Instant::now() + DEADLINE;
    while console_requests(&fake) < 2 || shown != Some(NetworkFeedStatus::VmStopped) {
        assert!(matches!(
            core_pipeline::capture_and_split_planes(&mut feed.capture),
            Ok(CaptureOutcome::NoFrameYet)
        ));
        let news = feed.idle();
        shown = news.status.or(shown);
        settled |= news.settled;
        assert!(Instant::now() < deadline, "not asked again");
        std::thread::sleep(POLL);
    }
    assert!(settled, "the server answered: earlier failures count no more");
}

/// Row E: a console that keeps closing soon after its first picture.
#[test]
fn two_short_sessions_park() {
    let fake = FakeIncus::start();
    let mut feed = start(&fake);
    let mut end = || {
        let config = spice_config("    spice:\n      incus:\n        remote: fake\n        instance: vm1");
        let ctx = OpenContext { config: &config, index: 0, input: &InputRegistry::new(), app: None };
        // The session is not used: only its times matter here.
        assert!(feed.driver.open(&ctx).is_ok());
        feed.driver.on_frame(Instant::now());
        feed.end_action()
    };
    assert!(!end().parks());
    assert_eq!(end(), DriverFeedAction::Park(NetworkFeedStatus::ConsoleKeepsClosing));
}

#[test]
fn an_unknown_vm_parks_as_not_found() {
    let fake = FakeIncus::start();
    fake.set_vms(vec![vm("other", 103)]);
    assert_ends_with(&fake, DriverFeedAction::Park(NetworkFeedStatus::VmNotFound));
}

#[test]
fn a_refused_request_parks() {
    let fake = FakeIncus::start();
    let body = r#"{"type":"error","error":"not authorized","error_code":403}"#;
    fake.set_reply(Some((403, body.to_string())));
    assert_ends_with(&fake, DriverFeedAction::Park(NetworkFeedStatus::IncusRefused));
}

#[test]
fn a_dead_port_retries() {
    let fake = FakeIncus::start();
    let port = {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        listener.local_addr().expect("address").port()
    };
    std::fs::write(
        fake.dir.path().join("config.yml"),
        format!(
            "remotes:\n  fake:\n    addr: https://127.0.0.1:{port}\n    protocol: incus\n    auth_type: tls\n"
        ),
    )
    .expect("write config.yml");
    assert_ends_with(&fake, DriverFeedAction::Retry(NetworkFeedStatus::HostUnreachable));
}

#[test]
fn dropping_the_capture_does_not_wait_for_a_silent_server() {
    let fake = FakeIncus::start();
    fake.set_silent(true);
    let feed = start(&fake);
    let deadline = Instant::now() + DEADLINE;
    while fake.requests().is_empty() {
        assert!(Instant::now() < deadline, "the server was never asked");
        std::thread::sleep(POLL);
    }
    let dropped = Instant::now();
    drop(feed.capture);
    assert!(dropped.elapsed() < Duration::from_millis(300));
}
