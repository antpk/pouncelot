//! Persistent client identity: a self-signed X.509 client certificate + key
//! pair (generated via moonlight-common-c's `LiGenerateClientKeyPair`), a
//! stable 16-hex-character unique id, and a per-host pinned-certificate store.
//!
//! Layout under the caller-supplied base directory (in production
//! `$XDG_CONFIG_HOME/pouncelot/gamestream/`):
//!
//! ```text
//! <base>/uniqueid                16 hex characters
//! <base>/client.crt              PEM client certificate (0644)
//! <base>/client.key              PEM private key (0600)
//! <base>/hosts/<sanitized>.crt   pinned server certificate (PEM, 0644)
//! ```
//!
//! Loading an existing identity never rewrites its contents. A corrupt or
//! half-present identity is a structured [`IdentityError`]; it is never
//! silently regenerated, since that would invalidate existing pairings.

use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use rand::RngCore;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};

use crate::error::IdentityError;

const UNIQUEID_LEN: usize = 16;
const PUBLIC_MODE: u32 = 0o644;
const KEY_MODE: u32 = 0o600;

/// A loaded-or-created GameStream client identity.
pub struct ClientIdentity {
    base_dir: PathBuf,
    unique_id: String,
    client_cert_pem: Vec<u8>,
    client_key_pem: Vec<u8>,
}

// Hand-written so the private key can never reach a log line.
impl fmt::Debug for ClientIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClientIdentity")
            .field("base_dir", &self.base_dir)
            .field("unique_id", &self.unique_id)
            .field("client_key_pem", &"<redacted>")
            .finish_non_exhaustive()
    }
}

impl ClientIdentity {
    /// Load the identity from `base_dir`, creating whatever is absent: the
    /// unique id, or the certificate and key together.
    ///
    /// A corrupt `uniqueid`, an unparseable certificate or key, or a keypair
    /// with only one of its two files present is [`IdentityError::Corrupt`].
    pub fn load_or_create(base_dir: impl AsRef<Path>) -> Result<Self, IdentityError> {
        let base_dir = base_dir.as_ref().to_path_buf();
        create_dir(&base_dir.join("hosts"))?;

        let unique_id = load_or_create_unique_id(&base_dir)?;
        let (client_cert_pem, client_key_pem) = load_or_create_keypair(&base_dir)?;

        Ok(Self {
            base_dir,
            unique_id,
            client_cert_pem,
            client_key_pem,
        })
    }

    /// The stable unique id sent as `uniqueid` on every request.
    #[must_use]
    pub fn unique_id(&self) -> &str {
        &self.unique_id
    }

    /// The PEM-encoded client certificate.
    #[must_use]
    pub fn client_cert_pem(&self) -> &[u8] {
        &self.client_cert_pem
    }

    /// The PEM-encoded client private key.
    #[must_use]
    pub fn client_key_pem(&self) -> &[u8] {
        &self.client_key_pem
    }

    /// The base directory holding the identity.
    #[must_use]
    pub fn base_dir(&self) -> &Path {
        &self.base_dir
    }

    /// Path of the pinned certificate file for `host`.
    #[must_use]
    pub fn pinned_cert_path(&self, host: &str) -> PathBuf {
        self.base_dir
            .join("hosts")
            .join(format!("{}.crt", sanitize_host(host)))
    }

    /// Load the pinned PEM certificate for `host`, or `Ok(None)` if the host
    /// has no pin. An empty pin file is corrupt, not "unpaired".
    pub fn load_pinned_cert(&self, host: &str) -> Result<Option<Vec<u8>>, IdentityError> {
        let path = self.pinned_cert_path(host);
        match fs::read(&path) {
            Ok(bytes) if bytes.is_empty() => Err(corrupt(&path, "pinned certificate is empty")),
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(source) => Err(IdentityError::ReadFile { path, source }),
        }
    }

    /// Atomically persist `pem` as the pinned certificate for `host`,
    /// replacing any earlier pin.
    pub fn save_pinned_cert(&self, host: &str, pem: &[u8]) -> Result<(), IdentityError> {
        create_dir(&self.base_dir.join("hosts"))?;
        write_file(&self.pinned_cert_path(host), pem, PUBLIC_MODE)
    }

    /// Delete the pinned certificate for `host` (the settings panel's
    /// "Unpair"). Returns `true` when a pin existed and was removed, `false`
    /// when the host had none. The client identity is never touched.
    pub fn forget_host(&self, host: &str) -> Result<bool, IdentityError> {
        let path = self.pinned_cert_path(host);
        match fs::remove_file(&path) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(source) => Err(IdentityError::WriteFile { path, source }),
        }
    }

    /// Generate a 16-byte random AES key for remote input encryption.
    ///
    /// The key is used as `remoteInputAesKey` in the stream configuration
    /// and passed as `rikey` (hex-encoded, 32 characters) to the /launch
    /// and /resume requests.
    #[must_use]
    pub fn generate_rikey() -> [u8; 16] {
        let mut key = [0u8; 16];
        rand::rng().fill_bytes(&mut key);
        key
    }
}

/// Map a host name or address to a filesystem-safe file stem.
///
/// ASCII alphanumerics are kept (lowercased, since host names are
/// case-insensitive). Every other byte becomes `_` followed by its two-digit
/// hex value, so distinct hosts such as `a.b`, `a-b` and `a_b` can never share
/// a pin file.
#[must_use]
pub fn sanitize_host(host: &str) -> String {
    let mut out = String::with_capacity(host.len());
    for b in host.bytes() {
        if b.is_ascii_alphanumeric() {
            out.push(char::from(b.to_ascii_lowercase()));
        } else {
            out.push_str(&format!("_{b:02x}"));
        }
    }
    out
}

fn load_or_create_unique_id(base_dir: &Path) -> Result<String, IdentityError> {
    let path = base_dir.join("uniqueid");
    match fs::read(&path) {
        Ok(bytes) => {
            let text = String::from_utf8(bytes).map_err(|_| corrupt(&path, "not valid UTF-8"))?;
            let id = text.trim();
            if is_valid_unique_id(id) {
                Ok(id.to_owned())
            } else {
                Err(corrupt(&path, "expected 16 hexadecimal characters"))
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let mut bytes = [0u8; UNIQUEID_LEN / 2];
            rand::rng().fill_bytes(&mut bytes);
            let id = hex_encode(&bytes);
            write_file(&path, id.as_bytes(), PUBLIC_MODE)?;
            log::debug!("generated new client unique id");
            Ok(id)
        }
        Err(source) => Err(IdentityError::ReadFile { path, source }),
    }
}

fn load_or_create_keypair(base_dir: &Path) -> Result<(Vec<u8>, Vec<u8>), IdentityError> {
    let cert_path = base_dir.join("client.crt");
    let key_path = base_dir.join("client.key");

    match (exists(&cert_path)?, exists(&key_path)?) {
        (true, true) => {
            let cert = read_file(&cert_path)?;
            CertificateDer::from_pem_slice(&cert)
                .map_err(|e| corrupt(&cert_path, &format!("no usable certificate: {e}")))?;
            let key = read_file(&key_path)?;
            PrivateKeyDer::from_pem_slice(&key)
                .map_err(|e| corrupt(&key_path, &format!("no usable private key: {e}")))?;
            enforce_key_permissions(&key_path)?;
            Ok((cert, key))
        }
        (false, false) => {
            let (cert, key) = generate_keypair()?;
            write_file(&key_path, &key, KEY_MODE)?;
            write_file(&cert_path, &cert, PUBLIC_MODE)?;
            log::debug!("generated new client keypair");
            Ok((cert, key))
        }
        (true, false) => Err(corrupt(&key_path, "missing, but client.crt exists")),
        (false, true) => Err(corrupt(&cert_path, "missing, but client.key exists")),
    }
}

/// Generate a self-signed client keypair with moonlight-common-c's defaults
/// (RSA-4096, 20-year validity). GeForce Experience hosts only pair with
/// RSA-2048 client certificates; Sunshine accepts the default.
fn generate_keypair() -> Result<(Vec<u8>, Vec<u8>), IdentityError> {
    // SAFETY: a null config is documented to select the defaults.
    let raw = unsafe { moonlight_sys::LiGenerateClientKeyPair(std::ptr::null()) };
    if raw.is_null() {
        return Err(IdentityError::Keygen);
    }

    // SAFETY: `raw` is non-null and stays valid until LiFreeClientKeyPair
    // below; non-null PEM fields are NUL-terminated strings. Both are copied
    // into owned buffers before the free.
    let pems = unsafe {
        let pair = &*raw;
        if pair.clientCertPem.is_null() || pair.clientKeyPem.is_null() {
            None
        } else {
            Some((
                std::ffi::CStr::from_ptr(pair.clientCertPem).to_bytes().to_vec(),
                std::ffi::CStr::from_ptr(pair.clientKeyPem).to_bytes().to_vec(),
            ))
        }
    };

    // SAFETY: `raw` came from LiGenerateClientKeyPair and is freed once.
    unsafe { moonlight_sys::LiFreeClientKeyPair(raw) };

    match pems {
        Some((cert, key)) if !cert.is_empty() && !key.is_empty() => Ok((cert, key)),
        _ => Err(IdentityError::Keygen),
    }
}

fn enforce_key_permissions(path: &Path) -> Result<(), IdentityError> {
    let write_error = |source| IdentityError::WriteFile {
        path: path.to_path_buf(),
        source,
    };
    let mode = fs::metadata(path)
        .map_err(|source| IdentityError::ReadFile {
            path: path.to_path_buf(),
            source,
        })?
        .permissions()
        .mode();
    if mode & 0o7777 != KEY_MODE {
        log::warn!("tightening permissions of {} to 0600", path.display());
        fs::set_permissions(path, fs::Permissions::from_mode(KEY_MODE)).map_err(write_error)?;
    }
    Ok(())
}

/// Write `contents` to a sibling temp file with `mode`, then rename it over
/// `path`, so readers see the old file or the new one and never a torn write.
fn write_file(path: &Path, contents: &[u8], mode: u32) -> Result<(), IdentityError> {
    let mut tmp_name = path.as_os_str().to_owned();
    tmp_name.push(format!(".{:016x}.tmp", rand::rng().next_u64()));
    let tmp = PathBuf::from(tmp_name);

    let result = (|| {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&tmp)?;
        file.write_all(contents)?;
        // The mode given to open() is masked by the umask.
        file.set_permissions(fs::Permissions::from_mode(mode))?;
        file.sync_all()?;
        fs::rename(&tmp, path)
    })();

    result.map_err(|source| {
        if let Err(e) = fs::remove_file(&tmp) {
            log::debug!("could not remove {}: {e}", tmp.display());
        }
        IdentityError::WriteFile {
            path: path.to_path_buf(),
            source,
        }
    })
}

fn create_dir(path: &Path) -> Result<(), IdentityError> {
    fs::create_dir_all(path).map_err(|source| IdentityError::CreateDir {
        path: path.to_path_buf(),
        source,
    })
}

fn read_file(path: &Path) -> Result<Vec<u8>, IdentityError> {
    fs::read(path).map_err(|source| IdentityError::ReadFile {
        path: path.to_path_buf(),
        source,
    })
}

fn exists(path: &Path) -> Result<bool, IdentityError> {
    path.try_exists().map_err(|source| IdentityError::ReadFile {
        path: path.to_path_buf(),
        source,
    })
}

fn corrupt(path: &Path, reason: &str) -> IdentityError {
    IdentityError::Corrupt {
        path: path.to_path_buf(),
        reason: reason.to_owned(),
    }
}

fn is_valid_unique_id(s: &str) -> bool {
    s.len() == UNIQUEID_LEN && s.bytes().all(|b| b.is_ascii_hexdigit())
}

pub(crate) fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn mode_of(path: &Path) -> io::Result<u32> {
        Ok(fs::metadata(path)?.permissions().mode() & 0o7777)
    }

    #[test]
    fn create_writes_identity_with_permissions() -> TestResult {
        let dir = tempfile::tempdir()?;
        let base = dir.path().join("gamestream");
        let id = ClientIdentity::load_or_create(&base)?;

        assert!(is_valid_unique_id(id.unique_id()));
        assert_eq!(fs::read_to_string(base.join("uniqueid"))?, id.unique_id());
        assert_eq!(fs::read(base.join("client.crt"))?, id.client_cert_pem());
        assert_eq!(fs::read(base.join("client.key"))?, id.client_key_pem());
        assert_eq!(mode_of(&base.join("client.key"))?, 0o600);
        assert_eq!(mode_of(&base.join("client.crt"))?, 0o644);
        assert!(!format!("{id:?}").contains("PRIVATE KEY"));

        // No temp files left behind.
        let mut names: Vec<_> = fs::read_dir(&base)?
            .map(|e| e.map(|e| e.file_name()))
            .collect::<Result<_, _>>()?;
        names.sort();
        assert_eq!(names, ["client.crt", "client.key", "hosts", "uniqueid"]);
        Ok(())
    }

    #[test]
    fn reload_returns_same_identity_without_rewriting() -> TestResult {
        use std::os::unix::fs::MetadataExt;
        let dir = tempfile::tempdir()?;
        let first = ClientIdentity::load_or_create(dir.path())?;
        let stamp = |name: &str| -> io::Result<(u64, i64, i64)> {
            let m = fs::metadata(dir.path().join(name))?;
            Ok((m.ino(), m.mtime(), m.mtime_nsec()))
        };
        let names = ["uniqueid", "client.crt", "client.key"];
        let before = names.map(|n| stamp(n).ok());

        let second = ClientIdentity::load_or_create(dir.path())?;
        assert_eq!(first.unique_id(), second.unique_id());
        assert_eq!(first.client_cert_pem(), second.client_cert_pem());
        assert_eq!(first.client_key_pem(), second.client_key_pem());
        assert_eq!(before, names.map(|n| stamp(n).ok()));
        Ok(())
    }

    #[test]
    fn reload_tightens_loose_key_permissions() -> TestResult {
        let dir = tempfile::tempdir()?;
        ClientIdentity::load_or_create(dir.path())?;
        let key = dir.path().join("client.key");
        fs::set_permissions(&key, fs::Permissions::from_mode(0o644))?;
        ClientIdentity::load_or_create(dir.path())?;
        assert_eq!(mode_of(&key)?, 0o600);
        Ok(())
    }

    #[test]
    fn corrupt_files_are_errors_and_are_not_replaced() -> TestResult {
        let dir = tempfile::tempdir()?;
        ClientIdentity::load_or_create(dir.path())?;
        for name in ["uniqueid", "client.crt", "client.key"] {
            let path = dir.path().join(name);
            let good = fs::read(&path)?;
            fs::write(&path, b"garbage")?;
            match ClientIdentity::load_or_create(dir.path()) {
                Err(IdentityError::Corrupt { path: p, .. }) => assert_eq!(p, path),
                other => panic!("{name}: expected Corrupt, got {other:?}"),
            }
            assert_eq!(fs::read(&path)?, b"garbage");
            fs::write(&path, good)?;
        }
        Ok(())
    }

    #[test]
    fn half_present_keypair_is_corrupt() -> TestResult {
        for missing in ["client.crt", "client.key"] {
            let dir = tempfile::tempdir()?;
            fs::write(dir.path().join("client.crt"), b"x")?;
            fs::write(dir.path().join("client.key"), b"x")?;
            fs::remove_file(dir.path().join(missing))?;
            assert!(matches!(
                ClientIdentity::load_or_create(dir.path()),
                Err(IdentityError::Corrupt { .. })
            ));
            assert!(!dir.path().join(missing).exists());
        }
        Ok(())
    }

    #[test]
    fn io_failure_is_a_structured_error() -> TestResult {
        let dir = tempfile::tempdir()?;
        let not_a_dir = dir.path().join("file");
        fs::write(&not_a_dir, b"")?;
        assert!(matches!(
            ClientIdentity::load_or_create(&not_a_dir),
            Err(IdentityError::CreateDir { .. })
        ));
        Ok(())
    }

    #[test]
    fn pinned_cert_round_trip() -> TestResult {
        let dir = tempfile::tempdir()?;
        let id = ClientIdentity::load_or_create(dir.path())?;
        let pem = b"-----BEGIN CERTIFICATE-----\nverbatim\n-----END CERTIFICATE-----\n";
        for host in ["sunshine.lan", "fd00::1", "../../etc/passwd", "a/b"] {
            assert_eq!(id.load_pinned_cert(host)?, None);
            id.save_pinned_cert(host, pem)?;
            assert_eq!(id.load_pinned_cert(host)?.as_deref(), Some(&pem[..]));
            assert_eq!(
                id.pinned_cert_path(host).parent(),
                Some(dir.path().join("hosts").as_path())
            );
        }
        fs::write(id.pinned_cert_path("empty"), b"")?;
        assert!(matches!(
            id.load_pinned_cert("empty"),
            Err(IdentityError::Corrupt { .. })
        ));
        Ok(())
    }

    #[test]
    fn forget_host_removes_only_that_pin() -> TestResult {
        let dir = tempfile::tempdir()?;
        let id = ClientIdentity::load_or_create(dir.path())?;
        let pem = b"-----BEGIN CERTIFICATE-----\nx\n-----END CERTIFICATE-----\n";
        id.save_pinned_cert("a.lan", pem)?;
        id.save_pinned_cert("b.lan", pem)?;
        assert!(id.forget_host("a.lan")?);
        assert_eq!(id.load_pinned_cert("a.lan")?, None);
        assert!(id.load_pinned_cert("b.lan")?.is_some());
        // Forgetting twice, or a host that was never paired, is not an error.
        assert!(!id.forget_host("a.lan")?);
        assert!(!id.forget_host("never.lan")?);
        // The client identity survives.
        assert!(dir.path().join("client.crt").exists());
        Ok(())
    }

    #[test]
    fn sanitize_host_is_safe_and_collision_free() {
        assert_eq!(sanitize_host("Host.example.com"), "host_2eexample_2ecom");
        assert_eq!(sanitize_host("fd00::1"), "fd00_3a_3a1");
        assert_eq!(sanitize_host("a/b"), "a_2fb");
        let names: std::collections::HashSet<_> = ["a.b", "a-b", "a_b", "a:b", "a/b", "a_2eb"]
            .into_iter()
            .map(sanitize_host)
            .collect();
        assert_eq!(names.len(), 6);
    }

    #[test]
    fn hex_encode_is_lowercase_and_padded() {
        assert_eq!(hex_encode(&[0x00, 0x0f, 0xab, 0xff]), "000fabff");
    }
}
