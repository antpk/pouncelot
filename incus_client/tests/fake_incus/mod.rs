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
use std::sync::{Arc, Mutex, MutexGuard};

use rustls::client::danger::HandshakeSignatureValid;
use rustls::crypto::{ring, verify_tls12_signature, verify_tls13_signature, CryptoProvider};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::server::ServerConfig;
use rustls::{DigitallySignedStruct, DistinguishedName, Error, SignatureScheme};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::TlsAcceptor;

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

/// The fake server's changing behaviour, shared by all connections.
struct State {
    requests: Vec<(String, String)>,
    vms: Vec<FakeVm>,
    reply: Option<(u16, String)>,
    silent: bool,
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
        fs::write(dir.path().join("client.key"), client.key_pair.serialize_pem())
            .expect("write client.key");
        fs::create_dir(dir.path().join("servercerts")).expect("create servercerts");
        fs::write(dir.path().join("servercerts").join("fake.crt"), server.cert.pem())
            .expect("write servercerts/fake.crt");
        let state = Arc::new(Mutex::new(State {
            requests: Vec::new(),
            vms: Vec::new(),
            reply: None,
            silent: false,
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
fn server_config(server: &rcgen::CertifiedKey, client: &rcgen::CertifiedKey) -> ServerConfig {
    // Deprecated upstream only as a nudge towards post-quantum key
    // exchange; ring is the provider this workspace uses.
    #[allow(deprecated)]
    let provider = Arc::new(ring::default_provider());
    let chain: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(server.cert.pem().as_bytes())
        .collect::<Result<Vec<_>, _>>()
        .expect("server certificate parses");
    let key = PrivateKeyDer::from_pem_slice(server.key_pair.serialize_pem().as_bytes())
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

/// Reads one request, records it and answers once, then closes.
async fn serve(mut tls: tokio_rustls::server::TlsStream<TcpStream>, state: Arc<Mutex<State>>) {
    let Some((method, target)) = read_request(&mut tls).await else {
        return;
    };
    let answer = {
        let mut state = lock(&state);
        state.requests.push((method.clone(), target.clone()));
        if state.silent {
            None
        } else if let Some((status, body)) = &state.reply {
            Some((*status, body.clone()))
        } else if method == "GET" && is_instance_list(&target) {
            Some((200, instance_list(&state.vms)))
        } else {
            Some((404, NOT_FOUND.to_owned()))
        }
    };
    let Some((status, body)) = answer else {
        // Silent: never answer; keep the connection until the peer leaves.
        drain(&mut tls).await;
        return;
    };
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

/// Reads the request head and its body; returns the method and target.
/// `None` when the peer closes early or the head passes `MAX_HEAD`.
async fn read_request(tls: &mut tokio_rustls::server::TlsStream<TcpStream>) -> Option<(String, String)> {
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
    let mut content_length = 0usize;
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
                content_length = value.trim().parse().unwrap_or(0);
            }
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
    Some((method, target))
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

/// The status text Incus uses for a status code.
fn status_text(status_code: u16) -> &'static str {
    match status_code {
        102 => "Stopped",
        103 => "Running",
        _ => "Unknown",
    }
}

/// A short reason phrase for a status code.
fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        500 => "Internal Server Error",
        _ => "Status",
    }
}