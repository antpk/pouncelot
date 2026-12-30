//! SPICE as a [`SourceDriver`]: straight to a server, or to the console of
//! an Incus VM.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use core_pipeline::buffer_pool::{FramePool, DEFAULT_POOL_CAPACITY};
use core_pipeline::VideoCaptureProvider;
#[cfg(feature = "audio")]
use core_pipeline::sound_feed::SoundFeed;
use incus_client::api::{ApiError, ChangeError, Changed, StateAction};
use incus_client::bridge::Bridge;
use log::{info, warn};
use pouncelot_config::{SourceKind, SpiceConfig, SpiceIncusConfig, SpiceLoginKind};
// `SoundSink` is a spice_client type that always exists; only making a
// sink is gated behind `audio` (row C7), and the sink itself is shared
// with the RDP driver (T11 C1).
use spice_client::{Endpoint, SoundSink, SpiceErrorHandle, SpiceProvider, SpiceTarget};
use windowing::{NetworkFeedStatus, VmAction};

#[cfg(feature = "audio")]
use crate::driver_feed::sound_sink;
use crate::driver_feed::{
    after_password_saved, load_password_fallback, load_stored_password, missing_password_action,
    session_end_action, spice_login_outcome, spice_session_end_action, store_failed_action,
    DriverFeedAction, SpiceLoginOutcome,
};
use crate::incus_feed::{IncusHandle, IncusProvider, OpenConsole, Screen};
use crate::incus_wait::ShortSessions;
use crate::source_driver::{cannot_open, News, OpenContext, Session, SessionEnd, SourceDriver};
use crate::spice_session::{SessionNews, SpiceSession};

/// Outlives the provider, which belongs to the capture: the only way to read
/// how a session is doing and why it ended.
enum Handle {
    Direct(SpiceErrorHandle),
    Incus(IncusHandle),
}

#[derive(Default)]
pub(crate) struct SpiceDriver {
    handle: Option<Handle>,
    /// When a session settles, shows no picture, or was lost too quickly.
    timeline: SpiceSession,
    /// Incus sessions end by their own rule (O5).
    short_sessions: ShortSessions,
    /// What the console was last said to wait for.
    waiting: Option<NetworkFeedStatus>,
    pictured: bool,
    password_saved: bool,
    /// The input slot of an Incus session and the connection it claimed.
    incus_input: Option<(Arc<remote_input::InputSlot>, u64)>,
    /// The Incus client's folder; `None` is the user's own.
    incus_dir: Option<PathBuf>,
    /// The session's sound (T10): the source's name and the feed its
    /// sink writes into. A new feed per `open` (row C3); dropped with
    /// the session at `ended` and `stop` (row C4).
    #[cfg(feature = "audio")]
    sound: Option<(String, Arc<SoundFeed>)>,
}

impl SpiceDriver {
    #[cfg(test)]
    pub(crate) fn with_incus_dir(dir: PathBuf) -> Self {
        Self { incus_dir: Some(dir), ..Self::default() }
    }

    fn start_direct(
        &mut self,
        name: &str,
        spice: &SpiceConfig,
        password: Option<device_manager::Password>,
        max_fps: u32,
        input: Option<(Arc<remote_input::InputSlot>, u64)>,
        sound: Option<SoundSink>,
    ) -> Box<dyn VideoCaptureProvider> {
        let target = SpiceTarget {
            host: spice.host.trim().to_string(),
            endpoint: Endpoint::Tcp { port: spice.port, tls_port: spice.tls_port },
            password,
            ca_file: spice.ca_file.clone(),
            max_fps,
        };
        let provider = SpiceProvider::connect_with_sound(target, input, sound);
        self.handle = Some(Handle::Direct(provider.error_handle()));
        // The TLS port when set, else the plain port. Never the password.
        let port = spice.endpoint_port().map_or("no port".to_string(), |port| port.to_string());
        let encryption = if spice.tls_port.is_some() { "encrypted" } else { "not encrypted" };
        info!("Feed '{name}': SPICE network feed active — {}:{port} ({encryption})", spice.host);
        Box::new(provider)
    }
}

impl SourceDriver for SpiceDriver {
    /// Loads the password here, on the capture thread, because the keyring
    /// is an external call. The connection itself is made on the driver's own
    /// thread, so only a credential problem is an error here.
    fn open(&mut self, ctx: &OpenContext<'_>) -> Result<Session, DriverFeedAction> {
        self.password_saved = false;
        self.waiting = None;
        self.pictured = false;
        self.incus_input = None;
        #[cfg(feature = "audio")]
        {
            // A re-open starts a new session: the old sound is gone.
            self.sound = None;
        }
        let device = ctx.device()?;
        let SourceKind::Spice(spice) = device.kind() else {
            return Err(cannot_open(format!("device '{}' has no SPICE config", device.name)));
        };
        // An Incus source has no password of its own.
        let password = if spice.incus.is_some() {
            None
        } else {
            let stored = match device.id.as_deref() {
                Some(id) if spice.login == SpiceLoginKind::Password => {
                    load_password_fallback(ctx.config.secrets.store, id, load_stored_password)
                }
                _ => Ok(None),
            };
            match spice_login_outcome(spice.login, stored) {
                SpiceLoginOutcome::Ready(password) => password,
                SpiceLoginOutcome::MissingPassword => return Err(missing_password_action()),
                SpiceLoginOutcome::StoreFailed => return Err(store_failed_action()),
            }
        };
        // Without keyboard and mouse the session stays view-only (I2).
        let input = if device.kvm.as_ref().is_some_and(|kvm| kvm.enabled) {
            ctx.claim_input(device)
        } else {
            None
        };
        let max_fps = ctx.config.pipeline.fps;
        // The session's sound: a new feed per open, only when the
        // settings allow it (rows C1-C3) — the same question the
        // capture cards ask in `startup/audio_start.rs`. The sink goes
        // to the session; the feed stays with the driver until the
        // session ends (row C4). Without the `audio` feature there is
        // no sound at all (row C7).
        #[cfg(feature = "audio")]
        let (sink, feed) = match ctx.config.audio_enabled_for(device) {
            true => {
                let feed = Arc::new(SoundFeed::new());
                (Some(sound_sink("SPICE", Arc::clone(&feed))), Some(feed))
            }
            false => (None, None),
        };
        #[cfg(not(feature = "audio"))]
        let sink = None;
        let video = match &spice.incus {
            Some(incus) => {
                self.incus_input = input.clone();
                let provider = start_incus(self.incus_dir.clone(), incus, max_fps, input, sink);
                self.handle = Some(Handle::Incus(provider.handle()));
                Box::new(provider)
            }
            None => self.start_direct(&device.name, spice, password, max_fps, input, sink),
        };
        // The session runs: the feed is the driver's sound from now on.
        #[cfg(feature = "audio")]
        if let Some(feed) = feed {
            self.sound = Some((device.name.clone(), feed));
        }
        Ok(Session {
            video,
            pool: FramePool::new(DEFAULT_POOL_CAPACITY),
            live_on_open: false,
            apps: None,
        })
    }

    fn on_frame(&mut self, now: Instant) -> News {
        self.pictured = true;
        if let Some((slot, generation)) = &self.incus_input {
            slot.releases_arrived(*generation);
        }
        News { settled: self.timeline.frame(now) == SessionNews::Settled, status: None }
    }

    fn on_idle(&mut self, now: Instant) -> News {
        let mut news = News::default();
        let connected = match &self.handle {
            Some(Handle::Direct(handle)) => handle.is_connected(),
            Some(Handle::Incus(handle)) => {
                // An Incus source says what it waits for (O2, O4).
                let waiting = handle.status();
                if !self.pictured && waiting != self.waiting {
                    // The server answers: earlier failures count no more.
                    news.settled =
                        waiting.as_ref().is_some_and(|status| *status != NetworkFeedStatus::Connecting);
                    news.status = Some(waiting.clone().unwrap_or(NetworkFeedStatus::Connecting));
                    self.waiting = waiting;
                }
                handle.is_connected()
            }
            None => false,
        };
        match self.timeline.idle(now, connected) {
            SessionNews::Settled => news.settled = true,
            SessionNews::NoPicture => {
                // 10 s of live session, as settled (S8); the session is kept.
                info!("Connected, but the machine shows no picture");
                news = News { settled: true, status: Some(NetworkFeedStatus::NoPicture) };
            }
            SessionNews::Nothing => {}
        }
        news
    }

    fn ended(&mut self, now: Instant) -> SessionEnd {
        #[cfg(feature = "audio")]
        {
            // The session is over: its sound is silent at once (row C4).
            self.sound = None;
        }
        let handle = self.handle.take();
        let (mut action, reason) = match &handle {
            Some(Handle::Direct(handle)) => {
                let error = handle.last_error();
                (spice_session_end_action(error.as_ref()), error.map(|error| error.to_string()))
            }
            Some(Handle::Incus(handle)) => (handle.end_action(), handle.last_error_text()),
            None => (session_end_action(None), None),
        };
        if std::mem::take(&mut self.password_saved) {
            action = after_password_saved(action);
        }
        let paused = matches!(&handle, Some(Handle::Incus(handle)) if handle.found_paused());
        if paused {
            // The VM took no input while it was paused.
            if let Some((slot, generation)) = &self.incus_input {
                slot.releases_may_be_lost(*generation);
            }
        }
        action = match &handle {
            // A pause says nothing about the console: no short session.
            Some(Handle::Incus(_)) if paused => {
                self.timeline.reselected();
                action
            }
            Some(Handle::Incus(handle)) => {
                let shown = self.timeline.since_first_picture(now);
                self.timeline.reselected();
                self.short_sessions.ended(shown, handle.waited(), action)
            }
            Some(Handle::Direct(_)) | None => self.timeline.ended(now, action),
        };
        let mut end = SessionEnd::new(action, reason);
        end.at_once = paused;
        end
    }

    fn password_saved(&mut self) {
        self.password_saved = true;
    }

    fn change_vm(&mut self, vm: &str, action: VmAction) {
        if let Some(Handle::Incus(handle)) = &self.handle {
            handle.request_change(vm, action);
        }
    }

    /// Ends the session before another source is opened: the sound goes
    /// silent at once (row C4).
    #[cfg(feature = "audio")]
    fn stop(&mut self) {
        self.sound = None;
    }

    /// The session's sound (row C1): the ready feed under the source's
    /// name, as [`crate::network_feed::sync_network_audio`] expects it.
    #[cfg(feature = "audio")]
    fn audio(&self) -> Option<crate::network_feed::StreamAudio<'_>> {
        let (name, feed) = self.sound.as_ref()?;
        Some(crate::network_feed::StreamAudio {
            name: name.as_str(),
            sound: crate::network_feed::StreamSound::Ready(Arc::clone(feed)),
        })
    }
}

/// The capture source of an Incus VM. Everything that touches the config
/// folder or the server happens in the opener, on the provider's thread.
pub(crate) fn start_incus(
    incus_dir: Option<PathBuf>,
    incus: &SpiceIncusConfig,
    max_fps: u32,
    input: Option<(Arc<remote_input::InputSlot>, u64)>,
    sound: Option<SoundSink>,
) -> IncusProvider {
    let (remote, project, instance) =
        (incus.remote.clone(), incus.project.clone(), incus.instance.clone());
    info!("Opening the console of Incus VM '{instance}' (server '{remote}', project '{project}')");
    let vm = format!("{remote}/{project}/{instance}");
    let host = format!("{instance} on {remote}");
    // The client's folder and this source's server in it, read anew for each
    // call.
    // `say` is false for the state reads, which leave no line in the log.
    let server = move |remote: &str,
                       say: bool|
          -> Result<(PathBuf, incus_client::files::Remote), ApiError> {
        let dir = incus_dir
            .clone()
            .or_else(incus_client::files::default_config_dir)
            .ok_or(ApiError::NotFound)?;
        let remotes = incus_client::files::read_remotes(&dir).map_err(|error| {
            if say {
                warn!("{error}");
            }
            ApiError::Files(incus_client::tls::TlsFilesError::Damaged("config.yml"))
        })?;
        let found = remotes
            .into_iter()
            .find(|found| found.name == remote)
            .filter(|found| matches!(found.access, incus_client::files::Access::Usable { .. }))
            .ok_or(ApiError::NotFound)?;
        Ok((dir, found))
    };
    let change = {
        let (server, remote, project, instance) =
            (server.clone(), remote.clone(), project.clone(), instance.clone());
        move |action: VmAction| -> Result<Changed, ChangeError> {
            let (dir, found) = server(&remote, true)?;
            let action = match action {
                VmAction::Start => StateAction::Start,
                VmAction::Resume => StateAction::Unfreeze,
            };
            incus_client::api::change_vm(&dir, &found, &project, &instance, action)
        }
    };
    let paused = {
        let (server, remote, project, instance) =
            (server.clone(), remote.clone(), project.clone(), instance.clone());
        move || -> Result<bool, ChangeError> {
            let (dir, found) = server(&remote, false)?;
            incus_client::api::vm_is_paused(&dir, &found, &project, &instance)
        }
    };
    let open = move || -> Result<Box<dyn OpenConsole>, ApiError> {
        let (dir, found) = server(&remote, true)?;
        let bridge = Bridge::open(&dir, &found, &project, &instance)?;
        Ok(Box::new(bridge))
    };
    let start_screen = move |endpoint: Endpoint| -> Box<dyn Screen> {
        let target = SpiceTarget {
            host,
            endpoint,
            password: None,
            ca_file: None,
            max_fps,
        };
        Box::new(SpiceProvider::connect_with_sound(target, input, sound))
    };
    IncusProvider::start(vm, open, change, paused, start_screen)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    /// Rows C and E: a still screen proves the session after ten seconds;
    /// three sessions that are lost soon after their first picture park.
    #[test]
    fn only_a_lasting_session_settles_and_quick_losses_park() {
        let mut driver = SpiceDriver::default();
        let start = Instant::now();
        assert!(!driver.on_frame(start).settled);
        assert!(driver.on_idle(start + Duration::from_secs(11)).settled);

        let mut driver = SpiceDriver::default();
        for loss in 1..=3 {
            driver.on_frame(start);
            let end = driver.ended(start + Duration::from_secs(1));
            assert_eq!(end.parks, loss == 3, "loss {loss}");
            let busy = end.status == Some(NetworkFeedStatus::ScreenBusy);
            assert_eq!(busy, loss == 3, "loss {loss}: {:?}", end.status);
        }
    }

    /// No server is needed: the name is not in the empty folder's list.
    #[test]
    fn an_incus_remote_that_is_not_listed_is_a_vm_not_found() {
        use core_pipeline::VideoCaptureProvider;
        let dir = tempfile::tempdir().expect("temp dir");
        let incus = pouncelot_config::SpiceIncusConfig {
            remote: "nowhere".to_string(),
            project: "default".to_string(),
            instance: "vm".to_string(),
        };
        let mut provider = crate::spice_feed::start_incus(
            Some(dir.path().to_path_buf()),
            &incus,
            30,
            None,
            None,
        );
        let handle = provider.handle();
        for _ in 0..50 {
            provider.next_frame_rgba();
            if provider.is_end_of_stream() {
                break;
            }
        }
        assert!(provider.is_end_of_stream());
        assert_eq!(
            handle.end_action(),
            crate::driver_feed::DriverFeedAction::Park(windowing::NetworkFeedStatus::VmNotFound)
        );
    }

    /// The sound of a SPICE source (T10 rows C1 to C6): the driver makes a
    /// feed when the settings allow it, hands it out under the source's
    /// name, and drops it with the session. No server and no sound device:
    /// the sessions fail on their own threads, which is none of this's
    /// business.
    #[cfg(feature = "audio")]
    mod sound {
        use std::sync::Arc;
        use std::time::Instant;

        use crate::driver_feed::sound_sink;
        use crate::network_feed::StreamSound;
        use crate::source_driver::{OpenContext, Session, SourceDriver};
        use crate::spice_feed::SpiceDriver;
        use core_pipeline::sound_feed::SoundFeed;
        use pouncelot_config::DeviceAudioSettings;
        use remote_input::InputRegistry;
        use spice_client::SoundEvent;

        /// One direct SPICE device named "Fake SPICE" on port 1 of this
        /// machine: the session fails fast on its own thread.
        fn direct_config() -> device_manager::AppConfig {
            crate::spice_start_tests::tests::spice_config(
                "    spice:\n      host: 127.0.0.1\n      port: 1",
            )
        }

        /// Opens the first source of `config`, as the capture loop does.
        fn open(driver: &mut SpiceDriver, config: &device_manager::AppConfig) -> Session {
            let ctx = OpenContext { config, index: 0, input: &InputRegistry::new(), app: None };
            driver.open(&ctx).expect("the source opens")
        }

        /// The ready feed the driver hands out.
        fn ready_feed(driver: &SpiceDriver) -> Arc<SoundFeed> {
            let audio = driver.audio().expect("the source has sound");
            match audio.sound {
                StreamSound::Ready(feed) => feed,
                StreamSound::Opus { .. } => panic!("a SPICE source never brings Opus"),
            }
        }

        /// Row C1: sound on — `open` leaves a ready feed under the source's
        /// name.
        #[test]
        fn sound_on_gives_a_ready_feed_under_the_source_name() {
            let config = direct_config();
            let mut driver = SpiceDriver::default();
            let _session = open(&mut driver, &config);
            let audio = driver.audio().expect("sound is on by default");
            assert_eq!(audio.name, "Fake SPICE");
            assert!(matches!(audio.sound, StreamSound::Ready(_)));
        }

        /// Row C2: sound off — globally or for this source — `open` makes no
        /// feed and `audio` gives nothing.
        #[test]
        fn sound_off_gives_no_feed() {
            // Globally off: the global switch wins over everything.
            let mut config = direct_config();
            config.audio.enabled = false;
            let mut driver = SpiceDriver::default();
            let _session = open(&mut driver, &config);
            assert!(driver.audio().is_none());

            // Off for this source alone, through the per-device map.
            let mut config = direct_config();
            config.audio.per_device.insert(
                "Fake SPICE".to_string(),
                DeviceAudioSettings {
                    audio_enabled: Some(false),
                    audio_input_device: None,
                    sample_rate: None,
                },
            );
            let mut driver = SpiceDriver::default();
            let _session = open(&mut driver, &config);
            assert!(driver.audio().is_none());

            // Off for this source alone, through the device's own setting.
            let mut config = direct_config();
            config.devices[0].audio_enabled = Some(false);
            let mut driver = SpiceDriver::default();
            let _session = open(&mut driver, &config);
            assert!(driver.audio().is_none());
        }

        /// Row C3: opening again makes a new feed, not the old one.
        #[test]
        fn opening_again_gives_a_new_feed() {
            let config = direct_config();
            let mut driver = SpiceDriver::default();
            let first = open(&mut driver, &config);
            let first_feed = ready_feed(&driver);
            drop(first);
            let _second = open(&mut driver, &config);
            let second_feed = ready_feed(&driver);
            assert!(!Arc::ptr_eq(&first_feed, &second_feed));
        }

        /// Row C4: the end of the session ends the sound.
        #[test]
        fn the_end_of_a_session_drops_the_feed() {
            let config = direct_config();
            let mut driver = SpiceDriver::default();
            let session = open(&mut driver, &config);
            assert!(driver.audio().is_some());
            let _end = driver.ended(Instant::now());
            assert!(driver.audio().is_none(), "ended drops the feed");
            drop(session);

            let mut driver = SpiceDriver::default();
            let session = open(&mut driver, &config);
            assert!(driver.audio().is_some());
            driver.stop();
            assert!(driver.audio().is_none(), "stop drops the feed");
            drop(session);
        }

        /// Row C5: an Incus source makes its feed at `open` the same way.
        /// No server: the empty folder's opener fails on its own thread.
        #[test]
        fn an_incus_source_makes_its_feed_too() {
            let dir = tempfile::tempdir().expect("temp dir");
            let config = crate::spice_start_tests::tests::spice_config(
                "    spice:\n      incus:\n        remote: fake\n        instance: vm1",
            );
            let mut driver = SpiceDriver::with_incus_dir(dir.path().to_path_buf());
            let _session = open(&mut driver, &config);
            let audio = driver.audio().expect("sound is on by default");
            assert_eq!(audio.name, "Fake SPICE");
            assert!(matches!(audio.sound, StreamSound::Ready(_)));
        }

        /// Row C6: the sink moves a real `SoundFeed` — Start and Data fill
        /// its ring, Stop empties it, and a rate the player refuses leaves
        /// it silent.
        #[test]
        fn the_sink_moves_a_real_feed() {
            // 960 samples of stereo 16-bit sound.
            let bytes = [0u8; 1920];
            let feed = Arc::new(SoundFeed::new());
            let mut sink = sound_sink("SPICE", Arc::clone(&feed));
            sink(SoundEvent::Start { channels: 2, rate: 48_000 });
            sink(SoundEvent::Data(&bytes));
            assert!(feed.ring_buffer().available() > 0, "the ring holds the sound");
            sink(SoundEvent::Stop);
            assert_eq!(feed.ring_buffer().available(), 0, "stop empties the ring");

            // A rate of 1 Hz is refused: the feed stays silent.
            let feed = Arc::new(SoundFeed::new());
            let mut sink = sound_sink("SPICE", Arc::clone(&feed));
            sink(SoundEvent::Start { channels: 2, rate: 1 });
            sink(SoundEvent::Data(&bytes));
            assert_eq!(feed.ring_buffer().available(), 0, "a refused format is silent");
        }
    }
}
