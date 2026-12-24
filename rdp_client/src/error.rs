//! Why a session ended, and how the library's and the server's own words
//! become one of those reasons.

use std::error::Error as StdError;
use std::io;

use ironrdp_connector::sspi::credssp::NStatusCode;
use ironrdp_connector::{ConnectorError, ConnectorErrorKind};
use ironrdp_pdu::rdp::server_error_info::{ErrorInfo, ProtocolIndependentCode};

/// Why an RDP session ended. Never carries the password (INV-3).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RdpError {
    /// No connection: wrong address, machine off, or Remote Desktop off
    /// (Windows then refuses the port).
    #[error("cannot reach the RDP server at {host}:{port} — check the address and that Remote Desktop is on ({reason})")]
    CannotReachHost {
        /// The host that was tried.
        host: String,
        /// The port that was tried.
        port: u16,
        /// What the system or the deadline said.
        reason: String,
    },
    /// No certificate is saved for this source yet. Nothing was sent.
    #[error("the RDP server's certificate has not been accepted yet ({fingerprint})")]
    UnknownCertificate {
        /// The certificate the server showed.
        fingerprint: String,
    },
    /// The server showed another certificate than the saved one. Nothing was
    /// sent.
    #[error("the RDP server's certificate has changed ({fingerprint})")]
    CertificateChanged {
        /// The certificate the server showed.
        fingerprint: String,
    },
    /// The server was reached but did not let this account in.
    #[error("the RDP server refused the login: {reason}")]
    LoginRefused {
        /// Why, as far as the server tells.
        reason: LoginRefusal,
    },
    /// Someone else logged in and took the session over.
    #[error("another connection has taken over the RDP session")]
    TakenOver,
    /// The server ended the session on purpose.
    #[error("the RDP session was ended: {reason}")]
    EndedByServer {
        /// Why, as far as the server tells.
        reason: EndReason,
    },
    /// The connection ended somewhere in the login, without a reason. Some
    /// servers do that after a wrong password, so trying again could lock
    /// the account.
    #[error("the login broke off ({0})")]
    LoginBrokeOff(String),
    /// The connection broke, or the machine went away or is restarting.
    #[error("the connection to the RDP server was lost ({0})")]
    ConnectionLost(String),
    /// The server sent something this driver cannot follow.
    #[error("RDP protocol error: {0}")]
    Protocol(String),
    /// The server asks for something this driver does not do.
    #[error("not supported by this RDP server or by Pouncelot: {0}")]
    Unsupported(String),
}

/// Why a login was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LoginRefusal {
    /// Windows does not say which of the two is wrong.
    #[error("wrong user name or password")]
    WrongPassword,
    /// The password has expired.
    #[error("the password has expired")]
    PasswordExpired,
    /// The password must be changed on the machine first.
    #[error("the password must be changed before the first login")]
    PasswordMustChange,
    /// The account is switched off.
    #[error("the account is disabled")]
    AccountDisabled,
    /// Too many wrong passwords.
    #[error("the account is locked")]
    AccountLocked,
    /// An account rule forbids it: no password set, login hours, or this
    /// computer.
    #[error("an account restriction prevents the login, for example an empty password")]
    AccountRestricted,
    /// The account may not use Remote Desktop.
    #[error("the account is not allowed to use Remote Desktop")]
    NotAllowed,
    /// Anything else, in the server's or the library's words.
    #[error("{0}")]
    Other(String),
}

/// Why the server ended a session.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EndReason {
    /// The user signed out.
    #[error("the user signed out")]
    SignedOut,
    /// An administrator, or a tool on the machine, disconnected or signed
    /// out the session.
    #[error("it was disconnected on the machine or by an administrator")]
    Administrator,
    /// The server's limit for idle sessions.
    #[error("it was idle for too long")]
    IdleTimeout,
    /// The server's limit for the length of a session.
    #[error("the time limit for the session was reached")]
    TimeLimit,
    /// Anything else, in the server's words.
    #[error("{0}")]
    Other(String),
}

/// The part of the connection sequence an error came from: the same failure
/// means different things before and during the login.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Phase {
    /// Agreeing on the security protocol.
    Negotiation,
    /// CredSSP and everything after it.
    Login,
}

/// The first I/O error behind `error`, if any.
fn io_cause<'a>(error: &'a (dyn StdError + 'static)) -> Option<&'a io::Error> {
    let mut current = Some(error);
    while let Some(error) = current {
        if let Some(io) = error.downcast_ref::<io::Error>() {
            return Some(io);
        }
        current = error.source();
    }
    None
}

/// `error` and everything behind it in one line. The library's own texts
/// only name the step; the cause sits below.
pub(crate) fn describe(error: &(dyn StdError + 'static)) -> String {
    let mut text = error.to_string();
    let mut current = error.source();
    while let Some(cause) = current {
        let cause_text = cause.to_string();
        if !text.contains(&cause_text) {
            text.push_str(": ");
            text.push_str(&cause_text);
        }
        current = cause.source();
    }
    text
}

/// A read or write that failed. A frame the library cannot even delimit
/// also arrives as an I/O error, of kind `Other`; that is not a lost
/// connection, and reconnecting would only repeat it.
pub(crate) fn from_io(error: &io::Error) -> RdpError {
    match error.kind() {
        io::ErrorKind::Other => RdpError::Protocol(describe(error)),
        io::ErrorKind::UnexpectedEof => {
            RdpError::ConnectionLost("the server closed the connection".to_string())
        }
        _ => RdpError::ConnectionLost(error.to_string()),
    }
}

/// An error of the connection sequence.
pub(crate) fn from_connector(error: &ConnectorError, phase: Phase) -> RdpError {
    match error.kind() {
        ConnectorErrorKind::Negotiation(failure) => {
            return RdpError::Unsupported(failure.to_string())
        }
        ConnectorErrorKind::AccessDenied => {
            return RdpError::LoginRefused {
                reason: LoginRefusal::NotAllowed,
            }
        }
        ConnectorErrorKind::Credssp(sspi) => {
            // Also without a status: trying again could lock the account.
            let reason = sspi.nstatus.map_or_else(
                || LoginRefusal::Other(sspi.description.clone()),
                login_refusal,
            );
            return RdpError::LoginRefused { reason };
        }
        // While the session is being set up, the library passes the server's
        // error on as its text only.
        ConnectorErrorKind::Reason(text) => {
            if let Some(code) = CODES.iter().find(|code| text.contains(code.description())) {
                return from_code(*code);
            }
            if phase == Phase::Negotiation {
                return RdpError::Unsupported(text.clone());
            }
        }
        _ => {}
    }
    match io_cause(error) {
        Some(io) => from_io(io),
        None => RdpError::Protocol(describe(error)),
    }
}

/// An error after the password may have been sent.
pub(crate) fn during_login(error: RdpError) -> RdpError {
    match error {
        RdpError::ConnectionLost(reason) | RdpError::Protocol(reason) => {
            RdpError::LoginBrokeOff(reason)
        }
        other => other,
    }
}

/// The NTSTATUS CredSSP carries when Windows says no.
fn login_refusal(status: NStatusCode) -> LoginRefusal {
    match status {
        NStatusCode::LOGON_FAILURE | NStatusCode::WRONG_PASSWORD | NStatusCode::NO_SUCH_USER => {
            LoginRefusal::WrongPassword
        }
        NStatusCode::PASSWORD_EXPIRED => LoginRefusal::PasswordExpired,
        NStatusCode::PASSWORD_MUST_CHANGE => LoginRefusal::PasswordMustChange,
        NStatusCode::ACCOUNT_DISABLED => LoginRefusal::AccountDisabled,
        NStatusCode::ACCOUNT_LOCKED_OUT => LoginRefusal::AccountLocked,
        NStatusCode::ACCOUNT_RESTRICTION
        | NStatusCode::INVALID_LOGON_HOURS
        | NStatusCode::INVALID_WORKSTATION => LoginRefusal::AccountRestricted,
        NStatusCode::LOGON_TYPE_NOT_GRANTED | NStatusCode::LOGON_NOT_GRANTED => {
            LoginRefusal::NotAllowed
        }
        other => LoginRefusal::Other(format!("status {other}")),
    }
}

/// The codes [`from_code`] tells apart, to find them again in a text.
const CODES: [ProtocolIndependentCode; 13] = [
    ProtocolIndependentCode::RpcInitiatedDisconnect,
    ProtocolIndependentCode::RpcInitiatedLogoff,
    ProtocolIndependentCode::IdleTimeout,
    ProtocolIndependentCode::LogonTimeout,
    ProtocolIndependentCode::DisconnectedByOtherconnection,
    ProtocolIndependentCode::ServerDeniedConnection,
    ProtocolIndependentCode::ServerInsufficientPrivileges,
    ProtocolIndependentCode::ServerFreshCredentialsRequired,
    ProtocolIndependentCode::RpcInitiatedDisconnectByuser,
    ProtocolIndependentCode::LogoffByUser,
    ProtocolIndependentCode::ServerShutdown,
    ProtocolIndependentCode::ServerReboot,
    ProtocolIndependentCode::OutOfMemory,
];

/// The reason the server gives before it closes a running session.
pub(crate) fn from_error_info(info: ErrorInfo) -> RdpError {
    match info {
        ErrorInfo::ProtocolIndependentCode(code) => from_code(code),
        other => RdpError::EndedByServer {
            reason: EndReason::Other(other.description()),
        },
    }
}

fn from_code(code: ProtocolIndependentCode) -> RdpError {
    use ProtocolIndependentCode as Code;
    let reason = match code {
        Code::DisconnectedByOtherconnection => return RdpError::TakenOver,
        Code::ServerDeniedConnection | Code::ServerInsufficientPrivileges => {
            return RdpError::LoginRefused {
                reason: LoginRefusal::NotAllowed,
            }
        }
        Code::ServerFreshCredentialsRequired => {
            return RdpError::LoginRefused {
                reason: LoginRefusal::Other(code.description().to_string()),
            }
        }
        // The machine comes back after a restart, so this is one to retry.
        Code::ServerShutdown | Code::ServerReboot => {
            return RdpError::ConnectionLost("the machine is shutting down or restarting".to_string())
        }
        Code::LogoffByUser => EndReason::SignedOut,
        Code::RpcInitiatedDisconnect
        | Code::RpcInitiatedLogoff
        | Code::RpcInitiatedDisconnectByuser => EndReason::Administrator,
        Code::IdleTimeout => EndReason::IdleTimeout,
        Code::LogonTimeout => EndReason::TimeLimit,
        other => EndReason::Other(other.description().to_string()),
    };
    RdpError::EndedByServer { reason }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ironrdp_connector::sspi;
    use ironrdp_connector::ConnectorErrorExt as _;

    fn credssp(status: NStatusCode) -> RdpError {
        let error = sspi::Error::new_with_nstatus(sspi::ErrorKind::InvalidToken, "refused", status);
        let error = ConnectorError::new("CredSSP", ConnectorErrorKind::Credssp(error));
        from_connector(&error, Phase::Login)
    }

    #[test]
    fn windows_login_refusals_are_kept_apart() {
        for (status, reason) in [
            (NStatusCode::LOGON_FAILURE, LoginRefusal::WrongPassword),
            (NStatusCode::PASSWORD_EXPIRED, LoginRefusal::PasswordExpired),
            (NStatusCode::PASSWORD_MUST_CHANGE, LoginRefusal::PasswordMustChange),
            (NStatusCode::ACCOUNT_DISABLED, LoginRefusal::AccountDisabled),
            (NStatusCode::ACCOUNT_LOCKED_OUT, LoginRefusal::AccountLocked),
            (NStatusCode::ACCOUNT_RESTRICTION, LoginRefusal::AccountRestricted),
            (NStatusCode::LOGON_TYPE_NOT_GRANTED, LoginRefusal::NotAllowed),
        ] {
            assert_eq!(credssp(status), RdpError::LoginRefused { reason });
        }
        // Servers other than Windows may give no status.
        let error = sspi::Error::new(sspi::ErrorKind::LogonDenied, "no");
        let error = ConnectorError::new("CredSSP", ConnectorErrorKind::Credssp(error));
        let reason = LoginRefusal::Other("no".to_string());
        assert_eq!(from_connector(&error, Phase::Login), RdpError::LoginRefused { reason });
    }

    #[test]
    fn the_servers_reasons_decide_who_ended_it() {
        use ProtocolIndependentCode as Code;
        let ended = |reason| RdpError::EndedByServer { reason };
        for (code, expected) in [
            (Code::DisconnectedByOtherconnection, RdpError::TakenOver),
            (Code::LogoffByUser, ended(EndReason::SignedOut)),
            (Code::RpcInitiatedDisconnect, ended(EndReason::Administrator)),
            (Code::IdleTimeout, ended(EndReason::IdleTimeout)),
            (Code::LogonTimeout, ended(EndReason::TimeLimit)),
        ] {
            assert_eq!(from_error_info(ErrorInfo::ProtocolIndependentCode(code)), expected);
            // The same reason during the set-up arrives as a text.
            let info = ErrorInfo::ProtocolIndependentCode(code).description();
            let error = ConnectorError::reason("ServerSetErrorInfo", info);
            assert_eq!(from_connector(&error, Phase::Login), expected);
        }
        assert!(matches!(
            from_error_info(ErrorInfo::ProtocolIndependentCode(Code::ServerReboot)),
            RdpError::ConnectionLost(_)
        ));
    }

    #[test]
    fn a_closed_connection_is_lost_and_nonsense_is_not() {
        let closed = io::Error::new(io::ErrorKind::UnexpectedEof, "not enough bytes");
        let error = ConnectorError::custom("read frame", closed);
        assert!(matches!(from_connector(&error, Phase::Login), RdpError::ConnectionLost(_)));
        let nonsense = io::Error::other("invalid action");
        assert!(matches!(from_io(&nonsense), RdpError::Protocol(_)));
    }
}
