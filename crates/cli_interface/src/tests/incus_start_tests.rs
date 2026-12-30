//! Start-path tests for Incus sources (story "pick an Incus VM", task 4d):
//! through `the SPICE driver` against the fake Incus server, whose
//! temporary folder stands in for the user's Incus config folder.

#[path = "../../../incus_client/tests/fake_incus/mod.rs"]
pub(crate) mod fake_incus;

use std::net::TcpListener;
use std::time::{Duration, Instant};

use core_pipeline::CaptureOutcome;
use remote_input::InputRegistry;
use windowing::{NetworkFeedStatus, VmAction};

use crate::driver_feed::DriverFeedAction;
use crate::source_driver::OpenContext;
use crate::spice_feed::SpiceDriver;
use crate::spice_start_tests::tests::{spice_config, wait_end_of_stream};
use crate::test_support::TestFeed;
use fake_incus::{DataMode, FakeIncus, FakeVm};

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
    while console_requests(&fake) < 2
        || shown.as_ref().and_then(NetworkFeedStatus::offered_action)
            != Some(("fake/default/vm1", VmAction::Start))
    {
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

/// What this process has open: handles on Windows, files and threads on
/// Linux, files on macOS.
fn open_things() -> usize {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessHandleCount};
        let mut count = 0;
        // SAFETY: the handle of the own process is always valid, and
        // `count` lives until the call returns. A thread is a handle too.
        let done = unsafe { GetProcessHandleCount(GetCurrentProcess(), &mut count) };
        assert_ne!(done, 0, "the handles are counted");
        count as usize
    }
    #[cfg(target_os = "linux")]
    {
        let entries = |dir| std::fs::read_dir(dir).expect("a folder of /proc").count();
        entries("/proc/self/fd") + entries("/proc/self/task")
    }
    #[cfg(target_os = "macos")]
    std::fs::read_dir("/dev/fd").expect("the list of files").count()
}

/// Opens the VM and ends it `rounds` times after `use_it`; what is open
/// afterwards must not have grown with the rounds.
fn assert_nothing_stays_open(fake: &FakeIncus, rounds: usize, use_it: impl Fn(&mut TestFeed)) {
    let round = || {
        let mut feed = start(fake);
        use_it(&mut feed);
        drop(feed);
        assert!(incus_client::bridge::wait_for_ends(DEADLINE), "the bridge ends");
    };
    // The first rounds also load what stays for the whole process.
    (0..3).for_each(|_| round());
    let before = open_things();
    (0..rounds).for_each(|_| round());
    // Threads and sockets end in the background, so this may need a moment.
    let deadline = Instant::now() + DEADLINE;
    while open_things() > before + rounds / 2 {
        assert!(
            Instant::now() < deadline,
            "{before} open before {rounds} rounds, {} after",
            open_things()
        );
        std::thread::sleep(POLL);
    }
}

/// Case C3 with a console that ends the SPICE session while it starts: the
/// fake server sends the greeting of SPICE back, which is no answer.
#[test]
fn sources_that_end_early_leave_nothing_open() {
    let fake = FakeIncus::start();
    fake.set_vms(vec![vm("vm1", 103)]);
    assert_nothing_stays_open(&fake, 20, |feed| {
        wait_end_of_stream(&mut feed.capture, "the Incus source");
        assert!(matches!(feed.end_action(), DriverFeedAction::Retry(_)));
    });
}

/// Cases C1 and C3 against a real SPICE server on this port of the own
/// computer: every round shows a picture, and nothing stays open.
#[cfg(windows)]
#[test]
#[ignore = "needs a SPICE server; its port goes in POUNCELOT_TEST_SPICE_PORT"]
fn a_real_screen_over_ready_sockets() {
    let port = std::env::var("POUNCELOT_TEST_SPICE_PORT")
        .ok()
        .and_then(|port| port.parse().ok())
        .expect("POUNCELOT_TEST_SPICE_PORT is a port");
    let fake = FakeIncus::start();
    fake.set_vms(vec![vm("vm1", 103)]);
    fake.set_data(fake_incus::DataMode::Tcp(port));
    assert_nothing_stays_open(&fake, 40, |feed| {
        let deadline = Instant::now() + 2 * DEADLINE;
        loop {
            match core_pipeline::capture_and_split_planes(&mut feed.capture) {
                Ok(CaptureOutcome::Frame(..)) => break,
                Ok(CaptureOutcome::NoFrameYet) => {}
                Ok(CaptureOutcome::EndOfStream) => panic!("ended: {:?}", feed.end_action()),
                Err(error) => panic!("capture failed: {error}"),
            }
            assert!(Instant::now() < deadline, "no picture");
        }
    });
}

/// Waits until the source says something that `wanted` accepts.
fn wait_status(feed: &mut TestFeed, wanted: impl Fn(&NetworkFeedStatus) -> bool) -> NetworkFeedStatus {
    let deadline = Instant::now() + DEADLINE;
    loop {
        assert!(matches!(
            core_pipeline::capture_and_split_planes(&mut feed.capture),
            Ok(CaptureOutcome::NoFrameYet)
        ));
        if let Some(status) = feed.idle().status.filter(|status| wanted(status)) {
            return status;
        }
        assert!(Instant::now() < deadline, "never said");
        std::thread::sleep(POLL);
    }
}

/// The whole path: nothing is changed unasked, one ask starts exactly this
/// VM, and the console is asked for at once when it runs.
#[test]
fn a_stopped_vm_is_started_by_one_ask() {
    let fake = FakeIncus::start();
    fake.set_vms(vec![vm("vm1", 102), vm("vm2", 102)]);
    let mut feed = start(&fake);
    let offered = wait_status(&mut feed, |status| status.offered_action().is_some());
    assert_eq!(offered.offered_action(), Some(("fake/default/vm1", VmAction::Start)));
    assert!(fake.puts().is_empty(), "started unasked");
    feed.driver.change_vm("fake/default/vm2", VmAction::Start);
    feed.driver.change_vm("fake/default/vm1", VmAction::Start);
    let asked = console_requests(&fake);
    let began = Instant::now();
    while console_requests(&fake) == asked {
        let _ = core_pipeline::capture_and_split_planes(&mut feed.capture);
        assert!(began.elapsed() < DEADLINE, "the console was not asked for");
        std::thread::sleep(POLL);
    }
    assert_eq!(
        fake.puts(),
        [("/1.0/instances/vm1/state?project=default".to_string(), r#"{"action":"start"}"#.to_string())]
    );
}

#[test]
fn a_login_that_may_not_start_says_so_and_offers_nothing() {
    let fake = FakeIncus::start();
    fake.set_vms(vec![vm("vm1", 102)]);
    fake.set_start(fake_incus::StartMode::Refuse(403, "Certificate is restricted".into()));
    let mut feed = start(&fake);
    wait_status(&mut feed, |status| status.offered_action().is_some());
    feed.driver.change_vm("fake/default/vm1", VmAction::Start);
    let said = wait_status(&mut feed, |status| {
        matches!(status, NetworkFeedStatus::VmActionable { problem: Some(_), .. })
    });
    assert_eq!(said.display(), "This Incus login may not start VMs");
    assert_eq!(said.offered_action(), None);
    feed.driver.change_vm("fake/default/vm1", VmAction::Start);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(fake.puts().len(), 1);
}

/// A source that is left, as on a switch or new settings, sends nothing and
/// opens nothing more.
#[test]
fn a_source_that_is_left_takes_no_answer_with_it() {
    let fake = FakeIncus::start();
    fake.set_vms(vec![vm("vm1", 102)]);
    fake.set_start(fake_incus::StartMode::Pending);
    let mut feed = start(&fake);
    wait_status(&mut feed, |status| status.offered_action().is_some());
    feed.driver.change_vm("fake/default/vm1", VmAction::Start);
    let began = Instant::now();
    while fake.puts().is_empty() {
        assert!(began.elapsed() < DEADLINE, "never sent");
        std::thread::sleep(POLL);
    }
    let left = Instant::now();
    drop(feed);
    assert!(left.elapsed() < Duration::from_millis(500), "the capture thread would wait");
}

#[test]
fn a_paused_vm_is_resumed_by_one_ask() {
    let fake = FakeIncus::start();
    fake.set_vms(vec![vm("vm1", 110), vm("vm2", 110)]);
    let mut feed = start(&fake);
    let offered = wait_status(&mut feed, |status| status.offered_action().is_some());
    assert_eq!(offered.offered_action(), Some(("fake/default/vm1", VmAction::Resume)));
    assert_eq!(offered.display(), "VM is paused");
    assert!(fake.puts().is_empty(), "resumed unasked");
    // Another VM, and the button that is not there.
    feed.driver.change_vm("fake/default/vm2", VmAction::Resume);
    feed.driver.change_vm("fake/default/vm1", VmAction::Start);
    let asked = console_requests(&fake);
    feed.driver.change_vm("fake/default/vm1", VmAction::Resume);
    feed.driver.change_vm("fake/default/vm1", VmAction::Resume);
    let began = Instant::now();
    while fake.puts().is_empty() || console_requests(&fake) == asked {
        let _ = core_pipeline::capture_and_split_planes(&mut feed.capture);
        assert!(began.elapsed() < DEADLINE, "the console was not asked for");
        std::thread::sleep(POLL);
    }
    assert_eq!(
        fake.puts(),
        [("/1.0/instances/vm1/state?project=default".to_string(), r#"{"action":"unfreeze"}"#.to_string())]
    );
}

/// The VM changed elsewhere and the source has not seen it yet: the click
/// sends nothing and the new state shows.
#[test]
fn a_click_on_an_outdated_button_sends_nothing() {
    for (before, action, now, shown) in [
        (110, VmAction::Resume, 102, "VM is stopped"),
        (102, VmAction::Start, 110, "VM is paused"),
        // Running already: the console opens and no status is left to show.
        (110, VmAction::Resume, 103, ""),
        (102, VmAction::Start, 103, ""),
    ] {
        let fake = FakeIncus::start();
        fake.set_vms(vec![vm("vm1", before)]);
        let mut feed = start(&fake);
        wait_status(&mut feed, |status| status.offered_action().is_some());
        fake.set_vms(vec![vm("vm1", now)]);
        let asked = console_requests(&fake);
        feed.driver.change_vm("fake/default/vm1", action);
        if shown.is_empty() {
            let began = Instant::now();
            while console_requests(&fake) == asked {
                let _ = core_pipeline::capture_and_split_planes(&mut feed.capture);
                assert!(began.elapsed() < DEADLINE, "the console was not asked for");
                std::thread::sleep(POLL);
            }
        } else {
            wait_status(&mut feed, |status| status.display() == shown);
        }
        assert!(fake.puts().is_empty(), "{before} {action:?}");
    }
}

#[test]
fn a_login_that_may_not_resume_says_so_and_offers_nothing() {
    let fake = FakeIncus::start();
    fake.set_vms(vec![vm("vm1", 110)]);
    fake.set_start(fake_incus::StartMode::Refuse(403, "Certificate is restricted".into()));
    let mut feed = start(&fake);
    wait_status(&mut feed, |status| status.offered_action().is_some());
    feed.driver.change_vm("fake/default/vm1", VmAction::Resume);
    let said = wait_status(&mut feed, |status| {
        matches!(status, NetworkFeedStatus::VmActionable { problem: Some(_), .. })
    });
    assert_eq!(said.display(), "This Incus login may not resume VMs");
    assert_eq!(said.offered_action(), None);
    feed.driver.change_vm("fake/default/vm1", VmAction::Resume);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(fake.puts().len(), 1);
}

/// A VM paused while its console is open: nothing on the connection says so,
/// the state is read once the picture stands. The session ends as paused,
/// the next one opens at once, and what was pressed is released again there.
/// Twice in a row: a pause is no short session, so nothing parks. The console
/// stays silent; the pictures are reported by hand. Real waits: about 8 s.
#[test]
fn a_vm_paused_while_watched_ends_the_session_and_releases_the_keys_again() {
    let fake = FakeIncus::start();
    fake.set_vms(vec![vm("vm1", 103)]);
    fake.set_data(DataMode::Record { delay: Duration::ZERO });
    let config = spice_config(
        "    spice:\n      incus:\n        remote: fake\n        instance: vm1\n    kvm:\n      enabled: true",
    );
    let registry = InputRegistry::new();
    let driver = SpiceDriver::with_incus_dir(fake.dir.path().to_path_buf());
    let mut feed = TestFeed::start_with(Box::new(driver), &config, &registry);
    let key = config.devices[0].input_slot_key().expect("a slot key");
    let slot = registry.slot_for(&key);

    for round in 1..=2 {
        let deadline = Instant::now() + DEADLINE;
        while console_requests(&fake) < round {
            assert!(Instant::now() < deadline, "no console");
            assert!(matches!(
                core_pipeline::capture_and_split_planes(&mut feed.capture),
                Ok(CaptureOutcome::NoFrameYet)
            ));
        }
        feed.driver.on_frame(Instant::now());
        // Pressed, and released while the VM was paused: the release is lost.
        let generation = slot.current_gen();
        slot.record_key_held(generation, 0x1e);
        slot.clear_key_held(generation, 0x1e);
        fake.set_vms(vec![vm("vm1", 110)]);
        wait_end_of_stream(&mut feed.capture, "the paused VM");

        let end = feed.driver.ended(Instant::now());
        assert!(end.at_once && !end.parks, "round {round}");
        assert_eq!(end.status, Some(NetworkFeedStatus::VmPaused), "round {round}");
        assert!(fake.requests().iter().any(|(method, target)| {
            method == "GET" && target.starts_with("/1.0/instances/vm1?")
        }));
        assert!(fake.puts().is_empty(), "nothing changes without a click");

        // The old console closes before the next one is asked for.
        fake.set_vms(vec![vm("vm1", 103)]);
        let ctx = OpenContext { config: &config, index: 0, input: &registry, app: None };
        let session = feed.driver.open(&ctx).ok().expect("opens");
        feed.capture = core_pipeline::VideoCapture::new_with_provider(session.video, session.pool, 30);
        let held = slot.held_state(slot.current_gen()).expect("the new connection");
        assert_eq!(held, (vec![0x1e], 7), "round {round}");
        slot.clear_held(slot.current_gen());
    }
}
