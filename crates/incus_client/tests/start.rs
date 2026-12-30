//! Starting and resuming a VM (plans `plan-t15-start-vm.md` and
//! `plan-t15b-resume-vm.md`): one `PUT` per call at most, for the named
//! instance only, and each way it can end.
//!
//! Never connects to a real Incus server: everything runs against the
//! fake server in a temporary folder.

mod fake_incus;

use std::time::{Duration, Instant};

use fake_incus::{FakeIncus, FakeVm, StartMode};
use incus_client::api::{ChangeError, Changed, Server, StateAction};
use incus_client::files::{read_remotes, Remote};

fn remote(fake: &FakeIncus) -> Remote {
    read_remotes(fake.dir.path())
        .expect("the fake's config")
        .into_iter()
        .find(|remote| remote.name == "fake")
        .expect("the fake remote")
}

/// A fake server with two VMs of the same name in two projects, all with
/// this status code (102 stopped, 110 frozen).
fn fake_with(code: u16, mode: StartMode) -> FakeIncus {
    let fake = FakeIncus::start();
    let vm = |name: &str, project: &str| FakeVm {
        name: name.to_owned(),
        project: project.to_owned(),
        kind: "virtual-machine".to_owned(),
        status_code: code,
    };
    fake.set_vms(vec![vm("desk", "default"), vm("desk", "work"), vm("other", "work")]);
    fake.set_start(mode);
    fake
}

fn fake(mode: StartMode) -> FakeIncus {
    fake_with(102, mode)
}

fn change(fake: &FakeIncus, instance: &str, action: StateAction) -> Result<Changed, ChangeError> {
    incus_client::api::change_vm(fake.dir.path(), &remote(fake), "work", instance, action)
}

fn start(fake: &FakeIncus, instance: &str) -> Result<Changed, ChangeError> {
    change(fake, instance, StateAction::Start)
}

/// The requests that change something: everything that is not a GET.
fn changes(fake: &FakeIncus) -> Vec<(String, String)> {
    fake.requests().into_iter().filter(|(method, _)| method != "GET").collect()
}

#[test]
fn one_call_sends_one_start_for_exactly_that_vm() {
    let fake = fake(StartMode::Succeed);
    assert_eq!(start(&fake, "desk"), Ok(Changed::Done));
    assert_eq!(
        fake.puts(),
        [("/1.0/instances/desk/state?project=work".to_owned(), r#"{"action":"start"}"#.to_owned())]
    );
    assert_eq!(
        changes(&fake),
        [("PUT".to_owned(), "/1.0/instances/desk/state?project=work".to_owned())]
    );
    assert!(fake
        .requests()
        .iter()
        .any(|(_, target)| target.starts_with("/1.0/operations/start-op/wait?project=work&timeout=5")));
}

#[test]
fn a_name_cannot_reach_another_path() {
    let fake = fake(StartMode::Succeed);
    for name in ["..", ".", ""] {
        assert_eq!(start(&fake, name), Err(ChangeError::NotFound), "{name:?}");
    }
    assert!(fake.requests().is_empty());
    // A slash stays inside the one segment.
    assert_eq!(start(&fake, "desk/../x"), Err(ChangeError::NotFound));
    assert_eq!(fake.requests()[0].1, "/1.0/instances/desk%2F..%2Fx?project=work");
    assert!(fake.puts().is_empty());
}

#[test]
fn each_way_it_can_fail() {
    let failed = |reason: &str| Err(ChangeError::Failed(reason.to_owned()));
    let cases = [
        (StartMode::Refuse(403, "not authorized".into()), Err(ChangeError::Refused)),
        (StartMode::Refuse(401, "not authorized".into()), Err(ChangeError::Refused)),
        (StartMode::Refuse(404, "Instance not found".into()), Err(ChangeError::NotFound)),
        (StartMode::Refuse(400, "Instance is busy running a \"stop\" operation".into()),
            failed("Instance is busy running a \"stop\" operation")),
        (StartMode::Refuse(400, "The instance is already running".into()), Ok(Changed::Done)),
        (StartMode::Fail("The instance is already running".into()), Ok(Changed::Done)),
        (StartMode::Fail("Instance is busy running a \"start\" operation".into()), Ok(Changed::Done)),
        (StartMode::Fail("Cannot allocate memory".into()), failed("Cannot allocate memory")),
        (StartMode::Fail(String::new()), failed("the server gave no reason")),
        (StartMode::Vanish, Err(ChangeError::ServerGone)),
        (StartMode::Forget, Err(ChangeError::ServerGone)),
    ];
    for (mode, expected) in cases {
        let fake = fake(mode.clone());
        assert_eq!(start(&fake, "desk"), expected, "{mode:?}");
        assert_eq!(fake.puts().len(), 1, "never a second try: {mode:?}");
        // The same answers end a resume the same way.
        let fake = fake_with(110, mode.clone());
        assert_eq!(change(&fake, "desk", StateAction::Unfreeze), expected, "{mode:?}");
        assert_eq!(fake.puts().len(), 1, "never a second try: {mode:?}");
    }
}

#[test]
fn a_reason_is_short_and_has_no_paths() {
    let fake = fake(StartMode::Fail(
        "Failed to start device \"root\": Missing source path \"/srv/my disks/a.img\" \
         in /var/lib/incus/x\nsecond line"
            .to_owned(),
    ));
    let Err(ChangeError::Failed(reason)) = start(&fake, "desk") else {
        panic!("a failure");
    };
    assert_eq!(reason, "Failed to start device \"root\": Missing source path \"…\" in …");

    fake.set_start(StartMode::Fail("ä".repeat(500)));
    let Err(ChangeError::Failed(reason)) = start(&fake, "desk") else {
        panic!("a failure");
    };
    assert_eq!(reason, format!("{}…", "ä".repeat(120)));
}

#[test]
fn a_server_that_is_not_there_is_gone() {
    let fake = fake(StartMode::Succeed);
    let remote = remote(&fake);
    let dir = fake.dir.path().to_path_buf();
    let server = Server::new(&dir, &remote).expect("server");
    fake.set_silent(true);
    let server = server.with_limit(Duration::from_millis(300));
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    let asked = runtime.block_on(server.change_state("work", "desk", StateAction::Start));
    assert_eq!(asked, Err(ChangeError::ServerGone));
}

#[test]
fn a_start_that_takes_too_long_ends_with_the_time_limit() {
    let fake = fake(StartMode::Pending);
    let server = Server::new(fake.dir.path(), &remote(&fake)).expect("server");
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    let began = Instant::now();
    let asked = runtime.block_on(server.change_state_within("work", "desk", StateAction::Start, Duration::from_millis(1200)));
    assert_eq!(asked, Err(ChangeError::TimedOut));
    assert!(began.elapsed() >= Duration::from_millis(1200));
    assert!(began.elapsed() < Duration::from_secs(5));
    assert_eq!(fake.puts().len(), 1);
    // A server that answers at once is not asked without a pause.
    let waits = fake.requests().iter().filter(|(_, target)| target.contains("/wait?")).count();
    assert!((2..=4).contains(&waits), "{waits}");
}

#[test]
fn the_logged_text_of_a_failure_leaves_out_the_servers_reason() {
    let error = ChangeError::Failed("secret reason".to_owned());
    assert_eq!(error.to_string(), "the request failed");
}

#[test]
fn one_call_sends_one_resume_for_exactly_that_vm() {
    let fake = fake_with(110, StartMode::Succeed);
    assert_eq!(change(&fake, "desk", StateAction::Unfreeze), Ok(Changed::Done));
    assert_eq!(
        fake.puts(),
        [("/1.0/instances/desk/state?project=work".to_owned(), r#"{"action":"unfreeze"}"#.to_owned())]
    );
    assert_eq!(changes(&fake).len(), 1);
}

/// The state is read first: an action the machine no longer calls for is
/// not sent, so a resume never reaches a stopped VM and a start never a
/// paused one.
#[test]
fn nothing_is_sent_once_the_vm_is_in_another_state() {
    for (code, action) in [
        (102, StateAction::Unfreeze),
        (103, StateAction::Unfreeze),
        (112, StateAction::Unfreeze),
        (103, StateAction::Start),
        (110, StateAction::Start),
        (113, StateAction::Start),
        (106, StateAction::Start),
        (107, StateAction::Start),
        (111, StateAction::Unfreeze),
    ] {
        let fake = fake_with(code, StartMode::Succeed);
        assert_eq!(change(&fake, "desk", action), Ok(Changed::NotSent), "{code} {action:?}");
        assert!(changes(&fake).is_empty(), "{code} {action:?}");
    }
    // A VM in error has no console either, and a start is still sent for it.
    let fake = fake_with(112, StartMode::Succeed);
    assert_eq!(start(&fake, "desk"), Ok(Changed::Done));
    assert_eq!(fake.puts().len(), 1);
}

#[test]
fn a_state_that_cannot_be_read_sends_nothing() {
    for (status, expected) in [(403, ChangeError::Refused), (404, ChangeError::NotFound)] {
        let fake = fake_with(110, StartMode::Succeed);
        fake.set_reply(Some((status, r#"{"type":"error","error":"no"}"#.to_owned())));
        assert_eq!(change(&fake, "desk", StateAction::Unfreeze), Err(expected), "{status}");
        assert!(changes(&fake).is_empty(), "{status}");
    }
}

/// Reading whether a machine is paused changes nothing, and an answer that
/// cannot be used is an error, not "running".
#[test]
fn whether_a_vm_is_paused_is_only_read() {
    let paused = |fake: &FakeIncus, name: &str| {
        incus_client::api::vm_is_paused(fake.dir.path(), &remote(fake), "work", name)
    };
    for (code, expected) in [(103, false), (102, false), (109, false), (110, true)] {
        let fake = fake_with(code, StartMode::Succeed);
        assert_eq!(paused(&fake, "desk"), Ok(expected), "{code}");
        assert!(changes(&fake).is_empty(), "{code}");
    }
    let fake = fake_with(110, StartMode::Succeed);
    assert_eq!(paused(&fake, "gone"), Err(ChangeError::NotFound));
    fake.set_reply(Some((403, r#"{"type":"error","error":"no","error_code":403}"#.to_owned())));
    assert_eq!(paused(&fake, "desk"), Err(ChangeError::Refused));
    fake.set_reply(Some((200, "{}".to_owned())));
    assert!(paused(&fake, "desk").is_err());
}
