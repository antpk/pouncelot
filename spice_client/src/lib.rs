//! `spice_client` — the SPICE source driver (epic 10, ticket 4).
//!
//! The outside shape follows `vnc_client`: one connection per driver, whole
//! pictures handed to the existing pipeline, and the reason a session ended
//! read through an error handle. Inside, everything SPICE and GLib lives on
//! one `spice-glib` thread that runs GLib's default main context (INV-1);
//! the caller's side touches only a channel, the session handle and the
//! error slot. Not reachable from the app yet — story 10.2 wires it in.
//!
//! [`SpiceProvider`] is the pipeline's face: [`SpiceProvider::connect`]
//! starts one session, [`SpiceProvider::next_frame_rgba`] hands out whole
//! pictures, and [`SpiceErrorHandle`] keeps the end reason readable.

// The library's raw structs are read only in `surface`, which checks
// every size and pointer before it makes a slice.
#![deny(unsafe_code)]

#[cfg(not(target_os = "macos"))]
mod events;
#[cfg(not(target_os = "macos"))]
pub mod glib_thread;
#[cfg(not(target_os = "macos"))]
mod input;
#[cfg(not(target_os = "macos"))]
mod pacing;
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub mod picture;
#[cfg(not(target_os = "macos"))]
pub mod pointer;
mod provider;
#[cfg(not(target_os = "macos"))]
mod screen;
#[cfg(not(target_os = "macos"))]
mod session;
#[cfg(target_os = "macos")]
#[path = "no_session.rs"]
mod session;
// The only module with `unsafe`.
#[cfg(not(target_os = "macos"))]
#[allow(unsafe_code)]
mod surface;
pub mod target;

/// Whether this build can show SPICE at all: macOS has no SPICE library yet.
pub const AVAILABLE: bool = cfg!(not(target_os = "macos"));

pub use provider::{SpiceErrorHandle, SpiceProvider};
pub use target::{Endpoint, SpiceError, SpiceTarget};
