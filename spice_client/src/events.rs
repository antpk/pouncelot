//! What a channel event means for the session (plan rows L3, L4, T2, T3, T5,
//! E1-E3). Pure: the session passes in what it knows.

use spice_client_glib::ChannelEvent;

use crate::target::SpiceError;

/// What the session knows when the main or display channel reports an event.
pub(crate) struct Context<'a> {
    pub host: &'a str,
    /// The main channel has been open: the server spoke SPICE and let us in.
    pub was_open: bool,
    pub password_given: bool,
    pub tls: bool,
    /// The session runs on a local Unix socket: it has no TLS to ask
    /// for, so a bare connect error is a lost connection (plan task 3).
    pub local: bool,
    /// The text of `Channel::error()`, if there is one.
    pub reason: Option<String>,
}

/// The error that ends the session, or `None` when the event is not an end.
pub(crate) fn session_error(event: ChannelEvent, context: Context<'_>) -> Option<SpiceError> {
    let host = context.host.to_string();
    let no_answer = || SpiceError::Protocol("no answer from a SPICE server".to_string());
    Some(match event {
        ChannelEvent::None | ChannelEvent::Opened | ChannelEvent::Switching => return None,
        ChannelEvent::ErrorTls => SpiceError::UntrustedCertificate { host },
        // The library does not say whether the password was wrong or missing.
        ChannelEvent::ErrorAuth if context.password_given => SpiceError::LoginRefused {
            host,
            reason: "the server did not accept the password".to_string(),
        },
        ChannelEvent::ErrorAuth => SpiceError::PasswordRequired { host },
        // A local socket has no TLS to ask for: the same event that
        // means "encryption required" over TCP is a connection that
        // ended (plan task 3).
        ChannelEvent::ErrorConnect if context.reason.is_none() && context.local => {
            SpiceError::ConnectionLost { host }
        }
        // No reason means the server asked for encryption (row T5), for all
        // channels or, with the main one already open, for this one.
        ChannelEvent::ErrorConnect if context.reason.is_none() && !context.tls => {
            SpiceError::EncryptionRequired { host }
        }
        _ if context.was_open => SpiceError::ConnectionLost { host },
        ChannelEvent::ErrorConnect => match context.reason {
            Some(reason) => SpiceError::CannotReachHost { host, reason },
            None => SpiceError::CannotReachHost { host, reason: "no reason given".to_string() },
        },
        _ => no_answer(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn error(event: ChannelEvent, was_open: bool, password_given: bool, tls: bool, reason: Option<&str>) -> Option<SpiceError> {
        error_local(event, was_open, password_given, tls, false, reason)
    }

    fn error_local(event: ChannelEvent, was_open: bool, password_given: bool, tls: bool, local: bool, reason: Option<&str>) -> Option<SpiceError> {
        let reason = reason.map(str::to_string);
        session_error(event, Context { host: "h", was_open, password_given, tls, local, reason })
    }

    #[test]
    fn each_event_has_its_meaning() {
        use ChannelEvent::*;
        let host = || "h".to_string();
        for quiet in [None, Opened, Switching] {
            assert_eq!(error(quiet, false, false, false, Option::None), Option::None);
        }
        let refused = SpiceError::CannotReachHost { host: host(), reason: "refused".to_string() };
        assert_eq!(error(ErrorConnect, false, false, false, Some("refused")), Some(refused));
        assert_eq!(
            error(ErrorConnect, false, false, false, Option::None),
            Some(SpiceError::EncryptionRequired { host: host() })
        );
        assert!(matches!(
            error(ErrorConnect, false, false, true, Option::None),
            Some(SpiceError::CannotReachHost { .. })
        ));
        assert!(matches!(error(ErrorAuth, false, true, false, Option::None), Some(SpiceError::LoginRefused { .. })));
        assert!(matches!(error(ErrorAuth, false, false, false, Option::None), Some(SpiceError::PasswordRequired { .. })));
        assert!(matches!(error(ErrorTls, false, false, true, Option::None), Some(SpiceError::UntrustedCertificate { .. })));
        assert!(matches!(error(ErrorConnect, true, false, false, Option::None), Some(SpiceError::EncryptionRequired { .. })));
        for end in [Closed, ErrorConnect, ErrorLink, ErrorIo] {
            let lost = SpiceError::ConnectionLost { host: host() };
            assert_eq!(error(end, true, true, false, Some("gone")), Some(lost), "{end:?}");
        }
        for silent in [Closed, ErrorLink, ErrorIo] {
            assert!(matches!(error(silent, false, true, false, Option::None), Some(SpiceError::Protocol(_))), "{silent:?}");
        }
    }

    #[test]
    fn a_local_socket_never_asks_for_encryption() {
        use ChannelEvent::*;
        // Plan task 3: over a Unix socket a bare ErrorConnect is a lost
        // connection, not EncryptionRequired — with the main channel
        // open or not.
        let lost = || SpiceError::ConnectionLost { host: "h".to_string() };
        assert_eq!(
            error_local(ErrorConnect, false, false, false, true, Option::None),
            Some(lost())
        );
        assert_eq!(
            error_local(ErrorConnect, true, false, false, true, Option::None),
            Some(lost())
        );
        // With a reason the OS text still decides: it is a reach problem.
        assert!(matches!(
            error_local(ErrorConnect, false, false, false, true, Some("no such file")),
            Some(SpiceError::CannotReachHost { .. })
        ));
        // The other events keep their meaning on a local socket.
        assert!(matches!(error_local(ErrorAuth, false, false, false, true, Option::None), Some(SpiceError::PasswordRequired { .. })));
        assert!(matches!(error_local(ErrorTls, false, false, false, true, Option::None), Some(SpiceError::UntrustedCertificate { .. })));
        // A Closed before the main channel opened is no answer, as over TCP.
        assert!(matches!(error_local(Closed, false, false, false, true, Option::None), Some(SpiceError::Protocol(_))));
    }
}
