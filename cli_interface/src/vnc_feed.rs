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
use pouncelot_config::VncLoginKind;
use vnc_client::{VncError, VncLogin};
use windowing::NetworkFeedStatus;

/// Short overlay reasons (INV: the full text goes to the log, the pill
/// shows one line). None of them may ever contain a password.
const REASON_CONNECTION_LOST: &str = "the connection was lost";
const REASON_PROTOCOL: &str = "the host sent an invalid protocol response";
const REASON_SCREEN_TOO_LARGE: &str = "the host's screen size is not supported";
const REASON_MISSING_PASSWORD: &str = "no password saved for this source";
const REASON_STORE_UNAVAILABLE: &str = "the password store is unavailable";

/// What the capture thread does when a VNC feed cannot deliver video:
/// give up until the user acts ([`VncFeedAction::Park`]) or keep retrying
/// with the shared [`ReconnectBackoff`](crate::ReconnectBackoff)
/// ([`VncFeedAction::Retry`]).
///
/// Both variants carry the [`NetworkFeedStatus`] the overlay should show —
/// the reason the feed is down, in one line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VncFeedAction {
    /// Stop the auto-reconnect: `status` is what the overlay shows until
    /// the user re-selects the feed or edits it. No amount of retrying
    /// fixes a missing password or a refused login.
    Park(NetworkFeedStatus),
    /// Transient failure: publish `status`, then retry with backoff.
    Retry(NetworkFeedStatus),
}

impl VncFeedAction {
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
pub fn session_end_action(err: Option<&VncError>) -> VncFeedAction {
    match err {
        // The connection died without a recorded error: a lost or reset
        // link is the normal case, and retrying is exactly right.
        None => VncFeedAction::Retry(NetworkFeedStatus::StreamFailed {
            reason: REASON_CONNECTION_LOST.to_string(),
        }),
        // Login failures: the user must fix the credentials — retrying
        // cannot help and would hammer a host that just said "no".
        Some(VncError::LoginRefused { .. }) | Some(VncError::ArdLoginFailed { .. }) => {
            VncFeedAction::Park(NetworkFeedStatus::LoginRefused)
        }
        // A desktop size the driver refuses never becomes supported by
        // retrying; the user has to shrink the server's desktop.
        Some(VncError::ScreenTooLarge) => VncFeedAction::Park(NetworkFeedStatus::StreamFailed {
            reason: REASON_SCREEN_TOO_LARGE.to_string(),
        }),
        // The host was not reachable, or spoke broken protocol: both are
        // transient — the host may come back, the glitch may pass.
        Some(VncError::CannotReachHost { .. }) => {
            VncFeedAction::Retry(NetworkFeedStatus::HostUnreachable)
        }
        Some(VncError::Protocol(_)) => VncFeedAction::Retry(NetworkFeedStatus::StreamFailed {
            reason: REASON_PROTOCOL.to_string(),
        }),
    }
}

/// Overlay status for a source whose password was never saved. The plan's
/// design note asks for a "Login refused"-style message saying no password
/// is saved; [`NetworkFeedStatus::LoginRefused`] cannot carry that text
/// ("Login refused — check the password" would send the user looking for a
/// password that does not exist), so the clear `StreamFailed` reason is
/// used instead — the action still parks.
pub fn missing_password_action() -> VncFeedAction {
    VncFeedAction::Park(NetworkFeedStatus::StreamFailed {
        reason: REASON_MISSING_PASSWORD.to_string(),
    })
}

/// Overlay status for a secret-store failure (keyring unavailable, locked,
/// ...). Unlike a wrong password this CAN fix itself — the keyring may come
/// back or get unlocked — so the action retries.
pub fn store_failed_action() -> VncFeedAction {
    VncFeedAction::Retry(NetworkFeedStatus::StreamFailed {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn err_login_refused() -> VncError {
        VncError::LoginRefused {
            host: "desktop".into(),
            reason: "password mismatch".into(),
        }
    }

    // ---- session_end_action: which errors park, which retry (C1) ----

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
        // The reason says no password is SAVED — not "check the password",
        // which would send the user looking for a credential that does
        // not exist.
        assert_eq!(
            action.status(),
            &NetworkFeedStatus::StreamFailed {
                reason: REASON_MISSING_PASSWORD.to_string()
            }
        );
    }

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
}