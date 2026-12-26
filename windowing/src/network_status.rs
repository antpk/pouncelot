//! Network feed status for the overlay status line (story 5.1).
//!
//! The capture thread publishes [`NetworkFeedStatus`] values for the active
//! network feed — gamestream or VNC (story 9.2) — through the winit
//! event-loop proxy (see `WindowCommand::SetNetworkStatus`); the overlay
//! stores the latest value and renders it as a bottom-left pill. V4L2 and
//! mock feeds publish `None` and show nothing new on screen.
//!
//! The event loop only ever reads the latest value from the overlay field —
//! no I/O, no channel access, no allocation on the render path (INV-1).

/// Connection state of the active network feed (GameStream or VNC).
///
/// Published by the capture thread, rendered by the overlay. The reconnect
/// countdown arrives as a fresh `Reconnecting` value once per elapsed second,
/// so the displayed number ticks without the event loop doing any timing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetworkFeedStatus {
    /// Session setup in progress (identity, certificate, serverinfo,
    /// applist, resume/launch, session start).
    Connecting,
    /// Stream is up and frames are flowing.
    Streaming,
    /// The host has no pinned certificate — pairing is required before the
    /// feed can connect. The capture thread does not retry this state.
    NotPaired { host: String },
    /// The host could not be reached (offline, timeout, or TLS failure).
    /// The capture thread keeps retrying with exponential backoff.
    HostUnreachable,
    /// The host answered but the stream could not start (it refused the
    /// launch, the app is missing, or the session failed). Details are in
    /// the log; the short reason is shown.
    StreamFailed { reason: String },
    /// The host rejected the login credentials (VNC feeds, story 9.2): a
    /// wrong password, or a login method the client cannot provide. The
    /// capture thread does not retry this state — the user must fix the
    /// credentials (story 9.4 stores them in the secret store).
    LoginRefused,
    /// The host offers no VNC password login (plan L4): a password
    /// source can never log in here, so retrying or typing a VNC password
    /// cannot help — the user must change the source's login kind. The
    /// capture thread does not retry this state. `apple` is true when
    /// the host is a Mac that wants the Apple Screen Sharing login.
    PasswordLoginUnavailable { apple: bool },
    /// The host wants a password but this source has none saved (plan
    /// E1/E2): a "No password" login whose host demands one, or a host
    /// that only offers an Apple login. The capture thread does not retry
    /// — the overlay asks for the password (centred request, built from
    /// the settings key hint) and a password save restarts the feed.
    PasswordNeeded,
    /// The server's certificate is not trusted (story 10, rows S5/S6):
    /// another CA, none for a private CA, or a wrong name. The capture
    /// thread does not retry — the user points the source at a CA file.
    CertificateNotTrusted,
    /// The server demands encryption and no TLS port is set (story 10,
    /// row S10). The capture thread does not retry — the user must set
    /// the TLS port.
    EncryptionRequired,
    /// The session keeps closing within 10 s of its first picture (story
    /// 10, row S11): a second viewer takes the screen over. Retrying
    /// would make two viewers fight, so the capture thread parks.
    ScreenBusy,
    /// Connected, but the machine is not showing a picture (story 10,
    /// row S13): the session is kept, the user checks the machine.
    NoPicture,
    /// The VM is stopped. The capture thread asks again.
    VmStopped,
    /// The VM is paused. The capture thread asks again.
    VmPaused,
    /// Another viewer holds the console. The capture thread asks again.
    ConsoleInUse,
    /// The console keeps closing soon after its picture. The capture
    /// thread parks.
    ConsoleKeepsClosing,
    /// The server has no such VM. The capture thread parks.
    VmNotFound,
    /// Incus refused access. The capture thread parks.
    IncusRefused,
    /// A previous session died; the capture thread is waiting out the
    /// current backoff delay before the next attempt.
    Reconnecting {
        /// 1-based attempt number about to be made after the delay.
        attempt: u32,
        /// Whole seconds left in the current backoff delay.
        retry_in_secs: u64,
    },
    /// A driver's own words, for what only its kind of source can say.
    /// `text` is the line in the corner; `request`, if any, is shown large
    /// in the middle of the screen.
    Message {
        text: String,
        tone: StatusTone,
        request: Option<String>,
    },
}

/// The feeling of a [`NetworkFeedStatus::Message`]: which colour the pill
/// takes. `Waiting` is the blue of [`NetworkFeedStatus::Connecting`],
/// `NeedsUser` the orange of [`NetworkFeedStatus::PasswordNeeded`], and
/// `Failed` the red of [`NetworkFeedStatus::LoginRefused`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusTone {
    /// Still working toward a picture — nothing has broken yet.
    Waiting,
    /// The user must act before the feed can continue.
    NeedsUser,
    /// The attempt failed — the user fixes something, or the source parks.
    Failed,
}

impl NetworkFeedStatus {
    /// The overlay string for this state.
    pub fn display(&self) -> String {
        match self {
            Self::Connecting => "Connecting…".to_string(),
            Self::Streaming => "Streaming".to_string(),
            Self::NotPaired { host } => {
                format!("Not paired — run pouncelot pair {}", host)
            }
            Self::HostUnreachable => "Host unreachable".to_string(),
            Self::StreamFailed { reason } => format!("Stream failed: {reason}"),
            Self::LoginRefused => "Login refused — check the password".to_string(),
            Self::PasswordLoginUnavailable { apple } => {
                if *apple {
                    "This Mac needs the Apple login".to_string()
                } else {
                    "This host has no VNC password login".to_string()
                }
            }
            Self::PasswordNeeded => "Waiting for a password".to_string(),
            Self::CertificateNotTrusted => {
                "Certificate not trusted — check the CA file".to_string()
            }
            Self::EncryptionRequired => {
                "Server requires encryption — set the TLS port".to_string()
            }
            Self::ScreenBusy => {
                "Connection keeps closing — another viewer may be using this screen".to_string()
            }
            Self::NoPicture => "Connected — the machine is not showing a picture".to_string(),
            Self::VmStopped => "VM is stopped".to_string(),
            Self::VmPaused => "VM is paused".to_string(),
            Self::ConsoleInUse => "Console is in use by another viewer".to_string(),
            Self::ConsoleKeepsClosing => "Console keeps closing".to_string(),
            Self::VmNotFound => "VM not found".to_string(),
            Self::IncusRefused => "Incus refused access".to_string(),
            Self::Reconnecting {
                attempt,
                retry_in_secs,
            } => format!(
                "Reconnecting in {}s (attempt {})",
                retry_in_secs, attempt
            ),
            Self::Message { text, .. } => text.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connecting_displays() {
        assert_eq!(NetworkFeedStatus::Connecting.display(), "Connecting…");
    }

    #[test]
    fn streaming_displays() {
        assert_eq!(NetworkFeedStatus::Streaming.display(), "Streaming");
    }

    #[test]
    fn not_paired_displays_hint_with_host() {
        let status = NetworkFeedStatus::NotPaired {
            host: "192.168.1.50".to_string(),
        };
        assert_eq!(
            status.display(),
            "Not paired — run pouncelot pair 192.168.1.50"
        );
    }

    #[test]
    fn host_unreachable_displays() {
        assert_eq!(NetworkFeedStatus::HostUnreachable.display(), "Host unreachable");
    }

    #[test]
    fn login_refused_displays() {
        // Story 9.2: a VNC host that rejects the credentials.
        assert_eq!(
            NetworkFeedStatus::LoginRefused.display(),
            "Login refused — check the password"
        );
    }

    #[test]
    fn password_login_unavailable_displays() {
        // Plan L4: the wrong-login-type states name the fix instead of
        // "check the password" — there is no password to check.
        assert_eq!(
            NetworkFeedStatus::PasswordLoginUnavailable { apple: true }.display(),
            "This Mac needs the Apple login"
        );
        assert_eq!(
            NetworkFeedStatus::PasswordLoginUnavailable { apple: false }.display(),
            "This host has no VNC password login"
        );
    }

    #[test]
    fn password_needed_displays() {
        // Plan E1/E2: the host wants a password this source has not got.
        // The pill asks for one — not "check the password", which would
        // send the user looking for a credential that does not exist.
        assert_eq!(
            NetworkFeedStatus::PasswordNeeded.display(),
            "Waiting for a password"
        );
    }

    #[test]
    fn reconnecting_displays_countdown_and_attempt() {
        let status = NetworkFeedStatus::Reconnecting {
            attempt: 3,
            retry_in_secs: 4,
        };
        assert_eq!(status.display(), "Reconnecting in 4s (attempt 3)");
    }

    #[test]
    fn spice_statuses_display() {
        // Story 10 rows S5/S6, S10, S11, S13: each names its own fix in
        // one line, like the other park states.
        let table: [(NetworkFeedStatus, &str); 4] = [
            (
                NetworkFeedStatus::CertificateNotTrusted,
                "Certificate not trusted — check the CA file",
            ),
            (
                NetworkFeedStatus::EncryptionRequired,
                "Server requires encryption — set the TLS port",
            ),
            (
                NetworkFeedStatus::ScreenBusy,
                "Connection keeps closing — another viewer may be using this screen",
            ),
            (
                NetworkFeedStatus::NoPicture,
                "Connected — the machine is not showing a picture",
            ),
        ];
        for (status, expected) in table {
            assert_eq!(status.display(), expected, "{status:?}");
        }
    }

    #[test]
    fn incus_statuses_display() {
        let table: [(NetworkFeedStatus, &str); 6] = [
            (NetworkFeedStatus::VmStopped, "VM is stopped"),
            (NetworkFeedStatus::VmPaused, "VM is paused"),
            (NetworkFeedStatus::ConsoleInUse, "Console is in use by another viewer"),
            (NetworkFeedStatus::ConsoleKeepsClosing, "Console keeps closing"),
            (NetworkFeedStatus::VmNotFound, "VM not found"),
            (NetworkFeedStatus::IncusRefused, "Incus refused access"),
        ];
        for (status, expected) in table {
            assert_eq!(status.display(), expected, "{status:?}");
        }
    }

    #[test]
    fn status_equality_for_dedup() {
        // The overlay skips the generation bump when the new status equals
        // the stored one; make sure the derived equality behaves.
        assert_eq!(
            NetworkFeedStatus::Reconnecting { attempt: 1, retry_in_secs: 1 },
            NetworkFeedStatus::Reconnecting { attempt: 1, retry_in_secs: 1 }
        );
        assert_ne!(
            NetworkFeedStatus::Reconnecting { attempt: 1, retry_in_secs: 1 },
            NetworkFeedStatus::Reconnecting { attempt: 2, retry_in_secs: 2 }
        );
    }
}