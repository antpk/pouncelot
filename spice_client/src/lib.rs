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

// The library's raw structs are read only in `surface`, which checks
// every size and pointer before it makes a slice.
#![deny(unsafe_code)]

// Task 3d uses it.
#[allow(dead_code)]
mod events;
pub mod glib_thread;
// Task 3e wires pacing into the session; nothing uses it until then.
#[allow(dead_code)]
mod pacing;
pub mod picture;
pub mod pointer;
// Task 3e-2 wires the session's signals into the screen; nothing uses
// it until then.
#[allow(dead_code)]
mod screen;
// Task 3f wires the session into the provider; nothing uses it until then.
#[allow(dead_code)]
mod session;
// The only module with `unsafe`; task 3e wires it into the session, so
// nothing uses it until then.
#[allow(unsafe_code, dead_code)]
mod surface;
pub mod target;
