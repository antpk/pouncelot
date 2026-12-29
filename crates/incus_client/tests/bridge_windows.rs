//! Bridge tests for Windows (task B3); nothing here touches a real Incus
//! server or the real config folder.
#![cfg(windows)]

mod fake_incus;

use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

use fake_incus::{DataMode, FakeIncus, FakeVm};
use incus_client::api::{ApiError, Server};
use incus_client::bridge::Bridge;
use incus_client::files::{Access, Remote};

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

/// Reads until `want` bytes arrived; a timeout or an early end fails.
fn read_until(stream: &mut TcpStream, want: usize) -> Vec<u8> {
    let mut got = Vec::new();
    let mut chunk = [0u8; 64 * 1024];
    while got.len() < want {
        let read = stream.read(&mut chunk).expect("the read within five seconds");
        assert!(read > 0, "the stream ended after {} bytes", got.len());
        got.extend_from_slice(&chunk[..read]);
    }
    got
}

/// Two channels carry different bytes at once; each gets only its own.
#[test]
fn two_channels_echo_at_once() {
    let fake = start_fake();
    fake.set_vms(vec![vm("test-vm", 103)]);
    let bridge = Bridge::open_console(server_for(&fake), "default", "test-vm")
        .expect("the bridge opens");
    let sockets = bridge.channel_sockets();
    let first = sockets.take().expect("the first socket");
    let second = sockets.take().expect("the second socket");
    std::thread::scope(|scope| {
        let handle = scope.spawn(move || {
            let mut stream = second;
            stream.write_all(b"second").expect("the write");
            assert_eq!(read_until(&mut stream, 6).as_slice(), b"second");
        });
        let mut stream = first;
        stream.write_all(b"first!").expect("the write");
        assert_eq!(read_until(&mut stream, 6).as_slice(), b"first!");
        handle.join().expect("the second channel");
    });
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
    assert!(incus_client::bridge::wait_for_ends(Duration::from_secs(5)));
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
    let mut stream = sockets.take().expect("the socket");
    stream.set_read_timeout(Some(Duration::from_secs(1))).expect("the read timeout");
    fake.close_control();
    let deadline = Instant::now() + Duration::from_secs(1);
    while Instant::now() < deadline && !bridge.has_ended() {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(bridge.has_ended(), "has_ended is set");
    assert_eq!(stream.read(&mut [0u8; 16]).expect("the end within one second"), 0);
    assert!(sockets.take().is_none(), "no socket after the end");
    assert_eq!(bridge.error(), None);
}

/// `DataMode::Refuse`: the taken socket reads its end (0 bytes) and
/// `error()` gives the error.
#[test]
fn refused_channel_reads_its_end_and_keeps_the_error() {
    let fake = start_fake();
    fake.set_vms(vec![vm("test-vm", 103)]);
    let bridge = Bridge::open_console(server_for(&fake), "default", "test-vm")
        .expect("the bridge opens");
    fake.set_data(DataMode::Refuse);
    let sockets = bridge.channel_sockets();
    let mut stream = sockets.take().expect("the socket");
    assert_eq!(stream.read(&mut [0u8; 16]).expect("the end"), 0);
    assert_eq!(bridge.error(), Some(ApiError::Refused));
}

/// Bytes written right after `take()`, then the bridge dropped at once:
/// with `DataMode::Record { delay: 0 }` all bytes reach `fake.recorded()`.
#[test]
fn bytes_right_before_drop_arrive() {
    let fake = start_fake();
    fake.set_vms(vec![vm("test-vm", 103)]);
    fake.set_data(DataMode::Record { delay: Duration::ZERO });
    let bridge = Bridge::open_console(server_for(&fake), "default", "test-vm")
        .expect("the bridge opens");
    let sockets = bridge.channel_sockets();
    let mut stream = sockets.take().expect("the socket");
    stream.write_all(b"x").expect("the write");
    drop(stream);
    drop(bridge);
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        if fake.recorded() == b"x" {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("the recorded bytes never arrived");
}