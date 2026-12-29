//! The sound wiring seen from a whole session, not one PDU at a time.
//!
//! The unit tests in `driver.rs` call `process_server_pdu` and
//! `reactivation_step_read` directly. These tests build a real `Session`
//! with `Session::new` and drive `Session::stream` and `Session::reactivate`
//! over an actual TLS connection on the loopback address, so the channel
//! lookup in `Session::new`, the sound-channel branch in the stream loop and
//! the reply path all run exactly as they do against a real server. If
//! someone rewires those call sites back to `self.stage.process` or
//! `single_sequence_step_read`, or drops the `channels` lookup, these
//! tests fail even though the unit tests stay green.

use std::any::TypeId;
use std::sync::Arc;
use std::time::Duration;

use crossbeam::channel::bounded;
use ironrdp_connector::connection_activation::ConnectionActivationFactory;
use ironrdp_connector::{ConnectionResult, DesktopSize};
use ironrdp_pdu::gcc::RdpVersion;
use ironrdp_pdu::decode;
use ironrdp_pdu::mcs::McsMessage;
use ironrdp_pdu::nego::SecurityProtocol;
use ironrdp_pdu::x224::X224;
use ironrdp_pdu::rdp::capability_sets::InputFlags;
use ironrdp_pdu::rdp::vc::ChannelControlFlags;
use ironrdp_svc::StaticChannelSet;
use ironrdp_tokio::{split_tokio_framed, FramedWrite as _, TokioFramed};
use tokio::io::AsyncWriteExt as _;
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::client::TlsStream as ClientTlsStream;
use tokio_rustls::rustls::client::danger::{
    HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier,
};
use tokio_rustls::rustls::crypto::{self, WebPkiSupportedAlgorithms};
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use tokio_rustls::rustls::{
    ClientConfig, DigitallySignedStruct, ServerConfig, SignatureScheme,
};
use tokio_rustls::server::TlsStream as ServerTlsStream;
use tokio_rustls::{TlsAcceptor, TlsConnector};

use crate::devices::DeviceChannel;
use crate::error::RdpError;
use crate::sound::SoundChannel;

use super::tests::{chunk, format_message, server_frame, sink};
use super::{anonymous_connector, runtime, Frames, Session};

/// A generous outer bound. The tests order everything by reading bytes, so
/// this only fires if a test would otherwise hang; it is never the thing a
/// passing test waits on.
const OUTER_TIMEOUT: Duration = Duration::from_secs(60);

/// The sound channel id the fake server uses, as in the unit tests.
const SOUND_CHANNEL: u16 = 1004;

/// A client certificate verifier that lets the test certificate through. The
/// signature is still checked, as in `certificate.rs`; only the trust-anchor
/// part is skipped, because the test certificate is self-signed and not in a
/// root store.
#[derive(Debug)]
struct TestVerifier {
    algorithms: WebPkiSupportedAlgorithms,
}

impl ServerCertVerifier for TestVerifier {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, tokio_rustls::rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, tokio_rustls::rustls::Error> {
        crypto::verify_tls12_signature(message, cert, dss, &self.algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, tokio_rustls::rustls::Error> {
        crypto::verify_tls13_signature(message, cert, dss, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

/// The server configuration: a self-signed certificate the test client
/// accepts.
fn server_config() -> ServerConfig {
    let certified = rcgen::generate_simple_self_signed(["localhost".to_string()])
        .expect("the test certificate");
    let certificate = CertificateDer::from(certified.cert.der().clone());
    let key =
        PrivateKeyDer::try_from(certified.signing_key.serialize_der()).expect("the test key");
    // Deprecated only as a nudge towards post-quantum key exchange; ring is
    // the provider this workspace uses, as in certificate.rs.
    #[allow(deprecated)]
    let provider = Arc::new(crypto::ring::default_provider());
    ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("the protocol versions")
        .with_no_client_auth()
        .with_single_cert(vec![certificate], key)
        .expect("the server configuration")
}

/// The client configuration: it lets the test certificate through.
fn client_config() -> ClientConfig {
    #[allow(deprecated)]
    let provider = Arc::new(crypto::ring::default_provider());
    let algorithms = provider.signature_verification_algorithms;
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("the protocol versions")
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(TestVerifier { algorithms }))
        .with_no_client_auth();
    config.resumption = tokio_rustls::rustls::client::Resumption::disabled();
    config
}

/// The device channel id the fake server uses, as in the unit tests.
const DEVICE_CHANNEL: u16 = 1006;

/// A `ConnectionResult` by hand, with the sound channel at 1004 and the
/// device channel at 1006 — the only way these tests reach `Session::new`
/// without a real login.
fn connection_result() -> ConnectionResult {
    let connector = anonymous_connector(64, 64);
    let mut static_channels = StaticChannelSet::new();
    static_channels.insert(SoundChannel::new(sink()));
    static_channels.attach_channel_id(TypeId::of::<SoundChannel>(), SOUND_CHANNEL);
    assert_eq!(
        static_channels.get_channel_id_by_type::<SoundChannel>(),
        Some(SOUND_CHANNEL),
        "the session looks the sound channel up by type"
    );
    static_channels.insert(DeviceChannel::new("pouncelot".to_string()));
    static_channels.attach_channel_id(TypeId::of::<DeviceChannel>(), DEVICE_CHANNEL);
    assert_eq!(
        static_channels.get_channel_id_by_type::<DeviceChannel>(),
        Some(DEVICE_CHANNEL),
        "the session looks the device channel up by type"
    );
    ConnectionResult {
        selected_protocol: SecurityProtocol::HYBRID,
        kerberos_authenticated: false,
        io_channel_id: 1002,
        user_channel_id: 1003,
        message_channel_id: None,
        share_id: 0,
        static_channels,
        desktop_size: DesktopSize {
            width: 64,
            height: 64,
        },
        input_flags: InputFlags::FASTPATH_INPUT,
        enable_server_pointer: false,
        pointer_software_rendering: false,
        refresh_rect_support: false,
        suppress_output_support: false,
        window_support_level: None,
        rail_support_level: None,
        drawing_orders_color_depth: None,
        monitor_layout: None,
        network_characteristics: None,
        activation_factory: ConnectionActivationFactory::new(connector.config, 1002, 1003),
        compression_type: None,
        server_rdp_version: RdpVersion(0),
    }
}

/// The channel id of a framed data message that lands on the sound channel.
/// The client's sound reply is an MCS `SendDataRequest` — the client-to-server
/// direction — so the fake server has to match that, not the `SendDataIndication`
/// it sends itself; otherwise the reply is invisible and the server waits forever.
fn sound_reply_channel(pdu: &[u8]) -> Option<u16> {
    let msg = decode::<X224<McsMessage<'_>>>(pdu).ok()?;
    match msg.0 {
        McsMessage::SendDataRequest(request) if request.channel_id == SOUND_CHANNEL => {
            Some(request.channel_id)
        }
        McsMessage::SendDataIndication(indication) if indication.channel_id == SOUND_CHANNEL => {
            Some(indication.channel_id)
        }
        _ => None,
    }
}

/// Read framed PDUs until one lands on the sound channel, or the connection
/// ends. Returns whether the sound reply arrived. Ordering is by bytes, not
/// by time: the server waits for the client's reply however long it takes.
async fn read_until_sound_reply(reader: &mut TokioFramed<ServerTlsStream<TcpStream>>) -> bool {
    loop {
        match reader.read_pdu().await {
            Ok((_action, pdu)) => {
                if sound_reply_channel(&pdu).is_some() {
                    return true;
                }
            }
            // The client ended the connection, or a frame could not be
            // delimited: either way no reply is coming.
            Err(_) => return false,
        }
    }
}

/// Test A: `Session::stream` answers a good sound format message and ends
/// because the server closed the connection — not with a protocol error from
/// the broken chunk sent before it.
#[test]
fn stream_answers_sound_and_ends_on_the_closed_connection() {
    // L1: the login lines come once per connection and carry no name.
    crate::log_capture_tests::install();
    crate::log_capture_tests::take_lines();
    let rt = runtime().expect("the runtime starts");
    rt.block_on(async {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind loopback");
        let address = listener.local_addr().expect("local address");
        let acceptor = TlsAcceptor::from(Arc::new(server_config()));
        let connector = TlsConnector::from(Arc::new(client_config()));

        let broken = server_frame(
            SOUND_CHANNEL,
            &chunk(ChannelControlFlags::FLAG_LAST, 3, &[1, 2, 3]),
        );
        let broken_device = server_frame(
            DEVICE_CHANNEL,
            &chunk(ChannelControlFlags::FLAG_LAST, 3, &[1, 2, 3]),
        );
        let good = server_frame(SOUND_CHANNEL, &format_message());

        // The fake server: one broken sound chunk, one broken device
        // chunk, then a good format message, then it waits for the
        // client's reply and closes.
        let server = async {
            let (stream, _) = listener.accept().await.expect("accept");
            let tls = acceptor.accept(stream).await.expect("the handshake");
            let mut framed = TokioFramed::new(tls);
            framed.write_all(&broken).await.expect("the broken chunk writes");
            framed
                .write_all(&broken_device)
                .await
                .expect("the broken device chunk writes");
            framed.write_all(&good).await.expect("the format message writes");
            let replied = read_until_sound_reply(&mut framed).await;
            let mut inner = framed.into_inner_no_leftover();
            let _ = inner.shutdown().await;
            replied
        };

        // The client: a real Session over the TLS pair.
        let client = async {
            let stream = TcpStream::connect(address).await.expect("connect");
            let tls = connector
                .connect(ServerName::try_from("localhost").expect("the server name"), stream)
                .await
                .expect("the client handshake");
            let client: ClientTlsStream<TcpStream> = tls;
            let (reader, writer) = split_tokio_framed(TokioFramed::new(client));
            let mut session =
                Session::new(reader, writer, connection_result(), 30).expect("the session");
            let (_stop_tx, mut stop_rx) = tokio::sync::watch::channel(false);
            let (tx, rx) = bounded(1);
            let frames = Frames { tx, rx };
            session.stream(&frames, &mut stop_rx).await
        };

        // `join!` multiplexes both futures on this task and evaluates to the
        // pair, so it goes inline in the block the timeout drives.
        let (replied, ended) = tokio::time::timeout(
            OUTER_TIMEOUT,
            async { tokio::join!(server, client) },
        )
        .await
        .expect("the test did not hang");

        assert!(
            replied,
            "the server received the client's reply on the sound channel"
        );
        assert!(
            matches!(ended, Err(RdpError::ConnectionLost(_))),
            "the stream ended because the connection closed, not with a decode error: {ended:?}"
        );
    });

    // L1: `Session::new` ran once on this thread; its two channel lines
    // came once each, no channel went without an id, and the client name
    // the hand-built result carries is in no line.
    let lines = crate::log_capture_tests::take_lines();
    let count = |needle: &str| lines.iter().filter(|line| line.contains(needle)).count();
    assert_eq!(
        count("RDP sound: the server opened the sound channel"),
        1,
        "the sound channel line exactly once: {lines:?}"
    );
    assert_eq!(
        count("RDP device channel: the server opened the device channel"),
        1,
        "the device channel line exactly once: {lines:?}"
    );
    assert_eq!(count("no id"), 0, "no warning about a missing id: {lines:?}");
    assert!(
        lines.iter().all(|line| !line.contains("pouncelot")),
        "no line carries the client name: {lines:?}"
    );
}

/// Test B: `Session::reactivate` answers a sound format message while the
/// activation is still waiting, and ends with a connection error when the
/// server closes — not with a decode error from feeding the sound frame to
/// the activation sequence.
#[test]
fn reactivate_answers_sound_and_ends_on_the_closed_connection() {
    let rt = runtime().expect("the runtime starts");
    rt.block_on(async {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind loopback");
        let address = listener.local_addr().expect("local address");
        let acceptor = TlsAcceptor::from(Arc::new(server_config()));
        let connector = TlsConnector::from(Arc::new(client_config()));

        let good = server_frame(SOUND_CHANNEL, &format_message());

        // The fake server: a sound format message, waits for the reply, then
        // closes while the client is still reactivating.
        let server = async {
            let (stream, _) = listener.accept().await.expect("accept");
            let tls = acceptor.accept(stream).await.expect("the handshake");
            let mut framed = TokioFramed::new(tls);
            framed.write_all(&good).await.expect("the format message writes");
            let replied = read_until_sound_reply(&mut framed).await;
            let mut inner = framed.into_inner_no_leftover();
            let _ = inner.shutdown().await;
            replied
        };

        // The client: a real Session; reactivate is called once, directly.
        let client = async {
            let stream = TcpStream::connect(address).await.expect("connect");
            let tls = connector
                .connect(ServerName::try_from("localhost").expect("the server name"), stream)
                .await
                .expect("the client handshake");
            let client: ClientTlsStream<TcpStream> = tls;
            let (reader, writer) = split_tokio_framed(TokioFramed::new(client));
            let mut session =
                Session::new(reader, writer, connection_result(), 30).expect("the session");
            session.reactivate().await
        };

        let (replied, ended) = tokio::time::timeout(
            OUTER_TIMEOUT,
            async { tokio::join!(server, client) },
        )
        .await
        .expect("the test did not hang");

        assert!(
            replied,
            "the server received the sound reply while reactivate was waiting"
        );
        assert!(
            matches!(ended, Err(RdpError::ConnectionLost(_))),
            "reactivate ended because the connection closed, not with a decode error: {ended:?}"
        );
    });
}