//! A fake Incus server for tests (epic-spice-sources, story 1b).
//!
//! `FakeIncus::start()` writes a config folder like the Incus client's
//! (`config.yml`, `client.crt`, `client.key`, `servercerts/fake.crt`)
//! and serves hand-written HTTP over TLS on 127.0.0.1. A client
//! certificate is required and must be `client.crt` byte for byte.
//! Tests point `incus_client` at the folder; nothing here touches a
//! real server or the real config folder.

#![allow(dead_code)]

use std::fs;
#[cfg(unix)]
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use rustls::client::danger::HandshakeSignatureValid;
use rustls::crypto::{ring, verify_tls12_signature, verify_tls13_signature, CryptoProvider};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::server::ServerConfig;
use rustls::{DigitallySignedStruct, DistinguishedName, Error, SignatureScheme};
use tempfile::TempDir;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::Notify;
use tokio_rustls::TlsAcceptor;
use tokio_tungstenite::{
    tungstenite::{handshake::derive_accept_key, protocol::Role, Message},
    WebSocketStream,
};
use url::form_urlencoded;

/// At most this many bytes of a request head are read.
const MAX_HEAD: usize = 16 * 1024;

/// The body of the 404 answer.
const NOT_FOUND: &str = r#"{"type":"error","error":"not found","error_code":404}"#;

/// One VM the fake server lists.
pub struct FakeVm {
    pub name: String,
    pub project: String,
    pub kind: String,
    pub status_code: u16,
}

/// What a data websocket does once it is open (story 1d).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DataMode {
    /// Every binary message is sent back.
    Echo,
    /// The data websocket is refused with 403 instead of 101.
    Refuse,
    /// Bytes are copied between the websocket and a Unix stream at
    /// this path; a failed connection ends the websocket.
    #[cfg(unix)]
    Unix(PathBuf),
    /// The same with a TCP stream to this port of the own computer.
    #[cfg(windows)]
    Tcp(u16),
    /// Each message is appended to `recorded()` after sleeping `delay`.
    Record { delay: Duration },
}

/// One console operation the fake server has opened.
#[derive(Clone)]
struct Console {
    id: String,
    data_secret: String,
    control_secret: String,
}

/// One request as read from a connection.
struct Request {
    method: String,
    target: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

/// The fake server's changing behaviour, shared by all connections.
struct State {
    requests: Vec<(String, String)>,
    vms: Vec<FakeVm>,
    reply: Option<(u16, String)>,
    silent: bool,
    /// The console operation that is open, if any; `None` once its
    /// control websocket has closed. The fake holds one console at a
    /// time, like a single viewer.
    console: Option<Console>,
    /// Counts the console operations, for the `op-N` ids and secrets.
    console_seq: u32,
    /// What the data websockets do.
    data_mode: DataMode,
    /// The bytes the `Record` mode has appended, in order.
    recorded: Vec<u8>,
    /// How many data websockets have been opened.
    data_opened: AtomicUsize,
    /// Set when the test ends a console through `close_control`.
    closing: AtomicBool,
    /// Wakes the control websocket when `close_control` is called.
    control_notify: Arc<Notify>,
    /// The body of the last POST, for the tests.
    last_post_body: String,
    /// What a start does.
    start: StartMode,
    /// The VM the last start was for.
    starting: Option<(String, String)>,
    /// Target and body of every PUT read so far.
    puts: Vec<(String, String)>,
}

/// How the fake answers `PUT …/state` and the wait for its operation. It
/// takes the request for any VM it knows, which runs once the wait says so.
#[derive(Clone, Debug, Default)]
pub enum StartMode {
    /// The wait answers success and the VM runs from then on.
    #[default]
    Succeed,
    /// The wait answers a failed operation with this reason.
    Fail(String),
    /// The wait answers that the operation still runs.
    Pending,
    /// The connection of the wait closes without an answer.
    Vanish,
    /// The server no longer knows the operation, as after its restart.
    Forget,
    /// The PUT itself is answered with this status and error text.
    Refuse(u16, String),
}

/// A fake Incus server: a config folder in `dir` that
/// `incus_client::tls::client_config` reads, and a TLS server on
/// 127.0.0.1 that answers the instance list and records every request.
pub struct FakeIncus {
    pub dir: TempDir,
    pub port: u16,
    state: Arc<Mutex<State>>,
    runtime: Option<tokio::runtime::Runtime>,
}

impl FakeIncus {
    /// Starts the fake server; its config folder is complete when this
    /// returns. The server runs on its own runtime and stops when the
    /// value is dropped.
    pub fn start() -> FakeIncus {
        let dir = tempfile::tempdir().expect("temp dir");
        let server = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_owned()])
            .expect("server certificate");
        let client =
            rcgen::generate_simple_self_signed(vec!["pouncelot.test".to_owned()])
                .expect("client certificate");
        fs::write(dir.path().join("client.crt"), client.cert.pem()).expect("write client.crt");
        fs::write(dir.path().join("client.key"), client.signing_key.serialize_pem())
            .expect("write client.key");
        fs::create_dir(dir.path().join("servercerts")).expect("create servercerts");
        fs::write(dir.path().join("servercerts").join("fake.crt"), server.cert.pem())
            .expect("write servercerts/fake.crt");
        let state = Arc::new(Mutex::new(State {
            requests: Vec::new(),
            vms: Vec::new(),
            reply: None,
            silent: false,
            console: None,
            console_seq: 0,
            data_mode: DataMode::Echo,
            recorded: Vec::new(),
            data_opened: AtomicUsize::new(0),
            closing: AtomicBool::new(false),
            control_notify: Arc::new(Notify::new()),
            last_post_body: String::new(),
            start: StartMode::default(),
            starting: None,
            puts: Vec::new(),
        }));
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("test runtime");
        let listener = runtime
            .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
            .expect("bind loopback");
        let port = listener.local_addr().expect("bound address").port();
        fs::write(
            dir.path().join("config.yml"),
            format!(
                "remotes:\n  fake:\n    addr: https://127.0.0.1:{port}\n    protocol: incus\n    auth_type: tls\n"
            ),
        )
        .expect("write config.yml");
        let acceptor = TlsAcceptor::from(Arc::new(server_config(&server, &client)));
        runtime.spawn(accept_loop(listener, acceptor, Arc::clone(&state)));
        FakeIncus {
            dir,
            port,
            state,
            runtime: Some(runtime),
        }
    }

    /// Replaces the VMs the instance list returns.
    pub fn set_vms(&self, vms: Vec<FakeVm>) {
        lock(&self.state).vms = vms;
    }

    /// Answers every request with this status and body, when set.
    pub fn set_reply(&self, reply: Option<(u16, String)>) {
        lock(&self.state).reply = reply;
    }

    /// Reads requests but never answers them, when set.
    pub fn set_silent(&self, silent: bool) {
        lock(&self.state).silent = silent;
    }

    /// The `(method, target)` of every request read so far.
    pub fn requests(&self) -> Vec<(String, String)> {
        lock(&self.state).requests.clone()
    }

    /// Whether a console operation is open right now.
    pub fn console_open(&self) -> bool {
        lock(&self.state).console.is_some()
    }

    /// Ends the open console the way the server would when its control
    /// websocket goes away; the control task closes the connection.
    pub fn close_control(&self) {
        let state = lock(&self.state);
        state.closing.store(true, Ordering::SeqCst);
        state.control_notify.notify_one();
    }

    /// Sets what a start does from now on.
    pub fn set_start(&self, mode: StartMode) {
        lock(&self.state).start = mode;
    }

    /// Target and body of every PUT the server read.
    pub fn puts(&self) -> Vec<(String, String)> {
        lock(&self.state).puts.clone()
    }

    /// The body of the last POST the server read.
    pub fn body_of_last_post(&self) -> String {
        lock(&self.state).last_post_body.clone()
    }

    /// How many data websockets have been opened so far.
    pub fn data_opened(&self) -> usize {
        lock(&self.state).data_opened.load(Ordering::SeqCst)
    }

    /// Sets what the data websockets do; the default is [`DataMode::Echo`].
    pub fn set_data(&self, mode: DataMode) {
        lock(&self.state).data_mode = mode;
    }

    /// The bytes the `Record` data mode has appended so far.
    pub fn recorded(&self) -> Vec<u8> {
        lock(&self.state).recorded.clone()
    }
}

impl Drop for FakeIncus {
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

/// Locks the state; a poisoned lock means an earlier panic already
/// failed the test.
fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().expect("fake server state")
}

/// The server's TLS config: `server` is presented, and the client must
/// send `client`'s certificate byte for byte.
fn server_config(
    server: &rcgen::CertifiedKey<rcgen::KeyPair>,
    client: &rcgen::CertifiedKey<rcgen::KeyPair>,
) -> ServerConfig {
    // Deprecated upstream only as a nudge towards post-quantum key
    // exchange; ring is the provider this workspace uses.
    #[allow(deprecated)]
    let provider = Arc::new(ring::default_provider());
    let chain: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(server.cert.pem().as_bytes())
        .collect::<Result<Vec<_>, _>>()
        .expect("server certificate parses");
    let key = PrivateKeyDer::from_pem_slice(server.signing_key.serialize_pem().as_bytes())
        .expect("server key parses");
    let pinned = CertificateDer::pem_slice_iter(client.cert.pem().as_bytes())
        .next()
        .expect("client certificate parses")
        .expect("client certificate is valid");
    let verifier_provider = Arc::clone(&provider);
    ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("protocol versions")
        .with_client_cert_verifier(Arc::new(PinnedClientCert {
            pinned,
            provider: verifier_provider,
        }))
        .with_single_cert(chain, key)
        .expect("server config")
}

/// Accepts only the one client certificate; signatures are still
/// checked with the provider, as in `incus_client::tls`.
#[derive(Debug)]
struct PinnedClientCert {
    pinned: CertificateDer<'static>,
    provider: Arc<CryptoProvider>,
}

impl ClientCertVerifier for PinnedClientCert {
    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, Error> {
        if *end_entity == self.pinned {
            Ok(ClientCertVerified::assertion())
        } else {
            Err(Error::InvalidCertificate(rustls::CertificateError::ApplicationVerificationFailure))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls12_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls13_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }

    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }
}

/// Accepts connections until the runtime stops; each gets its own task.
async fn accept_loop(
    listener: tokio::net::TcpListener,
    acceptor: TlsAcceptor,
    state: Arc<Mutex<State>>,
) {
    loop {
        let Ok((stream, _)) = listener.accept().await else {
            return;
        };
        let acceptor = acceptor.clone();
        let state = Arc::clone(&state);
        tokio::spawn(async move {
            // A handshake that fails here is a client without the
            // certificate, or with a wrong one; it gets no answer.
            let Ok(tls) = acceptor.accept(stream).await else {
                return;
            };
            serve(tls, state).await;
        });
    }
}

/// Reads one request, records it and routes it: a set reply or
/// silence wins over every route; then the console POST and the
/// websocket GET keep their connection (story 1d); everything else is
/// answered once and closed.
async fn serve(mut tls: tokio_rustls::server::TlsStream<TcpStream>, state: Arc<Mutex<State>>) {
    let Some(Request { method, target, headers, body }) = read_request(&mut tls).await else {
        return;
    };
    lock(&state).requests.push((method.clone(), target.clone()));
    let silent = lock(&state).silent;
    let reply = lock(&state).reply.clone();
    if silent {
        // Never answer; keep the connection until the peer leaves.
        drain(&mut tls).await;
        return;
    }
    if let Some((status, body)) = reply {
        let _ = write_simple(&mut tls, status, &body).await;
        return;
    }
    if method == "POST" && is_console_post(&target) {
        serve_console_post(tls, &state, &target, &body).await;
        return;
    }
    if method == "GET" && is_websocket_get(&target) {
        serve_websocket(tls, &state, &target, &headers).await;
        return;
    }
    if method == "PUT" {
        let (status, answer) = answer_put(&state, &target, &body);
        let _ = write_simple(&mut tls, status, &answer).await;
        return;
    }
    if method == "GET" && target.starts_with("/1.0/operations/start-op/wait?") {
        let mode = lock(&state).start.clone();
        let (code, error) = match mode {
            StartMode::Vanish => return,
            StartMode::Forget => {
                let answer = r#"{"type":"error","error":"Operation not found","error_code":404}"#;
                let _ = write_simple(&mut tls, 404, answer).await;
                return;
            }
            StartMode::Pending => (103, String::new()),
            StartMode::Fail(reason) => (400, reason),
            StartMode::Succeed | StartMode::Refuse(..) => {
                let mut state = lock(&state);
                if let Some((name, project)) = state.starting.take() {
                    for vm in state.vms.iter_mut().filter(|vm| vm.name == name && vm.project == project) {
                        vm.status_code = 103;
                    }
                }
                (200, String::new())
            }
        };
        let done = serde_json::json!({
            "type": "sync",
            "status_code": 200,
            "metadata": { "id": "start-op", "status_code": code, "err": error },
        });
        let _ = write_simple(&mut tls, 200, &done.to_string()).await;
        return;
    }
    let (status, body) = {
        let state = lock(&state);
        if method == "GET" && is_instance_list(&target) {
            (200, instance_list(&state.vms))
        } else if let Some(found) = (method == "GET").then(|| one_instance(&state.vms, &target)).flatten() {
            (200, found)
        } else {
            (404, NOT_FOUND.to_owned())
        }
    };
    let _ = write_simple(&mut tls, status, &body).await;
}

/// `PUT /1.0/instances/<name>/state`: records it, then answers as the
/// start mode says.
fn answer_put(state: &Mutex<State>, target: &str, body: &[u8]) -> (u16, String) {
    let mut state = lock(state);
    state.puts.push((target.to_owned(), String::from_utf8_lossy(body).into_owned()));
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let name = path
        .strip_prefix("/1.0/instances/")
        .and_then(|rest| rest.strip_suffix("/state"));
    let project = query.strip_prefix("project=").unwrap_or("default").to_owned();
    let Some(name) = name.map(str::to_owned) else {
        return (404, NOT_FOUND.to_owned());
    };
    if let StartMode::Refuse(status, text) = &state.start {
        return (*status, error_answer(*status, text));
    }
    if !state.vms.iter().any(|vm| vm.name == name && vm.project == project) {
        return (404, error_answer(404, "Instance not found"));
    }
    state.starting = Some((name, project));
    let created = serde_json::json!({
        "type": "async",
        "status": "Operation created",
        "status_code": 100,
        "operation": "/1.0/operations/start-op",
        "metadata": { "id": "start-op", "status_code": 103 },
    });
    (202, created.to_string())
}

/// Writes one short answer with a body, then closes the connection.
async fn write_simple(
    tls: &mut tokio_rustls::server::TlsStream<TcpStream>,
    status: u16,
    body: &str,
) {
    let head = format!(
        "HTTP/1.1 {} {}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        status,
        reason(status),
        body.len()
    );
    let _ = tls.write_all(head.as_bytes()).await;
    let _ = tls.write_all(body.as_bytes()).await;
    let _ = tls.shutdown().await;
}

/// The JSON error body Incus uses, with the text a later task tests
/// against.
fn error_answer(status: u16, text: &str) -> String {
    serde_json::json!({
        "type": "error",
        "error": text,
        "error_code": status,
    })
    .to_string()
}

/// `POST /1.0/instances/<name>/console`: opens a console operation.
async fn serve_console_post(
    mut tls: tokio_rustls::server::TlsStream<TcpStream>,
    state: &Arc<Mutex<State>>,
    target: &str,
    body: &[u8],
) {
    let Some(name) = console_name(target) else {
        let _ = write_simple(&mut tls, 400, &error_answer(400, "Bad request")).await;
        return;
    };
    let project = console_project(target);
    let answer = {
        let mut state = lock(state);
        match state
            .vms
            .iter()
            .find(|vm| vm.name == name && vm.project == project)
        {
            None => (404, error_answer(404, "Instance not found")),
            Some(vm) => match vm.status_code {
                102 => (400, error_answer(400, "Instance is not running")),
                110 => (400, error_answer(400, "Instance is frozen")),
                _ => {
                    if state.console.is_some() {
                        (400, error_answer(400, "This console is already connected"))
                    } else {
                        state.console_seq += 1;
                        let seq = state.console_seq;
                        let console = Console {
                            id: format!("op-{seq}"),
                            data_secret: format!("data-secret-{seq}"),
                            control_secret: format!("control-secret-{seq}"),
                        };
                        state.closing.store(false, Ordering::SeqCst);
                        state.last_post_body = String::from_utf8_lossy(body).into_owned();
                        let created = serde_json::json!({
                            "type": "async",
                            "status": "Operation created",
                            "status_code": 100,
                            "operation": format!("/1.0/operations/{}", console.id),
                            "metadata": {
                                "id": console.id,
                                "class": "websocket",
                                "metadata": {
                                    "fds": {
                                        "0": console.data_secret,
                                        "control": console.control_secret,
                                    }
                                }
                            }
                        })
                        .to_string();
                        state.console = Some(console);
                        (202, created)
                    }
                }
            },
        }
    };
    let _ = write_simple(&mut tls, answer.0, &answer.1).await;
}

/// Reads and drops everything the peer sends, answering nothing.
async fn drain(tls: &mut tokio_rustls::server::TlsStream<TcpStream>) {
    let mut chunk = [0u8; 1024];
    loop {
        match tls.read(&mut chunk).await {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
    }
}

/// Reads the request head and its body into a [`Request`]. `None`
/// when the peer closes early or the head passes `MAX_HEAD`.
async fn read_request(tls: &mut tokio_rustls::server::TlsStream<TcpStream>) -> Option<Request> {
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 1024];
    let head_end = loop {
        if let Some(end) = buf.windows(4).position(|win| win == b"\r\n\r\n") {
            break end + 4;
        }
        if buf.len() >= MAX_HEAD {
            return None;
        }
        match tls.read(&mut chunk).await {
            Ok(0) | Err(_) => return None,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]);
    let mut lines = head.lines();
    let mut words = lines.next()?.split_whitespace();
    let method = words.next()?.to_owned();
    let target = words.next()?.to_owned();
    let mut headers: Vec<(String, String)> = Vec::new();
    let mut content_length = 0usize;
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            let name = name.to_owned();
            let value = value.trim().to_owned();
            if name.eq_ignore_ascii_case("content-length") {
                content_length = value.parse().unwrap_or(0);
            }
            headers.push((name, value));
        }
    }
    let mut body = buf[head_end..].to_vec();
    while body.len() < content_length {
        let want = (content_length - body.len()).min(chunk.len());
        match tls.read(&mut chunk[..want]).await {
            Ok(0) | Err(_) => break,
            Ok(n) => body.extend_from_slice(&chunk[..n]),
        }
    }
    Some(Request { method, target, headers, body })
}

/// Whether the target is the instance list: that exact path with both
/// query parts.
fn is_instance_list(target: &str) -> bool {
    let Some((path, query)) = target.split_once('?') else {
        return false;
    };
    path == "/1.0/instances"
        && query.split('&').any(|part| part == "recursion=1")
        && query.split('&').any(|part| part == "all-projects=true")
}

/// The JSON answer for the instance list, from the VMs set on the
/// server.
fn instance_list(vms: &[FakeVm]) -> String {
    let metadata: Vec<serde_json::Value> = vms
        .iter()
        .map(|vm| {
            serde_json::json!({
                "name": vm.name,
                "project": vm.project,
                "type": vm.kind,
                "status": status_text(vm.status_code),
                "status_code": vm.status_code,
            })
        })
        .collect();
    serde_json::json!({
        "type": "sync",
        "status": "Success",
        "status_code": 200,
        "metadata": metadata,
    })
    .to_string()
}

/// The answer of `GET /1.0/instances/<name>?project=<p>`; `None` for any
/// other target and for a VM the server does not have.
fn one_instance(vms: &[FakeVm], target: &str) -> Option<String> {
    let (path, query) = target.split_once('?')?;
    let name = path.strip_prefix("/1.0/instances/")?;
    let project = query.strip_prefix("project=")?;
    let vm = vms.iter().find(|vm| vm.name == name && vm.project == project)?;
    let answer = serde_json::json!({
        "type": "sync",
        "status": "Success",
        "status_code": 200,
        "metadata": { "name": vm.name, "status_code": vm.status_code },
    });
    Some(answer.to_string())
}

/// The status text Incus uses for a status code.
fn status_text(status_code: u16) -> &'static str {
    match status_code {
        102 => "Stopped",
        103 => "Running",
        110 => "Frozen",
        _ => "Unknown",
    }
}

/// A short reason phrase for a status code.
fn reason(status: u16) -> &'static str {
    match status {
        101 => "Switching Protocols",
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        500 => "Internal Server Error",
        _ => "Status",
    }
}

/// The path part of a target, without its query.
fn path_of(target: &str) -> &str {
    target.split_once('?').map_or(target, |parts| parts.0)
}

/// Whether the target is `POST /1.0/instances/<name>/console`.
fn is_console_post(target: &str) -> bool {
    let path = path_of(target);
    path.starts_with("/1.0/instances/") && path.ends_with("/console")
}

/// The percent-decoded instance name from a console POST target.
fn console_name(target: &str) -> Option<String> {
    let name = path_of(target)
        .strip_prefix("/1.0/instances/")?
        .strip_suffix("/console")?;
    // form_urlencoded is the percent decoder in the tree; Incus
    // percent-encodes "=" and "&" inside a path segment, so the name
    // arrives on the key side of the parse.
    let (decoded, _) = form_urlencoded::parse(name.as_bytes()).next()?;
    Some(decoded.into_owned())
}

/// The percent-decoded project from a console POST target; empty
/// when the query has none.
fn console_project(target: &str) -> String {
    query_value(target, "project").unwrap_or_default()
}

/// One query value by name, percent-decoded, or `None`.
fn query_value(target: &str, name: &str) -> Option<String> {
    let query = target.split_once('?').map_or("", |parts| parts.1);
    form_urlencoded::parse(query.as_bytes())
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.into_owned())
}

/// Whether the target is `GET /1.0/operations/<id>/websocket`.
fn is_websocket_get(target: &str) -> bool {
    let path = path_of(target);
    path.starts_with("/1.0/operations/") && path.ends_with("/websocket")
}

/// The operation id from a websocket GET target.
fn operation_id(target: &str) -> Option<String> {
    let id = path_of(target)
        .strip_prefix("/1.0/operations/")?
        .strip_suffix("/websocket")?;
    (!id.is_empty()).then(|| id.to_owned())
}

/// `GET /1.0/operations/<id>/websocket?secret=<s>`: the control and
/// data websockets of an open console (story 1d).
async fn serve_websocket(
    mut tls: tokio_rustls::server::TlsStream<TcpStream>,
    state: &Arc<Mutex<State>>,
    target: &str,
    headers: &[(String, String)],
) {
    let key = headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("sec-websocket-key"))
        .map(|(_, value)| value.clone());
    let Some(key) = key else {
        let _ = write_simple(&mut tls, 400, &error_answer(400, "Bad request")).await;
        return;
    };
    let secret = query_value(target, "secret").unwrap_or_default();
    let console = lock(state).console.clone();
    let Some(console) = console.filter(|console| console.id == operation_id(target).unwrap_or_default())
    else {
        let _ = write_simple(&mut tls, 403, &error_answer(403, "Forbidden")).await;
        return;
    };
    if secret == console.control_secret {
        upgrade_and_serve(tls, state, &key, console.id.clone(), false).await;
    } else if secret == console.data_secret {
        let refuse = lock(state).data_mode == DataMode::Refuse;
        if refuse {
            let _ = write_simple(&mut tls, 403, &error_answer(403, "Forbidden")).await;
            return;
        }
        lock(state).data_opened.fetch_add(1, Ordering::SeqCst);
        upgrade_and_serve(tls, state, &key, console.id, true).await;
    } else {
        let _ = write_simple(&mut tls, 403, &error_answer(403, "Forbidden")).await;
    }
}

/// Answers 101 by hand, then runs the control or the data websocket
/// on the raw stream.
async fn upgrade_and_serve(
    mut tls: tokio_rustls::server::TlsStream<TcpStream>,
    state: &Arc<Mutex<State>>,
    key: &str,
    console_id: String,
    data: bool,
) {
    let head = format!(
        "HTTP/1.1 101 Switching Protocols\r\nupgrade: websocket\r\nconnection: Upgrade\r\nsec-websocket-accept: {}\r\n\r\n",
        derive_accept_key(key.as_bytes())
    );
    if tls.write_all(head.as_bytes()).await.is_err() {
        return;
    }
    let mut ws = WebSocketStream::from_raw_socket(tls, Role::Server, None).await;
    if data {
        serve_data(ws, state).await;
    } else {
        serve_control(&mut ws, state, &console_id).await;
    }
}

/// The control websocket: kept open until the peer closes or
/// `close_control()` is called; then the console counts as closed.
async fn serve_control(
    ws: &mut WebSocketStream<tokio_rustls::server::TlsStream<TcpStream>>,
    state: &Arc<Mutex<State>>,
    console_id: &str,
) {
    let notify = Arc::clone(&lock(state).control_notify);
    loop {
        tokio::select! {
            msg = ws.next() => match msg {
                None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break,
                Some(Ok(_)) => {}
            },
            _ = notify.notified() => {
                // A stale permit from an earlier close must not end a
                // newer console; the closing flag tells them apart.
                if lock(state).closing.load(Ordering::SeqCst) {
                    break;
                }
            }
        }
    }
    // Only this console's end closes the console; a newer one stays.
    let mut state = lock(state);
    if state.console.as_ref().map(|console| console.id.as_str()) == Some(console_id) {
        state.console = None;
    }
}

/// The data websocket: it acts as the state's [`DataMode`] says.
async fn serve_data(
    mut ws: WebSocketStream<tokio_rustls::server::TlsStream<TcpStream>>,
    state: &Arc<Mutex<State>>,
) {
    let mode = lock(state).data_mode.clone();
    match mode {
        DataMode::Echo => echo_data(&mut ws).await,
        // Refuse is answered before the upgrade, so it never arrives.
        DataMode::Refuse => {}
        #[cfg(unix)]
        DataMode::Unix(path) => {
            if let Ok(stream) = tokio::net::UnixStream::connect(&path).await {
                socket_data(ws, stream).await;
            }
        }
        #[cfg(windows)]
        DataMode::Tcp(port) => {
            if let Ok(stream) = TcpStream::connect(("127.0.0.1", port)).await {
                socket_data(ws, stream).await;
            }
        }
        DataMode::Record { delay } => record_data(&mut ws, state, delay).await,
    }
}

/// Echo mode: every binary message is sent back.
async fn echo_data(ws: &mut WebSocketStream<tokio_rustls::server::TlsStream<TcpStream>>) {
    while let Some(msg) = ws.next().await {
        match msg {
            Ok(Message::Binary(bytes)) => {
                if ws.send(Message::Binary(bytes)).await.is_err() {
                    break;
                }
            }
            Ok(Message::Close(_)) | Err(_) => break,
            Ok(_) => {}
        }
    }
}

/// Copies bytes between the websocket and a local stream. The two
/// directions run as two tasks, so a slow peer in one never stalls the
/// other.
async fn socket_data<S: AsyncRead + AsyncWrite + Send + 'static>(
    ws: WebSocketStream<tokio_rustls::server::TlsStream<TcpStream>>,
    stream: S,
) {
    use tokio_tungstenite::tungstenite::Bytes;
    let (mut stream_read, mut stream_write) = tokio::io::split(stream);
    let (mut ws_sink, mut ws_stream) = ws.split();
    let (ended_tx, mut ended_rx) = tokio::sync::oneshot::channel::<()>();
    // Websocket to the local stream; when it ends, it tells the other
    // half so the local side ends too.
    let to_local = tokio::spawn(async move {
        while let Some(Ok(Message::Binary(bytes))) = ws_stream.next().await {
            if stream_write.write_all(&bytes).await.is_err() {
                break;
            }
        }
        let _ = stream_write.shutdown().await;
        let _ = ended_tx.send(());
    });
    // The local stream to the websocket.
    let mut buf = [0u8; 8 * 1024];
    loop {
        tokio::select! {
            read = stream_read.read(&mut buf) => match read {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let message = Message::Binary(Bytes::copy_from_slice(&buf[..n]));
                    if ws_sink.send(message).await.is_err() {
                        break;
                    }
                }
            },
            // The websocket ended; the local side ends with it. What it still
            // sends is read first: a TCP connection closed with unread bytes
            // is reset, and the other side loses what it has not read yet.
            _ = &mut ended_rx => {
                let rest = async { while let Ok(1..) = stream_read.read(&mut buf).await {} };
                let _ = tokio::time::timeout(Duration::from_secs(5), rest).await;
                break;
            }
        }
    }
    // This task ends the websocket; its half of the copy goes too.
    to_local.abort();
}

/// Record mode: each message is appended to the recorded bytes after
/// sleeping `delay`; the order is the arrival order.
async fn record_data(
    ws: &mut WebSocketStream<tokio_rustls::server::TlsStream<TcpStream>>,
    state: &Arc<Mutex<State>>,
    delay: Duration,
) {
    while let Some(msg) = ws.next().await {
        match msg {
            Ok(Message::Binary(bytes)) => {
                tokio::time::sleep(delay).await;
                lock(state).recorded.extend_from_slice(&bytes);
            }
            Ok(Message::Close(_)) | Err(_) => break,
            Ok(_) => {}
        }
    }
}