//! From an address to an encrypted connection with a known certificate.
//!
//! RDP starts in the clear: one message to agree on the security protocol,
//! then TLS. Nothing that names the user is sent on this way, and the caller
//! compares the fingerprint before it goes on.

use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use ironrdp_connector::ClientConnector;
use ironrdp_tokio::{TokioFramed, Upgraded};
use sha2::{Digest as _, Sha256};
use tokio::net::TcpStream;
use tokio_rustls::client::TlsStream;
use tokio_rustls::rustls::client::danger::{
    HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier,
};
use tokio_rustls::rustls::client::Resumption;
use tokio_rustls::rustls::crypto::{self, CryptoProvider, WebPkiSupportedAlgorithms};
use tokio_rustls::rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use tokio_rustls::rustls::{
    self, CertificateError, ClientConfig, DigitallySignedStruct, SignatureScheme,
};
use tokio_rustls::TlsConnector;
use x509_cert::der::Decode as _;

use crate::driver;
use crate::error::{describe, from_connector, from_io, Phase, RdpError};

/// How long the TCP connection may take.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// An encrypted connection on which nothing has been sent yet.
pub(crate) struct Secured {
    pub(crate) stream: TlsStream<TcpStream>,
    pub(crate) fingerprint: String,
    /// CredSSP binds the login to this key.
    pub(crate) public_key: Vec<u8>,
    /// The library's proof that TLS is up, for the login.
    pub(crate) upgraded: Upgraded,
}

/// `sha256:` and the SHA-256 of the certificate in lower-case hex.
fn fingerprint(certificate: &[u8]) -> String {
    let mut text = String::from("sha256:");
    for byte in Sha256::digest(certificate) {
        text.push_str(&format!("{byte:02x}"));
    }
    text
}

/// Compare what the server showed with what the user accepted.
pub(crate) fn check(shown: &str, trusted: Option<&str>) -> Result<(), RdpError> {
    let fingerprint = shown.to_string();
    match trusted {
        None => Err(RdpError::UnknownCertificate { fingerprint }),
        Some(trusted) if trusted.trim().eq_ignore_ascii_case(shown) => Ok(()),
        Some(_) => Err(RdpError::CertificateChanged { fingerprint }),
    }
}

/// Read the certificate `host` shows, for the user to accept.
///
/// Goes only as far as TLS: no user name and no password is sent. Blocks for
/// up to `timeout`, so call it from a thread of its own, never from async
/// code.
pub fn fetch_certificate(host: &str, port: u16, timeout: Duration) -> Result<String, RdpError> {
    let runtime = driver::runtime()?;
    let result = runtime.block_on(async {
        let connector = driver::anonymous_connector(1024, 768);
        tokio::time::timeout(timeout, secure(host, port, connector))
            .await
            .unwrap_or_else(|_| Err(no_answer(host, port, timeout)))
            .map(|(secured, _)| secured.fingerprint)
    });
    // A name lookup may still be running; do not wait for it.
    runtime.shutdown_background();
    result
}

/// The deadline passed before the server had finished.
pub(crate) fn no_answer(host: &str, port: u16, timeout: Duration) -> RdpError {
    RdpError::CannotReachHost {
        host: host.to_string(),
        port,
        reason: format!("no answer within {} s", timeout.as_secs_f32()),
    }
}

/// Connect, agree on TLS or CredSSP, and encrypt the connection. `connector`
/// must not know the user yet: its first message is readable by anyone.
pub(crate) async fn secure(
    host: &str,
    port: u16,
    mut connector: ClientConnector,
) -> Result<(Secured, ClientConnector), RdpError> {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let stream = connect(host, port).await?;
    connector.client_addr = stream.local_addr().map_err(|e| from_io(&e))?;

    let mut framed = TokioFramed::new(stream);
    let should_upgrade = ironrdp_tokio::connect_begin(&mut framed, &mut connector)
        .await
        .map_err(|e| from_connector(&e, Phase::Negotiation))?;
    let (stream, leftover) = framed.into_inner();
    if !leftover.is_empty() {
        // Would be dropped unread, or worse, taken for encrypted data.
        return Err(RdpError::Protocol("unexpected data before TLS".to_string()));
    }

    let (stream, certificate) = upgrade(host, stream).await?;
    let upgraded = ironrdp_tokio::mark_as_upgraded(should_upgrade, &mut connector);
    let public_key = x509_cert::Certificate::from_der(&certificate)
        .ok()
        .and_then(|certificate| {
            let info = certificate.tbs_certificate().subject_public_key_info();
            info.subject_public_key.as_bytes().map(<[u8]>::to_vec)
        })
        .ok_or_else(|| RdpError::Protocol("unreadable server certificate".to_string()))?;
    let secured = Secured {
        stream,
        fingerprint: fingerprint(&certificate),
        public_key,
        upgraded,
    };
    Ok((secured, connector))
}

async fn connect(host: &str, port: u16) -> Result<TcpStream, RdpError> {
    let unreachable = |reason: String| RdpError::CannotReachHost {
        host: host.to_string(),
        port,
        reason,
    };
    let connecting = async {
        let addresses: Vec<_> = tokio::net::lookup_host((host, port))
            .await
            .map_err(|e| unreachable(e.to_string()))?
            .collect();
        // One that never answers must leave time for the others: many names
        // have an IPv6 and an IPv4 address.
        let share = CONNECT_TIMEOUT / u32::try_from(addresses.len().max(1)).unwrap_or(u32::MAX);
        let mut failed = unreachable("the name has no address".to_string());
        for address in addresses {
            match tokio::time::timeout(share, TcpStream::connect(address)).await {
                Ok(Ok(stream)) => return Ok(stream),
                Ok(Err(e)) => failed = unreachable(e.to_string()),
                Err(_) => failed = no_answer(host, port, share),
            }
        }
        Err(failed)
    };
    let stream = tokio::time::timeout(CONNECT_TIMEOUT, connecting)
        .await
        .map_err(|_| no_answer(host, port, CONNECT_TIMEOUT))??;
    let options = || {
        stream.set_nodelay(true)?;
        // A still screen sends nothing, so without these a machine that
        // vanished would look like one where nothing happens.
        let socket = socket2::SockRef::from(&stream);
        socket.set_tcp_keepalive(
            &socket2::TcpKeepalive::new()
                .with_time(Duration::from_secs(5))
                .with_interval(Duration::from_secs(2))
                .with_retries(4),
        )?;
        // The same for data the machine never confirms.
        #[cfg(target_os = "linux")]
        socket.set_tcp_user_timeout(Some(Duration::from_secs(13)))?;
        Ok(())
    };
    options().map_err(|e: std::io::Error| RdpError::Protocol(format!("socket options: {e}")))?;
    Ok(stream)
}

async fn upgrade(
    host: &str,
    stream: TcpStream,
) -> Result<(TlsStream<TcpStream>, Vec<u8>), RdpError> {
    // Deprecated only as a nudge towards post-quantum key exchange; ring is
    // the provider this workspace uses.
    #[allow(deprecated)]
    let provider = Arc::new(crypto::ring::default_provider());
    let verifier = Arc::new(RecordingVerifier::new(&provider));
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| RdpError::Protocol(describe(&e)))?
        .dangerous()
        .with_custom_certificate_verifier(Arc::clone(&verifier) as Arc<dyn ServerCertVerifier>)
        .with_no_client_auth();
    // CredSSP needs the certificate of every single connection.
    config.resumption = Resumption::disabled();
    // The name only goes into the greeting; the fingerprint decides. One
    // that TLS cannot carry is left out by naming an address instead.
    let name = ServerName::try_from(host.to_string())
        .unwrap_or(ServerName::IpAddress(Ipv4Addr::UNSPECIFIED.into()));

    let stream = TlsConnector::from(Arc::new(config))
        .connect(name, stream)
        .await
        .map_err(|e| match e.get_ref().and_then(|e| e.downcast_ref::<rustls::Error>()) {
            Some(tls) => RdpError::Unsupported(format!("no secure connection: {tls}")),
            None => from_io(&e),
        })?;
    let certificate = verifier
        .take()
        .ok_or_else(|| RdpError::Protocol("the server showed no certificate".to_string()))?;
    Ok((stream, certificate))
}

/// Lets every certificate through and keeps it, because the fingerprint is
/// compared right after the handshake. The signature is still checked: it is
/// the proof that the server owns the certificate it shows.
#[derive(Debug)]
struct RecordingVerifier {
    algorithms: WebPkiSupportedAlgorithms,
    certificate: Mutex<Option<Vec<u8>>>,
}

impl RecordingVerifier {
    fn new(provider: &CryptoProvider) -> Self {
        Self {
            algorithms: provider.signature_verification_algorithms,
            certificate: Mutex::new(None),
        }
    }

    fn take(&self) -> Option<Vec<u8>> {
        self.certificate
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }
}

impl ServerCertVerifier for RecordingVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let mut slot = self
            .certificate
            .lock()
            .map_err(|_| rustls::Error::InvalidCertificate(CertificateError::BadEncoding))?;
        *slot = Some(end_entity.to_vec());
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        crypto::verify_tls12_signature(message, cert, dss, &self.algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        crypto::verify_tls13_signature(message, cert, dss, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fingerprint_is_the_sha256_in_lower_case_hex() {
        assert_eq!(
            fingerprint(b"abc"),
            "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn only_the_accepted_certificate_passes() {
        let shown = "sha256:ab12";
        let fingerprint = shown.to_string();
        assert_eq!(check(shown, Some("sha256:AB12 ")), Ok(()));
        assert_eq!(
            check(shown, Some("sha256:ab13")),
            Err(RdpError::CertificateChanged { fingerprint: fingerprint.clone() })
        );
        assert_eq!(
            check(shown, Some("")),
            Err(RdpError::CertificateChanged { fingerprint: fingerprint.clone() })
        );
        assert_eq!(check(shown, None), Err(RdpError::UnknownCertificate { fingerprint }));
    }
}
