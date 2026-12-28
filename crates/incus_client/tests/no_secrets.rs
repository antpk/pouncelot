//! Task 1d-3: tungstenite writes the websocket request, secret in its
//! address, at trace level; check no other target leaks a secret.

mod fake_incus;

use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use incus_client::api::{ApiError, Server};
use incus_client::files::{Access, Remote};
use log::{LevelFilter, Log, Metadata, Record};
use tokio_tungstenite::tungstenite::{Bytes, Message};

use fake_incus::{DataMode, FakeIncus, FakeVm};

/// Every line the recording logger saw, in order.
static RECORDS: Mutex<Vec<String>> = Mutex::new(Vec::new());
/// Set once, by the one test that installs the logger.
static INSTALLED: OnceLock<()> = OnceLock::new();

/// Records every target but the tungstenite ones, at every level.
struct RecordingLogger;

impl Log for RecordingLogger {
    fn enabled(&self, metadata: &Metadata) -> bool {
        !metadata.target().starts_with("tungstenite")
            && !metadata.target().starts_with("tokio_tungstenite")
    }

    fn log(&self, record: &Record) {
        if self.enabled(record.metadata()) {
            RECORDS
                .lock()
                .expect("the record lock")
                .push(format!("{}", record.args()));
        }
    }

    fn flush(&self) {}
}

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

#[tokio::test]
async fn no_line_a_library_records_carries_a_secret() {
    INSTALLED.get_or_init(|| {
        log::set_boxed_logger(Box::new(RecordingLogger)).expect("the logger is set once");
        log::set_max_level(LevelFilter::Trace);
    });

    let fake = start_fake();
    fake.set_vms(vec![vm("test-vm", 103)]);
    let server = server_for(&fake);

    // A plain list.
    let vms = server.list_vms().await.expect("the list");
    assert_eq!(vms.len(), 1);

    // A console, one data channel that echoes, then a refused one.
    let console = server
        .open_console("default", "test-vm")
        .await
        .expect("the console opens");
    let mut channel = console
        .open_channel()
        .await
        .expect("the data channel opens");
    channel
        .send(Message::Binary(Bytes::from_static(b"ping")))
        .await
        .expect("the send");
    let echoed = tokio::time::timeout(Duration::from_secs(5), channel.next())
        .await
        .expect("the echo in time")
        .expect("a message")
        .expect("the message decodes");
    assert_eq!(echoed, Message::Binary(Bytes::from_static(b"ping")));
    drop(channel);
    fake.set_data(DataMode::Refuse);
    let refused = console.open_channel().await.expect_err("the channel is refused");
    assert_eq!(refused, ApiError::Refused);
    drop(console);

    // A certificate mismatch: a server whose pin no longer matches.
    let other = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_owned()])
        .expect("another certificate");
    std::fs::write(
        fake.dir.path().join("servercerts").join("fake.crt"),
        other.cert.pem(),
    )
    .expect("write the new pin");
    let mismatch = server_for(&fake).list_vms().await.expect_err("a changed certificate");
    assert_eq!(mismatch, ApiError::Certificate);

    // A distinctive slice of the client key's base64 body, so a leak
    // shows up even without its PEM header.
    let key = std::fs::read_to_string(fake.dir.path().join("client.key")).expect("read the key");
    let body: String = key.lines().filter(|line| !line.starts_with("-----")).collect();
    assert!(body.len() >= 80, "the client key has a base64 body");
    let start = body.len() / 4;
    let key_probe = &body[start..start + 40];

    let lines = RECORDS.lock().expect("the record lock");
    assert!(!lines.is_empty(), "the logger recorded something");
    for line in lines.iter() {
        for (what, needle) in [
            ("the data secret", "data-secret"),
            ("the control secret", "control-secret"),
            ("a PEM header", "BEGIN"),
            ("a secret in a query", "secret="),
            ("the client key", key_probe),
        ] {
            assert!(!line.contains(needle), "a recorded line leaks {what}: {line}");
        }
    }
}