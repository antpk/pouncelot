//! Decisions for an Incus source (plan rows O2, O4, O5, O6): what to do
//! after an open failed or a session ended. Pure: no I/O, threads or clock.

use std::time::Duration;

use incus_client::api::ApiError;
use windowing::NetworkFeedStatus;

use crate::driver_feed::{DriverFeedAction, REASON_PROTOCOL};

/// How often a stopped or paused VM is asked about again (O2).
const VM_DOWN_DELAY: Duration = Duration::from_secs(2);
/// How often a console that is probably still our own is asked for again (O4).
const OWN_END_DELAY: Duration = Duration::from_millis(500);
/// How often a console held by another viewer is asked for again (O4).
const IN_USE_DELAY: Duration = Duration::from_secs(10);
/// A picture that lasted less than this makes a session short (O5).
const SHORT_SESSION: Duration = Duration::from_secs(5);
/// This many short sessions in a row park the feed (O5).
const SHORT_LIMIT: u32 = 2;

/// What follows a failed open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Next {
    /// Show `status`, wait `delay`, ask again. No backoff.
    Wait {
        status: NetworkFeedStatus,
        delay: Duration,
    },
    /// The ordinary park or retry.
    End(DriverFeedAction),
}

/// Decides what follows a failed console open. `ours` says that the
/// server may still hold a console of our own for this VM.
pub fn after_open_failed(error: &ApiError, ours: bool) -> Next {
    let wait = |status, delay| Next::Wait { status, delay };
    match error {
        ApiError::Stopped => wait(NetworkFeedStatus::VmStopped, VM_DOWN_DELAY),
        ApiError::Paused => wait(NetworkFeedStatus::VmPaused, VM_DOWN_DELAY),
        ApiError::InUse => {
            if ours {
                wait(NetworkFeedStatus::Connecting, OWN_END_DELAY)
            } else {
                wait(NetworkFeedStatus::ConsoleInUse, IN_USE_DELAY)
            }
        }
        ApiError::Files(_)
        | ApiError::Unreachable
        | ApiError::Certificate
        | ApiError::Refused
        | ApiError::NotFound
        | ApiError::Protocol
        | ApiError::LocalSocket
        | ApiError::Unsupported => Next::End(error_action(error)),
    }
}

/// The park or retry for an Incus error.
pub fn error_action(error: &ApiError) -> DriverFeedAction {
    use DriverFeedAction::{Park, Retry};
    let failed = |reason: &str| NetworkFeedStatus::StreamFailed {
        reason: reason.to_string(),
    };
    match error {
        ApiError::Unreachable => Retry(NetworkFeedStatus::HostUnreachable),
        ApiError::Protocol => Retry(failed(REASON_PROTOCOL)),
        ApiError::LocalSocket => Retry(failed("a local socket could not be made")),
        ApiError::Unsupported => Park(failed("Incus VMs do not work on this system yet")),
        ApiError::Certificate => Park(NetworkFeedStatus::CertificateNotTrusted),
        ApiError::Refused => Park(NetworkFeedStatus::IncusRefused),
        ApiError::NotFound => Park(NetworkFeedStatus::VmNotFound),
        ApiError::Files(_) => Park(failed("the Incus client files cannot be used")),
        ApiError::Stopped => Retry(NetworkFeedStatus::VmStopped),
        ApiError::Paused => Retry(NetworkFeedStatus::VmPaused),
        ApiError::InUse => Retry(NetworkFeedStatus::ConsoleInUse),
    }
}

/// Counts short sessions in a row (O5).
#[derive(Debug, Default)]
pub struct ShortSessions {
    count: u32,
}

impl ShortSessions {
    /// A session ended with `action`; returns what to do instead.
    /// `first_picture` is the time since the first picture, `None` when
    /// there was none. `waited` says this session had to wait for the VM
    /// or the console before it opened.
    pub fn ended(
        &mut self,
        first_picture: Option<Duration>,
        waited: bool,
        action: DriverFeedAction,
    ) -> DriverFeedAction {
        if waited {
            self.count = 0;
        }
        let long = first_picture.is_some_and(|shown| shown >= SHORT_SESSION);
        // A server that was away says nothing about the console.
        let away = first_picture.is_none()
            && action == DriverFeedAction::Retry(NetworkFeedStatus::HostUnreachable);
        if long || away || action.parks() {
            self.count = 0;
        } else if first_picture.is_some() {
            self.count += 1;
            if self.count >= SHORT_LIMIT {
                self.count = 0;
                return DriverFeedAction::Park(NetworkFeedStatus::ConsoleKeepsClosing);
            }
        }
        action
    }

    /// The user selected the source again: the count starts over.
    pub fn reselected(&mut self) {
        self.count = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use incus_client::tls::TlsFilesError;
    use DriverFeedAction::{Park, Retry};
    use NetworkFeedStatus as Status;

    fn secs(seconds: f64) -> Duration {
        Duration::from_secs_f64(seconds)
    }

    fn failed(reason: &str) -> Status {
        Status::StreamFailed {
            reason: reason.to_string(),
        }
    }

    fn files() -> ApiError {
        ApiError::Files(TlsFilesError::RemoteName)
    }

    /// The errors that are a plain park or retry, with their action.
    fn plain_errors() -> [(ApiError, DriverFeedAction); 8] {
        [
            (ApiError::Unreachable, Retry(Status::HostUnreachable)),
            (ApiError::Protocol, Retry(failed(REASON_PROTOCOL))),
            (ApiError::LocalSocket, Retry(failed("a local socket could not be made"))),
            (ApiError::Unsupported, Park(failed("Incus VMs do not work on this system yet"))),
            (ApiError::Certificate, Park(Status::CertificateNotTrusted)),
            (ApiError::Refused, Park(Status::IncusRefused)),
            (ApiError::NotFound, Park(Status::VmNotFound)),
            (files(), Park(failed("the Incus client files cannot be used"))),
        ]
    }

    #[test]
    fn every_error_has_its_action() {
        let waiting = [
            (ApiError::Stopped, Retry(Status::VmStopped)),
            (ApiError::Paused, Retry(Status::VmPaused)),
            (ApiError::InUse, Retry(Status::ConsoleInUse)),
        ];
        for (error, expected) in plain_errors().into_iter().chain(waiting) {
            assert_eq!(error_action(&error), expected, "{error:?}");
        }
    }

    #[test]
    fn a_failed_open_waits_or_ends() {
        for (error, action) in plain_errors() {
            assert_eq!(after_open_failed(&error, false), Next::End(action), "{error:?}");
        }
        for (error, status) in [
            (ApiError::Stopped, Status::VmStopped),
            (ApiError::Paused, Status::VmPaused),
        ] {
            let delay = secs(2.0);
            assert_eq!(after_open_failed(&error, true), Next::Wait { status, delay });
        }
    }

    #[test]
    fn a_console_in_use_is_quiet_just_after_our_own_session() {
        let own = (Status::Connecting, secs(0.5));
        let other = (Status::ConsoleInUse, secs(10.0));
        for (ours, (status, delay)) in [(false, other), (true, own)] {
            assert_eq!(
                after_open_failed(&ApiError::InUse, ours),
                Next::Wait { status, delay },
                "{ours}"
            );
        }
    }

    #[test]
    fn two_short_sessions_in_a_row_park() {
        let lost = Retry(Status::HostUnreachable);
        let park = Park(Status::ConsoleKeepsClosing);
        let refused = Park(Status::IncusRefused);
        // (first picture, waited, action given, action expected)
        let short = (Some(secs(1.0)), false, lost.clone(), lost.clone());
        let parked = (Some(secs(4.9)), false, lost.clone(), park);
        let long = (Some(secs(5.0)), false, lost.clone(), lost.clone());
        let waited = (Some(secs(1.0)), true, lost.clone(), lost.clone());
        let broken = Retry(failed("x"));
        let none = (None, false, broken.clone(), broken);
        let away = (None, false, lost.clone(), lost);
        let short_park = (Some(secs(1.0)), false, refused.clone(), refused.clone());
        let none_park = (None, false, refused.clone(), refused);

        let sequences = [
            vec![short.clone(), parked.clone()],
            vec![short.clone(), long, short.clone()],
            vec![short.clone(), waited.clone(), parked.clone()],
            vec![waited, parked.clone()],
            vec![short.clone(), none, parked.clone()],
            vec![short.clone(), away, short.clone(), parked.clone()],
            vec![short.clone(), short_park, short.clone()],
            vec![short.clone(), none_park, short.clone()],
            // After a park the count starts again.
            vec![short.clone(), parked.clone(), short, parked],
        ];
        for (row, sequence) in sequences.into_iter().enumerate() {
            let mut sessions = ShortSessions::default();
            for (step, (picture, waited, given, expected)) in sequence.into_iter().enumerate() {
                let got = sessions.ended(picture, waited, given);
                assert_eq!(got, expected, "sequence {row}, step {step}");
            }
        }
    }

    #[test]
    fn selecting_the_source_again_starts_the_count_over() {
        let mut sessions = ShortSessions::default();
        let lost = Retry(Status::HostUnreachable);
        sessions.ended(Some(secs(1.0)), false, lost.clone());
        sessions.reselected();
        assert_eq!(sessions.ended(Some(secs(1.0)), false, lost.clone()), lost);
    }
}
