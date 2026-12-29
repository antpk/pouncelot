//! GameStream as a [`SourceDriver`]. The session itself is in
//! [`crate::network_feed`].

use std::path::PathBuf;
use std::time::Instant;

use core_pipeline::buffer_pool::{FramePool, DEFAULT_POOL_CAPACITY};
use crossbeam::channel::{bounded, Receiver, Sender};
use device_manager::app_paths;
use gamestream_client::{GameStreamProvider, SessionEvent};
use log::{debug, error, info, warn};
use pouncelot_config::{GameStreamConfig, SourceKind};

use crate::driver_feed::DriverFeedAction;
use crate::network_feed::{NetworkFeed, NetworkFeedError};
use crate::source_driver::{
    cannot_open, AppList, News, OpenContext, Session, SessionEnd, SourceDriver,
};

pub(crate) struct GameStreamDriver {
    /// The running session. Dropping it ends the stream but never quits the
    /// app on the host, so switching back is quick.
    feed: Option<NetworkFeed>,
    /// What the session reports about itself; for the log only.
    events: (Sender<SessionEvent>, Receiver<SessionEvent>),
    /// Our identity and the certificates of paired hosts; `None` when this
    /// system has no config folder.
    identity_dir: Option<PathBuf>,
}

impl Default for GameStreamDriver {
    fn default() -> Self {
        Self { feed: None, events: bounded(64), identity_dir: app_paths::gamestream_dir() }
    }
}

impl GameStreamDriver {
    fn log_events(&self) {
        for event in self.events.1.try_iter() {
            match event {
                SessionEvent::ConnectionTerminated { code } => {
                    warn!("GameStream session terminated (code {code})");
                }
                SessionEvent::StageFailed { stage, code } => {
                    warn!("GameStream stage {stage} failed (code {code})");
                }
                SessionEvent::ConnectionStarted => debug!("GameStream connection started"),
                _ => {}
            }
        }
    }

    fn start(
        &mut self,
        gs: &GameStreamConfig,
        name: &str,
        app: Option<&str>,
    ) -> Result<Session, NetworkFeedError> {
        let identity_dir = self.identity_dir.as_ref().ok_or_else(|| {
            NetworkFeedError::Identity(
                "no config directory available — cannot load client identity".to_string(),
            )
        })?;
        let feed = NetworkFeed::start(gs, name, identity_dir, self.events.0.clone(), app)?;
        let apps = app_list(name, gs, &feed);
        let pool = FramePool::new(DEFAULT_POOL_CAPACITY);
        let provider = GameStreamProvider::new(
            feed.session.video_receiver(),
            pool.clone(),
            // Ask the host for a keyframe when the decoder hits an error.
            || unsafe { moonlight_sys::LiRequestIdrFrame() },
        );
        info!("Feed '{name}': GameStream network feed active — app '{}'", apps.current);
        self.feed = Some(feed);
        Ok(Session { video: Box::new(provider), pool, live_on_open: true, apps: Some(apps) })
    }
}

/// The host's apps for the menu, filtered and ordered as configured.
fn app_list(name: &str, gs: &GameStreamConfig, feed: &NetworkFeed) -> AppList {
    let offered: Vec<windowing::AppMenuItem> = feed
        .apps
        .iter()
        .map(|app| windowing::AppMenuItem { app_id: app.id, title: app.title.clone() })
        .collect();
    let (apps, skipped) = windowing::app_menu::filter_and_order(&offered, &gs.apps);
    if !skipped.is_empty() {
        warn!(
            "Feed '{name}': configured gs.apps not offered by the host, skipped in menu: {}",
            skipped.join(", ")
        );
    }
    AppList { apps, current: feed.app.title.clone() }
}

/// Pairing is the one problem that trying again cannot solve.
fn open_failed(error: &NetworkFeedError) -> DriverFeedAction {
    match error {
        NetworkFeedError::NotPaired { .. } => DriverFeedAction::Park(error.status()),
        NetworkFeedError::Identity(_)
        | NetworkFeedError::Http(_)
        | NetworkFeedError::AppNotFound { .. }
        | NetworkFeedError::Launch(_)
        | NetworkFeedError::SessionStart(_) => DriverFeedAction::Retry(error.status()),
    }
}

impl SourceDriver for GameStreamDriver {
    /// Runs the whole handshake here, on the capture thread.
    fn open(&mut self, ctx: &OpenContext<'_>) -> Result<Session, DriverFeedAction> {
        self.stop();
        let device = ctx.device()?;
        let SourceKind::GameStream(gs) = device.kind() else {
            return Err(cannot_open(format!("device '{}' has no gamestream config", device.name)));
        };
        self.start(gs, &device.name, ctx.app).map_err(|error| {
            error!("GameStream feed '{}' setup failed: {error}", device.name);
            open_failed(&error)
        })
    }

    fn fps(&self, ctx: &OpenContext<'_>) -> u32 {
        let device = ctx.device().ok();
        device.and_then(|device| device.gamestream.as_ref()).map_or(60, |gs| gs.fps)
    }

    fn on_frame(&mut self, _now: Instant) -> News {
        self.log_events();
        News::default()
    }

    fn on_idle(&mut self, _now: Instant) -> News {
        self.log_events();
        News::default()
    }

    /// The host went away. No status of its own: the countdown says enough.
    fn ended(&mut self, _now: Instant) -> SessionEnd {
        self.stop();
        SessionEnd {
            parks: false,
            status: None,
            reason: "GameStream session ended (host disconnected?)".to_string(),
        }
    }

    /// Only one session can run in this process.
    fn stop(&mut self) {
        if let Some(feed) = self.feed.take() {
            info!("Stopping the GameStream session of feed '{}'", feed.name);
        }
        self.log_events();
    }

    /// Best effort: the host may already have ended it.
    fn cancel_app(&mut self) {
        if let Some(feed) = &self.feed {
            if let Err(error) = feed.cancel_current() {
                warn!("Feed '{}': /cancel failed ({error}); continuing with the launch", feed.name);
            }
        }
    }

    /// A host is paired in the settings panel.
    fn retries_after_settings_change(&self) -> bool {
        true
    }

    #[cfg(feature = "audio")]
    fn audio(&self) -> Option<crate::network_feed::StreamAudio<'_>> {
        let feed = self.feed.as_ref()?;
        Some(crate::network_feed::StreamAudio {
            name: &feed.name,
            sound: crate::network_feed::StreamSound::Opus {
                packets: feed.session.audio_receiver(),
                config: feed.session.opus_config(),
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_missing_pairing_parks() {
        // Trying again cannot pair the host.
        assert!(open_failed(&NetworkFeedError::NotPaired { host: "desktop".into() }).parks());
        // Everything else may pass.
        for error in [
            NetworkFeedError::Identity("no cert".into()),
            NetworkFeedError::Http("timeout".into()),
            NetworkFeedError::AppNotFound {
                app: "Steam Big Picture".into(),
                available: vec!["Desktop".into()],
            },
            NetworkFeedError::Launch("refused".into()),
            NetworkFeedError::SessionStart("pump died".into()),
        ] {
            assert!(!open_failed(&error).parks(), "{error}");
        }
    }
}
