//! SPICE as a [`SourceDriver`]: straight to a server, or to the console of
//! an Incus VM.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use core_pipeline::buffer_pool::{FramePool, DEFAULT_POOL_CAPACITY};
use core_pipeline::VideoCaptureProvider;
use incus_client::api::ApiError;
use incus_client::bridge::Bridge;
use log::{info, warn};
use pouncelot_config::{SourceKind, SpiceConfig, SpiceIncusConfig, SpiceLoginKind};
use spice_client::{Endpoint, SpiceErrorHandle, SpiceProvider, SpiceTarget};
use windowing::NetworkFeedStatus;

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
    /// The Incus client's folder; `None` is the user's own.
    incus_dir: Option<PathBuf>,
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
    ) -> Box<dyn VideoCaptureProvider> {
        let target = SpiceTarget {
            host: spice.host.trim().to_string(),
            endpoint: Endpoint::Tcp { port: spice.port, tls_port: spice.tls_port },
            password,
            ca_file: spice.ca_file.clone(),
            max_fps,
        };
        let provider = SpiceProvider::connect_with_input(target, input);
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
        let video = match &spice.incus {
            Some(incus) => {
                let provider = start_incus(self.incus_dir.clone(), incus, max_fps, input);
                self.handle = Some(Handle::Incus(provider.handle()));
                Box::new(provider)
            }
            None => self.start_direct(&device.name, spice, password, max_fps, input),
        };
        Ok(Session {
            video,
            pool: FramePool::new(DEFAULT_POOL_CAPACITY),
            live_on_open: false,
            apps: None,
        })
    }

    fn on_frame(&mut self, now: Instant) -> News {
        self.pictured = true;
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
        action = match &handle {
            Some(Handle::Incus(handle)) => {
                let shown = self.timeline.since_first_picture(now);
                self.timeline.reselected();
                self.short_sessions.ended(shown, handle.waited(), action)
            }
            Some(Handle::Direct(_)) | None => self.timeline.ended(now, action),
        };
        SessionEnd::new(action, reason)
    }

    fn password_saved(&mut self) {
        self.password_saved = true;
    }
}

/// The capture source of an Incus VM. Everything that touches the config
/// folder or the server happens in the opener, on the provider's thread.
pub(crate) fn start_incus(
    incus_dir: Option<PathBuf>,
    incus: &SpiceIncusConfig,
    max_fps: u32,
    input: Option<(Arc<remote_input::InputSlot>, u64)>,
) -> IncusProvider {
    let (remote, project, instance) =
        (incus.remote.clone(), incus.project.clone(), incus.instance.clone());
    info!("Opening the console of Incus VM '{instance}' (server '{remote}', project '{project}')");
    let vm = format!("{remote}/{project}/{instance}");
    let host = format!("{instance} on {remote}");
    let open = move || -> Result<Box<dyn OpenConsole>, ApiError> {
        let dir = incus_dir
            .clone()
            .or_else(incus_client::files::default_config_dir)
            .ok_or(ApiError::NotFound)?;
        let remotes = incus_client::files::read_remotes(&dir).map_err(|error| {
            warn!("{error}");
            ApiError::Files(incus_client::tls::TlsFilesError::Damaged("config.yml"))
        })?;
        let found = remotes
            .iter()
            .find(|found| found.name == remote)
            .filter(|found| matches!(found.access, incus_client::files::Access::Usable { .. }))
            .ok_or(ApiError::NotFound)?;
        let bridge = Bridge::open(&dir, found, &project, &instance)?;
        Ok(Box::new(bridge))
    };
    let start_screen = move |socket: &Path| -> Box<dyn Screen> {
        let target = SpiceTarget {
            host,
            endpoint: Endpoint::Unix(socket.to_path_buf()),
            password: None,
            ca_file: None,
            max_fps,
        };
        Box::new(SpiceProvider::connect_with_input(target, input))
    };
    IncusProvider::start(vm, open, start_screen)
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
        let mut provider =
            crate::spice_feed::start_incus(Some(dir.path().to_path_buf()), &incus, 30, None);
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
}
