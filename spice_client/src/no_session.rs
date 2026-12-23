//! Stands in for `session` on systems we have no SPICE library for yet
//! (macOS), so the rest of Pouncelot builds without it. The app checks
//! [`crate::AVAILABLE`] first and says so; a session here only fails.

use std::sync::Arc;

use remote_input::{ConnectionGuard, InputSlot};

use crate::target::{SpiceError, SpiceTarget};

/// One frame of the shown area, as in `screen`; none is ever made here.
pub(crate) struct Frame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[derive(Default)]
pub(crate) struct Limits;

pub(crate) struct SessionHandle;

pub(crate) fn open(
    _target: SpiceTarget,
    _ca: Option<Vec<u8>>,
    _limits: Limits,
    _input: Option<(Arc<InputSlot>, u64, ConnectionGuard)>,
    _on_frame: impl Fn(Frame) + Send + 'static,
    _on_connected: impl Fn() + Send + 'static,
    _on_end: impl FnOnce(SpiceError) + Send + 'static,
) -> Result<SessionHandle, &'static str> {
    Err("SPICE does not work on this system yet")
}
