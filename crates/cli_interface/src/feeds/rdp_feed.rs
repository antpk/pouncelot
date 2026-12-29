//! RDP as a [`SourceDriver`]: a Windows machine's desktop.

#[cfg(feature = "audio")]
use std::sync::Arc;
use std::time::Instant;

use core_pipeline::buffer_pool::{FramePool, DEFAULT_POOL_CAPACITY};
#[cfg(feature = "audio")]
use core_pipeline::sound_feed::SoundFeed;
use device_manager::Password;
use log::info;
use pouncelot_config::SourceKind;
use rdp_client::{EndReason, LoginRefusal, RdpError, RdpErrorHandle, RdpProvider, RdpTarget};
use windowing::{NetworkFeedStatus, StatusTone};

#[cfg(feature = "audio")]
use crate::driver_feed::sound_sink;
use crate::driver_feed::{
    after_password_saved, load_password_fallback, load_stored_password, missing_password_action,
    store_failed_action,
    DriverFeedAction::{self, Park, Retry},
    REASON_CONNECTION_LOST, REASON_PROTOCOL, REASON_UNSUPPORTED,
};
use crate::source_driver::{cannot_open, News, OpenContext, Session, SessionEnd, SourceDriver};

#[derive(Default)]
pub(crate) struct RdpDriver {
    /// Outlives the provider, which belongs to the capture.
    error: Option<RdpErrorHandle>,
    password_saved: bool,
    /// The session's sound (T11 row C1): the source's name and the feed
    /// its sink writes into. A new feed per `open` (row C3), dropped
    /// with the session at `ended` and `stop` (row C4).
    #[cfg(feature = "audio")]
    sound: Option<(String, Arc<SoundFeed>)>,
}

#[cfg(feature = "audio")]
impl RdpDriver {
    /// Drops the session's sound and empties its ring, so that nothing is
    /// left to play while the next source opens.
    fn silence(&mut self) {
        if let Some((_, feed)) = self.sound.take() {
            feed.stop();
        }
    }
}

impl SourceDriver for RdpDriver {
    /// Loads the password here, on the capture thread, because the keyring
    /// is an external call. Everything else, the check of the certificate
    /// before the login included, happens on the driver's own thread.
    fn open(&mut self, ctx: &OpenContext<'_>) -> Result<Session, DriverFeedAction> {
        self.password_saved = false;
        #[cfg(feature = "audio")]
        {
            // A re-open starts a new session: the old sound is gone.
            self.sound = None;
        }
        let device = ctx.device()?;
        let SourceKind::Rdp(rdp) = device.kind() else {
            return Err(cannot_open(format!("device '{}' has no RDP config", device.name)));
        };
        // Without a trusted certificate the driver stops before the login, so
        // it needs neither the user, the password nor the keyboard.
        let trusted = rdp.certificate.is_some();
        if trusted && rdp.user.trim().is_empty() {
            return Err(Park(message(
                "Needs a user name",
                StatusTone::NeedsUser,
                Some("Edit this source in the settings and enter the Windows account name."),
            )));
        }
        let size = |side: u32| u16::try_from(side).unwrap_or(u16::MAX);
        let stored = match device.id.as_deref() {
            _ if !trusted => Ok(Some(Password::new(""))),
            Some(id) => load_password_fallback(ctx.config.secrets.store, id, load_stored_password),
            // A source without an id cannot have a stored password.
            None => Ok(None),
        };
        let password = match stored {
            Ok(Some(password)) => password,
            Ok(None) => return Err(missing_password_action()),
            Err(_) => return Err(store_failed_action()),
        };
        // The session's sound: a new feed per open, only when the
        // settings allow it (rows C1-C3) — the same question the SPICE
        // driver asks. The sink goes to the session; the feed stays with
        // the driver until the session ends (row C4). Without the
        // `audio` feature there is no sound at all.
        #[cfg(feature = "audio")]
        let (sink, feed) = match ctx.config.audio_enabled_for(device) {
            true => {
                let feed = Arc::new(SoundFeed::new());
                (Some(sound_sink("RDP", Arc::clone(&feed))), Some(feed))
            }
            false => (None, None),
        };
        #[cfg(not(feature = "audio"))]
        let sink = None;
        let provider = RdpProvider::connect_with_sound(
            RdpTarget {
                host: rdp.host.trim().to_string(),
                port: rdp.port,
                user: rdp.user.trim().to_string(),
                domain: rdp.domain.clone(),
                password,
                width: size(rdp.resolution.width),
                height: size(rdp.resolution.height),
                max_fps: ctx.config.pipeline.fps,
                certificate: rdp.certificate.clone(),
                input: if trusted { ctx.claim_input(device) } else { None },
            },
            sink,
        );
        self.error = Some(provider.error_handle());
        // The session runs: the feed is the driver's sound from now on.
        #[cfg(feature = "audio")]
        if let Some(feed) = feed {
            self.sound = Some((device.name.clone(), feed));
        }
        info!("Feed '{}': RDP network feed active — {}:{}", device.name, rdp.host, rdp.port);
        Ok(Session {
            video: Box::new(provider),
            pool: FramePool::new(DEFAULT_POOL_CAPACITY),
            live_on_open: false,
            apps: None,
        })
    }

    /// The desktop only comes after the login.
    fn on_frame(&mut self, _now: Instant) -> News {
        News { settled: true, status: None }
    }

    fn on_idle(&mut self, _now: Instant) -> News {
        News::default()
    }

    fn ended(&mut self, _now: Instant) -> SessionEnd {
        #[cfg(feature = "audio")]
        {
            // The session is over: its sound is silent at once (row C4).
            self.silence();
        }
        let error = self.error.take().and_then(|handle| handle.last_error());
        let mut action = end_action(error.as_ref());
        if std::mem::take(&mut self.password_saved) {
            action = after_password_saved(action);
        }
        SessionEnd::new(action, error.map(|error| error.to_string()))
    }

    fn password_saved(&mut self) {
        self.password_saved = true;
    }

    /// Ends the session before another source is opened: the sound goes
    /// silent at once (row C4).
    #[cfg(feature = "audio")]
    fn stop(&mut self) {
        self.silence();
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

fn message(text: &str, tone: StatusTone, request: Option<&str>) -> NetworkFeedStatus {
    NetworkFeedStatus::Message {
        text: text.to_string(),
        tone,
        request: request.map(str::to_string),
    }
}

/// What to show after a session ended, and whether to try again. Everything
/// a person decided, here or on the machine, waits for a person: trying again
/// would lock an account, or take the screen back from whoever has it now.
fn end_action(error: Option<&RdpError>) -> DriverFeedAction {
    let failed = |text: &str| message(text, StatusTone::Failed, None);
    let stream_failed = |reason: &str| NetworkFeedStatus::StreamFailed { reason: reason.to_string() };
    match error {
        None | Some(RdpError::ConnectionLost(_)) => Retry(stream_failed(REASON_CONNECTION_LOST)),
        // Windows refuses the port while Remote Desktop is off, so the two
        // look the same from here.
        Some(RdpError::CannotReachHost { .. }) => {
            Retry(failed("Host unreachable, or Remote Desktop is off"))
        }
        Some(RdpError::Protocol(_)) => Retry(stream_failed(REASON_PROTOCOL)),
        Some(RdpError::Unsupported(_)) => Park(stream_failed(REASON_UNSUPPORTED)),
        Some(RdpError::UnknownCertificate { .. }) => Park(message(
            "Waiting for you to check the certificate",
            StatusTone::NeedsUser,
            Some(
                "This is the first connection to this machine.\n\
                 Edit this source in the settings and check its certificate.",
            ),
        )),
        Some(RdpError::CertificateChanged { .. }) => Park(message(
            "The machine's certificate has changed",
            StatusTone::Failed,
            Some(
                "This machine shows a different certificate than the one you trusted.\n\
                 Nothing was sent to it. If you did not expect this, do not trust it;\n\
                 otherwise check the certificate again in this source's settings.",
            ),
        )),
        Some(RdpError::LoginRefused { reason }) => Park(match reason {
            LoginRefusal::WrongPassword => NetworkFeedStatus::LoginRefused,
            LoginRefusal::PasswordExpired => failed("Login refused — the password has expired"),
            LoginRefusal::PasswordMustChange => {
                failed("Login refused — change the password on the machine first")
            }
            LoginRefusal::AccountDisabled => failed("Login refused — the account is disabled"),
            LoginRefusal::AccountLocked => failed("Login refused — the account is locked"),
            LoginRefusal::AccountRestricted => {
                failed("Login refused — Windows does not allow it, for example without a password")
            }
            LoginRefusal::NotAllowed => {
                failed("Login refused — this account may not use Remote Desktop")
            }
            LoginRefusal::Other(_) => failed("Login refused by the machine"),
        }),
        Some(RdpError::LoginBrokeOff(_)) => Park(message(
            "The login broke off",
            StatusTone::Failed,
            Some(
                "The machine ended the login without saying why.\n\
                 Choose this source again to retry, or check its password first.",
            ),
        )),
        Some(RdpError::TakenOver) => Park(failed("Someone else has logged in to this machine")),
        Some(RdpError::EndedByServer { reason }) => Park(failed(match reason {
            EndReason::SignedOut => "The user signed out",
            EndReason::Administrator => "The session was ended on the machine",
            EndReason::IdleTimeout => "The machine ended the session — idle for too long",
            EndReason::TimeLimit => "The machine ended the session — time limit reached",
            EndReason::Other(_) => "The machine ended the session",
        })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Rows B, D, F, G, H, I and J: who has to act, and what is shown.
    #[test]
    fn every_end_is_explained_and_only_passing_ones_are_retried() {
        let fingerprint = || "sha256:00".to_string();
        let refused = |reason| RdpError::LoginRefused { reason };
        let ended = |reason| RdpError::EndedByServer { reason };
        let rows = [
            (None, false, "the connection was lost"),
            (Some(RdpError::ConnectionLost("reset".into())), false, "the connection was lost"),
            (
                Some(RdpError::CannotReachHost { host: "pc".into(), port: 3389, reason: "x".into() }),
                false,
                "Remote Desktop is off",
            ),
            (Some(RdpError::Protocol("x".into())), false, "invalid protocol"),
            (Some(RdpError::Unsupported("x".into())), true, "cannot show"),
            (Some(RdpError::UnknownCertificate { fingerprint: fingerprint() }), true, "check the certificate"),
            (Some(RdpError::CertificateChanged { fingerprint: fingerprint() }), true, "has changed"),
            (Some(refused(LoginRefusal::WrongPassword)), true, "check the password"),
            (Some(refused(LoginRefusal::AccountLocked)), true, "locked"),
            (Some(refused(LoginRefusal::NotAllowed)), true, "may not use Remote Desktop"),
            (Some(RdpError::LoginBrokeOff("x".into())), true, "broke off"),
            (Some(RdpError::TakenOver), true, "Someone else"),
            (Some(ended(EndReason::SignedOut)), true, "signed out"),
            (Some(ended(EndReason::Administrator)), true, "ended on the machine"),
        ];
        for (error, parks, words) in rows {
            let action = end_action(error.as_ref());
            assert_eq!(action.parks(), parks, "{error:?}");
            let shown = action.status().display();
            assert!(shown.contains(words), "{error:?} shows '{shown}'");
        }
    }

    /// Row G: what is missing is asked for before anything is tried.
    #[test]
    fn a_trusted_machine_still_needs_a_user_and_a_password() {
        let mut device = device_manager::ConfigDevice::with_defaults("PC", "");
        device.rdp = Some(pouncelot_config::RdpConfig {
            host: "pc".into(),
            certificate: Some(format!("sha256:{}", "0".repeat(64))),
            ..Default::default()
        });
        let mut config = device_manager::AppConfig { devices: vec![device], ..Default::default() };
        let input = remote_input::InputRegistry::new();
        let mut open = |config: &device_manager::AppConfig| {
            let ctx = OpenContext { config, index: 0, input: &input, app: None };
            RdpDriver::default().open(&ctx).err().expect("nothing to log in with")
        };
        let action = open(&config);
        assert!(action.parks() && action.status().display().contains("user name"), "asks for the user name");
        if let Some(rdp) = &mut config.devices[0].rdp {
            rdp.user = "me".into();
        }
        assert_eq!(open(&config), Park(NetworkFeedStatus::PasswordNeeded));
    }

    #[test]
    fn both_certificate_problems_tell_the_user_what_to_do() {
        for error in [
            RdpError::UnknownCertificate { fingerprint: String::new() },
            RdpError::CertificateChanged { fingerprint: String::new() },
        ] {
            let action = end_action(Some(&error));
            let NetworkFeedStatus::Message { request: Some(request), .. } = action.status() else {
                panic!("{error:?}: nothing asked");
            };
            assert!(request.contains("settings"), "{request}");
        }
    }

    /// The sound of an RDP source (T11 rows C1 to C4): the driver makes a
    /// feed when the settings allow it, hands it out under the source's
    /// name, and drops it with the session. No server, no password and no
    /// sound device: without a certificate the driver needs neither a
    /// password nor the keyring, and the session fails fast on its own
    /// thread, which is none of this's business.
    #[cfg(feature = "audio")]
    mod sound {
        use std::sync::Arc;
        use std::time::Instant;

        use crate::network_feed::StreamSound;
        use crate::rdp_feed::RdpDriver;
        use crate::source_driver::{OpenContext, Session, SourceDriver};
        use core_pipeline::sound_convert::{SampleKind, SoundFormat};
        use core_pipeline::sound_feed::SoundFeed;
        use pouncelot_config::DeviceAudioSettings;
        use remote_input::InputRegistry;

        /// One RDP device named "Fake RDP" on port 1 of this machine and
        /// without a certificate: no password and no keyring, and the
        /// session fails fast on its own thread.
        fn rdp_config() -> device_manager::AppConfig {
            let mut device = device_manager::ConfigDevice::with_defaults("Fake RDP", "");
            device.rdp = Some(pouncelot_config::RdpConfig {
                host: "127.0.0.1".into(),
                port: 1,
                certificate: None,
                ..Default::default()
            });
            device_manager::AppConfig { devices: vec![device], ..Default::default() }
        }

        /// Opens the first source of `config`, as the capture loop does.
        fn open(driver: &mut RdpDriver, config: &device_manager::AppConfig) -> Session {
            let ctx = OpenContext { config, index: 0, input: &InputRegistry::new(), app: None };
            driver.open(&ctx).expect("the source opens")
        }

        /// The ready feed the driver hands out.
        fn ready_feed(driver: &RdpDriver) -> Arc<SoundFeed> {
            let audio = driver.audio().expect("the source has sound");
            match audio.sound {
                StreamSound::Ready(feed) => feed,
                StreamSound::Opus { .. } => panic!("an RDP source never brings Opus"),
            }
        }

        /// Row C1: sound on — `open` leaves a ready feed under the source's
        /// name.
        #[test]
        fn sound_on_gives_a_ready_feed_under_the_source_name() {
            let config = rdp_config();
            let mut driver = RdpDriver::default();
            let _session = open(&mut driver, &config);
            let audio = driver.audio().expect("sound is on by default");
            assert_eq!(audio.name, "Fake RDP");
            assert!(matches!(audio.sound, StreamSound::Ready(_)));
        }

        /// Row C2: sound off — globally or for this source — `open` makes no
        /// feed and `audio` gives nothing.
        #[test]
        fn sound_off_gives_no_feed() {
            // Globally off: the global switch wins over everything.
            let mut config = rdp_config();
            config.audio.enabled = false;
            let mut driver = RdpDriver::default();
            let _session = open(&mut driver, &config);
            assert!(driver.audio().is_none());

            // Off for this source alone, through the per-device map.
            let mut config = rdp_config();
            config.audio.per_device.insert(
                "Fake RDP".to_string(),
                DeviceAudioSettings {
                    audio_enabled: Some(false),
                    audio_input_device: None,
                    sample_rate: None,
                },
            );
            let mut driver = RdpDriver::default();
            let _session = open(&mut driver, &config);
            assert!(driver.audio().is_none());

            // Off for this source alone, through the device's own setting.
            let mut config = rdp_config();
            config.devices[0].audio_enabled = Some(false);
            let mut driver = RdpDriver::default();
            let _session = open(&mut driver, &config);
            assert!(driver.audio().is_none());
        }

        /// Row C3: opening again makes a new feed, not the old one.
        #[test]
        fn opening_again_gives_a_new_feed() {
            let config = rdp_config();
            let mut driver = RdpDriver::default();
            let first = open(&mut driver, &config);
            let first_feed = ready_feed(&driver);
            drop(first);
            let _second = open(&mut driver, &config);
            let second_feed = ready_feed(&driver);
            assert!(!Arc::ptr_eq(&first_feed, &second_feed));
        }

        /// Row C4: the old sound is silent at once, not only once the next
        /// source is open.
        #[test]
        fn ending_or_stopping_empties_the_ring() {
            let ends: [fn(&mut RdpDriver); 2] = [
                |driver| {
                    let _end = driver.ended(Instant::now());
                },
                |driver| driver.stop(),
            ];
            for end in ends {
                let config = rdp_config();
                let mut driver = RdpDriver::default();
                let _session = open(&mut driver, &config);
                let feed = ready_feed(&driver);
                let format = SoundFormat::new(SampleKind::I16, 2, 48_000).expect("a usual format");
                feed.start(format);
                feed.write(&[0u8; 1920]);
                assert!(feed.ring_buffer().available() > 0, "the ring holds the sound");
                end(&mut driver);
                assert_eq!(feed.ring_buffer().available(), 0, "the old sound is gone");
            }
        }

        /// Row C4: the end of the session ends the sound.
        #[test]
        fn the_end_of_a_session_drops_the_feed() {
            let config = rdp_config();
            let mut driver = RdpDriver::default();
            let session = open(&mut driver, &config);
            assert!(driver.audio().is_some());
            let _end = driver.ended(Instant::now());
            assert!(driver.audio().is_none(), "ended drops the feed");
            drop(session);

            let mut driver = RdpDriver::default();
            let session = open(&mut driver, &config);
            assert!(driver.audio().is_some());
            driver.stop();
            assert!(driver.audio().is_none(), "stop drops the feed");
            drop(session);
        }
    }
}
