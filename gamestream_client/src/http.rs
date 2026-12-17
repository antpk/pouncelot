//! Blocking GameStream HTTP client.
//!
//! Plain requests go to the host's base port. HTTPS requests present the
//! client certificate and accept exactly one server certificate: the one
//! pinned for the request. Hostname, chain and expiry are not consulted, but
//! the handshake signature is still verified, so the server must also hold
//! the pinned certificate's private key. There is no accept-any mode.
//!
//! Every request builds its own client and TLS configuration: a pooled
//! connection or resumed session would skip the certificate check.

use std::io::Read;
use std::net::Ipv6Addr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use rand::RngCore;
use reqwest::{redirect, Url};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::Resumption;
use rustls::crypto::{CryptoProvider, WebPkiSupportedAlgorithms};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::{CertificateError, ClientConfig, DigitallySignedStruct, SignatureScheme};

use crate::error::Error;
use crate::identity::{hex_encode, ClientIdentity};

/// Connect-phase limit, which also applies to requests with no total timeout.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Upper bound on a response body; real responses are a few kilobytes.
const MAX_BODY_BYTES: u64 = 4 * 1024 * 1024;

/// Accepts a server certificate only if it is byte-equal to the pinned one.
#[derive(Debug)]
struct PinnedVerifier {
    /// `None` rejects every certificate (used by the plain-HTTP client).
    pinned: Option<CertificateDer<'static>>,
    mismatch: AtomicBool,
    algorithms: WebPkiSupportedAlgorithms,
}

impl ServerCertVerifier for PinnedVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        match &self.pinned {
            Some(pin) if pin.as_ref() == end_entity.as_ref() => Ok(ServerCertVerified::assertion()),
            _ => {
                self.mismatch.store(true, Ordering::SeqCst);
                Err(rustls::Error::InvalidCertificate(
                    CertificateError::ApplicationVerificationFailure,
                ))
            }
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

/// Blocking HTTP/HTTPS client bound to one [`ClientIdentity`].
///
/// All methods block; never call them from the winit event-loop thread.
#[derive(Debug)]
pub struct HttpClient {
    unique_id: String,
    cert: CertificateDer<'static>,
    key: PrivateKeyDer<'static>,
    provider: Arc<CryptoProvider>,
}

impl HttpClient {
    /// Build a client that identifies itself with `identity`.
    pub fn new(identity: &ClientIdentity) -> Result<Self, Error> {
        let cert = CertificateDer::from_pem_slice(identity.client_cert_pem())
            .map_err(|e| Error::Tls(format!("client certificate: {e}")))?;
        let key = PrivateKeyDer::from_pem_slice(identity.client_key_pem())
            .map_err(|e| Error::Tls(format!("client key: {e}")))?;
        Ok(Self {
            unique_id: identity.unique_id().to_owned(),
            cert,
            key,
            provider: Arc::new(ring_provider()),
        })
    }

    /// `GET http://host:port{path_and_query}` and return the body.
    ///
    /// `uniqueid` and a fresh `uuid` are appended to the query. `timeout`
    /// bounds the whole request; `None` waits indefinitely for a response
    /// (pairing blocks until the user types the PIN).
    pub fn get_http(
        &self,
        host: &str,
        port: u16,
        path_and_query: &str,
        timeout: Option<Duration>,
    ) -> Result<String, Error> {
        let url = self.url("http", host, port, path_and_query)?;
        let verifier = self.verifier(None);
        let tls = self
            .tls_builder(verifier)?
            .with_no_client_auth();
        send(url, tls, false, timeout)
    }

    /// `GET https://host:port{path_and_query}` over mTLS and return the body.
    ///
    /// The server must present exactly the certificate in `pinned_pem`;
    /// any other certificate fails with [`Error::PinMismatch`]. Query and
    /// timeout handling are as for [`Self::get_http`].
    pub fn get_https(
        &self,
        host: &str,
        port: u16,
        pinned_pem: &[u8],
        path_and_query: &str,
        timeout: Option<Duration>,
    ) -> Result<String, Error> {
        let url = self.url("https", host, port, path_and_query)?;
        let verifier = self.verifier(Some(parse_pin(pinned_pem)?));
        let mut tls = self
            .tls_builder(verifier.clone())?
            .with_client_auth_cert(vec![self.cert.clone()], self.key.clone_key())
            .map_err(|e| Error::Tls(e.to_string()))?;
        tls.resumption = Resumption::disabled();

        send(url, tls, true, timeout).map_err(|e| {
            if verifier.mismatch.load(Ordering::SeqCst) {
                Error::PinMismatch {
                    host: host.to_owned(),
                }
            } else {
                e
            }
        })
    }

    fn verifier(&self, pinned: Option<CertificateDer<'static>>) -> Arc<PinnedVerifier> {
        Arc::new(PinnedVerifier {
            pinned,
            mismatch: AtomicBool::new(false),
            algorithms: self.provider.signature_verification_algorithms,
        })
    }

    fn tls_builder(
        &self,
        verifier: Arc<PinnedVerifier>,
    ) -> Result<rustls::ConfigBuilder<ClientConfig, rustls::client::WantsClientCert>, Error> {
        Ok(ClientConfig::builder_with_provider(self.provider.clone())
            .with_safe_default_protocol_versions()
            .map_err(|e| Error::Tls(e.to_string()))?
            .dangerous()
            .with_custom_certificate_verifier(verifier))
    }

    fn url(&self, scheme: &str, host: &str, port: u16, path_and_query: &str) -> Result<Url, Error> {
        let mut url = build_url(scheme, host, port, path_and_query)?;
        let mut uuid = [0u8; 16];
        rand::rng().fill_bytes(&mut uuid);
        url.query_pairs_mut()
            .append_pair("uniqueid", &self.unique_id)
            .append_pair("uuid", &hex_encode(&uuid));
        Ok(url)
    }
}

// Deprecated upstream only as a nudge towards aws-lc-rs for post-quantum key
// exchange; ring is the provider this crate is planned around.
#[allow(deprecated)]
pub(crate) fn ring_provider() -> CryptoProvider {
    rustls::crypto::ring::default_provider()
}

fn parse_pin(pem: &[u8]) -> Result<CertificateDer<'static>, Error> {
    let certs = CertificateDer::pem_slice_iter(pem)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| Error::InvalidPin(e.to_string()))?;
    match <[_; 1]>::try_from(certs) {
        Ok([cert]) => Ok(cert),
        Err(certs) => Err(Error::InvalidPin(format!(
            "expected exactly one certificate, found {}",
            certs.len()
        ))),
    }
}

fn http_error(url: String, source: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> Error {
    Error::Http {
        url,
        source: source.into(),
    }
}

fn build_url(scheme: &str, host: &str, port: u16, path_and_query: &str) -> Result<Url, Error> {
    let target = format!("{scheme}://{host}:{port}");
    // Checked before parsing: the URL parser would otherwise let these move
    // the request to a different authority or path.
    if host.is_empty()
        || host.contains(|c: char| c.is_whitespace() || c.is_control() || "/\\?#@%[]".contains(c))
    {
        return Err(http_error(target, "invalid host"));
    }
    let authority = if host.contains(':') {
        if host.parse::<Ipv6Addr>().is_err() {
            return Err(http_error(target, "invalid host"));
        }
        format!("[{host}]")
    } else {
        host.to_owned()
    };
    if !path_and_query.starts_with('/') || path_and_query.contains('#') {
        return Err(http_error(target, "invalid request path"));
    }
    let mut url = Url::parse(&format!("{scheme}://{authority}:{port}/"))
        .map_err(|e| http_error(target, e))?;
    let (path, query) = match path_and_query.split_once('?') {
        Some((path, query)) => (path, Some(query)),
        None => (path_and_query, None),
    };
    url.set_path(path);
    url.set_query(query.filter(|q| !q.is_empty()));
    Ok(url)
}

fn send(url: Url, tls: ClientConfig, https: bool, timeout: Option<Duration>) -> Result<String, Error> {
    let mut display = url.clone();
    display.set_query(None);
    let display = display.to_string();
    let fail = |e: reqwest::Error| http_error(display.clone(), e.without_url());

    let client = reqwest::blocking::Client::builder()
        .tls_backend_preconfigured(tls)
        .https_only(https)
        // A redirect could leave the pinned HTTPS origin; an environment
        // proxy has no business between us and a LAN host.
        .redirect(redirect::Policy::none())
        .no_proxy()
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(None)
        .build()
        .map_err(fail)?;
    let mut request = client.get(url);
    if let Some(timeout) = timeout {
        request = request.timeout(timeout);
    }
    let response = request.send().map_err(fail)?;
    let status = response.status();
    if !status.is_success() {
        return Err(http_error(display, format!("unexpected HTTP status {status}")));
    }
    let mut body = Vec::new();
    response
        .take(MAX_BODY_BYTES + 1)
        .read_to_end(&mut body)
        .map_err(|e| http_error(display.clone(), e))?;
    if body.len() as u64 > MAX_BODY_BYTES {
        return Err(http_error(display, "response body too large"));
    }
    String::from_utf8(body).map_err(|e| http_error(display, e))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{self as support, TestCert, TestResult};
    use rustls::version::{TLS12, TLS13};

    const TIMEOUT: Option<Duration> = Some(Duration::from_secs(10));

    #[test]
    fn pinned_cert_is_accepted_with_mtls() -> TestResult {
        let (_dir, identity) = support::identity()?;
        let server_cert = TestCert::generate()?;
        for version in [&TLS12, &TLS13] {
            let server = support::tls_server(&server_cert, &identity, version, "<ok/>")?;
            let client = HttpClient::new(&identity)?;
            let body = client.get_https(
                "127.0.0.1",
                server.port,
                server_cert.pem.as_bytes(),
                "/serverinfo",
                TIMEOUT,
            )?;
            assert_eq!(body, "<ok/>");
            assert_eq!(server.requests().len(), 1);
        }
        Ok(())
    }

    #[test]
    fn wrong_cert_is_rejected() -> TestResult {
        let (_dir, identity) = support::identity()?;
        let server_cert = TestCert::generate()?;
        // Same subject and SAN as the served certificate, different bytes.
        let pinned = TestCert::generate()?;
        for version in [&TLS12, &TLS13] {
            let server = support::tls_server(&server_cert, &identity, version, "<ok/>")?;
            let result = HttpClient::new(&identity)?.get_https(
                "127.0.0.1",
                server.port,
                pinned.pem.as_bytes(),
                "/serverinfo",
                TIMEOUT,
            );
            assert!(matches!(result, Err(Error::PinMismatch { .. })), "{result:?}");
            assert!(server.requests().is_empty());
        }
        Ok(())
    }

    #[test]
    fn pinned_cert_without_its_private_key_is_rejected() -> TestResult {
        let (_dir, identity) = support::identity()?;
        let pinned = TestCert::generate()?;
        let impostor = TestCert {
            key_der: TestCert::generate()?.key_der,
            ..pinned.clone()
        };
        for version in [&TLS12, &TLS13] {
            let server = support::tls_server(&impostor, &identity, version, "<ok/>")?;
            let result = HttpClient::new(&identity)?.get_https(
                "127.0.0.1",
                server.port,
                pinned.pem.as_bytes(),
                "/serverinfo",
                TIMEOUT,
            );
            assert!(matches!(result, Err(Error::Http { .. })), "{result:?}");
            assert!(server.requests().is_empty());
        }
        Ok(())
    }

    #[test]
    fn invalid_pins_are_rejected_before_connecting() -> TestResult {
        let (_dir, identity) = support::identity()?;
        let client = HttpClient::new(&identity)?;
        let two = TestCert::generate()?.pem + &TestCert::generate()?.pem;
        for pin in ["", "not pem", two.as_str()] {
            let result = client.get_https("127.0.0.1", 1, pin.as_bytes(), "/x", TIMEOUT);
            assert!(matches!(result, Err(Error::InvalidPin(_))), "{result:?}");
        }
        Ok(())
    }

    #[test]
    fn query_params_are_appended() -> TestResult {
        let (_dir, identity) = support::identity()?;
        let client = HttpClient::new(&identity)?;
        let server = support::http_server("200 OK", "", "body")?;
        client.get_http("127.0.0.1", server.port, "/serverinfo", TIMEOUT)?;
        client.get_http("127.0.0.1", server.port, "/appasset?appid=7", TIMEOUT)?;

        let requests = server.requests();
        let id = identity.unique_id();
        let first = format!("GET /serverinfo?uniqueid={id}&uuid=");
        let second = format!("GET /appasset?appid=7&uniqueid={id}&uuid=");
        assert!(requests[0].starts_with(&first), "{requests:?}");
        assert!(requests[1].starts_with(&second), "{requests:?}");
        let uuid = |line: &str| line.split("uuid=").nth(1).map(|s| s[..32].to_owned());
        assert_ne!(uuid(&requests[0]), uuid(&requests[1]));
        Ok(())
    }

    #[test]
    fn invalid_hosts_and_paths_are_http_errors() -> TestResult {
        let (_dir, identity) = support::identity()?;
        let client = HttpClient::new(&identity)?;
        for host in ["", "a b", "a/b", "user@host", "a?b", "a#b", "host:123", "[::1]"] {
            let result = client.get_http(host, 80, "/x", TIMEOUT);
            assert!(matches!(result, Err(Error::Http { .. })), "{host}: {result:?}");
        }
        let result = client.get_http("127.0.0.1", 80, "no-slash", TIMEOUT);
        assert!(matches!(result, Err(Error::Http { .. })));
        Ok(())
    }

    #[test]
    fn ipv6_literals_are_bracketed() -> TestResult {
        let url = build_url("https", "fd00::1", 47984, "/serverinfo")?;
        assert_eq!(url.as_str(), "https://[fd00::1]:47984/serverinfo");
        Ok(())
    }

    #[test]
    fn redirects_are_not_followed() -> TestResult {
        let (_dir, identity) = support::identity()?;
        let target = support::http_server("200 OK", "", "elsewhere")?;
        let location = format!("Location: http://127.0.0.1:{}/\r\n", target.port);
        let server = support::http_server("302 Found", &location, "")?;
        let result = HttpClient::new(&identity)?.get_http("127.0.0.1", server.port, "/x", TIMEOUT);
        assert!(matches!(result, Err(Error::Http { .. })), "{result:?}");
        assert!(target.requests().is_empty());
        Ok(())
    }

    #[test]
    fn errors_do_not_contain_the_query() -> TestResult {
        let (_dir, identity) = support::identity()?;
        let server = support::http_server("500 Internal Server Error", "", "")?;
        let result =
            HttpClient::new(&identity)?.get_http("127.0.0.1", server.port, "/launch?rikey=5ecret", TIMEOUT);
        let message = match result {
            Err(e) => format!("{e} {e:?}"),
            Ok(body) => panic!("expected an error, got {body}"),
        };
        assert!(!message.contains("5ecret"), "{message}");
        Ok(())
    }

    #[test]
    fn per_request_timeout_is_enforced() -> TestResult {
        let (_dir, identity) = support::identity()?;
        // Bound but never accepted: the TCP handshake completes via the
        // backlog and no response ever comes.
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        let start = std::time::Instant::now();
        let result = HttpClient::new(&identity)?.get_http(
            "127.0.0.1",
            port,
            "/x",
            Some(Duration::from_millis(300)),
        );
        assert!(matches!(result, Err(Error::Http { .. })), "{result:?}");
        assert!(start.elapsed() < Duration::from_secs(5));
        Ok(())
    }
}
