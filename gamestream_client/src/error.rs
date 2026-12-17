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
