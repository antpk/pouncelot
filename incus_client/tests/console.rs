//! Console and websocket tests for the fake Incus server (story 1d,
//! task 1d-1a). The 400 texts and the secret names stay exactly as the
//! plan writes them; later tasks test against them.
//!
//! Never connects to a real Incus server: everything runs against the
//! fake server in a temporary folder.

mod fake_incus;

use std::sync::Arc;
use std::time::Duration;

use fake_incus::{DataMode, FakeIncus, FakeVm};
use futures_util::{SinkExt, StreamExt};
use incus_client::api::{ApiError, Server};
use incus_client::files::{Access, Remote};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use incus_client::tls::client_config;
use tokio_tungstenite::{tungstenite::{Bytes, Message}, WebSocketStream};

/// A console POST body, kept as one constant so the tests can check
/// that the server recorded it.
const CONSOLE_BODY: &str = "{\"type\":\"vga\",\"width\":0,\"height\":0}";

/// Starts the fake server on its own thread: `start()` builds its own
/// runtime, and a `#[tokio::test]` thread already carries one.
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

/// A client that trusts the fake server and sends its client
/// certificate, like the app does through `client_config`.
fn client(fake: &FakeIncus) -> reqwest::Client {
    let config = client_config(fake.dir.path(), "fake").expect("client config");
    reqwest::Client::builder()
        .tls_backend_preconfigured(config)
        .no_proxy()
        .build()
        .expect("client")
}

/// The parsed JSON body of an answer; reqwest's `json` feature is off,
/// so the text is parsed by hand.
async fn answer_json(response: reqwest::Response) -> serde_json::Value {
    let text = response.text().await.expect("the answer is text");
    serde_json::from_str(&text).expect("the answer is JSON")
}

fn console_url(fake: &FakeIncus, name: &str) -> String {
    format!(
        "https://127.0.0.1:{}/1.0/instances/{}/console?project=default",
        fake.port, name
    )
}

/// Opens a console; asserts the 202 and returns its parsed answer.
async fn open_console(
    fake: &FakeIncus,
    client: &reqwest::Client,
    name: &str,
) -> serde_json::Value {
    let response = client
        .post(console_url(fake, name))
        .body(CONSOLE_BODY)
        .send()
        .await
        .expect("the console POST");
    assert_eq!(response.status(), 202);
    answer_json(response).await
}

/// Connects one websocket of an open console by its secret, over
/// tokio-rustls and `client_async`, and asserts the 101.
async fn connect_ws(
    fake: &FakeIncus,
    op: &str,
    secret: &str,
) -> WebSocketStream<tokio_rustls::client::TlsStream<tokio::net::TcpStream>>
{
    let config = client_config(fake.dir.path(), "fake").expect("client config");
    let connector = tokio_rustls::TlsConnector::from(Arc::new(config));
    let tcp = tokio::net::TcpStream::connect(("127.0.0.1", fake.port))
        .await
        .expect("connect");
    let server_name =
        rustls::pki_types::ServerName::try_from("127.0.0.1").expect("the server name");
    let tls = tokio::time::timeout(Duration::from_secs(5), connector.connect(server_name, tcp))
        .await
        .expect("the TLS handshake in time")
        .expect("the TLS stream");
    let url = format!(
        "wss://127.0.0.1:{}/1.0/operations/{}/websocket?secret={}",
        fake.port, op, secret
    );
    let (ws, response) =
        tokio::time::timeout(Duration::from_secs(5), tokio_tungstenite::client_async(&url, tls))
            .await
            .expect("the websocket handshake in time")
            .expect("the handshake succeeds");
    assert_eq!(response.status(), 101);
    ws
}

#[tokio::test]
async fn open_console_returns_the_operation_and_echoes() {
    let fake = start_fake();
    fake.set_vms(vec![vm("test-vm", 103)]);
    let client = client(&fake);
    let answer = open_console(&fake, &client, "test-vm").await;
    assert_eq!(answer["operation"].as_str(), Some("/1.0/operations/op-1"));
    assert_eq!(answer["status_code"].as_u64(), Some(100));
    let fds = &answer["metadata"]["metadata"]["fds"];
    assert_eq!(fds["0"].as_str(), Some("data-secret-1"));
    assert_eq!(fds["control"].as_str(), Some("control-secret-1"));
    assert_eq!(fake.body_of_last_post(), CONSOLE_BODY);
    assert!(fake.console_open());

    let control = connect_ws(&fake, "op-1", "control-secret-1").await;
    let mut data = connect_ws(&fake, "op-1", "data-secret-1").await;
    assert_eq!(fake.data_opened(), 1);

    data.send(Message::Binary(Bytes::from_static(b"hello")))
        .await
        .expect("the send");
    let echoed = tokio::time::timeout(Duration::from_secs(5), data.next())
        .await
        .expect("the echo in time")
        .expect("a message arrives")
        .expect("the message is well formed");
    assert_eq!(echoed, Message::Binary(Bytes::from_static(b"hello")));
    drop(control);
    drop(data);
}

#[tokio::test]
async fn a_second_console_while_one_is_open_is_refused() {
    let fake = start_fake();
    fake.set_vms(vec![vm("test-vm", 103)]);
    let client = client(&fake);
    open_console(&fake, &client, "test-vm").await;
    let control = connect_ws(&fake, "op-1", "control-secret-1").await;
    let response = client
        .post(console_url(&fake, "test-vm"))
        .body(CONSOLE_BODY)
        .send()
        .await
        .expect("the second POST");
    assert_eq!(response.status(), 400);
    let body = answer_json(response).await;
    assert_eq!(
        body["error"].as_str(),
        Some("This console is already connected")
    );
    assert_eq!(body["error_code"].as_u64(), Some(400));
    drop(control);
}

#[tokio::test]
async fn after_close_control_a_new_console_works() {
    let fake = start_fake();
    fake.set_vms(vec![vm("test-vm", 103)]);
    let client = client(&fake);
    open_console(&fake, &client, "test-vm").await;
    let control = connect_ws(&fake, "op-1", "control-secret-1").await;
    fake.close_control();
    // The server ends the console when it sees the close; the next POST
    // works within a second.
    let mut answer = None;
    for _ in 0..20 {
        let response = client
            .post(console_url(&fake, "test-vm"))
            .body(CONSOLE_BODY)
            .send()
            .await
            .expect("the POST after the close");
        if response.status() == 400 {
            tokio::time::sleep(Duration::from_millis(50)).await;
            continue;
        }
        assert_eq!(response.status(), 202);
        answer = Some(answer_json(response).await);
        break;
    }
    let answer = answer.expect("a new console opened within a second");
    assert_eq!(answer["operation"].as_str(), Some("/1.0/operations/op-2"));
    drop(control);
}

#[tokio::test]
async fn a_wrong_secret_gives_an_error() {
    let fake = start_fake();
    fake.set_vms(vec![vm("test-vm", 103)]);
    let client = client(&fake);
    open_console(&fake, &client, "test-vm").await;
    let url = format!(
        "https://127.0.0.1:{}/1.0/operations/op-1/websocket?secret=wrong",
        fake.port
    );
    let response = client
        .get(&url)
        .header("Sec-WebSocket-Key", "dGhlIHNhbXBsZSBub25jZQ==")
        .send()
        .await
        .expect("the GET");
    assert_eq!(response.status(), 403);
    let url = format!(
        "https://127.0.0.1:{}/1.0/operations/op-999/websocket?secret=control-secret-1",
        fake.port
    );
    let response = client
        .get(&url)
        .header("Sec-WebSocket-Key", "dGhlIHNhbXBsZSBub25jZQ==")
        .send()
        .await
        .expect("the GET");
    assert_eq!(response.status(), 403);
}

#[tokio::test]
async fn a_stopped_or_frozen_or_unknown_instance_is_refused() {
    let fake = start_fake();
    fake.set_vms(vec![
        FakeVm {
            name: "stopped".to_owned(),
            project: "default".to_owned(),
            kind: "virtual-machine".to_owned(),
            status_code: 102,
        },
        FakeVm {
            name: "frozen".to_owned(),
            project: "default".to_owned(),
            kind: "virtual-machine".to_owned(),
            status_code: 110,
        },
    ]);
    let client = client(&fake);
    for (name, text) in [
        ("stopped", "Instance is not running"),
        ("frozen", "Instance is frozen"),
        ("ghost", "Instance not found"),
    ] {
        let status = if text == "Instance not found" { 404 } else { 400 };
        let response = client
            .post(console_url(&fake, name))
            .body(CONSOLE_BODY)
            .send()
            .await
            .expect("the console POST");
        assert_eq!(response.status(), status, "for {name}");
        let body = answer_json(response).await;
        assert_eq!(body["error"].as_str(), Some(text), "for {name}");
    }
}

#[tokio::test]
async fn a_percent_encoded_name_finds_its_instance() {
    let fake = start_fake();
    fake.set_vms(vec![FakeVm {
        name: "my vm".to_owned(),
        project: "default".to_owned(),
        kind: "virtual-machine".to_owned(),
        status_code: 103,
    }]);
    let client = client(&fake);
    let response = client
        .post(format!(
            "https://127.0.0.1:{}/1.0/instances/my%20vm/console?project=default",
            fake.port
        ))
        .body(CONSOLE_BODY)
        .send()
        .await
        .expect("the console POST");
    assert_eq!(response.status(), 202);
}

#[tokio::test]
async fn a_set_reply_answers_every_request_before_the_routing() {
    let fake = start_fake();
    fake.set_vms(vec![vm("test-vm", 103)]);
    fake.set_reply(Some((400, "{\"error\":\"Instance is not running\"}".to_owned())));
    let client = client(&fake);
    let response = client
        .post(console_url(&fake, "test-vm"))
        .body(CONSOLE_BODY)
        .send()
        .await
        .expect("the console POST");
    assert_eq!(response.status(), 400);
    let body = answer_json(response).await;
    assert_eq!(body["error"].as_str(), Some("Instance is not running"));
    assert!(!fake.console_open());
}

#[cfg(unix)]
#[tokio::test]
async fn the_unix_mode_copies_bytes_and_ends_with_either_side() {
    let dir = tempfile::tempdir().expect("the temp dir");
    let path = dir.path().join("echo.sock");
    let listener = tokio::net::UnixListener::bind(&path).expect("the echo socket");
    let (done_tx, mut done_rx) = tokio::sync::mpsc::unbounded_channel();
    // One echoing connection per phase: it ends when `enough` bytes
    // went back or the peer left, then drops it and signals.
    tokio::spawn(async move {
        for enough in [1024 * 1024, usize::MAX] {
            let Ok((mut stream, _)) = listener.accept().await else {
                return;
            };
            let mut written = 0usize;
            let mut buf = [0u8; 4096];
            while let Ok(n) = stream.read(&mut buf).await {
                if n == 0 || stream.write_all(&buf[..n]).await.is_err() {
                    break;
                }
                written += n;
                if written >= enough {
                    break;
                }
            }
            drop(stream);
            let _ = done_tx.send(());
        }
    });
    let fake = start_fake();
    fake.set_vms(vec![vm("test-vm", 103)]);
    let client = client(&fake);
    open_console(&fake, &client, "test-vm").await;
    let control = connect_ws(&fake, "op-1", "control-secret-1").await;
    fake.set_data(DataMode::Unix(path));
    let mut data = connect_ws(&fake, "op-1", "data-secret-1").await;

    // 1 MiB there and back.
    let chunk = vec![7u8; 64 * 1024];
    for _ in 0..16 {
        data.send(Message::Binary(Bytes::from(chunk.clone())))
            .await
            .expect("the send");
    }
    let mut got = Vec::new();
    while got.len() < 1024 * 1024 {
        let msg = tokio::time::timeout(Duration::from_secs(10), data.next())
            .await
            .expect("the echo in time")
            .expect("a message arrives")
            .expect("the message is well formed");
        let Message::Binary(bytes) = msg else { panic!("the echo is binary") };
        got.extend_from_slice(&bytes);
    }
    assert!(got.iter().all(|byte| *byte == 7));
    // The echoing side ends its connection; the websocket ends too.
    done_rx.recv().await.expect("the echoing side ends");
    let end = tokio::time::timeout(Duration::from_secs(5), data.next())
        .await
        .expect("the websocket ends in time");
    assert!(matches!(
        end,
        None | Some(Ok(Message::Close(_))) | Some(Err(_))
    ));
    // The other way: the websocket ends and the echoing side goes too.
    let data = connect_ws(&fake, "op-1", "data-secret-1").await;
    drop(data);
    done_rx.recv().await.expect("the echoing side sees the end");
    drop(control);
}

#[tokio::test]
async fn the_record_mode_waits_and_keeps_the_order() {
    let fake = start_fake();
    fake.set_vms(vec![vm("test-vm", 103)]);
    let client = client(&fake);
    open_console(&fake, &client, "test-vm").await;
    let control = connect_ws(&fake, "op-1", "control-secret-1").await;
    fake.set_data(DataMode::Record {
        delay: Duration::from_millis(100),
    });
    let mut data = connect_ws(&fake, "op-1", "data-secret-1").await;
    for text in ["one".as_bytes(), "two".as_bytes(), "three".as_bytes()] {
        data.send(Message::Binary(Bytes::copy_from_slice(text)))
            .await
            .expect("the send");
    }
    // Each message waits its delay before it is recorded.
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(fake.recorded().is_empty());
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(fake.recorded(), b"onetwothree");
    drop(control);
    drop(data);
}

#[tokio::test]
async fn a_refused_data_websocket_gets_no_101() {
    let fake = start_fake();
    fake.set_vms(vec![vm("test-vm", 103)]);
    let client = client(&fake);
    open_console(&fake, &client, "test-vm").await;
    let control = connect_ws(&fake, "op-1", "control-secret-1").await;
    fake.set_data(DataMode::Refuse);
    let url = format!(
        "https://127.0.0.1:{}/1.0/operations/op-1/websocket?secret=data-secret-1",
        fake.port
    );
    let response = client
        .get(&url)
        .header("Sec-WebSocket-Key", "dGhlIHNhbXBsZSBub25jZQ==")
        .send()
        .await
        .expect("the GET");
    assert_eq!(response.status(), 403);
    assert_eq!(fake.data_opened(), 0);
    drop(control);
}

/// A [`Server`] for the fake server, built from the config folder the
/// fake server wrote, like the app builds one from `read_remotes`.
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
async fn a_running_vm_gives_an_opened_console() {
    let fake = start_fake();
    fake.set_vms(vec![vm("test-vm", 103)]);
    let server = server_for(&fake);
    let console = server
        .open_console("default", "test-vm")
        .await
        .expect("the console opens");
    // The body of the POST is exactly the one constant.
    assert_eq!(fake.body_of_last_post(), CONSOLE_BODY);
    assert!(fake.console_open());
    drop(console);
}

#[tokio::test]
async fn a_failed_console_maps_to_its_fixed_error() {
    // Each row: the VMs and reply the fake holds, and the error the
    // answer must map to.
    // The nested tuple is the table shape; a type alias would hide it.
    #[allow(clippy::type_complexity)]
    let rows: Vec<(Vec<FakeVm>, Option<(u16, String)>, ApiError)> = vec![
        (vec![vm("test-vm", 102)], None, ApiError::Stopped),
        (vec![vm("test-vm", 110)], None, ApiError::Paused),
        (vec![], None, ApiError::NotFound),
        (
            vec![],
            Some((403, "{\"error\":\"no\"}".to_owned())),
            ApiError::Refused,
        ),
        (
            vec![],
            Some((500, "{\"error\":\"Something else\"}".to_owned())),
            ApiError::Protocol,
        ),
        (
            vec![],
            Some((202, "{\"metadata\":{}}".to_owned())),
            ApiError::Protocol,
        ),
        (
            vec![],
            Some((500, "not json at all".to_owned())),
            ApiError::Protocol,
        ),
    ];
    for (vms, reply, expected) in rows {
        let fake = start_fake();
        fake.set_vms(vms);
        fake.set_reply(reply);
        let server = server_for(&fake);
        let error = server
            .open_console("default", "test-vm")
            .await
            .expect_err("the console fails");
        assert_eq!(error, expected);
    }
}

#[tokio::test]
async fn a_second_console_while_one_is_open_is_in_use() {
    let fake = start_fake();
    fake.set_vms(vec![vm("test-vm", 103)]);
    let server = server_for(&fake);
    let first = server
        .open_console("default", "test-vm")
        .await
        .expect("the first console opens");
    assert!(fake.console_open());
    let error = server
        .open_console("default", "test-vm")
        .await
        .expect_err("the second console fails");
    assert_eq!(error, ApiError::InUse);
    drop(first);
}

#[tokio::test]
async fn the_error_text_is_matched_without_regard_to_case() {
    let rows = [
        ("INSTANCE IS NOT RUNNING", ApiError::Stopped),
        ("instance is not running", ApiError::Stopped),
        ("Instance Is Frozen", ApiError::Paused),
        ("THIS CONSOLE IS ALREADY CONNECTED", ApiError::InUse),
        ("already connected to this console", ApiError::InUse),
    ];
    for (text, expected) in rows {
        let fake = start_fake();
        fake.set_reply(Some((500, format!("{{\"error\":\"{text}\"}}"))));
        let server = server_for(&fake);
        let error = server
            .open_console("default", "test-vm")
            .await
            .expect_err("the console fails");
        assert_eq!(error, expected, "for the text {text}");
    }
}

#[tokio::test]
async fn a_space_in_the_name_and_a_slash_in_the_project_find_the_vm() {
    let fake = start_fake();
    fake.set_vms(vec![FakeVm {
        name: "my vm".to_owned(),
        project: "a/b".to_owned(),
        kind: "virtual-machine".to_owned(),
        status_code: 103,
    }]);
    let server = server_for(&fake);
    let console = server
        .open_console("a/b", "my vm")
        .await
        .expect("the console opens");
    // The request went out percent-encoded and the server decoded it.
    let target = &fake.requests()[0].1;
    assert!(target.contains("my%20vm"), "the name is encoded: {target}");
    assert!(target.contains("a%2Fb"), "the project is encoded: {target}");
    drop(console);
}

#[tokio::test]
async fn no_console_error_carries_the_server_text() {
    let fake = start_fake();
    fake.set_reply(Some((
        500,
        "{\"error\":\"the secret data-secret-1 leaked\"}".to_owned(),
    )));
    let server = server_for(&fake);
    let error = server
        .open_console("default", "test-vm")
        .await
        .expect_err("the console fails");
    assert_eq!(error, ApiError::Protocol);
    for text in [error.to_string(), format!("{error:?}")] {
        assert!(
            !text.contains("secret"),
            "the error leaks server text: {text}"
        );
    }
}

#[tokio::test]
async fn a_console_echoes_through_its_data_channel_and_keeps_control() {
    let fake = start_fake();
    fake.set_vms(vec![vm("test-vm", 103)]);
    let server = server_for(&fake);
    let console = server
        .open_console("default", "test-vm")
        .await
        .expect("the console opens");
    assert!(fake.console_open());
    let mut channel = console
        .open_channel()
        .await
        .expect("the data channel opens");
    assert_eq!(fake.data_opened(), 1);
    channel
        .send(Message::Binary(Bytes::from_static(b"hello")))
        .await
        .expect("the send");
    let echoed = tokio::time::timeout(Duration::from_secs(5), channel.next())
        .await
        .expect("the echo in time")
        .expect("a message")
        .expect("the message decodes");
    assert_eq!(echoed, Message::Binary(Bytes::from_static(b"hello")));
    // The control websocket is still open, so the console stays open.
    assert!(fake.console_open());
    drop(channel);
    drop(console);
}

#[tokio::test]
async fn take_control_ends_the_console_and_a_new_one_works() {
    let fake = start_fake();
    fake.set_vms(vec![vm("test-vm", 103)]);
    let server = server_for(&fake);
    let mut console = server
        .open_console("default", "test-vm")
        .await
        .expect("the console opens");
    assert!(fake.console_open());
    drop(console.take_control().expect("the control websocket is there"));
    // The server ends the console when the control websocket goes away.
    let mut closed = false;
    for _ in 0..20 {
        if !fake.console_open() {
            closed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(closed, "the console closed within a second");
    // A new console opens once the old one is gone.
    let next = server
        .open_console("default", "test-vm")
        .await
        .expect("a new console opens");
    drop(next);
}

#[tokio::test]
async fn a_refused_data_channel_gives_refused() {
    let fake = start_fake();
    fake.set_vms(vec![vm("test-vm", 103)]);
    let server = server_for(&fake);
    let console = server
        .open_console("default", "test-vm")
        .await
        .expect("the console opens");
    fake.set_data(DataMode::Refuse);
    let error = console.open_channel().await.expect_err("the data channel is refused");
    assert_eq!(error, ApiError::Refused);
    // The console is gone, which says nothing about the VM.
    fake.set_reply(Some((404, "{}".to_owned())));
    let error = console.open_channel().await.expect_err("no such console");
    assert_eq!(error, ApiError::Protocol);
    drop(console);
}

#[tokio::test]
async fn a_silent_server_gives_unreachable_within_the_limit() {
    let fake = start_fake();
    fake.set_silent(true);
    let server = server_for(&fake).with_limit(Duration::from_millis(200));
    let started = std::time::Instant::now();
    let error = server
        .open_console("default", "test-vm")
        .await
        .expect_err("the console fails");
    assert_eq!(error, ApiError::Unreachable);
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "the timeout fired in under 2 s"
    );
}

#[tokio::test]
async fn a_console_debug_shows_no_secret() {
    let fake = start_fake();
    fake.set_vms(vec![vm("test-vm", 103)]);
    let server = server_for(&fake);
    let console = server
        .open_console("default", "test-vm")
        .await
        .expect("the console opens");
    let shown = format!("{console:?}");
    assert_eq!(shown, "Console");
    assert!(!shown.contains("secret"), "the debug leaks a secret: {shown}");
    drop(console);
}
