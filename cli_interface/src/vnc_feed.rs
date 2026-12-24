//! VNC as a [`SourceDriver`].

use std::time::Instant;

use core_pipeline::buffer_pool::{FramePool, DEFAULT_POOL_CAPACITY};
use log::info;
use pouncelot_config::{SourceKind, VncLoginKind};
use vnc_client::{VncErrorHandle, VncProvider, VncTarget};

use crate::driver_feed::{
    after_password_saved, load_password_fallback, load_stored_password, login_outcome,
    missing_password_action, session_end_action, store_failed_action, DriverFeedAction,
    VncLoginOutcome,
};
use crate::source_driver::{cannot_open, News, OpenContext, Session, SessionEnd, SourceDriver};

#[derive(Default)]
pub(crate) struct VncDriver {
    /// Outlives the provider, which belongs to the capture: the only way to
    /// read why a session ended.
    error: Option<VncErrorHandle>,
    password_saved: bool,
}

impl SourceDriver for VncDriver {
    /// Loads the password here, on the capture thread, because the keyring
    /// is an external call. The connection itself is made on the driver's own
    /// thread, so only a credential problem is an error here. The password
    /// never enters a log line or a status (INV-3).
    fn open(&mut self, ctx: &OpenContext<'_>) -> Result<Session, DriverFeedAction> {
        self.password_saved = false;
        let device = ctx.device()?;
        let SourceKind::Vnc(vnc) = device.kind() else {
            return Err(cannot_open(format!("device '{}' has no VNC config", device.name)));
        };
        // A source without an id cannot have a stored password, and a login
        // without a password never touches the store.
        let stored = match device.id.as_deref() {
            Some(id) if vnc.login != VncLoginKind::None => {
                load_password_fallback(ctx.config.secrets.store, id, load_stored_password)
            }
            _ => Ok(None),
        };
        let login = match login_outcome(vnc.login, &vnc.user, stored) {
            VncLoginOutcome::Ready(login) => login,
            VncLoginOutcome::MissingPassword => return Err(missing_password_action()),
            VncLoginOutcome::StoreFailed => return Err(store_failed_action()),
        };
        let provider = VncProvider::connect(VncTarget {
            host: vnc.host.clone(),
            port: vnc.port,
            login,
            // Pace the driver at the rate Pouncelot displays at.
            max_fps: ctx.config.pipeline.fps,
            input: ctx.claim_input(device),
        });
        self.error = Some(provider.error_handle());
        info!("Feed '{}': VNC network feed active — {}:{}", device.name, vnc.host, vnc.port);
        Ok(Session {
            video: Box::new(provider),
            pool: FramePool::new(DEFAULT_POOL_CAPACITY),
            live_on_open: false,
            apps: None,
        })
    }

    /// Every picture proves that the session works.
    fn on_frame(&mut self, _now: Instant) -> News {
        News { settled: true, status: None }
    }

    fn on_idle(&mut self, _now: Instant) -> News {
        News::default()
    }

    fn ended(&mut self, _now: Instant) -> SessionEnd {
        let error = self.error.take().and_then(|handle| handle.last_error());
        let mut action = session_end_action(error.as_ref());
        if std::mem::take(&mut self.password_saved) {
            action = after_password_saved(action);
        }
        SessionEnd::new(action, error.map(|error| error.to_string()))
    }

    fn password_saved(&mut self) {
        self.password_saved = true;
    }
}
