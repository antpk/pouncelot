//! What the bridge does on Windows only: it hands out ready sockets (T13,
//! task B3). The tests for every system are in `bridge.rs`. Nothing here touches a real Incus
//! server or the real config folder.
#![cfg(windows)]

mod fake_incus;

use std::io::Read;
use std::net::TcpStream;
use std::time::{Duration, Instant};

use fake_incus::{FakeIncus, FakeVm};
use incus_client::api::Server;
use incus_client::bridge::{wait_for_ends, Bridge, ChannelSockets};
use incus_client::files::{Access, Remote};

/// How long a test waits for bytes or an end.
const WAIT: Duration = Duration::from_secs(5);

fn start_fake() -> FakeIncus {
    std::thread::scope(|scope| {
        scope
            .spawn(FakeIncus::start)
            .join()
            .expect("the fake server starts")
    })
}

fn vm(name: &str, status_code: u16) -> FakeVm {
    FakeVm {
        name: name.to_owned(),
        project: "default".to_owned(),
        kind: "virtual-machine".to_owned(),
        status_code,
    }
}

/// A [`Server`] for the fake server, built from its config folder.
fn server_for(fake: &FakeIncus) -> Server {
    let remote = Remote {
        name: "fake".to_owned(),
        project: "default".to_owned(),
        access: Access::Usable {
            url: url::Url::parse(&format!("https://127.0.0.1:{}", fake.port))
                .expect("the address parses"),
        },
    };
    Server::new(fake.dir.path(), &remote).expect("the server builds")
}

/// Takes one socket; reads time out after five seconds.
fn take(sockets: &ChannelSockets) -> TcpStream {
    let stream = sockets.take().expect("a socket");
    stream.set_read_timeout(Some(WAIT)).expect("the read timeout");
    stream
}

/// How many handles this process has open; sockets are among them.
fn open_handles() -> u32 {
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessHandleCount};
    let mut count = 0;
    // SAFETY: the handle of the own process is always valid, and `count`
    // lives until the call returns.
    let done = unsafe { GetProcessHandleCount(GetCurrentProcess(), &mut count) };
    assert_ne!(done, 0, "the handles are counted");
    count
}

/// Five `take()` calls give a socket; the sixth gives None.
#[test]
fn five_sockets_then_none() {
    let fake = start_fake();
    fake.set_vms(vec![vm("test-vm", 103)]);
    let bridge = Bridge::open_console(server_for(&fake), "default", "test-vm")
        .expect("the bridge opens");
    let sockets = bridge.channel_sockets();
    for _ in 0..5 {
        assert!(sockets.take().is_some(), "a socket is given");
    }
    assert!(sockets.take().is_none(), "no more sockets");
}

/// After the bridge is dropped, a kept `ChannelSockets` gives None.
#[test]
fn after_drop_sockets_give_none() {
    let fake = start_fake();
    fake.set_vms(vec![vm("test-vm", 103)]);
    let bridge = Bridge::open_console(server_for(&fake), "default", "test-vm")
        .expect("the bridge opens");
    let sockets = bridge.channel_sockets();
    drop(bridge);
    assert!(wait_for_ends(WAIT));
    assert!(sockets.take().is_none(), "no socket after the drop");
}

/// After the server ends the control websocket and `has_ended` is true:
/// `take()` gives None, a channel taken before reads its end, and
/// `error()` is None.
#[test]
fn server_end_gives_none_and_reads_the_end() {
    let fake = start_fake();
    fake.set_vms(vec![vm("test-vm", 103)]);
    let bridge = Bridge::open_console(server_for(&fake), "default", "test-vm")
        .expect("the bridge opens");
    let sockets = bridge.channel_sockets();
    let mut stream = take(&sockets);
    fake.close_control();
    let deadline = Instant::now() + WAIT;
    while Instant::now() < deadline && !bridge.has_ended() {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(bridge.has_ended(), "has_ended is set");
    assert_eq!(stream.read(&mut [0u8; 16]).expect("the end within five seconds"), 0);
    assert!(sockets.take().is_none(), "no socket after the end");
    assert_eq!(bridge.error(), None);
}

/// A dropped bridge closes everything it had, also the sockets nobody took,
/// and also while the SPICE driver still keeps its `ChannelSockets`.
#[test]
fn kept_channel_sockets_hold_nothing_open() {
    let fake = start_fake();
    fake.set_vms(vec![vm("test-vm", 103)]);
    let mut kept = Vec::new();
    let mut open_and_drop = || {
        let bridge = Bridge::open_console(server_for(&fake), "default", "test-vm")
            .expect("the bridge opens");
        let sockets = bridge.channel_sockets();
        drop(take(&sockets));
        kept.push(sockets);
        drop(bridge);
        assert!(wait_for_ends(WAIT), "the bridge ends");
    };
    // The first ones also load what Windows keeps for the whole process.
    (0..3).for_each(|_| open_and_drop());
    let before = open_handles();
    (0..10).for_each(|_| open_and_drop());
    // Nine unused sockets for each bridge would be 90 more. The runtimes end
    // in the background, so the count may need a moment.
    let deadline = Instant::now() + WAIT;
    while open_handles() > before + 20 {
        assert!(
            Instant::now() < deadline,
            "{before} handles before, {} after",
            open_handles()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}
