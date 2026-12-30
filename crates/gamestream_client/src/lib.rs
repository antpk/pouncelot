//! Safe Rust client for the GameStream protocol as served by Sunshine.
//!
//! - [`audio`]: Opus multistream decode worker feeding an `AudioPipeline`
//!   ring buffer (behind the `audio` feature).
//! - [`identity`]: persistent client certificate, key, unique id, and the
//!   per-host pinned server certificates.
//! - [`http`]: blocking HTTP and mTLS HTTPS requests with strict certificate
//!   pinning.
//! - [`host`]: typed `/serverinfo` and `/applist` access.
//! - [`pairing`]: Sans-IO pairing state machine driver (`pair`, `generate_pin`).
//! - [`keymap`]: pure winit KeyCode -> Windows virtual-key mapping.
//! - [`input`]: FFI wrapper for the moonlight input queue and the pure
//!   mouse-report translation helpers (no session required).
//! - [`video`]: [`GameStreamProvider`] — a [`core_pipeline::VideoCaptureProvider`]
//!   that decodes the session's `VideoFrame` channel into NV12 `PoolBuffer`s.
//!
//! **Every network and identity call in this crate blocks** (identity
//! creation generates an RSA-4096 key). The caller owns the thread: never
//! call into this crate from the winit event-loop thread.

#[cfg(feature = "audio")]
pub mod audio;

pub mod error;
pub mod host;
pub mod http;
pub mod identity;
pub mod input;
pub mod keymap;
pub mod pairing;
pub mod session;
pub mod video;

#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub mod test_support;

pub use error::{Error, IdentityError, PairError, SessionError};
pub use host::{probe_host, App, HostClient, HostProbe, HostStatus, ServerInfo, DEFAULT_HTTP_PORT};
pub use http::{HttpClient, PairRequest};
pub use identity::ClientIdentity;
pub use pairing::{already_paired, generate_pin, pair, PairOutcome};
pub use session::{Session, SessionConfig, SessionEvent, VideoFrame};
pub use video::GameStreamProvider;
