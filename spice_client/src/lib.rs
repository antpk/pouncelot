//! `spice_client` — the SPICE source driver (epic 10, ticket 4).
//!
//! The outside shape follows `vnc_client`: one connection per driver, whole
//! pictures handed to the existing pipeline, and the reason a session ended
//! read through an error handle. Inside, everything SPICE and GLib lives on
//! one `spice-glib` thread that runs GLib's default main context (INV-1);
//! the caller's side touches only channels, an atomic flag and the error
//! slot. Not reachable from the app yet — story 10.2 wires it in.
//!
//! This first task (plan task 1a) is the pure-code part: [`picture`] keeps
//! the screen as RGBA8 and checks every size and buffer the server sends
//! before it is touched. The GLib session wiring comes with task 2.

pub mod glib_thread;
// Task 3e wires pacing into the session; nothing uses it until then.
#[allow(dead_code)]
mod pacing;
pub mod picture;
pub mod pointer;
pub mod target;
