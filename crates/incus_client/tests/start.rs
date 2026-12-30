//! Starting a VM (plan `plan-t15-start-vm.md`): one `PUT` per call, for the
//! named instance only, and each way it can end.
//!
//! Never connects to a real Incus server: everything runs against the
//! fake server in a temporary folder.

mod fake_incus;

use std::time::{Duration, Instant};

use fake_incus::{FakeIncus, FakeVm, StartMode};
use incus_client::api::{Server, StartError};
use incus_client::files::{read_remotes, Remote};

fn remote(fake: &FakeIncus) -> Remote {
    read_remotes(fake.dir.path())
        .expect("the fake's config")
        .into_iter()
        .find(|remote| remote.name == "fake")
        .expect("the fake remote")
}

/// A fake server with two stopped VMs of the same name in two projects.
fn fake(mode: StartMode) -> FakeIncus {
    let fake = FakeIncus::start();
    let vm = |name: &str, project: &str| FakeVm {
        name: name.to_owned(),
        project: project.to_owned(),
        kind: "virtual-machine".to_owned(),
        status_code: 102,
    };
    fake.set_vms(vec![vm("desk", "default"), vm("desk", "work"), vm("other", "work")]);
    fake.set_start(mode);
    fake
}

fn start(fake: &FakeIncus, instance: &str) -> Result<(), StartError> {
    incus_client::api::start_vm(fake.dir.path(), &remote(fake), "work", instance)
}

/// The requests that change something: everything that is not a GET.
fn changes(fake: &FakeIncus) -> Vec<(String, String)> {
    fake.requests().into_iter().filter(|(method, _)| method != "GET").collect()
}

#[test]
fn one_call_sends_one_start_for_exactly_that_vm() {
    let fake = fake(StartMode::Succeed);
    assert_eq!(start(&fake, "desk"), Ok(()));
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
        assert_eq!(start(&fake, name), Err(StartError::NotFound), "{name:?}");
    }
    assert!(fake.requests().is_empty());
    // A slash stays inside the one segment.
    assert_eq!(start(&fake, "desk/../x"), Err(StartError::NotFound));
    assert_eq!(fake.puts()[0].0, "/1.0/instances/desk%2F..%2Fx/state?project=work");
}

#[test]
fn each_way_it_can_fail() {
    let failed = |reason: &str| Err(StartError::Failed(reason.to_owned()));
    let cases = [
        (StartMode::Refuse(403, "not authorized".into()), Err(StartError::Refused)),
        (StartMode::Refuse(401, "not authorized".into()), Err(StartError::Refused)),
        (StartMode::Refuse(404, "Instance not found".into()), Err(StartError::NotFound)),
        (StartMode::Refuse(400, "Instance is busy running a \"stop\" operation".into()),
            failed("Instance is busy running a \"stop\" operation")),
        (StartMode::Refuse(400, "The instance is already running".into()), Ok(())),
        (StartMode::Fail("The instance is already running".into()), Ok(())),
        (StartMode::Fail("Instance is busy running a \"start\" operation".into()), Ok(())),
        (StartMode::Fail("Cannot allocate memory".into()), failed("Cannot allocate memory")),
        (StartMode::Fail(String::new()), failed("the server gave no reason")),
        (StartMode::Vanish, Err(StartError::ServerGone)),
        (StartMode::Forget, Err(StartError::ServerGone)),
    ];
    for (mode, expected) in cases {
        let fake = fake(mode.clone());
        assert_eq!(start(&fake, "desk"), expected, "{mode:?}");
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
    let Err(StartError::Failed(reason)) = start(&fake, "desk") else {
        panic!("a failure");
    };
    assert_eq!(reason, "Failed to start device \"root\": Missing source path \"…\" in …");

    fake.set_start(StartMode::Fail("ä".repeat(500)));
    let Err(StartError::Failed(reason)) = start(&fake, "desk") else {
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
    let asked = runtime.block_on(server.start_vm("work", "desk"));
    assert_eq!(asked, Err(StartError::ServerGone));
}

#[test]
fn a_start_that_takes_too_long_ends_with_the_time_limit() {
    let fake = fake(StartMode::Pending);
    let server = Server::new(fake.dir.path(), &remote(&fake)).expect("server");
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    let began = Instant::now();
    let asked = runtime.block_on(server.start_vm_within("work", "desk", Duration::from_millis(1200)));
    assert_eq!(asked, Err(StartError::TimedOut));
    assert!(began.elapsed() >= Duration::from_millis(1200));
    assert!(began.elapsed() < Duration::from_secs(5));
    assert_eq!(fake.puts().len(), 1);
    // A server that answers at once is not asked without a pause.
    let waits = fake.requests().iter().filter(|(_, target)| target.contains("/wait?")).count();
    assert!((2..=4).contains(&waits), "{waits}");
}

#[test]
fn the_logged_text_of_a_failure_leaves_out_the_servers_reason() {
    let error = StartError::Failed("secret reason".to_owned());
    assert_eq!(error.to_string(), "the start failed");
}
