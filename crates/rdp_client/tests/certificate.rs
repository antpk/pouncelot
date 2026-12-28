//! The certificate check against a local server that speaks RDP only up to
//! TLS and writes down everything it is sent.

use std::io::{Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use core_pipeline::VideoCaptureProvider as _;
use device_manager::Password;
use rdp_client::{fetch_certificate, RdpError, RdpProvider, RdpTarget};
use tokio_rustls::rustls::crypto::ring;
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio_rustls::rustls::server::{ClientHello, ResolvesServerCert};
use tokio_rustls::rustls::sign::CertifiedKey;
use tokio_rustls::rustls::{ServerConfig, ServerConnection, Stream};

const TIMEOUT: Duration = Duration::from_secs(5);

/// "Let us use CredSSP", as Windows answers.
const USE_CREDSSP: &[u8] = &[
    0x03, 0, 0, 0x13, 0x0e, 0xd0, 0, 0, 0x12, 0x34, 0, 0x02, 0, 0x08, 0, 0x02, 0, 0, 0,
];
/// "Only plain RDP security."
const NO_TLS: &[u8] = &[
    0x03, 0, 0, 0x13, 0x0e, 0xd0, 0, 0, 0x12, 0x34, 0, 0x03, 0, 0x08, 0, 0x02, 0, 0, 0,
];
/// The answer of a server too old to know the question.
const NO_NEGOTIATION: &[u8] = &[0x03, 0, 0, 0x0b, 0x06, 0xd0, 0, 0, 0x12, 0x34, 0];

/// What a client sent.
struct Seen {
    /// Readable by anyone on the network.
    clear: Vec<u8>,
    /// Inside TLS.
    encrypted: Vec<u8>,
}

struct Server {
    port: u16,
    seen: JoinHandle<Seen>,
}

impl Server {
    fn start(answer: &'static [u8]) -> Self {
        Self::start_with(answer, tls_config())
    }

    fn start_with(answer: &'static [u8], config: Arc<ServerConfig>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket.set_read_timeout(Some(TIMEOUT)).unwrap();
            let clear = read_message(&mut socket);
            socket.write_all(answer).unwrap();
            let mut encrypted = Vec::new();
            if answer == USE_CREDSSP {
                let mut tls = ServerConnection::new(config).unwrap();
                let mut stream = Stream::new(&mut tls, &mut socket);
                let mut buffer = [0; 4096];
                // Ends with the connection, or with the first message.
                if let Ok(count) = stream.read(&mut buffer) {
                    encrypted.extend_from_slice(&buffer[..count]);
                }
            }
            Seen { clear, encrypted }
        });
        Self { port, seen }
    }

    fn seen(self) -> Seen {
        self.seen.join().unwrap()
    }
}

fn read_message(socket: &mut TcpStream) -> Vec<u8> {
    let mut message = vec![0; 4];
    socket.read_exact(&mut message).unwrap();
    let length = usize::from(u16::from_be_bytes([message[2], message[3]]));
    message.resize(length, 0);
    socket.read_exact(&mut message[4..]).unwrap();
    message
}

/// A new self-signed certificate every time, like another machine.
fn tls_config() -> Arc<ServerConfig> {
    let (certificate, key) = certificate_and_key();
    #[allow(deprecated)]
    let provider = Arc::new(ring::default_provider());
    let config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![certificate], key)
        .unwrap();
    Arc::new(config)
}

fn certificate_and_key() -> (CertificateDer<'static>, PrivateKeyDer<'static>) {
    let certified = rcgen::generate_simple_self_signed(["machine".to_string()]).unwrap();
    let key = PrivateKeyDer::try_from(certified.signing_key.serialize_der()).unwrap();
    (certified.cert.der().clone(), key)
}

/// Someone who copied a machine's certificate, which is public, but does not
/// have its key.
#[derive(Debug)]
struct Impostor(Arc<CertifiedKey>);

impl ResolvesServerCert for Impostor {
    fn resolve(&self, _: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        Some(Arc::clone(&self.0))
    }
}

fn impostor_config(copied: CertificateDer<'static>) -> Arc<ServerConfig> {
    let (_, own_key) = certificate_and_key();
    let provider = Arc::new(ring::default_provider());
    let key = provider.key_provider.load_private_key(own_key).unwrap();
    let config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_cert_resolver(Arc::new(Impostor(Arc::new(CertifiedKey::new(vec![copied], key)))));
    Arc::new(config)
}

fn target(port: u16, certificate: Option<String>) -> RdpTarget {
    RdpTarget {
        host: "127.0.0.1".to_string(),
        port,
        user: "somebody".to_string(),
        domain: None,
        password: Password::new("not-a-real-one"),
        width: 1280,
        height: 720,
        max_fps: 60,
        certificate,
        input: None,
    }
}

/// Connect and wait for the end.
fn error_of(target: RdpTarget) -> RdpError {
    let mut provider = RdpProvider::connect(target);
    let errors = provider.error_handle();
    let deadline = Instant::now() + TIMEOUT;
    while !provider.is_end_of_stream() {
        assert!(Instant::now() < deadline, "the session did not end");
        provider.next_frame_rgba();
    }
    drop(provider);
    errors.last_error().expect("a reason")
}

fn is_fingerprint(text: &str) -> bool {
    text.strip_prefix("sha256:").is_some_and(|hex| {
        hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

#[test]
fn a_certificate_problem_ends_it_before_anything_is_sent() {
    // Rows: (name, saved certificate, the check the error must satisfy).
    let saved = format!("sha256:{}", "0".repeat(64));
    let rows: [(&str, Option<String>, fn(&RdpError, &str) -> bool); 2] = [
        ("no saved certificate is unknown", None, |error, _| {
            matches!(error, RdpError::UnknownCertificate { fingerprint } if is_fingerprint(fingerprint))
        }),
        ("a wrong saved certificate is reported changed", Some(saved.clone()), |error, saved| {
            matches!(error, RdpError::CertificateChanged { fingerprint } if is_fingerprint(fingerprint) && *fingerprint != saved)
        }),
    ];
    for (name, saved, check) in rows {
        let server = Server::start(USE_CREDSSP);
        let error = error_of(target(server.port, saved.clone()));
        assert!(check(&error, saved.as_deref().unwrap_or("")), "{name}: {error:?}");
        let seen = server.seen();
        assert!(seen.encrypted.is_empty(), "{name}");
        assert!(!String::from_utf8_lossy(&seen.clear).contains("somebody"), "{name}");
    }
}

#[test]
fn a_copied_certificate_without_its_key_is_no_proof() {
    let (certificate, _) = certificate_and_key();
    let server = Server::start_with(USE_CREDSSP, impostor_config(certificate));
    let error = fetch_certificate("127.0.0.1", server.port, TIMEOUT).unwrap_err();
    assert!(!matches!(error, RdpError::UnknownCertificate { .. }), "{error:?}");
    assert!(server.seen().encrypted.is_empty());
}

/// Row D: only the trusted machine gets a login. One that then hangs up
/// without a word may have refused the password, so that is no lost
/// connection, which would be tried again.
#[test]
fn a_trusted_machine_gets_the_login_and_may_break_it_off() {
    let config = tls_config();
    let server = Server::start_with(USE_CREDSSP, Arc::clone(&config));
    let fingerprint = fetch_certificate("127.0.0.1", server.port, TIMEOUT).unwrap();
    server.seen();
    let server = Server::start_with(USE_CREDSSP, config);
    let error = error_of(target(server.port, Some(fingerprint)));
    assert!(matches!(error, RdpError::LoginBrokeOff(_)), "{error:?}");
    assert!(!server.seen().encrypted.is_empty());
}

#[test]
fn fetching_the_certificate_sends_nothing_either() {
    let server = Server::start(USE_CREDSSP);
    let fingerprint = fetch_certificate("127.0.0.1", server.port, TIMEOUT).unwrap();
    assert!(is_fingerprint(&fingerprint), "sha256: and 64 hex digits");
    assert!(server.seen().encrypted.is_empty());
}

#[test]
fn plain_rdp_security_is_refused() {
    for answer in [NO_TLS, NO_NEGOTIATION] {
        let server = Server::start(answer);
        let error = error_of(target(server.port, None));
        assert!(matches!(error, RdpError::Unsupported(_)), "{error:?}");
        server.seen();
    }
}

#[test]
fn a_refused_port_cannot_be_reached() {
    // Bound and closed again, so nothing listens there.
    let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let error = error_of(target(port, None));
    assert!(matches!(error, RdpError::CannotReachHost { .. }), "{error:?}");
    let error = fetch_certificate("127.0.0.1", port, TIMEOUT).unwrap_err();
    assert!(matches!(error, RdpError::CannotReachHost { .. }), "{error:?}");
}

#[test]
fn a_silent_server_holds_nobody_up() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let error = fetch_certificate("127.0.0.1", port, Duration::from_millis(200)).unwrap_err();
    assert!(matches!(error, RdpError::CannotReachHost { .. }), "{error:?}");

    let provider = RdpProvider::connect(target(port, None));
    let errors = provider.error_handle();
    std::thread::sleep(Duration::from_millis(100));
    let started = Instant::now();
    drop(provider);
    assert!(started.elapsed() < Duration::from_millis(300));
    assert_eq!(errors.last_error(), None, "being dropped is no error");
}
