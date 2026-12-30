//! The screen of an Incus VM as a capture source. A thread opens the
//! console, waiting as `incus_wait` says, and the SPICE screen starts once
//! the console is there. The same thread starts a stopped VM when the user
//! asks for it, and only then ([`IncusHandle::request_start`]); a source
//! that is dropped takes the answer with it.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use core_pipeline::{CaptureError, RawNv12Outcome, RgbaOutcome, VideoCaptureProvider};
use crossbeam::channel::{bounded, Receiver, RecvTimeoutError, Sender};
use incus_client::api::{ApiError, StartError};
use incus_client::bridge::Bridge;
use pouncelot_types::PoolBuffer;
use spice_client::{Endpoint, SpiceErrorHandle, SpiceProvider};
#[cfg(windows)]
use spice_client::SocketSource;
use windowing::{NetworkFeedStatus, StartProblem};

use crate::driver_feed::{spice_session_end_action, DriverFeedAction};
use crate::incus_wait::{after_open_failed, error_action, Next};

/// As long as `SpiceProvider` waits for a frame.
const FRAME_WAIT: Duration = Duration::from_millis(100);

/// How long the server may hold a console of ours after its end (O4).
const OWN_END_GRACE: Duration = Duration::from_secs(5);
/// The same after an opening that failed half way: the server waits this
/// long for a console it granted and we never joined.
const HALF_OPEN_GRACE: Duration = Duration::from_secs(12);
/// How long the reason of a failed start stays before the server is asked
/// about the VM again; a server that went away would hide it at once.
const START_PROBLEM_HOLD: Duration = Duration::from_secs(10);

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
    spice: Option<SpiceErrorHandle>,
    /// A click not yet acted on by the opening thread.
    start_wanted: bool,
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

    /// Asks for one start of `vm` ("remote/project/instance"). Nothing
    /// happens unless this source waits for that very VM to be started, so
    /// a second ask finds it starting already.
    pub fn request_start(&self, vm: &str) {
        let mut state = lock(&self.0);
        // A dropped source starts nothing.
        if state.wake.is_none() {
            return;
        }
        let offered = state.status.as_ref().and_then(NetworkFeedStatus::startable_vm);
        if offered != Some(vm) {
            return;
        }
        state.status = Some(NetworkFeedStatus::VmStarting);
        state.start_wanted = true;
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

    /// The opening error first; then the console's, when no picture ever came
    /// and the SPICE driver has no reason of its own to stop for good.
    pub fn end_action(&self) -> DriverFeedAction {
        self.end().0
    }

    /// The action and the text of the error behind it.
    fn end(&self) -> (DriverFeedAction, Option<String>) {
        let state = lock(&self.0);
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
    /// `start_vm` starts the VM; it is called only after
    /// [`IncusHandle::request_start`].
    pub fn start<O, G, S>(vm: String, open: O, start_vm: G, start_screen: S) -> Self
    where
        O: FnMut() -> Result<Box<dyn OpenConsole>, ApiError> + Send + 'static,
        G: FnMut() -> Result<(), StartError> + Send + 'static,
        S: FnOnce(Endpoint) -> Box<dyn Screen> + 'static,
    {
        Self::start_with(vm, open, start_vm, start_screen, 1)
    }

    /// `speedup` divides the waits; only tests pass more than 1.
    fn start_with<O, G, S>(vm: String, open: O, start_vm: G, start_screen: S, speedup: u32) -> Self
    where
        O: FnMut() -> Result<Box<dyn OpenConsole>, ApiError> + Send + 'static,
        G: FnMut() -> Result<(), StartError> + Send + 'static,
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
            .spawn(move || opener.run(open, start_vm, &tx, &wakes));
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
        self.poll_console();
        let Some(screen) = self.screen.as_mut() else {
            return RgbaOutcome::NoFrame;
        };
        let outcome = screen.next_frame_rgba();
        if !self.pictured && matches!(outcome, RgbaOutcome::Frame(..)) {
            self.pictured = true;
            lock(&self.handle.0).pictured = true;
        }
        if screen.is_end_of_stream() {
            self.keep_console_error();
        }
        outcome
    }

    fn is_end_of_stream(&self) -> bool {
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
    /// One start, asked for by the user. `None` when the VM was started.
    fn start_vm<G>(&self, start: &mut G) -> Option<StartProblem>
    where
        G: FnMut() -> Result<(), StartError>,
    {
        log::info!("incus {}: starting the virtual machine, asked by the user", self.vm);
        match start() {
            Ok(()) => {
                log::info!("incus {}: the virtual machine was started", self.vm);
                None
            }
            Err(error) => {
                // The error's text is fixed; the server's reason stays off
                // the log.
                log::warn!("incus {}: the virtual machine was not started: {error}", self.vm);
                Some(match error {
                    StartError::Refused => StartProblem::NotAllowed,
                    StartError::NotFound => StartProblem::NotFound,
                    StartError::Failed(reason) => StartProblem::Failed(reason),
                    StartError::ServerGone => StartProblem::ServerGone,
                    StartError::TimedOut => StartProblem::TimedOut,
                })
            }
        }
    }

    /// Sleeps until `delay` is over or a click wakes it; `false` when the
    /// source is gone.
    fn sleep(&self, wakes: &Receiver<()>, delay: Duration) -> bool {
        wakes.recv_timeout(delay / self.speedup) != Err(RecvTimeoutError::Disconnected)
    }

    fn run<O, G>(self, mut open: O, mut start: G, tx: &Sender<OwnConsole>, wakes: &Receiver<()>)
    where
        O: FnMut() -> Result<Box<dyn OpenConsole>, ApiError>,
        G: FnMut() -> Result<(), StartError>,
    {
        // The waiting status goes to the log once when it is first set and
        // each time it changes, not on every retry (T12e, item c): a wait
        // that lasts hours is otherwise silent.
        let mut last_wait_status: Option<NetworkFeedStatus> = None;
        // Why the last start did not work, while the VM stays stopped.
        let mut problem: Option<StartProblem> = None;
        loop {
            let wanted = {
                let mut state = lock(&self.handle.0);
                let wanted = std::mem::take(&mut state.start_wanted);
                if wanted {
                    // Dropped since the click: nothing is started for it.
                    if state.wake.is_none() {
                        return;
                    }
                    // The click's wake may still be queued; it must not cut
                    // short the sleep that shows a failure.
                    while wakes.try_recv().is_ok() {}
                }
                wanted
            };
            if wanted {
                problem = self.start_vm(&mut start);
                // A source dropped meanwhile opens nothing more.
                if lock(&self.handle.0).wake.is_none() {
                    return;
                }
                if let Some(problem) = &problem {
                    lock(&self.handle.0).status = Some(NetworkFeedStatus::VmStartable {
                        vm: self.vm.clone(),
                        problem: Some(problem.clone()),
                    });
                    if !self.sleep(wakes, START_PROBLEM_HOLD) {
                        return;
                    }
                    if lock(&self.handle.0).start_wanted {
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
                    let _ = tx.send(console);
                    return;
                }
                Err(error) => error,
            };
            hold.failed(&error);
            match after_open_failed(&error, may_be_ours(&self.vm)) {
                Next::Wait { status, delay } => {
                    let status = if status == NetworkFeedStatus::VmStopped {
                        NetworkFeedStatus::VmStartable {
                            vm: self.vm.clone(),
                            problem: problem.clone(),
                        }
                    } else {
                        problem = None;
                        status
                    };
                    {
                        let mut state = lock(&self.handle.0);
                        // A click that came during the opening keeps its
                        // "Starting" and is acted on at once, unless the
                        // opening found the VM not stopped after all.
                        if state.start_wanted {
                            if matches!(status, NetworkFeedStatus::VmStartable { .. }) {
                                continue;
                            }
                            state.start_wanted = false;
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
                        return;
                    }
                }
                Next::End(action) => {
                    let mut state = lock(&self.handle.0);
                    // No button stays for a thread that is gone.
                    state.status = None;
                    state.open_error = Some((error, action));
                    return;
                }
            }
        }
    }
}

/// The waiting status in plain words for the log. Nothing else goes in the
/// line: no password, no address — the VM name is enough to find it.
fn wait_words(status: &NetworkFeedStatus) -> &'static str {
    match status {
        NetworkFeedStatus::VmStopped | NetworkFeedStatus::VmStartable { .. } => {
            "the virtual machine is stopped"
        }
        NetworkFeedStatus::VmPaused => "the virtual machine is paused",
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
            no_start,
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

    /// The start of a source whose test asks for none.
    fn no_start() -> Result<(), StartError> {
        panic!("a VM was started that nobody asked to start");
    }

    fn startable(vm: &str, problem: Option<StartProblem>) -> NetworkFeedStatus {
        NetworkFeedStatus::VmStartable { vm: vm.to_string(), problem }
    }

    fn until(what: &str, ready: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !ready() {
            assert!(Instant::now() < deadline, "{what}");
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// A stopped VM whose start answers what the test sends.
    struct Stopped {
        provider: IncusProvider,
        starts: Arc<Mutex<u32>>,
        results: Sender<Result<(), StartError>>,
        running: Arc<Mutex<bool>>,
    }

    fn stopped(vm: &str, order: &Order) -> Stopped {
        let starts = Arc::new(Mutex::new(0));
        let running = Arc::new(Mutex::new(false));
        let (results, answers) = bounded::<Result<(), StartError>>(1);
        let consoles = Arc::clone(order);
        let (seen, asked) = (Arc::clone(&starts), Arc::clone(&running));
        let provider = IncusProvider::start_with(
            vm.to_string(),
            move || match *lock(&asked) {
                true => Ok(console(&consoles, &Arc::default())),
                false => Err(ApiError::Stopped),
            },
            move || {
                *lock(&seen) += 1;
                answers.recv_timeout(Duration::from_secs(5)).unwrap_or(Err(StartError::TimedOut))
            },
            screen(order, false),
            100,
        );
        let handle = provider.handle();
        until("never offered", || handle.status() == Some(startable(vm, None)));
        Stopped { provider, starts, results, running }
    }

    #[test]
    fn a_stopped_vm_is_never_started_unasked() {
        let vm = stopped("r/p/idle", &Order::default());
        thread::sleep(Duration::from_millis(200));
        // Asking for another VM does nothing either.
        vm.provider.handle().request_start("r/p/other");
        thread::sleep(Duration::from_millis(100));
        assert_eq!(*lock(&vm.starts), 0);
        assert_eq!(vm.provider.handle().status(), Some(startable("r/p/idle", None)));
    }

    #[test]
    fn two_asks_send_one_start_and_the_picture_follows() {
        let order = Order::default();
        let mut vm = stopped("r/p/twice", &order);
        let handle = vm.provider.handle();
        handle.request_start("r/p/twice");
        assert_eq!(handle.status(), Some(NetworkFeedStatus::VmStarting));
        handle.request_start("r/p/twice");
        until("never started", || *lock(&vm.starts) == 1);
        handle.request_start("r/p/twice");
        assert_eq!(handle.status(), Some(NetworkFeedStatus::VmStarting));
        *lock(&vm.running) = true;
        vm.results.send(Ok(())).expect("answer");
        next_frame(&mut vm.provider);
        assert_eq!(handle.status(), None);
        assert_eq!(*lock(&vm.starts), 1);
    }

    #[test]
    fn a_failed_start_says_why_and_offers_the_button_again() {
        for (number, error, problem) in [
            (1, StartError::Failed("no memory".into()), StartProblem::Failed("no memory".into())),
            (2, StartError::ServerGone, StartProblem::ServerGone),
            (3, StartError::TimedOut, StartProblem::TimedOut),
            (4, StartError::Refused, StartProblem::NotAllowed),
            (5, StartError::NotFound, StartProblem::NotFound),
        ] {
            let name = format!("r/p/fail{number}");
            let vm = stopped(&name, &Order::default());
            let handle = vm.provider.handle();
            handle.request_start(&name);
            vm.results.send(Err(error)).expect("answer");
            let shown = startable(&name, Some(problem.clone()));
            until("no reason shown", || handle.status() == Some(shown.clone()));
            // It stays while the VM stays stopped.
            thread::sleep(Duration::from_millis(250));
            assert_eq!(handle.status(), Some(shown.clone()), "{problem:?}");
            assert_eq!(shown.startable_vm().is_some(), problem.may_try_again(), "{problem:?}");

            // Only a new ask sends a new start, and only where one is offered.
            handle.request_start(&name);
            let wanted = if problem.may_try_again() { 2 } else { 1 };
            thread::sleep(Duration::from_millis(100));
            assert_eq!(*lock(&vm.starts), wanted, "{problem:?}");
        }
    }

    #[test]
    fn a_source_dropped_while_starting_opens_nothing_more() {
        let order = Order::default();
        let vm = stopped("r/p/gone", &order);
        vm.provider.handle().request_start("r/p/gone");
        until("never started", || *lock(&vm.starts) == 1);
        *lock(&vm.running) = true;
        let dropped = Instant::now();
        drop(vm.provider);
        assert!(dropped.elapsed() < Duration::from_millis(100), "the window would wait");
        vm.results.send(Ok(())).expect("answer");
        thread::sleep(Duration::from_millis(200));
        assert_eq!(*lock(&order), Vec::<&str>::new(), "a console was opened for a dropped source");
    }

    /// A VM whose second opening answers what the test sends, with a click
    /// made while that opening runs. Returns the starts sent.
    fn click_while_opening(vm: &str, answer: ApiError, then: impl FnOnce(&IncusHandle)) -> u32 {
        let order = Order::default();
        let (called_tx, called) = bounded(1);
        let (answers_tx, answers) = bounded::<ApiError>(1);
        let starts = Arc::new(Mutex::new(0));
        let seen = Arc::clone(&starts);
        let provider = IncusProvider::start_with(
            vm.to_string(),
            move || {
                let _ = called_tx.send(());
                Err(answers.recv_timeout(Duration::from_secs(5)).unwrap_or(ApiError::Stopped))
            },
            move || {
                *lock(&seen) += 1;
                Err(StartError::ServerGone)
            },
            screen(&order, false),
            100,
        );
        let handle = provider.handle();
        let next_call = || called.recv_timeout(Duration::from_secs(5)).expect("call");
        next_call();
        answers_tx.send(ApiError::Stopped).expect("answer");
        next_call();
        handle.request_start(vm);
        answers_tx.send(answer).expect("answer");
        then(&handle);
        let starts = *lock(&starts);
        starts
    }

    #[test]
    fn a_click_while_opening_starts_only_a_vm_still_stopped() {
        let starts = click_while_opening("r/p/during", ApiError::Stopped, |handle| {
            let shown = startable("r/p/during", Some(StartProblem::ServerGone));
            until("no reason shown", || handle.status() == Some(shown.clone()));
            // The click's wake does not cut the time the reason is shown.
            thread::sleep(Duration::from_millis(30));
            assert_eq!(handle.status(), Some(shown.clone()));
        });
        assert_eq!(starts, 1);
        for (vm, answer, status) in [
            ("r/p/paused", ApiError::Paused, NetworkFeedStatus::VmPaused),
            ("r/p/busy", ApiError::InUse, NetworkFeedStatus::ConsoleInUse),
        ] {
            let starts = click_while_opening(vm, answer, |handle| {
                until("not shown", || handle.status() == Some(status.clone()));
                thread::sleep(Duration::from_millis(100));
            });
            assert_eq!(starts, 0, "{vm}");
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
            || Err(StartError::ServerGone),
            screen(&order, false),
            100,
        );
        let handle = provider.handle();
        let shows = |status: NetworkFeedStatus| {
            until("not shown", || handle.status() == Some(status.clone()));
        };
        shows(startable("r/p/forget", None));
        handle.request_start("r/p/forget");
        shows(startable("r/p/forget", Some(StartProblem::ServerGone)));
        *lock(&paused) = true;
        shows(NetworkFeedStatus::VmPaused);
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
            no_start,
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
            no_start,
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
            no_start,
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
            no_start,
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
                no_start,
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
            no_start,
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
            no_start,
            screen(&order, false),
        );
        next_frame(&mut provider);
        drop(provider);
        assert_eq!(*lock(&order), ["screen", "console"]);
    }
}
