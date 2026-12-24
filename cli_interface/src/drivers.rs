//! The one place that knows which driver belongs to which kind of source.
//! A new network source is registered here.

use pouncelot_config::{ConfigDevice, SourceKind};

use crate::gamestream_feed::GameStreamDriver;
use crate::rdp_feed::RdpDriver;
use crate::source_driver::SourceDriver;
use crate::spice_feed::SpiceDriver;
use crate::vnc_feed::VncDriver;

/// A fresh driver for a network source; `None` for a device on this computer.
pub(crate) fn driver_for(device: &ConfigDevice) -> Option<Box<dyn SourceDriver>> {
    match device.kind() {
        SourceKind::Capture => None,
        SourceKind::GameStream(_) => Some(Box::<GameStreamDriver>::default()),
        SourceKind::Vnc(_) => Some(Box::<VncDriver>::default()),
        SourceKind::Spice(_) => Some(Box::<SpiceDriver>::default()),
        SourceKind::Rdp(_) => Some(Box::<RdpDriver>::default()),
    }
}
