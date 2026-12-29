//! Compositor shortcut inhibition while KVM forwarding is on.
//!
//! On Windows the same switch installs a keyboard hook (`win_key_hook`).
//!
//! Holds a `zwp_keyboard_shortcuts_inhibitor_v1` on the Pouncelot surface
//! exactly while KVM is Active AND the window is focused, so Meta, Alt+Tab
//! and friends reach only the KVM target. Wayland only: X11 is deliberately
//! not grabbed, because winit reports the `NotifyGrab` focus events that
//! `XGrabKeyboard` generates as focus loss/gain, which would feed back into
//! this state machine.

use std::sync::Arc;

use log::{debug, warn};
use winit::window::Window;

use crate::hook_logic::KeyOrder;

/// The compositor-facing half. Calls are made only on state changes.
pub(crate) trait InhibitBackend {
    /// Start inhibiting compositor shortcuts. On `Err` nothing is held.
    fn acquire(&mut self) -> Result<(), String>;
    /// Stop inhibiting. Nothing is held afterwards, even on `Err`.
    fn release(&mut self) -> Result<(), String>;
    /// Hand over the keys recorded since the last call, in order, into
    /// `order`. Returns true when keys may have been lost or the system
    /// took the keyboard: the caller must then release everything on the
    /// source. The default backend records nothing.
    fn collect(&mut self, _order: &mut KeyOrder) -> bool {
        false
    }
}

/// Edge-triggered owner of the inhibitor.
#[derive(Default)]
pub(crate) struct ShortcutInhibit {
    backend: Option<Box<dyn InhibitBackend>>,
    /// Last desired state acted on. A failed acquire is not retried until the
    /// desired state changes again.
    wanted: bool,
    /// Whether the backend currently holds an inhibitor.
    engaged: bool,
    /// Set by `shutdown`; no backend is accepted or used afterwards.
    shut_down: bool,
}

impl ShortcutInhibit {
    /// Bind the platform backend for `window`. Failures are logged and leave
    /// the struct inert. The caller must `sync` afterwards.
    pub(crate) fn attach(&mut self, window: &Arc<Window>) {
        if self.shut_down || self.backend.is_some() {
            return;
        }
        match platform_backend(window) {
            Ok(backend) => self.attach_backend(backend),
            Err(e) => warn!(
                "Compositor shortcuts will not be inhibited while KVM is active: {}",
                e
            ),
        }
    }

    pub(crate) fn attach_backend(&mut self, backend: Box<dyn InhibitBackend>) {
        if self.shut_down || self.backend.is_some() {
            return;
        }
        self.backend = Some(backend);
    }

    /// Acquire or release so that the inhibitor is held iff `kvm_active`
    /// and `focused`. Calling it again with the same inputs does nothing.
    pub(crate) fn sync(&mut self, kvm_active: bool, focused: bool) {
        let Some(backend) = self.backend.as_mut() else {
            return;
        };
        let wanted = kvm_active && focused;
        if wanted == self.wanted {
            return;
        }
        self.wanted = wanted;
        if wanted {
            match backend.acquire() {
                Ok(()) => {
                    self.engaged = true;
                    debug!("Compositor shortcuts inhibited");
                }
                Err(e) => warn!("Failed to inhibit compositor shortcuts: {}", e),
            }
        } else if self.engaged {
            self.engaged = false;
            match backend.release() {
                Ok(()) => debug!("Compositor shortcut inhibitor released"),
                Err(e) => warn!("Failed to release compositor shortcut inhibitor: {}", e),
            }
        }
    }

    /// Hand over the keys the hook recorded since the last call. Only
    /// while the inhibitor is engaged — otherwise nothing is recorded
    /// and the answer is false. True means keys may have been lost or
    /// the system took the keyboard: the caller must release everything.
    pub(crate) fn collect(&mut self, order: &mut KeyOrder) -> bool {
        match self.backend.as_mut() {
            Some(backend) if self.engaged => backend.collect(order),
            _ => false,
        }
    }

    /// Release anything held and drop the backend, permanently.
    pub(crate) fn shutdown(&mut self) {
        self.sync(false, false);
        self.backend = None;
        self.shut_down = true;
    }
}

#[cfg(target_os = "linux")]
fn platform_backend(window: &Arc<Window>) -> Result<Box<dyn InhibitBackend>, String> {
    use winit::raw_window_handle::{
        HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle,
    };

    let display = window
        .display_handle()
        .map_err(|e| format!("no display handle: {}", e))?
        .as_raw();
    let surface = window
        .window_handle()
        .map_err(|e| format!("no window handle: {}", e))?
        .as_raw();
    match (display, surface) {
        (RawDisplayHandle::Wayland(display), RawWindowHandle::Wayland(surface)) => {
            // SAFETY: both pointers come from `window`, and the backend keeps
            // a clone of it for as long as it uses them.
            let backend = unsafe {
                wayland::WaylandBackend::bind(display.display, surface.surface, window.clone())
            }?;
            log::info!(
                "Bound zwp_keyboard_shortcuts_inhibit_manager_v1 ({} seat(s))",
                backend.seat_count()
            );
            Ok(Box::new(backend))
        }
        (RawDisplayHandle::Xlib(_) | RawDisplayHandle::Xcb(_), _) => {
            Err("shortcut inhibition is not supported on X11".to_string())
        }
        _ => Err("unsupported windowing system".to_string()),
    }
}

#[cfg(windows)]
fn platform_backend(window: &Arc<Window>) -> Result<Box<dyn InhibitBackend>, String> {
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let handle = window
        .window_handle()
        .map_err(|e| format!("no window handle: {}", e))?
        .as_raw();
    match handle {
        RawWindowHandle::Win32(handle) => Ok(Box::new(crate::win_key_hook::WinKeyHook::new(
            handle.hwnd.get() as usize,
        ))),
        _ => Err("unsupported windowing system".to_string()),
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
fn platform_backend(_window: &Arc<Window>) -> Result<Box<dyn InhibitBackend>, String> {
    Err("shortcut inhibition is only supported on Linux and Windows".to_string())
}

#[cfg(target_os = "linux")]
mod wayland {
    use std::ffi::c_void;
    use std::ptr::NonNull;
    use std::sync::Arc;

    use log::debug;
    use wayland_backend::client::{Backend, ObjectId, WaylandError};
    use wayland_client::globals::{registry_queue_init, GlobalListContents};
    use wayland_client::protocol::{wl_registry, wl_seat::WlSeat, wl_surface::WlSurface};
    use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle};
    use wayland_protocols::wp::keyboard_shortcuts_inhibit::zv1::client::{
        zwp_keyboard_shortcuts_inhibit_manager_v1::ZwpKeyboardShortcutsInhibitManagerV1 as Manager,
        zwp_keyboard_shortcuts_inhibitor_v1::{self, ZwpKeyboardShortcutsInhibitorV1 as Inhibitor},
    };
    use winit::window::Window;

    struct State;

    impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
        fn event(
            _: &mut Self,
            _: &wl_registry::WlRegistry,
            _: wl_registry::Event,
            _: &GlobalListContents,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    impl Dispatch<Inhibitor, ()> for State {
        fn event(
            _: &mut Self,
            _: &Inhibitor,
            event: zwp_keyboard_shortcuts_inhibitor_v1::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            debug!("Shortcut inhibitor event: {:?}", event);
        }
    }

    wayland_client::delegate_noop!(State: ignore WlSeat);
    wayland_client::delegate_noop!(State: Manager);

    pub(super) struct WaylandBackend {
        conn: Connection,
        queue: EventQueue<State>,
        manager: Manager,
        surface: WlSurface,
        seats: Vec<WlSeat>,
        /// Live inhibitors, one per seat. Empty when not inhibiting.
        inhibitors: Vec<Inhibitor>,
        /// Keeps the foreign display and surface alive. Must stay the last
        /// field so it is dropped after every proxy above.
        _window: Arc<Window>,
    }

    impl WaylandBackend {
        /// Bind the inhibit manager and every seat on winit's connection.
        /// Blocks for one registry roundtrip.
        ///
        /// # Safety
        /// `display` must be the `wl_display` and `surface` the `wl_surface`
        /// of `window`.
        pub(super) unsafe fn bind(
            display: NonNull<c_void>,
            surface: NonNull<c_void>,
            window: Arc<Window>,
        ) -> Result<Self, String> {
            // SAFETY: valid wl_display per the caller contract; a foreign
            // backend never disconnects it.
            let backend = unsafe { Backend::from_foreign_display(display.as_ptr().cast()) };
            let conn = Connection::from_backend(backend);
            // SAFETY: valid wl_surface proxy per the caller contract.
            let surface_id =
                unsafe { ObjectId::from_ptr(WlSurface::interface(), surface.as_ptr().cast()) }
                    .map_err(|e| format!("invalid wl_surface: {}", e))?;
            let surface = WlSurface::from_id(&conn, surface_id)
                .map_err(|e| format!("invalid wl_surface: {}", e))?;

            let (globals, queue) = registry_queue_init::<State>(&conn)
                .map_err(|e| format!("registry roundtrip failed: {}", e))?;
            let qh = queue.handle();
            let manager: Manager = globals
                .bind(&qh, 1..=1, ())
                .map_err(|e| format!("zwp_keyboard_shortcuts_inhibit_manager_v1: {}", e))?;
            let seats: Vec<WlSeat> = globals.contents().with_list(|list| {
                list.iter()
                    .filter(|g| g.interface == WlSeat::interface().name)
                    .map(|g| globals.registry().bind(g.name, 1, &qh, ()))
                    .collect()
            });
            if seats.is_empty() {
                manager.destroy();
                return Err("compositor advertises no wl_seat".to_string());
            }

            Ok(Self {
                conn,
                queue,
                manager,
                surface,
                seats,
                inhibitors: Vec::new(),
                _window: window,
            })
        }

        pub(super) fn seat_count(&self) -> usize {
            self.seats.len()
        }

        /// Non-blocking: drain events winit already read for our queue, then
        /// push our requests out.
        fn pump(&mut self) -> Result<(), String> {
            self.queue
                .dispatch_pending(&mut State)
                .map_err(|e| format!("dispatch failed: {}", e))?;
            match self.conn.flush() {
                Ok(()) => Ok(()),
                // Socket buffer full: the requests stay queued and winit's
                // event loop flushes the same connection.
                Err(WaylandError::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock => Ok(()),
                Err(e) => Err(format!("flush failed: {}", e)),
            }
        }

        fn destroy_inhibitors(&mut self) {
            for inhibitor in self.inhibitors.drain(..) {
                inhibitor.destroy();
            }
        }
    }

    impl super::InhibitBackend for WaylandBackend {
        fn acquire(&mut self) -> Result<(), String> {
            // A second inhibitor for a live surface+seat is a fatal
            // `already_inhibited` error on the connection shared with winit.
            if !self.inhibitors.is_empty() {
                return Ok(());
            }
            let qh = self.queue.handle();
            for seat in &self.seats {
                let inhibitor = self.manager.inhibit_shortcuts(&self.surface, seat, &qh, ());
                self.inhibitors.push(inhibitor);
            }
            let result = self.pump();
            if result.is_err() {
                self.destroy_inhibitors();
            }
            result
        }

        fn release(&mut self) -> Result<(), String> {
            self.destroy_inhibitors();
            self.pump()
        }
    }

    impl Drop for WaylandBackend {
        fn drop(&mut self) {
            self.destroy_inhibitors();
            self.manager.destroy();
            // Best effort: the connection may already be in an error state.
            let _ = self.conn.flush();
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(crate) enum Call {
        Acquire,
        Release,
        Dropped,
    }

    #[derive(Default)]
    struct Shared {
        calls: Vec<Call>,
        fail_acquire: bool,
        fail_release: bool,
    }

    /// Recording backend; clones of the handle observe what the boxed
    /// backend was asked to do.
    #[derive(Clone, Default)]
    pub(crate) struct FakeBackend(Rc<RefCell<Shared>>);

    struct Boxed(FakeBackend);

    impl FakeBackend {
        pub(crate) fn boxed(&self) -> Box<dyn InhibitBackend> {
            Box::new(Boxed(self.clone()))
        }
        pub(crate) fn take(&self) -> Vec<Call> {
            std::mem::take(&mut self.0.borrow_mut().calls)
        }
    }

    impl InhibitBackend for Boxed {
        fn acquire(&mut self) -> Result<(), String> {
            let mut s = self.0 .0.borrow_mut();
            s.calls.push(Call::Acquire);
            if s.fail_acquire {
                Err("acquire failed".to_string())
            } else {
                Ok(())
            }
        }
        fn release(&mut self) -> Result<(), String> {
            let mut s = self.0 .0.borrow_mut();
            s.calls.push(Call::Release);
            if s.fail_release {
                Err("release failed".to_string())
            } else {
                Ok(())
            }
        }
    }

    impl Drop for Boxed {
        fn drop(&mut self) {
            self.0 .0.borrow_mut().calls.push(Call::Dropped);
        }
    }

    fn attached() -> (ShortcutInhibit, FakeBackend) {
        let fake = FakeBackend::default();
        let mut inhibit = ShortcutInhibit::default();
        inhibit.attach_backend(fake.boxed());
        (inhibit, fake)
    }

    #[test]
    fn kvm_on_and_focused_acquires_once() {
        let (mut inhibit, fake) = attached();
        inhibit.sync(true, true);
        assert_eq!(fake.take(), vec![Call::Acquire]);
    }

    #[test]
    fn kvm_off_releases_once() {
        let (mut inhibit, fake) = attached();
        inhibit.sync(true, true);
        fake.take();
        inhibit.sync(false, true);
        assert_eq!(fake.take(), vec![Call::Release]);
    }

    #[test]
    fn focus_loss_releases_and_regain_reacquires() {
        let (mut inhibit, fake) = attached();
        inhibit.sync(true, true);
        fake.take();
        inhibit.sync(true, false);
        assert_eq!(fake.take(), vec![Call::Release]);
        inhibit.sync(true, true);
        assert_eq!(fake.take(), vec![Call::Acquire]);
    }

    #[test]
    fn kvm_on_unfocused_does_not_acquire() {
        let (mut inhibit, fake) = attached();
        inhibit.sync(true, false);
        inhibit.sync(false, true);
        assert_eq!(fake.take(), vec![]);
    }

    #[test]
    fn repeated_sync_makes_no_extra_calls() {
        let (mut inhibit, fake) = attached();
        inhibit.sync(true, true);
        inhibit.sync(true, true);
        assert_eq!(fake.take(), vec![Call::Acquire]);
        inhibit.sync(false, true);
        inhibit.sync(false, true);
        inhibit.sync(false, false);
        assert_eq!(fake.take(), vec![Call::Release]);
    }

    #[test]
    fn shutdown_while_held_releases_drops_and_stays_inert() {
        let (mut inhibit, fake) = attached();
        inhibit.sync(true, true);
        fake.take();
        inhibit.shutdown();
        assert_eq!(fake.take(), vec![Call::Release, Call::Dropped]);
        inhibit.sync(true, true);
        inhibit.shutdown();
        assert_eq!(fake.take(), vec![]);
        // A backend offered after shutdown is refused.
        let late = FakeBackend::default();
        inhibit.attach_backend(late.boxed());
        inhibit.sync(true, true);
        assert_eq!(late.take(), vec![Call::Dropped]);
    }

    #[test]
    fn absent_backend_is_inert() {
        let mut inhibit = ShortcutInhibit::default();
        inhibit.sync(true, true);
        assert!(!inhibit.engaged);
        inhibit.shutdown();
    }

    #[test]
    fn failed_acquire_is_not_engaged_and_retries_only_on_next_edge() {
        let (mut inhibit, fake) = attached();
        fake.0.borrow_mut().fail_acquire = true;
        inhibit.sync(true, true);
        assert_eq!(fake.take(), vec![Call::Acquire]);
        assert!(!inhibit.engaged);
        inhibit.sync(true, true);
        assert_eq!(fake.take(), vec![]);
        // Nothing is held, so turning off does not release.
        inhibit.sync(false, true);
        assert_eq!(fake.take(), vec![]);
        fake.0.borrow_mut().fail_acquire = false;
        inhibit.sync(true, true);
        assert_eq!(fake.take(), vec![Call::Acquire]);
        assert!(inhibit.engaged);
    }

    #[test]
    fn failed_release_leaves_nothing_engaged() {
        let (mut inhibit, fake) = attached();
        inhibit.sync(true, true);
        fake.0.borrow_mut().fail_release = true;
        inhibit.sync(false, true);
        assert_eq!(fake.take(), vec![Call::Acquire, Call::Release]);
        assert!(!inhibit.engaged);
    }
}
