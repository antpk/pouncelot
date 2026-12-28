//! What the tests of the network sources share: one source started the way
//! the capture loop starts it, and the whole loop on its own thread.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Instant;

use core_pipeline::VideoCapture;
use crossbeam::channel::{bounded, Receiver, Sender};
use device_manager::AppConfig;
use remote_input::InputRegistry;
use windowing::live_apply::CaptureCommand;
use windowing::NetworkFeedStatus;

use crate::capture_loop::{
    create_capture_for_feed, forget_sent, open_card, open_network_source, sent_to,
    spawn_capture_thread, CardOpener, CardReturn, LatestFrameSender, Opened, Sent, Shared,
    WindowProxy, CARD_RETURN_DELAY,
};
use crate::driver_feed::{DriverFeedAction, TEST_SETTINGS_FOLDER};
use crate::source_driver::{DriverFactory, News, OpenContext, SourceDriver};

/// A window that does not exist: publishing to it does nothing.
pub(crate) fn no_window() -> WindowProxy {
    let window = Arc::new(Mutex::new(None));
    forget_sent(&window);
    window
}

pub(crate) fn with_shared<R>(
    window: &WindowProxy,
    input: &InputRegistry,
    run: impl FnOnce(&Shared<'_>) -> R,
) -> R {
    run(&Shared {
        window,
        input,
        driver_for: crate::drivers::driver_for,
        open_card,
    })
}

/// One started source. Dropping it ends its session, as a switch does.
pub(crate) struct TestFeed {
    pub(crate) capture: VideoCapture,
    pub(crate) driver: Box<dyn SourceDriver>,
    pub(crate) live: bool,
    pub(crate) parks: bool,
}

impl TestFeed {
    /// Starts source `index` with the call the capture loop makes.
    pub(crate) fn start(config: &AppConfig, index: usize, input: &InputRegistry) -> Self {
        let opened = with_shared(&no_window(), input, |shared| {
            create_capture_for_feed(config, index, &mut None, &HashMap::new(), shared)
        });
        Self::new(opened.expect("a network source never fails the switch itself"))
    }

    /// Starts the first source with `driver`, a new one or the one of an
    /// earlier session.
    pub(crate) fn start_with(
        driver: Box<dyn SourceDriver>,
        config: &AppConfig,
        input: &InputRegistry,
    ) -> Self {
        let ctx = OpenContext { config, index: 0, input, app: None };
        Self::new(with_shared(&no_window(), input, |shared| {
            open_network_source(driver, &ctx, "test", shared)
        }))
    }

    fn new(opened: Opened) -> Self {
        assert!(opened.claimed.claim.is_none(), "a network source never claims a device");
        Self {
            capture: opened.claimed.capture,
            driver: opened.driver.expect("a network source has a driver"),
            live: opened.live,
            parks: opened.parks,
        }
    }

    /// What the driver makes of the end of the session.
    pub(crate) fn end_action(&mut self) -> DriverFeedAction {
        self.end().0
    }

    /// The same with the reason for the log.
    pub(crate) fn end(&mut self) -> (DriverFeedAction, String) {
        let end = self.driver.ended(Instant::now());
        let status = end.status.expect("this kind of source says why it ended");
        let action =
            if end.parks { DriverFeedAction::Park(status) } else { DriverFeedAction::Retry(status) };
        (action, end.reason)
    }

    pub(crate) fn idle(&mut self) -> News {
        self.driver.on_idle(Instant::now())
    }
}

/// The default sound-retry setup of a test loop (plan T9): the production
/// waits, but a restart that can never reach a sound device — a loop test
/// must never touch the computer's sound cards. Feature `test-support` of
/// core_pipeline provides the restart.
#[cfg(feature = "audio")]
pub(crate) fn test_sound_retry() -> crate::capture_loop::SoundRetry {
    crate::capture_loop::SoundRetry {
        waits: crate::capture_loop::SOUND_RETRY_WAITS.to_vec(),
        restart: Box::new(|audio, name, _path| audio.restart_test_capture(name)),
    }
}

/// Ends the thread of a test that failed: it would go on beside the next one.
pub(crate) struct StopOnDrop(Arc<AtomicBool>);

impl StopOnDrop {
    /// For a test that ends the thread itself.
    pub(crate) fn disarm(mut self) -> Arc<AtomicBool> {
        std::mem::take(&mut self.0)
    }
}

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// The capture thread without a window.
pub(crate) struct TestLoop {
    pub(crate) thread: JoinHandle<()>,
    pub(crate) commands: Sender<CaptureCommand>,
    pub(crate) app_picks: Sender<String>,
    pub(crate) frames: Receiver<windowing::IncomingFrame>,
    pub(crate) input: Arc<InputRegistry>,
    window: WindowProxy,
    /// The pipeline the capture thread runs, so tests can register do-nothing
    /// captures and watch the loop stop and restart a card's sound
    /// (feature `test-support` of core_pipeline).
    #[cfg(feature = "audio")]
    pub(crate) audio: Arc<Mutex<core_pipeline::audio::AudioPipeline>>,
    pub(crate) stop: StopOnDrop,
}

impl TestLoop {
    pub(crate) fn start(config: AppConfig, feed: usize) -> Self {
        Self::start_with(config, feed, crate::drivers::driver_for)
    }

    pub(crate) fn start_with(config: AppConfig, feed: usize, driver_for: DriverFactory) -> Self {
        Self::start_with_card(config, feed, driver_for, open_card)
    }

    pub(crate) fn start_with_card(
        config: AppConfig,
        feed: usize,
        driver_for: DriverFactory,
        open_card: CardOpener,
    ) -> Self {
        Self::start_with_return(
            config,
            feed,
            driver_for,
            open_card,
            CardReturn { watch: Default::default(), delay: CARD_RETURN_DELAY },
        )
    }

    /// The whole setup of the capture thread, including the card-return
    /// setup (plan T8c). The tests that watch a card coming back pass their
    /// own [`CardReturn`]; everything else uses the default watch.
    pub(crate) fn start_with_return(
        config: AppConfig,
        feed: usize,
        driver_for: DriverFactory,
        open_card: CardOpener,
        card_return: CardReturn,
    ) -> Self {
        Self::start_all(
            config,
            feed,
            driver_for,
            open_card,
            card_return,
            #[cfg(feature = "audio")]
            test_sound_retry(),
        )
    }

    /// The whole setup with the loop's own sound-retry setup (plan T9): the
    /// tests that watch the sound retries pass their own [`SoundRetry`];
    /// everything else uses [`test_sound_retry`], whose restart never
    /// reaches a sound device.
    #[cfg(feature = "audio")]
    pub(crate) fn start_with_sound_retry(
        config: AppConfig,
        feed: usize,
        driver_for: DriverFactory,
        open_card: CardOpener,
        card_return: CardReturn,
        sound_retry: crate::capture_loop::SoundRetry,
    ) -> Self {
        Self::start_all(
            config,
            feed,
            driver_for,
            open_card,
            card_return,
            #[cfg(feature = "audio")]
            sound_retry,
        )
    }

    fn start_all(
        config: AppConfig,
        feed: usize,
        driver_for: DriverFactory,
        open_card: CardOpener,
        card_return: CardReturn,
        #[cfg(feature = "audio")] sound_retry: crate::capture_loop::SoundRetry,
    ) -> Self {
        // RUST_LOG shows the thread's log while debugging a test.
        let _ = env_logger::Builder::from_default_env().try_init();
        let shutdown = Arc::new(AtomicBool::new(false));
        let (frame_tx, frames) = bounded(2);
        let (commands, command_rx) = bounded(16);
        let (app_picks, app_pick_rx) = bounded(1);
        let input = Arc::new(InputRegistry::new());
        let window = no_window();
        #[cfg(feature = "audio")]
        let audio_pipeline = Arc::new(Mutex::new(core_pipeline::audio::AudioPipeline::new(
            core_pipeline::audio::AudioConfig::default(),
        )));
        let thread = spawn_capture_thread(
            LatestFrameSender::new(frame_tx, frames.clone()),
            config,
            feed,
            shutdown.clone(),
            Arc::new(AtomicU64::new(0)),
            window.clone(),
            command_rx,
            app_pick_rx,
            input.clone(),
            driver_for,
            open_card,
            card_return,
            #[cfg(feature = "audio")]
            sound_retry,
            #[cfg(feature = "audio")]
            Arc::clone(&audio_pipeline),
        );
        Self {
            thread,
            commands,
            app_picks,
            frames,
            input,
            window,
            #[cfg(feature = "audio")]
            audio: audio_pipeline,
            stop: StopOnDrop(shutdown),
        }
    }

    /// Every status the window was sent, in order; `None` is "no network
    /// source".
    pub(crate) fn statuses(&self) -> Vec<Option<NetworkFeedStatus>> {
        let status = |sent| match sent {
            Sent::Status(status) => Some(status),
            _ => None,
        };
        self.sent().into_iter().filter_map(status).collect()
    }

    /// Everything the tests can see of what the window was sent.
    pub(crate) fn sent(&self) -> Vec<Sent> {
        sent_to(&self.window)
    }

    pub(crate) fn stop(self) {
        drop(self.stop);
        self.thread.join().expect("the capture thread ends cleanly");
    }
}

/// The variables that move the settings folder: the first on Linux, the
/// second elsewhere.
const FOLDER_VARS: [&str; 2] = ["XDG_CONFIG_HOME", "POUNCELOT_HOME"];

/// Restores [`FOLDER_VARS`] when the test ends (even on panic): the
/// file secret store resolves through them, and the variables are
/// process-wide (tests run single-threaded).
pub(crate) struct SettingsFolder {
    saved: [Option<std::ffi::OsString>; 2],
}

impl SettingsFolder {
    /// Point the settings folder at `dir` for the duration.
    pub(crate) fn set(dir: &std::path::Path) -> Self {
        let saved = FOLDER_VARS.map(|name| std::env::var_os(name));
        for name in FOLDER_VARS {
            std::env::set_var(name, dir);
        }
        TEST_SETTINGS_FOLDER.store(true, Ordering::SeqCst);
        Self { saved }
    }
}

impl Drop for SettingsFolder {
    fn drop(&mut self) {
        TEST_SETTINGS_FOLDER.store(false, Ordering::SeqCst);
        for (name, saved) in FOLDER_VARS.iter().zip(&self.saved) {
            match saved {
                Some(value) => std::env::set_var(name, value),
                None => std::env::remove_var(name),
            }
        }
    }
}
