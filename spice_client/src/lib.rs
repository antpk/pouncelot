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

mod events;
pub mod glib_thread;
// Used from task 4b on.
#[cfg_attr(not(test), allow(dead_code))]
mod input;
mod pacing;
pub mod picture;
pub mod pointer;
mod provider;
mod screen;
mod session;
// The only module with `unsafe`.
#[allow(unsafe_code)]
mod surface;
pub mod target;

pub use provider::{SpiceErrorHandle, SpiceProvider};
pub use target::{SpiceError, SpiceTarget};
