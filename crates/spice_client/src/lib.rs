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
// GStreamer's registry through raw C declarations; `unsafe` like `surface`.
#[allow(unsafe_code)]
mod gst_block;
mod input;
mod pacing;
pub mod picture;
// Sound events for a sink (task A1); wired in by A2/A3. The event types
// themselves live in `core_pipeline` (plan T11 task A1) and are re-exported
// here, so `spice_client::SoundEvent` keeps working.
mod playback_sound;
// Connects a playback channel's signals to `PlaybackSound` (task A2);
// the crate's unsafe sound boundary, kept in this one file.
#[allow(unsafe_code)]
mod playback_signals;
pub mod pointer;
mod provider;
mod screen;
mod session;
// One of the modules with `unsafe`; `gst_block` and `playback_signals` are
// the others.
#[allow(unsafe_code)]
mod surface;
pub mod target;

pub use core_pipeline::{SoundEvent, SoundSink};
pub use provider::{SpiceErrorHandle, SpiceProvider};
pub use target::{Endpoint, SocketSource, SpiceError, SpiceTarget};
