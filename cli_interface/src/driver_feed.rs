//! VNC feed decisions for the capture thread (story 9.2, task 3).
//!
//! The VNC driver connects asynchronously: [`VncProvider::connect`] returns
//! at once and the session fails later, on the driver thread. The capture
//! loop therefore decides what to do with a dead session from the error the
//! driver recorded — read through the [`VncErrorHandle`] taken BEFORE the
//! provider was boxed into a `VideoCapture` (plan Change Log C1).
//!
//! Everything in this module is a pure decision: no I/O, no threads, no
//! state. The caller (`main.rs`) does the store reads, the reconnect waits
//! and the status publishing. The password never enters a status, a log
//! line or a decision — only the secret store and the driver touch it
//! (INV-3).

use device_manager::{Password, SecretError};
use pouncelot_config::{ConfigDevice, SecretStoreKind, SourceKind, SpiceLoginKind, VncLoginKind};
use spice_client::{SpiceError, SpiceErrorHandle};
use vnc_client::{VncError, VncErrorHandle, VncLogin};
use windowing::NetworkFeedStatus;

use crate::incus_feed::IncusHandle;

/// Short overlay reasons (INV: the full text goes to the log, the pill
/// shows one line). None of them may ever contain a password.
// pub(crate) for spice_session's tests, which build the same action.
pub(crate) const REASON_CONNECTION_LOST: &str = "the connection was lost";
// pub(crate) for the capture-path tests, which accept either lost
// connection or protocol as the retry reason of a dead session.
pub(crate) const REASON_PROTOCOL: &str = "the host sent an invalid protocol response";
const REASON_SCREEN_TOO_LARGE: &str = "the host's screen size is not supported";
const REASON_UNSUPPORTED: &str = "the server uses something Pouncelot cannot show";
const REASON_STORE_UNAVAILABLE: &str = "the password store is unavailable";

/// What the capture thread does when a VNC feed cannot deliver video:
/// give up until the user acts ([`DriverFeedAction::Park`]) or keep retrying
/// with the shared [`ReconnectBackoff`](crate::ReconnectBackoff)
/// ([`DriverFeedAction::Retry`]).
///
/// Both variants carry the [`NetworkFeedStatus`] the overlay should show —
/// the reason the feed is down, in one line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DriverFeedAction {
    /// Stop the auto-reconnect: `status` is what the overlay shows until
    /// the user re-selects the feed or edits it. No amount of retrying
    /// fixes a missing password or a refused login.
    Park(NetworkFeedStatus),
    /// Transient failure: publish `status`, then retry with backoff.
    Retry(NetworkFeedStatus),
}

impl DriverFeedAction {
    /// The overlay status for this action.
    pub fn status(&self) -> &NetworkFeedStatus {
        match self {
            Self::Park(status) | Self::Retry(status) => status,
        }
    }

    /// Whether the auto-reconnect must park (retrying cannot fix it).
    pub fn parks(&self) -> bool {
        matches!(self, Self::Park(_))
    }
}

/// A driver source is one whose session lives inside the capture
/// provider, on the driver's own thread: the `network_feed` slot stays
/// `None` while its session runs, and the capture thread tracks a
/// liveness flag for it instead. Capture cards and GameStream feeds are
/// not driver sources.
///
/// The match is exhaustive on purpose — no catch-all — so a new
/// [`SourceKind`] variant fails to compile here instead of being
/// silently classified.
pub fn is_driver_source(kind: SourceKind<'_>) -> bool {
    match kind {
        SourceKind::Vnc(_) | SourceKind::Spice(_) => true,
        SourceKind::Capture | SourceKind::GameStream(_) => false,
    }
}

/// [`is_driver_source`] for the config-lookup call sites: `None` (an
/// index past the end of the device list) is not a driver source.
pub fn is_driver_feed(device: Option<&ConfigDevice>) -> bool {
    device.is_some_and(|d| is_driver_source(d.kind()))
}

/// [`is_driver_feed`] narrowed to SPICE: the capture thread's SPICE
/// session timeline ([`crate::spice_session`], task 2b-3) runs for
/// these feeds only. The match is exhaustive on purpose, like
/// [`is_driver_source`].
pub fn is_spice_feed(device: Option<&ConfigDevice>) -> bool {
    match device {
        Some(device) => match device.kind() {
            SourceKind::Spice(_) => true,
            SourceKind::Capture | SourceKind::GameStream(_) | SourceKind::Vnc(_) => false,
        },
        None => false,
    }
}

/// The error handle of a driver session, stored in the capture thread's
/// `driver_error` slot (plan Change Log C1): it is taken before the
/// provider is boxed into the capture, so it outlives the provider and
/// the loop can still read why a session ended.
#[derive(Debug, Clone)]
pub enum DriverErrorHandle {
    /// A VNC session: the driver's last error (never the password,
    /// INV-3).
    Vnc(VncErrorHandle),
    /// A SPICE session: the driver's last error (never the password,
    /// INV-3).
    Spice(SpiceErrorHandle),
    /// The SPICE screen of an Incus VM, its console opening included.
    Incus(IncusHandle),
}

impl DriverErrorHandle {
    /// The error that ended the session, as its Display text, if there
    /// was one — for the log line only, never a status (INV-3).
    pub fn last_error_text(&self) -> Option<String> {
        match self {
            Self::Vnc(handle) => handle.last_error().map(|err| err.to_string()),
            Self::Spice(handle) => handle.last_error().map(|err| err.to_string()),
            Self::Incus(handle) => handle.last_error_text(),
        }
    }

    /// The capture-thread action for this session's end: the decision
    /// [`session_end_action`] (VNC) or [`spice_session_end_action`]
    /// (SPICE) makes from the driver's last error.
    pub fn session_end_action(&self) -> DriverFeedAction {
        match self {
            Self::Vnc(handle) => session_end_action(handle.last_error().as_ref()),
            Self::Spice(handle) => spice_session_end_action(handle.last_error().as_ref()),
            Self::Incus(handle) => handle.end_action(),
        }
    }

    /// Whether the session's display channel opened (S13): SPICE tracks
    /// it on the error handle; VNC does not — always false.
    pub fn is_connected(&self) -> bool {
        match self {
            Self::Spice(handle) => handle.is_connected(),
            Self::Incus(handle) => handle.is_connected(),
            Self::Vnc(_) => false,
        }
    }

    /// What an Incus source shows while its console is not open yet;
    /// `None` once it is, and for VNC and SPICE.
    pub fn waiting_status(&self) -> Option<NetworkFeedStatus> {
        match self {
            Self::Incus(handle) => handle.status(),
            Self::Vnc(_) | Self::Spice(_) => None,
        }
    }
}

/// Decide what to do after a VNC session ended (plan Change Log C1).
///
/// `err` is the driver's last error, read through the error handle taken
/// before the provider was boxed. `None` means the connection was lost
/// without a recorded error — the server closed, crashed or the network
/// dropped — which is as transient as [`VncError::CannotReachHost`] and
/// retried with backoff like it.
///
/// Only the login failures and an unsupported screen size park: a wrong
/// password and a screen the driver refuses will fail the same way every
/// retry.
pub fn session_end_action(err: Option<&VncError>) -> DriverFeedAction {
    match err {
        // The connection died without a recorded error: a lost or reset
        // link is the normal case, and retrying is exactly right.
        None => DriverFeedAction::Retry(NetworkFeedStatus::StreamFailed {
            reason: REASON_CONNECTION_LOST.to_string(),
        }),
        // Login failures: the user must fix the credentials — retrying
        // cannot help and would hammer a host that just said "no".
        Some(VncError::LoginRefused { .. }) | Some(VncError::ArdLoginFailed { .. }) => {
            DriverFeedAction::Park(NetworkFeedStatus::LoginRefused)
        }
        // Plan L4: the host offers no VNC password login — retrying cannot
        // help and a VNC password is not the fix; park with the status
        // that names what the host wants instead.
        Some(VncError::PasswordLoginUnavailable { apple, .. }) => {
            DriverFeedAction::Park(NetworkFeedStatus::PasswordLoginUnavailable { apple: *apple })
        }
        // Plan E1/E2: the host wants a password this source has none of.
        // Parking with the request state: the overlay asks for the password
        // (centred, built from the settings key hint) and a password save
        // restarts the feed — retrying without one would fail identically.
        Some(VncError::PasswordRequired { .. }) => {
            DriverFeedAction::Park(NetworkFeedStatus::PasswordNeeded)
        }
        // A desktop size the driver refuses never becomes supported by
        // retrying; the user has to shrink the server's desktop.
        Some(VncError::ScreenTooLarge) => DriverFeedAction::Park(NetworkFeedStatus::StreamFailed {
            reason: REASON_SCREEN_TOO_LARGE.to_string(),
        }),
        // The host was not reachable, or spoke broken protocol: both are
        // transient — the host may come back, the glitch may pass.
        Some(VncError::CannotReachHost { .. }) => {
            DriverFeedAction::Retry(NetworkFeedStatus::HostUnreachable)
        }
        Some(VncError::Protocol(_)) => DriverFeedAction::Retry(NetworkFeedStatus::StreamFailed {
            reason: REASON_PROTOCOL.to_string(),
        }),
    }
}

/// Decide what to do after a SPICE session ended (story 10, task 2a).
///
/// `err` is the driver's last error, read through the error handle taken
/// before the provider was boxed, like [`session_end_action`] for VNC.
/// `None` means the connection was lost without a recorded error — a
/// server that stopped or a dropped network — which is retried with
/// backoff and counted for the quick-loss rule (plan row S11).
///
/// The match is exhaustive on purpose — no catch-all — so a new
/// [`SpiceError`] variant fails to compile here instead of being
/// silently classified.
pub fn spice_session_end_action(err: Option<&SpiceError>) -> DriverFeedAction {
    match err {
        // The connection died without a recorded error, or the driver
        // says it was lost: a lost or reset link is the normal case —
        // retry with backoff, counted for S11.
        None | Some(SpiceError::ConnectionLost { .. }) => {
            DriverFeedAction::Retry(NetworkFeedStatus::StreamFailed {
                reason: REASON_CONNECTION_LOST.to_string(),
            })
        }
        // The host may come back: retry with backoff (row S2).
        Some(SpiceError::CannotReachHost { .. }) => {
            DriverFeedAction::Retry(NetworkFeedStatus::HostUnreachable)
        }
        // The glitch may pass: retry with the driver's reason (row S7).
        Some(SpiceError::Protocol(_)) => DriverFeedAction::Retry(NetworkFeedStatus::StreamFailed {
            reason: REASON_PROTOCOL.to_string(),
        }),
        // Login failures: the user must fix the credentials — retrying
        // cannot help and would hammer a host that just said "no".
        Some(SpiceError::PasswordRequired { .. }) => {
            DriverFeedAction::Park(NetworkFeedStatus::PasswordNeeded)
        }
        Some(SpiceError::LoginRefused { .. }) => {
            DriverFeedAction::Park(NetworkFeedStatus::LoginRefused)
        }
        // Plan T2-T4 (rows S5, S6): the user points the source at a CA
        // file — retrying without one would fail identically.
        Some(SpiceError::UntrustedCertificate { .. }) | Some(SpiceError::CaFile { .. }) => {
            DriverFeedAction::Park(NetworkFeedStatus::CertificateNotTrusted)
        }
        // Plan T5 (row S10): the user must set the TLS port.
        Some(SpiceError::EncryptionRequired { .. }) => {
            DriverFeedAction::Park(NetworkFeedStatus::EncryptionRequired)
        }
        // Plan P9 (row S12): the user has to shrink the server's desktop.
        Some(SpiceError::ScreenTooLarge) => DriverFeedAction::Park(NetworkFeedStatus::StreamFailed {
            reason: REASON_SCREEN_TOO_LARGE.to_string(),
        }),
        // Plan P7, P11 (row S12): a codec or pixel format the driver does
        // not know — retrying cannot make it supported.
        Some(SpiceError::Unsupported(_)) => DriverFeedAction::Park(NetworkFeedStatus::StreamFailed {
            reason: REASON_UNSUPPORTED.to_string(),
        }),
    }
}

/// Whether `action` is a Retry of a lost connection (the S11 count):
/// a StreamFailed whose reason is [`REASON_CONNECTION_LOST`]. A Park,
/// or a Retry of any other reason, is not.
pub fn is_lost_connection_retry(action: &DriverFeedAction) -> bool {
    match action {
        DriverFeedAction::Retry(status) => matches!(
            status,
            NetworkFeedStatus::StreamFailed { reason } if reason == REASON_CONNECTION_LOST
        ),
        DriverFeedAction::Park(_) => false,
    }
}

/// Overlay status for a source whose password was never saved (plan E1).
/// The same state the driver's [`VncError::PasswordRequired`] parks on
/// (plan E2): the overlay pill reads "Waiting for a password" and the
/// centred request — built from the settings key hint — says how to enter
/// one. [`NetworkFeedStatus::LoginRefused`] cannot carry that text ("Login
/// refused — check the password" would send the user looking for a
/// password that does not exist).
pub fn missing_password_action() -> DriverFeedAction {
    DriverFeedAction::Park(NetworkFeedStatus::PasswordNeeded)
}

/// Overlay status for a secret-store failure (keyring unavailable, locked,
/// ...). Unlike a wrong password this CAN fix itself — the keyring may come
/// back or get unlocked — so the action retries.
pub fn store_failed_action() -> DriverFeedAction {
    DriverFeedAction::Retry(NetworkFeedStatus::StreamFailed {
        reason: REASON_STORE_UNAVAILABLE.to_string(),
    })
}

/// What building the login for a source produced.
#[derive(Debug)]
pub enum VncLoginOutcome {
    /// The config's login and the stored credential agree — connect with
    /// this [`VncLogin`].
    Ready(VncLogin),
    /// The config asks for a password (`password` or `apple`) but the
    /// store has none for this source id: park with a clear status.
    MissingPassword,
    /// The secret store itself failed (keyring unavailable, locked, ...):
    /// retry — the store may come back.
    StoreFailed,
}

/// Build the login a VNC source's config asks for, from the password the
/// secret store returned for it (keyed by the source's stable id).
///
/// Pure decision — the caller does the store I/O, on the capture thread
/// (the keyring is an external call; never on the winit event loop). The
/// password is moved into the returned [`VncLogin`] and never logged,
/// shown or copied into a status (INV-3).
pub fn login_outcome(
    login: VncLoginKind,
    user: &str,
    stored: Result<Option<Password>, SecretError>,
) -> VncLoginOutcome {
    // A `none` login needs no credential: ignore whatever the store holds.
    if login == VncLoginKind::None {
        return VncLoginOutcome::Ready(VncLogin::None);
    }
    match stored {
        // The store itself failed — not the credentials' fault. Retry.
        Err(_) => VncLoginOutcome::StoreFailed,
        // Nothing saved for this source id: the user must save one.
        Ok(None) => VncLoginOutcome::MissingPassword,
        Ok(Some(password)) => {
            let ready = if login == VncLoginKind::Apple {
                // An Apple login also carries the user name; config
                // validation already rejected an empty one.
                VncLogin::Apple {
                    user: user.to_string(),
                    password,
                }
            } else {
                VncLogin::Password(password)
            };
            VncLoginOutcome::Ready(ready)
        }
    }
}

/// What building the SPICE login for a source produced.
#[derive(Debug, PartialEq)]
pub enum SpiceLoginOutcome {
    /// The config's login and the stored credential agree — connect with
    /// this password, when the login is `password`.
    Ready(Option<Password>),
    /// The config asks for a password but the store has none for this
    /// source id: park with a clear status.
    MissingPassword,
    /// The secret store itself failed (keyring unavailable, locked, ...):
    /// retry — the store may come back.
    StoreFailed,
}

/// Build the login a SPICE source's config asks for, from the password
/// the secret store returned for it (keyed by the source's stable id).
///
/// The same rules as [`login_outcome`]: a `none` login needs no
/// credential and ignores whatever the store holds; a `password` login
/// needs the stored one. Pure decision — the caller does the store I/O,
/// on the capture thread. The password is moved into the returned
/// outcome and never logged, shown or copied into a status (INV-3).
pub fn spice_login_outcome(
    login: SpiceLoginKind,
    stored: Result<Option<Password>, SecretError>,
) -> SpiceLoginOutcome {
    // A `none` login needs no credential: ignore whatever the store holds.
    if login == SpiceLoginKind::None {
        return SpiceLoginOutcome::Ready(None);
    }
    match stored {
        // The store itself failed — not the credentials' fault. Retry.
        Err(_) => SpiceLoginOutcome::StoreFailed,
        // Nothing saved for this source id: the user must save one.
        Ok(None) => SpiceLoginOutcome::MissingPassword,
        Ok(Some(password)) => SpiceLoginOutcome::Ready(Some(password)),
    }
}

/// Load the password for `id`, trying the configured store first and the
/// other one second (story 9.2 review E): the store choice does not move
/// existing passwords, so a password may sit in either one. The first hit
/// wins; a clean miss in both stores is `Ok(None)`; if any store failed
/// and neither had the password, the failure is reported — the caller
/// retries a flaky store instead of parking on "missing password".
///
/// `load` is injected so the fallback order can be tested with a fake
/// backend; production passes [`load_stored_password`].
pub fn load_password_fallback(
    configured: SecretStoreKind,
    id: &str,
    load: impl Fn(SecretStoreKind, &str) -> Result<Option<Password>, SecretError>,
) -> Result<Option<Password>, SecretError> {
    let other = match configured {
        SecretStoreKind::Keyring => SecretStoreKind::File,
        SecretStoreKind::File => SecretStoreKind::Keyring,
    };
    let first_error = match load(configured, id) {
        Ok(Some(password)) => return Ok(Some(password)),
        Ok(None) => None,
        Err(e) => Some(e),
    };
    // The configured store has nothing (or failed): try the other one.
    match load(other, id) {
        Ok(Some(password)) => Ok(Some(password)),
        // The other store has nothing too: a clean miss in both is
        // Ok(None); the configured store's failure is reported instead.
        Ok(None) => first_error.map_or(Ok(None), Err),
        Err(e) => Err(e),
    }
}

/// Whether a test moved the settings folder, and with it the file store.
#[cfg(test)]
pub static TEST_SETTINGS_FOLDER: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The password for `id` in the real `kind` store. In this crate's tests the
/// system's own store is always empty, and so is the file store until a test
/// moves the settings folder: no test can reach the user's passwords.
pub fn load_stored_password(
    kind: SecretStoreKind,
    id: &str,
) -> Result<Option<Password>, SecretError> {
    #[cfg(test)]
    if kind == SecretStoreKind::Keyring || !TEST_SETTINGS_FOLDER.load(std::sync::atomic::Ordering::SeqCst) {
        return Ok(None);
    }
    device_manager::SecretStore::new(kind)?.load(id)
}

/// Which liveness signal describes the current feed's session (story 9.2
/// review A).
///
/// A GameStream session IS the `network_feed` slot, so `network_feed.is_some()`
/// is its liveness. A VNC provider lives inside the capture instead, so the
/// slot stays `None` while the session runs — the capture thread tracks the
/// `driver_session_live` flag for it. Reading the slot for VNC always says
/// "dead": that is the release bug where the reconnect gate tore a live VNC
/// session down on every loop pass and no picture ever showed.
pub fn session_is_live(is_driver: bool, network_feed_live: bool, driver_session_live: bool) -> bool {
    if is_driver {
        driver_session_live
    } else {
        network_feed_live
    }
}

/// The auto-reconnect gate (story 9.2 review A): reconnect only when the
/// feed's session is dead AND nothing has parked the retry. `parked` is the
/// capture thread's `reconnect_parked` flag; the feed-switch/shutdown
/// checks stay at the call site (they need the live channels).
///
/// GameStream behaviour is unchanged: `is_driver = false` makes this exactly
/// the old `network_feed.is_none() && !reconnect_parked`.
pub fn should_auto_reconnect(
    is_driver: bool,
    network_feed_live: bool,
    driver_session_live: bool,
    parked: bool,
) -> bool {
    !session_is_live(is_driver, network_feed_live, driver_session_live) && !parked
}

/// Whether re-selecting the current feed must (re)start it (story 9.2
/// review A). A live session is left alone; a dead one restarts — which
/// also un-parks a feed a refused login or a missing password parked (the
/// switch path resets the park on success).
///
/// GameStream behaviour is unchanged: the slot being empty WAS the dead
/// test. VNC now uses the thread's `driver_session_live` flag instead of the
/// always-`None` slot, so re-selecting a LIVE feed no longer restarts it.
pub fn reselect_restarts(
    is_driver: bool,
    network_feed_live: bool,
    driver_session_live: bool,
) -> bool {
    !session_is_live(is_driver, network_feed_live, driver_session_live)
}

/// Whether a successful password save (story 9.2 review P) must restart
/// the current feed.
///
/// Only driver feeds (VNC, SPICE) carry a saved password. The feed restarts
/// when its source has the saved id, or the name the window sent with it:
/// the first password save assigns the id, so this thread's list has none
/// yet, or one from an edit the user discarded. The window only signals for
/// the source on screen ([`windowing::live_apply::saved_source_is_current`]);
/// the caller then takes over the id, so the password lookup finds it.
pub fn password_saved_restarts(
    is_driver: bool,
    (device_id, device_name): (Option<&str>, &str),
    (saved_id, saved_name): (&str, &str),
) -> bool {
    is_driver && (device_id == Some(saved_id) || device_name == saved_name)
}

/// The end of a session that was still running when a new password was saved
/// for its source: it logged in with the old one, or with none. A park for
/// the login is out of date then, so it becomes one retry; every other
/// action stays.
pub fn after_password_saved(action: DriverFeedAction) -> DriverFeedAction {
    match action {
        DriverFeedAction::Park(
            NetworkFeedStatus::PasswordNeeded | NetworkFeedStatus::LoginRefused,
        ) => session_end_action(None),
        other => other,
    }
}

/// Story 9.2 review D: the VNC status gate for the capture loop's Frame
/// arm. Returns true exactly once per session — the first frame — so the
/// Streaming status is published once the session actually produced a
/// picture, and never again until the flag is reset for the next session
/// (session start / session end reset it). Until then the status stays
/// Connecting (initial start) or Reconnecting (reconnect backoff).
pub fn take_first_frame_publish(published: &mut bool) -> bool {
    if *published {
        false
    } else {
        *published = true;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pouncelot_config::{ConfigDevice, GameStreamConfig, SpiceConfig, VncConfig};

    fn err_login_refused() -> VncError {
        VncError::LoginRefused {
            host: "desktop".into(),
            reason: "password mismatch".into(),
        }
    }

    // ---- task 1b: the driver-source predicates and the error handle ----

    #[test]
    fn driver_source_table() {
        // Table-driven over every kind the compiler knows: a new
        // SourceKind variant breaks is_driver_source's exhaustive match
        // instead of slipping through this table unnoticed.
        let gs = GameStreamConfig::default();
        let vnc = VncConfig::default();
        let spice = SpiceConfig::default();
        for (kind, expected) in [
            (SourceKind::Capture, false),
            (SourceKind::GameStream(&gs), false),
            (SourceKind::Vnc(&vnc), true),
            (SourceKind::Spice(&spice), true),
        ] {
            assert_eq!(is_driver_source(kind), expected, "{kind:?}");
        }
    }

    #[test]
    fn is_driver_feed_resolves_the_device_or_none() {
        // None (index past the list) is not a driver source.
        assert!(!is_driver_feed(None));
        let mut device = ConfigDevice::with_defaults("cam", "");
        assert!(!is_driver_feed(Some(&device)), "a capture card is not");
        device.vnc = Some(VncConfig::default());
        assert!(is_driver_feed(Some(&device)), "a VNC source is");
        device.vnc = None;
        device.gamestream = Some(GameStreamConfig::default());
        assert!(!is_driver_feed(Some(&device)), "GameStream is not");
    }

    #[test]
    fn is_spice_feed_table() {
        // Table-driven over every kind: only a SPICE source is a SPICE
        // feed. A new SourceKind variant breaks is_spice_feed's
        // exhaustive match instead of slipping through this table.
        let mut capture = ConfigDevice::with_defaults("cam", "");
        capture.gamestream = Some(GameStreamConfig::default());
        assert!(!is_spice_feed(None), "None is no feed");
        assert!(!is_spice_feed(Some(&capture)), "GameStream is not SPICE");
        capture.gamestream = None;
        capture.vnc = Some(VncConfig::default());
        assert!(!is_spice_feed(Some(&capture)), "VNC is not SPICE");
        capture.vnc = None;
        capture.spice = Some(SpiceConfig::default());
        assert!(is_spice_feed(Some(&capture)), "SPICE is");
    }

    // ---- session_end_action: which errors park, which retry (C1) ----

    // ---- spice_session_end_action: the plan's error table (task 2a) ----

    #[test]
    fn spice_session_end_action_table() {
        // One row per SpiceError variant and None: the action and status
        // the plan's error table fixes. A new variant breaks the
        // exhaustive match in spice_session_end_action instead of
        // slipping through this table unnoticed.
        let host = "desktop";
        let table: [(Option<SpiceError>, DriverFeedAction); 11] = [
            // No recorded error, or a lost connection: retry, counted
            // for S11.
            (
                None,
                DriverFeedAction::Retry(NetworkFeedStatus::StreamFailed {
                    reason: REASON_CONNECTION_LOST.to_string(),
                }),
            ),
            (
                Some(SpiceError::ConnectionLost { host: host.into() }),
                DriverFeedAction::Retry(NetworkFeedStatus::StreamFailed {
                    reason: REASON_CONNECTION_LOST.to_string(),
                }),
            ),
            // The host may come back (row S2).
            (
                Some(SpiceError::CannotReachHost {
                    host: host.into(),
                    reason: "connection refused".into(),
                }),
                DriverFeedAction::Retry(NetworkFeedStatus::HostUnreachable),
            ),
            // The glitch may pass (row S7).
            (
                Some(SpiceError::Protocol("no answer".into())),
                DriverFeedAction::Retry(NetworkFeedStatus::StreamFailed {
                    reason: REASON_PROTOCOL.to_string(),
                }),
            ),
            // Login failures: the user must act.
            (
                Some(SpiceError::PasswordRequired { host: host.into() }),
                DriverFeedAction::Park(NetworkFeedStatus::PasswordNeeded),
            ),
            (
                Some(SpiceError::LoginRefused {
                    host: host.into(),
                    reason: "password mismatch".into(),
                }),
                DriverFeedAction::Park(NetworkFeedStatus::LoginRefused),
            ),
            // Certificate problems (rows S5, S6): the user points at a
            // CA file.
            (
                Some(SpiceError::UntrustedCertificate { host: host.into() }),
                DriverFeedAction::Park(NetworkFeedStatus::CertificateNotTrusted),
            ),
            (
                Some(SpiceError::CaFile {
                    path: "/etc/ssl/ca.pem".into(),
                    reason: "cannot be read".into(),
                }),
                DriverFeedAction::Park(NetworkFeedStatus::CertificateNotTrusted),
            ),
            // Encryption demanded, no TLS port set (row S10).
            (
                Some(SpiceError::EncryptionRequired { host: host.into() }),
                DriverFeedAction::Park(NetworkFeedStatus::EncryptionRequired),
            ),
            // Screen and content problems (row S12).
            (
                Some(SpiceError::ScreenTooLarge),
                DriverFeedAction::Park(NetworkFeedStatus::StreamFailed {
                    reason: REASON_SCREEN_TOO_LARGE.to_string(),
                }),
            ),
            (
                Some(SpiceError::Unsupported("codec H.264 in AV1".into())),
                DriverFeedAction::Park(NetworkFeedStatus::StreamFailed {
                    reason: REASON_UNSUPPORTED.to_string(),
                }),
            ),
        ];
        for (err, expected) in table {
            let label = format!("{err:?}");
            assert_eq!(spice_session_end_action(err.as_ref()), expected, "{label}");
        }
    }

    #[test]
    fn no_error_retries() {
        // The connection was lost without a recorded error — the normal
        // "server closed / network dropped" case: retry with backoff.
        let action = session_end_action(None);
        assert!(!action.parks());
        assert_eq!(
            action.status(),
            &NetworkFeedStatus::StreamFailed {
                reason: REASON_CONNECTION_LOST.to_string()
            }
        );
    }

    #[test]
    fn login_failures_park() {
        for err in [err_login_refused(), VncError::ArdLoginFailed {
            host: "mac".into(),
            reason: "auth failed".into(),
        }] {
            let action = session_end_action(Some(&err));
            assert!(action.parks(), "{err:?} must park");
            assert_eq!(action.status(), &NetworkFeedStatus::LoginRefused);
        }
    }

    #[test]
    fn password_login_unavailable_parks_with_the_matching_status() {
        // Plan L4: the wrong-login-type error parks (retrying cannot fix
        // it) with the status that names the fix, carrying the same
        // `apple` flag — not "check the password".
        for apple in [true, false] {
            let action = session_end_action(Some(&VncError::PasswordLoginUnavailable {
                host: "mac".into(),
                apple,
            }));
            assert!(action.parks(), "apple={apple} must park");
            assert_eq!(
                action.status(),
                &NetworkFeedStatus::PasswordLoginUnavailable { apple }
            );
        }
    }

    #[test]
    fn screen_too_large_parks_with_error_status() {
        let action = session_end_action(Some(&VncError::ScreenTooLarge));
        assert!(action.parks());
        assert_eq!(
            action.status(),
            &NetworkFeedStatus::StreamFailed {
                reason: REASON_SCREEN_TOO_LARGE.to_string()
            }
        );
    }

    #[test]
    fn transient_errors_retry() {
        // CannotReachHost: the host may come back.
        let action = session_end_action(Some(&VncError::CannotReachHost {
            host: "desktop".into(),
            port: 5900,
            reason: "connection refused".into(),
        }));
        assert!(!action.parks());
        assert_eq!(action.status(), &NetworkFeedStatus::HostUnreachable);
        // Protocol: a broken response may pass on the next try.
        let action = session_end_action(Some(&VncError::Protocol("short read".into())));
        assert!(!action.parks());
        assert_eq!(
            action.status(),
            &NetworkFeedStatus::StreamFailed {
                reason: REASON_PROTOCOL.to_string()
            }
        );
    }

    // ---- missing password and store failures ----

    #[test]
    fn missing_password_parks_with_clear_reason() {
        let action = missing_password_action();
        assert!(action.parks());
        // Plan E1: the state says the password is MISSING — not "check the
        // password" (LoginRefused), which would send the user looking for
        // a credential that does not exist. The overlay pill reads "Waiting
        // for a password" and the centred request says how to enter one.
        assert_eq!(action.status(), &NetworkFeedStatus::PasswordNeeded);
    }

    /// Plan E2: the driver reports the host wants a password this source
    /// has none of (`NoPassword`, or an Apple-login-only host) — the feed
    /// parks with the same request state as a missing password, not with
    /// a login refusal and not with an endless protocol-error retry.
    #[test]
    fn password_required_parks_with_password_needed() {
        for reason in [
            "the server requires a password, but none is configured",
            "Security type apart from Vnc Auth has not been implemented",
        ] {
            let action = session_end_action(Some(&VncError::PasswordRequired {
                host: "127.0.0.1".to_string(),
                reason: reason.to_string(),
            }));
            assert!(action.parks(), "{reason:?} must park");
            assert_eq!(
                action.status(),
                &NetworkFeedStatus::PasswordNeeded,
                "{reason:?} must ask for the password"
            );
        }
    }

    // Plan E5b (review R5) moved to `cli_interface/src/vnc_e2e.rs`:
    // `e5b_config_and_password_saves_in_either_order_connect_only_after_the_second`
    // drives the real capture thread instead of the decision functions.

    #[test]
    fn store_failure_retries() {
        let action = store_failed_action();
        assert!(!action.parks());
        assert_eq!(
            action.status(),
            &NetworkFeedStatus::StreamFailed {
                reason: REASON_STORE_UNAVAILABLE.to_string()
            }
        );
    }

    // ---- login_outcome ----

    #[test]
    fn none_login_needs_no_credential() {
        // Even with nothing stored — and even if a password somehow is —
        // a `none` login connects without credentials.
        let outcome = login_outcome(VncLoginKind::None, "", Ok(None));
        assert!(matches!(outcome, VncLoginOutcome::Ready(VncLogin::None)));
        let outcome = login_outcome(
            VncLoginKind::None,
            "",
            Ok(Some(Password::new("ignored"))),
        );
        assert!(matches!(outcome, VncLoginOutcome::Ready(VncLogin::None)));
    }

    #[test]
    fn password_login_without_stored_password_is_missing() {
        for kind in [VncLoginKind::Password, VncLoginKind::Apple] {
            let outcome = login_outcome(kind, "ant", Ok(None));
            assert!(
                matches!(outcome, VncLoginOutcome::MissingPassword),
                "{kind:?} with no stored password must report MissingPassword"
            );
        }
    }

    #[test]
    fn password_login_with_stored_password_is_ready() {
        let outcome = login_outcome(
            VncLoginKind::Password,
            "",
            Ok(Some(Password::new("hunter2"))),
        );
        match &outcome {
            VncLoginOutcome::Ready(VncLogin::Password(p)) => {
                // The password moved into the login; Debug must stay redacted.
                assert!(!format!("{outcome:?}").contains("hunter2"));
                assert_eq!(p.expose(), "hunter2");
            }
            other => panic!("expected a ready password login, got {other:?}"),
        }
    }

    #[test]
    fn apple_login_carries_user_and_password() {
        let outcome = login_outcome(
            VncLoginKind::Apple,
            "ant",
            Ok(Some(Password::new("hunter2"))),
        );
        match &outcome {
            VncLoginOutcome::Ready(VncLogin::Apple { user, .. }) => {
                assert_eq!(user, "ant");
                assert!(!format!("{outcome:?}").contains("hunter2"));
            }
            other => panic!("expected a ready apple login, got {other:?}"),
        }
    }

    #[test]
    fn store_failure_is_not_a_missing_password() {
        // A keyring that is unavailable is not the same as "no password
        // saved": the store may come back, so this retries.
        for kind in [VncLoginKind::Password, VncLoginKind::Apple] {
            let outcome = login_outcome(
                kind,
                "ant",
                Err(SecretError::KeyringUnavailable {
                    reason: "no provider".into(),
                }),
            );
            assert!(
                matches!(outcome, VncLoginOutcome::StoreFailed),
                "{kind:?} with a broken store must report StoreFailed"
            );
        }
    }

    // ---- spice_login_outcome: the same rules as login_outcome ----

    #[test]
    fn spice_login_outcome_table() {
        // One row per login kind and store result: a `none` login ignores
        // the store, a `password` login needs the stored credential, and
        // a broken store is never a missing password.
        #[derive(Debug, Clone, Copy)]
        enum Stored {
            None,
            Some,
            Err,
        }
        let table: [(SpiceLoginKind, Stored, SpiceLoginOutcome); 5] = [
            // A `none` login connects with or without a stored password.
            (SpiceLoginKind::None, Stored::None, SpiceLoginOutcome::Ready(None)),
            (SpiceLoginKind::None, Stored::Some, SpiceLoginOutcome::Ready(None)),
            // A `password` login needs the stored credential.
            (
                SpiceLoginKind::Password,
                Stored::None,
                SpiceLoginOutcome::MissingPassword,
            ),
            (
                SpiceLoginKind::Password,
                Stored::Some,
                SpiceLoginOutcome::Ready(Some(Password::new("hunter2"))),
            ),
            // The store itself failed: retry, not "missing password".
            (
                SpiceLoginKind::Password,
                Stored::Err,
                SpiceLoginOutcome::StoreFailed,
            ),
        ];
        for (login, stored, expected) in table {
            let stored_result = match stored {
                Stored::None => Ok(None),
                Stored::Some => Ok(Some(Password::new("hunter2"))),
                Stored::Err => Err(SecretError::KeyringUnavailable {
                    reason: "no provider".into(),
                }),
            };
            let outcome = spice_login_outcome(login, stored_result);
            // INV-3: the outcome's Debug never carries the password.
            assert!(!format!("{outcome:?}").contains("hunter2"));
            assert_eq!(outcome, expected, "{login:?} with {stored:?}");
        }
        // The Ready password is exactly the stored one.
        match spice_login_outcome(SpiceLoginKind::Password, Ok(Some(Password::new("hunter2")))) {
            SpiceLoginOutcome::Ready(Some(password)) => assert_eq!(password.expose(), "hunter2"),
            other => panic!("expected a ready password, got {other:?}"),
        }
    }

    // ---- INV-3: no status or reason ever carries a password ----

    #[test]
    fn no_status_carries_the_password() {
        // The decisions only ever produce fixed reason strings; check the
        // two that a user could suspect of echoing input.
        for status in [
            missing_password_action().status().clone(),
            store_failed_action().status().clone(),
        ] {
            let text = status.display();
            assert!(!text.contains("hunter2"), "status leaked a secret: {text}");
        }
    }

    // ---- Story 9.2 review A: session-liveness gates (live/dead/parked,
    // both feed kinds). GameStream must behave exactly as the old
    // `network_feed.is_none()` gate; VNC must use the thread's flag.

    #[test]
    fn session_is_live_reads_the_right_signal_per_kind() {
        // GameStream: the session slot IS the liveness; the VNC flag is
        // irrelevant and must not leak in.
        assert!(session_is_live(false, true, false));
        assert!(session_is_live(false, true, true));
        assert!(!session_is_live(false, false, true));
        // VNC: the thread's flag is the liveness. The slot stays None for
        // a live VNC session — reading it would wrongly say "dead".
        assert!(session_is_live(true, false, true));
        assert!(!session_is_live(true, false, false));
        assert!(!session_is_live(true, true, false));
    }

    #[test]
    fn auto_reconnect_gamestream_unchanged_live_dead_parked() {
        // Live session (slot Some): no reconnect — the old gate's
        // `network_feed.is_some()` short-circuit, byte for byte.
        assert!(!should_auto_reconnect(false, true, false, false));
        assert!(!should_auto_reconnect(false, true, true, false));
        // Dead session (slot None), not parked: reconnect.
        assert!(should_auto_reconnect(false, false, false, false));
        // Parked: no reconnect until the user re-selects or switches.
        assert!(!should_auto_reconnect(false, false, false, true));
        assert!(!should_auto_reconnect(false, true, false, true));
    }

    #[test]
    fn auto_reconnect_vnc_uses_the_live_flag_not_the_slot() {
        // THE release fix: a live VNC session keeps the slot None. The old
        // gate read that as "dead" and tore the provider down every loop
        // pass; the flag must win.
        assert!(!should_auto_reconnect(true, false, true, false));
        // Dead session, not parked: reconnect.
        assert!(should_auto_reconnect(true, false, false, false));
        // Parked (refused login / missing password): no reconnect.
        assert!(!should_auto_reconnect(true, false, false, true));
        assert!(!should_auto_reconnect(true, true, true, true));
    }

    #[test]
    fn reselect_restarts_only_a_dead_session() {
        // GameStream: re-selecting a live session is a no-op (the old
        // `network_feed.is_none()` test), a dead one restarts.
        assert!(!reselect_restarts(false, true, false));
        assert!(!reselect_restarts(false, true, true));
        assert!(reselect_restarts(false, false, false));
        assert!(reselect_restarts(false, false, true));
        // VNC: a LIVE session is left alone even though the slot is None
        // (the fix — re-selecting it used to restart the feed); a dead
        // one restarts, which also un-parks a refused login.
        assert!(!reselect_restarts(true, false, true));
        assert!(reselect_restarts(true, false, false));
    }

    // ---- story 9.2 review P: the password-save retry ----

    #[test]
    fn password_save_never_touches_gamestream() {
        // GameStream feeds carry no saved password: the signal changes
        // nothing, whatever the ids say.
        assert!(!password_saved_restarts(false, (Some("src-1"), "PC"), ("src-1", "PC")));
        assert!(!password_saved_restarts(false, (None, "PC"), ("src-1", "PC")));
    }

    #[test]
    fn password_save_restarts_the_feed_whose_source_owns_the_id() {
        // The feed's source is the saved one.
        assert!(password_saved_restarts(true, (Some("src-1"), "Old name"), ("src-1", "PC")));
        // A different source's password was saved: leave this feed alone.
        assert!(!password_saved_restarts(true, (Some("src-2"), "Other"), ("src-1", "PC")));
        // The id was only just assigned by this very save: the capture
        // thread's list has not seen it yet — restart (the caller
        // attaches the id from the signal).
        assert!(password_saved_restarts(true, (None, "PC"), ("src-1", "PC")));
        // This thread still has the id of a discarded edit.
        assert!(password_saved_restarts(true, (Some("gone"), "PC"), ("src-1", "PC")));
    }

    #[test]
    fn first_frame_publishes_streaming_once_per_session() {
        // Story 9.2 review D: the first frame publishes Streaming; later
        // frames of the same session publish nothing; a reset (next
        // session) publishes again on its first frame.
        let mut published = false;
        assert!(take_first_frame_publish(&mut published), "first frame publishes");
        assert!(!take_first_frame_publish(&mut published), "second frame does not");
        assert!(!take_first_frame_publish(&mut published), "and no later frame either");
        published = false; // session ended / new session started
        assert!(take_first_frame_publish(&mut published), "new session publishes again");
    }

    // --- story 9.2 review E: the two-store password fallback -----------

    /// A fake backend: records the order the stores were asked and returns
    /// the scripted results, keyed by store.
    /// A fake backend: records the order the stores were asked and returns
    /// the scripted results per store. (SecretStoreKind is not `Hash`, so
    /// the scripts are plain fields, not a map.)
    struct FakeStores {
        calls: std::sync::Mutex<Vec<SecretStoreKind>>,
        keyring: Result<Option<String>, String>,
        file: Result<Option<String>, String>,
    }

    impl FakeStores {
        fn load_fn(
            &self,
        ) -> impl Fn(SecretStoreKind, &str) -> Result<Option<Password>, SecretError> + '_ {
            |kind, _id| {
                self.calls.lock().expect("calls").push(kind);
                let scripted = match kind {
                    SecretStoreKind::Keyring => &self.keyring,
                    SecretStoreKind::File => &self.file,
                };
                match scripted {
                    Ok(Some(s)) => Ok(Some(Password::new(s))),
                    Ok(None) => Ok(None),
                    Err(e) => Err(SecretError::KeyringUnavailable { reason: e.clone() }),
                }
            }
        }
    }

    fn store_script(
        keyring: Result<Option<&str>, String>,
        file: Result<Option<&str>, String>,
    ) -> FakeStores {
        FakeStores {
            calls: std::sync::Mutex::new(Vec::new()),
            keyring: keyring.map(|o| o.map(String::from)),
            file: file.map(|o| o.map(String::from)),
        }
    }

    #[test]
    fn fallback_uses_the_configured_store_first() {
        // Story 9.2 review E: a hit in the configured store never touches
        // the other one.
        let stores = store_script(Ok(Some("pw")), Ok(None));
        let result = load_password_fallback(SecretStoreKind::Keyring, "abc", stores.load_fn());
        assert!(result.expect("load").is_some());
        assert_eq!(stores.calls.lock().expect("calls").as_slice(), &[SecretStoreKind::Keyring]);
    }

    #[test]
    fn fallback_tries_the_other_store_on_a_miss() {
        // A clean miss in the configured store falls through to the other.
        let stores = store_script(Ok(None), Ok(Some("pw")));
        let result = load_password_fallback(SecretStoreKind::Keyring, "abc", stores.load_fn());
        assert!(result.expect("load").is_some());
        assert_eq!(
            stores.calls.lock().expect("calls").as_slice(),
            &[SecretStoreKind::Keyring, SecretStoreKind::File]
        );
        // The other direction: file configured, keyring second.
        let stores = store_script(Ok(Some("pw")), Ok(None));
        let result = load_password_fallback(SecretStoreKind::File, "abc", stores.load_fn());
        assert!(result.expect("load").is_some());
        assert_eq!(
            stores.calls.lock().expect("calls").as_slice(),
            &[SecretStoreKind::File, SecretStoreKind::Keyring]
        );
    }

    #[test]
    fn fallback_tries_the_other_store_on_a_failure() {
        // A failed configured store (keyring unavailable, say) falls
        // through to the other — a password saved there still connects.
        let stores = store_script(Err("no provider".into()), Ok(Some("pw")));
        let result = load_password_fallback(SecretStoreKind::Keyring, "abc", stores.load_fn());
        assert!(result.expect("load").is_some());
        assert_eq!(
            stores.calls.lock().expect("calls").as_slice(),
            &[SecretStoreKind::Keyring, SecretStoreKind::File]
        );
    }

    #[test]
    fn fallback_reports_a_clean_miss_as_none() {
        // Both stores clean-miss: Ok(None) — the caller parks on "missing
        // password", not on a store failure.
        let stores = store_script(Ok(None), Ok(None));
        let result = load_password_fallback(SecretStoreKind::Keyring, "abc", stores.load_fn());
        assert!(result.expect("load").is_none());
        assert_eq!(
            stores.calls.lock().expect("calls").as_slice(),
            &[SecretStoreKind::Keyring, SecretStoreKind::File]
        );
    }

    #[test]
    fn fallback_reports_a_store_failure() {
        // A miss plus a failure anywhere is a failure — the caller retries
        // instead of parking on "missing password".
        let stores = store_script(Ok(None), Err("no provider".into()));
        assert!(load_password_fallback(SecretStoreKind::Keyring, "abc", stores.load_fn()).is_err());
        let stores = store_script(Err("no provider".into()), Ok(None));
        assert!(load_password_fallback(SecretStoreKind::Keyring, "abc", stores.load_fn()).is_err());
    }

    #[test]
    fn a_saved_password_turns_only_login_parks_into_a_retry() {
        let lost = session_end_action(None);
        for (action, expected) in [
            (DriverFeedAction::Park(NetworkFeedStatus::PasswordNeeded), lost.clone()),
            (DriverFeedAction::Park(NetworkFeedStatus::LoginRefused), lost.clone()),
            (lost.clone(), lost),
            (
                DriverFeedAction::Park(NetworkFeedStatus::CertificateNotTrusted),
                DriverFeedAction::Park(NetworkFeedStatus::CertificateNotTrusted),
            ),
            (
                DriverFeedAction::Retry(NetworkFeedStatus::HostUnreachable),
                DriverFeedAction::Retry(NetworkFeedStatus::HostUnreachable),
            ),
        ] {
            assert_eq!(after_password_saved(action.clone()), expected, "{action:?}");
        }
    }
}
