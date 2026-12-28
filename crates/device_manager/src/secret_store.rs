//! Per-source passwords for network feed sources (story 9.4).
//!
//! One password per source, keyed by the source's stable id
//! ([`pouncelot_config::ConfigDevice::id`], assigned by `ensure_id()`), in
//! either the system's own store (the default: the freedesktop Secret Service
//! on Linux, Credential Manager on Windows, the login keychain on macOS) or a private file the user chose
//! (`secrets: {store: file}` in `config.yaml`). "Keyring" in the names here
//! means the system's own store, whichever it is.
//!
//! # Blocking (INV-1)
//!
//! Every call here can block: the keyring path is a synchronous D-Bus round
//! trip and may pop an unlock prompt, and the file path is ordinary disk
//! I/O. Nothing on the winit event-loop thread may call into this module;
//! run it on a worker thread and deliver the result back.
//!
//! # Never logs a password (INV-3)
//!
//! [`Password`] redacts itself in `Debug` and `Display` and zeroes its
//! bytes on drop, and no [`SecretError`] variant carries password bytes.
//! The keyring store never falls back to the file store when it fails
//! (E09-REQ-16).
//!
//! Nothing calls this yet: the settings panel and the drivers use it from
//! story 9.2 on.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use pouncelot_config::SecretStoreKind;
use thiserror::Error;
use zeroize::{Zeroize, Zeroizing};

use crate::app_paths;
use crate::private_file::{self, Access};

/// The Secret Service service name of the keyring store.
const KEYRING_SERVICE: &str = app_paths::APP_ID;

/// The label the keyring store puts on its entries, so a Secret Service UI
/// (e.g. KDE Wallet) shows what each entry is.
const KEYRING_LABEL: &str = "Pouncelot source password";

/// What the user knows this system's own password store as, for every text
/// that names it. The config value stays `keyring` on all systems.
pub const SYSTEM_STORE_NAME: &str = store_name_on(cfg!(windows), cfg!(target_os = "macos"));

const fn store_name_on(windows: bool, macos: bool) -> &'static str {
    if windows {
        "Windows Credential Manager"
    } else if macos {
        "Mac keychain"
    } else {
        "keyring"
    }
}

/// The name of a source's entry in Credential Manager, which is also what its
/// window lists. Entries of all programs share one namespace.
fn credential_target(id: &str) -> String {
    format!("{KEYRING_SERVICE}:{id}")
}

/// A password held in memory.
///
/// Redacted in [`fmt::Debug`] and [`fmt::Display`] (INV-3) and zeroed on
/// drop. Deliberately not `Clone`: move it when you must copy it.
pub struct Password {
    bytes: Zeroizing<String>,
}

impl Password {
    /// Wrap `text` as a password; the text is copied into zeroed storage.
    pub fn new(text: &str) -> Self {
        Self {
            bytes: Zeroizing::new(text.to_string()),
        }
    }

    /// The password text. This is the one place the secret leaves the type;
    /// callers must never log the result or put it in an error (INV-3).
    pub fn expose(&self) -> &str {
        &self.bytes
    }
}

impl fmt::Debug for Password {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Password([redacted])")
    }
}

impl fmt::Display for Password {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[redacted]")
    }
}

impl PartialEq for Password {
    fn eq(&self, other: &Self) -> bool {
        self.bytes == other.bytes
    }
}

/// Errors of the password store.
///
/// No variant carries password bytes (INV-3): they name the problem, the
/// path and the reason only.
#[derive(Debug, Error)]
pub enum SecretError {
    /// This system has no store of its own that Pouncelot can use. Unlike
    /// [`SecretError::KeyringUnavailable`] it stays that way, so only saving
    /// reports it: nothing can be stored there to load or remove.
    #[error("Pouncelot cannot use this system's keyring yet; use the private file instead")]
    NoSystemStore,

    /// The system's store could not be reached: no Secret Service provider
    /// answered on the session bus, or this Windows logon session has no
    /// access to saved passwords. The keyring store never falls back to a file
    /// (E09-REQ-16); nothing was written anywhere.
    #[error("{name} unavailable: {reason}", name = SYSTEM_STORE_NAME)]
    KeyringUnavailable { reason: String },

    /// The keyring exists but is locked. Unlock it and try again.
    #[error("{name} is locked; unlock it and try again", name = SYSTEM_STORE_NAME)]
    KeyringLocked,

    /// The Secret Service refused the operation, e.g. the unlock prompt was
    /// dismissed.
    #[error(
        "{name} refused the operation; unlock the {name} and try again",
        name = SYSTEM_STORE_NAME
    )]
    KeyringRefused,

    /// The system's store refused the request in some other way — not
    /// locked, not missing; the library's reason says what it refused
    /// (review J). The reason never carries the password (INV-3).
    #[error("{name} refused the request: {reason}", name = SYSTEM_STORE_NAME)]
    KeyringFailed { reason: String },

    /// The password file could not be read.
    #[error("failed to read the password file {path}")]
    ReadFile {
        path: PathBuf,
        #[source]
        source: io::Error,
    },

    /// The password file could not be written.
    #[error("failed to write the password file {path}")]
    WriteFile {
        path: PathBuf,
        #[source]
        source: io::Error,
    },

    /// The password file exists with permissions wider than 0600. Refused,
    /// never fixed silently.
    #[cfg_attr(
        unix,
        error("password file {path} has permissions {mode:o}, wider than 0600; refusing to use it")
    )]
    #[cfg_attr(
        windows,
        error("other users of this computer can use the password file {path}; refusing to use it")
    )]
    FileMode { path: PathBuf, mode: u32 },

    /// The password file exists but cannot be parsed.
    #[error("corrupt password file {path}: {reason}")]
    Corrupt { path: PathBuf, reason: String },

    /// The password map could not be serialised.
    #[error("cannot serialise the password map: {reason}")]
    Serialise { reason: String },

    /// The machine has no config directory, so the file store has no path.
    #[error("no config directory available for the password file")]
    NoConfigDir,
}

/// Where a source's password is stored.
///
/// [`SecretStoreKind::Keyring`] keeps the password in the freedesktop Secret
/// Service or Windows Credential Manager; [`SecretStoreKind::File`] keeps it in a private 0600 YAML file
/// ([`app_paths::secrets_path`]). The choice is `config.secrets.store`; see
/// [`pouncelot_config::SecretsConfig`].
pub struct SecretStore {
    kind: SecretStoreKind,
    /// Set for [`SecretStoreKind::File`]: resolved from
    /// [`app_paths::secrets_path`] by [`SecretStore::new`].
    file_path: Option<PathBuf>,
    /// The live Secret Service connection for [`SecretStoreKind::Keyring`],
    /// built on the first keyring operation and kept for later ones
    /// (review E).
    keyring: OnceLock<Arc<KeyringStore>>,
    /// Builds the keyring connection on demand. A plain function
    /// pointer so a test can count attempts without D-Bus (review E);
    /// [`connect_keyring`] is the real builder.
    connect: fn() -> Result<Arc<KeyringStore>, SecretError>,
}

impl SecretStore {
    /// The store selected by `kind`.
    ///
    /// The file store resolves its path from [`app_paths::secrets_path`];
    /// `Err(SecretError::NoConfigDir)` when the machine has no config
    /// directory at all. The keyring store connects lazily on the first
    /// keyring operation, so this never fails for it; a connection that
    /// failed is not cached, and a later operation connects again (review
    /// E).
    pub fn new(kind: SecretStoreKind) -> Result<Self, SecretError> {
        match kind {
            SecretStoreKind::Keyring => Ok(Self {
                kind,
                file_path: None,
                keyring: OnceLock::new(),
                connect: connect_keyring,
            }),
            SecretStoreKind::File => {
                let path = app_paths::secrets_path().ok_or(SecretError::NoConfigDir)?;
                Ok(Self {
                    kind,
                    file_path: Some(path),
                    keyring: OnceLock::new(),
                    connect: connect_keyring,
                })
            }
        }
    }

    /// A file store at an explicit path. Tests use this so they never touch
    /// the real config directory.
    #[cfg(test)]
    fn with_file_path(path: PathBuf) -> Self {
        Self {
            kind: SecretStoreKind::File,
            file_path: Some(path),
            keyring: OnceLock::new(),
            connect: connect_keyring,
        }
    }

    /// A keyring store whose connection comes from `connect` — tests count
    /// attempts through it without D-Bus (review E).
    #[cfg(test)]
    fn with_keyring_connect(connect: fn() -> Result<Arc<KeyringStore>, SecretError>) -> Self {
        Self {
            kind: SecretStoreKind::Keyring,
            file_path: None,
            keyring: OnceLock::new(),
            connect,
        }
    }

    /// The kind of this store.
    pub fn kind(&self) -> SecretStoreKind {
        self.kind
    }

    /// Save `password` for the source with id `id`, replacing any previous
    /// password of the same id.
    pub fn save(&self, id: &str, password: &Password) -> Result<(), SecretError> {
        match self.kind {
            SecretStoreKind::Keyring => self.keyring_save(id, password),
            SecretStoreKind::File => {
                let path = self.file_path()?;
                file_save(path, id, password)
            }
        }
    }

    /// The password of the source with id `id`, or `None` when no password
    /// is stored for it.
    pub fn load(&self, id: &str) -> Result<Option<Password>, SecretError> {
        match self.kind {
            SecretStoreKind::Keyring => self.keyring_load(id),
            SecretStoreKind::File => {
                let path = self.file_path()?;
                file_load(path, id)
            }
        }
    }

    /// Remove the password of the source with id `id`. Removing an id that
    /// has no password is not an error.
    pub fn remove(&self, id: &str) -> Result<(), SecretError> {
        match self.kind {
            SecretStoreKind::Keyring => self.keyring_remove(id),
            SecretStoreKind::File => {
                let path = self.file_path()?;
                file_remove(path, id)
            }
        }
    }

    fn file_path(&self) -> Result<&Path, SecretError> {
        self.file_path
            .as_deref()
            .ok_or(SecretError::NoConfigDir)
    }

    /// The Secret Service connection, connecting on the first keyring
    /// operation. A connection that failed is not cached: a later operation
    /// connects again instead of the store staying unavailable until
    /// restart (review E).
    fn keyring_connection(&self) -> Result<Arc<KeyringStore>, SecretError> {
        if let Some(store) = self.keyring.get() {
            return Ok(Arc::clone(store));
        }
        let store = (self.connect)()?;
        // Cache the success only; failures are retried on the next call.
        let _ = self.keyring.set(Arc::clone(&store));
        Ok(store)
    }

    /// The keyring entry for the source with id `id`, in this store's
    /// connection. The entry carries a label so a Secret Service UI (e.g.
    /// KDE Wallet) shows what it is. Credential Manager has no labels; there
    /// the entry's name says it. "Local" keeps it on this computer, across
    /// restarts; the crate's default would roam with a domain account.
    fn keyring_entry(&self, id: &str) -> Result<keyring_core::Entry, SecretError> {
        let store: Arc<keyring_core::CredentialStore> = self.keyring_connection()?;
        let target = credential_target(id);
        let modifiers = if cfg!(windows) {
            HashMap::from([("target", target.as_str()), ("persistence", "Local")])
        } else if cfg!(target_os = "macos") {
            // The keychain shows the service name and takes no label.
            HashMap::new()
        } else {
            HashMap::from([("label", KEYRING_LABEL)])
        };
        keyring_core::Entry::new_in_store_with_modifiers(&store, KEYRING_SERVICE, id, &modifiers)
            .map_err(classify)
    }

    fn keyring_save(&self, id: &str, password: &Password) -> Result<(), SecretError> {
        self.keyring_entry(id)?
            .set_password(password.expose())
            .map_err(classify)
    }

    fn keyring_load(&self, id: &str) -> Result<Option<Password>, SecretError> {
        let entry = match self.keyring_entry(id) {
            Err(SecretError::NoSystemStore) => return Ok(None),
            entry => entry?,
        };
        match entry.get_password() {
            Ok(text) => {
                // The keyring hands the password over as a plain String;
                // hold it in a Zeroizing so it is wiped when dropped
                // (review G).
                let text = Zeroizing::new(text);
                Ok(Some(Password::new(&text)))
            }
            Err(keyring_core::Error::NoEntry) => Ok(None),
            Err(err) => Err(classify(err)),
        }
    }

    fn keyring_remove(&self, id: &str) -> Result<(), SecretError> {
        let entry = match self.keyring_entry(id) {
            Err(SecretError::NoSystemStore) => return Ok(()),
            entry => entry?,
        };
        match entry.delete_credential() {
            Ok(()) => Ok(()),
            // Removing an id that has no password is not an error.
            Err(keyring_core::Error::NoEntry) => Ok(()),
            Err(err) => Err(classify(err)),
        }
    }
}

// ============================================================
// Keyring store
// ============================================================

/// The system's keyring store, built and held by the [`SecretStore`] itself
/// (review E): the Linux Secret Service or Windows Credential Manager.
/// keyring's `v1` feature caches the one-time store connection in a
/// process-wide `LazyLock`, so a
/// keyring that was not running at first use would stay "unavailable" until
/// restart; connecting here keeps a successful connection in the store and
/// lets a later operation connect again after a failure.
type KeyringStore = keyring_core::CredentialStore;

/// Connect to the system keyring — the real connection builder. A failure
/// is an error the caller shows; the store never falls back to a file
/// (E09-REQ-16).
#[cfg(target_os = "linux")]
fn connect_keyring() -> Result<Arc<KeyringStore>, SecretError> {
    let store = zbus_secret_service_keyring_store::Store::new().map_err(classify)?;
    Ok(store)
}

/// Credential Manager needs no connection; this only builds the client.
#[cfg(windows)]
fn connect_keyring() -> Result<Arc<KeyringStore>, SecretError> {
    let store = windows_native_keyring_store::Store::new().map_err(classify)?;
    Ok(store)
}

/// The login keychain. This only builds the client; a keychain that is locked
/// says so on first use.
#[cfg(target_os = "macos")]
fn connect_keyring() -> Result<Arc<KeyringStore>, SecretError> {
    let store = apple_native_keyring_store::keychain::Store::new().map_err(classify)?;
    Ok(store)
}

/// No store of the system's own is supported here.
#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
fn connect_keyring() -> Result<Arc<KeyringStore>, SecretError> {
    Err(SecretError::NoSystemStore)
}

/// Map a keyring error onto a [`SecretError`] that says whether the keyring
/// is missing, locked or refused (E09-REQ-16). The reason text never
/// carries the password (INV-3): keyring's `Display` prints only the
/// problem, and the variants with raw data are wiped here.
fn classify(mut err: keyring_core::Error) -> SecretError {
    match &mut err {
        // These carry what was stored: wipe it.
        keyring_core::Error::BadEncoding(raw) => raw.zeroize(),
        // The wrapped error may carry it too, so its text is not used.
        keyring_core::Error::BadDataFormat(raw, _) => {
            raw.zeroize();
            return SecretError::KeyringFailed {
                reason: "Secret data is malformed".to_string(),
            };
        }
        _ => {}
    }
    match &err {
        // Defensive: entries are always built in the store this module
        // connected to, so "no default store" cannot arise from the paths
        // above; if one ever did, it still means there is no keyring to
        // talk to.
        keyring_core::Error::NoDefaultStore => SecretError::KeyringUnavailable {
            reason: err.to_string(),
        },
        other => classify_source(other),
    }
}

#[cfg(target_os = "linux")]
fn classify_source(err: &keyring_core::Error) -> SecretError {
    // NoStorageAccess and PlatformFailure wrap the underlying
    // secret-service error; downcast it to tell locked from refused (and
    // unavailable) apart.
    let source: &(dyn std::error::Error + Send + Sync) = match err {
        keyring_core::Error::NoStorageAccess(e) => e.as_ref(),
        keyring_core::Error::PlatformFailure(e) => e.as_ref(),
        other => return SecretError::KeyringFailed {
            reason: other.to_string(),
        },
    };
    match source.downcast_ref::<secret_service::Error>() {
        Some(secret_service::Error::Locked) => SecretError::KeyringLocked,
        Some(secret_service::Error::Prompt)
        | Some(secret_service::Error::PromptDisconnected) => SecretError::KeyringRefused,
        // NoResult is what secret-service 5.2 returns when there is no
        // default collection: there is nothing to store in, so the keyring
        // is missing/unusable, not locked (review C). Unavailable: no
        // provider answered on the bus. A transport-level zbus error (the
        // bus or the provider did not answer at all — secret-service maps
        // only some connection failures to Unavailable, missing e.g.
        // zbus::Error::Connection) is the same: the keyring is not there.
        Some(secret_service::Error::NoResult)
        | Some(secret_service::Error::Unavailable)
        | Some(secret_service::Error::Zbus(_)) => SecretError::KeyringUnavailable {
            reason: source.to_string(),
        },
        // Anything else the store wrapped: the keyring refused the request
        // for a reason we do not know (review J).
        _ => SecretError::KeyringFailed {
            reason: source.to_string(),
        },
    }
}

/// The keychain's own answers, by their number in Apple's `SecBase.h`; what is
/// not listed goes through [`classify_plain`].
#[cfg(target_os = "macos")]
fn classify_source(err: &keyring_core::Error) -> SecretError {
    let source = match err {
        keyring_core::Error::NoStorageAccess(e) | keyring_core::Error::PlatformFailure(e) => e,
        other => return classify_plain(other),
    };
    match source.downcast_ref::<security_framework::base::Error>().map(|e| e.code()) {
        // errSecInteractionNotAllowed: locked, and nobody can be asked to
        // unlock it, for example over SSH.
        Some(-25308) => SecretError::KeyringLocked,
        // errSecUserCanceled, errSecAuthFailed.
        Some(-128 | -25293) => SecretError::KeyringRefused,
        _ => classify_plain(err),
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
use classify_plain as classify_source;

/// The mapping for stores whose wrapped errors need no closer look. In
/// Credential Manager "no storage access" means a logon session without saved
/// passwords, such as one opened over SSH.
#[cfg(any(test, not(target_os = "linux")))]
fn classify_plain(err: &keyring_core::Error) -> SecretError {
    match err {
        keyring_core::Error::NoStorageAccess(source) => SecretError::KeyringUnavailable {
            reason: format!("this logon session cannot use saved passwords ({source})"),
        },
        keyring_core::Error::PlatformFailure(source) => SecretError::KeyringFailed {
            reason: source.to_string(),
        },
        other => SecretError::KeyringFailed {
            reason: other.to_string(),
        },
    }
}

// ============================================================
// File store
// ============================================================

/// The `id -> password` map of the file store. An absent file is an empty
/// map; a file whose mode is wider than 0600 is refused (never fixed
/// silently), as is one that cannot be parsed. Passwords are held in
/// `Zeroizing` strings, wiped when the map drops (review G).
fn read_file_map(path: &Path) -> Result<BTreeMap<String, Zeroizing<String>>, SecretError> {
    // "Wider than 0600" means group or other permission bits; a narrower
    // owner-only mode (e.g. 0400) is not wider and stays usable.
    match private_file::mode_others_can_use(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(source) => {
            return Err(SecretError::ReadFile {
                path: path.to_path_buf(),
                source,
            });
        }
        Ok(Some(mode)) => {
            return Err(SecretError::FileMode {
                path: path.to_path_buf(),
                mode,
            });
        }
        Ok(None) => {}
    }
    let text = Zeroizing::new(
        fs::read_to_string(path).map_err(|source| SecretError::ReadFile {
            path: path.to_path_buf(),
            source,
        })?,
    );
    if text.trim().is_empty() {
        return Ok(BTreeMap::new());
    }
    serde_yaml_ng::from_str(&text).map_err(|e| SecretError::Corrupt {
        path: path.to_path_buf(),
        reason: e.to_string(),
    })
}

fn file_save(path: &Path, id: &str, password: &Password) -> Result<(), SecretError> {
    let mut map = read_file_map(path)?;
    map.insert(
        id.to_string(),
        Zeroizing::new(password.expose().to_string()),
    );
    write_file_map(path, &map)
}

fn file_load(path: &Path, id: &str) -> Result<Option<Password>, SecretError> {
    Ok(read_file_map(path)?.get(id).map(|text| Password::new(text)))
}

fn file_remove(path: &Path, id: &str) -> Result<(), SecretError> {
    let mut map = read_file_map(path)?;
    if map.remove(id).is_none() {
        // Removing a missing id is not an error; nothing to rewrite.
        return Ok(());
    }
    write_file_map(path, &map)
}

/// Write the whole map through a sibling temp file and rename it over
/// `path`, so readers see the old file or the new one and never a torn
/// write. Same pattern as the GameStream identity file.
fn write_file_map(
    path: &Path,
    map: &BTreeMap<String, Zeroizing<String>>,
) -> Result<(), SecretError> {
    // The serialised text holds every password in the file: zeroize it
    // when it drops (review G).
    let contents = Zeroizing::new(
        serde_yaml_ng::to_string(map).map_err(|e| SecretError::Serialise {
            reason: e.to_string(),
        })?,
    );
    // The config folder may not exist yet (fresh install, custom
    // `$XDG_CONFIG_HOME`): create it, owner-only, before the first save
    // (review A).
    if let Some(parent) = path.parent() {
        if !parent.exists() {
            private_file::create_private_dir(parent).map_err(|source| SecretError::WriteFile {
                path: path.to_path_buf(),
                source,
            })?;
        }
    }
    private_file::write_whole(path, contents.as_bytes(), Access::Private)
        .map_err(|source| SecretError::WriteFile {
            path: path.to_path_buf(),
            source,
        })
}

// Linux only for now: the file store refuses to work without private files,
// and `$XDG_CONFIG_HOME` keeps these tests away from the real settings only here.
#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use rand::RngCore;
    use std::os::unix::fs::PermissionsExt;
    use tempfile::TempDir;

    /// The config folder the file store creates on a fresh install or a
    /// custom `$XDG_CONFIG_HOME` is owner-only (review A); that is exactly
    /// the mode `private_file::create_private_dir` sets.
    const DIR_MODE: u32 = 0o700;

    /// A unique token so a test can assert the secret text appears nowhere.
    fn secret_token(test: &str) -> String {
        format!("s3cret-{test}-{}-do-not-leak", rand::rng().next_u64())
    }

    fn file_store(dir: &Path) -> SecretStore {
        SecretStore::with_file_path(dir.join("secrets.yaml"))
    }

    fn file_mode(path: &Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & 0o7777
    }

    /// Puts an environment variable back when dropped, even if a test
    /// assertion fails in between (review H).
    struct EnvVarGuard {
        key: &'static str,
        old: Option<std::ffi::OsString>,
    }

    impl EnvVarGuard {
        fn set(key: &'static str, value: impl AsRef<std::ffi::OsStr>) -> Self {
            let old = std::env::var_os(key);
            std::env::set_var(key, value);
            Self { key, old }
        }
    }

    impl Drop for EnvVarGuard {
        fn drop(&mut self) {
            match &self.old {
                Some(value) => std::env::set_var(self.key, value),
                None => std::env::remove_var(self.key),
            }
        }
    }

    /// Point DBUS_SESSION_BUS_ADDRESS at a socket that does not exist, so
    /// the keyring store cannot reach a Secret Service. The returned guard
    /// puts the old value back when the test ends, even after a failed
    /// assertion (review H); hold it for the whole test.
    fn no_keyring_service() -> EnvVarGuard {
        EnvVarGuard::set(
            "DBUS_SESSION_BUS_ADDRESS",
            "unix:path=/nonexistent-pouncelot-secret-store-test",
        )
    }

    // E09-REQ-15, row 1: save then read, file store.
    #[test]
    fn file_store_round_trips_a_password() {
        let dir = TempDir::new().unwrap();
        let store = file_store(dir.path());
        let token = secret_token("roundtrip");
        store
            .save("id-a", &Password::new(&token))
            .expect("save failed");

        // A new store instance over the same file, as after a restart.
        let reopened = file_store(dir.path());
        let loaded = reopened.load("id-a").expect("load failed");
        assert_eq!(loaded.map(|p| p.expose().to_string()), Some(token));
    }

    // Review A: the config folder may not exist yet (fresh install, custom
    // `$XDG_CONFIG_HOME`); the first save creates it, owner-only.
    #[test]
    fn file_store_creates_a_missing_parent_folder() {
        let dir = TempDir::new().unwrap();
        let nested = dir.path().join("config").join(app_paths::APP_DIR);
        let store = SecretStore::with_file_path(nested.join("secrets.yaml"));
        store
            .save("id-a", &Password::new("s3cret"))
            .expect("first save must create the missing folder");

        let meta = fs::metadata(&nested).expect("folder created");
        assert_eq!(
            meta.permissions().mode() & 0o7777,
            DIR_MODE,
            "the config folder is owner-only"
        );
        // And the password round-trips through the new folder.
        assert_eq!(
            store.load("id-a").unwrap().map(|p| p.expose().to_string()),
            Some("s3cret".to_string())
        );
    }

    // E09-REQ-15, row 2: file permissions; whole replacement through a
    // temp file and rename.
    #[test]
    fn file_store_writes_private_and_whole() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("secrets.yaml");
        let store = file_store(dir.path());
        store
            .save("id-a", &Password::new("first"))
            .expect("first save failed");
        assert_eq!(file_mode(&path), 0o600, "file must be owner-only");

        // A second save replaces the whole file; no temp file is left
        // behind next to it.
        store
            .save("id-a", &Password::new("second"))
            .expect("second save failed");
        assert_eq!(file_mode(&path), 0o600);
        let names: Vec<String> = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["secrets.yaml".to_string()], "no temp leftovers");
        let loaded = store.load("id-a").unwrap();
        assert_eq!(loaded.map(|p| p.expose().to_string()), Some("second".to_string()));
    }

    // E09-REQ-15, row 3: missing entry.
    #[test]
    fn file_store_load_of_missing_id_is_none() {
        let dir = TempDir::new().unwrap();
        // No file at all.
        let store = file_store(dir.path());
        assert_eq!(store.load("id-b").expect("load failed"), None);

        // A file that exists but holds no other id.
        store.save("id-a", &Password::new("s3cret")).unwrap();
        assert_eq!(store.load("id-b").expect("load failed"), None);
    }

    // E09-REQ-15, row 4: remove.
    #[test]
    fn file_store_remove_leaves_other_ids() {
        let dir = TempDir::new().unwrap();
        let store = file_store(dir.path());
        store.save("id-a", &Password::new("aaa")).unwrap();
        store.save("id-b", &Password::new("bbb")).unwrap();

        store.remove("id-a").expect("remove failed");
        assert_eq!(store.load("id-a").unwrap(), None);
        assert_eq!(
            store.load("id-b").unwrap().map(|p| p.expose().to_string()),
            Some("bbb".to_string()),
            "other ids must be untouched"
        );

        // Removing a missing id is not an error.
        store.remove("id-a").expect("removing a missing id must not fail");
        store.remove("id-never-saved").expect("removing a missing id must not fail");
    }

    // E09-REQ-15 (design note): a file whose mode is wider than 0600 is
    // refused, never fixed silently.
    #[test]
    fn file_store_refuses_a_wide_mode_file() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("secrets.yaml");
        fs::write(&path, "id-a: s3cret\n").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();

        let store = file_store(dir.path());
        let err = store.load("id-a").expect_err("a 0644 file must be refused");
        assert!(
            matches!(err, SecretError::FileMode { mode: 0o644, .. }),
            "got {err:?}"
        );
        assert!(err.to_string().contains("secrets.yaml"), "names the path: {err}");
        // Never fixed silently: the mode is untouched.
        assert_eq!(file_mode(&path), 0o644);
        // Saving is refused too: it would merge from the untrusted file.
        assert!(matches!(
            store.save("id-b", &Password::new("x")),
            Err(SecretError::FileMode { .. })
        ));
    }

    // E09-REQ-16: no keyring service. Distinct "keyring unavailable"
    // error; no file is written; the error never names the password.
    #[test]
    fn keyring_without_service_is_an_error_and_writes_no_file() {
        // The guards restore the variables when the test ends, even after
        // a failed assertion (review H).
        let _dbus = no_keyring_service();

        // Point XDG_CONFIG_HOME at a scratch dir so the test can prove the
        // keyring path never falls back to a file there.
        let xdg = TempDir::new().unwrap();
        let _xdg = EnvVarGuard::set("XDG_CONFIG_HOME", xdg.path());

        let token = secret_token("nokeyring");
        let store = SecretStore::new(SecretStoreKind::Keyring).expect("new must not fail");
        let err = store
            .save("id-a", &Password::new(&token))
            .expect_err("save without a Secret Service must fail");
        assert!(
            matches!(err, SecretError::KeyringUnavailable { .. }),
            "got {err:?}"
        );
        let msg = err.to_string();
        assert!(
            msg.contains("keyring unavailable"),
            "must say the keyring is unavailable: {msg}"
        );
        assert!(!msg.contains(&token), "error must not leak the password: {msg}");
        // load and remove fail the same way.
        assert!(matches!(
            store.load("id-a"),
            Err(SecretError::KeyringUnavailable { .. })
        ));
        assert!(matches!(
            store.remove("id-a"),
            Err(SecretError::KeyringUnavailable { .. })
        ));

        // No file anywhere: the keyring store never falls back to the file
        // store (E09-REQ-16). The path comes from `app_paths` under the
        // `XDG_CONFIG_HOME` this test sets (review K).
        let secrets =
            app_paths::secrets_path().expect("config dir under the test XDG_CONFIG_HOME");
        assert!(
            secrets.starts_with(xdg.path()),
            "the path must follow XDG_CONFIG_HOME: {}",
            secrets.display()
        );
        assert!(!secrets.exists(), "no fallback file at {}", secrets.display());
    }

    // Review E: a failed keyring connection is not cached — a later call
    // connects again instead of the store staying "unavailable" until
    // restart (keyring's v1 module caches the first result in a
    // process-wide LazyLock; this store does not). The attempt count comes
    // through the connect seam, so no D-Bus is involved.
    #[test]
    fn keyring_connect_is_retried_after_a_failure() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static ATTEMPTS: AtomicUsize = AtomicUsize::new(0);
        fn counting_connect() -> Result<Arc<KeyringStore>, SecretError> {
            ATTEMPTS.fetch_add(1, Ordering::SeqCst);
            Err(SecretError::KeyringUnavailable {
                reason: "no provider (test seam)".to_string(),
            })
        }

        ATTEMPTS.store(0, Ordering::SeqCst);
        let store = SecretStore::with_keyring_connect(counting_connect);
        assert!(matches!(
            store.save("id-a", &Password::new("x")),
            Err(SecretError::KeyringUnavailable { .. })
        ));
        assert_eq!(
            ATTEMPTS.load(Ordering::SeqCst),
            1,
            "the first operation connects"
        );
        assert!(matches!(
            store.load("id-a"),
            Err(SecretError::KeyringUnavailable { .. })
        ));
        assert_eq!(
            ATTEMPTS.load(Ordering::SeqCst),
            2,
            "a failed connection must be retried, not cached process-wide"
        );
        assert!(matches!(
            store.remove("id-a"),
            Err(SecretError::KeyringUnavailable { .. })
        ));
        assert_eq!(
            ATTEMPTS.load(Ordering::SeqCst),
            3,
            "every later operation retries too"
        );
    }

    // INV-3, row 8: Debug and Display of the password type and of every
    // error carry no password text.
    #[test]
    fn password_and_errors_never_carry_the_secret() {
        let token = secret_token("redaction");
        let password = Password::new(&token);
        let debug = format!("{password:?}");
        let display = format!("{password}");
        assert!(!debug.contains(&token), "Debug leaked: {debug}");
        assert!(!display.contains(&token), "Display leaked: {display}");

        // Every error variant's Debug and Display, with a password in play.
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("secrets.yaml");
        fs::write(&path, "not: [valid: yaml\n").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        let store = file_store(dir.path());
        // FileMode: the file above is 0644.
        let file_mode_err = store.load("id-a").expect_err("wide mode must fail");
        // Corrupt: reached by fixing the mode.
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        let corrupt_err = store.load("id-a").expect_err("corrupt file must fail");
        let errors = vec![
            file_mode_err,
            corrupt_err,
            // NoConfigDir: a file store with no path.
            SecretStore {
                kind: SecretStoreKind::File,
                file_path: None,
                keyring: OnceLock::new(),
                connect: connect_keyring,
            }
            .load("id-a")
            .expect_err("no path must fail"),
            // KeyringUnavailable: no Secret Service.
            {
                let _dbus = no_keyring_service();
                SecretStore::new(SecretStoreKind::Keyring)
                    .unwrap()
                    .save("id-a", &password)
                    .expect_err("no keyring must fail")
            },
            // The remaining variants, constructed directly: none of them
            // has anywhere to put a password.
            SecretError::NoSystemStore,
            SecretError::KeyringLocked,
            SecretError::KeyringRefused,
            SecretError::KeyringFailed {
                reason: "bus error".to_string(),
            },
            SecretError::ReadFile {
                path: path.clone(),
                source: io::Error::other("read failed"),
            },
            SecretError::WriteFile {
                path: path.clone(),
                source: io::Error::other("write failed"),
            },
            SecretError::Serialise {
                reason: "bad map".to_string(),
            },
        ];
        for err in &errors {
            let debug = format!("{err:?}");
            let display = format!("{err}");
            assert!(!debug.contains(&token), "error Debug leaked: {debug}");
            assert!(!display.contains(&token), "error Display leaked: {display}");
        }
    }

    // Review I: the locked/refused/unavailable mapping of the wrapped
    // secret-service errors, with constructed values (no D-Bus involved).
    #[test]
    fn classify_source_maps_secret_service_errors() {
        let wrapped = |err: secret_service::Error| {
            keyring_core::Error::NoStorageAccess(Box::new(err))
        };
        assert!(matches!(
            classify_source(&wrapped(secret_service::Error::Locked)),
            SecretError::KeyringLocked
        ));
        assert!(matches!(
            classify_source(&wrapped(secret_service::Error::Prompt)),
            SecretError::KeyringRefused
        ));
        assert!(matches!(
            classify_source(&wrapped(secret_service::Error::PromptDisconnected)),
            SecretError::KeyringRefused
        ));
        // Review C: NoResult means there is no default collection — a
        // missing/unusable keyring, not a locked one.
        assert!(matches!(
            classify_source(&wrapped(secret_service::Error::NoResult)),
            SecretError::KeyringUnavailable { .. }
        ));
        assert!(matches!(
            classify_source(&wrapped(secret_service::Error::Unavailable)),
            SecretError::KeyringUnavailable { .. }
        ));
        // PlatformFailure wraps the same way.
        assert!(matches!(
            classify_source(&keyring_core::Error::PlatformFailure(Box::new(
                secret_service::Error::Locked
            ))),
            SecretError::KeyringLocked
        ));
        // A wrapped error that is not a secret-service error: "refused",
        // keeping the library's reason (review J).
        match classify_source(&keyring_core::Error::PlatformFailure(Box::new(io::Error::other(
            "boom",
        )))) {
            SecretError::KeyringFailed { reason } => {
                assert!(reason.contains("boom"), "reason kept: {reason}");
            }
            err => panic!("expected KeyringFailed, got {err:?}"),
        }
    }

    // E09-REQ-14, row 9: rename. The store is keyed by the source id only,
    // so a renamed source whose id is unchanged still finds its password.
    #[test]
    fn password_found_by_id_after_rename() {
        let dir = TempDir::new().unwrap();
        let token = secret_token("rename");
        let store = file_store(dir.path());
        store.save("id-a", &Password::new(&token)).unwrap();

        // The rename itself happens in the config (the name field); the id
        // does not change. A fresh store over the same file must still find
        // the password by id.
        let reopened = file_store(dir.path());
        let loaded = reopened.load("id-a").expect("load failed");
        assert_eq!(loaded.map(|p| p.expose().to_string()), Some(token));
        // And no other id finds anything.
        assert_eq!(reopened.load("id-old-name").unwrap(), None);
    }

    /// Saves, reads and removes one throwaway entry in the real keyring.
    /// Run it on a desktop with an unlocked Secret Service:
    ///
    /// ```text
    /// cargo test -p device_manager real_keyring_round_trip -- --ignored
    /// ```
    ///
    /// While the entry exists it shows up under "pouncelot" in KDE Wallet.
    /// It never runs in CI or in the normal test suite, and it must run
    /// alone: the keyring store initialisation is a one-time, process-wide
    /// thing, so a test run that mixes it with the fake-bus tests above
    /// would poison the result.
    #[test]
    #[ignore]
    fn real_keyring_round_trip() {
        let store = SecretStore::new(SecretStoreKind::Keyring).expect("keyring store");
        let id = format!("pouncelot-story-9-4-test-{:016x}", rand::rng().next_u64());
        let token = secret_token("real-keyring");

        store.save(&id, &Password::new(&token)).expect("real save");
        let loaded = store.load(&id).expect("real load");
        assert_eq!(loaded.map(|p| p.expose().to_string()), Some(token));
        store.remove(&id).expect("real remove");
        assert_eq!(store.load(&id).expect("real load after remove"), None);
    }
}

/// What holds on every system. Nothing here reaches a real store.
#[cfg(test)]
mod common_tests {
    use super::*;

    fn store_without_system_store() -> SecretStore {
        SecretStore::with_keyring_connect(|| Err(SecretError::NoSystemStore))
    }

    #[test]
    fn without_a_system_store_only_saving_fails() {
        let store = store_without_system_store();
        assert_eq!(store.load("id-a").expect("nothing is stored there"), None);
        store.remove("id-a").expect("there is nothing to remove");
        let err = store
            .save("id-a", &Password::new("s3cret"))
            .expect_err("a save has nowhere to go");
        assert!(matches!(err, SecretError::NoSystemStore), "got {err:?}");
        assert!(err.to_string().contains("private file"), "names the way out: {err}");
    }

    #[test]
    fn a_failing_system_store_is_still_an_error() {
        let store = SecretStore::with_keyring_connect(|| Err(SecretError::KeyringLocked));
        assert!(matches!(store.load("id-a"), Err(SecretError::KeyringLocked)));
        assert!(matches!(store.remove("id-a"), Err(SecretError::KeyringLocked)));
    }

    #[test]
    fn texts_name_the_store_of_the_system() {
        assert_eq!(store_name_on(false, false), "keyring");
        assert_eq!(store_name_on(true, false), "Windows Credential Manager");
        assert_eq!(store_name_on(false, true), "Mac keychain");
        let name = SYSTEM_STORE_NAME;
        let reason = || "why".to_string();
        for (err, text) in [
            (
                SecretError::KeyringUnavailable { reason: reason() },
                format!("{name} unavailable: why"),
            ),
            (
                SecretError::KeyringLocked,
                format!("{name} is locked; unlock it and try again"),
            ),
            (
                SecretError::KeyringRefused,
                format!("{name} refused the operation; unlock the {name} and try again"),
            ),
            (
                SecretError::KeyringFailed { reason: reason() },
                format!("{name} refused the request: why"),
            ),
        ] {
            assert_eq!(err.to_string(), text);
        }
    }

    #[test]
    fn credential_targets_are_ours_and_differ_per_source() {
        assert_eq!(credential_target("id-a"), "pouncelot:id-a");
        assert_ne!(credential_target("id-a"), credential_target("id-b"));
    }

    #[test]
    fn plain_errors_map_to_unavailable_or_refused() {
        use keyring_core::Error as E;
        let source = || Box::new(io::Error::other("boom"));
        assert!(matches!(
            classify_plain(&E::NoStorageAccess(source())),
            SecretError::KeyringUnavailable { reason } if reason.contains("boom")
        ));
        assert!(matches!(
            classify_plain(&E::PlatformFailure(source())),
            SecretError::KeyringFailed { reason } if reason == "boom"
        ));
        assert!(matches!(
            classify_plain(&E::TooLong("password".to_string(), 2560)),
            SecretError::KeyringFailed { reason } if reason.contains("2560")
        ));
    }

    // INV-3: these library errors carry the stored bytes.
    #[test]
    fn errors_with_stored_data_lose_it() {
        use keyring_core::Error as E;
        let raw = || b"s3cret".to_vec();
        for err in [
            E::BadEncoding(raw()),
            E::BadDataFormat(raw(), Box::new(io::Error::other("s3cret"))),
        ] {
            let err = classify(err);
            assert!(matches!(err, SecretError::KeyringFailed { .. }), "got {err:?}");
            let texts = format!("{err} {err:?}");
            assert!(!texts.contains("s3cret"), "leaked: {texts}");
            assert!(!texts.contains("115, 51"), "leaked as bytes: {texts}");
        }
    }
}

/// The real Credential Manager, only ever under a random id no source has.
#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;
    use rand::RngCore;

    /// Removes its entry when dropped, also after a failed assertion.
    struct TestEntry {
        store: SecretStore,
        id: String,
    }

    impl TestEntry {
        fn new() -> Self {
            Self {
                store: SecretStore::new(SecretStoreKind::Keyring).expect("store"),
                // Source ids are 32 hex digits.
                id: format!("test-only-{:016x}", rand::rng().next_u64()),
            }
        }

        fn save(&self, text: &str) {
            // Fails with "logon session" when the tests run over SSH with a key.
            self.store.save(&self.id, &Password::new(text)).expect("save");
        }

        /// Whether `text` is what is stored; never prints either.
        fn holds(&self, text: &str) -> bool {
            self.store.load(&self.id).expect("load") == Some(Password::new(text))
        }
    }

    impl Drop for TestEntry {
        fn drop(&mut self) {
            let _ = self.store.remove(&self.id);
        }
    }

    #[test]
    fn credential_manager_round_trip() {
        let entry = TestEntry::new();
        assert!(entry.store.load(&entry.id).expect("load of a missing id").is_none());

        entry.save("first");
        assert!(entry.holds("first"));
        // Non-ASCII, with a character outside the 16-bit range.
        entry.save("pässwörd-密码-🐈");
        assert!(entry.holds("pässwörd-密码-🐈"), "a second save replaces the first");
        // A new store, as after a restart.
        let reopened = SecretStore::new(SecretStoreKind::Keyring).expect("store");
        assert!(reopened.load(&entry.id).expect("load").is_some());

        let attributes = entry
            .store
            .keyring_entry(&entry.id)
            .expect("entry")
            .get_attributes()
            .expect("attributes");
        assert_eq!(attributes["target_name"], credential_target(&entry.id));
        assert_eq!(attributes["persistence"], "Local", "kept, and only on this computer");

        entry.store.remove(&entry.id).expect("remove");
        assert!(entry.store.load(&entry.id).expect("load after remove").is_none());
        entry.store.remove(&entry.id).expect("removing a missing id is no error");
    }

    #[test]
    fn a_password_that_is_too_long_is_refused_without_naming_it() {
        let entry = TestEntry::new();
        let long = "s3cret".repeat(500);
        let err = entry
            .store
            .save(&entry.id, &Password::new(&long))
            .expect_err("over the 2560 bytes of Credential Manager");
        assert!(matches!(err, SecretError::KeyringFailed { .. }));
        assert!(!format!("{err} {err:?}").contains("s3cret"));
    }
}

#[cfg(all(test, target_os = "macos"))]
mod macos_tests {
    use super::*;
    use rand::RngCore;

    /// Writes one entry to the real login keychain and removes it, so it runs
    /// only when asked for, at the Mac's own screen: over SSH the keychain is
    /// locked. Run with `-- --ignored keychain_round_trip`.
    #[test]
    #[ignore = "uses the real login keychain"]
    fn keychain_round_trip() {
        let store = SecretStore::new(SecretStoreKind::Keyring).expect("store");
        let id = format!("test-only-{:016x}", rand::rng().next_u64());
        assert!(store.load(&id).expect("load of a missing id").is_none());
        let saved = store
            .save(&id, &Password::new("first"))
            .and_then(|()| store.save(&id, &Password::new("pässwörd-🐈")));
        let loaded = store.load(&id);
        let removed = store.remove(&id);
        saved.expect("save");
        assert!(loaded.expect("load") == Some(Password::new("pässwörd-🐈")));
        removed.expect("remove");
        assert!(store.load(&id).expect("load after remove").is_none());
        store.remove(&id).expect("nothing left to remove");
    }

    #[test]
    fn a_locked_keychain_and_a_refusal_are_told_apart() {
        use keyring_core::Error as E;
        let error = |code| {
            classify(E::PlatformFailure(Box::new(security_framework::base::Error::from_code(code))))
        };
        assert!(matches!(error(-25308), SecretError::KeyringLocked));
        assert!(matches!(error(-128), SecretError::KeyringRefused));
        assert!(matches!(error(-25293), SecretError::KeyringRefused));
        assert!(matches!(error(-50), SecretError::KeyringFailed { .. }));
    }
}
