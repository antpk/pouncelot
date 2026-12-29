//! Row D1 of T11b: the channel list the client announces in its Connect
//! Initial. With a sound sink the `rdpsnd` and `rdpdr` static channels are
//! in it; without one neither is. Everything happens on 127.0.0.1 against
//! a fake server in the manner of `certificate.rs`: it speaks RDP up to
//! the first MCS message and writes down what the client sent. No test
//! depends on timing: the server reads exactly the length each message
//! announces.

use std::io::{Read, Write as _};
use std::net::TcpListener;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use core_pipeline::SoundSink;
use device_manager::Password;
use rdp_client::{fetch_certificate, RdpProvider, RdpTarget};
use tokio_rustls::rustls::crypto::ring;
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio_rustls::rustls::{ServerConfig, ServerConnection, Stream};

const TIMEOUT: Duration = Duration::from_secs(5);

/// "Use TLS only". The same answer as the CredSSP one in `certificate.rs`
/// with the protocol field changed from HYBRID to SSL. The client offers
/// TLS and CredSSP together, so this passes its check and skips NLA: the
/// Connect Initial follows the handshake straight away.
const USE_TLS: &[u8] = &[
    0x03, 0, 0, 0x13, 0x0e, 0xd0, 0, 0, 0x12, 0x34, 0, 0x02, 0, 0x08, 0, 0x01, 0, 0, 0,
];

/// Reads one whole TPKT message by the length it announces.
fn read_message<R: Read>(stream: &mut R) -> Vec<u8> {
    let mut message = vec![0; 4];
    stream.read_exact(&mut message).unwrap();
    let length = usize::from(u16::from_be_bytes([message[2], message[3]]));
    message.resize(length, 0);
    stream.read_exact(&mut message[4..]).unwrap();
    message
}

/// A new self-signed certificate every time, like another machine.
fn tls_config() -> Arc<ServerConfig> {
    let certified = rcgen::generate_simple_self_signed(["machine".to_string()]).unwrap();
    let certificate = CertificateDer::from(certified.cert.der().clone());
    let key = PrivateKeyDer::try_from(certified.signing_key.serialize_der()).unwrap();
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

/// The fake server: answers, shakes hands, then reads the client's first
/// MCS message whole, by the length it announces.
struct Server {
    port: u16,
    first: JoinHandle<Vec<u8>>,
}

impl Server {
    fn start(config: Arc<ServerConfig>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let first = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket.set_read_timeout(Some(TIMEOUT)).unwrap();
            let _request = read_message(&mut socket);
            socket.write_all(USE_TLS).unwrap();
            let mut tls = ServerConnection::new(config).unwrap();
            let mut stream = Stream::new(&mut tls, &mut socket);
            // The Connect Initial: the client sends it once the TLS
            // handshake is done and NLA is skipped.
            read_message(&mut stream)
        });
        Self { port, first }
    }

    /// The bytes of the first MCS message, once it has been read.
    fn first(self) -> Vec<u8> {
        self.first.join().unwrap()
    }
}

/// A server for `fetch_certificate` only: it answers, shakes hands and
/// waits for the client to hang up, which ends the read.
fn probe(config: Arc<ServerConfig>) -> (u16, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let done = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket.set_read_timeout(Some(TIMEOUT)).unwrap();
        let _request = read_message(&mut socket);
        socket.write_all(USE_TLS).unwrap();
        let mut tls = ServerConnection::new(config).unwrap();
        let mut stream = Stream::new(&mut tls, &mut socket);
        // The client stops after the handshake; this read ends when it
        // hangs up, or with the timeout.
        let mut buffer = [0; 4096];
        while let Ok(count) = stream.read(&mut buffer) {
            if count == 0 {
                break;
            }
        }
    });
    (port, done)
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

/// A sink that does nothing.
fn sink() -> SoundSink {
    Box::new(|_| {})
}

fn announces(bytes: &[u8], name: &[u8]) -> bool {
    bytes.windows(name.len()).any(|window| window == name)
}

/// The fingerprint of the fake machine, so that the login is reached.
fn trusted_fingerprint(config: Arc<ServerConfig>) -> (String, JoinHandle<()>) {
    let (port, done) = probe(Arc::clone(&config));
    let fingerprint = fetch_certificate("127.0.0.1", port, TIMEOUT).unwrap();
    (fingerprint, done)
}

/// Row D1: with a sink, the Connect Initial announces both the `rdpsnd`
/// and the `rdpdr` static channels.
#[test]
fn the_connect_initial_announces_rdpsnd_and_rdpdr_with_a_sink() {
    let config = tls_config();
    let (fingerprint, done) = trusted_fingerprint(Arc::clone(&config));
    done.join().unwrap();

    let server = Server::start(config);
    let provider = RdpProvider::connect_with_sound(
        target(server.port, Some(fingerprint)),
        Some(sink()),
    );
    let first = server.first();
    drop(provider);
    assert!(
        announces(&first, b"rdpsnd"),
        "the announced channels are missing rdpsnd"
    );
    assert!(
        announces(&first, b"rdpdr"),
        "the announced channels are missing rdpdr"
    );
}

/// Row D1 without a sink: the Connect Initial carries neither `rdpsnd`
/// nor `rdpdr`, as before the sound work.
#[test]
fn the_connect_initial_carries_neither_channel_without_a_sink() {
    let config = tls_config();
    let (fingerprint, done) = trusted_fingerprint(Arc::clone(&config));
    done.join().unwrap();

    let server = Server::start(config);
    let provider = RdpProvider::connect(target(server.port, Some(fingerprint)));
    let first = server.first();
    drop(provider);
    assert!(
        !announces(&first, b"rdpsnd"),
        "rdpsnd was announced without a sink"
    );
    assert!(
        !announces(&first, b"rdpdr"),
        "rdpdr was announced without a sink"
    );
}