//! Start-path tests for Incus sources (story "pick an Incus VM", task 4d):
//! through `create_capture_for_feed_in` against the fake Incus server, whose
//! temporary folder stands in for the user's Incus config folder.

#[path = "../../incus_client/tests/fake_incus/mod.rs"]
pub(crate) mod fake_incus;

use std::collections::HashMap;
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use core_pipeline::{CaptureOutcome, VideoCapture};
use remote_input::InputRegistry;
use windowing::NetworkFeedStatus;

use crate::driver_feed::{DriverErrorHandle, DriverFeedAction};
use crate::spice_start::tests::{spice_config, wait_end_of_stream};
use fake_incus::{FakeIncus, FakeVm};

const DEADLINE: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_millis(20);

/// Starts the Incus VM `vm1` of the remote "fake" with `fake`'s folder.
fn start(fake: &FakeIncus) -> (VideoCapture, DriverErrorHandle) {
    let config = spice_config("    spice:\n      incus:\n        remote: fake\n        instance: vm1");
    let proxy = Arc::new(Mutex::new(None));
    let (status_tx, _status_rx) = crossbeam::channel::unbounded();
    let mut network_feed = None;
    let mut driver_error = None;
    let mut park_reconnect = false;
    let mut session_live = false;
    let started = crate::create_capture_for_feed_in(
        Some(fake.dir.path().to_path_buf()),
        &config,
        0,
        &mut network_feed,
        &InputRegistry::new(),
        &mut driver_error,
        &status_tx,
        &proxy,
        &HashMap::new(),
        &mut park_reconnect,
        &mut session_live,
        #[cfg(feature = "telemetry")]
        Arc::new(Mutex::new(core_pipeline::telemetry::LatencyLogger::new())),
    )
    .expect("the feed switch itself must succeed");
    assert!(session_live && !park_reconnect);
    let handle = driver_error.expect("an Incus source stores its handle");
    assert!(matches!(handle, DriverErrorHandle::Incus(_)));
    (started.capture, handle)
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
    let (mut capture, handle) = start(fake);
    wait_end_of_stream(&mut capture, "the Incus source");
    assert_eq!(handle.session_end_action(), expected);
}

#[test]
fn a_stopped_vm_is_waited_for_and_asked_about_again() {
    let fake = FakeIncus::start();
    fake.set_vms(vec![vm("vm1", 102)]);
    let (mut capture, handle) = start(&fake);
    let deadline = Instant::now() + DEADLINE;
    while console_requests(&fake) < 2 || handle.waiting_status() != Some(NetworkFeedStatus::VmStopped)
    {
        assert!(matches!(
            core_pipeline::capture_and_split_planes(&mut capture),
            Ok(CaptureOutcome::NoFrameYet)
        ));
        assert!(Instant::now() < deadline, "not asked again");
        std::thread::sleep(POLL);
    }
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
    let (capture, _handle) = start(&fake);
    let deadline = Instant::now() + DEADLINE;
    while fake.requests().is_empty() {
        assert!(Instant::now() < deadline, "the server was never asked");
        std::thread::sleep(POLL);
    }
    let dropped = Instant::now();
    drop(capture);
    assert!(dropped.elapsed() < Duration::from_millis(300));
}
