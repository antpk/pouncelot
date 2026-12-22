//! Per-target KVM (CH9329) connection management.
//!
//! Manages independent CH9329 serial workers for each configured target device.
//! When the user switches feeds, the active target's CH9329 sender becomes the
//! one used by WindowManager for input forwarding.
//!
//! Each KVM-enabled target gets its own worker thread and crossbeam channel.
//! Targets without CH9329 configuration are silently skipped — no error,
//! just video display (see-only mode).

use crossbeam::channel::{Receiver, Sender};
use input_forwarder::{CH9329Message, Worker, WorkerError};
use log::{debug, error, info, warn};
use pouncelot_config::{ConfigDevice, SourceKind};
use std::sync::Arc;
use remote_input::InputRegistry;

use crate::gamestream_sink::GameStreamSink;
use crate::input_sink::{Ch9329Sink, InputSink};
use crate::kvm_gesture::KvmState;
use crate::remote_sink::{Protocol, RemoteSink};

/// Creates the command/error channels for one target's CH9329 connection and
/// starts the worker thread. Returns the channels plus whether the worker was
/// started successfully — `false` means the thread spawn failed, and the
/// target is then marked unavailable (see-only) instead of panicking.
/// Production uses [`default_worker_factory`]; tests inject a factory that
/// observes the channels instead of spawning a real worker. The last element
/// is the device-claim stop sender (ticket 10): `Some` when the factory
/// spawned a thread that may still be waiting for its claim, `None` when the
/// worker never started or the factory injected no thread.
type WorkerFactory<'a> = &'a dyn Fn(&str, u32, usize)
    -> (Sender<CH9329Message>, Receiver<WorkerError>, bool, Option<Sender<()>>);

/// Join handles of the worker threads spawned by [`default_worker_factory`],
/// so shutdown can wait (bounded) for them to release their serial ports.
static WORKER_HANDLES: std::sync::Mutex<Vec<std::thread::JoinHandle<()>>> =
    std::sync::Mutex::new(Vec::new());

fn register_worker(handle: std::thread::JoinHandle<()>) {
    // Poison-safe: a panicked holder must not stop shutdown bookkeeping.
    WORKER_HANDLES.lock().unwrap_or_else(|e| e.into_inner()).push(handle);
}

/// Wait up to `timeout` for every registered worker thread to exit, joining
/// the ones that did. Workers exit once their command sender is dropped.
/// Returns `true` if all workers finished in time; stragglers are logged and
/// left running.
pub fn join_workers(timeout: std::time::Duration) -> bool {
    let deadline = std::time::Instant::now() + timeout;
    let mut handles: Vec<_> = std::mem::take(&mut *WORKER_HANDLES.lock().unwrap_or_else(|e| e.into_inner()));
    while !handles.is_empty() {
        let (done, pending): (Vec<_>, Vec<_>) = handles.into_iter().partition(|h| h.is_finished());
        for h in done {
            if h.join().is_err() {
                warn!("KVM worker thread panicked");
            }
        }
        handles = pending;
        if handles.is_empty() {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            warn!("{} KVM worker thread(s) did not exit within {:?}", handles.len(), timeout);
            // Keep them registered so a later call can still observe them.
            WORKER_HANDLES.lock().unwrap_or_else(|e| e.into_inner()).extend(handles);
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    true
}

/// Outcome of waiting for a device claim (ticket 10).
#[derive(Debug)]
enum ClaimWait {
    /// The claim was taken; hold it until the device is released.
    Claimed(device_manager::claims::DeviceClaim),
    /// The claims dir could not be used ([`device_manager::claims::ClaimError::Io`]):
    /// carry on unclaimed rather than losing KVM.
    Unclaimed,
    /// The stop sender was dropped (target removed, app shutting down): exit.
    Stopped,
}

/// Wait until `device_path` is claimed, or until `stop` fires (ticket 10).
/// `Busy` is logged once and retried every 5 s; an `Io` error never blocks
/// the worker — it logs and returns [`ClaimWait::Unclaimed`]. The wait checks
/// `stop` at least every 100 ms, so the thread exits promptly when the target
/// is removed or the app shuts down: `join_workers` must never hang on a
/// waiting worker.
fn wait_for_claim(device_path: &str, stop: &Receiver<()>) -> ClaimWait {
    use device_manager::claims::{try_claim, ClaimError};
    let mut logged_busy = false;
    loop {
        match try_claim(device_path) {
            Ok(claim) => return ClaimWait::Claimed(claim),
            Err(ClaimError::Busy { pid }) => {
                if !logged_busy {
                    info!(
                        "KVM serial {} is in use in another Pouncelot window{} — waiting for it to be released",
                        device_path,
                        pid.map(|p| format!(" (pid {})", p)).unwrap_or_default()
                    );
                    logged_busy = true;
                }
            }
            Err(ClaimError::Io(e)) => {
                warn!("KVM claim for {} failed ({}); carrying on unclaimed", device_path, e);
                return ClaimWait::Unclaimed;
            }
        }
        // Retry every 5 s, but wake as soon as the stop sender drops.
        let start = std::time::Instant::now();
        let retry_every = std::time::Duration::from_secs(5);
        while start.elapsed() < retry_every {
            match stop.recv_timeout(std::time::Duration::from_millis(100)) {
                Ok(()) | Err(crossbeam::channel::RecvTimeoutError::Disconnected) => {
                    return ClaimWait::Stopped;
                }
                Err(crossbeam::channel::RecvTimeoutError::Timeout) => {}
            }
        }
    }
}

/// Default factory: build a [`Worker`] that opens the serial port at
/// `baud_rate`, spawn it on a dedicated thread, and return its channels plus
/// the claim stop sender (ticket 10).
///
/// The worker thread takes the exclusive device claim on `serial_path`
/// before it opens the port (inside `run`) and holds it for the thread's
/// life; while another Pouncelot copy holds the claim it waits (5 s between
/// attempts). The stop sender is held by the target and dropped when the
/// target is removed or the app shuts down, ending the wait at once.
///
/// A failed thread spawn is logged and reported as `false` — never a panic:
/// release builds use `panic = "abort"`, so a panic would kill the whole app.
/// On failure the worker is dropped with the failed spawn closure, which also
/// drops its channel receivers, so the returned sender is already disconnected.
fn default_worker_factory(
    serial_path: &str,
    baud_rate: u32,
    idx: usize,
) -> (Sender<CH9329Message>, Receiver<WorkerError>, bool, Option<Sender<()>>) {
    let (worker, sender, error_rx) = Worker::new_with_baud(serial_path, baud_rate);
    let (stop_tx, stop_rx) = crossbeam::channel::bounded::<()>(1);
    let claim_path = serial_path.to_string();
    match std::thread::Builder::new()
        .name(format!("kvm-worker-{}", idx))
        .spawn(move || {
            match wait_for_claim(&claim_path, &stop_rx) {
                ClaimWait::Claimed(claim) => {
                    let _ = worker.run();
                    drop(claim);
                }
                ClaimWait::Unclaimed => {
                    // The claims dir is unusable: carry on unclaimed.
                    let _ = worker.run();
                }
                ClaimWait::Stopped => {
                    debug!("KVM worker for {} stopped while waiting for its claim", claim_path);
                }
            }
        })
    {
        Ok(handle) => {
            register_worker(handle);
            (sender, error_rx, true, Some(stop_tx))
        }
        Err(e) => {
            error!(
                "Failed to spawn KVM worker thread for {} (idx {}): {} — target marked unavailable",
                serial_path, idx, e
            );
            (sender, error_rx, false, None)
        }
    }
}

/// Per-target KVM state and connection handle.
pub struct TargetKvmState {
    /// Serial port path for this target's CH9329 device.
    pub serial_path: String,
    /// Baud rate (default: 115200).
    pub baud_rate: u32,
    /// Input sink for this target (a [`Ch9329Sink`] over its worker's channel).
    pub sender: Box<dyn InputSink>,
    /// Error receiver from this target's worker (crossbeam for async drain).
    pub error_rx: Receiver<WorkerError>,
    /// Whether KVM input forwarding is enabled for this target.
    pub enabled: bool,
    /// Current tracked mouse button state bitmask (bit 0=left, bit 1=right, bit 2=middle).
    pub mouse_buttons: u8,
    /// Last known mouse position in pixels (for delta calculation).
    pub last_mouse_pos: Option<(i32, i32)>,
    /// KVM toggle state (passive ↔ active).
    pub kvm_state: KvmState,
    /// What this target connects to, decided when the target is built by
    /// [`KvmManager::build_target`] and returned by [`TargetKind::of_state`].
    /// Stored, not inferred from the serial path: a GameStream target keeps
    /// its kind even though its serial path is empty.
    kind: TargetKind,
    /// Stop sender for the worker thread's device-claim wait (ticket 10).
    /// Dropped with this state — when the target is removed or the manager
    /// shuts down — so a worker waiting for its claim exits at once instead
    /// of hanging `join_workers`. `None` when the worker never started or
    /// the factory injected no thread. Never read: the field exists purely
    /// for its Drop side effect.
    #[allow(dead_code)]
    claim_stop_tx: Option<Sender<()>>,
}

impl TargetKvmState {
    /// Create a new target state for a KVM-enabled device, using `factory`
    /// to create the worker channels (production passes
    /// [`default_worker_factory`], which spawns the worker thread).
    fn new_from_config_with(
        device: &ConfigDevice,
        idx: usize,
        factory: WorkerFactory,
    ) -> Self {
        let kvm = device.kvm.as_ref().expect("device should have kvm config");
        let serial_path = kvm
            .serial_port
            .clone()
            .unwrap_or_else(|| format!("/dev/ttyUSB{}", idx));

        info!(
            "TargetKvmState: {} — KVM enabled, serial={}, baud={}",
            device.name, serial_path, kvm.baud_rate
        );

        // Create the CH9329 worker at the configured baud rate. The chip is
        // NOT reconfigured here — its baud rate must already match `kvm.baud_rate`.
        //
        // NOTE: `kvm.keyboard_release_delay_ms` is deliberately NOT consumed
        // here. Its only consumer was the startup config sync (GetConfig /
        // SetConfig), which was removed — the app must never write CH9329
        // configuration automatically (config writes have bricked devices).
        // The field remains in the YAML schema for compatibility only; do not
        // reintroduce a config write to use it.
        let (sender, error_rx, available, claim_stop_tx) = factory(&serial_path, kvm.baud_rate, idx);
        if !available {
            error!(
                "TargetKvmState: {} — worker unavailable; target degraded to see-only",
                serial_path
            );
        }

        // The stored kind is the configured connection; when the worker
        // failed (`available == false`) `of_state` still reads see-only so a
        // reconcile retries it.
        let kind = TargetKind::Serial {
            port: serial_path.clone(),
            baud: kvm.baud_rate,
        };
        Self::new(
            serial_path,
            kvm.baud_rate,
            Box::new(Ch9329Sink::new(sender)),
            error_rx,
            available,
            claim_stop_tx,
            kind,
        )
    }

    /// Create a target state that forwards input to `sender`.
    ///
    /// `kind` is what the target connects to, decided by the caller: a
    /// serial target is [`TargetKind::Serial`], a GameStream feed is
    /// [`TargetKind::GameStream`], and a disabled target is
    /// [`TargetKind::SeeOnly`].
    fn new(
        serial_path: String,
        baud_rate: u32,
        sender: Box<dyn InputSink>,
        error_rx: Receiver<WorkerError>,
        enabled: bool,
        claim_stop_tx: Option<Sender<()>>,
        kind: TargetKind,
    ) -> Self {
        Self {
            serial_path,
            baud_rate,
            sender,
            error_rx,
            enabled,
            mouse_buttons: 0,
            last_mouse_pos: None,
            kvm_state: KvmState::Passive,
            claim_stop_tx,
            kind,
        }
    }

    /// Create a new target state for a non-KVM (see-only) device.
    fn disabled(name: &str) -> Self {
        // Create a no-op sender/receiver pair using a bounded channel.
        // The no-op sender is never used — this just satisfies the type system.
        let (sender, _rx) = crossbeam::channel::bounded::<CH9329Message>(1);
        let (_error_tx, error_rx) = crossbeam::channel::unbounded::<WorkerError>();
        info!(
            "TargetKvmState: {} — KVM disabled (see-only mode)",
            name
        );
        Self::new(
            String::new(),
            9_600,
            Box::new(Ch9329Sink::new(sender)),
            error_rx,
            false,
            None,
            TargetKind::SeeOnly,
        )
    }

    /// Try to get the input sink for this target.
    /// Returns None if KVM is disabled for this target.
    pub fn active_sender(&self) -> Option<&dyn InputSink> {
        if self.enabled {
            Some(self.sender.as_ref())
        } else {
            None
        }
    }

    /// Check if this target has any pending worker errors.
    pub fn drain_errors(&mut self) -> Vec<WorkerError> {
        let mut errors = Vec::new();
        while let Ok(err) = self.error_rx.try_recv() {
            warn!("KVM worker error for serial {}: {}", self.serial_path, err);
            errors.push(err);
        }
        errors
    }

    /// Update the KVM toggle state and perform transition actions.
    pub fn set_kvm_state(&mut self, new_state: KvmState) {
        if self.kvm_state == new_state {
            return;
        }
        debug!(
            "KVM toggle target {}: {:?} → {:?}",
            self.serial_path, self.kvm_state, new_state
        );
        self.kvm_state = new_state;
    }



    /// Handle mouse cursor movement: calculate delta and send to CH9329.
    pub fn handle_mouse_move(&mut self, px: i32, py: i32) {
        if !self.enabled {
            return;
        }
        if let Some((old_x, old_y)) = self.last_mouse_pos {
            let dx = (px - old_x).max(-127_i32).min(127) as i8;
            let dy = (py - old_y).max(-127_i32).min(127) as i8;
            if dx != 0 || dy != 0 {
                let _ = self.sender.send_mouse_report(self.mouse_buttons, dx, dy, 0);
            }
        }
        self.last_mouse_pos = Some((px, py));
    }

    /// Handle mouse button press/release.
    pub fn handle_mouse_button(&mut self, pressed: bool, button: &winit::event::MouseButton) {
        if !self.enabled {
            return;
        }
        match (button, pressed) {
            (winit::event::MouseButton::Left, true) => self.mouse_buttons |= 0x01,
            (winit::event::MouseButton::Left, false) => self.mouse_buttons &= !0x01,
            (winit::event::MouseButton::Right, true) => self.mouse_buttons |= 0x02,
            (winit::event::MouseButton::Right, false) => self.mouse_buttons &= !0x02,
            (winit::event::MouseButton::Middle, true) => self.mouse_buttons |= 0x04,
            (winit::event::MouseButton::Middle, false) => self.mouse_buttons &= !0x04,
            _ => {}
        }
        let _ = self.sender.send_mouse_report(self.mouse_buttons, 0, 0, 0);
    }

    /// Handle mouse scroll wheel.
    pub fn handle_mouse_wheel(&mut self, delta: &winit::event::MouseScrollDelta) -> Option<i8> {
        if !self.enabled {
            return None;
        }
        let wheel_val = match delta {
            winit::event::MouseScrollDelta::LineDelta(_, dy) => {
                (*dy as i32 * 4).max(-127_i32).min(127) as i8
            }
            winit::event::MouseScrollDelta::PixelDelta(pos) => {
                (pos.y as i32 * 4).max(-127_i32).min(127) as i8
            }
        };
        if wheel_val != 0 {
            let _ = self.sender.send_mouse_report(self.mouse_buttons, 0, 0, wheel_val);
        }
        Some(wheel_val)
    }

    /// Set the active feed index (used to track which target is currently shown).
    pub fn set_active_feed(&mut self, idx: usize) {
        // Update tracking state — nothing more needed since we maintain
        // all connections open and only toggle forwarding per target.
        debug!("Target {}: now tracking feed {}", self.serial_path, idx);
    }
}

/// A target [`KvmManager::reconcile`] dropped from the list that could send
/// input. The caller should deliver `release_all` to `sink` (keeping a
/// `clone_sink` pending if the channel is full) before letting it go.
pub struct RemovedTarget {
    /// The name the target was configured under.
    pub name: String,
    /// The target's input sink; its worker exits once every handle is dropped.
    pub sink: Box<dyn InputSink>,
    /// The toggle state the target was in when it was removed.
    pub kvm_state: KvmState,
}

/// What a target connects to; two targets of the same kind can share one
/// worker.
#[derive(Debug, Clone, PartialEq, Eq)]
enum TargetKind {
    /// No input path (KVM off, no serial port, or the worker failed to start).
    SeeOnly,
    /// GameStream network input.
    GameStream,
    /// VNC network input (story 9.3): the sink queues into the registry
    /// slot keyed by `key` (the source's stable id, else `host:port`).
    /// Two targets with the same key share one slot.
    Vnc { key: String },
    /// SPICE network input (story 10.5 task 5a): the sink queues into the
    /// registry slot keyed by `key` (the source's `spice:`-prefixed key).
    /// Same sharing rule as [`TargetKind::Vnc`].
    Spice { key: String },
    /// CH9329 over this serial port at this baud rate.
    Serial { port: String, baud: u32 },
}

impl TargetKind {
    /// The kind [`KvmManager::build_target`] produces for `device`.
    fn of_device(device: &ConfigDevice) -> Self {
        let kvm = device.kvm.as_ref();
        match device.kind() {
            SourceKind::Capture => match kvm {
                Some(k) if k.enabled => match k.serial_port.as_deref() {
                    Some(port) if !port.is_empty() => Self::Serial { port: port.to_string(), baud: k.baud_rate },
                    _ => Self::SeeOnly,
                },
                Some(_) | None => Self::SeeOnly,
            },
            SourceKind::GameStream(_) => {
                if kvm.is_some_and(|k| k.enabled) { Self::GameStream } else { Self::SeeOnly }
            }
            // VNC targets forward input over the VNC input slot (story
            // 9.3) when KVM is enabled; see-only otherwise. The key is
            // total for VNC devices — the `vnc` block is what makes the
            // kind Vnc, so `host:port` is the fallback.
            SourceKind::Vnc(_) => {
                if kvm.is_some_and(|k| k.enabled) {
                    Self::Vnc { key: device.input_slot_key().unwrap_or_default() }
                } else {
                    Self::SeeOnly
                }
            }
            // SPICE targets forward input over the SPICE input slot
            // (story 10.5) when KVM is enabled; see-only otherwise. The
            // key is total for SPICE devices — the `spice` block is what
            // makes the kind Spice, so the host:port fallback exists.
            SourceKind::Spice(_) => {
                if kvm.is_some_and(|k| k.enabled) {
                    Self::Spice { key: device.input_slot_key().unwrap_or_default() }
                } else {
                    Self::SeeOnly
                }
            }
        }
    }

    /// The kind an existing target actually is. A serial device whose worker
    /// failed to start reads as see-only, so a reconcile retries it.
    fn of_state(target: &TargetKvmState) -> Self {
        if !target.enabled {
            Self::SeeOnly
        } else {
            target.kind.clone()
        }
    }

    /// The registry slot key when this kind owns one (VNC or SPICE);
    /// `None` for see-only, GameStream and serial targets.
    fn slot_key(&self) -> Option<&str> {
        match self {
            Self::Vnc { key } | Self::Spice { key } => Some(key),
            Self::SeeOnly | Self::GameStream | Self::Serial { .. } => None,
        }
    }
}

/// Manages CH9329 connections for all configured targets.
///
/// On startup, creates a worker thread for each KVM-enabled target.
/// All connections remain open; input forwarding toggles per target via the
/// triple-Ctrl gesture detection on whichever target is currently active.
pub struct KvmManager {
    /// Per-target state keyed by feed index (0-based).
    targets: Vec<TargetKvmState>,
    /// Currently active target feed index.
    active_feed: Option<usize>,
    /// The source-key → slot map shared with the capture thread (story
    /// 9.3 task 6): VNC and SPICE sinks are built on registry slots, and
    /// reconcile drops the entries of removed network targets so a removed
    /// slot is never handed to a new target.
    registry: Arc<InputRegistry>,
}

impl KvmManager {
    /// Create a new KVM manager from per-device configuration.
    ///
    /// Spawns one worker thread per KVM-enabled device. Devices without KVM
    /// config or with KVM disabled are created in "see-only" mode (no connection).
    ///
    /// The app NEVER writes CH9329 device configuration automatically — no
    /// GetConfig/SetConfig/Reset or any other config command is sent at
    /// startup or any other time (config writes have bricked devices). The
    /// dongle must already be configured out-of-band; `kvm.baud_rate` in the
    /// YAML must match the baud rate the chip is already set to and is only
    /// used to open the serial port.
    pub fn new(devices: &[ConfigDevice], registry: Arc<InputRegistry>) -> Self {
        Self::new_with_factory(devices, registry, &default_worker_factory)
    }

    /// Internal constructor allowing tests to inject a worker factory.
    fn new_with_factory(
        devices: &[ConfigDevice],
        registry: Arc<InputRegistry>,
        factory: WorkerFactory,
    ) -> Self {
        let mut targets = Vec::with_capacity(devices.len());

        for (idx, device) in devices.iter().enumerate() {
            targets.push(Self::build_target(device, idx, factory, &registry));
        }

        info!(
            "KvmManager created: {} targets, {} with active connections",
            targets.len(),
            targets.iter().filter(|t| t.enabled).count()
        );

        Self {
            targets,
            active_feed: None,
            registry,
        }
    }

    /// Build the target for one device: a serial worker for a KVM-enabled
    /// capture card, a GameStream sink for a KVM-enabled GameStream feed, a
    /// VNC or SPICE sink on the registry's slot for a KVM-enabled network
    /// feed, a see-only placeholder otherwise. Sends nothing to any device.
    fn build_target(
        device: &ConfigDevice,
        idx: usize,
        factory: WorkerFactory,
        registry: &InputRegistry,
    ) -> TargetKvmState {
        match device.kind() {
            // VNC and SPICE targets forward input over their network input
            // slot (stories 9.3 and 10.5): the sink queues into the slot's
            // current connection, which the capture thread replaces on every
            // reconnect. No serial worker is opened and `kvm.serial_port` is
            // ignored.
            SourceKind::Vnc(_) => {
                if device.kvm.as_ref().is_some_and(|k| k.enabled) {
                    let key = device.input_slot_key().unwrap_or_default();
                    Self::build_network_target(device, Protocol::Vnc, "VNC", key, registry)
                } else {
                    TargetKvmState::disabled(&device.name)
                }
            }
            SourceKind::GameStream(_) => {
                // Network feeds forward input over GameStream, never CH9329:
                // `kvm.serial_port` is ignored for them (see sample_config.yaml).
                if device.kvm.as_ref().is_some_and(|k| k.serial_port.is_some()) {
                    warn!(
                        "Target '{}' is a gamestream feed — ignoring kvm.serial_port",
                        device.name
                    );
                }
                if device.kvm.as_ref().is_some_and(|k| k.enabled) {
                    // GameStream input needs no serial worker: the moonlight
                    // library owns its own network queue, so LiSend* calls are
                    // process-global and safe from the event-loop thread.
                    // Until a live session exists every LiSend* returns -2;
                    // the sink logs at debug level and never panics.
                    // Resolved (story 3): the session needs no error channel
                    // here — session lifecycle events flow through the
                    // capture thread's SessionEvent status channel instead,
                    // and input is fire-and-forget on a best-effort basis.
                    let (_error_tx, error_rx) = crossbeam::channel::unbounded::<WorkerError>();
                    info!(
                        "Target '{}' KVM: GameStream network input (no serial worker)",
                        device.name
                    );
                    TargetKvmState::new(
                        String::new(),
                        0,
                        Box::new(GameStreamSink::new()),
                        error_rx,
                        true,
                        // GameStream input has no serial port to claim.
                        None,
                        TargetKind::GameStream,
                    )
                } else {
                    TargetKvmState::disabled(&device.name)
                }
            }
            SourceKind::Spice(_) => {
                if device.kvm.as_ref().is_some_and(|k| k.enabled) {
                    let key = device.input_slot_key().unwrap_or_default();
                    Self::build_network_target(device, Protocol::Spice, "SPICE", key, registry)
                } else {
                    TargetKvmState::disabled(&device.name)
                }
            }
            SourceKind::Capture => match device.kvm.as_ref() {
                Some(kvm) if kvm.enabled && !kvm.serial_port.as_ref().map_or(true, |p| p.is_empty()) => {
                    let target = TargetKvmState::new_from_config_with(device, idx, factory);
                    info!(
                        "Target '{}' KVM: {} — baud={}",
                        device.name,
                        target.serial_path,
                        kvm.baud_rate
                    );
                    target
                }
                Some(kvm) => {
                    info!(
                        "Target '{}' KVM: enabled={}, serial_port={:?} — see-only mode",
                        device.name, kvm.enabled, kvm.serial_port
                    );
                    TargetKvmState::disabled(&device.name)
                }
                None => {
                    // No KVM config at all — treat as see-only
                    TargetKvmState::disabled(&device.name)
                }
            },
        }
    }

    /// Build one network input target (VNC or SPICE): a [`RemoteSink`] on
    /// the registry slot for `key`. No serial worker is opened, and a
    /// `serial_port` in the kvm block is warned about and ignored. `label`
    /// names the feed in the log lines. Only call this when KVM is enabled.
    fn build_network_target(
        device: &ConfigDevice,
        protocol: Protocol,
        label: &str,
        key: String,
        registry: &InputRegistry,
    ) -> TargetKvmState {
        if device.kvm.as_ref().is_some_and(|k| k.serial_port.is_some()) {
            warn!(
                "Target '{}' is a {} feed — ignoring kvm.serial_port",
                device.name, label
            );
        }
        let slot = registry.slot_for(&key);
        info!(
            "Target '{}' KVM: {} network input (source key '{}')",
            device.name, label, key
        );
        let (_error_tx, error_rx) = crossbeam::channel::unbounded::<WorkerError>();
        let kind = match protocol {
            Protocol::Vnc => TargetKind::Vnc { key },
            Protocol::Spice => TargetKind::Spice { key },
        };
        TargetKvmState::new(
            String::new(),
            0,
            Box::new(RemoteSink::new(slot, protocol)),
            error_rx,
            true,
            // Network input has no serial port to claim.
            None,
            kind,
        )
    }

    /// Rebuild the target list for a new device list without touching
    /// targets that carry over (stage B1 of live apply; nothing calls this
    /// outside tests yet).
    ///
    /// `old` is the device list this manager was built (or last reconciled)
    /// with, `new` the list to move to; both are runtime (enabled) lists.
    /// `active` becomes the active feed index (ignored when out of range).
    ///
    /// A target is **reused as is** (its worker, channel and serial port are
    /// moved, never reopened; mouse tracking is reset) when a new device has
    /// the same name and the same connection (see-only, GameStream, or the
    /// same serial port and baud), or, for serial targets, when an unmatched
    /// new device uses the same `(serial_port, baud_rate)` as a target whose
    /// old name is gone (a rename). Everything else is built through
    /// `factory`. Targets nobody claimed are returned so the caller can
    /// deliver a `release_all` before dropping them; see-only targets never
    /// sent input and are dropped silently.
    ///
    /// This never sends a command of any kind, and in particular never a
    /// CH9329 configuration command: workers only open their serial port.
    /// A removed target's worker keeps the port until its sink is dropped, so
    /// a new target on the same port may need one reconnect interval to open
    /// it (same-port changes are reused instead, to avoid exactly that).
    pub fn reconcile(&mut self, old: &[ConfigDevice], new: &[ConfigDevice], active: Option<usize>) -> Vec<RemovedTarget> {
        self.reconcile_with_factory(old, new, active, &default_worker_factory)
    }

    /// [`KvmManager::reconcile`] with an injectable worker factory.
    fn reconcile_with_factory(
        &mut self,
        old: &[ConfigDevice],
        new: &[ConfigDevice],
        active: Option<usize>,
        factory: WorkerFactory,
    ) -> Vec<RemovedTarget> {
        let targets = std::mem::take(&mut self.targets);
        if old.len() != targets.len() {
            warn!(
                "KVM reconcile: old device list has {} entries but {} targets exist",
                old.len(),
                targets.len()
            );
        }
        // Old targets with the name they were built for and what they connect to.
        let mut pool: Vec<Option<(String, TargetKind, TargetKvmState)>> = targets
            .into_iter()
            .enumerate()
            .map(|(i, t)| {
                let name = old.get(i).map(|d| d.name.clone()).unwrap_or_default();
                Some((name, TargetKind::of_state(&t), t))
            })
            .collect();
        let mut chosen: Vec<Option<TargetKvmState>> = new.iter().map(|_| None).collect();

        // Same name, same connection: carry over unchanged.
        for (slot, device) in chosen.iter_mut().zip(new) {
            let kind = TargetKind::of_device(device);
            let found = pool
                .iter_mut()
                .find(|e| e.as_ref().is_some_and(|(n, k, _)| *n == device.name && *k == kind));
            if let Some(entry) = found {
                *slot = entry.take().map(|(_, _, t)| t);
            }
        }
        // Renamed serial target: same port and baud, old name no longer in the list.
        for (slot, device) in chosen.iter_mut().zip(new) {
            if slot.is_some() {
                continue;
            }
            let kind = TargetKind::of_device(device);
            if !matches!(kind, TargetKind::Serial { .. }) {
                continue;
            }
            let found = pool.iter_mut().find(|e| {
                e.as_ref()
                    .is_some_and(|(n, k, _)| *k == kind && !new.iter().any(|d| d.name == *n))
            });
            if let Some(entry) = found {
                *slot = entry.take().map(|(_, _, t)| t);
            }
        }
        // Everything else is new.
        let mut targets = Vec::with_capacity(new.len());
        for (idx, (slot, device)) in chosen.into_iter().zip(new).enumerate() {
            match slot {
                Some(mut kept) => {
                    kept.last_mouse_pos = None;
                    kept.mouse_buttons = 0;
                    targets.push(kept);
                }
                None => targets.push(Self::build_target(device, idx, factory, &self.registry)),
            }
        }
        // Story 9.3 review C3 (extended to SPICE in story 10.5): the keys a
        // NEW network input target will claim. A removed target's registry
        // entry is only dropped when no target in the new list reuses the
        // key — a renamed source, or a second feed to the same address, must
        // keep the live slot instead of orphaning it until restart.
        let new_slot_keys: Vec<String> = new
            .iter()
            .filter_map(|d| TargetKind::of_device(d).slot_key().map(str::to_string))
            .collect();
        let removed: Vec<RemovedTarget> = pool
            .into_iter()
            .flatten()
            .filter(|(_, _, t)| t.enabled)
            .map(|(name, kind, t)| {
                // A removed VNC or SPICE target's registry entry goes with
                // it: the slot is never handed to a new target. The old sink
                // keeps its Arc, so the window's pending release-all still
                // reaches the old connection (plan P1). Unless a new target
                // reuses the key (story 9.3 review C3), in which case the
                // entry must survive for the renamed / shared target.
                if let Some(key) = kind.slot_key() {
                    if !new_slot_keys.iter().any(|k| k == key) {
                        self.registry.remove(key);
                    }
                }
                RemovedTarget { name, sink: t.sender, kvm_state: t.kvm_state }
            })
            .collect();

        info!(
            "KvmManager reconciled: {} targets ({} with active connections), {} removed with input access",
            targets.len(),
            targets.iter().filter(|t| t.enabled).count(),
            removed.len()
        );
        self.active_feed = active.filter(|i| *i < targets.len());
        self.targets = targets;
        removed
    }

    /// Get the number of configured targets.
    pub fn target_count(&self) -> usize {
        self.targets.len()
    }

    /// Switch to a new active feed index.
    ///
    /// - If KVM is disabled for this target: no-op (just video display).
    /// - If KVM is enabled: the target's connection is already open from startup.
    ///   Any previous target's forwarding state is preserved (won't interfere).
    pub fn switch_target(&mut self, feed_index: usize) -> Result<(), String> {
        if feed_index >= self.targets.len() {
            return Err(format!(
                "Feed index {} out of range ({} targets)",
                feed_index,
                self.targets.len()
            ));
        }

        let old_feed = self.active_feed;
        if old_feed == Some(feed_index) {
            // Already on this target — no-op
            return Ok(());
        }

        info!("KVM switch: feed {:?} → {}", old_feed, feed_index);

        // If we had a previous active target and it's now becoming passive,
        // send ReleaseAll to clear any stuck keys.
        if let Some(prev) = old_feed {
            if self.targets[prev].enabled {
                // The target was already in passive mode (default on switch),
                // so no additional teardown needed. Forwarding only toggles
                // via the gesture detector in WindowManager.
            }
        }

        self.active_feed = Some(feed_index);
        self.targets[feed_index].set_active_feed(feed_index);

        info!(
            "Active KVM target now: feed {} ({})",
            feed_index,
            if self.targets[feed_index].enabled {
                &self.targets[feed_index].serial_path
            } else {
                "(see-only)"
            }
        );

        Ok(())
    }

    /// Get the input sink for the currently active target.
    /// Returns None if no target is active or if the active target is see-only.
    pub fn active_sender(&self) -> Option<&dyn InputSink> {
        match (self.active_feed, self.active_feed.and_then(|idx| self.targets.get(idx))) {
            (Some(feed), Some(target)) => {
                if target.enabled {
                    debug!("KvmManager::active_sender: feed {} → {:?} (enabled)", feed, target.serial_path);
                    Some(target.sender.as_ref())
                } else {
                    debug!("KvmManager::active_sender: feed {} → see-only (disabled)", feed);
                    None
                }
            }
            (Some(feed), None) => {
                warn!("KvmManager::active_sender: feed {} out of range ({} targets)", feed, self.targets.len());
                None
            }
            (None, _) => {
                debug!("KvmManager::active_sender: no active_feed set");
                None
            }
        }
    }

    /// Mutable variant of [`KvmManager::active_sender`], for sending input.
    pub fn active_sender_mut(&mut self) -> Option<&mut (dyn InputSink + 'static)> {
        let Some(feed) = self.active_feed else {
            debug!("KvmManager::active_sender: no active_feed set");
            return None;
        };
        let target_count = self.targets.len();
        let Some(target) = self.targets.get_mut(feed) else {
            warn!("KvmManager::active_sender: feed {} out of range ({} targets)", feed, target_count);
            return None;
        };
        if target.enabled {
            debug!("KvmManager::active_sender: feed {} → {:?} (enabled)", feed, target.serial_path);
            Some(target.sender.as_mut())
        } else {
            debug!("KvmManager::active_sender: feed {} → see-only (disabled)", feed);
            None
        }
    }

    /// Build a manager with one enabled target per sink, feed 0 active.
    #[cfg(test)]
    pub(crate) fn with_sinks(sinks: Vec<Box<dyn InputSink>>) -> Self {
        let targets = sinks
            .into_iter()
            .enumerate()
            .map(|(idx, sink)| {
                let (_error_tx, error_rx) = crossbeam::channel::unbounded();
                let path = format!("test-sink-{}", idx);
                TargetKvmState::new(
                    path.clone(),
                    9_600,
                    sink,
                    error_rx,
                    true,
                    None,
                    TargetKind::Serial { port: path, baud: 9_600 },
                )
            })
            .collect();
        Self {
            targets,
            active_feed: Some(0),
            registry: Arc::new(InputRegistry::new()),
        }
    }

    /// Whether the currently active target is a network input feed (VNC or
    /// SPICE, stories 9.3 and 10.5): the window clears its input latch when
    /// such a feed reports Streaming (E09-REQ-13); GameStream is unaffected
    /// (plan P7).
    pub fn active_target_is_driver(&self) -> bool {
        self.active_feed
            .and_then(|idx| self.targets.get(idx))
            .is_some_and(|t| matches!(t.kind, TargetKind::Vnc { .. } | TargetKind::Spice { .. }))
    }

    /// Drop every target (and with it each worker's command sender), then wait
    /// up to `timeout` for the worker threads to exit and close their ports.
    /// The worker protocol is unchanged: workers already stop when their
    /// channel disconnects. Returns `true` if all workers finished in time.
    pub fn shutdown(&mut self, timeout: std::time::Duration) -> bool {
        self.targets.clear();
        self.active_feed = None;
        join_workers(timeout)
    }

    /// Get the KVM state of the currently active target.
    pub fn active_kvm_state(&self) -> KvmState {
        let state = self.active_feed
            .and_then(|idx| self.targets.get(idx).map(|t| t.kvm_state))
            .unwrap_or(KvmState::Passive);
        debug!("KvmManager::active_kvm_state: feed={:?} → {:?}", self.active_feed, state);
        state
    }

    /// Set the KVM state for the currently active target.
    pub fn set_active_kvm_state(&mut self, state: KvmState) {
        if let Some(idx) = self.active_feed {
            if idx < self.targets.len() {
                self.targets[idx].set_kvm_state(state);
            }
        }
    }

    /// Get the currently active feed index.
    pub fn active_feed(&self) -> Option<usize> {
        self.active_feed
    }

    /// Check whether the active target's KVM connection is enabled.
    /// Returns `false` if no target is active or the active target is see-only.
    pub fn active_target_enabled(&self) -> bool {
        self.active_feed().is_some_and(|idx| self.targets.get(idx).map_or(false, |t| t.enabled))
    }

    /// Check for errors from any worker thread.
    /// Returns a list of all accumulated errors (draining each receiver).
    pub fn check_errors(&mut self) -> Vec<WorkerError> {
        let mut all_errors = Vec::new();
        for target in &mut self.targets {
            let errs = target.drain_errors();
            if !errs.is_empty() {
                all_errors.extend(errs);
            }
        }
        all_errors
    }

    /// Set mouse buttons for the active target (from WindowManager event handling).
    pub fn set_mouse_buttons(&mut self, idx: usize, buttons: u8) {
        if let Some(ref mut target) = self.targets.get_mut(idx) {
            target.mouse_buttons = buttons;
        }
    }

    /// Handle mouse movement for the active target.
    pub fn handle_active_mouse_move(&mut self, px: i32, py: i32) {
        if let Some(idx) = self.active_feed {
            if idx < self.targets.len() {
                self.targets[idx].handle_mouse_move(px, py);
            }
        }
    }

    /// Handle mouse button for the active target.
    pub fn handle_active_mouse_button(&mut self, pressed: bool, button: &winit::event::MouseButton) {
        if let Some(idx) = self.active_feed {
            if idx < self.targets.len() {
                self.targets[idx].handle_mouse_button(pressed, button);
            }
        }
    }

    /// Handle scroll wheel for the active target.
    pub fn handle_active_mouse_wheel(&mut self, delta: &winit::event::MouseScrollDelta) -> Option<i8> {
        if let Some(idx) = self.active_feed {
            if idx < self.targets.len() {
                return self.targets[idx].handle_mouse_wheel(delta);
            }
        }
        None
    }

    /// Set the current KVM state for the active target, triggering transition actions.
    pub fn set_kvm_state_for_active(&mut self, new_state: KvmState) {
        if let Some(idx) = self.active_feed {
            if idx < self.targets.len() {
                let state_changed = self.targets[idx].kvm_state != new_state;
                if state_changed {
                    debug!(
                        "KVM toggle target {}: {:?} → {:?}",
                        self.targets[idx].serial_path,
                        self.targets[idx].kvm_state,
                        new_state
                    );
                    self.targets[idx].set_kvm_state(new_state);

                    // NOTE: ReleaseAll on the Passive transition is owned by
                    // window.rs — WindowManager::toggle_to_passive sends it
                    // via the active sender and latches pending_release_all
                    // for retry when the channel is Full (must-deliver
                    // path). Do NOT duplicate it here: a second best-effort
                    // ReleaseAll would race the window's retry path and could
                    // arrive after a newer key press. WindowManager is the
                    // only caller of this method, and it always follows the
                    // Active → Passive transition with toggle_to_passive,
                    // which owns the release.
                }
            }
        }
    }

    /// Reset mouse tracking state (called when feed changes).
    pub fn reset_mouse_state(&mut self, idx: usize) {
        if let Some(ref mut target) = self.targets.get_mut(idx) {
            target.last_mouse_pos = None;
            target.mouse_buttons = 0;
        }
    }

    /// Reset mouse tracking for all targets.
    pub fn reset_all_mouse_state(&mut self) {
        for target in &mut self.targets {
            target.last_mouse_pos = None;
            target.mouse_buttons = 0;
        }
    }

    /// Reset mouse state for the previously active target when switching.
    pub fn reset_inactive_mouse_state(&mut self) {
        if let Some(idx) = self.active_feed {
            if idx < self.targets.len() {
                // Reset the target we're switching away from (if it had one)
            }
        }
        // Reset current target's mouse state too
        if let Some(idx) = self.active_feed {
            if idx < self.targets.len() {
                self.targets[idx].mouse_buttons = 0;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pouncelot_config::KvmConfig;

    /// A fresh input registry per test: slots never leak between tests.
    fn test_registry() -> Arc<InputRegistry> {
        Arc::new(InputRegistry::new())
    }

    /// A VNC-feed test device with the given kvm block.
    fn vnc_dev(name: &str, host: &str, port: u16, kvm_enabled: bool) -> ConfigDevice {
        let mut device = make_test_device(name, kvm_enabled);
        device.by_id.clear();
        device.vnc = Some(pouncelot_config::VncConfig { host: host.to_string(), port, ..Default::default() });
        device
    }

    /// A SPICE-feed test device (192.0.2.60:5900) with the given kvm
    /// block; its registry key is `spice:192.0.2.60:5900:`.
    fn spice_dev(name: &str, kvm_enabled: bool) -> ConfigDevice {
        let mut device = make_test_device(name, kvm_enabled);
        device.by_id.clear();
        device.spice = Some(pouncelot_config::SpiceConfig {
            host: "192.0.2.60".to_string(),
            port: Some(5900),
            ..Default::default()
        });
        device
    }

    fn make_test_device(name: &str, kvm_enabled: bool) -> ConfigDevice {
        let mut device = ConfigDevice {
            name: name.to_string(),
            id: None,
            enabled: true,
            by_id: format!("/dev/v4l/by-id/usb-Test_{}_video-if00", name),
            video_node: None,
            yuv_color_range: pouncelot_config::YuvColorRange::Full,
            yuv_color_matrix: pouncelot_config::YuvColorMatrix::default(),
            brightness_offset: None,
            contrast: None,
            preferred_format: None,
            target_resolution: None,
            target_fps: None,
            audio_enabled: None,
            audio_input_device: None,
            controls: None,
            kvm: None,
            gamestream: None,
            vnc: None,
            spice: None,
            unknown: Default::default(),
        };
        if kvm_enabled {
            device.kvm = Some(KvmConfig {
                enabled: true,
                serial_port: Some(format!("/dev/ttyUSB{}", name.len() % 10)),
                baud_rate: 9_600,
                toggle_window: 1.0,
                default_mode: "relative".to_string(),
                keyboard_release_delay_ms: 1,
            });
        }
        device
    }

    #[test]
    fn test_join_workers_waits_for_registered_threads() {
        let (tx, rx) = crossbeam::channel::bounded::<()>(1);
        register_worker(std::thread::spawn(move || {
            let _ = rx.recv();
        }));
        // Still running: the bounded wait gives up.
        assert!(!join_workers(std::time::Duration::from_millis(30)));
        drop(tx);
        assert!(join_workers(std::time::Duration::from_secs(2)));
    }

    #[test]
    fn test_kvm_manager_with_no_devices() {
        let manager = KvmManager::new(&[], test_registry());
        assert_eq!(manager.target_count(), 0);
        assert_eq!(manager.active_feed(), None);
        assert!(manager.active_sender().is_none());
    }

    #[test]
    fn test_kvm_manager_with_disabled_device() {
        let devices = vec![make_test_device("device1", false)];
        let manager = KvmManager::new(&devices, test_registry());
        assert_eq!(manager.target_count(), 1);
        // The enabled device should have its worker spawned (blocking for port open)
        // In test env, serial port won't exist — so the worker will fail to connect.
        // We only verify that the manager was created without panicking.
    }

    /// Pins the bricking fix: `KvmManager::new` must not send ANY command to
    /// the CH9329 at startup — in particular no GetConfig/SetConfig/Reset.
    /// The worker's command channel is not observable through the public API
    /// (the receiver lives inside `Worker`), so the test injects a factory
    /// that captures the channel instead of spawning a real worker. The
    /// captured baud rate also pins that the worker is created at the
    /// configured `kvm.baud_rate`, not the 9600 default.
    #[test]
    fn test_kvm_manager_startup_sends_no_commands() {
        use std::sync::Mutex;

        let observed_rxs: Mutex<Vec<Receiver<CH9329Message>>> = Mutex::new(Vec::new());
        let observed_bauds: Mutex<Vec<u32>> = Mutex::new(Vec::new());
        let factory = |_serial_path: &str, baud_rate: u32, _idx: usize| {
            let (tx, rx) = crossbeam::channel::bounded::<CH9329Message>(32);
            observed_rxs.lock().unwrap().push(rx);
            observed_bauds.lock().unwrap().push(baud_rate);
            let (_err_tx, err_rx) = crossbeam::channel::unbounded::<WorkerError>();
            (tx, err_rx, true, None)
        };

        let mut device = make_test_device("kvm-target", true);
        // Use a baud rate distinct from the Worker default (9600) and a path
        // that does not exist — no real serial device is ever opened.
        device.kvm.as_mut().unwrap().baud_rate = 115_200;
        device.kvm.as_mut().unwrap().serial_port =
            Some("/dev/ttyUSB-no-such-device".to_string());

        let manager = KvmManager::new_with_factory(&[device], test_registry(), &factory);

        assert_eq!(manager.target_count(), 1);
        assert!(manager.active_sender().is_none()); // no feed active yet

        // The worker must be created at the YAML-configured baud rate.
        assert_eq!(*observed_bauds.lock().unwrap(), vec![115_200]);

        // Startup must queue zero commands: the old code sent
        // GetConfig + SetConfig + Reset here, which bricked devices.
        for rx in observed_rxs.lock().unwrap().iter() {
            let queued = rx.try_recv();
            assert!(
                queued.is_err(),
                "KvmManager::new queued a command at startup ({:?}); \
                 the app must never write CH9329 config automatically",
                queued.ok()
            );
        }
    }

    /// A gamestream feed never gets a CH9329 worker, even if its kvm block
    /// carries a serial_port copied from a capture-card entry.
    #[test]
    fn test_gamestream_device_never_spawns_serial_worker() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let spawned = AtomicUsize::new(0);
        let factory = |_serial_path: &str, _baud_rate: u32, _idx: usize| {
            spawned.fetch_add(1, Ordering::SeqCst);
            let (tx, _rx) = crossbeam::channel::bounded::<CH9329Message>(32);
            let (_err_tx, err_rx) = crossbeam::channel::unbounded::<WorkerError>();
            (tx, err_rx, true, None)
        };

        let mut device = make_test_device("office-pc", true);
        device.by_id = String::new();
        device.gamestream = Some(pouncelot_config::GameStreamConfig {
            host: "192.0.2.10".to_string(),
            ..Default::default()
        });
        device.kvm.as_mut().unwrap().serial_port =
            Some("/dev/ttyUSB-no-such-device".to_string());

        let manager = KvmManager::new_with_factory(&[device], test_registry(), &factory);

        assert_eq!(manager.target_count(), 1);
        assert_eq!(spawned.load(Ordering::SeqCst), 0);
    }

    // Ticket 10: a free path is claimed at once; a held path makes the wait
    // responsive — dropping the stop sender ends it within ~100 ms instead
    // of hanging the worker thread (join_workers must never block on it).
    #[test]
    fn wait_for_claim_takes_free_path_and_stops_promptly_when_held() {
        let free = format!("/dev/v4l/by-id/kvm-claim-free-{}", std::process::id());
        let (_stop_tx, stop_rx) = crossbeam::channel::bounded::<()>(1);
        match wait_for_claim(&free, &stop_rx) {
            ClaimWait::Claimed(claim) => assert_eq!(claim.path(), std::path::Path::new(&free)),
            other => panic!("expected Claimed on a free path, got {:?}", other),
        }

        let held_path = format!("/dev/v4l/by-id/kvm-claim-held-{}", std::process::id());
        let held = device_manager::claims::try_claim(&held_path).expect("hold the path");
        let (stop_tx, stop_rx) = crossbeam::channel::bounded::<()>(1);
        let handle = std::thread::spawn(move || wait_for_claim(&held_path, &stop_rx));
        // Give the worker time to hit Busy and enter its wait, then end it.
        std::thread::sleep(std::time::Duration::from_millis(150));
        drop(stop_tx);
        let outcome = handle.join().expect("worker thread must not panic");
        assert!(matches!(outcome, ClaimWait::Stopped), "expected Stopped, got {:?}", outcome);
        drop(held);
    }

    use crate::input_sink::fake::{Call, RecordingSink};
    use winit::event::{MouseButton, MouseScrollDelta};

    fn report(buttons: u8, dx: i8, dy: i8, wheel: i8) -> Call {
        Call::MouseReport { buttons, dx, dy, wheel }
    }

    fn manager_with_fake() -> (KvmManager, RecordingSink) {
        let fake = RecordingSink::default();
        let manager = KvmManager::with_sinks(vec![Box::new(fake.clone())]);
        (manager, fake)
    }

    #[test]
    fn test_mouse_move_routes_through_sink() {
        let (mut manager, fake) = manager_with_fake();
        manager.handle_active_mouse_move(100, 100);
        assert_eq!(fake.take(), vec![], "the first position only seeds the delta");
        manager.handle_active_mouse_move(110, 95);
        manager.handle_active_mouse_move(500, -500);
        assert_eq!(fake.take(), vec![report(0, 10, -5, 0), report(0, 127, -127, 0)]);
    }

    #[test]
    fn test_click_routes_through_sink() {
        let (mut manager, fake) = manager_with_fake();
        manager.handle_active_mouse_button(true, &MouseButton::Left);
        manager.handle_active_mouse_button(true, &MouseButton::Right);
        manager.handle_active_mouse_button(false, &MouseButton::Left);
        manager.handle_active_mouse_button(false, &MouseButton::Right);
        assert_eq!(
            fake.take(),
            vec![report(1, 0, 0, 0), report(3, 0, 0, 0), report(2, 0, 0, 0), report(0, 0, 0, 0)]
        );
    }

    #[test]
    fn test_scroll_routes_through_sink() {
        let (mut manager, fake) = manager_with_fake();
        manager.set_mouse_buttons(0, 0x04);
        assert_eq!(
            manager.handle_active_mouse_wheel(&MouseScrollDelta::LineDelta(0.0, -2.0)),
            Some(-8)
        );
        assert_eq!(
            manager.handle_active_mouse_wheel(&MouseScrollDelta::LineDelta(0.0, 0.0)),
            Some(0)
        );
        assert_eq!(fake.take(), vec![report(0x04, 0, 0, -8)]);
    }

    #[test]
    fn test_active_sender_follows_the_active_target() {
        let (first, second) = (RecordingSink::default(), RecordingSink::default());
        let mut manager =
            KvmManager::with_sinks(vec![Box::new(first.clone()), Box::new(second.clone())]);
        manager.switch_target(1).unwrap();
        let _ = manager.active_sender_mut().unwrap().release_all();
        assert_eq!(first.take(), vec![]);
        assert_eq!(second.take(), vec![Call::ReleaseAll]);
        assert!(manager.active_sender().unwrap().same_channel(&second));
        manager.targets[1].enabled = false;
        assert!(manager.active_sender_mut().is_none());
    }

    // ---- reconcile (live apply, stage B1) ----

    fn serial_dev(name: &str, port: &str, baud: u32) -> ConfigDevice {
        let mut d = make_test_device(name, false);
        d.kvm = Some(KvmConfig {
            enabled: true,
            serial_port: Some(port.to_string()),
            baud_rate: baud,
            ..KvmConfig::default()
        });
        d
    }

    /// Factory that records every worker it is asked for and keeps the
    /// command receivers, so a test can see what (if anything) was sent.
    struct Recorder {
        calls: std::cell::RefCell<Vec<(String, u32)>>,
        rxs: std::cell::RefCell<Vec<Receiver<CH9329Message>>>,
    }

    impl Recorder {
        fn new() -> Self {
            Self { calls: Default::default(), rxs: Default::default() }
        }
        fn factory(
            &self,
        ) -> impl Fn(&str, u32, usize) -> (Sender<CH9329Message>, Receiver<WorkerError>, bool, Option<Sender<()>>) + '_ {
            move |path: &str, baud: u32, _idx: usize| {
                let (tx, rx) = crossbeam::channel::bounded::<CH9329Message>(32);
                self.calls.borrow_mut().push((path.to_string(), baud));
                self.rxs.borrow_mut().push(rx);
                let (_err_tx, err_rx) = crossbeam::channel::unbounded::<WorkerError>();
                (tx, err_rx, true, None)
            }
        }
        fn call_count(&self) -> usize {
            self.calls.borrow().len()
        }
        fn nothing_sent(&self) -> bool {
            self.rxs.borrow().iter().all(|rx| rx.try_recv().is_err())
        }
    }

    fn sink_of(m: &KvmManager, i: usize) -> Box<dyn InputSink> {
        m.targets[i].sender.clone_sink()
    }

    #[test]
    fn reconcile_reorder_keeps_every_channel_and_builds_nothing() {
        let rec = Recorder::new();
        let factory = rec.factory();
        let (a, b) = (serial_dev("A", "/dev/ttyA", 9_600), serial_dev("B", "/dev/ttyB", 115_200));
        let mut m = KvmManager::new_with_factory(&[a.clone(), b.clone()], test_registry(), &factory);
        assert_eq!(rec.call_count(), 2);
        let (sink_a, sink_b) = (sink_of(&m, 0), sink_of(&m, 1));

        let removed = m.reconcile_with_factory(&[a.clone(), b.clone()], &[b, a], Some(0), &factory);

        assert!(removed.is_empty());
        assert_eq!(rec.call_count(), 2, "no worker started for kept targets");
        assert!(m.targets[0].sender.same_channel(sink_b.as_ref()));
        assert!(m.targets[1].sender.same_channel(sink_a.as_ref()));
        assert_eq!(m.active_feed(), Some(0));
        assert!(rec.nothing_sent());
    }

    #[test]
    fn reconcile_adds_one_serial_target_through_the_factory_only() {
        let rec = Recorder::new();
        let factory = rec.factory();
        let a = serial_dev("A", "/dev/ttyA", 9_600);
        let c = serial_dev("C", "/dev/ttyC", 9_600);
        let see_only = make_test_device("S", false);
        let mut m = KvmManager::new_with_factory(&[a.clone()], test_registry(), &factory);
        let sink_a = sink_of(&m, 0);

        let removed = m.reconcile_with_factory(&[a.clone()], &[a, see_only, c], Some(0), &factory);

        assert!(removed.is_empty());
        assert_eq!(m.target_count(), 3);
        assert_eq!(rec.call_count(), 2, "A at startup, C now");
        assert_eq!(rec.calls.borrow()[1].0, "/dev/ttyC");
        assert!(m.targets[0].sender.same_channel(sink_a.as_ref()));
        assert!(!m.targets[1].enabled, "see-only source stays see-only");
        assert!(m.targets[2].enabled);
        assert!(rec.nothing_sent());
    }

    #[test]
    fn reconcile_returns_a_removed_serial_target_with_its_sink_and_state() {
        let rec = Recorder::new();
        let factory = rec.factory();
        let (a, b) = (serial_dev("A", "/dev/ttyA", 9_600), serial_dev("B", "/dev/ttyB", 9_600));
        let mut m = KvmManager::new_with_factory(&[a.clone(), b.clone()], test_registry(), &factory);
        m.targets[1].kvm_state = KvmState::Active;
        let sink_b = sink_of(&m, 1);

        let mut removed = m.reconcile_with_factory(&[a.clone(), b], &[a], Some(0), &factory);

        assert_eq!(m.target_count(), 1);
        assert_eq!(removed.len(), 1);
        assert_eq!(removed[0].name, "B");
        assert_eq!(removed[0].kvm_state, KvmState::Active);
        assert!(removed[0].sink.same_channel(sink_b.as_ref()));
        // The caller owns the release: it reaches B's worker channel, and the
        // manager itself sent nothing.
        assert!(rec.nothing_sent());
        let _ = removed[0].sink.release_all();
        assert!(rec.rxs.borrow()[1].try_recv().is_ok());
    }

    #[test]
    fn reconcile_drops_see_only_targets_silently() {
        let rec = Recorder::new();
        let factory = rec.factory();
        let (a, s) = (serial_dev("A", "/dev/ttyA", 9_600), make_test_device("S", false));
        let mut m = KvmManager::new_with_factory(&[a.clone(), s.clone()], test_registry(), &factory);
        let removed = m.reconcile_with_factory(&[a.clone(), s], &[a], None, &factory);
        assert!(removed.is_empty());
        assert_eq!(m.target_count(), 1);
        assert_eq!(m.active_feed(), None);
    }

    #[test]
    fn reconcile_rename_reuses_the_worker_by_port_and_baud() {
        let rec = Recorder::new();
        let factory = rec.factory();
        let a = serial_dev("A", "/dev/ttyA", 9_600);
        let mut renamed = a.clone();
        renamed.name = "A2".into();
        let mut m = KvmManager::new_with_factory(&[a.clone()], test_registry(), &factory);
        let sink_a = sink_of(&m, 0);

        let removed = m.reconcile_with_factory(&[a], &[renamed], Some(0), &factory);

        assert!(removed.is_empty(), "a rename is not a removal");
        assert_eq!(rec.call_count(), 1);
        assert!(m.targets[0].sender.same_channel(sink_a.as_ref()));
    }

    #[test]
    fn reconcile_rename_never_steals_a_target_whose_name_is_still_listed() {
        let rec = Recorder::new();
        let factory = rec.factory();
        let a = serial_dev("A", "/dev/ttyShared", 9_600);
        let mut b = a.clone();
        b.name = "B".into();
        let mut m = KvmManager::new_with_factory(&[a.clone()], test_registry(), &factory);
        let sink_a = sink_of(&m, 0);
        // B appears on the same port while A stays: A keeps its channel, B gets its own.
        let removed = m.reconcile_with_factory(&[a.clone()], &[b, a], Some(1), &factory);
        assert!(removed.is_empty());
        assert!(m.targets[1].sender.same_channel(sink_a.as_ref()));
        assert!(!m.targets[0].sender.same_channel(sink_a.as_ref()));
        assert_eq!(rec.call_count(), 2);
    }

    #[test]
    fn reconcile_changed_port_or_baud_replaces_the_target() {
        let rec = Recorder::new();
        let factory = rec.factory();
        let a = serial_dev("A", "/dev/ttyA", 9_600);
        let mut moved = a.clone();
        moved.kvm.as_mut().unwrap().serial_port = Some("/dev/ttyNew".into());
        let mut m = KvmManager::new_with_factory(&[a.clone()], test_registry(), &factory);
        let sink_a = sink_of(&m, 0);

        let removed = m.reconcile_with_factory(&[a.clone()], &[moved.clone()], Some(0), &factory);
        assert_eq!(removed.len(), 1);
        assert!(removed[0].sink.same_channel(sink_a.as_ref()));
        assert_eq!(rec.calls.borrow().last().map(|c| c.0.clone()), Some("/dev/ttyNew".to_string()));
        assert!(!m.targets[0].sender.same_channel(sink_a.as_ref()));

        let mut rebauded = moved.clone();
        rebauded.kvm.as_mut().unwrap().baud_rate = 115_200;
        let removed = m.reconcile_with_factory(&[moved], &[rebauded], Some(0), &factory);
        assert_eq!(removed.len(), 1);
        assert_eq!(rec.rxs.borrow().len(), 3);
    }

    #[test]
    fn reconcile_resets_mouse_tracking_on_kept_targets_only() {
        let rec = Recorder::new();
        let factory = rec.factory();
        let a = serial_dev("A", "/dev/ttyA", 9_600);
        let mut m = KvmManager::new_with_factory(&[a.clone()], test_registry(), &factory);
        m.targets[0].mouse_buttons = 0x03;
        m.targets[0].last_mouse_pos = Some((4, 5));
        m.targets[0].kvm_state = KvmState::Active;
        m.reconcile_with_factory(&[a.clone()], &[a], Some(0), &factory);
        assert_eq!(m.targets[0].mouse_buttons, 0);
        assert_eq!(m.targets[0].last_mouse_pos, None);
        assert_eq!(m.targets[0].kvm_state, KvmState::Active, "toggle state is the window's to change");
    }

    #[test]
    fn reconcile_sanitises_the_active_index() {
        let rec = Recorder::new();
        let factory = rec.factory();
        let a = serial_dev("A", "/dev/ttyA", 9_600);
        let mut m = KvmManager::new_with_factory(&[a.clone()], test_registry(), &factory);
        m.reconcile_with_factory(&[a.clone()], &[a.clone()], Some(7), &factory);
        assert_eq!(m.active_feed(), None);
        m.reconcile_with_factory(&[a.clone()], &[], Some(0), &factory);
        assert_eq!(m.target_count(), 0);
        assert_eq!(m.active_feed(), None);
    }

    #[test]
    fn reconcile_keeps_a_gamestream_target_and_never_builds_a_worker_for_it() {
        let rec = Recorder::new();
        let factory = rec.factory();
        let mut g = make_test_device("G", false);
        g.by_id.clear();
        g.gamestream = Some(pouncelot_config::GameStreamConfig { host: "h".into(), ..Default::default() });
        g.kvm = Some(KvmConfig { enabled: true, ..KvmConfig::default() });
        let mut m = KvmManager::new_with_factory(&[g.clone()], test_registry(), &factory);
        let sink = sink_of(&m, 0);
        let removed = m.reconcile_with_factory(&[g.clone()], &[make_test_device("X", false), g], Some(1), &factory);
        assert!(removed.is_empty());
        assert_eq!(rec.call_count(), 0);
        assert!(m.targets[1].sender.same_channel(sink.as_ref()));
    }

    #[test]
    fn reconcile_with_a_stale_old_list_still_returns_orphaned_targets() {
        let rec = Recorder::new();
        let factory = rec.factory();
        let (a, b) = (serial_dev("A", "/dev/ttyA", 9_600), serial_dev("B", "/dev/ttyB", 9_600));
        let mut m = KvmManager::new_with_factory(&[a.clone(), b], test_registry(), &factory);
        // The caller's `old` lost an entry: the unnamed orphan is returned, not leaked.
        let removed = m.reconcile_with_factory(&[a.clone()], &[a], Some(0), &factory);
        assert_eq!(removed.len(), 1);
        assert_eq!(removed[0].name, "");
    }

    #[test]
    fn target_kind_matches_what_build_target_creates() {
        let rec = Recorder::new();
        let factory = rec.factory();
        let mut disabled_kvm = serial_dev("D", "/dev/ttyD", 9_600);
        disabled_kvm.kvm.as_mut().unwrap().enabled = false;
        let mut empty_port = serial_dev("E", "", 9_600);
        empty_port.kvm.as_mut().unwrap().serial_port = Some(String::new());
        let mut gs = make_test_device("G", false);
        gs.gamestream = Some(Default::default());
        gs.kvm = Some(KvmConfig { enabled: true, ..KvmConfig::default() });
        // Story 9.3: a VNC feed with KVM is the Vnc kind; without KVM it
        // stays see-only.
        let vnc_on = vnc_dev("V", "10.0.0.9", 5901, true);
        let vnc_off = vnc_dev("V0", "10.0.0.9", 5900, false);
        for (idx, d) in [
            serial_dev("S", "/dev/ttyS", 19_200),
            disabled_kvm,
            empty_port,
            make_test_device("N", false),
            gs,
            vnc_on,
            vnc_off,
        ]
        .iter()
        .enumerate()
        {
            let target = KvmManager::build_target(d, idx, &factory, &InputRegistry::new());
            assert_eq!(TargetKind::of_device(d), TargetKind::of_state(&target), "{}", d.name);
        }
    }

    // E09-REQ-18: a network target's kind is stored when it is built, so
    // `of_state` reports GameStream even though its serial path is empty —
    // the kind is never inferred from the path.
    #[test]
    fn gamestream_targets_report_the_stored_gamestream_kind() {
        let rec = Recorder::new();
        let factory = rec.factory();
        let mut gs_no_serial = make_test_device("GS", false);
        gs_no_serial.gamestream = Some(Default::default());
        gs_no_serial.kvm = Some(KvmConfig { enabled: true, ..KvmConfig::default() });
        let mut gs_empty_serial = make_test_device("GSE", false);
        gs_empty_serial.gamestream = Some(Default::default());
        gs_empty_serial.kvm = Some(KvmConfig {
            enabled: true,
            serial_port: Some(String::new()),
            ..KvmConfig::default()
        });
        for d in [&gs_no_serial, &gs_empty_serial] {
            let target = KvmManager::build_target(d, 0, &factory, &InputRegistry::new());
            assert_eq!(TargetKind::of_state(&target), TargetKind::GameStream, "{}", d.name);
            assert_eq!(TargetKind::of_device(d), TargetKind::GameStream, "{}", d.name);
            assert!(rec.nothing_sent(), "a GameStream target must never send a CH9329 command");
        }
    }

    // Story 9.3 task 5: a VNC feed with KVM enabled gets the Vnc kind and a
    // RemoteSink on the registry slot; no CH9329 worker is opened and
    // `kvm.serial_port` is ignored.
    #[test]
    fn vnc_targets_get_a_vnc_kind_and_a_sink() {
        let rec = Recorder::new();
        let factory = rec.factory();
        let mut d = vnc_dev("V", "10.0.0.9", 5901, true);
        d.kvm.as_mut().unwrap().serial_port = Some("/dev/ttyUSBZ".to_string());
        let registry = test_registry();
        let m = KvmManager::new_with_factory(&[d.clone()], Arc::clone(&registry), &factory);

        assert_eq!(
            TargetKind::of_device(&d),
            TargetKind::Vnc { key: "10.0.0.9:5901".to_string() }
        );
        assert_eq!(TargetKind::of_state(&m.targets[0]), TargetKind::Vnc { key: "10.0.0.9:5901".to_string() });
        assert!(m.targets[0].enabled);
        assert!(
            m.targets[0].sender.as_any().downcast_ref::<RemoteSink>().is_some(),
            "the target carries a RemoteSink"
        );
        assert!(rec.nothing_sent(), "a VNC target must never open a serial worker");

        // The slot exists in the registry and the sink is on it: a press
        // reaches the slot after the connection is taken online.
        let slot = registry.slot_for("10.0.0.9:5901");
        let gen = slot.begin_connection();
        let mut rx = slot.go_online(gen).expect("online");
        let mut sink = m.targets[0].sender.clone_sink();
        assert_eq!(sink.key_down(winit::keyboard::KeyCode::KeyA, 0), Ok(true));
        match rx.try_recv().expect("the press") {
            remote_input::RemoteInput::Key { code: keysym, down: true } => assert_eq!(keysym, 0x61),
            other => panic!("expected a Key press, got {other:?}"),
        }
    }

    #[test]
    fn vnc_targets_without_kvm_are_see_only() {
        let d = vnc_dev("V", "10.0.0.9", 5901, false);
        assert_eq!(TargetKind::of_device(&d), TargetKind::SeeOnly);
        let registry = test_registry();
        let m = KvmManager::new_with_factory(&[d], Arc::clone(&registry), &|_p, _b, _i| {
            panic!("a VNC target must never open a serial worker");
        });
        assert!(!m.targets[0].enabled);
        assert_eq!(TargetKind::of_state(&m.targets[0]), TargetKind::SeeOnly);
    }

    // Story 10.5 task 5a: KVM on gives the SPICE target a Spice kind and
    // an enabled RemoteSink — never a serial worker; KVM off or no kvm
    // block gives SeeOnly (matrix row I2).
    #[test]
    fn spice_targets_get_a_spice_kind_with_kvm_and_see_only_without() {
        let rec = Recorder::new();
        let factory = rec.factory();
        let mut d = spice_dev("Farm", true);
        d.kvm.as_mut().unwrap().serial_port = Some("/dev/ttyUSBZ".to_string());
        let registry = test_registry();
        let m = KvmManager::new_with_factory(&[d.clone()], Arc::clone(&registry), &factory);

        let expected = TargetKind::Spice { key: "spice:192.0.2.60:5900:".to_string() };
        assert_eq!(TargetKind::of_device(&d), expected);
        assert_eq!(TargetKind::of_state(&m.targets[0]), expected);
        assert!(m.targets[0].enabled);
        assert!(
            m.targets[0].sender.as_any().downcast_ref::<RemoteSink>().is_some(),
            "the target carries a RemoteSink"
        );
        assert!(rec.nothing_sent(), "a SPICE target must never open a serial worker");

        // Row I2: KVM off, and no kvm block at all, give SeeOnly.
        let mut off = spice_dev("Farm", false);
        off.kvm = Some(KvmConfig { enabled: false, ..Default::default() });
        assert_eq!(TargetKind::of_device(&off), TargetKind::SeeOnly);
        let no_block = spice_dev("Farm", false);
        assert!(no_block.kvm.is_none());
        assert_eq!(TargetKind::of_device(&no_block), TargetKind::SeeOnly);
        let m2 = KvmManager::new_with_factory(&[off], test_registry(), &|_p, _b, _i| {
            panic!("a SPICE target without KVM must never open a serial worker");
        });
        assert!(!m2.targets[0].enabled);
        assert_eq!(TargetKind::of_state(&m2.targets[0]), TargetKind::SeeOnly);
    }

    #[test]
    fn vnc_targets_with_the_same_key_share_a_slot() {
        // Two feeds to the same host:port with no ids share one registry
        // slot (the key is `host:port`); the second `slot_for` hands back
        // the same Arc.
        let registry = test_registry();
        let a = registry.slot_for("10.0.0.9:5901");
        let b = registry.slot_for("10.0.0.9:5901");
        assert!(Arc::ptr_eq(&a, &b));
        let c = registry.slot_for("10.0.0.9:5902");
        assert!(!Arc::ptr_eq(&a, &c));
    }

    #[test]
    fn reconcile_removes_a_vnc_targets_registry_entry() {
        let rec = Recorder::new();
        let factory = rec.factory();
        let registry = test_registry();
        let d = vnc_dev("V", "10.0.0.9", 5901, true);
        let mut m = KvmManager::new_with_factory(&[d.clone()], Arc::clone(&registry), &factory);

        // The target's slot goes online so its sink has somewhere to send.
        let key = "10.0.0.9:5901";
        let old_slot = registry.slot_for(key);
        let gen = old_slot.begin_connection();
        let mut rx = old_slot.go_online(gen).expect("online");

        // Reconcile the VNC target away. The new list is empty, so nothing
        // reuses its key and the entry is dropped (story 9.3 review C3).
        let mut removed = m.reconcile_with_factory(&[d.clone()], &[], None, &factory);
        assert_eq!(removed.len(), 1, "the removed VNC target is handed back for release_all");
        assert!(rec.nothing_sent(), "a VNC target must never open a serial worker");

        // The removed target's sink still reaches the OLD slot: its Arc
        // keeps the slot alive after the registry entry is gone.
        assert_eq!(removed[0].sink.key_down(winit::keyboard::KeyCode::KeyA, 0), Ok(true));
        match rx.try_recv().expect("the press on the old slot") {
            remote_input::RemoteInput::Key { code: keysym, down: true } => assert_eq!(keysym, 0x61),
            other => panic!("expected a Key press, got {other:?}"),
        }

        // A later `slot_for` for the same key builds a FRESH slot — the
        // removed one is never handed out again.
        let fresh = registry.slot_for(key);
        assert!(!Arc::ptr_eq(&fresh, &old_slot));
    }

    // Story 9.3 review C3: renaming a VNC source — or adding a second feed to
    // the same host:port — must NOT drop the registry entry. The new target
    // reuses the key, so the live slot has to survive for it (and for the
    // capture thread's next `slot_for`); removing it would orphan the sink
    // until restart.
    #[test]
    fn reconcile_keeps_a_registry_entry_a_new_target_reuses() {
        let rec = Recorder::new();
        let factory = rec.factory();
        let registry = test_registry();
        let d = vnc_dev("V", "10.0.0.9", 5901, true);
        let mut m = KvmManager::new_with_factory(&[d.clone()], Arc::clone(&registry), &factory);

        // The target's slot goes online so its sink has somewhere to send.
        let key = "10.0.0.9:5901";
        let old_slot = registry.slot_for(key);
        let gen = old_slot.begin_connection();
        let mut rx = old_slot.go_online(gen).expect("online");

        // The source is renamed: same host:port (same key), new name. The old
        // name leaves the list, but the key is still claimed by the new one.
        let renamed = vnc_dev("V2", "10.0.0.9", 5901, true);
        let removed = m.reconcile_with_factory(&[d.clone()], &[renamed.clone()], None, &factory);
        assert_eq!(removed.len(), 1, "the old-name target is handed back for release_all");
        assert!(rec.nothing_sent(), "a VNC target must never open a serial worker");

        // The registry entry SURVIVES: a later `slot_for` hands back the same
        // live slot, not a fresh one.
        let slot = registry.slot_for(key);
        assert!(
            Arc::ptr_eq(&slot, &old_slot),
            "the live slot survives the rename (story 9.3 review C3)"
        );

        // The renamed target's sink is on the live slot: a press reaches it.
        let mut sink = m.targets[0].sender.clone_sink();
        assert_eq!(sink.key_down(winit::keyboard::KeyCode::KeyA, 0), Ok(true));
        match rx.try_recv().expect("the press on the live slot") {
            remote_input::RemoteInput::Key { code: keysym, down: true } => assert_eq!(keysym, 0x61),
            other => panic!("expected a Key press, got {other:?}"),
        }
    }

    // Story 10.5 task 5a: a removed SPICE target's registry entry goes
    // with it, and its sink still reaches the old slot (mirror of the VNC
    // test above).
    #[test]
    fn reconcile_removes_a_spice_targets_registry_entry() {
        let rec = Recorder::new();
        let factory = rec.factory();
        let registry = test_registry();
        let d = spice_dev("Farm", true);
        let mut m = KvmManager::new_with_factory(std::slice::from_ref(&d), Arc::clone(&registry), &factory);

        let key = "spice:192.0.2.60:5900:";
        let old_slot = registry.slot_for(key);
        let gen = old_slot.begin_connection();
        let mut rx = old_slot.go_online(gen).expect("online");

        // Reconcile the SPICE target away: nothing reuses its key, so the
        // entry is dropped.
        let mut removed = m.reconcile_with_factory(std::slice::from_ref(&d), &[], None, &factory);
        assert_eq!(removed.len(), 1, "the removed SPICE target is handed back for release_all");
        assert!(rec.nothing_sent(), "a SPICE target must never open a serial worker");

        // The removed target's sink still reaches the OLD slot, speaking
        // the SPICE scancode for 'a' (0x1e).
        assert_eq!(removed[0].sink.key_down(winit::keyboard::KeyCode::KeyA, 0), Ok(true));
        match rx.try_recv().expect("the press on the old slot") {
            remote_input::RemoteInput::Key { code, down: true } => assert_eq!(code, 0x1e),
            other => panic!("expected a Key press, got {other:?}"),
        }

        // A later `slot_for` for the same key builds a FRESH slot.
        let fresh = registry.slot_for(key);
        assert!(!Arc::ptr_eq(&fresh, &old_slot));
    }

    // Story 10.5 task 5a: renaming a SPICE source keeps its registry
    // entry — the new target reuses the key (mirror of the VNC test).
    #[test]
    fn reconcile_keeps_a_spice_slot_across_a_rename() {
        let rec = Recorder::new();
        let factory = rec.factory();
        let registry = test_registry();
        let d = spice_dev("Farm", true);
        let mut m = KvmManager::new_with_factory(std::slice::from_ref(&d), Arc::clone(&registry), &factory);

        let key = "spice:192.0.2.60:5900:";
        let old_slot = registry.slot_for(key);
        let gen = old_slot.begin_connection();
        let mut rx = old_slot.go_online(gen).expect("online");

        // Same host and ports (same key), new name.
        let renamed = spice_dev("Farm2", true);
        let removed = m.reconcile_with_factory(std::slice::from_ref(&d), std::slice::from_ref(&renamed), None, &factory);
        assert_eq!(removed.len(), 1, "the old-name target is handed back for release_all");
        assert!(rec.nothing_sent(), "a SPICE target must never open a serial worker");

        // The registry entry SURVIVES: a later `slot_for` hands back the
        // same live slot, not a fresh one.
        let slot = registry.slot_for(key);
        assert!(
            Arc::ptr_eq(&slot, &old_slot),
            "the live slot survives the rename (story 9.3 review C3)"
        );

        // The renamed target's sink is on the live slot.
        let mut sink = m.targets[0].sender.clone_sink();
        assert_eq!(sink.key_down(winit::keyboard::KeyCode::KeyA, 0), Ok(true));
        match rx.try_recv().expect("the press on the live slot") {
            remote_input::RemoteInput::Key { code, down: true } => assert_eq!(code, 0x1e),
            other => panic!("expected a Key press, got {other:?}"),
        }
    }

    // E09-REQ-18: a serial target whose worker failed to start is stored as
    // unavailable and reads as see-only, so a reconcile sees the mismatch
    // with the config (which still says serial) and rebuilds the target —
    // the factory is retried.
    #[test]
    fn serial_target_whose_worker_failed_reads_as_see_only_and_is_retried() {
        let d = serial_dev("F", "/dev/ttyF", 9_600);
        // A factory whose worker spawn fails: available == false, exactly
        // what default_worker_factory returns on a spawn error.
        let failed = |_path: &str, _baud: u32, _idx: usize| {
            let (tx, _rx) = crossbeam::channel::bounded::<CH9329Message>(1);
            let (_err_tx, err_rx) = crossbeam::channel::unbounded::<WorkerError>();
            (tx, err_rx, false, None)
        };
        let mut m = KvmManager::new_with_factory(&[d.clone()], test_registry(), &failed);
        assert!(
            !m.targets[0].enabled,
            "a failed worker leaves the target unavailable"
        );
        assert_eq!(
            TargetKind::of_state(&m.targets[0]),
            TargetKind::SeeOnly,
            "a failed serial target reads as see-only"
        );

        // Reconcile against the same config: the config still says serial,
        // the target reads as see-only, so it is not carried over and the
        // factory is asked again.
        let rec = Recorder::new();
        let factory = rec.factory();
        let removed = m.reconcile_with_factory(&[d.clone()], &[d.clone()], Some(0), &factory);
        assert_eq!(rec.call_count(), 1, "reconcile retries the failed serial target");
        assert!(m.targets[0].enabled, "the retry produces a working target");
        assert!(
            removed.is_empty(),
            "a dead target never had input access to hand back"
        );
    }
}
