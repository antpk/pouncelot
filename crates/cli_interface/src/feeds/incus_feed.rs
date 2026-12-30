//! The screen of an Incus VM as a capture source. A thread opens the
//! console, waiting as `incus_wait` says, and the SPICE screen starts once
//! the console is there. The same thread starts a stopped VM or resumes a
//! paused one when the user asks for it, and only then
//! ([`IncusHandle::request_change`]); a source that is dropped takes the
//! answer with it.
//!
//! A pause from outside leaves the console open and the picture standing,
//! and neither SPICE nor the console says so. So once the console is open,
//! the thread reads the VM's state while no picture arrives. A paused VM
//! ends the stream, and the waiting above takes over.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use core_pipeline::{CaptureError, RawNv12Outcome, RgbaOutcome, VideoCaptureProvider};
use crossbeam::channel::{bounded, Receiver, RecvTimeoutError, Sender};
use incus_client::api::{ApiError, ChangeError, Changed};
use incus_client::bridge::Bridge;
use pouncelot_types::PoolBuffer;
use spice_client::{Endpoint, SpiceErrorHandle, SpiceProvider};
#[cfg(windows)]
use spice_client::SocketSource;
use windowing::{ActionProblem, NetworkFeedStatus, VmAction};

use crate::driver_feed::{spice_session_end_action, DriverFeedAction};
use crate::incus_wait::{after_open_failed, error_action, Next};

/// As long as `SpiceProvider` waits for a frame.
const FRAME_WAIT: Duration = Duration::from_millis(100);

/// How long the server may hold a console of ours after its end (O4).
const OWN_END_GRACE: Duration = Duration::from_secs(5);
/// The same after an opening that failed half way: the server waits this
/// long for a console it granted and we never joined.
const HALF_OPEN_GRACE: Duration = Duration::from_secs(12);
/// How long the reason of a failed start or resume stays before the server is asked
/// about the VM again; a server that went away would hide it at once.
const CHANGE_PROBLEM_HOLD: Duration = Duration::from_secs(10);
/// How often the watcher looks whether pictures still arrive.
const WATCH_TICK: Duration = Duration::from_secs(1);
/// A picture that stood this long makes the state worth a read.
const STILL_BEFORE_READ: Duration = Duration::from_secs(3);
/// The least time between two reads of the state.
const READ_EVERY: Duration = Duration::from_secs(5);
/// The same, at the most, while the state cannot be read.
const READ_SLOWEST: Duration = Duration::from_secs(60);

/// What this process has, or had, of one VM's console.
#[derive(Default)]
struct Ours {
    /// Consoles being opened, or open.
    held: usize,
    /// Until when the server may still hold one that has ended.
    until: Option<Instant>,
}

static OURS: Mutex<BTreeMap<String, Ours>> = Mutex::new(BTreeMap::new());

/// Counts as a console of ours from before it is asked for until it is
/// closed, wherever that happens.
struct Hold {
    vm: String,
    grace: Duration,
}

impl Hold {
    fn new(vm: &str) -> Self {
        lock(&OURS).entry(vm.to_owned()).or_default().held += 1;
        Self {
            vm: vm.to_owned(),
            grace: OWN_END_GRACE,
        }
    }

    /// The opening failed: how long the server may hold what it granted.
    fn failed(mut self, error: &ApiError) {
        self.grace = match error {
            // The server said no: it granted nothing.
            ApiError::Stopped | ApiError::Paused | ApiError::InUse | ApiError::NotFound => {
                Duration::ZERO
            }
            // It was never asked.
            // On Windows the sockets are made before the server is asked.
            ApiError::LocalSocket if cfg!(windows) => Duration::ZERO,
            ApiError::Files(_) => Duration::ZERO,
            ApiError::Unreachable
            | ApiError::Certificate
            | ApiError::Refused
            | ApiError::Protocol
            | ApiError::LocalSocket => HALF_OPEN_GRACE,
        };
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        let mut ours = lock(&OURS);
        let entry = ours.entry(std::mem::take(&mut self.vm)).or_default();
        entry.held = entry.held.saturating_sub(1);
        if !self.grace.is_zero() {
            entry.until = entry.until.max(Some(Instant::now() + self.grace));
        }
    }
}

/// Whether a console in use is probably our own.
fn may_be_ours(vm: &str) -> bool {
    lock(&OURS)
        .get(vm)
        .is_some_and(|ours| ours.held > 0 || ours.until.is_some_and(|until| Instant::now() < until))
}

/// An open console of a VM; dropping it closes it.
pub trait OpenConsole: Send {
    /// Where the SPICE screen connects.
    fn endpoint(&self) -> Endpoint;
    fn error(&self) -> Option<ApiError>;
}

impl OpenConsole for Bridge {
    #[cfg(unix)]
    fn endpoint(&self) -> Endpoint {
        Endpoint::Unix(self.socket_path().to_path_buf())
    }

    /// The SPICE library cannot open a socket path on Windows; it gets a
    /// ready socket for each channel.
    #[cfg(windows)]
    fn endpoint(&self) -> Endpoint {
        let sockets = self.channel_sockets();
        Endpoint::Sockets(SocketSource::new(move || sockets.take()))
    }

    fn error(&self) -> Option<ApiError> {
        Bridge::error(self)
    }
}

/// An open console; the fields are dropped in this order.
struct OwnConsole {
    console: Box<dyn OpenConsole>,
    _hold: Hold,
}

/// The SPICE screen behind an open console.
pub trait Screen: VideoCaptureProvider {
    fn handle(&self) -> SpiceErrorHandle;
}

impl Screen for SpiceProvider {
    fn handle(&self) -> SpiceErrorHandle {
        self.error_handle()
    }
}

#[derive(Default)]
struct State {
    status: Option<NetworkFeedStatus>,
    waited: bool,
    open_error: Option<(ApiError, DriverFeedAction)>,
    console_error: Option<ApiError>,
    /// A picture came: a channel that failed before it decides nothing.
    pictured: bool,
    /// Pictures so far; the watcher only asks whether it changed.
    pictures: u64,
    /// The VM was found paused while its console was open.
    paused: bool,
    spice: Option<SpiceErrorHandle>,
    /// A click not yet acted on by the opening thread: what it asked for.
    wanted: Option<VmAction>,
    /// Wakes the opening thread; `None` once the source is dropped, which
    /// ends the thread's sleep and its work.
    wake: Option<Sender<()>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// What the capture thread reads about the source, also after the
/// provider is gone.
#[derive(Clone)]
pub struct IncusHandle(Arc<Mutex<State>>);

impl std::fmt::Debug for IncusHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("IncusHandle")
    }
}

impl IncusHandle {
    /// What to show while waiting; `None` before that and once the console
    /// is open.
    pub fn status(&self) -> Option<NetworkFeedStatus> {
        lock(&self.0).status.clone()
    }

    /// Asks for one start or resume of `vm` ("remote/project/instance").
    /// Nothing happens unless this source offers that very action for that
    /// very VM, so a second ask finds it acting already.
    pub fn request_change(&self, vm: &str, action: VmAction) {
        let mut state = lock(&self.0);
        // A dropped source changes nothing.
        if state.wake.is_none() {
            return;
        }
        let offered = state.status.as_ref().and_then(NetworkFeedStatus::offered_action);
        if offered != Some((vm, action)) {
            return;
        }
        state.status = Some(NetworkFeedStatus::VmActing(action));
        state.wanted = Some(action);
        // A full channel already wakes the thread.
        if let Some(wake) = &state.wake {
            let _ = wake.try_send(());
        }
    }

    /// Whether the VM or another viewer had to be waited for; the moment our
    /// own last console takes to close does not count.
    pub fn waited(&self) -> bool {
        lock(&self.0).waited
    }

    pub fn is_connected(&self) -> bool {
        let state = lock(&self.0);
        state.spice.as_ref().is_some_and(SpiceErrorHandle::is_connected)
    }

    /// Whether the session ends because the VM was found paused.
    pub fn found_paused(&self) -> bool {
        lock(&self.0).paused
    }

    /// The opening error first; then the console's, when no picture ever came
    /// and the SPICE driver has no reason of its own to stop for good.
    pub fn end_action(&self) -> DriverFeedAction {
        self.end().0
    }

    /// The action and the text of the error behind it.
    fn end(&self) -> (DriverFeedAction, Option<String>) {
        let state = lock(&self.0);
        if state.paused {
            let error = ApiError::Paused;
            return (error_action(&error), Some(error.to_string()));
        }
        if let Some((error, action)) = &state.open_error {
            return (action.clone(), Some(error.to_string()));
        }
        let error = state.spice.as_ref().and_then(SpiceErrorHandle::last_error);
        let action = spice_session_end_action(error.as_ref());
        match &state.console_error {
            Some(error) if !state.pictured && !action.parks() => {
                (error_action(error), Some(error.to_string()))
            }
            _ => (action, error.map(|error| error.to_string())),
        }
    }

    /// The text of the error `end_action` decides on, for the log.
    pub fn last_error_text(&self) -> Option<String> {
        self.end().1
    }
}

type StartScreen = Box<dyn FnOnce(Endpoint) -> Box<dyn Screen>>;

/// The capture source of one Incus VM.
pub struct IncusProvider {
    handle: IncusHandle,
    opened: Receiver<OwnConsole>,
    start_screen: Option<StartScreen>,
    screen: Option<Box<dyn Screen>>,
    console: Option<OwnConsole>,
    pictured: bool,
    failed: bool,
}

impl IncusProvider {
    /// Starts opening the console of `vm` ("remote/project/instance") and
    /// returns at once.
    ///
    /// `change` starts or resumes the VM; it is called only after
    /// [`IncusHandle::request_change`]. `paused` reads whether the VM is
    /// paused, and changes nothing.
    pub fn start<O, G, P, S>(vm: String, open: O, change: G, paused: P, start_screen: S) -> Self
    where
        O: FnMut() -> Result<Box<dyn OpenConsole>, ApiError> + Send + 'static,
        G: FnMut(VmAction) -> Result<Changed, ChangeError> + Send + 'static,
        P: FnMut() -> Result<bool, ChangeError> + Send + 'static,
        S: FnOnce(Endpoint) -> Box<dyn Screen> + 'static,
    {
        Self::start_with(vm, open, change, paused, start_screen, 1)
    }

    /// `speedup` divides the waits; only tests pass more than 1.
    fn start_with<O, G, P, S>(
        vm: String,
        open: O,
        change: G,
        paused: P,
        start_screen: S,
        speedup: u32,
    ) -> Self
    where
        O: FnMut() -> Result<Box<dyn OpenConsole>, ApiError> + Send + 'static,
        G: FnMut(VmAction) -> Result<Changed, ChangeError> + Send + 'static,
        P: FnMut() -> Result<bool, ChangeError> + Send + 'static,
        S: FnOnce(Endpoint) -> Box<dyn Screen> + 'static,
    {
        let (wake, wakes) = bounded(1);
        let state = State { wake: Some(wake), ..State::default() };
        let handle = IncusHandle(Arc::new(Mutex::new(state)));
        let (tx, opened) = bounded(1);
        let opener = Opener {
            vm,
            handle: handle.clone(),
            speedup,
        };
        let spawned = thread::Builder::new()
            .name("incus-open".to_owned())
            .spawn(move || {
                if opener.run(open, change, &tx, &wakes) {
                    opener.watch(paused, &wakes);
                }
            });
        // A failed spawn drops the sender, which ends the stream.
        if let Err(error) = spawned {
            log::error!("could not start the Incus opening thread: {error}");
        }
        Self {
            handle,
            opened,
            start_screen: Some(Box::new(start_screen)),
            screen: None,
            console: None,
            pictured: false,
            failed: false,
        }
    }

    pub fn handle(&self) -> IncusHandle {
        self.handle.clone()
    }

    /// Waits one frame's time for the console and starts the screen on it.
    fn poll_console(&mut self) {
        if self.screen.is_some() || self.failed {
            return;
        }
        match self.opened.recv_timeout(FRAME_WAIT) {
            Ok(own) => {
                if let Some(start_screen) = self.start_screen.take() {
                    let screen = start_screen(own.console.endpoint());
                    let spice = screen.handle();
                    lock(&self.handle.0).spice = Some(spice);
                    self.screen = Some(screen);
                    self.console = Some(own);
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => self.failed = true,
        }
    }

    fn keep_console_error(&self) {
        if let Some(error) = self.console.as_ref().and_then(|own| own.console.error()) {
            lock(&self.handle.0).console_error = Some(error);
        }
    }
}

impl VideoCaptureProvider for IncusProvider {
    fn next_frame(&mut self) -> Result<Option<PoolBuffer>, CaptureError> {
        match self.screen.as_mut() {
            Some(screen) => screen.next_frame(),
            None => Ok(None),
        }
    }

    fn next_frame_raw_nv12(&mut self) -> RawNv12Outcome {
        match self.screen.as_mut() {
            Some(screen) => screen.next_frame_raw_nv12(),
            None => RawNv12Outcome::Unavailable,
        }
    }

    fn next_frame_rgba(&mut self) -> RgbaOutcome {
        if self.handle.found_paused() {
            return RgbaOutcome::NoFrame;
        }
        self.poll_console();
        let Some(screen) = self.screen.as_mut() else {
            return RgbaOutcome::NoFrame;
        };
        let outcome = screen.next_frame_rgba();
        if matches!(outcome, RgbaOutcome::Frame(..)) {
            self.pictured = true;
            let mut state = lock(&self.handle.0);
            state.pictured = true;
            state.pictures = state.pictures.wrapping_add(1);
        }
        if screen.is_end_of_stream() {
            self.keep_console_error();
        }
        outcome
    }

    fn is_end_of_stream(&self) -> bool {
        if self.handle.found_paused() {
            return true;
        }
        match &self.screen {
            Some(screen) => screen.is_end_of_stream(),
            None => self.failed,
        }
    }

    fn waits_for_frames(&self) -> bool {
        true
    }
}

impl Drop for IncusProvider {
    fn drop(&mut self) {
        self.keep_console_error();
        lock(&self.handle.0).wake = None;
        // The screen uses the console's socket, so it goes first.
        self.screen = None;
        self.console = None;
    }
}

/// What the "incus-open" thread needs besides the opener and channels.
struct Opener {
    vm: String,
    handle: IncusHandle,
    speedup: u32,
}

impl Opener {
    /// One start or resume, asked for by the user. `None` when it went
    /// well, or when the VM no longer called for it and nothing was sent.
    fn change_vm<G>(&self, action: VmAction, change: &mut G) -> Option<ActionProblem>
    where
        G: FnMut(VmAction) -> Result<Changed, ChangeError>,
    {
        let (doing, done, down) = match action {
            VmAction::Start => ("starting", "started", "stopped"),
            VmAction::Resume => ("resuming", "resumed", "paused"),
        };
        log::info!("incus {}: {doing} the virtual machine, asked by the user", self.vm);
        match change(action) {
            Ok(Changed::Done) => {
                log::info!("incus {}: the virtual machine was {done}", self.vm);
                None
            }
            Ok(Changed::NotSent) => {
                log::info!("incus {}: the virtual machine is not {down} any more, nothing sent", self.vm);
                None
            }
            Err(error) => {
                // The error's text is fixed; the server's reason stays off
                // the log.
                log::warn!("incus {}: the virtual machine was not {done}: {error}", self.vm);
                Some(match error {
                    ChangeError::Refused => ActionProblem::NotAllowed,
                    ChangeError::NotFound => ActionProblem::NotFound,
                    ChangeError::Failed(reason) => ActionProblem::Failed(reason),
                    ChangeError::ServerGone => ActionProblem::ServerGone,
                    ChangeError::TimedOut => ActionProblem::TimedOut,
                })
            }
        }
    }

    /// Sleeps until `delay` is over or a click wakes it; `false` when the
    /// source is gone.
    fn sleep(&self, wakes: &Receiver<()>, delay: Duration) -> bool {
        wakes.recv_timeout(delay / self.speedup) != Err(RecvTimeoutError::Disconnected)
    }

    /// Waits, and starts or resumes when asked, until the console is open
    /// (`true`) or there is nothing more to do (`false`).
    fn run<O, G>(
        &self,
        mut open: O,
        mut change: G,
        tx: &Sender<OwnConsole>,
        wakes: &Receiver<()>,
    ) -> bool
    where
        O: FnMut() -> Result<Box<dyn OpenConsole>, ApiError>,
        G: FnMut(VmAction) -> Result<Changed, ChangeError>,
    {
        // The waiting status goes to the log once when it is first set and
        // each time it changes, not on every retry (T12e, item c): a wait
        // that lasts hours is otherwise silent.
        let mut last_wait_status: Option<NetworkFeedStatus> = None;
        // Why the last start or resume did not work, while the VM stays as it
        // was.
        let mut problem: Option<(VmAction, ActionProblem)> = None;
        loop {
            let wanted = {
                let mut state = lock(&self.handle.0);
                let wanted = state.wanted.take();
                if wanted.is_some() {
                    // Dropped since the click: nothing is sent for it.
                    if state.wake.is_none() {
                        return false;
                    }
                    // The click's wake may still be queued; it must not cut
                    // short the sleep that shows a failure.
                    while wakes.try_recv().is_ok() {}
                }
                wanted
            };
            if let Some(action) = wanted {
                problem = self.change_vm(action, &mut change).map(|problem| (action, problem));
                // A source dropped meanwhile opens nothing more.
                if lock(&self.handle.0).wake.is_none() {
                    return false;
                }
                if let Some((action, problem)) = &problem {
                    lock(&self.handle.0).status = Some(NetworkFeedStatus::VmActionable {
                        vm: self.vm.clone(),
                        action: *action,
                        problem: Some(problem.clone()),
                    });
                    if !self.sleep(wakes, CHANGE_PROBLEM_HOLD) {
                        return false;
                    }
                    if lock(&self.handle.0).wanted.is_some() {
                        continue;
                    }
                }
            }
            let hold = Hold::new(&self.vm);
            let error = match open() {
                Ok(console) => {
                    let console = OwnConsole {
                        console,
                        _hold: hold,
                    };
                    lock(&self.handle.0).status = None;
                    if last_wait_status.is_some() {
                        log::info!("incus {}: console open, no longer waiting", self.vm);
                    }
                    // With the provider gone, the console is closed here.
                    return tx.send(console).is_ok();
                }
                Err(error) => error,
            };
            hold.failed(&error);
            match after_open_failed(&error, may_be_ours(&self.vm)) {
                Next::Wait { status, delay } => {
                    let offered = match status {
                        NetworkFeedStatus::VmStopped => Some(VmAction::Start),
                        NetworkFeedStatus::VmPaused => Some(VmAction::Resume),
                        _ => None,
                    };
                    // A problem belongs to its own action: it goes once the
                    // VM calls for another one, or for none.
                    problem = problem.filter(|(action, _)| Some(*action) == offered);
                    let status = match offered {
                        Some(action) => NetworkFeedStatus::VmActionable {
                            vm: self.vm.clone(),
                            action,
                            problem: problem.as_ref().map(|(_, problem)| problem.clone()),
                        },
                        None => status,
                    };
                    {
                        let mut state = lock(&self.handle.0);
                        // A click that came during the opening keeps its
                        // status and is acted on at once, unless the opening
                        // found that the VM no longer calls for it.
                        if state.wanted.is_some() {
                            if state.wanted == offered {
                                continue;
                            }
                            state.wanted = None;
                        }
                        state.waited |= status != NetworkFeedStatus::Connecting;
                        state.status = Some(status.clone());
                    }
                    if last_wait_status.as_ref() != Some(&status) {
                        log::info!(
                            "incus {}: waiting, {}",
                            self.vm,
                            wait_words(&status)
                        );
                        last_wait_status = Some(status);
                    }
                    if !self.sleep(wakes, delay) {
                        return false;
                    }
                }
                Next::End(action) => {
                    let mut state = lock(&self.handle.0);
                    // No button stays for a thread that is gone.
                    state.status = None;
                    state.open_error = Some((error, action));
                    return false;
                }
            }
        }
    }

    /// Reads the VM's state while its picture stands still, until it is
    /// found paused or the source is gone. No line per read in the log: a
    /// quiet desktop stands still for hours.
    fn watch<P>(&self, mut paused: P, wakes: &Receiver<()>)
    where
        P: FnMut() -> Result<bool, ChangeError>,
    {
        let mut seen = 0;
        let mut still = Duration::ZERO;
        let mut since_read = READ_EVERY;
        let mut gap = READ_EVERY;
        // A click that came as the console opened must not count as a tick.
        while wakes.try_recv() == Ok(()) {}
        while self.sleep(wakes, WATCH_TICK) {
            since_read = since_read.saturating_add(WATCH_TICK);
            let pictures = lock(&self.handle.0).pictures;
            if pictures != seen {
                seen = pictures;
                still = Duration::ZERO;
                // Failed reads before this picture slow nothing down any more.
                gap = READ_EVERY;
                continue;
            }
            still = still.saturating_add(WATCH_TICK);
            if still < STILL_BEFORE_READ || since_read < gap {
                continue;
            }
            since_read = Duration::ZERO;
            match paused() {
                Ok(true) => {
                    let mut state = lock(&self.handle.0);
                    // A picture during the read means it runs again.
                    if state.wake.is_none() {
                        return;
                    }
                    if state.pictures == seen {
                        state.paused = true;
                        log::info!("incus {}: the virtual machine was paused", self.vm);
                        return;
                    }
                    gap = next_gap(gap, true);
                }
                Ok(false) => gap = next_gap(gap, true),
                Err(_) => gap = next_gap(gap, false),
            }
        }
    }
}

/// The least time until the next read of the state, after one that was
/// `answered` or not.
fn next_gap(gap: Duration, answered: bool) -> Duration {
    if answered {
        READ_EVERY
    } else {
        gap.saturating_mul(2).min(READ_SLOWEST)
    }
}

/// The waiting status in plain words for the log. Nothing else goes in the
/// line: no password, no address — the VM name is enough to find it.
fn wait_words(status: &NetworkFeedStatus) -> &'static str {
    match status {
        NetworkFeedStatus::VmStopped
        | NetworkFeedStatus::VmActionable { action: VmAction::Start, .. } => {
            "the virtual machine is stopped"
        }
        NetworkFeedStatus::VmPaused
        | NetworkFeedStatus::VmActionable { action: VmAction::Resume, .. } => {
            "the virtual machine is paused"
        }
        NetworkFeedStatus::ConsoleInUse => "another viewer holds the console",
        NetworkFeedStatus::Connecting => "the console is not up yet",
        _ => "waiting",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use spice_client::SpiceTarget;
    use std::path::PathBuf;

    type Order = Arc<Mutex<Vec<&'static str>>>;

    struct FakeConsole {
        path: PathBuf,
        error: Arc<Mutex<Option<ApiError>>>,
        order: Order,
    }

    impl OpenConsole for FakeConsole {
        fn endpoint(&self) -> Endpoint {
            Endpoint::Unix(self.path.clone())
        }

        fn error(&self) -> Option<ApiError> {
            lock(&self.error).clone()
        }
    }

    impl Drop for FakeConsole {
        fn drop(&mut self) {
            lock(&self.order).push("console");
        }
    }

    fn console(order: &Order, error: &Arc<Mutex<Option<ApiError>>>) -> Box<dyn OpenConsole> {
        Box::new(FakeConsole {
            path: PathBuf::from("/fake/console"),
            error: Arc::clone(error),
            order: Arc::clone(order),
        })
    }

    /// Gives one 1x1 frame per call, or ends the stream.
    struct FakeScreen {
        spice: SpiceErrorHandle,
        ends: bool,
        ended: bool,
        order: Order,
    }

    impl VideoCaptureProvider for FakeScreen {
        fn next_frame(&mut self) -> Result<Option<PoolBuffer>, CaptureError> {
            Ok(None)
        }

        fn next_frame_rgba(&mut self) -> RgbaOutcome {
            if self.ends {
                self.ended = true;
                return RgbaOutcome::NoFrame;
            }
            RgbaOutcome::Frame(1, 1, vec![0, 0, 0, 255])
        }

        fn is_end_of_stream(&self) -> bool {
            self.ended
        }
    }

    impl Screen for FakeScreen {
        fn handle(&self) -> SpiceErrorHandle {
            self.spice.clone()
        }
    }

    impl Drop for FakeScreen {
        fn drop(&mut self) {
            lock(&self.order).push("screen");
        }
    }

    /// A screen whose SPICE handle holds an error: a target without a port
    /// fails its check and starts no session.
    fn screen(order: &Order, ends: bool) -> impl FnOnce(Endpoint) -> Box<dyn Screen> + 'static {
        let order = Arc::clone(order);
        move |endpoint: Endpoint| -> Box<dyn Screen> {
            assert_eq!(endpoint, Endpoint::Unix(PathBuf::from("/fake/console")));
            let failed = SpiceProvider::connect(SpiceTarget {
                host: "fake".to_string(),
                endpoint: Endpoint::Tcp {
                    port: None,
                    tls_port: None,
                },
                password: None,
                ca_file: None,
                max_fps: 30,
            });
            Box::new(FakeScreen {
                spice: failed.error_handle(),
                ends,
                ended: false,
                order,
            })
        }
    }

    fn next_frame(provider: &mut IncusProvider) {
        for _ in 0..50 {
            if let RgbaOutcome::Frame(..) = provider.next_frame_rgba() {
                return;
            }
        }
        panic!("no frame");
    }

    #[test]
    fn drop_does_not_wait_and_a_late_console_is_closed() {
        let order = Order::default();
        let late = Arc::clone(&order);
        let (called_tx, called) = bounded(1);
        let provider = IncusProvider::start(
            "r/p/late".to_string(),
            move || {
                let _ = called_tx.send(());
                thread::sleep(Duration::from_secs(2));
                Ok(console(&late, &Arc::default()))
            },
            no_change,
            not_paused,
            screen(&order, false),
        );
        called.recv_timeout(Duration::from_secs(5)).expect("opening");

        let started = Instant::now();
        drop(provider);
        assert!(started.elapsed() < Duration::from_millis(100));

        let deadline = Instant::now() + Duration::from_secs(5);
        while lock(&order).is_empty() {
            assert!(Instant::now() < deadline, "the console was never dropped");
            thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(*lock(&order), ["console"]);
        // Its end counts as ours, though no provider ever held it.
        assert!(may_be_ours("r/p/late"));
    }

    /// The change of a source whose test asks for none.
    fn not_paused() -> Result<bool, ChangeError> {
        Ok(false)
    }

    fn no_change(action: VmAction) -> Result<Changed, ChangeError> {
        panic!("{action:?} was sent though nobody asked for it");
    }

    fn offered(vm: &str, action: VmAction, problem: Option<ActionProblem>) -> NetworkFeedStatus {
        NetworkFeedStatus::VmActionable { vm: vm.to_string(), action, problem }
    }

    fn startable(vm: &str, problem: Option<ActionProblem>) -> NetworkFeedStatus {
        offered(vm, VmAction::Start, problem)
    }

    /// What the server says while this action is the one on offer.
    fn down(action: VmAction) -> ApiError {
        match action {
            VmAction::Start => ApiError::Stopped,
            VmAction::Resume => ApiError::Paused,
        }
    }

    fn until(what: &str, ready: impl Fn() -> bool) {
        // Generous: a loaded test machine must not fail here.
        let deadline = Instant::now() + Duration::from_secs(10);
        while !ready() {
            assert!(Instant::now() < deadline, "{what}");
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// A stopped or paused VM whose start or resume answers what the test
    /// sends.
    struct Down {
        provider: IncusProvider,
        sent: Arc<Mutex<Vec<VmAction>>>,
        results: Sender<Result<Changed, ChangeError>>,
        running: Arc<Mutex<bool>>,
    }

    fn down_vm(vm: &str, action: VmAction, order: &Order) -> Down {
        let sent = Arc::new(Mutex::new(Vec::new()));
        let running = Arc::new(Mutex::new(false));
        let (results, answers) = bounded::<Result<Changed, ChangeError>>(1);
        let consoles = Arc::clone(order);
        let (seen, asked) = (Arc::clone(&sent), Arc::clone(&running));
        let provider = IncusProvider::start_with(
            vm.to_string(),
            move || match *lock(&asked) {
                true => Ok(console(&consoles, &Arc::default())),
                false => Err(down(action)),
            },
            move |wanted| {
                lock(&seen).push(wanted);
                answers.recv_timeout(Duration::from_secs(5)).unwrap_or(Err(ChangeError::TimedOut))
            },
            not_paused,
            screen(order, false),
            100,
        );
        let handle = provider.handle();
        until("never offered", || handle.status() == Some(offered(vm, action, None)));
        Down { provider, sent, results, running }
    }

    const BOTH: [(VmAction, VmAction); 2] =
        [(VmAction::Start, VmAction::Resume), (VmAction::Resume, VmAction::Start)];

    #[test]
    fn a_vm_is_never_started_or_resumed_unasked() {
        for (action, other) in BOTH {
            let name = format!("r/p/idle-{action:?}");
            let vm = down_vm(&name, action, &Order::default());
            thread::sleep(Duration::from_millis(200));
            // Asking for another VM, or for the other action, does nothing.
            vm.provider.handle().request_change("r/p/other", action);
            vm.provider.handle().request_change(&name, other);
            thread::sleep(Duration::from_millis(100));
            assert!(lock(&vm.sent).is_empty(), "{action:?}");
            assert_eq!(vm.provider.handle().status(), Some(offered(&name, action, None)));
        }
    }

    #[test]
    fn two_asks_send_one_request_and_the_picture_follows() {
        for (action, _) in BOTH {
            let name = format!("r/p/twice-{action:?}");
            let order = Order::default();
            let mut vm = down_vm(&name, action, &order);
            let handle = vm.provider.handle();
            handle.request_change(&name, action);
            assert_eq!(handle.status(), Some(NetworkFeedStatus::VmActing(action)));
            handle.request_change(&name, action);
            until("never sent", || lock(&vm.sent).len() == 1);
            handle.request_change(&name, action);
            assert_eq!(handle.status(), Some(NetworkFeedStatus::VmActing(action)));
            *lock(&vm.running) = true;
            vm.results.send(Ok(Changed::Done)).expect("answer");
            next_frame(&mut vm.provider);
            assert_eq!(handle.status(), None);
            assert_eq!(*lock(&vm.sent), [action]);
        }
    }

    #[test]
    fn a_failure_says_why_and_offers_the_button_again() {
        for (number, error, problem) in [
            (1, ChangeError::Failed("no memory".into()), ActionProblem::Failed("no memory".into())),
            (2, ChangeError::ServerGone, ActionProblem::ServerGone),
            (3, ChangeError::TimedOut, ActionProblem::TimedOut),
            (4, ChangeError::Refused, ActionProblem::NotAllowed),
            (5, ChangeError::NotFound, ActionProblem::NotFound),
        ] {
            for (action, _) in BOTH {
                let name = format!("r/p/fail{number}-{action:?}");
                let vm = down_vm(&name, action, &Order::default());
                let handle = vm.provider.handle();
                handle.request_change(&name, action);
                vm.results.send(Err(error.clone())).expect("answer");
                let shown = offered(&name, action, Some(problem.clone()));
                until("no reason shown", || handle.status() == Some(shown.clone()));
                // It stays while the VM stays as it was.
                thread::sleep(Duration::from_millis(250));
                assert_eq!(handle.status(), Some(shown.clone()), "{problem:?}");
                assert_eq!(shown.offered_action().is_some(), problem.may_try_again(), "{problem:?}");

                // Only a new ask sends again, and only where one is offered.
                handle.request_change(&name, action);
                let wanted = if problem.may_try_again() { 2 } else { 1 };
                until("not sent again", || lock(&vm.sent).len() >= wanted);
                thread::sleep(Duration::from_millis(100));
                assert_eq!(lock(&vm.sent).len(), wanted, "{action:?} {problem:?}");
            }
        }
    }

    #[test]
    fn a_source_dropped_while_acting_opens_nothing_more() {
        for (action, _) in BOTH {
            let name = format!("r/p/gone-{action:?}");
            let order = Order::default();
            let vm = down_vm(&name, action, &order);
            vm.provider.handle().request_change(&name, action);
            until("never sent", || lock(&vm.sent).len() == 1);
            *lock(&vm.running) = true;
            let dropped = Instant::now();
            drop(vm.provider);
            assert!(dropped.elapsed() < Duration::from_millis(100), "the window would wait");
            vm.results.send(Ok(Changed::Done)).expect("answer");
            thread::sleep(Duration::from_millis(200));
            assert_eq!(*lock(&order), Vec::<&str>::new(), "a console was opened for a dropped source");
        }
    }

    /// A VM whose second opening answers what the test sends, with a click
    /// on `action` made while that opening runs. Returns the requests sent.
    fn click_while_opening(
        vm: &str,
        action: VmAction,
        answer: ApiError,
        then: impl FnOnce(&IncusHandle),
    ) -> u32 {
        let order = Order::default();
        let (called_tx, called) = bounded(1);
        let (answers_tx, answers) = bounded::<ApiError>(1);
        let starts = Arc::new(Mutex::new(0));
        let seen = Arc::clone(&starts);
        let provider = IncusProvider::start_with(
            vm.to_string(),
            move || {
                let _ = called_tx.send(());
                Err(answers.recv_timeout(Duration::from_secs(5)).unwrap_or(down(action)))
            },
            move |_| {
                *lock(&seen) += 1;
                Err(ChangeError::ServerGone)
            },
            not_paused,
            screen(&order, false),
            100,
        );
        let handle = provider.handle();
        let next_call = || called.recv_timeout(Duration::from_secs(5)).expect("call");
        next_call();
        answers_tx.send(down(action)).expect("answer");
        next_call();
        handle.request_change(vm, action);
        answers_tx.send(answer).expect("answer");
        then(&handle);
        let starts = *lock(&starts);
        starts
    }

    #[test]
    fn a_click_while_opening_acts_only_on_a_vm_still_as_it_was() {
        for (action, other) in BOTH {
            let vm = format!("r/p/during-{action:?}");
            let sent = click_while_opening(&vm, action, down(action), |handle| {
                let shown = offered(&vm, action, Some(ActionProblem::ServerGone));
                until("no reason shown", || handle.status() == Some(shown.clone()));
                // The click's wake does not cut the time the reason is shown.
                thread::sleep(Duration::from_millis(30));
                assert_eq!(handle.status(), Some(shown.clone()));
            });
            assert_eq!(sent, 1);
            for (end, answer, status) in [
                ("other", down(other), offered(&format!("r/p/other-{action:?}"), other, None)),
                ("busy", ApiError::InUse, NetworkFeedStatus::ConsoleInUse),
            ] {
                let vm = format!("r/p/{end}-{action:?}");
                let sent = click_while_opening(&vm, action, answer, |handle| {
                    until("not shown", || handle.status() == Some(status.clone()));
                    thread::sleep(Duration::from_millis(100));
                });
                assert_eq!(sent, 0, "{vm}");
            }
        }
    }

    #[test]
    fn a_reason_is_forgotten_once_the_vm_was_something_else() {
        let paused = Arc::new(Mutex::new(false));
        let asked = Arc::clone(&paused);
        let order = Order::default();
        let provider = IncusProvider::start_with(
            "r/p/forget".to_string(),
            move || match *lock(&asked) {
                true => Err(ApiError::Paused),
                false => Err(ApiError::Stopped),
            },
            |_| Err(ChangeError::ServerGone),
            not_paused,
            screen(&order, false),
            100,
        );
        let handle = provider.handle();
        let shows = |status: NetworkFeedStatus| {
            until("not shown", || handle.status() == Some(status.clone()));
        };
        shows(startable("r/p/forget", None));
        handle.request_change("r/p/forget", VmAction::Start);
        shows(startable("r/p/forget", Some(ActionProblem::ServerGone)));
        *lock(&paused) = true;
        shows(offered("r/p/forget", VmAction::Resume, None));
        *lock(&paused) = false;
        shows(startable("r/p/forget", None));
    }

    #[test]
    fn a_stopped_vm_is_waited_for_and_then_shows_frames() {
        let order = Order::default();
        let consoles = Arc::clone(&order);
        let (called_tx, called) = bounded(1);
        let (answer, answers) = bounded::<bool>(1);
        let mut provider = IncusProvider::start_with(
            "r/p/stopped".to_string(),
            move || {
                let _ = called_tx.send(());
                match answers.recv_timeout(Duration::from_secs(5)) {
                    Ok(true) => Ok(console(&consoles, &Arc::default())),
                    _ => Err(ApiError::Stopped),
                }
            },
            no_change,
            not_paused,
            screen(&order, false),
            200,
        );
        let handle = provider.handle();
        let next_call = || called.recv_timeout(Duration::from_secs(5)).expect("call");

        next_call();
        assert!(!handle.waited());
        for _ in 0..3 {
            answer.send(false).expect("answer");
            next_call();
            assert_eq!(handle.status(), Some(startable("r/p/stopped", None)));
            assert!(handle.waited());
        }
        assert!(matches!(provider.next_frame_rgba(), RgbaOutcome::NoFrame));
        assert!(!provider.is_end_of_stream());

        answer.send(true).expect("answer");
        next_frame(&mut provider);
        assert_eq!(handle.status(), None);
    }

    #[test]
    fn our_own_ended_console_is_asked_for_again_quietly() {
        let order = Order::default();
        let consoles = Arc::clone(&order);
        let vm = "r/p/own".to_string();
        let mut first = IncusProvider::start(
            vm.clone(),
            move || Ok(console(&consoles, &Arc::default())),
            no_change,
            not_paused,
            screen(&order, false),
        );
        next_frame(&mut first);
        drop(first);

        let (called_tx, called) = bounded(1);
        let second = IncusProvider::start_with(
            vm,
            move || {
                let _ = called_tx.try_send(());
                Err(ApiError::InUse)
            },
            no_change,
            not_paused,
            screen(&order, false),
            10,
        );
        for _ in 0..2 {
            called.recv_timeout(Duration::from_secs(5)).expect("call");
        }
        assert_eq!(second.handle().status(), Some(NetworkFeedStatus::Connecting));
        assert!(!second.handle().waited());
    }

    #[test]
    fn an_error_that_ends_is_the_end_of_the_stream() {
        let order = Order::default();
        let mut provider = IncusProvider::start(
            "r/p/refused".to_string(),
            || Err(ApiError::Refused),
            no_change,
            not_paused,
            screen(&order, false),
        );
        for _ in 0..50 {
            provider.next_frame_rgba();
            if provider.is_end_of_stream() {
                break;
            }
        }
        assert!(provider.is_end_of_stream());
        let handle = provider.handle();
        assert_eq!(
            handle.end_action(),
            DriverFeedAction::Park(NetworkFeedStatus::IncusRefused)
        );
        assert_eq!(handle.last_error_text(), Some(ApiError::Refused.to_string()));
    }

    #[test]
    fn a_console_error_beats_the_spice_drivers() {
        for (vm, ends) in [("r/p/ended", true), ("r/p/dropped", false)] {
            let order = Order::default();
            let consoles = Arc::clone(&order);
            let error = Arc::new(Mutex::new(None));
            let seen = Arc::clone(&error);
            let mut provider = IncusProvider::start(
                vm.to_string(),
                move || Ok(console(&consoles, &seen)),
                no_change,
                not_paused,
                screen(&order, ends),
            );
            let handle = provider.handle();
            for _ in 0..50 {
                provider.next_frame_rgba();
                if lock(&handle.0).spice.is_some() {
                    break;
                }
            }
            // As if no picture had come yet.
            lock(&handle.0).pictured = false;
            // The SPICE error alone decides first.
            assert!(matches!(handle.end_action(), DriverFeedAction::Retry(_)));
            assert_ne!(handle.last_error_text(), Some(ApiError::NotFound.to_string()));

            *lock(&error) = Some(ApiError::NotFound);
            if ends {
                provider.next_frame_rgba();
                assert!(provider.is_end_of_stream());
            } else {
                drop(provider);
            }
            assert_eq!(
                handle.end_action(),
                DriverFeedAction::Park(NetworkFeedStatus::VmNotFound),
                "{vm}"
            );
            assert_eq!(handle.last_error_text(), Some(ApiError::NotFound.to_string()));
        }
    }

    #[test]
    fn a_console_of_ours_is_known_from_the_question_to_its_end() {
        for (vm, error, ours) in [
            ("r/p/h1", ApiError::Unreachable, true),
            ("r/p/h2", ApiError::Stopped, false),
            ("r/p/h3", ApiError::InUse, false),
        ] {
            assert!(!may_be_ours(vm));
            let hold = Hold::new(vm);
            assert!(may_be_ours(vm));
            hold.failed(&error);
            assert_eq!(may_be_ours(vm), ours, "{error:?}");
        }
    }

    #[test]
    fn after_a_picture_a_side_channels_old_error_decides_nothing() {
        let order = Order::default();
        let consoles = Arc::clone(&order);
        let refused = Arc::new(Mutex::new(Some(ApiError::Refused)));
        let mut provider = IncusProvider::start(
            "r/p/side".to_string(),
            move || Ok(console(&consoles, &refused)),
            no_change,
            not_paused,
            screen(&order, false),
        );
        next_frame(&mut provider);
        let handle = provider.handle();
        drop(provider);
        assert!(matches!(handle.end_action(), DriverFeedAction::Retry(_)));
        assert_ne!(handle.last_error_text(), Some(ApiError::Refused.to_string()));
    }

    #[test]
    fn the_screen_is_dropped_before_the_console() {
        let order = Order::default();
        let consoles = Arc::clone(&order);
        let mut provider = IncusProvider::start(
            "r/p/order".to_string(),
            move || Ok(console(&consoles, &Arc::default())),
            no_change,
            not_paused,
            screen(&order, false),
        );
        next_frame(&mut provider);
        drop(provider);
        assert_eq!(*lock(&order), ["screen", "console"]);
    }

    /// A VM with an open console and one picture shown. `speedup` 20 makes a
    /// tick of the watcher 50 ms: a read after 150 ms of standing, then one
    /// every 250 ms.
    fn watched<P>(vm: &str, paused: P) -> IncusProvider
    where
        P: FnMut() -> Result<bool, ChangeError> + Send + 'static,
    {
        let order = Order::default();
        let consoles = Arc::clone(&order);
        let mut provider = IncusProvider::start_with(
            vm.to_string(),
            move || Ok(console(&consoles, &Arc::default())),
            no_change,
            paused,
            screen(&order, false),
            20,
        );
        next_frame(&mut provider);
        provider
    }

    /// When each read ran.
    type Reads = Arc<Mutex<Vec<Instant>>>;

    /// A read that notes when it ran and answers what `answer` holds.
    fn counting(
        answer: Result<bool, ChangeError>,
    ) -> (Reads, impl FnMut() -> Result<bool, ChangeError> + Send + 'static) {
        let reads = Reads::default();
        let seen = Arc::clone(&reads);
        let read = move || {
            lock(&seen).push(Instant::now());
            answer.clone()
        };
        (reads, read)
    }

    #[test]
    fn a_quiet_picture_of_a_running_vm_is_read_now_and_then_and_changes_nothing() {
        let (reads, read) = counting(Ok(false));
        let provider = watched("r/p/quiet", read);
        until("not read again and again", || lock(&reads).len() >= 3);
        // At most one per 250 ms: a sleep can be longer, never shorter. The
        // margin is for a busy machine that notes one time late.
        let gaps: Vec<Duration> = lock(&reads).windows(2).map(|pair| pair[1] - pair[0]).collect();
        assert!(gaps.iter().all(|gap| *gap >= Duration::from_millis(200)), "{gaps:?}");
        assert!(!provider.is_end_of_stream());
        assert_eq!(provider.handle().status(), None);
    }

    #[test]
    fn while_pictures_arrive_nothing_is_read() {
        let (reads, read) = counting(Ok(true));
        let mut provider = watched("r/p/moving", read);
        let end = Instant::now() + Duration::from_millis(800);
        while Instant::now() < end {
            next_frame(&mut provider);
            thread::sleep(Duration::from_millis(5));
        }
        assert!(lock(&reads).is_empty());
        assert!(!provider.is_end_of_stream());
    }

    #[test]
    fn a_paused_vm_ends_the_stream_as_paused() {
        let (reads, read) = counting(Ok(true));
        let mut provider = watched("r/p/pause", read);
        let handle = provider.handle();
        until("never found", || handle.found_paused());
        assert!(matches!(provider.next_frame_rgba(), RgbaOutcome::NoFrame));
        assert!(provider.is_end_of_stream());
        assert_eq!(handle.end_action(), DriverFeedAction::Retry(NetworkFeedStatus::VmPaused));
        assert_eq!(handle.last_error_text(), Some(ApiError::Paused.to_string()));
        thread::sleep(Duration::from_millis(400));
        assert_eq!(lock(&reads).len(), 1, "nothing more to read");
    }

    #[test]
    fn failed_reads_come_ever_less_often_up_to_a_minute() {
        let mut gap = READ_EVERY;
        for seconds in [10, 20, 40, 60, 60] {
            gap = next_gap(gap, false);
            assert_eq!(gap, Duration::from_secs(seconds));
        }
        assert_eq!(next_gap(gap, true), READ_EVERY);
    }

    #[test]
    fn a_state_that_cannot_be_read_is_asked_less_often_and_shows_nothing() {
        let (reads, read) = counting(Err(ChangeError::Refused));
        let provider = watched("r/p/unread", read);
        // Reads after 0.15 s, then 0.5, 1 and 2 s apart, or later.
        until("not read three times", || lock(&reads).len() >= 3);
        let times = lock(&reads).clone();
        let (first, second) = (times[1] - times[0], times[2] - times[1]);
        assert!(first >= Duration::from_millis(400), "{first:?}");
        assert!(second >= Duration::from_millis(800), "{second:?}");
        assert!(!provider.is_end_of_stream());
        assert_eq!(provider.handle().status(), None);
    }

    /// A read that says when it runs and answers what the test sends.
    fn held_read() -> (
        Receiver<()>,
        Sender<bool>,
        impl FnMut() -> Result<bool, ChangeError> + Send + 'static,
    ) {
        let (asked_tx, asked) = bounded(1);
        let (answer, answers) = bounded::<bool>(1);
        let read = move || {
            let _ = asked_tx.try_send(());
            Ok(answers.recv_timeout(Duration::from_secs(5)).unwrap_or(false))
        };
        (asked, answer, read)
    }

    #[test]
    fn a_picture_during_the_read_keeps_the_session() {
        let (asked, answer, read) = held_read();
        let mut provider = watched("r/p/came-back", read);
        asked.recv_timeout(Duration::from_secs(5)).expect("read");
        next_frame(&mut provider);
        answer.send(true).expect("answer");
        asked.recv_timeout(Duration::from_secs(5)).expect("watched on");
        assert!(!provider.is_end_of_stream());
        assert!(!provider.handle().found_paused());
    }

    #[test]
    fn a_source_dropped_during_the_read_ignores_the_answer() {
        let (asked, answer, read) = held_read();
        let provider = watched("r/p/left", read);
        let handle = provider.handle();
        asked.recv_timeout(Duration::from_secs(5)).expect("read");
        drop(provider);
        answer.send(true).expect("answer");
        // The thread ends, and with it the read it holds.
        assert_eq!(
            asked.recv_timeout(Duration::from_secs(5)),
            Err(RecvTimeoutError::Disconnected)
        );
        assert!(!handle.found_paused());
    }
}
