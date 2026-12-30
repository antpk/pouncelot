//! Loopback HTTP and rustls servers for tests, also those of other crates
//! (feature `test-support`). Never contacts real hosts.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use rustls::{
    DigitallySignedStruct, DistinguishedName, ServerConfig, ServerConnection, SignatureScheme,
    StreamOwned, SupportedProtocolVersion,
};

use crate::identity::ClientIdentity;

pub type TestResult = Result<(), Box<dyn std::error::Error>>;
type BoxResult<T> = Result<T, Box<dyn std::error::Error>>;

/// A fresh identity in its own tempdir. RSA-4096 keygen is slow, so it runs
/// once per test binary and the files are copied for each caller.
pub fn identity() -> BoxResult<(tempfile::TempDir, ClientIdentity)> {
    static FILES: OnceLock<Result<(Vec<u8>, Vec<u8>), String>> = OnceLock::new();
    let (cert, key) = FILES
        .get_or_init(|| {
            let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
            let id = ClientIdentity::load_or_create(dir.path()).map_err(|e| e.to_string())?;
            Ok((id.client_cert_pem().to_vec(), id.client_key_pem().to_vec()))
        })
        .clone()?;
    let dir = tempfile::tempdir()?;
    std::fs::write(dir.path().join("client.crt"), cert)?;
    std::fs::write(dir.path().join("client.key"), key)?;
    let id = ClientIdentity::load_or_create(dir.path())?;
    Ok((dir, id))
}

#[derive(Clone)]
pub struct TestCert {
    pub pem: String,
    pub der: CertificateDer<'static>,
    pub key_der: Vec<u8>,
}

impl TestCert {
    pub fn generate() -> BoxResult<Self> {
        let generated = rcgen::generate_simple_self_signed(vec!["not-the-host.invalid".into()])?;
        Ok(Self {
            pem: generated.cert.pem(),
            der: generated.cert.der().clone(),
            key_der: generated.signing_key.serialize_der(),
        })
    }
}

pub struct TestServer {
    pub port: u16,
    requests: Arc<Mutex<Vec<String>>>,
}

impl TestServer {
    /// Request lines of every request that got through to HTTP.
    pub fn requests(&self) -> Vec<String> {
        self.requests.lock().map(|r| r.clone()).unwrap_or_default()
    }
}

/// Requires the client to present exactly `expected`, with a valid signature.
#[derive(Debug)]
struct ExactClientCert {
    expected: CertificateDer<'static>,
}

impl ClientCertVerifier for ExactClientCert {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, rustls::Error> {
        if end_entity.as_ref() == self.expected.as_ref() {
            Ok(ClientCertVerified::assertion())
        } else {
            Err(rustls::Error::General("unexpected client cert".into()))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        let provider = crate::http::ring_provider();
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        let provider = crate::http::ring_provider();
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        crate::http::ring_provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// Serves a fixed certificate/key pair without checking that they match, so
/// tests can present a certificate whose private key the server lacks.
#[derive(Debug)]
struct FixedResolver(Arc<CertifiedKey>);

impl ResolvesServerCert for FixedResolver {
    fn resolve(&self, _hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        Some(self.0.clone())
    }
}

/// An mTLS server on loopback that answers every request with `body`.
pub fn tls_server(
    cert: &TestCert,
    client: &ClientIdentity,
    version: &'static SupportedProtocolVersion,
    body: &str,
) -> BoxResult<TestServer> {
    tls_server_routed(cert, client, version, vec![(String::new(), body.to_owned())])
}

/// Like [`tls_server`], but picks the body by request path: the first
/// `(prefix, body)` whose prefix the request target starts with wins (an
/// empty prefix matches everything); no match answers an empty 404.
pub fn tls_server_routed(
    cert: &TestCert,
    client: &ClientIdentity,
    version: &'static SupportedProtocolVersion,
    routes: Vec<(String, String)>,
) -> BoxResult<TestServer> {
    let provider = Arc::new(crate::http::ring_provider());
    let key = provider
        .key_provider
        .load_private_key(PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(
            cert.key_der.clone(),
        )))?;
    let resolver = FixedResolver(Arc::new(CertifiedKey::new(vec![cert.der.clone()], key)));
    let config = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[version])?
        .with_client_cert_verifier(Arc::new(ExactClientCert {
            expected: CertificateDer::from_pem_slice(client.client_cert_pem())?,
        }))
        .with_cert_resolver(Arc::new(resolver));
    let config = Arc::new(config);
    let routes: Vec<(String, String)> = routes
        .into_iter()
        .map(|(prefix, body)| (prefix, response("200 OK", "", &body)))
        .collect();
    serve(move |socket, requests| {
        let Ok(connection) = ServerConnection::new(config.clone()) else {
            return;
        };
        let mut stream = StreamOwned::new(connection, socket);
        let respond = |target: &str| {
            routes
                .iter()
                .find(|(prefix, _)| target.starts_with(prefix.as_str()))
                .map(|(_, response)| response.clone())
                .unwrap_or_else(|| response("404 Not Found", "", ""))
        };
        if answer(&mut stream, &respond, requests) {
            stream.conn.send_close_notify();
            let _ = stream.flush();
        }
    })
}

/// A plain HTTP server on loopback that answers every request identically.
pub fn http_server(status: &str, extra_headers: &str, body: &str) -> BoxResult<TestServer> {
    let response = response(status, extra_headers, body);
    serve(move |mut socket, requests| {
        answer(&mut socket, &|_: &str| response.clone(), requests);
    })
}

fn response(status: &str, extra_headers: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status}\r\n{extra_headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

fn serve(
    handler: impl Fn(TcpStream, &Mutex<Vec<String>>) + Send + 'static,
) -> BoxResult<TestServer> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let recorded = requests.clone();
    std::thread::spawn(move || {
        for socket in listener.incoming().flatten() {
            if socket.set_read_timeout(Some(Duration::from_secs(5))).is_ok() {
                handler(socket, &recorded);
            }
        }
    });
    Ok(TestServer { port, requests })
}

/// Read one request head, record its request line, write `response`.
fn answer(
    stream: &mut (impl Read + Write),
    respond: &dyn Fn(&str) -> String,
    requests: &Mutex<Vec<String>>,
) -> bool {
    let mut head = Vec::new();
    let mut chunk = [0u8; 1024];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => return false,
            Ok(n) => head.extend_from_slice(&chunk[..n]),
        }
    }
    let text = String::from_utf8_lossy(&head);
    let line = text.lines().next().unwrap_or_default();
    if let Ok(mut requests) = requests.lock() {
        requests.push(line.to_owned());
    }
    // "GET /applist?uniqueid=... HTTP/1.1" -> "/applist?uniqueid=..."
    let target = line.split_whitespace().nth(1).unwrap_or_default();
    let response = respond(target);
    stream.write_all(response.as_bytes()).is_ok() && stream.flush().is_ok()
}
