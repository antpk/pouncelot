//! Bridge tests (story 2, tasks 2a and 2b) against the fake server;
//! nothing here ever touches a real Incus server or the real config
//! folder. On Unix a client connects to the bridge's socket, on Windows
//! it takes a ready one; what only Windows has is in `bridge_windows.rs`.

mod fake_incus;

use std::io::{Read, Write};
#[cfg(unix)]
use std::os::unix::net::{UnixListener as Listener, UnixStream as Stream};
#[cfg(windows)]
use std::net::{TcpListener as Listener, TcpStream as Stream};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use fake_incus::{DataMode, FakeIncus, FakeVm};
use incus_client::api::{ApiError, Server};
use incus_client::bridge::Bridge;
use incus_client::files::{Access, Remote};

/// How long a test waits for bytes or an error.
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

/// One connection to the bridge; reads time out after five seconds.
fn connect(bridge: &Bridge) -> Stream {
    #[cfg(unix)]
    let stream = Stream::connect(bridge.socket_path()).expect("the bridge socket");
    #[cfg(windows)]
    let stream = bridge.channel_sockets().take().expect("a ready socket");
    stream
        .set_read_timeout(Some(WAIT))
        .expect("the read timeout");
    stream
}

/// The private folder of the bridge; Windows has none.
fn folder_of(bridge: &Bridge) -> Option<PathBuf> {
    #[cfg(unix)]
    return bridge.socket_path().parent().map(PathBuf::from);
    #[cfg(windows)]
    {
        let _ = bridge;
        None
    }
}

/// The client writes nothing more and goes. Windows loses bytes that are on
/// their way when a TCP connection closes with something unread, so there the
/// client ends the sending and reads until the end first.
fn go(mut client: Stream) {
    if cfg!(windows) {
        client.shutdown(std::net::Shutdown::Write).expect("the end of the sending");
        let mut rest = [0u8; 64 * 1024];
        while client.read(&mut rest).is_ok_and(|size| size > 0) {}
    }
}

/// Reads until `want` bytes arrived; a timeout or an early end fails.
fn read_until(stream: &mut Stream, want: usize) -> Vec<u8> {
    let mut got = Vec::new();
    let mut chunk = [0u8; 64 * 1024];
    while got.len() < want {
        let read = stream.read(&mut chunk).expect("the read within five seconds");
        assert!(read > 0, "the stream ended after {} bytes", got.len());
        got.extend_from_slice(&chunk[..read]);
    }
    got
}

#[test]
fn two_connections_echo_at_once() {
    let fake = start_fake();
    fake.set_vms(vec![vm("test-vm", 103)]);
    let bridge = Bridge::open_console(server_for(&fake), "default", "test-vm")
        .expect("the bridge opens");
    let first = connect(&bridge);
    let second = connect(&bridge);
    std::thread::scope(|scope| {
        let handle = scope.spawn(move || {
            let mut stream = second;
            stream.write_all(b"second").expect("the write");
            assert_eq!(read_until(&mut stream, 6).as_slice(), b"second");
        });
        let mut stream = first;
        stream.write_all(b"first!").expect("the write");
        assert_eq!(read_until(&mut stream, 6).as_slice(), b"first!");
        handle.join().expect("the second connection");
    });
}

#[test]
fn a_mebibyte_flows_both_ways_and_comes_back_the_same() {
    let fake = start_fake();
    fake.set_vms(vec![vm("test-vm", 103)]);
    let bridge = Bridge::open_console(server_for(&fake), "default", "test-vm")
        .expect("the bridge opens");
    let writer = connect(&bridge);
    let mut reader = writer.try_clone().expect("the second handle");
    let sent: Vec<u8> = (0..1024 * 1024).map(|byte| (byte % 251) as u8).collect();
    let expected = sent.clone();
    std::thread::scope(|scope| {
        let handle = scope.spawn(move || {
            let mut stream = writer;
            stream.write_all(&sent).expect("the write");
        });
        assert_eq!(
            read_until(&mut reader, expected.len()).as_slice(),
            expected.as_slice()
        );
        handle.join().expect("the writer");
    });
}

#[cfg(unix)]
#[test]
fn the_folder_is_private() {
    use std::os::unix::fs::PermissionsExt;
    let fake = start_fake();
    fake.set_vms(vec![vm("test-vm", 103)]);
    let bridge = Bridge::open_console(server_for(&fake), "default", "test-vm")
        .expect("the bridge opens");
    let folder = bridge.socket_path().parent().expect("the folder");
    let mode = std::fs::metadata(folder)
        .expect("the folder metadata")
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o700);
}

#[test]
fn a_refused_data_channel_ends_the_connection_and_keeps_the_error() {
    let fake = start_fake();
    fake.set_vms(vec![vm("test-vm", 103)]);
    let bridge = Bridge::open_console(server_for(&fake), "default", "test-vm")
        .expect("the bridge opens");
    fake.set_data(DataMode::Refuse);
    let mut stream = connect(&bridge);
    // The connection ends without a byte; the error says why.
    assert_eq!(stream.read(&mut [0u8; 16]).expect("the end"), 0);
    assert_eq!(bridge.error(), Some(ApiError::Refused));
}

#[test]
fn every_byte_is_sent_before_the_client_goes() {
    let fake = start_fake();
    fake.set_vms(vec![vm("test-vm", 103)]);
    let bridge = Bridge::open_console(server_for(&fake), "default", "test-vm")
        .expect("the bridge opens");
    fake.set_data(DataMode::Record {
        delay: Duration::from_millis(20),
    });
    let mut stream = connect(&bridge);
    let mut expected = Vec::new();
    for number in 0..50u8 {
        let message = format!("message-{number}");
        expected.extend_from_slice(message.as_bytes());
        stream.write_all(message.as_bytes()).expect("the write");
    }
    // The socket goes at once; every byte still arrives.
    drop(stream);
    let deadline = Instant::now() + WAIT;
    while Instant::now() < deadline {
        if fake.recorded() == expected {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("the recorded bytes never arrived");
}

#[test]
fn a_stopped_vm_gives_stopped() {
    let fake = start_fake();
    fake.set_vms(vec![vm("test-vm", 102)]);
    let error = Bridge::open_console(server_for(&fake), "default", "test-vm")
        .err()
        .expect("the stopped VM gives an error");
    assert_eq!(error, ApiError::Stopped);
}

#[cfg(unix)]
#[test]
fn the_folder_is_gone_after_the_bridge_is_dropped() {
    let fake = start_fake();
    fake.set_vms(vec![vm("test-vm", 103)]);
    let bridge = Bridge::open_console(server_for(&fake), "default", "test-vm")
        .expect("the bridge opens");
    let socket_path = bridge.socket_path().to_path_buf();
    let folder = socket_path.parent().expect("the folder").to_path_buf();
    drop(bridge);
    assert!(incus_client::bridge::wait_for_ends(Duration::from_secs(5)));
    assert!(!socket_path.exists(), "the socket is gone");
    assert!(!folder.exists(), "the folder is gone");
}

/// The server ends the control websocket; the open connection is cut
/// at once and `has_ended` says so.
#[test]
fn the_server_ending_control_cuts_every_connection() {
    let fake = start_fake();
    fake.set_vms(vec![vm("test-vm", 103)]);
    let bridge = Bridge::open_console(server_for(&fake), "default", "test-vm")
        .expect("the bridge opens");
    let mut stream = connect(&bridge);
    stream
        .set_read_timeout(Some(Duration::from_secs(1)))
        .expect("the read timeout");
    fake.close_control();
    assert_eq!(
        stream.read(&mut [0u8; 16]).expect("the read within one second"),
        0,
        "the client reads the end"
    );
    let deadline = Instant::now() + Duration::from_secs(1);
    while Instant::now() < deadline && !bridge.has_ended() {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(bridge.has_ended(), "has_ended is set");
}

/// The socket and the bridge both go while messages still flow; every
/// byte still arrives and the console is let go.
#[test]
fn dropping_while_messages_still_flow_loses_nothing() {
    let fake = start_fake();
    fake.set_vms(vec![vm("test-vm", 103)]);
    let bridge = Bridge::open_console(server_for(&fake), "default", "test-vm")
        .expect("the bridge opens");
    fake.set_data(DataMode::Record {
        delay: Duration::from_millis(5),
    });
    let mut stream = connect(&bridge);
    let mut expected = Vec::new();
    for number in 0..40u8 {
        let message = format!("message-{number}");
        expected.extend_from_slice(message.as_bytes());
        stream.write_all(message.as_bytes()).expect("the write");
    }
    // The socket goes, and the bridge goes at once with it.
    drop(stream);
    drop(bridge);
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        if fake.recorded() == expected && !fake.console_open() {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("the recorded bytes never arrived");
}

/// A client that never closes does not stop the drop; the console and
/// the folder still go within two seconds.
#[test]
fn a_stuck_client_does_not_stop_the_drop() {
    let fake = start_fake();
    fake.set_vms(vec![vm("test-vm", 103)]);
    let bridge = Bridge::open_console(server_for(&fake), "default", "test-vm")
        .expect("the bridge opens");
    let folder = folder_of(&bridge);
    let folder_exists = || folder.as_ref().is_some_and(|folder| folder.exists());
    assert_eq!(folder_exists(), cfg!(unix), "only Unix has a folder");
    let client = connect(&bridge);
    let started = Instant::now();
    drop(bridge);
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "the drop returns"
    );
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline && (fake.console_open() || folder_exists()) {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!fake.console_open(), "the console is let go");
    assert!(!folder_exists(), "the folder is gone");
    drop(client);
}

/// After the first bridge is dropped, the next one for the same VM
/// opens within two seconds.
#[test]
fn the_next_bridge_opens_after_the_first_is_dropped() {
    let fake = start_fake();
    fake.set_vms(vec![vm("test-vm", 103)]);
    let first = Bridge::open_console(server_for(&fake), "default", "test-vm")
        .expect("the bridge opens");
    drop(first);
    let deadline = Instant::now() + Duration::from_secs(2);
    let second = loop {
        match Bridge::open_console(server_for(&fake), "default", "test-vm") {
            Ok(bridge) => break bridge,
            Err(_) => {
                assert!(Instant::now() < deadline, "the next bridge never opens");
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    };
    drop(second);
}

/// A drop with no client connections returns within 300 milliseconds.
#[test]
fn a_drop_without_connections_returns_quickly() {
    let fake = start_fake();
    fake.set_vms(vec![vm("test-vm", 103)]);
    let bridge = Bridge::open_console(server_for(&fake), "default", "test-vm")
        .expect("the bridge opens");
    let started = Instant::now();
    drop(bridge);
    assert!(
        started.elapsed() < Duration::from_millis(300),
        "the drop returns"
    );
}

/// The client reads no pictures; its input still arrives, also what it
/// writes right before it goes.
#[test]
fn input_arrives_while_pictures_wait() {
    let fake = start_fake();
    fake.set_vms(vec![vm("test-vm", 103)]);
    let bridge = Bridge::open_console(server_for(&fake), "default", "test-vm")
        .expect("the bridge opens");
    #[cfg(unix)]
    let folder = tempfile::tempdir().expect("temp dir");
    #[cfg(unix)]
    let listener = {
        let path = folder.path().join("machine");
        let listener = Listener::bind(&path).expect("bind");
        fake.set_data(DataMode::Unix(path));
        listener
    };
    #[cfg(windows)]
    let listener = {
        let listener = Listener::bind("127.0.0.1:0").expect("bind");
        fake.set_data(DataMode::Tcp(listener.local_addr().expect("the port").port()));
        listener
    };
    let mut client = connect(&bridge);
    client.write_all(b"hello").expect("the write");
    let (mut machine, _) = listener.accept().expect("the machine side");
    machine.set_read_timeout(Some(WAIT)).expect("the read timeout");
    let mut pictures = machine.try_clone().expect("the second handle");
    let sender = std::thread::spawn(move || {
        // Far more than every buffer on the way holds; ends with the client.
        let _ = pictures.write_all(&vec![7u8; 32 * 1024 * 1024]);
    });
    assert_eq!(read_until(&mut machine, 5), b"hello");
    std::thread::sleep(Duration::from_millis(500));
    client.write_all(b"key").expect("the write");
    assert_eq!(read_until(&mut machine, 3), b"key");
    client.write_all(b"last").expect("the write");
    go(client);
    assert_eq!(read_until(&mut machine, 4), b"last");
    drop(machine);
    drop(bridge);
    sender.join().expect("the picture sender");
}

/// An earlier connection that has come and gone does not shorten the wait
/// for the bytes of the last one.
#[test]
fn an_old_connection_does_not_cut_the_last_one() {
    let fake = start_fake();
    fake.set_vms(vec![vm("test-vm", 103)]);
    let bridge = Bridge::open_console(server_for(&fake), "default", "test-vm")
        .expect("the bridge opens");
    let mut first = connect(&bridge);
    first.write_all(b"x").expect("the write");
    read_until(&mut first, 1);
    drop(first);
    std::thread::sleep(Duration::from_millis(600));
    fake.set_data(DataMode::Record { delay: Duration::from_millis(5) });
    let mut last = connect(&bridge);
    for _ in 0..40 {
        last.write_all(b"0123456789").expect("the write");
        std::thread::sleep(Duration::from_millis(1));
    }
    drop(last);
    drop(bridge);
    let deadline = Instant::now() + Duration::from_secs(2);
    while fake.recorded().len() < 400 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(fake.recorded().len(), 400);
}

/// The server ends the console while a channel is still being opened.
#[test]
fn a_half_open_channel_is_cut_with_the_console() {
    let fake = start_fake();
    fake.set_vms(vec![vm("test-vm", 103)]);
    let bridge = Bridge::open_console(server_for(&fake), "default", "test-vm")
        .expect("the bridge opens");
    fake.set_silent(true);
    let mut stream = connect(&bridge);
    std::thread::sleep(Duration::from_millis(200));
    fake.close_control();
    stream.set_read_timeout(Some(Duration::from_secs(1))).expect("the read timeout");
    assert_eq!(stream.read(&mut [0u8; 16]).expect("the end within a second"), 0);
    assert_eq!(bridge.error(), None);
}

/// A client that connects, writes and goes right before the drop.
#[test]
fn a_connection_made_right_before_the_drop_is_carried() {
    let fake = start_fake();
    fake.set_vms(vec![vm("test-vm", 103)]);
    fake.set_data(DataMode::Record { delay: Duration::ZERO });
    for round in 1..=40 {
        let deadline = Instant::now() + Duration::from_secs(2);
        while fake.console_open() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        let bridge = Bridge::open_console(server_for(&fake), "default", "test-vm")
            .expect("the bridge opens");
        connect(&bridge).write_all(b"x").expect("the write");
        drop(bridge);
        assert_eq!(fake.recorded().len(), round, "round {round}");
    }
}
