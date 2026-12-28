//! The TLS settings for one Incus server, from the client's files
//! (epic-spice-sources, story 1a, task 1a-2). `dir/client.crt` and
//! `dir/client.key` hold the client identity; `dir/servercerts/<remote>.crt`,
//! when it exists, pins that server's certificate byte for byte and nothing
//! else about it is checked; without it, the system's certificates are
//! trusted. No error carries a path, a file's contents, or a key.

use std::sync::Arc;
use std::{fs, io, path::Path};

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{ring, verify_tls12_signature, verify_tls13_signature, CryptoProvider};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, Error, SignatureScheme};

/// What an error may name; these carry no path and no contents.
const CLIENT_CRT: &str = "client.crt";
const CLIENT_KEY: &str = "client.key";
const SERVER_CERT: &str = "server certificate";

/// Why the TLS files of one server cannot be used.
#[derive(Clone, Debug, thiserror::Error, PartialEq)]
pub enum TlsFilesError {
    #[error("the {0} file is missing")]
    Missing(&'static str),
    #[error("the {0} file is not valid")]
    Damaged(&'static str),
    #[error("the {0} file could not be read ({1})")]
    Read(&'static str, io::ErrorKind),
    #[error("the remote name is not a plain file name")]
    RemoteName,
    #[error("the system provides no certificates to trust")]
    NoSystemCertificates,
    #[error("rustls refused the client certificate and key pair")]
    Tls(Error),
}

/// The TLS client configuration for the remote `remote`, from the files
/// in `dir`; see the module docs for the layout and the pinning rules.
pub fn client_config(dir: &Path, remote: &str) -> Result<ClientConfig, TlsFilesError> {
    let plain_name =
        !remote.is_empty() && !matches!(remote, "." | "..") && !remote.contains(['/', '\\']);
    if !plain_name {
        return Err(TlsFilesError::RemoteName);
    }
    let chain = client_chain(dir)?;
    let key = client_key(dir)?;
    // Deprecated upstream only as a nudge towards post-quantum key
    // exchange; ring is the provider this workspace uses (as in gamestream).
    #[allow(deprecated)]
    let provider = Arc::new(ring::default_provider());
    let builder = ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .map_err(TlsFilesError::Tls)?;
    let builder = match server_pin(dir, remote)? {
        Some(pinned) => builder
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(PinnedServerCert { pinned, provider })),
        None => {
            let found = rustls_native_certs::load_native_certs();
            if found.certs.is_empty() {
                return Err(TlsFilesError::NoSystemCertificates);
            }
            let mut roots = rustls::RootCertStore::empty();
            roots.add_parsable_certificates(found.certs);
            builder.with_root_certificates(roots)
        }
    };
    builder
        .with_client_auth_cert(chain, key)
        .map_err(TlsFilesError::Tls)
}

/// Reads `dir/client.crt` as a certificate chain.
fn client_chain(dir: &Path) -> Result<Vec<CertificateDer<'static>>, TlsFilesError> {
    let bytes = read_file(&dir.join(CLIENT_CRT), CLIENT_CRT)?;
    let chain: Result<Vec<_>, _> = CertificateDer::pem_slice_iter(&bytes).collect();
    let chain = chain.map_err(|_| TlsFilesError::Damaged(CLIENT_CRT))?;
    if chain.is_empty() {
        return Err(TlsFilesError::Damaged(CLIENT_CRT));
    }
    Ok(chain)
}

/// Reads `dir/client.key`; PKCS#8, SEC1 and RSA keys all parse.
fn client_key(dir: &Path) -> Result<PrivateKeyDer<'static>, TlsFilesError> {
    let bytes = read_file(&dir.join(CLIENT_KEY), CLIENT_KEY)?;
    PrivateKeyDer::from_pem_slice(&bytes).map_err(|_| TlsFilesError::Damaged(CLIENT_KEY))
}

/// The pinned certificate from `dir/servercerts/<remote>.crt`, when the
/// file exists. A file that exists but is empty, damaged or unreadable
/// is an error, never a fall back to the system's certificates.
fn server_pin(dir: &Path, remote: &str) -> Result<Option<CertificateDer<'static>>, TlsFilesError> {
    let path = dir.join("servercerts").join(format!("{remote}.crt"));
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        // A link that leads nowhere is a broken pin, not a missing one.
        Err(err)
            if err.kind() == io::ErrorKind::NotFound && fs::symlink_metadata(&path).is_err() =>
        {
            return Ok(None)
        }
        Err(err) => return Err(TlsFilesError::Read(SERVER_CERT, err.kind())),
    };
    match CertificateDer::pem_slice_iter(&bytes).next() {
        Some(Ok(cert)) => Ok(Some(cert)),
        _ => Err(TlsFilesError::Damaged(SERVER_CERT)),
    }
}

/// Reads a file; a missing one is `Missing`, any other IO failure `Read`.
fn read_file(path: &Path, what: &'static str) -> Result<Vec<u8>, TlsFilesError> {
    fs::read(path).map_err(|err| match err.kind() {
        io::ErrorKind::NotFound => TlsFilesError::Missing(what),
        kind => TlsFilesError::Read(what, kind),
    })
}

/// Accepts only the one pinned certificate. Signatures are still checked
/// with the provider; the certificate's name and dates are not looked at.
#[derive(Debug)]
struct PinnedServerCert {
    pinned: CertificateDer<'static>,
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for PinnedServerCert {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        if *end_entity == self.pinned {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(Error::InvalidCertificate(rustls::CertificateError::ApplicationVerificationFailure))
        }
    }

    fn verify_tls12_signature(
        &self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls12_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls13_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::client::ClientConnection;
    use rustls::server::{ServerConfig, ServerConnection};
    use std::io::Read;
    use std::net::{TcpListener, TcpStream};
    use std::thread;
    use std::time::Duration;

    const REMOTE: &str = "work";
    const NAME: &str = "test.example";
    const TIMEOUT: Duration = Duration::from_secs(10);

    /// A certificate and its key, valid for `NAME`.
    struct Cert {
        cert_pem: Vec<u8>,
        key_pem: Vec<u8>,
    }

    fn self_signed() -> Cert {
        let made = rcgen::generate_simple_self_signed(vec![NAME.to_owned()]).expect("rcgen");
        Cert {
            cert_pem: made.cert.pem().into_bytes(),
            key_pem: made.signing_key.serialize_pem().into_bytes(),
        }
    }

    /// A config folder with the right files, pinning `cert`.
    fn folder(cert: &Cert) -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("temp dir");
        let client = self_signed();
        fs::create_dir(dir.path().join("servercerts")).expect("servercerts");
        fs::write(dir.path().join(CLIENT_CRT), &client.cert_pem).expect("client.crt");
        fs::write(dir.path().join(CLIENT_KEY), &client.key_pem).expect("client.key");
        write_server_cert(&dir, &cert.cert_pem);
        dir
    }

    fn write_server_cert(dir: &tempfile::TempDir, contents: &[u8]) {
        fs::write(dir.path().join("servercerts").join(format!("{REMOTE}.crt")), contents)
            .expect("server certificate");
    }

    /// The error of a `client_config` call that must fail.
    fn config_err(dir: &Path, remote: &str) -> TlsFilesError {
        match client_config(dir, remote) {
            Err(err) => err,
            Ok(_) => panic!("expected an error"),
        }
    }

    /// A server config presenting `cert`.
    fn server_config(cert: &Cert) -> ServerConfig {
        #[allow(deprecated)]
        let provider = Arc::new(ring::default_provider());
        let chain: Vec<CertificateDer> = CertificateDer::pem_slice_iter(&cert.cert_pem)
            .collect::<Result<Vec<_>, _>>()
            .expect("certificate parses");
        let key = PrivateKeyDer::from_pem_slice(&cert.key_pem).expect("key parses");
        ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .expect("versions")
            .with_no_client_auth()
            .with_single_cert(chain, key)
            .expect("server config")
    }

    /// Drives a handshake to its end over a blocking stream.
    macro_rules! pump {
        ($conn:expr, $stream:expr) => {{
            let mut buf = [0u8; 16 * 1024];
            loop {
                $conn.write_tls($stream)?;
                if !$conn.is_handshaking() {
                    break;
                }
                match $stream.read(&mut buf) {
                    Ok(0) => return Err(io::Error::from(io::ErrorKind::UnexpectedEof)),
                    Ok(n) => {
                        $conn.read_tls(&mut &buf[..n])?;
                    }
                    Err(err) => return Err(err),
                }
                $conn.process_new_packets().map_err(|err| {
                    io::Error::new(io::ErrorKind::InvalidData, err)
                })?;
            }
            Ok(())
        }};
    }

    /// One TLS handshake over loopback. The client's outcome decides;
    /// the server thread's is dropped, since it fails when refused.
    fn handshake(client: ClientConfig, server: ServerConfig) -> Result<(), String> {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("address");
        let server_side = thread::spawn(move || -> io::Result<()> {
            let (mut stream, _) = listener.accept()?;
            stream.set_read_timeout(Some(TIMEOUT))?;
            let mut conn = ServerConnection::new(Arc::new(server)).map_err(io::Error::other)?;
            pump!(conn, &mut stream)
        });
        let outcome = (|| -> io::Result<()> {
            let mut stream = TcpStream::connect(addr)?;
            stream.set_read_timeout(Some(TIMEOUT))?;
            let mut conn = ClientConnection::new(
                Arc::new(client),
                ServerName::try_from(NAME.to_owned()).expect("name"),
            )
            .map_err(io::Error::other)?;
            pump!(conn, &mut stream)
        })();
        drop(server_side.join());
        outcome.map_err(|err| err.to_string())
    }

    #[test]
    fn only_the_pinned_certificate_connects() {
        let pinned = self_signed();
        let dir = folder(&pinned);
        let config = client_config(dir.path(), REMOTE).expect("right files");
        // Rows: (name, certificate the server presents, expected to connect).
        let cases = [
            ("the pin connects", pinned, true),
            ("another certificate for the same name is refused", self_signed(), false),
        ];
        for (name, presented, connects) in cases {
            let ok = handshake(config.clone(), server_config(&presented)).is_ok();
            assert_eq!(ok, connects, "{name}");
        }
    }

    #[test]
    fn missing_client_crt() {
        let dir = tempfile::tempdir().expect("temp dir");
        let err = config_err(dir.path(), REMOTE);
        assert!(matches!(err, TlsFilesError::Missing(name) if name == CLIENT_CRT), "{err:?}");
    }

    #[test]
    fn damaged_client_key() {
        let dir = folder(&self_signed());
        fs::write(dir.path().join(CLIENT_KEY), b"not a key").expect("write");
        let err = config_err(dir.path(), REMOTE);
        assert!(matches!(err, TlsFilesError::Damaged(name) if name == CLIENT_KEY), "{err:?}");
    }

    #[test]
    fn empty_or_damaged_server_cert_file_is_an_error() {
        for contents in [b"".as_slice(), b"-----BEGIN CERTIFICATE-----\ngarbage\n"] {
            let dir = folder(&self_signed());
            write_server_cert(&dir, contents);
            let err = config_err(dir.path(), REMOTE);
            assert!(matches!(err, TlsFilesError::Damaged(name) if name == SERVER_CERT), "{err:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_server_cert_link_to_nowhere_is_an_error() {
        let dir = folder(&self_signed());
        let pin = dir.path().join("servercerts").join(format!("{REMOTE}.crt"));
        let _ = fs::remove_file(&pin);
        std::os::unix::fs::symlink("nowhere", &pin).expect("link");
        let err = config_err(dir.path(), REMOTE);
        assert!(matches!(err, TlsFilesError::Read(name, _) if name == SERVER_CERT), "{err:?}");
    }

    #[test]
    fn a_folder_where_a_file_must_be_is_a_read_error() {
        let dir = tempfile::tempdir().expect("temp dir");
        fs::create_dir(dir.path().join(CLIENT_CRT)).expect("folder");
        let expected = if cfg!(windows) {
            io::ErrorKind::PermissionDenied
        } else {
            io::ErrorKind::IsADirectory
        };
        let err = config_err(dir.path(), REMOTE);
        assert!(
            matches!(err, TlsFilesError::Read(name, kind)
                if name == CLIENT_CRT && kind == expected),
            "{err:?}"
        );
    }

    #[test]
    fn remote_names_that_are_not_plain_file_names() {
        let dir = tempfile::tempdir().expect("temp dir");
        for remote in ["", ".", "..", "../x", "a/b", "a\\b"] {
            let err = config_err(dir.path(), remote);
            assert!(matches!(err, TlsFilesError::RemoteName), "{remote:?}: {err:?}");
        }
    }

    #[test]
    fn no_server_cert_file_is_ok_but_the_server_is_refused() {
        let cert = self_signed();
        let dir = tempfile::tempdir().expect("temp dir");
        let client = self_signed();
        fs::write(dir.path().join(CLIENT_CRT), &client.cert_pem).expect("client.crt");
        fs::write(dir.path().join(CLIENT_KEY), &client.key_pem).expect("client.key");
        let config = client_config(dir.path(), REMOTE).expect("system certificates");
        // The self-signed test certificate is not in the system's store.
        assert!(handshake(config, server_config(&cert)).is_err());
    }

    #[test]
    fn mismatched_client_certificate_and_key() {
        let dir = folder(&self_signed());
        fs::write(dir.path().join(CLIENT_KEY), self_signed().key_pem).expect("write");
        let err = config_err(dir.path(), REMOTE);
        assert!(matches!(err, TlsFilesError::Tls(_)), "{err:?}");
    }

    #[test]
    fn no_error_carries_pem_text() {
        let cert = self_signed();
        let dir = folder(&cert);
        fs::write(dir.path().join(CLIENT_KEY), b"broken").expect("write");
        // Two variants need a broken system or a refused pair to trigger,
        // so they are built directly; the rest come from real failures.
        let cases = [
            config_err(dir.path(), REMOTE),
            config_err(Path::new("/nonexistent-incus-dir"), REMOTE),
            TlsFilesError::RemoteName,
            TlsFilesError::Read(SERVER_CERT, io::ErrorKind::PermissionDenied),
            TlsFilesError::NoSystemCertificates,
            TlsFilesError::Tls(Error::InvalidCertificate(
                rustls::CertificateError::ApplicationVerificationFailure,
            )),
        ];
        let cert_pem = String::from_utf8_lossy(&cert.cert_pem);
        let key_pem = String::from_utf8_lossy(&cert.key_pem);
        for err in &cases {
            for text in [err.to_string(), format!("{err:?}")] {
                assert!(
                    !text.contains("BEGIN") && !text.contains(&*cert_pem) && !text.contains(&*key_pem),
                    "error leaks PEM text: {text}"
                );
            }
        }
    }
}