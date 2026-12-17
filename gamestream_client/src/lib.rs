//! Safe Rust client for the GameStream protocol as served by Sunshine.
//!
//! - [`identity`]: persistent client certificate, key, unique id, and the
//!   per-host pinned server certificates.
//! - [`http`]: blocking HTTP and mTLS HTTPS requests with strict certificate
//!   pinning.
//! - [`host`]: typed `/serverinfo` and `/applist` access.
//!
//! **Every network and identity call in this crate blocks** (identity
//! creation generates an RSA-4096 key). The caller owns the thread: never
//! call into this crate from the winit event-loop thread.

pub mod error;
pub mod host;
pub mod http;
pub mod identity;

#[cfg(test)]
mod test_support;

pub use error::{Error, IdentityError};
pub use host::{App, HostClient, ServerInfo, DEFAULT_HTTP_PORT};
pub use http::HttpClient;
pub use identity::ClientIdentity;
