//! The session: opening, the answer limits and the teardown (plan task
//! 3d-2). Everything here runs on the `spice-glib` thread, reached with
//! [`crate::glib_thread::run`]; the caller holds only a [`SessionHandle`]
//! and dropping it ends the session.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use glib::object::ObjectExt as _;
use glib::ControlFlow;
use glib::Priority;
use glib::SourceId;
use remote_input::{ConnectionGuard, InputSlot, PointerMode, RemoteInput};
use tokio::sync::mpsc::Receiver;
use spice_client_glib::prelude::{Cast, ChannelExt, SocketExt};
use spice_client_glib::{
    Channel, ChannelEvent, CursorChannel, DisplayChannel, InputsChannel, MainChannel,
    PlaybackChannel, Session, SessionMigration,
};

use crate::events::{session_error, Context};
use crate::glib_thread::GlibThreadError;
use crate::input::{Call, InputSide, InputState, Translator};
use crate::pacing::Pace;
use crate::picture::{Monitor, Rect};
use crate::playback_signals::connect_playback;
use crate::playback_sound::{PlaybackSound, SoundSink};
use crate::screen::{Frame, Screen};
use crate::surface::{set_pointer_shape, with_primary};
use crate::target::{Endpoint, SocketSource, SpiceError, SpiceTarget};

/// The call the session ends with, once, on the `spice-glib` thread.
type OnEnd = Box<dyn FnOnce(SpiceError) + Send>;

/// The call that carries one frame out, on the `spice-glib` thread,
/// never after a close.
type OnFrame = Box<dyn Fn(Frame) + Send>;

/// The call that reports the session connected: the display channel
/// opened, on the `spice-glib` thread, once per session.
type OnConnected = Box<dyn Fn() + Send>;

/// How long the server may stay silent before the session ends.
///
/// `main` waits for the main channel to open, `display` for the display
/// channel after the main one. The library's own connect timeout is 10 s
/// and must win over the default here.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Limits {
    /// Until the main channel opens.
    pub main: Duration,
    /// Until the display channel opens after the main one.
    pub display: Duration,
    /// How long the first picture waits for the input (matrix I4).
    pub input: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            main: Duration::from_secs(15),
            display: Duration::from_secs(10),
            input: Duration::from_secs(2),
        }
    }
}

/// The caller's hold on one running session. Dropping it ends the
/// session: the drop only queues the teardown on the `spice-glib` thread
/// and returns at once — a session opened with input waits there for
/// its release flush, 300 ms at most (matrix R2).
pub(crate) struct SessionHandle {
    id: u64,
    /// True when the session was opened with input: its drop waits for
    /// the release flush before it returns.
    wait: bool,
}

impl Drop for SessionHandle {
    fn drop(&mut self) {
        let id = self.id;
        let (done_tx, done_rx) = mpsc::channel();
        // The thread may be gone by then; then there is nothing to end.
        if crate::glib_thread::run(move || close(id, done_tx)).is_err() {
            return;
        }
        if !self.wait {
            return;
        }
        // The result does not matter: the teardown was queued either
        // way, and the wait is bounded by the flush (matrix R2).
        let _ = done_rx.recv_timeout(Duration::from_millis(300));
    }
}

/// Where the ids of the sessions come from, taken in [`open`].
static NEXT_ID: AtomicU64 = AtomicU64::new(0);

/// One session's state, on the `spice-glib` thread only. The entry in
/// [`SESSIONS`] holds the only long-lived strong `Rc`: signal closures
/// and timers capture a weak reference or the id only, never an `Rc`,
/// the session or a channel, because the library emits signals inside
/// the calls made here.
struct Inner {
    id: u64,
    session: Session,
    host: String,
    password_given: bool,
    tls: bool,
    /// The session runs on a local Unix socket (plan task 3).
    local: bool,
    /// The ready sockets of [`Endpoint::Sockets`] (task B4); `None`
    /// otherwise. Each channel gets its socket through the open-fd
    /// signal, at most one per channel.
    sockets: Option<SocketSource>,
    /// The channels that asked for a ready socket and got none (task B4).
    /// Nothing runs for them, so the teardown does not wait for them.
    refused: RefCell<Vec<Channel>>,
    limits: Limits,
    closed: Cell<bool>,
    main_open: Cell<bool>,
    display_open: Cell<bool>,
    /// Set by every channel event, even after close: the teardown reads
    /// it to see whether a call into the library was still answered.
    event_seen: Cell<bool>,
    /// The pointer channel's one warning was given (plan C6).
    cursor_warned: Cell<bool>,
    /// The playback channel's one warning was given (task A3, row S5).
    sound_warned: Cell<bool>,
    channels: RefCell<Vec<Channel>>,
    timer: RefCell<Option<SourceId>>,
    /// The one pace timer and the instant it was armed for (plan P5);
    /// `None` while no timer runs.
    pace: RefCell<Option<(Instant, SourceId)>>,
    /// The hold on the first picture until the input works (matrix
    /// I4); `None` while no timer runs.
    input_timer: RefCell<Option<SourceId>>,
    /// The picture, pointer and pacing of this session (plan 3e-1).
    screen: RefCell<Screen>,
    /// The input of this session; `None` keeps it view-only (story 10.5).
    input: Option<InputSide>,
    /// The sound of this session; `None` keeps it silent (task A3).
    sound: Option<Rc<RefCell<PlaybackSound>>>,
    on_frame: OnFrame,
    on_connected: OnConnected,
    on_end: RefCell<Option<OnEnd>>,
}

thread_local! {
    /// The running sessions, keyed by id; only the `spice-glib` thread
    /// touches this. Never hold a borrow of it, or of a `RefCell` in
    /// `Inner`, across a call into the library: clone the `Rc` or the
    /// `Vec` out first.
    static SESSIONS: RefCell<HashMap<u64, Rc<Inner>>> = RefCell::new(HashMap::new());
}

/// Start one session and return its handle. `ca` holds the CA bytes the
/// caller read from the target's `ca_file`; `input` is the input slot,
/// its connection number and its guard (story 10.5) — `None` keeps the
/// session view-only; `sound` is the sound sink (task A3) — `None` keeps
/// the session silent and `enable-audio` false; `on_frame` runs on the
/// `spice-glib` thread for every frame that goes out, never after a
/// close; `on_connected` runs once on the `spice-glib` thread when the
/// display channel opens; `on_end` runs at most once, on the `spice-glib`
/// thread, when the session ends by itself — never after the handle was
/// dropped.
// The sound sink is one more argument on the way to the GLib thread; the
// argument count is the price of keeping every call on this thread.
#[allow(clippy::too_many_arguments)]
pub(crate) fn open(
    target: SpiceTarget,
    ca: Option<Vec<u8>>,
    limits: Limits,
    input: Option<(Arc<InputSlot>, u64, ConnectionGuard)>,
    sound: Option<SoundSink>,
    on_frame: impl Fn(Frame) + Send + 'static,
    on_connected: impl Fn() + Send + 'static,
    on_end: impl FnOnce(SpiceError) + Send + 'static,
) -> Result<SessionHandle, GlibThreadError> {
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let wait = input.is_some();
    crate::glib_thread::run(move || {
        start_session(
            id,
            target,
            ca,
            limits,
            input,
            sound,
            Box::new(on_frame),
            Box::new(on_connected),
            Box::new(on_end),
        );
    })?;
    Ok(SessionHandle { id, wait })
}

/// The start, on the `spice-glib` thread: set the session up, put it in
/// [`SESSIONS`], connect the signals, arm the first limit, then connect.
// The session setup takes the input alongside the three callbacks; the
// argument count is the price of keeping every call on this thread.
#[allow(clippy::too_many_arguments)]
fn start_session(
    id: u64,
    target: SpiceTarget,
    ca: Option<Vec<u8>>,
    limits: Limits,
    input: Option<(Arc<InputSlot>, u64, ConnectionGuard)>,
    sound: Option<SoundSink>,
    on_frame: OnFrame,
    on_connected: OnConnected,
    on_end: OnEnd,
) {
    let host = target.host.clone();
    let session = Session::new();
    let local = matches!(target.endpoint, Endpoint::Unix(_) | Endpoint::Sockets(_));
    let tls = target.tls_port().is_some();
    let sockets = match &target.endpoint {
        Endpoint::Sockets(source) => Some(source.clone()),
        _ => None,
    };
    match &target.endpoint {
        Endpoint::Sockets(_) => {
            // Ready sockets carry every channel; only the empty proxy
            // is set, so the environment's SPICE_PROXY is not applied
            // (task B4).
            session.set_proxy(Some(""));
        }
        Endpoint::Unix(path) => {
            // A local socket carries every channel: no host, port, TLS
            // port or secure channels, and an empty proxy so the
            // environment's SPICE_PROXY is not applied (plan task 3).
            // The path is valid UTF-8: the target's check said so.
            session.set_unix_path(Some(&path.to_string_lossy()));
            session.set_proxy(Some(""));
        }
        Endpoint::Tcp { .. } => {
            session.set_host(Some(&host));
            if let Some(port) = target.tls_port() {
                // With TLS every channel goes through it; the plain
                // port stays unset then (plan Decisions).
                session.set_tls_port(Some(&port.to_string()));
                session.set_secure_channels(&["all"]);
            } else if let Some(port) = target.port() {
                session.set_port(Some(&port.to_string()));
            }
        }
    }
    let password_given = target.password.as_ref().is_some_and(|p| !p.expose().is_empty());
    if let Some(password) = &target.password {
        session.set_password(Some(password.expose()));
    }
    if let Some(bytes) = &ca {
        session.set_ca(Some(&glib::ByteArray::from(bytes)));
    }
    // Build the sound on this thread (the GLib thread); `None` keeps the
    // session silent and `enable-audio` false (task A3, rows S1/S2).
    let sound = sound
        .map(|sink| Rc::new(RefCell::new(PlaybackSound::new(sink))));
    session.set_enable_audio(sound.is_some());
    session.set_enable_usbredir(false);
    session.set_enable_smartcard(false);
    session.set_gl_scanout(false);

    // The inputs live on this thread only: the channel is a GObject.
    let input = input.map(|(slot, gen, guard)| InputSide {
        slot: Arc::clone(&slot),
        gen,
        guard: RefCell::new(Some(guard)),
        translator: RefCell::new(Translator::new(Arc::clone(&slot), gen)),
        channel: RefCell::new(None),
        state: Cell::new(InputState::Waiting),
    });

    let inner = Rc::new(Inner {
        id,
        session,
        host,
        password_given,
        tls,
        local,
        sockets,
        refused: RefCell::new(Vec::new()),
        limits,
        closed: Cell::new(false),
        main_open: Cell::new(false),
        display_open: Cell::new(false),
        event_seen: Cell::new(false),
        cursor_warned: Cell::new(false),
        sound_warned: Cell::new(false),
        channels: RefCell::new(Vec::new()),
        timer: RefCell::new(None),
        pace: RefCell::new(None),
        input_timer: RefCell::new(None),
        screen: RefCell::new(Screen::new(target.max_fps)),
        input,
        sound,
        on_frame,
        on_connected,
        on_end: RefCell::new(Some(on_end)),
    });
    SESSIONS.with(|sessions| sessions.borrow_mut().insert(id, Rc::clone(&inner)));

    let weak = Rc::downgrade(&inner);
    let migration_weak = weak.clone();
    inner.session.connect_channel_new(move |_, channel| {
        if let Some(inner) = weak.upgrade() {
            new_channel(&inner, channel);
        }
    });
    inner.session.connect_migration_state_notify(move |session| {
        if session.migration_state() != SessionMigration::None {
            if let Some(inner) = migration_weak.upgrade() {
                end(&inner, SpiceError::ConnectionLost { host: inner.host.clone() });
            }
        }
    });

    arm_timer(&inner, limits.main, "no answer from a SPICE server");
    // Ready sockets: the library asks for each channel's socket through
    // the open-fd signal, and the session starts with `-1`; everything
    // else connects the way it did.
    let started = if inner.sockets.is_some() {
        inner.session.open_fd(-1)
    } else {
        inner.session.connect()
    };
    if !started {
        end(
            &inner,
            SpiceError::Protocol("the SPICE session could not start".to_string()),
        );
    }
}

/// Answers one channel's open-fd request with a ready socket (task B4).
///
/// `tls` says the server asked for encryption and `used` says this
/// channel already got its one socket. Every other answer than a socket
/// ends the session, and the teardown then does not wait for the channel.
fn give_socket(inner: &Rc<Inner>, channel: &Channel, tls: bool, used: &Cell<bool>) {
    let refusal = if inner.closed.get() {
        // The end is on its way already.
        "the session has ended"
    } else if tls {
        "the server requires encryption, which this connection cannot carry"
    } else if used.replace(true) {
        "a channel wanted a second connection"
    } else {
        match inner.sockets.as_ref().and_then(SocketSource::take) {
            None => "no local connection was ready",
            Some(stream) => {
                if hand_over(channel, stream) {
                    return;
                }
                "the local connection was not accepted"
            }
        }
    };
    inner.refused.borrow_mut().push(channel.clone());
    end(inner, SpiceError::Protocol(refusal.to_string()));
}

/// Hands one connected socket to the channel and answers whether the
/// library took it. When it did, the library closes the socket, so the
/// stream gives up its claim on it; when it did not, dropping the
/// stream closes the socket once (task B4, case C4).
fn hand_over(channel: &Channel, stream: std::net::TcpStream) -> bool {
    #[cfg(unix)]
    {
        use std::os::fd::{AsRawFd, IntoRawFd};
        let number = stream.as_raw_fd();
        if ChannelExt::open_fd(channel, number) {
            // The library owns the socket now.
            let _ = stream.into_raw_fd();
            true
        } else {
            false
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::{AsRawSocket, IntoRawSocket};
        let number = match i32::try_from(stream.as_raw_socket()) {
            Ok(number) => number,
            // The number does not fit the library's `int`: the socket
            // is closed once, by the drop below (case C4).
            Err(_) => return false,
        };
        if ChannelExt::open_fd(channel, number) {
            // The library owns the socket now.
            let _ = stream.into_raw_socket();
            true
        } else {
            false
        }
    }
}

/// The `channel-new` handler: keep the main channel and display and
/// cursor channel 0, connect the events of the kept ones, and ignore
/// every other channel without connecting it.
fn new_channel(inner: &Rc<Inner>, channel: &Channel) {
    if inner.closed.get() {
        return;
    }
    let id = ChannelExt::channel_id(channel);
    let keep = channel.is::<MainChannel>()
        || (channel.is::<DisplayChannel>() && id == 0)
        || (channel.is::<CursorChannel>() && id == 0)
        || (inner.input.is_some() && channel.is::<InputsChannel>() && id == 0)
        || (inner.sound.is_some() && channel.is::<PlaybackChannel>() && id == 0);
    if !keep {
        return;
    }
    // A server can announce the same channel any number of times.
    let known = inner.channels.borrow().iter().any(|c| c.type_() == channel.type_());
    if known {
        return;
    }
    inner.channels.borrow_mut().push(channel.clone());
    let weak = Rc::downgrade(inner);
    if let Some(main) = channel.downcast_ref::<MainChannel>() {
        refuse_migration(&weak, main);
        if inner.input.is_some() {
            connect_mouse_mode(&weak, main);
        }
    }
    if let Some(display) = channel.downcast_ref::<DisplayChannel>() {
        connect_display(&weak, display);
    }
    if let Some(cursor) = channel.downcast_ref::<CursorChannel>() {
        connect_cursor(&weak, cursor);
    }
    if let Some(inputs) = channel.downcast_ref::<InputsChannel>() {
        if let Some(input) = inner.input.as_ref() {
            // Kept for [`apply`]; the events come through `channel_event`.
            *input.channel.borrow_mut() = Some(inputs.clone());
        }
    }
    if let Some(playback) = channel.downcast_ref::<PlaybackChannel>() {
        if let Some(sound) = inner.sound.as_ref() {
            // Connect the sound signals BEFORE the library connects the
            // channel: spice-gtk's own audio only skips a channel that is
            // already connecting (task A3, row S1).
            connect_playback(playback, Rc::clone(sound));
        }
    }
    ChannelExt::connect_channel_event(channel, move |channel, event| {
        if let Some(inner) = weak.upgrade() {
            channel_event(&inner, channel, event);
        }
    });
    if inner.sockets.is_some() {
        // Ready sockets (task B4): the handler below answers the
        // channel's open-fd request. It is connected before the channel
        // connects, so it is ready when the session's start asks for
        // the main channel's socket; `used` belongs to this channel and
        // stops a second request from taking another socket.
        let socket_weak = Rc::downgrade(inner);
        let used = Cell::new(false);
        ChannelExt::connect_open_fd(channel, move |channel, tls| {
            if let Some(inner) = socket_weak.upgrade() {
                give_socket(&inner, channel, tls != 0, &used);
            }
        });
    }
    if !channel.is::<MainChannel>() {
        // The session connects the main channel itself.
        if channel.is::<InputsChannel>() {
            // Read-only blocks the library's lock-state send while the
            // channel connects; the Opened idle clears it again (plan 4b).
            inner.session.set_read_only(true);
        }
        ChannelExt::connect(channel);
        // Directly after the connect: turn audio off so spice-gtk does
        // not create a record channel (task A3, row S1). A record channel
        // is never kept or connected.
        if channel.is::<PlaybackChannel>() {
            inner.session.set_enable_audio(false);
        }
    }
}

/// End the session when the server wants to move it to another host.
///
/// The library makes a second session for that host, with our password and
/// without our "TLS only", and connects it right after this signal. Without
/// ports that connection is never made. This runs after a close too: the
/// main channel cannot end before the attempt has.
fn refuse_migration(weak: &Weak<Inner>, main: &MainChannel) {
    let weak = weak.clone();
    main.connect_migration_started(move |_, target| {
        if let Some(target) = target.downcast_ref::<Session>() {
            target.set_password(None);
            target.set_port(None);
            target.set_tls_port(None);
        }
        if let Some(inner) = weak.upgrade() {
            log::warn!("the SPICE server wanted to move the session to another host; it is ended");
            end(&inner, SpiceError::ConnectionLost { host: inner.host.clone() });
        }
    });
}

/// Connect the display signals of the kept display channel (plan P1,
/// P9, P12): the primary create and destroy, the mark, the invalidate
/// rectangles and the monitor layout. Every closure holds only a weak
/// reference, upgrades it and returns when the session is closed; an
/// `Err` from the screen ends the session.
fn connect_display(weak: &Weak<Inner>, display: &DisplayChannel) {
    let create_weak = weak.clone();
    display.connect_display_primary_create(move |display| {
        let Some(inner) = create_weak.upgrade() else {
            return;
        };
        if inner.closed.get() {
            return;
        }
        // The monitors are a library call: they go first, never under
        // the screen borrow.
        let monitors = monitors(display);
        match with_primary(display, |result| match result {
            Ok(surface) => inner
                .screen
                .borrow_mut()
                .created(Instant::now(), &surface, &monitors),
            Err(error) => Err(error),
        }) {
            Some(Ok(())) => pump(&inner),
            Some(Err(error)) => end(&inner, error),
            // No primary: nothing to do.
            None => {}
        }
        // A picture that arrives after the inputs opened is the last
        // thing the slot waits for (story 10.5, task 4b).
        try_go_online(&inner);
    });
    let destroy_weak = weak.clone();
    display.connect_display_primary_destroy(move |_| {
        let Some(inner) = destroy_weak.upgrade() else {
            return;
        };
        if inner.closed.get() {
            return;
        }
        inner.screen.borrow_mut().destroyed();
        pump(&inner);
    });
    let mark_weak = weak.clone();
    display.connect_display_mark(move |_, mark| {
        let Some(inner) = mark_weak.upgrade() else {
            return;
        };
        if inner.closed.get() {
            return;
        }
        inner.screen.borrow_mut().marked(mark != 0);
        pump(&inner);
    });
    let invalidate_weak = weak.clone();
    display.connect_display_invalidate(move |display, x, y, width, height| {
        let Some(inner) = invalidate_weak.upgrade() else {
            return;
        };
        if inner.closed.get() {
            return;
        }
        match with_primary(display, |result| match result {
            Ok(surface) => inner.screen.borrow_mut().invalidated(
                Rect {
                    x,
                    y,
                    width,
                    height,
                },
                &surface,
            ),
            Err(error) => Err(error),
        }) {
            Some(Ok(())) => pump(&inner),
            Some(Err(error)) => end(&inner, error),
            None => {}
        }
    });
    let monitors_weak = weak.clone();
    display.connect_monitors_notify(move |display| {
        let Some(inner) = monitors_weak.upgrade() else {
            return;
        };
        if inner.closed.get() {
            return;
        }
        let monitors = monitors(display);
        inner.screen.borrow_mut().monitors(&monitors);
        pump(&inner);
    });
}

/// Connect the cursor signals of the kept cursor channel (plan C1,
/// C2, C4-C6): the shape, the move, the hide and the reset. Every
/// closure holds only a weak reference, upgrades it and returns when
/// the session is closed; the screen changes in one short statement
/// and the pump runs only after the borrow is gone.
fn connect_cursor(weak: &Weak<Inner>, cursor: &CursorChannel) {
    let notify_weak = weak.clone();
    cursor.connect_cursor_notify(move |cursor| {
        let Some(inner) = notify_weak.upgrade() else {
            return;
        };
        if inner.closed.get() {
            return;
        }
        // The shape is a library call: it goes first, never under the
        // screen borrow.
        let Some(shape) = cursor.cursor() else {
            return;
        };
        // `change_pointer` does not return the answer, so a local
        // records it.
        let mut accepted = false;
        inner.screen.borrow_mut().change_pointer(|pointer| {
            accepted = set_pointer_shape(pointer, &shape);
            accepted
        });
        if !accepted {
            // Plan C5: a refused shape is ignored with one debug line.
            log::debug!("the cursor shape was refused");
            return;
        }
        pump(&inner);
    });
    let move_weak = weak.clone();
    cursor.connect_cursor_move(move |_, x, y| {
        let Some(inner) = move_weak.upgrade() else {
            return;
        };
        if inner.closed.get() {
            return;
        }
        // M4 (story 10.5, task 4c): with the input online in client
        // mouse mode the pointer is drawn where the user's own pointer
        // is — the position calls place. The server then sends a move
        // only to show a hidden pointer again, so its position is
        // ignored. In server mode and in a view-only session the move
        // is drawn as before (M5); shape, hide and reset are unaffected.
        if let Some(input) = inner.input.as_ref() {
            if input.state.get() == InputState::Online {
                if let Some(main) = find_main_channel(&inner) {
                    if main.mouse_mode() == MOUSE_MODE_CLIENT {
                        inner.screen.borrow_mut().show_pointer();
                        pump(&inner);
                        return;
                    }
                }
            }
        }
        inner.screen.borrow_mut().move_pointer(x, y);
        pump(&inner);
    });
    let hide_weak = weak.clone();
    cursor.connect_cursor_hide(move |_| {
        let Some(inner) = hide_weak.upgrade() else {
            return;
        };
        if inner.closed.get() {
            return;
        }
        inner.screen.borrow_mut().hide_pointer();
        pump(&inner);
    });
    let reset_weak = weak.clone();
    cursor.connect_cursor_reset(move |_| {
        let Some(inner) = reset_weak.upgrade() else {
            return;
        };
        if inner.closed.get() {
            return;
        }
        inner.screen.borrow_mut().hide_pointer();
        pump(&inner);
    });
}

/// The monitors of `display` in the picture's own type. An entry whose
/// coordinates or sizes do not fit `u32` is left out.
fn monitors(display: &DisplayChannel) -> Vec<Monitor> {
    let Some(configs) = display.monitors() else {
        return Vec::new();
    };
    configs
        .iter()
        .filter_map(|config| {
            let (x, y, width, height) = config.geometry();
            Some(Monitor {
                id: config.id(),
                surface_id: config.surface_id(),
                x: u32::try_from(x).ok()?,
                y: u32::try_from(y).ok()?,
                width: u32::try_from(width).ok()?,
                height: u32::try_from(height).ok()?,
            })
        })
        .collect()
}

/// What the pacing says after a display event (plan P5, P6): a frame
/// goes out when one is owed, the one pace timer runs while a frame
/// waits, and no timer runs when the screen is idle.
fn pump(inner: &Rc<Inner>) {
    if inner.closed.get() {
        return;
    }
    // Matrix I4 (story 10.5, task 4b-2): the first picture waits until
    // the input works — the slot online, the inputs failed, or
    // `limits.input` passed. A view-only session is never held.
    if let Some(input) = inner.input.as_ref() {
        if matches!(input.state.get(), InputState::Waiting | InputState::Opened)
            && inner.screen.borrow().shown().is_some()
        {
            if inner.input_timer.borrow().is_none() {
                arm_input_timer(inner);
            }
            return;
        }
    }
    let now = Instant::now();
    let pace = inner.screen.borrow_mut().next(now);
    match pace {
        Pace::Idle => cancel_pace_timer(inner),
        Pace::Wait(at) => {
            let running = inner.pace.borrow().as_ref().map(|(instant, _)| *instant);
            if running == Some(at) {
                // The timer for this instant already runs.
                return;
            }
            cancel_pace_timer(inner);
            arm_pace_timer(inner, at, now);
        }
        Pace::Send => {
            cancel_pace_timer(inner);
            let frame = inner.screen.borrow_mut().take_frame(now);
            if let Some(frame) = frame {
                (inner.on_frame)(frame);
            }
        }
    }
}

/// Put the one pace timer for `at` in place: it fires after the time
/// left, rounded up to whole milliseconds, and pumps the screen then.
fn arm_pace_timer(inner: &Rc<Inner>, at: Instant, now: Instant) {
    let millis = at
        .saturating_duration_since(now)
        .as_nanos()
        .div_ceil(1_000_000);
    let delay = Duration::from_millis(u64::try_from(millis).unwrap_or(u64::MAX));
    let weak = Rc::downgrade(inner);
    let source = glib::timeout_add_local_once(delay, move || {
        // A fired timer clears its own slot first, because removing a
        // finished source aborts; a slot a newer timer took is left
        // alone.
        if let Some(inner) = weak.upgrade() {
            let mine = inner
                .pace
                .borrow()
                .as_ref()
                .is_some_and(|(instant, _)| *instant == at);
            if mine {
                *inner.pace.borrow_mut() = None;
            }
            pump(&inner);
        }
    });
    *inner.pace.borrow_mut() = Some((at, source));
}

/// Take the running pace timer out and cancel it. A slot already
/// cleared by a fired timer is left alone.
fn cancel_pace_timer(inner: &Rc<Inner>) {
    let source = inner.pace.borrow_mut().take();
    if let Some((_, source)) = source {
        source.remove();
    }
}

/// Hold the first picture until the input works, at most
/// `limits.input` (matrix I4): when the timer fires the inputs go
/// off, and the picture goes out with them.
fn arm_input_timer(inner: &Rc<Inner>) {
    let weak = Rc::downgrade(inner);
    let after = inner.limits.input;
    let source = glib::timeout_add_local_once(after, move || {
        // A fired timer clears its own slot first, because removing a
        // finished source aborts.
        if let Some(inner) = weak.upgrade() {
            *inner.input_timer.borrow_mut() = None;
            let state = inner.input.as_ref().map(|input| input.state.get());
            if !matches!(state, Some(InputState::Online) | Some(InputState::Off)) {
                // `input_off` ends with the pump that lets the first
                // picture out (matrix I4).
                input_off(&inner, "the server did not get ready for input in time");
            }
        }
    });
    *inner.input_timer.borrow_mut() = Some(source);
}

/// Take the running hold timer out and cancel it. A slot already
/// cleared by a fired timer is left alone.
fn cancel_input_timer(inner: &Rc<Inner>) {
    let source = inner.input_timer.borrow_mut().take();
    if let Some(source) = source {
        source.remove();
    }
}

/// The SPICE mouse mode the server reports pointer moves in; only this
/// mode makes the server report moves with a tablet too (plan C1).
const MOUSE_MODE_SERVER: i32 = 1;

/// The SPICE mouse mode the client sends absolute positions in (plan
/// 4b): the slot takes them then.
const MOUSE_MODE_CLIENT: i32 = 2;

/// The `channel-event` handler of a kept channel (plan rows L3, L4,
/// P12, C1): the Opened events drive the answer limits, the cursor
/// channel never ends the session, and every other event goes through
/// [`session_error`].
fn channel_event(inner: &Rc<Inner>, channel: &Channel, event: ChannelEvent) {
    inner.event_seen.set(true);
    if inner.closed.get() {
        return;
    }
    if event == ChannelEvent::Opened {
        if channel.is::<MainChannel>() {
            inner.main_open.set(true);
            if !inner.display_open.get() {
                arm_timer(inner, inner.limits.display, "the server opened no display");
            }
            // Ask for the server mouse mode: only in this mode the
            // server reports pointer moves (plan C1). With an input
            // slot the library asks for client mode by itself. No
            // borrow is held during this call.
            if inner.input.is_none() {
                if let Some(main) = channel.downcast_ref::<MainChannel>() {
                    main.request_mouse_mode(MOUSE_MODE_SERVER);
                }
            }
        } else if channel.is::<DisplayChannel>() {
            inner.display_open.set(true);
            // The capture thread learns the session connected here.
            // No borrow is held during this call.
            (inner.on_connected)();
            cancel_timer(inner);
            log::debug!("the display channel is open");
            // When the display opens and sound is present but no playback
            // channel arrived, turn audio off via an idle (task A3, row S3).
            // This covers a server without a playback channel. By the time
            // the display opens, all channels of the list exist. The idle
            // captures only a weak reference, as the other closures do.
            if inner.sound.is_some()
                && !inner
                    .channels
                    .borrow()
                    .iter()
                    .any(|c| c.is::<PlaybackChannel>())
            {
                let weak = Rc::downgrade(inner);
                glib::idle_add_local_once(move || {
                    if let Some(inner) = weak.upgrade() {
                        inner.session.set_enable_audio(false);
                    }
                });
            }
        } else if channel.is::<InputsChannel>() {
            inputs_opened_later(inner);
        }
        return;
    }
    if channel.is::<InputsChannel>() {
        // The inputs channel never ends the session: it goes offline on
        // its own, and the picture goes on (story 10.5, task 4b).
        match event {
            ChannelEvent::Closed
            | ChannelEvent::ErrorConnect
            | ChannelEvent::ErrorTls
            | ChannelEvent::ErrorLink
            | ChannelEvent::ErrorAuth
            | ChannelEvent::ErrorIo => {
                // Read-only would block the mouse mode request below.
                inner.session.set_read_only(false);
                if inner.input.as_ref().is_some_and(|i| i.state.get() == InputState::Off) {
                    // The input went off before this channel failed: that
                    // request was blocked until now.
                    if let Some(main) = find_main_channel(inner) {
                        main.request_mouse_mode(MOUSE_MODE_SERVER);
                    }
                }
                input_off(inner, &format!("the inputs channel reported {event:?}"));
            }
            _ => {}
        }
        return;
    }
    if channel.is::<CursorChannel>() {
        // The picture goes on without a pointer; one warn line is all.
        if matches!(
            event,
            ChannelEvent::Closed
                | ChannelEvent::ErrorConnect
                | ChannelEvent::ErrorTls
                | ChannelEvent::ErrorLink
                | ChannelEvent::ErrorAuth
                | ChannelEvent::ErrorIo
        ) && !inner.cursor_warned.replace(true)
        {
            log::warn!("the cursor channel reported {event:?}; the picture goes on without a pointer");
        }
        return;
    }
    if channel.is::<PlaybackChannel>() {
        // The picture goes on without sound (task A3, row S5): every
        // error and Closed event closes the sound — `close` is idempotent,
        // so the sink gets exactly one Stop — and one warn line is all.
        if matches!(
            event,
            ChannelEvent::Closed
                | ChannelEvent::ErrorConnect
                | ChannelEvent::ErrorTls
                | ChannelEvent::ErrorLink
                | ChannelEvent::ErrorAuth
                | ChannelEvent::ErrorIo
        ) {
            if let Some(sound) = inner.sound.as_ref() {
                if let Ok(mut sound) = sound.try_borrow_mut() {
                    sound.close();
                }
            }
            if !inner.sound_warned.replace(true) {
                log::warn!("the playback channel reported {event:?}; the picture goes on without sound");
            }
        }
        return;
    }
    let context = Context {
        host: &inner.host,
        was_open: inner.main_open.get(),
        password_given: inner.password_given,
        tls: inner.tls,
        local: inner.local,
        reason: ChannelExt::error(channel).map(|error| error.message().to_string()),
    };
    if let Some(error) = session_error(event, context) {
        end(inner, error);
    }
}

/// The slot pointer mode of a reported mouse mode; `None` for a mode
/// that is neither server (1) nor client (2) (story 10.5, task 4b).
fn pointer_mode_of(mode: i32) -> Option<PointerMode> {
    match mode {
        MOUSE_MODE_CLIENT => Some(PointerMode::Absolute),
        MOUSE_MODE_SERVER => Some(PointerMode::Relative),
        _ => None,
    }
}

/// The main channel of the session, cloned out of [`Inner::channels`],
/// so no borrow is held during the calls made with it.
fn find_main_channel(inner: &Rc<Inner>) -> Option<MainChannel> {
    inner
        .channels
        .borrow()
        .iter()
        .find_map(|c| c.downcast_ref::<MainChannel>())
        .cloned()
}

/// The inputs channel opened: an idle runs after the handler, because
/// the library calls must not run inside the signal handler (story
/// 10.5, task 4b).
fn inputs_opened_later(inner: &Rc<Inner>) {
    let weak = Rc::downgrade(inner);
    glib::idle_add_local_once(move || {
        let Some(inner) = weak.upgrade() else {
            return;
        };
        if inner.closed.get() {
            return;
        }
        inputs_opened(&inner);
    });
}

/// What the inputs-opened idle does: read-only is cleared, client mouse
/// mode is asked for, the state moves to `Opened`, and the slot comes
/// online when the rest is ready too (story 10.5, task 4b).
fn inputs_opened(inner: &Rc<Inner>) {
    let Some(input) = inner.input.as_ref() else {
        return;
    };
    // No borrow is held during any of these library calls.
    inner.session.set_read_only(false);
    if input.state.get() != InputState::Waiting {
        // The inputs went off before the idle ran, and the mouse mode
        // request of `input_off` was blocked by read-only until now.
        if let Some(main) = find_main_channel(inner) {
            main.request_mouse_mode(MOUSE_MODE_SERVER);
        }
        return;
    }
    if let Some(main) = find_main_channel(inner) {
        main.request_mouse_mode(MOUSE_MODE_CLIENT);
    }
    input.state.set(InputState::Opened);
    try_go_online(inner);
}

/// Bring the slot online when everything is ready (story 10.5, task
/// 4b): the inputs channel opened, the server reports a mouse mode and
/// the screen has a picture. Called from the inputs-opened idle, the
/// primary create and the mouse-mode notify; it does nothing else.
fn try_go_online(inner: &Rc<Inner>) {
    let Some(input) = inner.input.as_ref() else {
        return;
    };
    if inner.closed.get() || input.state.get() != InputState::Opened {
        return;
    }
    let Some(main) = find_main_channel(inner) else {
        return;
    };
    // No borrow is held during any of these calls.
    let Some(mode) = pointer_mode_of(main.mouse_mode()) else {
        return;
    };
    let Some(shown) = inner.screen.borrow().shown() else {
        return;
    };
    input.slot.set_pointer_mode(input.gen, mode);
    let calls = input.translator.borrow_mut().start(mode, shown);
    apply(inner, &calls);
    match input.slot.go_online(input.gen) {
        None => input_off(inner, "the input generation is stale"),
        Some(rx) => {
            input.state.set(InputState::Online);
            log::debug!("the SPICE input is online");
            // The drain task takes the receiver from here on (4b-1b).
            drain_inputs(rx, Arc::clone(&input.slot), input.gen, Rc::downgrade(inner));
            // The hold on the first picture is over; it goes out now
            // (matrix I4, story 10.5, task 4b-2).
            cancel_input_timer(inner);
            pump(inner);
        }
    }
}

/// The shown area while there is no picture: positions in it are ignored.
const NO_AREA: Rect = Rect { x: 0, y: 0, width: 0, height: 0 };

/// The drain task (story 10.5, task 4b-1b): every message the slot
/// carries goes through the translator to the inputs channel, until
/// the slot ends — its sender drops, so `recv` ends by itself — or
/// the session closes. The future holds the receiver, the slot's arc
/// and the generation, and a weak session reference; it upgrades that
/// to an `Rc` only inside one step and never holds it across an await.
fn drain_inputs(
    mut rx: Receiver<RemoteInput>,
    slot: Arc<InputSlot>,
    gen: u64,
    weak: Weak<Inner>,
) {
    glib::spawn_future_local(async move {
        while let Some(first) = rx.recv().await {
            let mut batch = vec![first];
            while let Ok(msg) = rx.try_recv() {
                batch.push(msg);
            }
            // Always, before anything else: without the note the
            // slot's queue never drains and the window's pointer moves
            // are refused for good once it is above half full (plan P8).
            slot.note_received(gen, batch.len());
            let Some(inner) = weak.upgrade() else {
                break;
            };
            if inner.closed.get() {
                break;
            }
            let Some(input) = inner.input.as_ref() else {
                break;
            };
            if input.state.get() != InputState::Online {
                break;
            }
            // No borrow is held during a call into the library. A batch is
            // never skipped, or a key release in it would be lost: without
            // a mouse mode the last one counts, and without a picture (the
            // guest changes its resolution) the empty area ignores moves.
            let mode = find_main_channel(&inner)
                .and_then(|main| pointer_mode_of(main.mouse_mode()))
                .unwrap_or_else(|| slot.pointer_mode());
            let shown = inner.screen.borrow().shown().unwrap_or(NO_AREA);
            let calls = input.translator.borrow_mut().translate(batch, mode, shown);
            apply(&inner, &calls);
        }
    });
}

/// One [`InputsChannel`] call for every [`Call`] (story 10.5, task 4b).
/// The channel is cloned out first: no borrow is held during a call
/// into the library.
fn apply(inner: &Rc<Inner>, calls: &[Call]) {
    let Some(input) = inner.input.as_ref() else {
        return;
    };
    let Some(channel) = input.channel.borrow().clone() else {
        return;
    };
    let mut placed = false;
    for call in calls {
        match *call {
            Call::KeyPress(code) => channel.key_press(code),
            Call::KeyRelease(code) => channel.key_release(code),
            Call::Position { x, y, mask } => {
                // No borrow is held during the library call. The
                // pointer is drawn where the user's own pointer is
                // (M4, story 10.5 task 4c); a hidden one stays hidden.
                channel.position(x, y, 0, mask as i32);
                inner.screen.borrow_mut().place_pointer(x, y);
                placed = true;
            }
            Call::Motion { dx, dy, mask } => channel.motion(dx, dy, mask as i32),
            Call::ButtonPress { button, mask } => channel.button_press(button, mask as i32),
            Call::ButtonRelease { button, mask } => channel.button_release(button, mask as i32),
        }
    }
    // The whole list pumps once when a position went out, so the frame
    // with the pointer at it goes out (M4).
    if placed {
        pump(inner);
    }
}

/// The inputs are off for the rest of the session (story 10.5, task
/// 4b): the guard ends the slot, one warn line, and the server mouse
/// mode comes back so the pointer is still shown right. Once only.
fn input_off(inner: &Rc<Inner>, reason: &str) {
    let Some(input) = inner.input.as_ref() else {
        return;
    };
    if input.state.get() == InputState::Off {
        return;
    }
    input.state.set(InputState::Off);
    // Taken and dropped: the slot refuses input as offline from now on.
    *input.guard.borrow_mut() = None;
    log::warn!("SPICE keyboard and mouse are off: {reason}; the picture goes on");
    // No borrow is held during this call.
    if let Some(main) = find_main_channel(inner) {
        main.request_mouse_mode(MOUSE_MODE_SERVER);
    }
    // The hold on the first picture is over: it goes out now (matrix
    // I4, story 10.5, task 4b-2).
    cancel_input_timer(inner);
    pump(inner);
}

/// The main channel's mouse-mode notify (story 10.5, task 4b): while
/// the slot is online the new mode is recorded in it (M3), and a mode
/// that arrives late is the last chance to bring the slot online.
fn mouse_mode_changed(inner: &Rc<Inner>, main: &MainChannel) {
    let Some(input) = inner.input.as_ref() else {
        return;
    };
    if input.state.get() == InputState::Online {
        if let Some(mode) = pointer_mode_of(main.mouse_mode()) {
            input.slot.set_pointer_mode(input.gen, mode);
        }
    }
    try_go_online(inner);
}

/// Connect the main channel's mouse-mode notify, only with an input
/// slot (story 10.5, task 4b).
fn connect_mouse_mode(weak: &Weak<Inner>, main: &MainChannel) {
    let notify_weak = weak.clone();
    main.connect_mouse_mode_notify(move |main| {
        let Some(inner) = notify_weak.upgrade() else {
            return;
        };
        if inner.closed.get() {
            return;
        }
        mouse_mode_changed(&inner, main);
    });
}

/// How long the teardown waits before it looks at the channels again: a
/// channel is finished when a disconnect call no longer answers with an
/// event.
const TEARDOWN_RETRY: Duration = Duration::from_millis(50);

/// Put the answer timer for `after` in place, replacing any running
/// one; when it fires the session ends with `text`.
fn arm_timer(inner: &Rc<Inner>, after: Duration, text: &'static str) {
    cancel_timer(inner);
    let id = inner.id;
    let source = glib::timeout_add_local_once(after, move || {
        // A timer that has fired must clear its own slot first, because
        // removing a finished source aborts.
        SESSIONS.with(|sessions| {
            if let Some(inner) = sessions.borrow().get(&id) {
                *inner.timer.borrow_mut() = None;
            }
        });
        if let Some(inner) = SESSIONS.with(|sessions| sessions.borrow().get(&id).cloned()) {
            end(&inner, SpiceError::Protocol(text.to_string()));
        }
    });
    SESSIONS.with(|sessions| {
        if let Some(inner) = sessions.borrow().get(&id) {
            *inner.timer.borrow_mut() = Some(source);
        }
    });
}

/// Take the running timer out and cancel it. A slot already cleared by
/// a fired timer is left alone.
fn cancel_timer(inner: &Rc<Inner>) {
    let source = inner.timer.borrow_mut().take();
    if let Some(source) = source {
        source.remove();
    }
}

/// End the session with `error`: close it, then call `on_end` once.
fn end(inner: &Rc<Inner>, error: SpiceError) {
    if !mark_closed(inner) {
        return;
    }
    // Never tear down here: this can run inside a signal of a channel.
    let id = inner.id;
    glib::idle_add_local_full(Priority::DEFAULT, move || {
        step(id);
        ControlFlow::Break
    });
    // Taken out first: an `if let` on the borrow would hold it during the call.
    let on_end = inner.on_end.borrow_mut().take();
    if let Some(on_end) = on_end {
        on_end(error);
    }
}

/// The drop path: `on_end` is dropped without a call, because the caller
/// ended the session. It runs from the main loop, never inside a signal, so
/// the teardown starts at once: a session opened right after the drop must
/// not reach the server before this one has left it. `done` answers the
/// drop once the releases of a session opened with input are flushed and
/// the teardown started (matrix R2); it is dropped on every path, so the
/// waiting drop never waits for nothing.
fn close(id: u64, done: mpsc::Sender<()>) {
    let Some(inner) = SESSIONS.with(|sessions| sessions.borrow().get(&id).cloned()) else {
        drop(done);
        return;
    };
    if inner.closed.get() {
        drop(done);
        return;
    }
    // The releases of the held keys and buttons go out before the
    // channel closes (matrix R2): the library only queues the input
    // calls and throws the queue away when the channel closes. `finish`
    // reads the held record, so it runs before `mark_closed` drops the
    // guard — a stale number gives nothing.
    // An online session flushes even when nothing is held: releases sent a
    // moment ago may still wait in the library's queue.
    let calls = match inner.input.as_ref() {
        Some(input) if input.state.get() == InputState::Online => {
            Some(input.translator.borrow().finish())
        }
        _ => None,
    };
    if !mark_closed(&inner) {
        drop(done);
        return;
    }
    *inner.on_end.borrow_mut() = None;
    let Some(calls) = calls else {
        step(id);
        drop(done);
        return;
    };
    // The releases go straight on the channel: `apply` does not return
    // early because the session is closed.
    apply(&inner, &calls);
    let channel = inner
        .input
        .as_ref()
        .and_then(|input| input.channel.borrow().clone());
    let Some(channel) = channel else {
        step(id);
        drop(done);
        return;
    };
    // Everything above happened in this turn of the main loop. The
    // flush waits at most 200 ms, then the teardown and the answer to
    // the drop follow, whatever the flush's outcome (matrix R2).
    glib::spawn_future_local(async move {
        let _ = glib::future_with_timeout(Duration::from_millis(200), channel.flush_future())
            .await;
        if inner.sockets.is_some() {
            finish_sending(channel.upcast_ref()).await;
        }
        step(id);
        drop(done);
    });
}

/// How long the other end of a ready socket gets to read the last input. It
/// takes a few milliseconds; if it ever takes this long, the drop of the
/// handle returns before the end, which goes on by itself.
const LAST_INPUT_WAIT: Duration = Duration::from_millis(300);

/// Ends only the sending on the channel's ready socket and waits until the
/// other end has read everything and closes. Windows resets a TCP connection
/// that is closed with unread bytes, and the other end then loses what it
/// has not read yet: the releases of the held keys.
async fn finish_sending(channel: &Channel) {
    let Some(socket) = ChannelExt::socket(channel) else {
        return;
    };
    if socket.shutdown(false, true).is_err() {
        return;
    }
    let deadline = Instant::now() + LAST_INPUT_WAIT;
    // The library lets go of the socket when the other end has closed.
    while ChannelExt::socket(channel).is_some() && Instant::now() < deadline {
        glib::timeout_future(Duration::from_millis(5)).await;
    }
}

/// Mark the session closed and stop its timers. `false` when it was closed
/// already.
fn mark_closed(inner: &Rc<Inner>) -> bool {
    if inner.closed.replace(true) {
        return false;
    }
    cancel_timer(inner);
    cancel_pace_timer(inner);
    cancel_input_timer(inner);
    // The caller ended the session: the slot ends with the guard, and
    // there is no warning — the picture went down on purpose (story
    // 10.5, task 4b).
    if let Some(input) = inner.input.as_ref() {
        *input.guard.borrow_mut() = None;
        input.state.set(InputState::Off);
    }
    // Close the sound so the sink gets Stop once (task A3, row S6).
    if let Some(sound) = inner.sound.as_ref() {
        if let Ok(mut sound) = sound.try_borrow_mut() {
            sound.close();
        }
    }
    true
}

/// The teardown. `session.disconnect()` alone leaks, because a TCP
/// connect or TLS handshake in flight cannot be cancelled, so every kept
/// channel first gets its socket shut down and a `Closed` disconnect; a
/// channel that still answers with an event is checked again after
/// [`TEARDOWN_RETRY`]. Only when all are finished the session goes and
/// the entry leaves [`SESSIONS`]; after that every `Rc` is gone and the
/// library frees the rest.
fn step(id: u64) {
    let Some(inner) = SESSIONS.with(|sessions| sessions.borrow().get(&id).cloned()) else {
        return;
    };
    let channels = inner.channels.borrow().clone();
    let mut unfinished = false;
    for channel in &channels {
        inner.event_seen.set(false);
        if let Some(socket) = ChannelExt::socket(channel) {
            let _ = socket.shutdown(true, true);
        }
        ChannelExt::disconnect(channel, ChannelEvent::Closed);
        // A channel without a socket answers with an event every time.
        if inner.event_seen.get() && !inner.refused.borrow().contains(channel) {
            unfinished = true;
        }
    }
    if unfinished {
        glib::timeout_add_local_once(TEARDOWN_RETRY, move || step(id));
        return;
    }
    inner.channels.borrow_mut().clear();
    inner.refused.borrow_mut().clear();
    inner.session.disconnect();
    SESSIONS.with(|sessions| sessions.borrow_mut().remove(&id));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::playback_sound::SoundEvent;
    use crate::surface::Surface;
    use spice_client_glib::RecordChannel;
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::atomic::AtomicUsize;
    use std::sync::mpsc::{self, Receiver, Sender};
    use std::sync::{Arc, Mutex};
    use std::time::Instant;

    /// Every wait in these tests is at most this long.
    const WAIT: Duration = Duration::from_secs(5);

    /// A target on 127.0.0.1 with only the plain port set.
    fn target(port: u16) -> SpiceTarget {
        SpiceTarget {
            host: "127.0.0.1".to_string(),
            endpoint: Endpoint::Tcp {
                port: Some(port),
                tls_port: None,
            },
            password: None,
            ca_file: None,
            max_fps: 30,
        }
    }

    /// A target on 127.0.0.1 with only the TLS port set.
    fn tls_target(port: u16) -> SpiceTarget {
        SpiceTarget {
            host: "127.0.0.1".to_string(),
            endpoint: Endpoint::Tcp {
                port: None,
                tls_port: Some(port),
            },
            password: None,
            ca_file: None,
            max_fps: 30,
        }
    }

    /// What a silent listener saw: a connection arrived, or it closed.
    #[derive(Debug)]
    enum Note {
        Accepted,
        Closed,
    }

    /// A listener on 127.0.0.1:0 that accepts connections, never answers
    /// and reports every close. It stays owned by the returned thread.
    fn silent_listener(notes: Sender<Note>) -> (u16, std::thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("local addr").port();
        let thread = std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = match stream {
                    Ok(stream) => stream,
                    Err(_) => return,
                };
                let _ = notes.send(Note::Accepted);
                let mut buffer = [0u8; 256];
                loop {
                    match stream.read(&mut buffer) {
                        Ok(0) | Err(_) => {
                            let _ = notes.send(Note::Closed);
                            break;
                        }
                        Ok(_) => {}
                    }
                }
            }
        });
        (port, thread)
    }

    /// A listener on 127.0.0.1:0 that accepts every connection and
    /// closes it at once. It stays owned by the returned thread.
    fn closing_listener() -> (u16, std::thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("local addr").port();
        let thread = std::thread::spawn(move || {
            for stream in listener.incoming() {
                match stream {
                    Ok(stream) => drop(stream),
                    Err(_) => return,
                }
            }
        });
        (port, thread)
    }

    /// Run `check` on the spice-glib thread and wait for its answer.
    fn on_thread<T: Send + 'static>(check: impl FnOnce() -> T + Send + 'static) -> T {
        let (tx, rx) = mpsc::channel();
        crate::glib_thread::run(move || {
            let _ = tx.send(check());
        })
        .expect("the thread runs");
        rx.recv_timeout(WAIT).expect("the thread answered in time")
    }

    /// Whether the session entry is gone from the thread's map.
    fn entry_gone(id: u64) -> bool {
        on_thread(move || SESSIONS.with(|sessions| !sessions.borrow().contains_key(&id)))
    }

    /// Poll `check` until it is true or `within` passes.
    fn eventually(mut check: impl FnMut() -> bool, within: Duration) -> bool {
        let deadline = Instant::now() + within;
        while Instant::now() < deadline {
            if check() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        check()
    }

    /// A weak reference to the session of `id`, taken while the session
    /// runs and before any close.
    fn session_weak_ref(id: u64) -> glib::SendWeakRef<Session> {
        on_thread(move || {
            let weak = SESSIONS.with(|sessions| {
                sessions.borrow().get(&id).map(|inner| {
                    let weak = glib::WeakRef::new();
                    weak.set(Some(&inner.session));
                    weak
                })
            });
            weak.map(glib::SendWeakRef::from).expect("the session exists")
        })
    }

    #[test]
    fn a_closed_port_reaches_with_its_reason() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("local addr").port();
        drop(listener);
        let (tx, rx) = mpsc::channel();
        let handle = open(target(port), None, Limits::default(), None, None, |_frame| {}, || {}, move |error| {
            let _ = tx.send(error);
        })
        .expect("the session opens");
        let error = rx.recv_timeout(WAIT).expect("the session ended");
        match error {
            SpiceError::CannotReachHost { host, reason } => {
                assert_eq!(host, "127.0.0.1");
                assert!(!reason.is_empty(), "the error carries no reason");
            }
            other => panic!("expected CannotReachHost, got {other:?}"),
        }
        drop(handle);
    }

    #[test]
    fn a_silent_server_ends_with_a_protocol_error() {
        let (notes_tx, notes_rx) = mpsc::channel();
        let (port, _listener) = silent_listener(notes_tx);
        let (tx, rx) = mpsc::channel();
        let limits = Limits {
            main: Duration::from_millis(200),
            display: Duration::from_secs(10),
            ..Limits::default()
        };
        let handle =
            open(target(port), None, limits, None, None, |_frame| {}, || {}, move |error| {
                let _ = tx.send(error);
            })
            .expect("the session opens");
        let error = rx.recv_timeout(WAIT).expect("the session ended by itself");
        assert!(
            matches!(error, SpiceError::Protocol(ref text) if text == "no answer from a SPICE server"),
            "expected the answer protocol error, got {error:?}"
        );
        // The teardown closes the connection the listener sees.
        let _ = notes_rx.recv_timeout(WAIT).expect("the listener saw a connection");
        assert!(
            matches!(notes_rx.recv_timeout(Duration::from_secs(1)), Ok(Note::Closed)),
            "the connection stayed open"
        );
        drop(handle);
    }

    /// The drop checks: on_end never runs, the entry is gone within 1 s
    /// and every accepted connection is closed within 1 s. `name` labels
    /// the target flavour (plain or TLS) in the failure messages.
    fn drop_while_connecting(
        target: SpiceTarget,
        notes_rx: Receiver<Note>,
        delay_ms: u64,
        name: &str,
    ) {
        let (tx, rx) = mpsc::channel();
        let handle =
            open(target, None, Limits::default(), None, None, |_frame| {}, || {}, move |error| {
                let _ = tx.send(error);
            })
            .expect("the session opens");
        let id = handle.id;
        std::thread::sleep(Duration::from_millis(delay_ms));
        drop(handle);
        // The session ends by the drop, not by itself: on_end never
        // runs, not even when the connection was still being made.
        assert!(
            rx.recv_timeout(Duration::from_millis(300)).is_err(),
            "{name}: on_end ran after the drop at {delay_ms} ms"
        );
        // The teardown finishes within 1 s and the entry is gone.
        assert!(
            eventually(|| entry_gone(id), Duration::from_secs(1)),
            "{name}: the entry stayed in the session map after {delay_ms} ms"
        );
        // Every accepted connection is closed within 1 s; the 0 ms
        // case may have no connection at all.
        let deadline = Instant::now() + Duration::from_secs(1);
        let mut open = 0;
        while Instant::now() < deadline {
            match notes_rx.recv_timeout(Duration::from_millis(50)) {
                Ok(Note::Accepted) => open += 1,
                Ok(Note::Closed) => open -= 1,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        assert_eq!(open, 0, "{name}: a connection stayed open after {delay_ms} ms");
    }

    /// Both flavours: over plain TCP, and over TLS where the silent
    /// listener never answers the handshake; the drop must still end the
    /// session cleanly.
    #[test]
    fn a_drop_while_connecting_never_calls_on_end() {
        for (name, make_target) in [
            ("plain", target as fn(u16) -> SpiceTarget),
            ("tls", tls_target as fn(u16) -> SpiceTarget),
        ] {
            for delay_ms in [0u64, 1, 5, 50] {
                let (notes_tx, notes_rx) = mpsc::channel();
                let (port, _listener) = silent_listener(notes_tx);
                drop_while_connecting(make_target(port), notes_rx, delay_ms, name);
            }
        }
    }

    /// Matrix R2 (story 10.5, task 4d): the drop of a view-only handle
    /// only queues the teardown and does not wait at all.
    #[test]
    fn a_view_only_drop_does_not_wait() {
        let (notes_tx, _notes_rx) = mpsc::channel();
        let (port, _listener) = silent_listener(notes_tx);
        let handle = open(target(port), None, Limits::default(), None, None, |_frame| {}, || {}, |_| {})
            .expect("the session opens");
        let start = Instant::now();
        drop(handle);
        assert!(
            start.elapsed() < Duration::from_millis(100),
            "a view-only drop took {:?}, it must not wait",
            start.elapsed()
        );
    }

    /// Matrix R2 (story 10.5, task 4d): the drop of a handle with input
    /// waits for the flush answer; a session that never got online has
    /// nothing to flush, so the answer comes at once.
    #[test]
    fn an_input_drop_against_a_silent_listener_does_not_wait() {
        let (notes_tx, _notes_rx) = mpsc::channel();
        let (port, _listener) = silent_listener(notes_tx);
        let slot = Arc::new(InputSlot::new());
        let gen = slot.begin_connection();
        let guard = ConnectionGuard::new(Arc::clone(&slot), gen);
        let handle = open(
            target(port),
            None,
            Limits::default(),
            Some((slot, gen, guard)),
            None,
            |_frame| {},
            || {},
            |_| {},
        )
        .expect("the session opens");
        let start = Instant::now();
        drop(handle);
        assert!(
            start.elapsed() < Duration::from_millis(190),
            "an input drop took {:?}, it waited for nothing",
            start.elapsed()
        );
    }

    /// Four sessions at once to four silent listeners: the two kept
    /// handles end with the answer limit and report once each, the two
    /// dropped ones never report, and every entry leaves the map.
    #[test]
    fn four_sessions_at_once_end_independently() {
        let (tx, rx) = mpsc::channel();
        let limits = Limits {
            main: Duration::from_millis(300),
            display: Duration::from_secs(10),
            ..Limits::default()
        };
        let mut handles = Vec::new();
        let mut ids = Vec::new();
        for number in 0..4u32 {
            let (notes_tx, _notes_rx) = mpsc::channel();
            let (port, _listener) = silent_listener(notes_tx);
            let report = tx.clone();
            let handle = open(
                target(port),
                None,
                limits,
                None,
                None,
                |_frame| {},
                || {},
                move |error| {
                    let _ = report.send((number, error));
                },
            )
            .expect("the session opens");
            ids.push(handle.id);
            handles.push(handle);
        }
        drop(tx);
        // Drop the handles of the last two sessions at once.
        let dropped: Vec<SessionHandle> = handles.drain(2..).collect();
        drop(dropped);
        // The two kept sessions each end exactly once with the answer error.
        let mut reported = Vec::new();
        for _ in 0..2 {
            let (number, error) = rx.recv_timeout(WAIT).expect("a kept session ended");
            assert!(
                matches!(error, SpiceError::Protocol(ref text) if text == "no answer from a SPICE server"),
                "expected the answer protocol error, got {error:?}"
            );
            reported.push(number);
        }
        reported.sort_unstable();
        assert_eq!(reported, vec![0, 1], "the kept sessions reported");
        // The dropped sessions never report.
        let deadline = Instant::now() + Duration::from_millis(500);
        while Instant::now() < deadline {
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok((number, _)) => panic!("the dropped session {number} reported"),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        // All four entries are gone.
        for id in &ids {
            let id = *id;
            assert!(
                eventually(|| entry_gone(id), WAIT),
                "the entry of session {id} stayed in the session map"
            );
        }
    }

    /// With both ports set the session goes to the TLS port only: the
    /// plain listener never sees a connection.
    #[test]
    fn both_ports_set_uses_the_tls_port_only() {
        let (plain_tx, plain_rx) = mpsc::channel();
        let (plain_port, _plain) = silent_listener(plain_tx);
        let (tls_tx, tls_rx) = mpsc::channel();
        let (tls_port, _tls) = silent_listener(tls_tx);
        let (tx, rx) = mpsc::channel();
        let both = SpiceTarget {
            host: "127.0.0.1".to_string(),
            endpoint: Endpoint::Tcp {
                port: Some(plain_port),
                tls_port: Some(tls_port),
            },
            password: None,
            ca_file: None,
            max_fps: 30,
        };
        let handle =
            open(both, None, Limits::default(), None, None, |_frame| {}, || {}, move |error| {
                let _ = tx.send(error);
            })
            .expect("the session opens");
        let id = handle.id;
        // The TLS listener sees the connection within 1 s.
        assert!(
            eventually(
                || matches!(tls_rx.try_recv(), Ok(Note::Accepted)),
                Duration::from_secs(1)
            ),
            "the TLS listener saw no connection"
        );
        // The plain listener sees none, also not in the 300 ms after.
        let deadline = Instant::now() + Duration::from_millis(300);
        while Instant::now() < deadline {
            assert!(
                matches!(plain_rx.try_recv(), Err(mpsc::TryRecvError::Empty)),
                "the plain listener saw a connection"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        // The drop ends the session without a report and the entry goes.
        drop(handle);
        assert!(rx.recv_timeout(Duration::from_millis(100)).is_err());
        assert!(
            eventually(|| entry_gone(id), Duration::from_secs(1)),
            "the entry stayed in the session map"
        );
    }

    /// A server that closes every connection at once ends the session
    /// exactly once with a protocol error and the entry goes.
    #[test]
    fn a_server_that_closes_at_once_ends_with_protocol() {
        let (port, _listener) = closing_listener();
        let (tx, rx) = mpsc::channel();
        let handle =
            open(target(port), None, Limits::default(), None, None, |_frame| {}, || {}, move |error| {
                let _ = tx.send(error);
            })
            .expect("the session opens");
        let id = handle.id;
        let error = rx.recv_timeout(WAIT).expect("the session ended by itself");
        assert!(
            matches!(error, SpiceError::Protocol(_)),
            "expected a protocol error, got {error:?}"
        );
        // Exactly once: nothing more arrives.
        let deadline = Instant::now() + Duration::from_millis(500);
        while Instant::now() < deadline {
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(other) => panic!("the session ended twice: {other:?}"),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        assert!(
            eventually(|| entry_gone(id), WAIT),
            "the entry stayed in the session map"
        );
        drop(handle);
    }

    /// A Unix socket that accepts and closes at once ends the session
    /// within 5 s, and the end is neither EncryptionRequired nor
    /// UntrustedCertificate (plan task 3). The test runs with
    /// SPICE_PROXY unset, as in a normal environment, and never changes
    /// it: the session sets an empty proxy of its own.
    #[cfg(unix)]
    #[test]
    fn a_unix_socket_that_closes_at_once_ends_the_session() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("s0");
        let listener = std::os::unix::net::UnixListener::bind(&path).expect("bind");
        let accept = std::thread::spawn(move || {
            // Accept one connection and close it at once.
            if let Ok((stream, _)) = listener.accept() {
                drop(stream);
            }
        });
        let (tx, rx) = mpsc::channel();
        let target = SpiceTarget {
            host: "guest".to_string(),
            endpoint: Endpoint::Unix(path),
            password: None,
            ca_file: None,
            max_fps: 30,
        };
        let handle =
            open(target, None, Limits::default(), None, None, |_frame| {}, || {}, move |error| {
                let _ = tx.send(error);
            })
            .expect("the session opens");
        let error = rx.recv_timeout(WAIT).expect("the session ended by itself");
        assert!(
            !matches!(
                error,
                SpiceError::EncryptionRequired { .. } | SpiceError::UntrustedCertificate { .. }
            ),
            "a local socket ended with {error:?}"
        );
        drop(handle);
        // The accept thread is left detached, as the listener threads
        // of the other tests: it ends once the connection came.
        drop(accept);
    }

    /// A target on the ready sockets of `source` (task B4).
    fn sockets_target(source: SocketSource) -> SpiceTarget {
        SpiceTarget {
            host: "127.0.0.1".to_string(),
            endpoint: Endpoint::Sockets(source),
            password: None,
            ca_file: None,
            max_fps: 30,
        }
    }

    /// A source that connects to 127.0.0.1:`port` for every socket and
    /// counts how often it was asked (task B4).
    fn counting_source(port: u16, count: Arc<AtomicUsize>) -> SocketSource {
        SocketSource::new(move || {
            count.fetch_add(1, Ordering::Relaxed);
            TcpStream::connect(("127.0.0.1", port)).ok()
        })
    }

    /// Opens a session on ready sockets; `on_end` reports the end.
    fn open_sockets(
        source: SocketSource,
        on_end: impl FnOnce(SpiceError) + Send + 'static,
    ) -> SessionHandle {
        open(
            sockets_target(source),
            None,
            Limits::default(),
            None,
            None,
            |_frame| {},
            || {},
            on_end,
        )
        .expect("the session opens")
    }

    /// A ready socket whose other end closes at once (task B4): the
    /// session ends once with a protocol error, the source was asked
    /// once, and the entry goes.
    #[test]
    fn a_ready_socket_that_closes_at_once_ends_the_session() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("local addr").port();
        let server = std::thread::spawn(move || {
            if let Ok((stream, _)) = listener.accept() {
                drop(stream);
            }
        });
        let count = Arc::new(AtomicUsize::new(0));
        let (tx, rx) = mpsc::channel();
        let handle = open_sockets(
            counting_source(port, Arc::clone(&count)),
            move |error| {
                let _ = tx.send(error);
            },
        );
        let id = handle.id;
        let error = rx.recv_timeout(WAIT).expect("the session ended by itself");
        assert!(matches!(error, SpiceError::Protocol(_)), "got {error:?}");
        // Exactly once: nothing more arrives within half a second.
        assert!(
            rx.recv_timeout(Duration::from_millis(500)).is_err(),
            "the session ended twice"
        );
        assert_eq!(count.load(Ordering::Relaxed), 1, "the source was asked again");
        assert!(
            eventually(|| entry_gone(id), WAIT),
            "the entry stayed in the session map"
        );
        drop(handle);
        drop(server);
    }

    /// A source that gives no socket ends the session with the message
    /// (task B4); the source was asked once.
    #[test]
    fn a_ready_source_with_no_socket_ends_the_session() {
        let count = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&count);
        let source = SocketSource::new(move || {
            counter.fetch_add(1, Ordering::Relaxed);
            None
        });
        let (tx, rx) = mpsc::channel();
        let handle = open_sockets(source, move |error| {
            let _ = tx.send(error);
        });
        let id = handle.id;
        let error = rx.recv_timeout(WAIT).expect("the session ended by itself");
        assert_eq!(
            error,
            SpiceError::Protocol("no local connection was ready".to_string()),
            "got {error:?}"
        );
        assert_eq!(count.load(Ordering::Relaxed), 1);
        assert!(
            eventually(|| entry_gone(id), WAIT),
            "the entry stayed in the session map"
        );
        drop(handle);
    }

    /// A fake SPICE server that answers the link message with
    /// NEED_SECURED (task B4): it reads the 16 bytes of the link header,
    /// then the number of bytes its last u32 (little endian) names, then
    /// replies `REDQ`, 2, 2, 178, 5 and 174 zero bytes. The library then
    /// asks for a TLS socket; the session ends once with a protocol
    /// error, the source was asked once, and the server's side reads its
    /// end after the session has ended: the socket was closed once.
    #[test]
    fn a_server_that_needs_encryption_ends_the_session() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("local addr").port();
        let (ends_tx, ends_rx) = mpsc::channel::<()>();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut header = [0u8; 16];
            stream.read_exact(&mut header).expect("the link header");
            let size =
                u32::from_le_bytes([header[12], header[13], header[14], header[15]]) as usize;
            let mut message = vec![0u8; size];
            stream.read_exact(&mut message).expect("the link message");
            let mut reply = b"REDQ".to_vec();
            for value in [2u32, 2, 178, 5] {
                reply.extend_from_slice(&value.to_le_bytes());
            }
            reply.extend(std::iter::repeat_n(0u8, 174));
            stream.write_all(&reply).expect("the reply");
            // After the session ends the server's side reads its end.
            let mut buffer = [0u8; 64];
            while stream.read(&mut buffer).is_ok_and(|n| n > 0) {}
            let _ = ends_tx.send(());
        });
        let count = Arc::new(AtomicUsize::new(0));
        let (tx, rx) = mpsc::channel();
        let handle = open_sockets(
            counting_source(port, Arc::clone(&count)),
            move |error| {
                let _ = tx.send(error);
            },
        );
        let id = handle.id;
        let error = rx.recv_timeout(WAIT).expect("the session ended by itself");
        assert_eq!(
            error,
            SpiceError::Protocol(
                "the server requires encryption, which this connection cannot carry".to_string()
            )
        );
        assert_eq!(count.load(Ordering::Relaxed), 1, "the source was asked again");
        ends_rx.recv_timeout(WAIT).expect("the server read its end");
        assert!(
            eventually(|| entry_gone(id), WAIT),
            "the entry stayed in the session map"
        );
        drop(handle);
        drop(server);
    }

    /// `finish_sending` ends only the sending: the server reads the end, can
    /// still write, and closes; then the library has let go of the socket.
    #[test]
    fn the_sending_ends_before_the_ready_socket_closes() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("local addr").port();
        let (linked_tx, linked) = mpsc::channel();
        let (open_tx, still_open) = mpsc::channel();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut header = [0u8; 16];
            stream.read_exact(&mut header).expect("the link header");
            let _ = linked_tx.send(());
            let mut rest = Vec::new();
            let ended = stream.read_to_end(&mut rest).is_ok();
            // A closed connection answers the first byte with a reset, so
            // the second one fails.
            let first = stream.write_all(&[0]).is_ok();
            std::thread::sleep(Duration::from_millis(50));
            let _ = open_tx.send(ended && first && stream.write_all(&[0]).is_ok());
        });
        let source = counting_source(port, Arc::new(AtomicUsize::new(0)));
        let handle = open_sockets(source, |_error| {});
        let id = handle.id;
        linked.recv_timeout(WAIT).expect("the link message");
        let (gone_tx, gone) = mpsc::channel();
        on_thread(move || {
            let inner = SESSIONS.with(|sessions| sessions.borrow().get(&id).cloned());
            let inner = inner.expect("the session runs");
            // As in `close`: the end that follows is ours.
            mark_closed(&inner);
            let channel = inner.channels.borrow()[0].clone();
            glib::spawn_future_local(async move {
                let had_one = ChannelExt::socket(&channel).is_some();
                finish_sending(&channel).await;
                let _ = gone_tx.send(had_one && ChannelExt::socket(&channel).is_none());
                step(id);
            });
        });
        assert!(still_open.recv_timeout(WAIT).expect("the server reads the end"));
        assert!(gone.recv_timeout(WAIT).expect("the wait ends"), "the socket was still there");
        assert!(eventually(|| entry_gone(id), WAIT), "the entry stayed");
        server.join().expect("the server");
        drop(handle);
    }

    /// Case C5 and C8: a channel that asks for a second socket, and one that
    /// asks after the session has ended, get none; no socket is even taken,
    /// and the teardown does not wait for them.
    #[test]
    fn a_second_or_late_request_gets_no_socket() {
        // (the channel has had its socket, the session has ended, the error)
        let second = "a channel wanted a second connection";
        for (used, closed, error) in [(true, false, Some(second)), (false, true, None)] {
            let (taken, refused, ended) = on_thread(move || {
                let (inner, _frames) = test_inner(30);
                let mut inner = Rc::try_unwrap(inner).ok().expect("the only owner");
                let taken = Arc::new(AtomicUsize::new(0));
                let count = Arc::clone(&taken);
                inner.sockets = Some(SocketSource::new(move || {
                    count.fetch_add(1, Ordering::Relaxed);
                    None
                }));
                inner.closed.set(closed);
                let keep = Arc::new(Mutex::new(None));
                let kept = Arc::clone(&keep);
                *inner.on_end.borrow_mut() = Some(Box::new(move |error| {
                    *kept.lock().expect("the error") = Some(error);
                }));
                let inner = Rc::new(inner);
                let channel = Channel::new(&inner.session, 1, 0);
                give_socket(&inner, &channel, false, &Cell::new(used));
                let refused = inner.refused.borrow().contains(&channel);
                let ended = keep.lock().expect("the error").take();
                // As in the teardown: no channel outlives the session.
                inner.refused.borrow_mut().clear();
                drop(channel);
                inner.session.disconnect();
                (taken.load(Ordering::Relaxed), refused, ended)
            });
            assert_eq!(taken, 0, "used {used}, closed {closed}");
            assert!(refused, "used {used}, closed {closed}");
            assert_eq!(ended, error.map(|text| SpiceError::Protocol(text.to_string())));
        }
    }

    /// Dropping the handle while the server is silent (task B4): the
    /// teardown closes the socket, and the server's side reads its end
    /// within `WAIT`.
    #[test]
    fn dropping_the_handle_closes_the_ready_socket() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("local addr").port();
        let (read_tx, read_rx) = mpsc::channel::<()>();
        let (ends_tx, ends_rx) = mpsc::channel::<()>();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut buffer = [0u8; 64];
            // The first bytes are the client's link message: the
            // library holds the socket now.
            match stream.read(&mut buffer) {
                Ok(0) | Err(_) => {
                    let _ = ends_tx.send(());
                    return;
                }
                Ok(_) => {
                    let _ = read_tx.send(());
                }
            }
            // The server stays silent; it reads until the end.
            while stream.read(&mut buffer).is_ok_and(|n| n > 0) {}
            let _ = ends_tx.send(());
        });
        let count = Arc::new(AtomicUsize::new(0));
        let (tx, rx) = mpsc::channel();
        let handle = open_sockets(
            counting_source(port, Arc::clone(&count)),
            move |error| {
                let _ = tx.send(error);
            },
        );
        // The link message went out, so the start ran and the library
        // holds the socket; the drop ends the session without a report.
        read_rx.recv_timeout(WAIT).expect("the link message");
        assert_eq!(count.load(Ordering::Relaxed), 1);
        drop(handle);
        assert!(rx.recv_timeout(Duration::from_millis(100)).is_err());
        ends_rx.recv_timeout(WAIT).expect("the server read its end");
        drop(server);
    }

    #[test]
    fn the_session_is_freed_after_a_drop_while_connecting() {
        let (notes_tx, _notes_rx) = mpsc::channel();
        let (port, _listener) = silent_listener(notes_tx);
        let (tx, rx) = mpsc::channel();
        let handle =
            open(target(port), None, Limits::default(), None, None, |_frame| {}, || {}, move |error| {
                let _ = tx.send(error);
            })
            .expect("the session opens");
        let id = handle.id;
        // The weak ref is taken while the session runs, before the drop.
        let weak = session_weak_ref(id);
        drop(handle);
        assert!(
            eventually(|| entry_gone(id), Duration::from_secs(1)),
            "the entry stayed in the session map"
        );
        // The session object itself is freed: the weak ref goes dead.
        let deadline = Instant::now() + Duration::from_secs(1);
        let mut alive = true;
        while Instant::now() < deadline {
            let w = weak.clone();
            alive = on_thread(move || w.upgrade().is_some());
            if !alive {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(!alive, "the session object survived its teardown");
        assert!(rx.recv_timeout(Duration::from_millis(100)).is_err());
    }

    /// An `Inner` for the pacing tests: a session that is never
    /// connected, and the frames it would send collected in a channel.
    /// It is not put in `SESSIONS`; the test keeps the `Rc` alive.
    fn test_inner(max_fps: u32) -> (Rc<Inner>, Receiver<Frame>) {
        let (tx, rx) = mpsc::channel();
        let inner = Rc::new(Inner {
            id: u64::MAX,
            session: Session::new(),
            host: "test".to_string(),
            password_given: false,
            tls: false,
            local: false,
            sockets: None,
            refused: RefCell::new(Vec::new()),
            limits: Limits::default(),
            closed: Cell::new(false),
            main_open: Cell::new(false),
            display_open: Cell::new(false),
            event_seen: Cell::new(false),
            cursor_warned: Cell::new(false),
            sound_warned: Cell::new(false),
            channels: RefCell::new(Vec::new()),
            timer: RefCell::new(None),
            pace: RefCell::new(None),
            input_timer: RefCell::new(None),
            screen: RefCell::new(Screen::new(max_fps)),
            input: None,
            sound: None,
            on_frame: Box::new(move |frame| {
                let _ = tx.send(frame);
            }),
            on_connected: Box::new(|| {}),
            on_end: RefCell::new(None),
        });
        (inner, rx)
    }

    /// A tightly packed Argb8888 surface of `width * height`.
    fn test_surface(width: u32, height: u32, bytes: &[u8]) -> Surface<'_> {
        Surface {
            width,
            height,
            format: crate::picture::SurfaceFormat::Argb8888,
            stride: width as usize * 4,
            marked: true,
            bytes,
        }
    }

    /// The whole-surface rect of `width * height`.
    fn test_full(width: u32, height: u32) -> Rect {
        Rect {
            x: 0,
            y: 0,
            width: width as i32,
            height: height as i32,
        }
    }

    // The test inners that must outlive their `on_thread` closure,
    // keyed by id: the timer test waits for frames on the test thread
    // while the `spice-glib` thread keeps the `Rc` alive. They are not
    // in `SESSIONS`; only these tests touch the map.
    thread_local! {
        static TEST_INNERS: RefCell<HashMap<u64, Rc<Inner>>> = RefCell::new(HashMap::new());
    }

    /// The keys the kept test inners go in under.
    static TEST_INNER_ID: AtomicU64 = AtomicU64::new(0);

    /// Keep the test inner alive past the closure; the key comes back
    /// for [`drop_test_inner`].
    fn keep_test_inner(inner: &Rc<Inner>) -> u64 {
        let id = TEST_INNER_ID.fetch_add(1, Ordering::Relaxed);
        TEST_INNERS.with(|inners| inners.borrow_mut().insert(id, Rc::clone(inner)));
        id
    }

    /// Take the kept test inner out again and drop it.
    fn drop_test_inner(id: u64) {
        TEST_INNERS.with(|inners| inners.borrow_mut().remove(&id));
    }

    /// An `Inner` with an input slot at `Waiting`, for the first-picture
    /// hold (matrix I4, story 10.5, task 4b-2): the hold limit is
    /// `input_limit`, and the slot's generation comes back with it.
    fn test_inner_with_input(
        max_fps: u32,
        input_limit: Duration,
    ) -> (Rc<Inner>, Receiver<Frame>, Arc<InputSlot>, u64) {
        let (tx, rx) = mpsc::channel();
        let slot = Arc::new(InputSlot::new());
        let gen = slot.begin_connection();
        let inner = Rc::new(Inner {
            id: u64::MAX,
            session: Session::new(),
            host: "test".to_string(),
            password_given: false,
            tls: false,
            local: false,
            sockets: None,
            refused: RefCell::new(Vec::new()),
            limits: Limits {
                input: input_limit,
                ..Limits::default()
            },
            closed: Cell::new(false),
            main_open: Cell::new(false),
            display_open: Cell::new(false),
            event_seen: Cell::new(false),
            cursor_warned: Cell::new(false),
            sound_warned: Cell::new(false),
            channels: RefCell::new(Vec::new()),
            timer: RefCell::new(None),
            pace: RefCell::new(None),
            input_timer: RefCell::new(None),
            screen: RefCell::new(Screen::new(max_fps)),
            input: Some(InputSide {
                slot: Arc::clone(&slot),
                gen,
                guard: RefCell::new(Some(ConnectionGuard::new(Arc::clone(&slot), gen))),
                translator: RefCell::new(Translator::new(Arc::clone(&slot), gen)),
                channel: RefCell::new(None),
                state: Cell::new(InputState::Waiting),
            }),
            sound: None,
            on_frame: Box::new(move |frame| {
                let _ = tx.send(frame);
            }),
            on_connected: Box::new(|| {}),
            on_end: RefCell::new(None),
        });
        (inner, rx, slot, gen)
    }

    /// A created, marked and invalidated picture: the next pump owes a
    /// frame.
    fn test_picture(inner: &Rc<Inner>) {
        let bytes = vec![90u8; 8 * 6 * 4];
        let surf = test_surface(8, 6, &bytes);
        inner
            .screen
            .borrow_mut()
            .created(Instant::now(), &surf, &[])
            .expect("create");
        inner.screen.borrow_mut().marked(true);
        inner
            .screen
            .borrow_mut()
            .invalidated(test_full(8, 6), &surf)
            .expect("invalidate");
    }

    /// A Send pace calls `on_frame` once with the right size and
    /// leaves no timer: a still screen has no timer (plan P5).
    #[test]
    fn a_send_pace_sends_one_frame_and_leaves_no_timer() {
        on_thread(move || {
            let (inner, frames) = test_inner(30);
            let bytes = vec![90u8; 8 * 6 * 4];
            let surf = test_surface(8, 6, &bytes);
            inner
                .screen
                .borrow_mut()
                .created(Instant::now(), &surf, &[])
                .expect("create");
            inner.screen.borrow_mut().marked(true);
            inner
                .screen
                .borrow_mut()
                .invalidated(test_full(8, 6), &surf)
                .expect("invalidate");
            pump(&inner);
            let frame = frames.recv_timeout(Duration::from_millis(100)).expect("a frame went out");
            assert_eq!((frame.width, frame.height), (8, 6));
            assert_eq!(frame.rgba.len(), 8 * 6 * 4);
            // A still screen owes nothing: no pace timer runs.
            pump(&inner);
            assert!(frames.try_recv().is_err(), "a still screen sent twice");
            assert!(inner.pace.borrow().is_none(), "a still screen kept a timer");
            // And nothing comes later either. No timer runs, so the
            // sleep cannot wake anything on this thread.
            std::thread::sleep(Duration::from_millis(150));
            assert!(frames.try_recv().is_err());
        });
    }

    /// Two changes within one frame interval at 10 fps: the second
    /// frame comes about 100 ms later by the timer, once, and then
    /// the slot is empty.
    #[test]
    fn two_changes_in_one_interval_wait_for_the_pace_timer() {
        // Both changes and both pumps happen in one closure on the
        // `spice-glib` thread; the inner stays alive in the thread's
        // map while the test thread waits for the timer's frame.
        let (frames, key) = on_thread(move || {
            let (inner, frames) = test_inner(10);
            let key = keep_test_inner(&inner);
            let bytes = vec![90u8; 8 * 6 * 4];
            let surf = test_surface(8, 6, &bytes);
            let now = Instant::now();
            inner.screen.borrow_mut().created(now, &surf, &[]).expect("create");
            inner.screen.borrow_mut().marked(true);
            inner
                .screen
                .borrow_mut()
                .invalidated(test_full(8, 6), &surf)
                .expect("invalidate");
            pump(&inner);
            let first = frames.recv_timeout(Duration::from_millis(100)).expect("the first frame");
            assert_eq!((first.width, first.height), (8, 6));
            // The second change lands within the interval: it waits
            // for the pace timer and no frame goes out at once.
            inner
                .screen
                .borrow_mut()
                .invalidated(test_full(8, 6), &surf)
                .expect("invalidate");
            pump(&inner);
            assert!(
                frames.try_recv().is_err(),
                "a frame went out inside the interval"
            );
            assert!(
                inner.pace.borrow().is_some(),
                "the second change armed no pace timer"
            );
            (frames, key)
        });
        // The second frame comes by the timer, not at once.
        let armed = Instant::now();
        let second = frames.recv_timeout(WAIT).expect("the second frame");
        assert_eq!((second.width, second.height), (8, 6));
        let elapsed = armed.elapsed();
        assert!(
            elapsed >= Duration::from_millis(50),
            "the second frame came after {elapsed:?}, not by the ~100 ms timer"
        );
        // Once: nothing more comes.
        std::thread::sleep(Duration::from_millis(150));
        assert!(frames.try_recv().is_err(), "a third frame went out");
        // The slot is empty again, and the inner goes.
        on_thread(move || {
            let inner = TEST_INNERS
                .with(|inners| inners.borrow().get(&key).cloned())
                .expect("the test inner");
            assert!(inner.pace.borrow().is_none(), "the pace timer stayed armed");
            drop_test_inner(key);
        });
    }

    /// After a close pump sends nothing and the timer is gone.
    #[test]
    fn after_a_close_pump_sends_nothing_and_the_timer_is_gone() {
        on_thread(move || {
            let (inner, frames) = test_inner(10);
            let bytes = vec![90u8; 8 * 6 * 4];
            let surf = test_surface(8, 6, &bytes);
            let now = Instant::now();
            inner.screen.borrow_mut().created(now, &surf, &[]).expect("create");
            inner.screen.borrow_mut().marked(true);
            inner
                .screen
                .borrow_mut()
                .invalidated(test_full(8, 6), &surf)
                .expect("invalidate");
            pump(&inner);
            let _first = frames.recv_timeout(Duration::from_millis(100)).expect("the first frame");
            // A second change arms the pace timer, then the session
            // closes: the timer goes with it.
            inner
                .screen
                .borrow_mut()
                .invalidated(test_full(8, 6), &surf)
                .expect("invalidate");
            pump(&inner);
            assert!(inner.pace.borrow().is_some(), "the pace timer was not armed");
            mark_closed(&inner);
            assert!(
                inner.pace.borrow().is_none(),
                "the close left the pace timer running"
            );
            // pump after the close sends nothing, and the cancelled
            // timer never fires. No source is pending, so the sleep
            // cannot wake anything on this thread.
            pump(&inner);
            assert!(frames.try_recv().is_err());
            std::thread::sleep(Duration::from_millis(150));
            assert!(frames.try_recv().is_err(), "a frame came after the close");
        });
    }

    /// The cursor wiring (plan C1, C4): an emitted `cursor-move` and
    /// `cursor-hide` on an unconnected cursor channel reach the screen
    /// through [`connect_cursor`] and the pacing — the move sends
    /// exactly one more frame, the hide one more, and the same hide
    /// again sends none. The shape cannot arrive through the notify
    /// signal without a real channel, so the screen takes it directly.
    #[test]
    fn emitted_cursor_signals_reach_the_screen_and_the_pacing() {
        on_thread(move || {
            let (inner, frames) = test_inner(10);
            let bytes = vec![90u8; 8 * 6 * 4];
            let surf = test_surface(8, 6, &bytes);
            inner.screen.borrow_mut().created(Instant::now(), &surf, &[]).expect("create");
            inner.screen.borrow_mut().marked(true);
            inner
                .screen
                .borrow_mut()
                .invalidated(test_full(8, 6), &surf)
                .expect("invalidate");
            pump(&inner);
            let _first = frames.recv_timeout(Duration::from_millis(100)).expect("the first frame");
            // A shape, so the pointer has something to draw and move.
            inner
                .screen
                .borrow_mut()
                .change_pointer(|p| p.set_shape(2, 2, 0, 0, false, &[255; 16]));
            let cursor = glib::Object::new::<CursorChannel>();
            let weak = Rc::downgrade(&inner);
            connect_cursor(&weak, &cursor);
            // Past the frame interval, so the next change sends at once.
            std::thread::sleep(Duration::from_millis(120));
            // The emitted move reaches the screen: exactly one more
            // frame, sent inside the emit.
            cursor.emit_by_name::<()>("cursor-move", &[&3i32, &2i32]);
            let _moved = frames.recv_timeout(Duration::from_millis(100)).expect("the move frame");
            // The same move again sends none: the pointer sits still.
            cursor.emit_by_name::<()>("cursor-move", &[&3i32, &2i32]);
            assert!(frames.try_recv().is_err(), "a still pointer sent a frame");
            // Past the interval again, then the hide: one more frame.
            std::thread::sleep(Duration::from_millis(120));
            cursor.emit_by_name::<()>("cursor-hide", &[]);
            let _hidden = frames.recv_timeout(Duration::from_millis(100)).expect("the hide frame");
            // The same hide again sends none: it is already hidden.
            cursor.emit_by_name::<()>("cursor-hide", &[]);
            assert!(frames.try_recv().is_err(), "a second hide sent a frame");
        });
    }

    /// Matrix I4 (story 10.5, task 4b-2): with an input slot the first
    /// picture waits — pump sends nothing while the state is `Waiting`,
    /// one hold timer runs and no pace timer — and the frame goes out
    /// once when the inputs go off.
    #[test]
    fn the_first_picture_waits_until_input_off_releases_it() {
        on_thread(move || {
            let (inner, frames, _slot, _gen) =
                test_inner_with_input(30, Duration::from_secs(2));
            test_picture(&inner);
            pump(&inner);
            assert!(frames.try_recv().is_err(), "the held picture went out");
            assert!(
                inner.input_timer.borrow().is_some(),
                "the hold armed no timer"
            );
            assert!(inner.pace.borrow().is_none(), "the hold armed a pace timer");
            // Held again while the timer runs: no second timer, still
            // nothing out.
            pump(&inner);
            assert!(frames.try_recv().is_err(), "the held picture went out");
            assert!(
                inner.input_timer.borrow().is_some(),
                "the second pump changed the hold timer"
            );
            input_off(&inner, "the test ended the inputs");
            let frame = frames
                .recv_timeout(Duration::from_millis(100))
                .expect("the frame went out after input_off");
            assert_eq!((frame.width, frame.height), (8, 6));
            assert!(frames.try_recv().is_err(), "the frame went out twice");
            assert!(
                inner.input_timer.borrow().is_none(),
                "input_off left the hold timer running"
            );
        });
    }

    /// Matrix I4: the hold lasts at most `limits.input` — with a 100 ms
    /// limit the frame goes out by the timer, and the inputs are off
    /// from then on (the slot ends with its guard).
    #[test]
    fn the_hold_timer_releases_the_first_picture_after_the_limit() {
        let (frames, key, slot, gen) = on_thread(move || {
            let (inner, frames, slot, gen) =
                test_inner_with_input(30, Duration::from_millis(100));
            let key = keep_test_inner(&inner);
            test_picture(&inner);
            pump(&inner);
            assert!(frames.try_recv().is_err(), "the held picture went out");
            assert!(
                inner.input_timer.borrow().is_some(),
                "the hold armed no timer"
            );
            (frames, key, slot, gen)
        });
        // The frame comes by the timer, not at once.
        let armed = Instant::now();
        let frame = frames
            .recv_timeout(WAIT)
            .expect("the frame came by the hold timer");
        assert_eq!((frame.width, frame.height), (8, 6));
        assert!(
            armed.elapsed() >= Duration::from_millis(50),
            "the frame came after {:?}, not by the ~100 ms timer",
            armed.elapsed()
        );
        // The inputs are off: the guard ended the slot.
        assert!(
            slot.queue_load(gen).is_none(),
            "the slot is still live after the hold timer fired"
        );
        on_thread(move || {
            let inner = TEST_INNERS
                .with(|inners| inners.borrow().get(&key).cloned())
                .expect("the test inner");
            assert!(
                inner.input_timer.borrow().is_none(),
                "the fired timer left its slot armed"
            );
            let input = inner.input.as_ref().expect("the input");
            assert_eq!(
                input.state.get(),
                InputState::Off,
                "the hold timer did not end the inputs"
            );
            drop_test_inner(key);
        });
    }

    /// Matrix I4: a view-only session (no input slot) is not held — the
    /// first picture goes out at once and no hold timer runs.
    #[test]
    fn a_view_only_session_is_not_held() {
        on_thread(move || {
            let (inner, frames) = test_inner(30);
            test_picture(&inner);
            pump(&inner);
            let frame = frames
                .recv_timeout(Duration::from_millis(100))
                .expect("the view-only first picture went out at once");
            assert_eq!((frame.width, frame.height), (8, 6));
            assert!(
                inner.input_timer.borrow().is_none(),
                "a view-only session armed a hold timer"
            );
        });
    }

    /// What one recording sink saw, in order (task A3 tests).
    #[derive(Debug, Clone, PartialEq, Eq)]
    enum Seen {
        Start { channels: u32, rate: u32 },
        Data(Vec<u8>),
        Stop,
    }

    /// A recording sink for the sound tests: the log is shared through
    /// an `Arc<Mutex<..>>` so the test reads it after the session ends.
    fn recording_sink() -> (SoundSink, Arc<Mutex<Vec<Seen>>>) {
        let log: Arc<Mutex<Vec<Seen>>> = Arc::new(Mutex::new(Vec::new()));
        let sink_log = Arc::clone(&log);
        let sink: SoundSink = Box::new(move |event: SoundEvent<'_>| {
            let seen = match event {
                SoundEvent::Start { channels, rate } => Seen::Start { channels, rate },
                SoundEvent::Data(bytes) => Seen::Data(bytes.to_vec()),
                SoundEvent::Stop => Seen::Stop,
            };
            sink_log.lock().expect("the sink log is not poisoned").push(seen);
        });
        (sink, log)
    }

    /// Count the `Stop` events in a recording sink log.
    fn stop_count(log: &Mutex<Vec<Seen>>) -> usize {
        log.lock()
            .expect("the sink log is not poisoned")
            .iter()
            .filter(|seen| **seen == Seen::Stop)
            .count()
    }

    /// An `Inner` with a sound sink wired in, for the task A3 tests.
    fn test_inner_with_sound(max_fps: u32) -> (Rc<Inner>, Arc<Mutex<Vec<Seen>>>) {
        let (mut inner, _frames) = test_inner(max_fps);
        let (sink, log) = recording_sink();
        {
            let inner = Rc::get_mut(&mut inner).expect("the test inner is unique");
            inner.sound = Some(Rc::new(RefCell::new(PlaybackSound::new(sink))));
            inner.session.set_enable_audio(true);
            // The test session is never connected to a server. A channel
            // handed to `new_channel` is still connected here, and the
            // library would then start its connect coroutine against a
            // session with no host; tearing that down crashes. Client
            // sockets make `connect` take the open-fd path instead, which
            // schedules no coroutine, so the test objects free cleanly.
            inner.session.set_client_sockets(true);
        }
        (inner, log)
    }

    /// Task A3, row S1: with a sink, a PlaybackChannel given to
    /// `new_channel` is kept and `enable-audio` is false afterwards.
    #[test]
    fn s1_playback_channel_kept_with_sink() {
        on_thread(move || {
            let (inner, _log) = test_inner_with_sound(30);

            // A real playback channel with id 0, as the server announces
            // it: a fresh `glib::Object::new` would report id -1.
            let channel = Channel::new(&inner.session, Channel::string_to_type("playback"), 0);
            new_channel(&inner, &channel);

            assert!(
                inner
                    .channels
                    .borrow()
                    .iter()
                    .any(|c| c.is::<PlaybackChannel>()),
                "the playback channel was not kept"
            );
            assert!(
                !inner.session.enables_audio(),
                "enable-audio was not turned off after the playback channel connected"
            );
            drop(channel);
            inner.session.disconnect();
        });
    }

    /// Task A3, row S2: without a sink, a PlaybackChannel is not kept.
    #[test]
    fn s2_playback_channel_not_kept_without_sink() {
        on_thread(move || {
            let (inner, _frames) = test_inner(30);

            let channel = Channel::new(&inner.session, Channel::string_to_type("playback"), 0);
            new_channel(&inner, &channel);

            assert!(
                !inner
                    .channels
                    .borrow()
                    .iter()
                    .any(|c| c.is::<PlaybackChannel>()),
                "the playback channel was kept without a sink"
            );
        });
    }

    /// Task A3, row S3: after the display Opened event and the queued
    /// idle, enable-audio is false (a server without a playback channel).
    #[test]
    fn s3_audio_off_when_display_opens_without_playback() {
        on_thread(move || {
            let (inner, _log) = test_inner_with_sound(30);

            let display = Channel::new(&inner.session, Channel::string_to_type("display"), 0);
            channel_event(&inner, &display, ChannelEvent::Opened);

            // The idle is queued; run the context until it fired. The
            // loop is bounded: no sleeping on luck.
            let context = glib::MainContext::default();
            let mut turns = 0;
            while context.pending() && turns < 10 {
                context.iteration(false);
                turns += 1;
            }

            assert!(
                !inner.session.enables_audio(),
                "enable-audio was not turned off after the display opened without a playback channel"
            );
        });
    }

    /// Task A3, row S4: a RecordChannel is never kept, with or without
    /// a sink.
    #[test]
    fn s4_record_channel_never_kept() {
        on_thread(move || {
            let (inner, _log) = test_inner_with_sound(30);

            let channel = Channel::new(&inner.session, Channel::string_to_type("record"), 0);
            new_channel(&inner, &channel);

            assert!(
                !inner
                    .channels
                    .borrow()
                    .iter()
                    .any(|c| c.is::<RecordChannel>()),
                "the record channel was kept"
            );
        });
    }

    /// Task A3, row S5: ErrorIo and Closed on the playback channel: the
    /// sink gets exactly one Stop, and the session is not ended.
    #[test]
    fn s5_playback_error_sends_one_stop_and_session_goes_on() {
        on_thread(move || {
            let (inner, log) = test_inner_with_sound(30);

            let channel = Channel::new(&inner.session, Channel::string_to_type("playback"), 0);
            new_channel(&inner, &channel);

            channel_event(&inner, &channel, ChannelEvent::ErrorIo);
            channel_event(&inner, &channel, ChannelEvent::Closed);

            assert_eq!(
                stop_count(&log),
                1,
                "the sink did not get exactly one Stop"
            );
            assert!(
                !inner.closed.get(),
                "the session was ended by a playback channel error"
            );
            // As in S1: let the channel and the session go through the
            // library's teardown before the test objects drop.
            drop(channel);
            inner.session.disconnect();
        });
    }

    /// Task A3, row S6: after mark_closed, the sink got Stop.
    #[test]
    fn s6_mark_closed_sends_stop_to_sink() {
        on_thread(move || {
            let (inner, log) = test_inner_with_sound(30);

            mark_closed(&inner);

            assert_eq!(stop_count(&log), 1, "the sink did not get Stop after mark_closed");
        });
    }
}
