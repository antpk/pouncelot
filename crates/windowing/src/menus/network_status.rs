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
    /// The VM is stopped or paused and can be started or resumed from here:
    /// the overlay shows the button for `action`. `vm` is
    /// "remote/project/instance", so that a click acts on the machine the
    /// message is about and no other. `problem` says why the last try of
    /// this action did not work.
    VmActionable { vm: String, action: VmAction, problem: Option<ActionProblem> },
    /// A start or resume the user asked for is running.
    VmActing(VmAction),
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

/// What the button beside a VM's status does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VmAction {
    /// Start a stopped VM.
    Start,
    /// Let a paused VM go on.
    Resume,
}

impl VmAction {
    /// The text on the button.
    pub(crate) fn button_label(self) -> &'static str {
        match self {
            Self::Start => "Start VM",
            Self::Resume => "Resume VM",
        }
    }
}

/// Why a start or resume of a VM the user asked for did not work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActionProblem {
    /// This login may not start or resume VMs.
    NotAllowed,
    /// The server has no such VM.
    NotFound,
    /// The server tried and failed; its short reason.
    Failed(String),
    /// The server gave no answer.
    ServerGone,
    /// It was not over within the time limit.
    TimedOut,
}

impl ActionProblem {
    /// Whether trying again can help, so that the button comes back.
    pub fn may_try_again(&self) -> bool {
        !matches!(self, Self::NotAllowed | Self::NotFound)
    }

    fn display(&self, action: VmAction) -> String {
        let (verb, doing, done) = match action {
            VmAction::Start => ("start", "starting", "started"),
            VmAction::Resume => ("resume", "resuming", "resumed"),
        };
        match self {
            Self::NotAllowed => format!("This Incus login may not {verb} VMs"),
            Self::NotFound => format!("Could not {verb}: VM not found"),
            Self::Failed(reason) => format!("Could not {verb} the VM: {reason}"),
            Self::ServerGone => format!("The server did not answer while the VM was {doing}"),
            Self::TimedOut => format!("The VM has not {done} yet"),
        }
    }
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
    /// The VM and the action of the button, when one is offered.
    pub fn offered_action(&self) -> Option<(&str, VmAction)> {
        match self {
            Self::VmActionable { vm, action, problem } => problem
                .as_ref()
                .is_none_or(ActionProblem::may_try_again)
                .then_some((vm.as_str(), *action)),
            _ => None,
        }
    }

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
            Self::VmStopped
            | Self::VmActionable { action: VmAction::Start, problem: None, .. } => {
                "VM is stopped".to_string()
            }
            Self::VmPaused
            | Self::VmActionable { action: VmAction::Resume, problem: None, .. } => {
                "VM is paused".to_string()
            }
            Self::VmActionable { action, problem: Some(problem), .. } => problem.display(*action),
            Self::VmActing(VmAction::Start) => "Starting…".to_string(),
            Self::VmActing(VmAction::Resume) => "Resuming…".to_string(),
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
    fn vnc_statuses_display() {
        // Story 9.2: the network feed statuses that name their own fix.
        let table: [(NetworkFeedStatus, &str); 8] = [
            (NetworkFeedStatus::Connecting, "Connecting…"),
            (NetworkFeedStatus::Streaming, "Streaming"),
            (
                NetworkFeedStatus::NotPaired { host: "192.168.1.50".to_string() },
                "Not paired — run pouncelot pair 192.168.1.50",
            ),
            (NetworkFeedStatus::HostUnreachable, "Host unreachable"),
            // Story 9.2: a VNC host that rejects the credentials.
            (NetworkFeedStatus::LoginRefused, "Login refused — check the password"),
            // Plan L4: the wrong-login-type states name the fix instead of
            // "check the password" — there is no password to check.
            (
                NetworkFeedStatus::PasswordLoginUnavailable { apple: true },
                "This Mac needs the Apple login",
            ),
            (
                NetworkFeedStatus::PasswordLoginUnavailable { apple: false },
                "This host has no VNC password login",
            ),
            // Plan E1/E2: the host wants a password this source has not got.
            // The pill asks for one — not "check the password", which would
            // send the user looking for a credential that does not exist.
            (NetworkFeedStatus::PasswordNeeded, "Waiting for a password"),
        ];
        for (status, expected) in table {
            assert_eq!(status.display(), expected, "{status:?}");
        }

        // Reconnecting has a dynamic format with attempt and countdown.
        let status = NetworkFeedStatus::Reconnecting { attempt: 3, retry_in_secs: 4 };
        assert_eq!(status.display(), "Reconnecting in 4s (attempt 3)", "{status:?}");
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
    fn start_and_resume_say_their_own_words() {
        use VmAction::{Resume, Start};
        assert_eq!(Start.button_label(), "Start VM");
        assert_eq!(Resume.button_label(), "Resume VM");
        let offered = |action, problem| NetworkFeedStatus::VmActionable {
            vm: "r/p/vm".to_string(),
            action,
            problem,
        };
        assert_eq!(offered(Start, None).display(), "VM is stopped");
        assert_eq!(offered(Resume, None).display(), "VM is paused");
        assert_eq!(offered(Resume, None).offered_action(), Some(("r/p/vm", Resume)));
        for (action, text) in [(Start, "Starting…"), (Resume, "Resuming…")] {
            assert_eq!(NetworkFeedStatus::VmActing(action).display(), text);
            assert_eq!(NetworkFeedStatus::VmActing(action).offered_action(), None);
        }
        let failed = || ActionProblem::Failed("no memory".to_string());
        for (action, problem, text, again) in [
            (Start, ActionProblem::NotAllowed, "This Incus login may not start VMs", false),
            (Start, ActionProblem::NotFound, "Could not start: VM not found", false),
            (Start, failed(), "Could not start the VM: no memory", true),
            (Start, ActionProblem::ServerGone, "The server did not answer while the VM was starting", true),
            (Start, ActionProblem::TimedOut, "The VM has not started yet", true),
            (Resume, ActionProblem::NotAllowed, "This Incus login may not resume VMs", false),
            (Resume, ActionProblem::NotFound, "Could not resume: VM not found", false),
            (Resume, failed(), "Could not resume the VM: no memory", true),
            (Resume, ActionProblem::ServerGone, "The server did not answer while the VM was resuming", true),
            (Resume, ActionProblem::TimedOut, "The VM has not resumed yet", true),
        ] {
            let status = offered(action, Some(problem));
            assert_eq!(status.display(), text);
            assert_eq!(status.offered_action(), again.then_some(("r/p/vm", action)), "{text}");
        }
    }
}
