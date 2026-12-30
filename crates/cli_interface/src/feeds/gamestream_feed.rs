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
        sound: bool,
    ) -> Result<Session, NetworkFeedError> {
        let identity_dir = self.identity_dir.as_ref().ok_or_else(|| {
            NetworkFeedError::Identity(
                "no config directory available — cannot load client identity".to_string(),
            )
        })?;
        let feed = NetworkFeed::start(gs, name, identity_dir, self.events.0.clone(), app, sound)?;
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
        // The same question SPICE and RDP ask. Without the `audio` feature
        // nothing could play the sound.
        let sound = cfg!(feature = "audio") && ctx.config.audio_enabled_for(device);
        self.start(gs, &device.name, ctx.app, sound).map_err(|error| {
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
            at_once: false,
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
        let feed = self.feed.as_ref().filter(|feed| feed.sound)?;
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

    /// The sound switch of a GameStream source. The host is the fake one on
    /// loopback: it answers the HTTP requests, the stream itself then fails
    /// on the session's own thread, which is none of this's business. These
    /// start real sessions, one per process: run them single-threaded.
    mod sound {
        #[cfg(feature = "audio")]
        use std::time::Instant;

        use gamestream_client::test_support::{self as support, TestCert, TestServer};
        #[cfg(feature = "audio")]
        use pouncelot_config::DeviceAudioSettings;
        use remote_input::InputRegistry;

        use super::super::GameStreamDriver;
        use crate::source_driver::{OpenContext, Session, SourceDriver};

        const SERVER_INFO: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<root status_code="200">
  <hostname>fake</hostname>
  <appversion>7.1.431.-1</appversion>
  <GfeVersion>3.23.0.74</GfeVersion>
  <HttpsPort>TLS_PORT</HttpsPort>
  <ServerCodecModeSupport>3843</ServerCodecModeSupport>
  <PairStatus>1</PairStatus>
  <currentgame>0</currentgame>
  <state>SUNSHINE_SERVER_FREE</state>
</root>"#;
        const APPS: &str = r#"<root status_code="200"><App><AppTitle>Desktop</AppTitle><ID>1</ID></App></root>"#;
        const LAUNCH: &str =
            r#"<root status_code="200"><sessionUrl0>rtsp://127.0.0.1:1/fake</sessionUrl0></root>"#;

        /// A paired host on loopback and the driver that knows it.
        struct Fake {
            _identity: tempfile::TempDir,
            _servers: [TestServer; 2],
            driver: GameStreamDriver,
            config: device_manager::AppConfig,
        }

        impl Fake {
            fn new() -> Self {
                let (dir, identity) = support::identity().expect("identity");
                let cert = TestCert::generate().expect("certificate");
                identity.save_pinned_cert("127.0.0.1", cert.pem.as_bytes()).expect("pin");
                let tls = support::tls_server_routed(
                    &cert,
                    &identity,
                    &rustls::version::TLS13,
                    vec![
                        ("/applist".to_string(), APPS.to_string()),
                        ("/serverinfo".to_string(), SERVER_INFO.replace("TLS_PORT", "1")),
                        ("/launch".to_string(), LAUNCH.to_string()),
                    ],
                )
                .expect("TLS server");
                let info = SERVER_INFO.replace("TLS_PORT", &tls.port.to_string());
                let plain = support::http_server("200 OK", "", &info).expect("HTTP server");
                let yaml = format!(
                    "devices:\n  - name: Fake GameStream\n    gamestream:\n      host: 127.0.0.1\n      port: {}\n",
                    plain.port
                );
                let file = dir.path().join("config.yaml");
                std::fs::write(&file, yaml).expect("write config");
                let config = device_manager::load_config(file.to_str().expect("utf-8 path"))
                    .expect("the config loads");
                let driver = GameStreamDriver {
                    identity_dir: Some(dir.path().to_path_buf()),
                    ..GameStreamDriver::default()
                };
                Self { _identity: dir, _servers: [tls, plain], driver, config }
            }

            /// Opens the source, as the capture loop does.
            fn open(&mut self) -> Session {
                let ctx = OpenContext {
                    config: &self.config,
                    index: 0,
                    input: &InputRegistry::new(),
                    app: None,
                };
                self.driver.open(&ctx).expect("the source opens")
            }

            /// Whether the driver hands out sound, after the first open, a
            /// switch away and back, and a lost session.
            #[cfg(feature = "audio")]
            fn sound_through_its_life(&mut self) -> [bool; 3] {
                let session = self.open();
                let first = self.driver.audio().is_some();
                drop(session);
                self.driver.stop();
                let session = self.open();
                let back = self.driver.audio().is_some();
                drop(session);
                let _end = self.driver.ended(Instant::now());
                let _session = self.open();
                [first, back, self.driver.audio().is_some()]
            }
        }

        /// Without the `audio` feature the session asks for no sound, so
        /// none piles up unread.
        #[cfg(not(feature = "audio"))]
        #[test]
        fn a_build_without_audio_takes_no_sound() {
            let mut fake = Fake::new();
            let _session = fake.open();
            assert!(!fake.driver.feed.as_ref().expect("a session").sound);
        }

        #[cfg(feature = "audio")]
        #[test]
        fn sound_on_is_handed_out_under_the_source_name() {
            let mut fake = Fake::new();
            assert_eq!(fake.sound_through_its_life(), [true; 3]);
            assert_eq!(fake.driver.audio().expect("sound").name, "Fake GameStream");
        }

        #[cfg(feature = "audio")]
        #[test]
        fn the_sources_own_switch_silences_it() {
            let mut fake = Fake::new();
            fake.config.devices[0].audio_enabled = Some(false);
            assert_eq!(fake.sound_through_its_life(), [false; 3]);
        }

        #[cfg(feature = "audio")]
        #[test]
        fn the_per_device_setting_silences_it() {
            let mut fake = Fake::new();
            fake.config.audio.per_device.insert(
                "Fake GameStream".to_string(),
                DeviceAudioSettings {
                    audio_enabled: Some(false),
                    audio_input_device: None,
                    sample_rate: None,
                },
            );
            assert_eq!(fake.sound_through_its_life(), [false; 3]);
        }

        #[cfg(feature = "audio")]
        #[test]
        fn the_global_switch_silences_it() {
            let mut fake = Fake::new();
            fake.config.audio.enabled = false;
            assert_eq!(fake.sound_through_its_life(), [false; 3]);
        }
    }
}
