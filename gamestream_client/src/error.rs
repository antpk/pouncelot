//! Structured error types for the GameStream client.

use std::path::PathBuf;

/// Errors that can occur while loading or creating the client identity
/// (keypair, unique id) or accessing the pinned certificate store.
#[derive(Debug, thiserror::Error)]
pub enum IdentityError {
    /// The identity or hosts directory could not be created.
    #[error("failed to create directory {path}: {source}")]
    CreateDir {
        /// Directory that could not be created.
        path: PathBuf,
        /// Underlying I/O error.
        #[source]
        source: std::io::Error,
    },

    /// An existing identity file could not be read.
    #[error("failed to read {path}: {source}")]
    ReadFile {
        /// File that could not be read.
        path: PathBuf,
        /// Underlying I/O error.
        #[source]
        source: std::io::Error,
    },

    /// An identity file could not be written.
    #[error("failed to write {path}: {source}")]
    WriteFile {
        /// File that could not be written.
        path: PathBuf,
        /// Underlying I/O error.
        #[source]
        source: std::io::Error,
    },

    /// An identity file exists but cannot be used (corrupt, truncated, or
    /// inconsistent content).
    #[error("corrupt identity file {path}: {reason}")]
    Corrupt {
        /// File with unusable content.
        path: PathBuf,
        /// Human-readable description of the problem.
        reason: String,
    },

    /// `LiGenerateClientKeyPair` failed or returned no keypair.
    #[error("failed to generate client keypair via moonlight-common-c")]
    Keygen,
}

/// Errors that can occur while talking to a GameStream host.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Identity load/create or pinned-certificate store access failed.
    #[error(transparent)]
    Identity(#[from] IdentityError),

    /// The request could not be made or the response could not be read.
    /// Covers invalid hosts/URIs, connection failures, timeouts, non-2xx
    /// responses, and TLS failures other than a certificate pin mismatch.
    #[error("HTTP error for {url}: {source}")]
    Http {
        /// Request target, without the query string (queries carry secrets).
        url: String,
        /// Underlying error.
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },

    /// The TLS client configuration could not be built from the identity.
    #[error("invalid TLS client configuration: {0}")]
    Tls(String),

    /// The pinned certificate is not a single PEM-encoded certificate.
    #[error("invalid pinned certificate: {0}")]
    InvalidPin(String),

    /// The server's certificate did not byte-match the pinned certificate.
    /// The client never falls back to an unpinned certificate or plain HTTP.
    #[error("certificate pin mismatch for host {host}")]
    PinMismatch {
        /// Host whose pinned certificate did not match.
        host: String,
    },

    /// The server reported a root `status_code` other than 200.
    #[error("server returned status {code}: {}", message.as_deref().unwrap_or("no message"))]
    ServerStatus {
        /// The root `status_code` value. GFE reports -1 as 4294967295.
        code: i64,
        /// The root `status_message` attribute, if present.
        message: Option<String>,
    },

    /// Malformed XML in a server response.
    #[error("malformed XML in server response: {0}")]
    Xml(#[from] quick_xml::DeError),

    /// A required field was missing from a server response.
    #[error("missing field {field} in server response")]
    MissingField {
        /// Name of the missing field.
        field: &'static str,
    },

    /// A field's value could not be parsed, or an argument is out of range.
    #[error("invalid value for {field}: {reason}")]
    InvalidValue {
        /// Name of the field with the bad value.
        field: &'static str,
        /// Human-readable description of the problem.
        reason: String,
    },

    /// No certificate is pinned for the host, so HTTPS cannot be used.
    #[error("host {host} is not paired; HTTPS requires a pinned certificate")]
    NotPaired {
        /// Host that is not paired.
        host: String,
    },
}

/// Errors from driving the pairing state machine (see [`crate::pairing`]).
///
/// Note the distinction from [`Error::InvalidPin`]: that one is about
/// certificate pins; [`PairError::IncorrectPin`] is about the four-digit
/// PIN the user types into the host's web UI.
#[derive(Debug, thiserror::Error)]
pub enum PairError {
    /// A request to the host failed (network, TLS, or HTTP status).
    #[error(transparent)]
    Http(#[from] Error),

    /// Pairing succeeded but the host certificate could not be pinned.
    #[error(transparent)]
    Identity(#[from] IdentityError),

    /// The host rejected the PIN. Run `pouncelot pair` again and enter the
    /// new PIN promptly; generated PINs are only valid for one attempt.
    #[error("the host rejected the PIN; run `pouncelot pair` again and enter the new PIN promptly")]
    IncorrectPin,

    /// The host reported a pairing failure. Check the host's web UI (e.g.
    /// Sunshine at `https://<host>:47990`) for details, then re-pair.
    #[error("the host reported a pairing failure; check its web UI, then re-pair")]
    ServerError,

    /// The cryptographic handshake failed (cipher mismatch or bad state).
    #[error("the pairing cryptographic handshake failed; re-pair, and if it persists check the host's TLS configuration")]
    CryptoError,

    /// The host's response could not be parsed (unexpected XML shape).
    #[error("the host sent an unexpected response; check that it is a Sunshine server, then re-pair")]
    InvalidResponse,

    /// The state machine expected a response body and did not get one.
    #[error("the host did not send a response mid-pairing; re-pair")]
    MissingResponse,

    /// The host already has a pairing session in progress for this client.
    #[error("a pairing session is already in progress on the host; finish or cancel it there, then re-pair")]
    AlreadyInProgress,

    /// The state machine returned a status with no dedicated mapping.
    #[error("pairing failed: {0}")]
    Failed(String),
}

/// Errors from managing a GameStream session (see [`crate::session`]).
#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    /// No certificate is pinned for the host, so HTTPS cannot be used.
    #[error("host {host} is not paired; HTTPS requires a pinned certificate")]
    NotPaired {
        /// Host that is not paired.
        host: String,
    },

    /// The /launch request failed.
    #[error("launch failed: status {code}{}", message.as_deref().map_or(String::new(), |m| format!(": {m}")))]
    LaunchFailed {
        /// The HTTP status code or GFE status_code.
        code: i32,
        /// The status message, if present.
        message: Option<String>,
    },

    /// The /resume request failed.
    #[error("resume failed: status {code}{}", message.as_deref().map_or(String::new(), |m| format!(": {m}")))]
    ResumeFailed {
        /// The HTTP status code or GFE status_code.
        code: i32,
        /// The status message, if present.
        message: Option<String>,
    },

    /// The /cancel request failed.
    #[error("cancel failed: status {code}{}", message.as_deref().map_or(String::new(), |m| format!(": {m}")))]
    CancelFailed {
        /// The HTTP status code or GFE status_code.
        code: i32,
        /// The status message, if present.
        message: Option<String>,
    },

    /// Another session is already active; moonlight-common-c uses global state.
    #[error("a session is already active in this process")]
    SessionAlreadyActive,

    /// The connection failed to establish.
    #[error("connection failed: {0}")]
    ConnectionFailed(String),

    /// Malformed XML in a server response.
    #[error("malformed XML in server response: {0}")]
    Xml(#[from] quick_xml::DeError),

    /// The server response did not contain a sessionUrl0 field.
    #[error("server response missing sessionUrl0")]
    MissingSessionUrl,

    /// An HTTP request failed.
    #[error("HTTP error for {url}: {source}")]
    Http {
        /// Request target, without the query string.
        url: String,
        /// Underlying error.
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },
}

/// Map a terminal status of the pairing state machine to a [`PairError`].
///
/// `LI_PS_OK` and `LI_PS_SEND_REQ` are not terminal; the caller never
/// passes them here. Everything unmapped (including `LI_PS_FAILED`) becomes
/// [`PairError::Failed`] with the raw status for diagnosis.
pub(crate) fn terminal_error(status: i32) -> PairError {
    match status {
        moonlight_sys::LI_PS_INCORRECT_PIN => PairError::IncorrectPin,
        moonlight_sys::LI_PS_SERVER_ERROR => PairError::ServerError,
        moonlight_sys::LI_PS_CRYPTO_ERROR => PairError::CryptoError,
        moonlight_sys::LI_PS_INVALID_RESP => PairError::InvalidResponse,
        moonlight_sys::LI_PS_MISSING_RESP => PairError::MissingResponse,
        moonlight_sys::LI_PS_ALREADY_IN_PROGRESS => PairError::AlreadyInProgress,
        other => PairError::Failed(format!("pairing state machine returned status {other}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_error_maps_every_code() {
        assert!(matches!(
            terminal_error(moonlight_sys::LI_PS_INCORRECT_PIN),
            PairError::IncorrectPin
        ));
        assert!(matches!(
            terminal_error(moonlight_sys::LI_PS_SERVER_ERROR),
            PairError::ServerError
        ));
        assert!(matches!(
            terminal_error(moonlight_sys::LI_PS_CRYPTO_ERROR),
            PairError::CryptoError
        ));
        assert!(matches!(
            terminal_error(moonlight_sys::LI_PS_INVALID_RESP),
            PairError::InvalidResponse
        ));
        assert!(matches!(
            terminal_error(moonlight_sys::LI_PS_MISSING_RESP),
            PairError::MissingResponse
        ));
        assert!(matches!(
            terminal_error(moonlight_sys::LI_PS_ALREADY_IN_PROGRESS),
            PairError::AlreadyInProgress
        ));
        // LI_PS_FAILED (-1) and anything unknown carry no dedicated advice.
        assert!(matches!(
            terminal_error(moonlight_sys::LI_PS_FAILED),
            PairError::Failed(_)
        ));
        assert!(matches!(terminal_error(42), PairError::Failed(_)));
        // Non-terminal statuses must never reach here in production; if one
        // does, the raw status stays visible in the message.
        let failed = terminal_error(moonlight_sys::LI_PS_OK as i32);
        assert!(
            matches!(failed, PairError::Failed(ref msg) if msg.contains('0')),
            "{failed}"
        );
    }
}
