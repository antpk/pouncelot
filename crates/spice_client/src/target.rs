//! The target of one SPICE source and the checks before connecting
//! (plan task 3a, rows L5 and T4).
//!
//! [`SpiceTarget::check`] runs everything that can be wrong before the
//! session connects — no port, a password SPICE cannot carry, a CA file
//! that is missing or holds no certificate — so a bad source fails with a
//! clear error instead of a broken connection attempt. The CA file is read
//! once here and its bytes are handed to the library, which silently falls
//! back to the system certificates when it cannot load the file itself.

use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use device_manager::Password;
use openssl::x509::X509;

use crate::picture::PictureError;

/// The largest SPICE password, in bytes (plan L5).
const MAX_PASSWORD_BYTES: usize = 60;

/// Where the session connects (plan task 3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Endpoint {
    /// A TCP host and port; at least one port must be set, and
    /// [`SpiceTarget::check`] says so before connecting.
    Tcp {
        /// The plain SPICE port; `None` when only TLS is used.
        port: Option<u16>,
        /// The TLS port; with it set, every channel uses TLS and
        /// encryption is never dropped silently.
        tls_port: Option<u16>,
    },
    /// A local Unix domain socket. [`SpiceTarget::host`] is only the
    /// name in messages then; no TLS, password or CA file goes with it.
    Unix(PathBuf),
    /// A ready, connected socket for each channel (task B4).
    /// [`SpiceTarget::host`] is only the name in messages; no TLS,
    /// password or CA file goes with it.
    Sockets(SocketSource),
}

/// The source of the ready sockets of [`Endpoint::Sockets`]: the closure
/// gives one connected socket at a time, or `None`. It is called on the
/// SPICE thread and must not wait.
#[derive(Clone)]
pub struct SocketSource(Arc<dyn Fn() -> Option<TcpStream> + Send + Sync>);

impl SocketSource {
    /// Wraps `take`, which gives one ready, connected socket or `None`.
    pub fn new(take: impl Fn() -> Option<TcpStream> + Send + Sync + 'static) -> Self {
        Self(Arc::new(take))
    }

    /// Gives one ready socket on the SPICE thread; it must not wait.
    pub(crate) fn take(&self) -> Option<TcpStream> {
        (self.0)()
    }
}

impl std::fmt::Debug for SocketSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SocketSource")
    }
}

impl PartialEq for SocketSource {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for SocketSource {}

/// Where to connect and how: one SPICE source (plan, Decisions).
///
/// The [`Endpoint`] says TCP or a local socket; [`SpiceTarget::check`]
/// runs every rule before connecting. The password is held as
/// [`Password`], redacted in `Debug` and `Display` (INV-3).
#[derive(Debug)]
pub struct SpiceTarget {
    /// The host name or address of the SPICE server; for a local socket
    /// only the name in messages.
    pub host: String,
    /// TCP ports or a local socket path (plan task 3).
    pub endpoint: Endpoint,
    /// The login password, when the server has one (plan L1-L5).
    pub password: Option<Password>,
    /// A file of PEM certificates to trust instead of the system's; with
    /// it set, only that file is trusted (plan T1-T4).
    pub ca_file: Option<PathBuf>,
    /// The frame rate cap of the session (plan P6, clamped to 1-120).
    pub max_fps: u32,
}

impl SpiceTarget {
    /// The plain SPICE port; `None` for a local socket or ready sockets.
    pub(crate) fn port(&self) -> Option<u16> {
        match &self.endpoint {
            Endpoint::Tcp { port, .. } => *port,
            Endpoint::Unix(_) | Endpoint::Sockets(_) => None,
        }
    }

    /// The TLS port; `None` for a local socket or ready sockets.
    pub(crate) fn tls_port(&self) -> Option<u16> {
        match &self.endpoint {
            Endpoint::Tcp { tls_port, .. } => *tls_port,
            Endpoint::Unix(_) | Endpoint::Sockets(_) => None,
        }
    }
}

/// Why a SPICE session ended or could not start.
///
/// Every variant says what to check. No variant ever carries the password
/// (INV-3): reasons come from the server's failure strings or from text
/// this crate writes, never from credentials.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SpiceError {
    /// The TCP connection could not be made: refused, timed out, no route
    /// or an unknown name (plan E1).
    #[error("cannot reach the SPICE server at {host} — check the address and that the server runs ({reason})")]
    CannotReachHost {
        /// The host that could not be reached.
        host: String,
        /// What the OS or the library said.
        reason: String,
    },
    /// The server was reached but refused the login: wrong password, or a
    /// password problem this crate found before connecting (plan L3, L5).
    #[error("login to the SPICE server at {host} was refused — check the password ({reason})")]
    LoginRefused {
        /// The host that refused.
        host: String,
        /// The refusal reason, or what this crate knows about it.
        reason: String,
    },
    /// The server wants a password and this source has none (plan L4).
    #[error("the SPICE server at {host} wants a password — none is set for this source")]
    PasswordRequired {
        /// The host that asked for a password.
        host: String,
    },
    /// The server's certificate is not trusted: it is signed by an
    /// authority this source does not trust, it is for another name, or
    /// the TLS port does not speak TLS at all (plan T2, T3).
    #[error("the SPICE server at {host} is not trusted — its certificate is not trusted or is for another name, or the TLS port does not speak TLS")]
    UntrustedCertificate {
        /// The host whose certificate is not trusted.
        host: String,
    },
    /// The CA file cannot be used: the path is not valid UTF-8, the file
    /// cannot be read, or it holds no certificate (plan T4). Found
    /// before connecting.
    #[error("the CA file {path} cannot be used ({reason})")]
    CaFile {
        /// The CA file path, lossy when it is not valid UTF-8.
        path: String,
        /// What is wrong with the path or the file.
        reason: String,
    },
    /// The server demands encryption and no TLS port is set (plan T5).
    #[error("the server requires encryption; set the TLS port")]
    EncryptionRequired {
        /// The host that demands encryption.
        host: String,
    },
    /// The screen is zero, over 8192 a side or over 8,294,400 pixels
    /// (plan P9), the same limits and wording as VNC.
    #[error("the SPICE server's screen size is not supported — it is zero, wider or taller than 8192, or more than 8,294,400 pixels; shrink the server's desktop resolution")]
    ScreenTooLarge,
    /// The server sent something this driver cannot use, like a pixel
    /// format or a codec it does not know (plan P7, P11).
    #[error("unsupported: {0}")]
    Unsupported(String),
    /// The connection was lost while the session ran: a channel closed or
    /// failed, or another client took over (plan E3).
    #[error("the connection to the SPICE server at {host} was lost")]
    ConnectionLost {
        /// The host that was connected.
        host: String,
    },
    /// Anything else in the protocol: no answer from a SPICE server
    /// (plan E2), a display channel that never opens (plan P12), or
    /// server data that does not add up.
    #[error("SPICE protocol error: {0}")]
    Protocol(String),
}

impl From<PictureError> for SpiceError {
    fn from(error: PictureError) -> Self {
        match error {
            PictureError::ScreenTooLarge { .. } => SpiceError::ScreenTooLarge,
            PictureError::BadSurface(text) => SpiceError::Protocol(text.to_string()),
        }
    }
}

impl SpiceTarget {
    /// Everything that can be wrong before connecting (plan L5, T4).
    ///
    /// On success the result holds the bytes of the CA file when one is
    /// set: the session hands them to the library, because the library
    /// silently falls back to the system certificates when it cannot load
    /// the file itself.
    pub(crate) fn check(&self) -> Result<Option<Vec<u8>>, SpiceError> {
        match &self.endpoint {
            Endpoint::Tcp { .. } => {
                if self.port().is_none() && self.tls_port().is_none() {
                    return Err(SpiceError::Protocol("no port is set".to_string()));
                }
            }
            // A local socket or ready sockets carry the channels
            // themselves: a password or CA file is refused (task B4).
            Endpoint::Unix(_) | Endpoint::Sockets(_)
                if self.password.is_some() || self.ca_file.is_some() =>
            {
                return Err(SpiceError::Protocol(
                    "a local socket takes no password or CA file".to_string(),
                ));
            }
            Endpoint::Sockets(_) => {}
            Endpoint::Unix(path) => {
                // The library carries the path as a string, and a socket
                // path fits in the OS limit of 108 bytes with room to
                // spare (plan task 3).
                match path.to_str() {
                    Some(text) if !text.is_empty() && text.len() < 100 && !text.contains('\0') => {}
                    _ => {
                        return Err(SpiceError::Protocol(
                            "the local socket's path cannot be used".to_string(),
                        ));
                    }
                }
            }
        }
        if let Some(password) = &self.password {
            let text = password.expose();
            if text.len() > MAX_PASSWORD_BYTES {
                return Err(SpiceError::LoginRefused {
                    host: self.host.clone(),
                    reason: "SPICE passwords have at most 60 bytes".to_string(),
                });
            }
            if text.contains('\0') {
                return Err(SpiceError::LoginRefused {
                    host: self.host.clone(),
                    reason: "a SPICE password cannot contain a NUL character".to_string(),
                });
            }
        }
        // Without this the session would run unencrypted and never look at
        // the file.
        if let (Some(path), None) = (&self.ca_file, self.tls_port()) {
            return Err(SpiceError::CaFile {
                path: path.to_string_lossy().into_owned(),
                reason: "it is only used with a TLS port, and none is set".to_string(),
            });
        }
        let ca_bytes = match &self.ca_file {
            Some(path) => Some(read_ca_file(path)?),
            None => None,
        };
        Ok(ca_bytes)
    }
}

/// Read the CA file once and check it holds at least one PEM certificate
/// (plan T4). The path must be valid UTF-8 to go into errors and logs;
/// the lossy form names it when it is not.
fn read_ca_file(path: &Path) -> Result<Vec<u8>, SpiceError> {
    let path_text = match path.to_str() {
        Some(text) => text,
        None => {
            return Err(SpiceError::CaFile {
                path: path.to_string_lossy().into_owned(),
                reason: "the path is not valid UTF-8".to_string(),
            });
        }
    };
    let bytes = std::fs::read(path).map_err(|error| SpiceError::CaFile {
        path: path_text.to_string(),
        reason: error.to_string(),
    })?;
    let fail = |reason: &str| SpiceError::CaFile {
        path: path_text.to_string(),
        reason: reason.to_string(),
    };
    // The library trusts the system's certificates when it cannot read one
    // entry, so every certificate must parse, and it gets only those: other
    // blocks in the file cannot break its own reading.
    let certificates =
        X509::stack_from_pem(&bytes).map_err(|_| fail("it holds a damaged certificate"))?;
    if certificates.is_empty() {
        return Err(fail("no certificate found"));
    }
    let mut pem = Vec::new();
    for certificate in certificates {
        pem.extend(
            certificate
                .to_pem()
                .map_err(|_| fail("it holds a damaged certificate"))?,
        );
    }
    Ok(pem)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::NamedTempFile;

    /// A target with only the host and the plain port set.
    fn target() -> SpiceTarget {
        SpiceTarget {
            host: "guest".to_string(),
            endpoint: Endpoint::Tcp {
                port: Some(5900),
                tls_port: None,
            },
            password: None,
            ca_file: None,
            max_fps: 30,
        }
    }

    /// A target on a local Unix socket at `path`.
    fn unix_target(path: PathBuf) -> SpiceTarget {
        SpiceTarget {
            endpoint: Endpoint::Unix(path),
            ..target()
        }
    }

    /// A target on ready sockets (task B4).
    fn sockets_target() -> SpiceTarget {
        SpiceTarget {
            endpoint: Endpoint::Sockets(SocketSource::new(|| None)),
            ..target()
        }
    }

    /// A target with `password` set.
    fn with_password(text: &str) -> SpiceTarget {
        SpiceTarget {
            password: Some(Password::new(text)),
            ..target()
        }
    }

    /// Write `text` to a fresh file and return the file.
    fn write_file(text: &str) -> NamedTempFile {
        let file = NamedTempFile::new().expect("temp file");
        std::fs::write(file.path(), text).expect("write");
        file
    }

    /// A PEM file holding one certificate (self-signed, "pouncelot test").
    const CERT_PEM: &str = "-----BEGIN CERTIFICATE-----\n\
MIIBaDCCAQ6gAwIBAgIUXjxrA4vHx0H3VhbRi85GdlXugBYwCgYIKoZIzj0EAwIw\n\
GTEXMBUGA1UEAwwOcG91bmNlbG90IHRlc3QwIBcNMjYxMjIyMTU0NjA0WhgPMjEy\n\
NjExMjgxNTQ2MDRaMBkxFzAVBgNVBAMMDnBvdW5jZWxvdCB0ZXN0MFkwEwYHKoZI\n\
zj0CAQYIKoZIzj0DAQcDQgAEzAgIoNiki+Vtj59xtWLgERoichRsCsikCn6R0gAR\n\
+rvYxZ6dgbcxHW6gQKseSN4RIq45hrEi1zFhJ7B/XLo426MyMDAwHQYDVR0OBBYE\n\
FC4NXB6nQ7pBxsQ5bdKgz4doPI1hMA8GA1UdEwEB/wQFMAMBAf8wCgYIKoZIzj0E\n\
AwIDSAAwRQIgBuDDH5h60CaUxiLIu6TPxhEzztOCCruS7oKy18PAhPYCIQCJPJO2\n\
zHePddHj7q+WuAC9Upxhug4uZQPTXPEMkLv63A==\n\
-----END CERTIFICATE-----\n";

    /// A certificate frame around something else.
    const DAMAGED_PEM: &str = "-----BEGIN CERTIFICATE-----\nQUJDREVG\n-----END CERTIFICATE-----\n";

    /// A PEM file holding a private key and no certificate.
    const KEY_PEM: &str = "-----BEGIN PRIVATE KEY-----\nQUJDREVG\n-----END PRIVATE KEY-----\n";

    #[test]
    fn check_rejects_missing_ports() {
        let mut t = target();
        t.endpoint = Endpoint::Tcp {
            port: None,
            tls_port: None,
        };
        assert_eq!(
            t.check(),
            Err(SpiceError::Protocol("no port is set".to_string()))
        );
        // Either port alone is enough.
        let mut t = target();
        t.endpoint = Endpoint::Tcp {
            port: None,
            tls_port: Some(5901),
        };
        assert_eq!(t.check(), Ok(None));
    }

    #[cfg(unix)]
    #[test]
    fn check_unix_socket_rules() {
        // Table-driven: (password, ca_file, path, accepted).
        let cases: Vec<(Option<&str>, Option<PathBuf>, PathBuf, bool)> = vec![
            (None, None, PathBuf::from("/run/x/s0"), true),
            // A password or a CA file never goes with a local socket.
            (
                Some("s3cret"),
                None,
                PathBuf::from("/run/x/s0"),
                false,
            ),
            (
                None,
                Some(PathBuf::from("/ca.pem")),
                PathBuf::from("/run/x/s0"),
                false,
            ),
            // Empty, not valid UTF-8, or 100 bytes or longer cannot be used.
            (None, None, PathBuf::from(""), false),
            (None, None, unix_path(b"bad\xff\xfe"), false),
            (None, None, unix_path(b"/run/x\0y"), false),
            (None, None, unix_path(&[b'a'; 99]), true),
            (None, None, unix_path(&[b'a'; 100]), false),
        ];
        for (password, ca_file, path, accepted) in cases {
            let mut t = unix_target(path.clone());
            t.password = password.map(Password::new);
            // Which rule must fire, before the value moves into the target.
            let has_secret = password.is_some() || ca_file.is_some();
            t.ca_file = ca_file;
            let result = t.check();
            if accepted {
                assert_eq!(result, Ok(None), "path {}", path.to_string_lossy());
            } else {
                let expected = if has_secret {
                    SpiceError::Protocol("a local socket takes no password or CA file".to_string())
                } else {
                    SpiceError::Protocol("the local socket's path cannot be used".to_string())
                };
                assert_eq!(result, Err(expected), "path {}", path.to_string_lossy());
            }
        }
    }

    /// A path from raw bytes, valid or not; the non-UTF-8 case only
    /// exists on unix, so the table test above is unix-only too.
    #[cfg(unix)]
    fn unix_path(bytes: &[u8]) -> PathBuf {
        use std::os::unix::ffi::OsStringExt;
        PathBuf::from(std::ffi::OsString::from_vec(bytes.to_vec()))
    }

    /// Ready sockets carry the channels themselves (task B4): a password
    /// or a CA file is refused with the local socket's message; without
    /// them the target checks clean and needs no port.
    #[test]
    fn check_sockets_rules() {
        let refused = Err(SpiceError::Protocol(
            "a local socket takes no password or CA file".to_string(),
        ));
        let mut t = sockets_target();
        t.password = Some(Password::new("s3cret"));
        assert_eq!(t.check(), refused);
        let mut t = sockets_target();
        t.ca_file = Some(PathBuf::from("/ca.pem"));
        assert_eq!(t.check(), refused);
        let plain = sockets_target();
        assert_eq!(plain.check(), Ok(None));
        assert_eq!(plain.port(), None);
        assert_eq!(plain.tls_port(), None);
    }

    /// The source prints only its name and compares by identity
    /// (task B4).
    #[test]
    fn socket_source_debug_and_equality() {
        let source = SocketSource::new(|| None);
        assert_eq!(format!("{source:?}"), "SocketSource");
        assert_eq!(source, source.clone());
        assert_ne!(source, SocketSource::new(|| None));
    }

    #[test]
    fn check_password_length() {
        // Table-driven: (password, accepted). The limit is 60 bytes.
        // Owned strings are bound first so the borrows outlive the loop.
        let sixty = "a".repeat(60);
        let sixty_one = "a".repeat(61);
        // 61 bytes made of two-byte characters: 30 x "é" (60 bytes) plus
        // one ASCII byte. Counting characters would accept it.
        let sixty_one_wide = format!("{}a", "é".repeat(30));
        let sixty_wide = "é".repeat(30); // 60 bytes, 30 characters
        let cases: Vec<(String, bool)> = vec![
            (String::new(), true),
            ("s3cret".to_string(), true),
            (sixty, true),
            (sixty_one, false),
            (sixty_one_wide, false),
            (sixty_wide, true),
        ];
        for (password, accepted) in cases {
            let result = with_password(&password).check();
            if accepted {
                assert_eq!(result, Ok(None), "password {password:?}");
            } else {
                assert_eq!(
                    result,
                    Err(SpiceError::LoginRefused {
                        host: "guest".to_string(),
                        reason: "SPICE passwords have at most 60 bytes".to_string(),
                    }),
                    "password of {} bytes",
                    password.len()
                );
            }
        }
    }

    #[test]
    fn check_password_nul() {
        let result = with_password("ab\0cd").check();
        assert_eq!(
            result,
            Err(SpiceError::LoginRefused {
                host: "guest".to_string(),
                reason: "a SPICE password cannot contain a NUL character".to_string(),
            })
        );
    }

    #[test]
    fn check_ca_file() {
        // Table-driven: (file text, expected error reason).
        let good_then_damaged = format!("{CERT_PEM}{DAMAGED_PEM}");
        let cases: Vec<(&str, &str)> = vec![
            ("", "no certificate found"),
            ("just some text\n", "no certificate found"),
            (KEY_PEM, "no certificate found"),
            (DAMAGED_PEM, "it holds a damaged certificate"),
            (&good_then_damaged, "it holds a damaged certificate"),
        ];
        for (text, reason) in cases {
            let file = write_file(text);
            let mut t = target();
            t.endpoint = Endpoint::Tcp {
                port: None,
                tls_port: Some(5901),
            };
            t.ca_file = Some(file.path().to_path_buf());
            assert_eq!(
                t.check(),
                Err(SpiceError::CaFile {
                    path: file.path().to_string_lossy().into_owned(),
                    reason: reason.to_string(),
                }),
                "file {text:?}"
            );
        }

        // A missing file names the path and the OS reason.
        let missing = std::env::temp_dir().join("pouncelot-spice-missing-ca.pem");
        let _ = std::fs::remove_file(&missing);
        let mut t = target();
        t.endpoint = Endpoint::Tcp {
            port: None,
            tls_port: Some(5901),
        };
            t.ca_file = Some(missing.clone());
        match t.check() {
            Err(SpiceError::CaFile { path, reason }) => {
                assert_eq!(path, missing.to_string_lossy());
                assert!(!reason.is_empty());
            }
            other => panic!("expected CaFile, got {other:?}"),
        }

        // A valid certificate comes back; the text and the key around it,
        // which the library could stumble over, do not.
        let file = write_file(&format!("a note\n{KEY_PEM}{CERT_PEM}"));
        let mut t = target();
        t.endpoint = Endpoint::Tcp {
            port: None,
            tls_port: Some(5901),
        };
            t.ca_file = Some(file.path().to_path_buf());
        assert_eq!(t.check(), Ok(Some(CERT_PEM.as_bytes().to_vec())));
    }

    #[test]
    fn a_ca_file_without_a_tls_port_is_refused() {
        let mut t = target();
        t.ca_file = Some(PathBuf::from("/ca.pem"));
        assert!(matches!(t.check(), Err(SpiceError::CaFile { .. })));
    }

    // macOS refuses such a file name.
    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn check_ca_file_non_utf8_path() {
        // A file whose name holds invalid UTF-8 bytes: CaFile names the
        // lossy path (plan T4).
        let dir = tempfile::tempdir().expect("temp dir");
        use std::os::unix::ffi::OsStringExt;
        let name = std::ffi::OsString::from_vec(b"bad\xff\xfe-ca.pem".to_vec());
        let path = dir.path().join(name);
        std::fs::write(&path, CERT_PEM).expect("write");
        let mut t = target();
        t.endpoint = Endpoint::Tcp {
            port: None,
            tls_port: Some(5901),
        };
            t.ca_file = Some(path.clone());
        match t.check() {
            Err(SpiceError::CaFile { path: named, reason }) => {
                assert!(named.contains("bad"), "lossy path: {named}");
                assert!(!reason.is_empty());
            }
            other => panic!("expected CaFile, got {other:?}"),
        }
    }

    /// The password text used in the redaction tests; it must never show
    /// up in any `Debug` or `Display` output.
    const SECRET: &str = "s3cr3t-password";

    #[test]
    fn target_debug_hides_password() {
        let t = with_password(SECRET);
        let shown = format!("{t:?}");
        assert!(!shown.contains(SECRET), "password in {shown}");
        assert!(shown.contains("redacted"), "missing redaction: {shown}");
    }

    #[test]
    fn error_display_hides_password() {
        // Every variant, formatted as `Debug` and `Display`, must never
        // carry the password text (INV-3).
        let errors = [
            SpiceError::CannotReachHost {
                host: "guest".to_string(),
                reason: "connection refused".to_string(),
            },
            SpiceError::LoginRefused {
                host: "guest".to_string(),
                reason: "wrong password".to_string(),
            },
            SpiceError::PasswordRequired {
                host: "guest".to_string(),
            },
            SpiceError::UntrustedCertificate {
                host: "guest".to_string(),
            },
            SpiceError::CaFile {
                path: "/tmp/ca.pem".to_string(),
                reason: "no certificate found".to_string(),
            },
            SpiceError::EncryptionRequired {
                host: "guest".to_string(),
            },
            SpiceError::ScreenTooLarge,
            SpiceError::Unsupported("codec".to_string()),
            SpiceError::ConnectionLost {
                host: "guest".to_string(),
            },
            SpiceError::Protocol("no answer from a SPICE server".to_string()),
        ];
        for error in errors {
            let shown = format!("{error:?}");
            assert!(!shown.contains(SECRET), "Debug leaks: {shown}");
            let shown = error.to_string();
            assert!(!shown.contains(SECRET), "Display leaks: {shown}");
            // And the messages are meant for a user: not empty.
            assert!(!shown.is_empty());
        }
    }

    #[test]
    fn picture_error_converts() {
        let large = PictureError::ScreenTooLarge {
            width: 9000,
            height: 100,
        };
        assert_eq!(SpiceError::from(large), SpiceError::ScreenTooLarge);
        let bad = PictureError::BadSurface("width is zero");
        assert_eq!(
            SpiceError::from(bad),
            SpiceError::Protocol("width is zero".to_string())
        );
    }
}