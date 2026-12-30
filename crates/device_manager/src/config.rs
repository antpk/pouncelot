//! Device Manager Configuration Module
//!
//! Re-exports all config type definitions from the canonical `pouncelot_config` crate,
//! and provides YAML loading/parsing utilities unique to device_manager.
//!
//! ## Type Ownership
//!
//! All config struct/enum types (AppConfig, WindowConfig, PipelineConfig, etc.) are defined
//! in [`pouncelot_config`] and re-exported here for backward compatibility. Code using
//! `device_manager::config::*` continues to work without changes.
//!
//! ## Utilities
//!
//! This module owns:
//! - [`load_config`] / [`load_default_config`] — YAML config loading
//! - [`save_state`] / [`load_state`] — state persistence
//! - [`ConfigError`] — error types for config operations
//! - Path resolution and directory management utilities

// Re-export ALL config type definitions from the canonical crate.
pub use pouncelot_config::*;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub use crate::app_paths::{
    default_config_dir, default_config_path, default_state_path, DEFAULT_CONFIG_PATH,
    DEFAULT_STATE_PATH,
};

/// Resolve a path that may start with ~ to the full path.
pub fn resolve_config_path(path: &str) -> PathBuf {
    if path.starts_with("~/") {
        if let Some(home) = dirs::home_dir() {
            let remainder = &path[2..];
            return home.join(remainder);
        }
    }
    PathBuf::from(path)
}

/// Ensure the config directory exists.
pub fn ensure_config_dir(path: &std::path::Path) -> Result<(), std::io::Error> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    Ok(())
}

// ============================================================
// Error types (unique to device_manager — not in pouncelot_config)
// ============================================================

/// Errors that can occur during configuration loading and validation.
#[derive(Debug, Clone)]
pub enum ConfigError {
    FileNotFound(PathBuf),
    IoError(String),
    ParseError(String),
    ValidationError(Vec<String>),
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ConfigError::FileNotFound(path) => write!(f, "Config file not found: {}", path.display()),
            ConfigError::IoError(e) => write!(f, "I/O error reading config: {}", e),
            ConfigError::ParseError(e) => write!(f, "YAML parse error: {}", e),
            ConfigError::ValidationError(errors) => {
                write!(f, "Validation errors:")?;
                for err in errors {
                    write!(f, "\n  - {}", err)?;
                }
                Ok(())
            }
        }
    }
}

impl std::error::Error for ConfigError {}

impl From<std::io::Error> for ConfigError {
    fn from(e: std::io::Error) -> Self {
        ConfigError::IoError(e.to_string())
    }
}

// ============================================================
// YAML loading (uses pouncelot_config types)
// ============================================================

/// Load the unified application config from a YAML file.
pub fn load_config(path: &str) -> Result<AppConfig, ConfigError> {
    let resolved = resolve_config_path(path);

    if !resolved.exists() {
        return Err(ConfigError::FileNotFound(resolved));
    }

    let content = std::fs::read_to_string(&resolved)
        .map_err(|e| ConfigError::IoError(e.to_string()))?;

    let config: AppConfig = serde_yaml_ng::from_str(&content)
        .map_err(|e| ConfigError::ParseError(e.to_string()))?;

    // Validate pipeline config bounds
    if let Err(errors) = config.pipeline.validate() {
        return Err(ConfigError::ValidationError(errors));
    }

    // Validate audio config bounds (non-fatal — audio is optional)
    if let Err(errors) = config.audio.validate() {
        log::warn!("Audio config validation warnings: {}", errors.join(", "));
    }

    // Validate KVM config per-device (non-fatal — KVM is optional)
    for device in &config.devices {
        if let Some(ref kvm) = device.kvm {
            if let Err(errors) = kvm.validate() {
                log::warn!(
                    "KVM config validation warnings for '{}' (serial_port={:?}): {}",
                    device.name,
                    device.kvm.as_ref().and_then(|k| k.serial_port.as_deref()),
                    errors.join(", ")
                );
            }
        }
    }

    // Validate feed source per device (fatal — a device with no usable source
    // is unusable): exactly one of a non-empty `by_id` (V4L2 capture card),
    // a `gamestream` block (network feed), a `vnc` block (VNC feed) or a
    // `spice` block (SPICE feed) must be present (E09-REQ-05).
    for device in &config.devices {
        let has_by_id = !device.by_id.trim().is_empty();
        let has_gamestream = device.gamestream.is_some();
        let has_vnc = device.vnc.is_some();
        let has_spice = device.spice.is_some();
        let has_rdp = device.rdp.is_some();
        let source_count = usize::from(has_by_id)
            + usize::from(has_gamestream)
            + usize::from(has_vnc)
            + usize::from(has_spice)
            + usize::from(has_rdp);

        if source_count > 1 {
            return Err(ConfigError::ValidationError(vec![format!(
                "device '{}': specify exactly one feed source — by_id (V4L2 capture card), gamestream (network feed), vnc, spice or rdp — not more than one",
                device.name
            )]));
        }
        if source_count == 0 {
            // E09-REQ-04: when the device carries keys this version does not
            // know, name them — such a setting is the likely reason the feed
            // source is missing.
            let message = if device.unknown.is_empty() {
                format!(
                    "device '{}': missing feed source — set by_id (V4L2 capture card), a gamestream, vnc, spice or rdp block",
                    device.name
                )
            } else {
                format!(
                    "device '{}': unrecognised setting{} {} — this version of Pouncelot supports by_id (capture card), gamestream, vnc, spice or rdp",
                    device.name,
                    if device.unknown.len() == 1 { "" } else { "s" },
                    format_unknown_keys(device.unknown.keys()),
                )
            };
            return Err(ConfigError::ValidationError(vec![message]));
        }
        if let Some(ref gamestream) = device.gamestream {
            if let Err(errors) = gamestream.validate() {
                return Err(ConfigError::ValidationError(vec![format!(
                    "device '{}': invalid gamestream config: {}",
                    device.name,
                    errors.join(", ")
                )]));
            }
        }
        if let Some(ref vnc) = device.vnc {
            if let Err(errors) = vnc.validate() {
                return Err(ConfigError::ValidationError(vec![format!(
                    "device '{}': invalid vnc config: {}",
                    device.name,
                    errors.join(", ")
                )]));
            }
        }
        if let Some(ref spice) = device.spice {
            if let Err(errors) = spice.validate() {
                return Err(ConfigError::ValidationError(vec![format!(
                    "device '{}': invalid spice config: {}",
                    device.name,
                    errors.join(", ")
                )]));
            }
        }
        if let Some(ref rdp) = device.rdp {
            if let Err(errors) = rdp.validate() {
                return Err(ConfigError::ValidationError(vec![format!(
                    "device '{}': invalid rdp config: {}",
                    device.name,
                    errors.join(", ")
                )]));
            }
        }
        // E09-REQ-20: a known source plus unrecognised keys loads fine —
        // warn once per device, naming the keys. The keys are kept and
        // written back on save by `ConfigDevice::unknown`.
        if !device.unknown.is_empty() {
            log::warn!(
                "device '{}': unrecognised config key{} {} ignored by this version of Pouncelot",
                device.name,
                if device.unknown.len() == 1 { "" } else { "s" },
                format_unknown_keys(device.unknown.keys()),
            );
        }
    }

    // Optional: warn if device paths don't exist (skip network feeds —
    // gamestream, vnc and spice devices have no local V4L2 path)
    for device in &config.devices {
        if !device.caps().local_device {
            continue;
        }
        if !std::path::PathBuf::from(&device.by_id).exists() {
            log::warn!(
                "Device path does not exist: {} (device: {})",
                device.by_id,
                device.name
            );
        }
    }

    Ok(config)
}

/// Load the unified app config from the default path.
pub fn load_default_config() -> Result<AppConfig, ConfigError> {
    let path = default_config_path();
    ensure_config_dir(&path)?;
    load_config(path.to_str().unwrap_or(DEFAULT_CONFIG_PATH))
}

// ============================================================
// State persistence
// ============================================================

/// Load the last active feed from the state file.
pub fn load_state(path: &str) -> Option<usize> {
    let resolved = resolve_config_path(path);

    if !resolved.exists() {
        return None;
    }

    let content = std::fs::read_to_string(&resolved).ok()?;
    let state: State = serde_yaml_ng::from_str(&content).ok()?;
    state.active_feed
}

/// Save the current active feed to the state file.
pub fn save_state(path: &str, active_feed: usize) -> Result<(), ConfigError> {
    let resolved = resolve_config_path(path);

    if let Some(dir) = resolved.parent() {
        std::fs::create_dir_all(dir).map_err(|e| ConfigError::IoError(e.to_string()))?;
    }

    let state = State {
        active_feed: Some(active_feed),
    };

    let yaml = serde_yaml_ng::to_string(&state)
        .map_err(|e| ConfigError::ParseError(e.to_string()))?;

    // Never an empty file in between: read then, the last feed is forgotten.
    crate::private_file::write_whole(&resolved, yaml.as_bytes(), crate::private_file::Access::Public)
        .map_err(|e| ConfigError::IoError(e.to_string()))
}

// ============================================================
// Config saving (epic 8 story 0: in-app configuration)
// ============================================================

/// Errors that can occur while saving a config via [`save_config`].
#[derive(Debug, Clone)]
pub enum SaveError {
    /// The config failed [`AppConfig::validate_all`]; nothing was written.
    Invalid(Vec<FieldError>),
    /// Serialization or a filesystem operation failed; the original file is
    /// left untouched.
    Io(String),
    /// The file was written, but re-loading it via [`load_config`] failed —
    /// the new file may be unusable.
    RoundTrip(String),
}

impl std::fmt::Display for SaveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SaveError::Invalid(errors) => {
                write!(f, "config is invalid ({} problem(s)):", errors.len())?;
                for err in errors {
                    write!(f, "\n  - {}: {}", err.path, err.message)?;
                }
                Ok(())
            }
            SaveError::Io(e) => write!(f, "I/O error writing config: {}", e),
            SaveError::RoundTrip(e) => {
                write!(f, "re-loaded config failed to parse/validate: {}", e)
            }
        }
    }
}

impl std::error::Error for SaveError {}

/// Sibling path of `path` with `suffix` appended to the file name
/// (`config.yaml` + `.orig` → `config.yaml.orig`).
fn sibling_with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_else(|| std::ffi::OsString::from("config"));
    name.push(suffix);
    path.with_file_name(name)
}

/// Save `cfg` to `path` atomically, with validation, backups and a
/// round-trip check.
///
/// Steps:
/// 1. [`AppConfig::validate_all`] — a non-empty error list fails with
///    [`SaveError::Invalid`] and nothing is written.
/// 2. Serialize with `serde_yaml_ng::to_string` — a serialization failure
///    fails with [`SaveError::Io`] before the filesystem is touched.
/// 3. If `path` exists, back it up: when `<name>.orig` does not exist yet
///    (first save) copy the current file there — preserving the hand-written
///    original; otherwise copy the current file to `<name>.bak` (overwritten).
/// 4. Write `<name>.tmp`, `sync_all`, then `rename` over `path` (atomic).
///    A failure here leaves the original file untouched.
/// 5. Re-load the written file via [`load_config`]; a failure restores the
///    previous content and returns [`SaveError::RoundTrip`].
pub fn save_config(path: &Path, cfg: &AppConfig) -> Result<(), SaveError> {
    // 1. Validate first — an invalid config must never reach disk.
    let errors = cfg.validate_all();
    if !errors.is_empty() {
        return Err(SaveError::Invalid(errors));
    }

    // 2. Serialize before touching the filesystem: if serialization fails,
    //    the original file is untouched.
    let yaml =
        serde_yaml_ng::to_string(cfg).map_err(|e| SaveError::Io(e.to_string()))?;

    write_verified(path, &yaml)
}

/// Back up the current file, atomically replace it with `yaml`, then
/// round-trip load it. If the round-trip fails the previous content is
/// restored (or the file removed when there was none) and
/// [`SaveError::RoundTrip`] is returned, so a bad file never stays live.
pub(crate) fn write_verified(path: &Path, yaml: &str) -> Result<(), SaveError> {
    // Previous content, held in memory for the rollback.
    let previous = if path.exists() {
        Some(std::fs::read(path).map_err(|e| {
            SaveError::Io(format!("read {} failed: {}", path.display(), e))
        })?)
    } else {
        None
    };

    // 3. Back up the current file, if any.
    if path.exists() {
        let first_backup = sibling_with_suffix(path, ".orig");
        let target = if first_backup.exists() {
            sibling_with_suffix(path, ".bak")
        } else {
            first_backup
        };
        std::fs::copy(path, &target).map_err(|e| {
            SaveError::Io(format!("backup to {} failed: {}", target.display(), e))
        })?;
    }

    // 4. Atomic write: tmp file, fsync, rename over the target. If any step
    //    fails the original file is still untouched.
    let tmp = sibling_with_suffix(path, ".tmp");
    if let Err(e) = write_atomic(path, &tmp, yaml.as_bytes()) {
        // Best effort: don't leave a stray .tmp next to the config.
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }

    // 5. Round-trip: re-load what was just written.
    let round_trip = match path.to_str() {
        Some(path_str) => load_config(path_str).map(|_| ()).map_err(|e| e.to_string()),
        None => Err("config path is not valid UTF-8".to_string()),
    };
    if let Err(message) = round_trip {
        let restored = match &previous {
            Some(bytes) => write_atomic(path, &tmp, bytes),
            None => std::fs::remove_file(path).map_err(|e| SaveError::Io(e.to_string())),
        };
        if let Err(e) = restored {
            let _ = std::fs::remove_file(&tmp);
            return Err(SaveError::RoundTrip(format!(
                "{message}; restoring the previous config failed: {e}"
            )));
        }
        return Err(SaveError::RoundTrip(message));
    }

    Ok(())
}

fn write_atomic(path: &Path, tmp: &Path, bytes: &[u8]) -> Result<(), SaveError> {
    let mut file = std::fs::File::create(tmp)
        .map_err(|e| SaveError::Io(format!("create {} failed: {}", tmp.display(), e)))?;
    file.write_all(bytes)
        .map_err(|e| SaveError::Io(format!("write {} failed: {}", tmp.display(), e)))?;
    file.sync_all()
        .map_err(|e| SaveError::Io(format!("sync {} failed: {}", tmp.display(), e)))?;
    std::fs::rename(tmp, path).map_err(|e| {
        SaveError::Io(format!("rename {} -> {} failed: {}", tmp.display(), path.display(), e))
    })
}

/// Map a previously active feed (identified by its name) to its index in a
/// new list of enabled source names.
///
/// Returns `None` when `active` is `None`, out of range for `old_names`, or
/// when the name no longer appears in `new_names` — a rename counts as a
/// removal, so the caller must re-pick a feed instead of keeping a stale
/// index.
///
/// Indices are positions in the enabled-source lists (disabled devices are
/// dropped by the caller), not indices into `AppConfig::devices`.
pub fn remap_active_feed(
    old_names: &[String],
    new_names: &[String],
    active: Option<usize>,
) -> Option<usize> {
    let idx = active?;
    let name = old_names.get(idx)?;
    new_names.iter().position(|n| n == name)
}

/// Move the per-device audio settings of a renamed device so settings follow
/// the device across a rename. No-op when `old` has no entry.
pub fn rename_audio_key(cfg: &mut AppConfig, old: &str, new: &str) {
    if let Some(settings) = cfg.audio.per_device.remove(old) {
        cfg.audio.per_device.insert(new.to_string(), settings);
    }
}

/// A snapshot of a config file, used to detect external edits (e.g. the user
/// hand-editing `config.yaml` while the app is running).
#[derive(Debug, Clone, PartialEq)]
pub struct ConfigFingerprint {
    mtime: Option<SystemTime>,
    hash: u64,
}

/// Fingerprint the current contents of `path`. A missing file fingerprints
/// as `{ mtime: None, hash: 0 }`.
pub fn fingerprint(path: &Path) -> ConfigFingerprint {
    let mtime = std::fs::metadata(path).ok().and_then(|m| m.modified().ok());
    let hash = std::fs::read(path)
        .map(|bytes| {
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            std::hash::Hasher::write(&mut hasher, &bytes);
            std::hash::Hasher::finish(&mut hasher)
        })
        .unwrap_or(0);
    ConfigFingerprint { mtime, hash }
}

/// True when `path` differs from `snapshot`: missing file, changed mtime, or
/// changed contents (an in-place edit that leaves mtime untouched is still
/// caught by the content hash).
pub fn changed_since(path: &Path, snapshot: &ConfigFingerprint) -> bool {
    let current = fingerprint(path);
    current.mtime != snapshot.mtime || current.hash != snapshot.hash
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::DeviceRegistry;
    use std::io::Write;

    /// The shipped sample, compiled in: the tests may run on another computer.
    const SAMPLE: &str = include_str!("../../../assets/sample_config.yaml");

    fn write_config(dir: &tempfile::TempDir, yaml: &str) -> String {
        let path = dir.path().join("config.yaml");
        let mut file = std::fs::File::create(&path).expect("create temp config");
        file.write_all(yaml.as_bytes()).expect("write temp config");
        path.to_str().expect("temp config path").to_string()
    }

    fn expect_validation_error(err: ConfigError, device_name: &str) {
        match err {
            ConfigError::ValidationError(errors) => assert!(
                errors.iter().any(|e| e.contains(device_name)),
                "validation error must name device '{}': {:?}",
                device_name,
                errors
            ),
            other => panic!("expected ValidationError, got {:?}", other),
        }
    }

    #[test]
    fn write_verified_restores_previous_content_on_round_trip_failure() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let good = "devices:\n  - name: \"Cam\"\n    by_id: \"/dev/v4l/by-id/cam\"\n";
        let path = write_config(&dir, good);
        let path_buf = std::path::PathBuf::from(&path);

        // Not valid config: loads as a device with no feed source.
        let bad = "devices:\n  - name: \"Broken\"\n";
        let err = write_verified(&path_buf, bad).expect_err("round trip must fail");
        assert!(matches!(err, SaveError::RoundTrip(_)), "got {:?}", err);
        assert_eq!(std::fs::read_to_string(&path_buf).expect("read"), good);
        assert!(!sibling_with_suffix(&path_buf, ".tmp").exists());
    }

    #[test]
    fn write_verified_removes_new_file_on_round_trip_failure() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let path_buf = dir.path().join("config.yaml");
        let bad = "devices:\n  - name: \"Broken\"\n";
        let err = write_verified(&path_buf, bad).expect_err("round trip must fail");
        assert!(matches!(err, SaveError::RoundTrip(_)));
        assert!(!path_buf.exists());
    }

    #[test]
    fn load_config_rejects_device_with_no_feed_source() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let path = write_config(&dir, "devices:\n  - name: \"Sourceless Card\"\n");
        let err = load_config(&path).expect_err("device with no feed source must fail");
        expect_validation_error(err, "Sourceless Card");
    }

    #[test]
    fn load_config_rejects_device_with_both_feed_sources() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let path = write_config(&dir, "devices:\n  - name: \"Double Source\"\n    by_id: \"/dev/v4l/by-id/usb-test-video-index0\"\n    gamestream:\n      host: \"192.168.1.50\"\n");
        let err = load_config(&path).expect_err("device with both sources must fail");
        expect_validation_error(err, "Double Source");
    }

    #[test]
    fn load_config_rejects_invalid_gamestream_values_naming_device() {
        // fps out of range.
        let dir = tempfile::TempDir::new().expect("tempdir");
        let path = write_config(&dir, "devices:\n  - name: \"Bad FPS\"\n    gamestream:\n      host: \"192.168.1.50\"\n      fps: 0\n");
        let err = load_config(&path).expect_err("fps 0 must fail");
        expect_validation_error(err, "Bad FPS");

        // bitrate must be > 0.
        let dir = tempfile::TempDir::new().expect("tempdir");
        let path = write_config(&dir, "devices:\n  - name: \"Bad Bitrate\"\n    gamestream:\n      host: \"192.168.1.50\"\n      bitrate_kbps: 0\n");
        let err = load_config(&path).expect_err("bitrate 0 must fail");
        expect_validation_error(err, "Bad Bitrate");

        // host must not be empty.
        let dir = tempfile::TempDir::new().expect("tempdir");
        let path = write_config(&dir, "devices:\n  - name: \"No Host\"\n    gamestream:\n      host: \"\"\n");
        let err = load_config(&path).expect_err("empty host must fail");
        expect_validation_error(err, "No Host");
    }

    #[test]
    fn load_config_accepts_gamestream_device_with_kvm_no_serial_port() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let path = write_config(&dir, "devices:\n  - name: \"Office PC\"\n    kvm:\n      enabled: true\n    gamestream:\n      host: \"192.168.1.50\"\n");
        let config = load_config(&path)
            .expect("gamestream device with kvm (no serial_port) must load");
        let device = &config.devices[0];
        assert_eq!(device.by_id, "");
        let gs = device.gamestream.as_ref().expect("gamestream present");
        assert_eq!(gs.host, "192.168.1.50");
        assert_eq!(gs.port, 47989);
        let kvm = device.kvm.as_ref().expect("kvm present");
        assert!(kvm.enabled);
        assert_eq!(kvm.serial_port, None);
    }

    #[test]
    fn gamestream_device_registers_without_by_id_path_and_no_panic() {
        // A gamestream device reaches the registry with an empty by_id.
        // Registration must succeed (no panic) so the app can run with a
        // network feed configured; capture/audio consumers skip it.
        let dir = tempfile::TempDir::new().expect("tempdir");
        let path = write_config(&dir, "devices:\n  - name: \"Office PC\"\n    gamestream:\n      host: \"192.168.1.50\"\n");
        let config = load_config(&path)
            .expect("gamestream config must load");
        let device = &config.devices[0];
        assert!(device.gamestream.is_some());
        assert!(device.by_id.is_empty());

        let mut registry = DeviceRegistry::new();
        registry
            .register(
                device.name.clone(),
                device.by_id.clone(),
                device.video_node.clone(),
            )
            .expect("registering a gamestream device with empty by_id must not fail");
        let mapping = registry
            .resolve(&device.name)
            .expect("gamestream device must be resolvable after registration");
        assert_eq!(mapping.by_id_path, "");
        assert_eq!(mapping.video_node, None);
    }

    #[test]
    fn load_config_repo_sample_config_parses_and_validates() {
        // The shipped sample config must keep loading unchanged (R2 backward compat).
        let dir = tempfile::TempDir::new().expect("tempdir");
        let path = write_config(&dir, SAMPLE);
        let config = load_config(&path).expect("repo sample_config.yaml must load");
        assert!(!config.devices.is_empty());
        for device in &config.devices {
            assert!(
                device.gamestream.is_none(),
                "sample devices are V4L2 capture cards: {}",
                device.name
            );
        }
    }

    // ============================================================
    // Story 9.1 groundwork: unknown device keys (E09-REQ-04, E09-REQ-20)
    // ============================================================

    /// Messages recorded by [`CapturingLogger`] below.
    static CAPTURED: std::sync::OnceLock<std::sync::Mutex<Vec<String>>> =
        std::sync::OnceLock::new();

    fn captured_messages() -> &'static std::sync::Mutex<Vec<String>> {
        CAPTURED.get_or_init(|| std::sync::Mutex::new(Vec::new()))
    }

    /// Records every log message so a test can assert on warnings. No other
    /// test in this crate installs a logger, and tests run single-threaded,
    /// so installing it once is safe.
    struct CapturingLogger;

    impl log::Log for CapturingLogger {
        fn enabled(&self, _metadata: &log::Metadata) -> bool {
            true
        }
        fn log(&self, record: &log::Record) {
            if let Some(messages) = CAPTURED.get() {
                if let Ok(mut messages) = messages.lock() {
                    messages.push(format!("{}: {}", record.level(), record.args()));
                }
            }
        }
        fn flush(&self) {}
    }

    /// Installs [`CapturingLogger`] as the global logger, once per process.
    fn install_capturing_logger() {
        static LOGGER: CapturingLogger = CapturingLogger;
        static INSTALLED: std::sync::Once = std::sync::Once::new();
        INSTALLED.call_once(|| {
            // `set_logger` needs no `std` feature of the log crate.
            let _ = log::set_logger(&LOGGER);
            log::set_max_level(log::LevelFilter::Warn);
        });
    }

    #[test]
    fn load_config_with_only_unknown_source_block_fails_and_names_it() {
        // E09-REQ-04: `nx: {host: x}` with no by_id, gamestream, vnc or
        // spice → load fails; the error names the device and the
        // unrecognised setting. (`nx:` stands in for the pre-9.2 `vnc:`
        // and pre-story-10 `spice:` examples, which are known sources now.)
        let dir = tempfile::TempDir::new().expect("tempdir");
        let yaml = "devices:\n  - name: \"Mac\"\n    nx:\n      host: \"192.168.1.99\"\n";
        let path = write_config(&dir, yaml);
        let err =
            load_config(&path).expect_err("a device with only an unknown source block must fail");
        match err {
            ConfigError::ValidationError(errors) => {
                assert_eq!(errors.len(), 1, "got: {:?}", errors);
                assert!(errors[0].contains("'Mac'"), "must name the device: {}", errors[0]);
                assert!(errors[0].contains("nx"), "must name the unrecognised setting: {}", errors[0]);
                assert!(errors[0].contains("unrecognised setting"), "must say what the key is: {}", errors[0]);
                assert!(errors[0].contains("by_id"), "must name what is supported: {}", errors[0]);
            }
            other => panic!("expected ValidationError, got {:?}", other),
        }
    }

    #[test]
    fn load_config_accepts_vnc_source_and_rejects_conflicts() {
        // E09-REQ-05: a device with a valid `vnc:` block and no by_id or
        // gamestream loads as a VNC feed.
        let dir = tempfile::TempDir::new().expect("tempdir");
        let yaml = "devices:\n  - name: \"Mac\"\n    vnc:\n      host: \"192.168.1.99\"\n      port: 5901\n      login: apple\n      user: \"deck\"\n";
        let path = write_config(&dir, yaml);
        let config = load_config(&path).expect("a valid vnc device must load");
        let vnc = config.devices[0].vnc.as_ref().expect("vnc block");
        assert_eq!(vnc.host, "192.168.1.99");
        assert_eq!(vnc.port, 5901);
        assert_eq!(vnc.login, VncLoginKind::Apple);
        assert_eq!(vnc.user, "deck");
        assert_eq!(config.devices[0].kind(), SourceKind::Vnc(vnc));

        // vnc: plus by_id → fatal, naming the device and both sources.
        let yaml =
            "devices:\n  - name: \"Mac\"\n    by_id: \"/dev/v4l/by-id/mac\"\n    vnc:\n      host: \"192.168.1.99\"\n";
        let path = write_config(&dir, yaml);
        let err = load_config(&path).expect_err("vnc plus by_id must fail");
        match err {
            ConfigError::ValidationError(errors) => {
                assert_eq!(errors.len(), 1, "got: {:?}", errors);
                assert!(errors[0].contains("'Mac'"), "got: {}", errors[0]);
                assert!(errors[0].contains("vnc"), "got: {}", errors[0]);
                assert!(errors[0].contains("by_id"), "got: {}", errors[0]);
            }
            other => panic!("expected ValidationError, got {:?}", other),
        }

        // Empty host in the vnc block → fatal, naming the device and the
        // invalid block.
        let yaml = "devices:\n  - name: \"Mac\"\n    vnc:\n      host: \"\"\n";
        let path = write_config(&dir, yaml);
        let err = load_config(&path).expect_err("an empty vnc host must fail");
        match err {
            ConfigError::ValidationError(errors) => {
                assert!(errors[0].contains("'Mac'"), "got: {}", errors[0]);
                assert!(errors[0].contains("invalid vnc config"), "got: {}", errors[0]);
            }
            other => panic!("expected ValidationError, got {:?}", other),
        }
    }

    #[test]
    fn load_config_accepts_incus_source_and_rejects_both_routes() {
        let yaml = "devices:\n  - name: \"Vm\"\n    spice:\n      incus: { remote: lab, instance: vm1 }\n";
        let dir = tempfile::TempDir::new().expect("tempdir");
        let path = write_config(&dir, yaml);
        load_config(&path).expect("an Incus spice device must load");

        let path = write_config(&dir, &format!("{yaml}      host: \"192.0.2.60\"\n"));
        let err = load_config(&path).expect_err("address and incus together must fail");
        assert!(
            err.to_string().contains("host cannot be used together with incus"),
            "{err}"
        );
    }

    #[test]
    fn load_config_accepts_spice_source_and_rejects_unknown_keys() {
        // F1: a device with a valid `spice:` block and no by_id, gamestream
        // or vnc loads as a SPICE feed.
        let dir = tempfile::TempDir::new().expect("tempdir");
        let yaml = "devices:\n  - name: \"Farm\"\n    spice:\n      host: \"192.0.2.60\"\n      port: 5900\n      tls_port: 5901\n      login: password\n";
        let path = write_config(&dir, yaml);
        let config = load_config(&path).expect("a valid spice device must load");
        let spice = config.devices[0].spice.as_ref().expect("spice block");
        assert_eq!(spice.host, "192.0.2.60");
        assert_eq!(spice.port, Some(5900));
        assert_eq!(spice.tls_port, Some(5901));
        assert_eq!(spice.login, SpiceLoginKind::Password);
        assert_eq!(config.devices[0].kind(), SourceKind::Spice(spice));

        // An unknown key inside the block (`password:`) fails the load and
        // the error names the key — the block must not accept a password
        // (INV-3), exactly as the vnc block does.
        let yaml = "devices:\n  - name: \"Farm\"\n    spice:\n      host: \"192.0.2.60\"\n      port: 5900\n      password: x\n";
        let path = write_config(&dir, yaml);
        let err =
            load_config(&path).expect_err("a password key in the spice block must fail");
        match err {
            ConfigError::ParseError(text) => {
                assert!(text.contains("password"), "must name the key: {}", text);
            }
            other => panic!("expected ParseError, got {:?}", other),
        }
    }

    #[test]
    fn load_config_with_known_source_and_unknown_keys_warns_and_keeps_them() {
        // E09-REQ-20: by_id plus unknown keys → loads with exactly one
        // warning naming the keys, and load → save → load keeps key and value.
        let dir = tempfile::TempDir::new().expect("tempdir");
        // A real file so the path-existence warning does not fire and the
        // unknown-keys warning stays the only one.
        let by_id = dir.path().join("fake-by-id");
        std::fs::write(&by_id, b"").expect("write fake by_id target");
        // (`nx:` stands in for the pre-9.2 `vnc:` and pre-story-10
        // `spice:` examples, which are known sources now.)
        let yaml = format!(
            "devices:\n  - name: \"Cam\"\n    by_id: \"{}\"\n    future_setting: 3\n    nx:\n      host: \"10.0.0.1\"\n",
            // A backslash starts an escape in a quoted YAML text.
            by_id.display().to_string().replace('\\', "/")
        );
        let path = write_config(&dir, &yaml);

        install_capturing_logger();
        captured_messages().lock().unwrap().clear();

        let config = load_config(&path).expect("known source plus unknown keys must load");
        assert_eq!(config.devices.len(), 1);
        assert_eq!(
            config.devices[0].unknown.len(),
            2,
            "got: {:?}",
            config.devices[0].unknown
        );

        // Exactly one warning, naming both unknown keys. The capture is
        // process-global and `cargo test` runs tests in parallel by
        // default, so count only this device's warnings instead of
        // everything captured — under the project's single-threaded runs
        // this is the same assertion as before.
        let messages = captured_messages().lock().unwrap().clone();
        let mine: Vec<&String> = messages
            .iter()
            .filter(|m| m.contains("'Cam'") && m.contains("unrecognised config key"))
            .collect();
        assert_eq!(mine.len(), 1, "expected exactly one warning, got: {:?}", messages);
        assert!(mine[0].contains("future_setting"), "got: {}", mine[0]);
        assert!(mine[0].contains("nx"), "got: {}", mine[0]);

        // Load → save → load keeps the keys and values.
        let saved = dir.path().join("saved.yaml");
        save_config(&saved, &config).expect("save");
        let reloaded =
            load_config(saved.to_str().expect("utf8 path")).expect("reload after save");
        assert_eq!(reloaded.devices[0].unknown, config.devices[0].unknown);
        let on_disk = std::fs::read_to_string(&saved).expect("read saved file");
        assert!(on_disk.contains("future_setting: 3"), "got:\n{}", on_disk);
    }

    #[test]
    fn load_config_repo_sample_config_has_no_unknown_keys() {
        // Story 9.1: every device in the shipped sample config uses only
        // keys this version knows — the unknown map must be empty for all.
        let dir = tempfile::TempDir::new().expect("tempdir");
        let path = write_config(&dir, SAMPLE);
        let config = load_config(&path).expect("repo sample_config.yaml must load");
        assert!(!config.devices.is_empty());
        for device in &config.devices {
            assert!(
                device.unknown.is_empty(),
                "device '{}' has unrecognised keys: {:?}",
                device.name,
                device.unknown
            );
        }
    }

    // ============================================================
    // Story 0 (epic 8): save_config, remap_active_feed,
    // rename_audio_key, ConfigFingerprint
    // ============================================================

    fn name_list(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    fn assert_core_config_eq(a: &AppConfig, b: &AppConfig) {
        assert_eq!(a.devices.len(), b.devices.len(), "device count");
        for (x, y) in a.devices.iter().zip(&b.devices) {
            assert_eq!(x.name, y.name, "device name");
            assert_eq!(x.enabled, y.enabled, "device enabled: {}", x.name);
            assert_eq!(x.by_id, y.by_id, "device by_id: {}", x.name);
            assert_eq!(x.video_node, y.video_node, "device video_node: {}", x.name);
            assert_eq!(x.kvm.is_some(), y.kvm.is_some(), "device kvm presence: {}", x.name);
            assert_eq!(
                x.gamestream.is_some(),
                y.gamestream.is_some(),
                "device gamestream presence: {}",
                x.name
            );
        }
        assert_eq!(a.pipeline.fps, b.pipeline.fps, "pipeline.fps");
        assert_eq!(a.pipeline.buffer_count, b.pipeline.buffer_count, "pipeline.buffer_count");
        assert_eq!(
            a.pipeline.latency_target_ms, b.pipeline.latency_target_ms,
            "pipeline.latency_target_ms"
        );
        assert_eq!(a.audio.enabled, b.audio.enabled, "audio.enabled");
        assert_eq!(a.audio.sample_rate, b.audio.sample_rate, "audio.sample_rate");
        assert_eq!(a.audio.channels, b.audio.channels, "audio.channels");
        assert_eq!(
            a.audio.capture_latency_ms, b.audio.capture_latency_ms,
            "audio.capture_latency_ms"
        );
        assert_eq!(
            a.audio.per_device.len(),
            b.audio.per_device.len(),
            "audio.per_device count"
        );
        assert_eq!(a.input.feed_menu_key, b.input.feed_menu_key, "input.feed_menu_key");
        assert_eq!(a.input.app_menu_key, b.input.app_menu_key, "input.app_menu_key");
        assert_eq!(a.input.fullscreen_key, b.input.fullscreen_key, "input.fullscreen_key");
        assert_eq!(a.input.cursor_dot, b.input.cursor_dot, "input.cursor_dot");
        assert_eq!(
            a.input.cursor_dot_in_kvm, b.input.cursor_dot_in_kvm,
            "input.cursor_dot_in_kvm"
        );
        assert_eq!(a.input.cycling.next_key, b.input.cycling.next_key, "input.cycling.next_key");
        assert_eq!(a.input.cycling.prev_key, b.input.cycling.prev_key, "input.cycling.prev_key");
    }

    #[test]
    fn save_config_round_trips_repo_sample_config() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let path = dir.path().join("config.yaml");
        let sample_dir = tempfile::TempDir::new().expect("tempdir");
        let loaded = load_config(&write_config(&sample_dir, SAMPLE)).expect("sample config must load");

        save_config(&path, &loaded).expect("save_config must succeed on a valid sample");

        let reloaded = load_config(path.to_str().expect("utf8 path")).expect("reload after save");
        assert_core_config_eq(&loaded, &reloaded);

        // The file on disk is exactly the serialized config.
        let on_disk = std::fs::read_to_string(&path).expect("read saved file");
        assert_eq!(on_disk, serde_yaml_ng::to_string(&loaded).expect("serialize"));

        // First save on a fresh path creates no backups.
        assert!(!dir.path().join("config.yaml.orig").exists());
        assert!(!dir.path().join("config.yaml.bak").exists());
        assert!(!dir.path().join("config.yaml.tmp").exists());
    }

    #[test]
    fn save_config_first_save_writes_orig_then_second_writes_bak() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let path = dir.path().join("config.yaml");
        let hand_written =
            "devices:\n  - name: \"Hand Written\"\n    by_id: \"/dev/v4l/by-id/x\"\n";
        std::fs::write(&path, hand_written).expect("write hand-written config");
        let cfg = load_config(path.to_str().expect("utf8")).expect("load hand-written");

        let orig = dir.path().join("config.yaml.orig");
        let bak = dir.path().join("config.yaml.bak");

        // First save: the hand-written file is preserved as .orig.
        save_config(&path, &cfg).expect("first save");
        assert!(orig.exists(), ".orig must exist after the first save");
        assert!(!bak.exists(), ".bak must not exist after the first save");
        assert_eq!(
            std::fs::read_to_string(&orig).expect("read .orig"),
            hand_written,
            ".orig must keep the hand-written original"
        );

        // Second save: the current (serialized) file rotates into .bak;
        // .orig keeps the first original untouched.
        let serialized = serde_yaml_ng::to_string(&cfg).expect("serialize");
        save_config(&path, &cfg).expect("second save");
        assert!(bak.exists(), ".bak must exist after the second save");
        assert_eq!(
            std::fs::read_to_string(&bak).expect("read .bak"),
            serialized,
            ".bak must hold the previous saved content"
        );
        assert_eq!(
            std::fs::read_to_string(&orig).expect("read .orig"),
            hand_written,
            ".orig must not change on later saves"
        );
        assert_eq!(std::fs::read_to_string(&path).expect("read config"), serialized);
    }

    #[test]
    fn save_config_rejects_invalid_config_and_writes_nothing() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let path = dir.path().join("config.yaml");
        let mut cfg = AppConfig::default();
        cfg.devices
            .push(ConfigDevice::with_defaults("Cam", "/dev/v4l/by-id/cam"));
        cfg.pipeline.fps = 0; // invalid: must be 1..=120

        let err = save_config(&path, &cfg).expect_err("fps 0 must be rejected");
        match &err {
            SaveError::Invalid(errors) => assert!(
                errors.iter().any(|e| e.path == "pipeline"),
                "expected a pipeline FieldError, got: {:?}",
                errors
            ),
            other => panic!("expected SaveError::Invalid, got {:?}", other),
        }
        assert!(!path.exists(), "an invalid config must not be written");
        assert!(!dir.path().join("config.yaml.orig").exists());
        assert!(!dir.path().join("config.yaml.tmp").exists());
    }

    #[cfg(unix)]
    #[test]
    fn save_config_to_unwritable_path_fails_and_leaves_original_untouched() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let path = dir.path().join("config.yaml");
        let original =
            "devices:\n  - name: \"Original\"\n    by_id: \"/dev/v4l/by-id/x\"\n";
        std::fs::write(&path, original).expect("write config");
        let cfg = load_config(path.to_str().expect("utf8")).expect("load");

        // A missing parent directory fails cleanly.
        let missing = dir.path().join("nope").join("config.yaml");
        let err = save_config(&missing, &cfg).expect_err("missing parent dir must fail");
        assert!(matches!(err, SaveError::Io(_)), "got {:?}", err);

        // Make the directory read-only so neither backup nor tmp can be created.
        std::fs::set_permissions(
            dir.path(),
            std::os::unix::fs::PermissionsExt::from_mode(0o555),
        )
        .expect("chmod read-only");
        // Root ignores directory permissions (the build container runs as
        // root), so check that the mode is enforced before relying on it.
        let probe = dir.path().join("probe");
        if std::fs::write(&probe, "").is_err() {
            let err = save_config(&path, &cfg).expect_err("read-only dir must fail");
            assert!(matches!(err, SaveError::Io(_)), "got {:?}", err);
        }

        // Restore permissions so TempDir can clean up, then verify the
        // original file was never touched.
        std::fs::set_permissions(
            dir.path(),
            std::os::unix::fs::PermissionsExt::from_mode(0o755),
        )
        .expect("chmod back");
        assert_eq!(
            std::fs::read_to_string(&path).expect("read original"),
            original,
            "the original file must be untouched after a failed save"
        );
        assert!(!dir.path().join("config.yaml.orig").exists());
        assert!(!dir.path().join("config.yaml.bak").exists());
    }

    #[test]
    fn save_config_failed_write_leaves_original_untouched() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let path = dir.path().join("config.yaml");
        let original =
            "devices:\n  - name: \"Original\"\n    by_id: \"/dev/v4l/by-id/x\"\n";
        std::fs::write(&path, original).expect("write config");
        let cfg = load_config(path.to_str().expect("utf8")).expect("load");

        // A directory in the tmp file's place makes the write fail for any
        // user, root included.
        std::fs::create_dir(dir.path().join("config.yaml.tmp")).expect("block tmp");
        let err = save_config(&path, &cfg).expect_err("blocked tmp must fail");
        assert!(matches!(err, SaveError::Io(_)), "got {:?}", err);
        assert_eq!(
            std::fs::read_to_string(&path).expect("read original"),
            original,
            "the original file must be untouched after a failed save"
        );
    }

    #[test]
    fn remap_active_feed_follows_names_across_reorder_and_removal() {
        let old = name_list(&["A", "B", "C"]);

        // Reorder: B (old index 1) moves to index 2 in [C, A, B].
        let new = name_list(&["C", "A", "B"]);
        assert_eq!(remap_active_feed(&old, &new, Some(1)), Some(2));

        // Removal: C (old index 2) is gone from [A, B]; A still maps.
        let new = name_list(&["A", "B"]);
        assert_eq!(remap_active_feed(&old, &new, Some(2)), None);
        assert_eq!(remap_active_feed(&old, &new, Some(0)), Some(0));

        // A rename counts as a removal: "B" became "B2".
        let new = name_list(&["A", "B2"]);
        assert_eq!(remap_active_feed(&old, &new, Some(1)), None);

        // None and out-of-range indices.
        assert_eq!(remap_active_feed(&old, &new, None), None);
        assert_eq!(remap_active_feed(&old, &new, Some(9)), None);

        // Identical list → identity mapping.
        assert_eq!(remap_active_feed(&old, &old, Some(2)), Some(2));
    }

    #[test]
    fn rename_audio_key_moves_per_device_settings() {
        let mut cfg = AppConfig::default();
        cfg.audio.per_device.insert(
            "Old Name".to_string(),
            DeviceAudioSettings {
                audio_enabled: Some(false),
                audio_input_device: Some("alsa_input.usb-Mic".to_string()),
                sample_rate: Some(44_100),
            },
        );
        cfg.audio.per_device.insert(
            "Other".to_string(),
            DeviceAudioSettings {
                audio_enabled: Some(true),
                audio_input_device: None,
                sample_rate: None,
            },
        );

        rename_audio_key(&mut cfg, "Old Name", "New Name");
        assert!(!cfg.audio.per_device.contains_key("Old Name"));
        let moved = cfg.audio.per_device.get("New Name").expect("moved entry");
        assert_eq!(moved.audio_enabled, Some(false));
        assert_eq!(
            moved.audio_input_device.as_deref(),
            Some("alsa_input.usb-Mic")
        );
        assert_eq!(moved.sample_rate, Some(44_100));
        assert_eq!(cfg.audio.per_device.len(), 2, "other entries untouched");

        // Renaming a key that has no entry is a no-op.
        rename_audio_key(&mut cfg, "Missing", "Whatever");
        assert_eq!(cfg.audio.per_device.len(), 2);
    }

    #[test]
    fn config_fingerprint_detects_creation_modification_and_same_mtime_edits() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let path = dir.path().join("config.yaml");

        std::fs::write(&path, b"v1").expect("write");
        let fp = fingerprint(&path);
        assert!(!changed_since(&path, &fp), "an unchanged file must not report changes");

        // A file that disappears (or never existed) counts as changed.
        std::fs::remove_file(&path).expect("remove");
        assert!(changed_since(&path, &fp), "a deleted (missing) file must count as changed");
        let fp_missing = fingerprint(&path);
        assert!(!changed_since(&path, &fp_missing), "still missing → unchanged");

        // Content change → detected.
        std::fs::write(&path, b"v2").expect("write");
        assert!(changed_since(&path, &fp));

        // An in-place edit that leaves mtime untouched → the hash catches it.
        std::fs::write(&path, b"v3").expect("write");
        let fp = fingerprint(&path);
        let old_mtime = std::fs::metadata(&path)
            .expect("metadata")
            .modified()
            .expect("mtime");
        std::fs::write(&path, b"v3-edited").expect("overwrite");
        let file = std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .expect("reopen for set_modified");
        file.set_modified(old_mtime).expect("restore mtime");
        assert!(
            changed_since(&path, &fp),
            "a content edit with untouched mtime must still be detected"
        );
    }

    // === Moved from crates/cli_interface/src/main.rs: these test load_config ===

    #[test]
    fn test_load_config_file_not_found() {
        let result = load_config("/nonexistent/path/config.yaml");
        assert!(result.is_err());
        match result.unwrap_err() {
            ConfigError::FileNotFound(_) => {}
            other => panic!("Expected FileNotFound, got {:?}", other),
        }
    }

    #[test]
    fn test_load_config_parse_error() {
        use std::io::Write;
        use tempfile::TempDir;

        let temp = TempDir::new().unwrap();
        let config_path = temp.path().join("config.yaml");
        let mut file = std::fs::File::create(&config_path).unwrap();
        writeln!(file, "invalid: yaml: {{broken}}").unwrap();
        drop(file);

        let result = load_config(config_path.to_str().unwrap());
        assert!(result.is_err());
        match result.unwrap_err() {
            ConfigError::ParseError(_) => {}
            other => panic!("Expected ParseError, got {:?}", other),
        }
    }

    #[test]
    fn test_load_config_validation_error() {
        use std::io::Write;
        use tempfile::TempDir;

        let temp = TempDir::new().unwrap();
        let config_path = temp.path().join("config.yaml");
        let mut file = std::fs::File::create(&config_path).unwrap();
        writeln!(file, "devices: []").unwrap();
        writeln!(file, "pipeline:").unwrap();
        writeln!(file, "  fps: 0").unwrap();
        writeln!(file, "  buffer_count: 100").unwrap();
        writeln!(file, "  latency_target_ms: 200").unwrap();
        drop(file);

        let result = load_config(config_path.to_str().unwrap());
        assert!(result.is_err());
        match result.unwrap_err() {
            ConfigError::ValidationError(errors) => {
                assert!(!errors.is_empty());
            }
            other => panic!("Expected ValidationError, got {:?}", other),
        }
    }

    #[test]
    fn test_load_config_success_with_empty_devices() {
        use std::io::Write;
        use tempfile::TempDir;

        let temp = TempDir::new().unwrap();
        let config_path = temp.path().join("config.yaml");
        let mut file = std::fs::File::create(&config_path).unwrap();
        writeln!(file, "devices: []").unwrap();
        writeln!(file, "pipeline:").unwrap();
        writeln!(file, "  fps: 30").unwrap();
        drop(file);

        let result = load_config(config_path.to_str().unwrap());
        assert!(result.is_ok());
        let config = result.unwrap();
        assert_eq!(config.pipeline.fps, 30);
        assert!(config.devices.is_empty());
    }

    #[test]
    fn test_load_config_with_device() {
        use std::io::Write;
        use tempfile::TempDir;

        let temp = TempDir::new().unwrap();
        let config_path = temp.path().join("config.yaml");
        let mut file = std::fs::File::create(&config_path).unwrap();
        writeln!(file, "devices:").unwrap();
        writeln!(file, "  - name: \"Test Camera\"").unwrap();
        writeln!(file, "    by_id: \"/dev/v4l/by-id/usb-Test_12345678-video-if00\"").unwrap();
        writeln!(file, "    video_node: \"/dev/video0\"").unwrap();
        writeln!(file, "window:").unwrap();
        writeln!(file, "  width: 1280").unwrap();
        writeln!(file, "  height: 720").unwrap();
        writeln!(file, "pipeline:").unwrap();
        writeln!(file, "  fps: 60").unwrap();
        drop(file);

        let result = load_config(config_path.to_str().unwrap());
        assert!(result.is_ok());
        let config = result.unwrap();
        assert_eq!(config.devices.len(), 1);
        assert_eq!(config.devices[0].name, "Test Camera");
        assert_eq!(config.window.width, 1280);
        assert_eq!(config.window.height, 720);
    }

    #[test]
    fn test_load_config_partial_uses_defaults() {
        use std::io::Write;
        use tempfile::TempDir;

        let temp = TempDir::new().unwrap();
        let config_path = temp.path().join("config.yaml");
        let mut file = std::fs::File::create(&config_path).unwrap();
        writeln!(file, "pipeline:").unwrap();
        writeln!(file, "  fps: 30").unwrap();
        drop(file);

        let config = load_config(config_path.to_str().unwrap()).unwrap();
        assert_eq!(config.pipeline.fps, 30);
        assert_eq!(config.pipeline.buffer_count, 4);
        assert_eq!(config.window.width, 1920);
        assert!(config.devices.is_empty());
    }

    #[test]
    fn test_load_config_rejects_unknown_fields() {
        use tempfile::TempDir;
        use std::io::Write;

        let temp = TempDir::new().unwrap();
        let config_path = temp.path().join("config.yaml");
        let mut file = std::fs::File::create(&config_path).unwrap();
        writeln!(file, "devices: []").unwrap();
        writeln!(file, "windwow:").unwrap();
        writeln!(file, "  width: 1920").unwrap();
        drop(file);

        let result = load_config(config_path.to_str().unwrap());
        assert!(result.is_err());
        match result.unwrap_err() {
            ConfigError::ParseError(_) => {}
            other => panic!("Expected ParseError for unknown field, got {:?}", other),
        }
    }
}

