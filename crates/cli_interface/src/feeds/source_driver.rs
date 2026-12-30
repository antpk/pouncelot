//! What every network source looks like to the capture loop.
//!
//! The loop owns one [`SourceDriver`] for the source it shows and reaches
//! the source only through it: opening, reading the state of a running
//! session, and deciding what its end means. The rules for retrying and
//! parking differ per kind and live in the drivers; the waiting itself, the
//! countdown and the statuses are the loop's.
//!
//! A driver lives across the reconnects of its source, so counters such as
//! "three quick losses" sit inside it. Choosing the source again makes a new
//! driver, and that is what clears them.
//!
//! Everything here runs on the capture thread. `open` may block on a keyring
//! or on the network, but never on the winit event loop.

use std::time::Instant;

use core_pipeline::buffer_pool::FramePool;
use core_pipeline::VideoCaptureProvider;
use device_manager::AppConfig;
use pouncelot_config::ConfigDevice;
use remote_input::{InputRegistry, InputSlot};
use std::sync::Arc;
use windowing::{NetworkFeedStatus, VmAction};

use crate::driver_feed::DriverFeedAction;

/// What a driver may use to open its source.
pub(crate) struct OpenContext<'a> {
    pub(crate) config: &'a AppConfig,
    /// The source's place in `config.devices`. Read on every open, because a
    /// settings change can replace the list under a running session.
    pub(crate) index: usize,
    pub(crate) input: &'a InputRegistry,
    /// The app picked in the app menu, if any.
    pub(crate) app: Option<&'a str>,
}

impl OpenContext<'_> {
    pub(crate) fn device(&self) -> Result<&ConfigDevice, DriverFeedAction> {
        self.config
            .devices
            .get(self.index)
            .ok_or_else(|| cannot_open("feed index out of range".to_string()))
    }

    /// Claims the source's input slot for a new connection: whatever an
    /// earlier connection left queued never reaches this one (INV-2).
    pub(crate) fn claim_input(&self, device: &ConfigDevice) -> Option<(Arc<InputSlot>, u64)> {
        let slot = self.input.slot_for(&device.input_slot_key()?);
        let generation = slot.begin_connection();
        Some((slot, generation))
    }
}

/// The end of the road for a source this driver cannot open at all.
pub(crate) fn cannot_open(reason: String) -> DriverFeedAction {
    DriverFeedAction::Park(NetworkFeedStatus::StreamFailed { reason })
}

/// A session that was opened. It may still be connecting.
pub(crate) struct Session {
    pub(crate) video: Box<dyn VideoCaptureProvider>,
    pub(crate) pool: FramePool,
    /// The stream already runs. Otherwise the first picture is the proof.
    pub(crate) live_on_open: bool,
    /// What the app menu shows; `None` for a source without one.
    pub(crate) apps: Option<AppList>,
}

pub(crate) struct AppList {
    pub(crate) apps: Vec<windowing::AppMenuItem>,
    pub(crate) current: String,
}

/// What the loop learns from a running session.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct News {
    /// The connection has proved itself: earlier failures count no more.
    pub(crate) settled: bool,
    /// Something to show.
    pub(crate) status: Option<NetworkFeedStatus>,
}

/// How a session ended.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct SessionEnd {
    /// Wait for the user instead of trying again.
    pub(crate) parks: bool,
    /// Shown before the countdown starts; `None` goes straight to it.
    pub(crate) status: Option<NetworkFeedStatus>,
    /// For the log.
    pub(crate) reason: String,
    /// Open the next session now, without a countdown: it is the one that
    /// waits.
    pub(crate) at_once: bool,
}

impl SessionEnd {
    pub(crate) fn new(action: DriverFeedAction, reason: Option<String>) -> Self {
        Self {
            parks: action.parks(),
            status: Some(action.status().clone()),
            reason: reason.unwrap_or_else(|| "connection lost".to_string()),
            at_once: false,
        }
    }
}

/// Makes a fresh driver for a source; `None` for a device on this computer.
pub(crate) type DriverFactory = fn(&ConfigDevice) -> Option<Box<dyn SourceDriver>>;

pub(crate) trait SourceDriver {
    /// Opens a session, after ending the one before. An error says whether
    /// to try again.
    fn open(&mut self, ctx: &OpenContext<'_>) -> Result<Session, DriverFeedAction>;

    /// The rate the source's pictures are read at, also while there are none.
    fn fps(&self, ctx: &OpenContext<'_>) -> u32 {
        ctx.config.pipeline.fps
    }

    /// A picture arrived.
    fn on_frame(&mut self, now: Instant) -> News;

    /// The session runs, but there was no new picture.
    fn on_idle(&mut self, now: Instant) -> News;

    /// The session's pictures came to an end.
    fn ended(&mut self, now: Instant) -> SessionEnd;

    /// A password was saved for this source while its session runs. The
    /// session may be failing with the old one right now.
    fn password_saved(&mut self) {}

    /// The user asked to start or resume the VM "remote/project/instance".
    /// Only a session that offers that action for that very VM does
    /// anything.
    fn change_vm(&mut self, _vm: &str, _action: VmAction) {}

    /// Ends the session before another source is opened. Only needed where
    /// two sessions cannot exist side by side.
    fn stop(&mut self) {}

    /// Asks the host to quit the app that is running now.
    fn cancel_app(&mut self) {}

    /// Whether a settings change may have cured what made this source wait
    /// for the user, so that it is worth trying again by itself.
    fn retries_after_settings_change(&self) -> bool {
        false
    }

    /// The session's own sound.
    #[cfg(feature = "audio")]
    fn audio(&self) -> Option<crate::network_feed::StreamAudio<'_>> {
        None
    }
}
