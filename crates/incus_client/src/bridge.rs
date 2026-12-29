//! A private local socket that carries SPICE connections over the
//! Incus websockets (epic-spice-sources, story 2; plan rows O7, O8, O10).
//!
//! [`Bridge::open`] opens one console and listens on a socket in a
//! new private folder; every connection accepted there is carried over
//! one data websocket of that console, and the control websocket stays
//! open while the bridge lives. When the server ends the control
//! websocket, every connection is cut at once (plan row O7); dropping
//! the bridge lets the connections finish what they hold, then cuts
//! them, ends the runtime and removes the folder (plan row O8).

use std::path::Path;

#[cfg(unix)]
use std::path::PathBuf;

#[cfg(any(unix, windows))]
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

#[cfg(any(unix, windows))]
use std::sync::{mpsc, Arc, Mutex};

#[cfg(windows)]
use std::time::Duration;

use crate::api::{ApiError, Server};

#[cfg(any(unix, windows))]
use crate::api::{Console, Socket};

#[cfg(any(unix, windows))]
use tokio::io::{AsyncRead, AsyncWrite};

#[cfg(any(unix, windows))]
use tokio::sync::watch;

use crate::files::Remote;

/// The most bytes read from one socket connection at a time; more
/// arrives as further websocket messages.
#[cfg(any(unix, windows))]
const MAX_CHUNK: usize = 64 * 1024;

/// The most bytes a socket path may hold; the SPICE driver refuses
/// longer ones.
#[cfg(unix)]
const MAX_SOCKET_PATH: usize = 100;

/// How far the bridge has come on its way to the end (plan row O8).
/// The stages only ever move forward: Run, then Finish, then Cut.
#[cfg(any(unix, windows))]
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Stage {
    /// Normal: accept connections and carry them.
    Run,
    /// The bridge is dropped: channels finish what they hold.
    Finish,
    /// Everything stops at once; the control websocket gets a close.
    Cut,
}

/// One open console carried over a private local socket on Unix, or over
/// ready socket pairs on Windows. Dropping the bridge lets the connections
/// finish what they hold, then cuts them, ends the runtime and removes the
/// folder on Unix (plan row O8).
#[cfg(any(unix, windows))]
pub struct Bridge {
    #[cfg(unix)]
    socket_path: PathBuf,
    /// Held so the folder is removed when the bridge is dropped.
    #[cfg(unix)]
    folder: Option<tempfile::TempDir>,
    /// The ready socket pairs on Windows; what the SPICE driver gets.
    #[cfg(windows)]
    sockets: ChannelSockets,
    runtime: Option<tokio::runtime::Runtime>,
    /// The first error any data channel met, if one was met.
    error: Arc<Mutex<Option<ApiError>>>,
    /// Set when the control websocket ended by itself (plan row O7).
    ended: Arc<AtomicBool>,
    /// Tells the tasks how far the end has come.
    stage_tx: watch::Sender<Stage>,
    /// The channel tasks still running; the end waits for zero.
    running: Arc<AtomicUsize>,
    /// One message when the accept loop has drained and stopped.
    #[cfg(unix)]
    accept_done: Option<mpsc::Receiver<()>>,
    /// One message when the last channel task ended.
    chan_done: Option<mpsc::Receiver<()>>,
    /// One message when the control task ended.
    control_done: Option<mpsc::Receiver<()>>,
}

#[cfg(any(unix, windows))]
impl Bridge {
    /// Opens the console of `instance` and listens on a private local
    /// socket in a new folder on Unix, or makes five ready socket pairs on
    /// Windows. An ordinary function that blocks, for a worker thread.
    pub fn open(
        dir: &Path,
        remote: &Remote,
        project: &str,
        instance: &str,
    ) -> Result<Bridge, ApiError> {
        let server = Server::new(dir, remote)?;
        Self::open_console(server, project, instance)
    }

    /// The same work with a ready server; hidden, so tests can set the
    /// limit.
    #[doc(hidden)]
    pub fn open_console(
        server: Server,
        project: &str,
        instance: &str,
    ) -> Result<Bridge, ApiError> {
        // The end of the program waits for this one too.
        let _opening = Ending::new();
        
        // On Windows, make the socket pairs first, before the runtime and
        // before asking the server.
        #[cfg(windows)]
        let pairs = {
            const PAIR_LIMIT: Duration = Duration::from_secs(2);
            match crate::socket_pair::make_pairs(CHANNELS, PAIR_LIMIT) {
                Ok(pairs) => pairs,
                Err(e) => {
                    log::warn!("could not make the socket pairs: {}", e.kind());
                    return Err(ApiError::LocalSocket);
                }
            }
        };
        
        let runtime = match tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
        {
            Ok(runtime) => runtime,
            // One that cannot be built is as good as unreachable, as
            // in `api::list_all`.
            Err(_) => return Err(ApiError::Unreachable),
        };
        let error = Arc::new(Mutex::new(None));
        let ended = Arc::new(AtomicBool::new(false));
        let (stage_tx, stage_rx) = watch::channel(Stage::Run);
        let running = Arc::new(AtomicUsize::new(0));
        #[cfg(unix)]
        let (accept_done_tx, accept_done) = mpsc::channel::<()>();
        let (chan_done_tx, chan_done) = mpsc::channel::<()>();
        let (control_done_tx, control_done) = mpsc::channel::<()>();
        
        #[cfg(windows)]
        let handle = runtime.handle().clone();
        
        let started = runtime.block_on(async {
            let mut console = server.open_console(project, instance).await?;
            
            #[cfg(unix)]
            let (folder, socket_path) = make_folder()?;
            #[cfg(unix)]
            let listener = tokio::net::UnixListener::bind(&socket_path)
                .map_err(|_| ApiError::LocalSocket)?;
            
            // The control task owns the control websocket; when the
            // server ends it, every channel is cut at once (plan row O7).
            let control = console.take_control();
            let console = Arc::new(console);
            
            #[cfg(unix)]
            tokio::spawn(accept_loop(
                listener,
                Arc::clone(&console),
                Arc::clone(&error),
                stage_rx.clone(),
                Arc::clone(&running),
                accept_done_tx,
                chan_done_tx,
            ));
            
            #[cfg(windows)]
            let stage_rx_for_sockets = stage_rx.clone();
            
            if let Some(control) = control {
                tokio::spawn(control_task(
                    control,
                    stage_tx.clone(),
                    stage_rx,
                    Arc::clone(&ended),
                    control_done_tx,
                ));
            } else {
                // Never met: a fresh console always has its control.
                let _ = control_done_tx.send(());
            }
            
            #[cfg(unix)]
            {
                Ok::<(tempfile::TempDir, PathBuf), ApiError>((folder, socket_path))
            }
            #[cfg(windows)]
            {
                let sockets = ChannelSockets::new(
                    pairs,
                    handle,
                    Arc::clone(&console),
                    Arc::clone(&error),
                    stage_rx_for_sockets,
                    Arc::clone(&running),
                    chan_done_tx,
                );
                Ok::<ChannelSockets, ApiError>(sockets)
            }
        });
        
        match started {
            #[cfg(unix)]
            Ok((folder, socket_path)) => Ok(Bridge {
                socket_path,
                folder: Some(folder),
                runtime: Some(runtime),
                error,
                ended,
                stage_tx,
                running,
                accept_done: Some(accept_done),
                chan_done: Some(chan_done),
                control_done: Some(control_done),
            }),
            #[cfg(windows)]
            Ok(sockets) => Ok(Bridge {
                sockets,
                runtime: Some(runtime),
                error,
                ended,
                stage_tx,
                running,
                chan_done: Some(chan_done),
                control_done: Some(control_done),
            }),
            Err(error) => {
                runtime.shutdown_background();
                Err(error)
            }
        }
    }

    /// The socket the SPICE driver connects to. Unix only.
    #[cfg(unix)]
    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    /// The ready socket pairs the SPICE driver takes from. Windows only.
    #[cfg(windows)]
    pub fn channel_sockets(&self) -> ChannelSockets {
        self.sockets.clone()
    }

    /// The first error any data channel met, if one was met. `None` once
    /// the server ended the console: channels it refuses on the way down
    /// say nothing about the VM.
    pub fn error(&self) -> Option<ApiError> {
        if self.has_ended() {
            return None;
        }
        let guard = self
            .error
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.clone()
    }

    /// Whether the control websocket ended by itself; every connection
    /// was cut at once when it did (plan row O7).
    pub fn has_ended(&self) -> bool {
        self.ended.load(Ordering::SeqCst)
    }
}

/// How long the accept loop gets to drain what is queued (plan row O8).
#[cfg(unix)]
const ACCEPT_WAIT: std::time::Duration = std::time::Duration::from_millis(100);

/// How long the channels get to finish what they hold (plan row O8).
#[cfg(any(unix, windows))]
const CHANNEL_WAIT: std::time::Duration = std::time::Duration::from_millis(650);

/// How long the control websocket gets to answer its close (plan row O8).
#[cfg(any(unix, windows))]
const CONTROL_WAIT: std::time::Duration = std::time::Duration::from_millis(250);

/// How long a drop waits for the end thread (plan row O8).
#[cfg(any(unix, windows))]
const DROP_WAIT: std::time::Duration = std::time::Duration::from_millis(300);

#[cfg(any(unix, windows))]
impl Drop for Bridge {
    fn drop(&mut self) {
        // On Windows, take the ready sockets out first so no new channel
        // can be started.
        #[cfg(windows)]
        {
            let guard = self
                .sockets
                .0
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            // Drop the Ready so the pairs and the channel are gone.
            drop(guard);
        }
        // Finish first: no channel is accepted after this point, and
        // the stages never move back (plan row O8).
        self.stage_tx
            .send_modify(|stage| *stage = (*stage).max(Stage::Finish));
        let mut ending = EndingRuntime(self.runtime.take());
        #[cfg(unix)]
        let folder = self.folder.take();
        let counted = Ending::new();
        let running = Arc::clone(&self.running);
        let stage_tx = self.stage_tx.clone();
        #[cfg(unix)]
        let accept_done = self.accept_done.take();
        let chan_done = self.chan_done.take();
        let control_done = self.control_done.take();
        let (end_done_tx, end_done) = mpsc::channel::<()>();
        let started = std::thread::Builder::new()
            .name("incus-bridge-end".to_owned())
            .spawn(move || {
                // The accept loop drains what is queued before it stops;
                // wait for that so the count below is complete.
                #[cfg(unix)]
                if let Some(accept_done) = accept_done {
                    let _ = accept_done.recv_timeout(ACCEPT_WAIT);
                }
                // The channels finish what they hold, for at most
                // CHANNEL_WAIT; whatever is still carrying stops at Cut.
                if let Some(chan_done) = chan_done {
                    // Messages from earlier may still be queued, so the count
                    // decides.
                    let deadline = std::time::Instant::now() + CHANNEL_WAIT;
                    while running.load(Ordering::SeqCst) > 0 {
                        let left = deadline.saturating_duration_since(std::time::Instant::now());
                        if chan_done.recv_timeout(left).is_err() {
                            break;
                        }
                    }
                }
                stage_tx
                    .send_modify(|stage| *stage = (*stage).max(Stage::Cut));
                // The control websocket answers its close, for at most
                // CONTROL_WAIT; the runtime ends whatever is left.
                if let Some(control_done) = control_done {
                    let _ = control_done.recv_timeout(CONTROL_WAIT);
                }
                ending.shutdown();
                #[cfg(unix)]
                drop(folder);
                drop(counted);
                let _ = end_done_tx.send(());
            });
        match started {
            Ok(_) => {
                // The end runs on its own thread; wait for it, for at
                // most DROP_WAIT, and leave it to finish on its own.
                let _ = end_done.recv_timeout(DROP_WAIT);
            }
            Err(_) => {
                // The thread never started; the closure went with it,
                // so the runtime shuts down without blocking.
                log::debug!("the bridge end thread could not start");
            }
        }
    }
}

/// Bridges being opened, and those dropped and still ending.
#[cfg(any(unix, windows))]
static ENDING: AtomicUsize = AtomicUsize::new(0);

#[cfg(any(unix, windows))]
struct Ending;

#[cfg(any(unix, windows))]
impl Ending {
    fn new() -> Self {
        ENDING.fetch_add(1, Ordering::SeqCst);
        Self
    }
}

#[cfg(any(unix, windows))]
impl Drop for Ending {
    fn drop(&mut self) {
        ENDING.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Waits until no bridge is opening or ending, for at most `limit`; for the
/// end of the program, which would cut them short. False when time ran out.
#[cfg(any(unix, windows))]
pub fn wait_for_ends(limit: std::time::Duration) -> bool {
    let deadline = std::time::Instant::now() + limit;
    while ENDING.load(Ordering::SeqCst) > 0 {
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    true
}

/// The runtime on its way to the end thread. If the thread never
/// starts, dropping this shuts the runtime down without blocking.
#[cfg(any(unix, windows))]
struct EndingRuntime(Option<tokio::runtime::Runtime>);

#[cfg(any(unix, windows))]
impl EndingRuntime {
    /// Shuts the runtime down in the background, if it is still held.
    fn shutdown(&mut self) {
        if let Some(runtime) = self.0.take() {
            runtime.shutdown_background();
        }
    }
}

#[cfg(any(unix, windows))]
impl Drop for EndingRuntime {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Makes the private folder and checks the socket path. The mode is
/// given at creation, so no window exists where another user could see
/// the folder; the folder is removed when its value is dropped.
#[cfg(unix)]
fn make_folder() -> Result<(tempfile::TempDir, PathBuf), ApiError> {
    use std::os::unix::fs::PermissionsExt;
    let base = match std::env::var_os("XDG_RUNTIME_DIR") {
        Some(dir) => {
            let path = PathBuf::from(dir);
            if path.is_absolute() && path.is_dir() {
                path
            } else {
                std::env::temp_dir()
            }
        }
        None => std::env::temp_dir(),
    };
    let folder = tempfile::Builder::new()
        .prefix("pouncelot-")
        .permissions(PermissionsExt::from_mode(0o700))
        .tempdir_in(base)
        .map_err(|_| ApiError::LocalSocket)?;
    let socket_path = folder.path().join("s");
    if socket_path.as_os_str().len() >= MAX_SOCKET_PATH || socket_path.to_str().is_none() {
        return Err(ApiError::LocalSocket);
    }
    Ok((folder, socket_path))
}

/// The number of channels the Windows bridge makes socket pairs for:
/// main, display, cursor, inputs and playback.
#[cfg(windows)]
const CHANNELS: usize = 5;

/// Accepts connections while the bridge runs; each one gets its own
/// task and its own data websocket. When the stage moves on, the
/// connections already queued still carry what their sockets hold, so
/// they are drained before the loop stops.
#[cfg(unix)]
async fn accept_loop(
    listener: tokio::net::UnixListener,
    console: Arc<Console>,
    error: Arc<Mutex<Option<ApiError>>>,
    stage_rx: watch::Receiver<Stage>,
    running: Arc<AtomicUsize>,
    accept_done_tx: mpsc::Sender<()>,
    chan_done: mpsc::Sender<()>,
) {
    use futures_util::future::{select, Either};
    let mut drained = false;
    loop {
        // The clone keeps the loop's own receiver free while `changed`
        // holds this one.
        let mut watch_rx = stage_rx.clone();
        let accepted = std::pin::pin!(listener.accept());
        let changed = std::pin::pin!(watch_rx.changed());
        match select(accepted, changed).await {
            Either::Left((Ok((stream, _)), _)) => {
                spawn_channel(stream, &console, &error, &stage_rx, &running, &chan_done);
            }
            Either::Left((Err(_), _)) => break,
            // The stage moved on; stop accepting new connections, but
            // drain the ones already queued just below.
            Either::Right((Ok(()), _)) => {
                drained = true;
                break;
            }
            // Every sender is gone; nothing can change the stage now.
            Either::Right((Err(_), _)) => break,
        }
    }
    // Connections still queued hold bytes that must go out. They are taken
    // from the kernel itself: tokio may not have heard of them yet.
    if let (true, Ok(listener)) = (drained, listener.into_std()) {
        while let Ok((stream, _)) = listener.accept() {
            let stream = stream
                .set_nonblocking(true)
                .and_then(|()| tokio::net::UnixStream::from_std(stream));
            if let Ok(stream) = stream {
                spawn_channel(stream, &console, &error, &stage_rx, &running, &chan_done);
            }
        }
    }
    // The end thread waits for this before it reads the count, so no
    // established connection is missed by the drain above.
    let _ = accept_done_tx.send(());
}

/// Spawns the task that carries one connection over its own data
/// websocket; the task counts itself down at whatever its end is.
#[cfg(any(unix, windows))]
fn spawn_channel<S: AsyncRead + AsyncWrite + Send + 'static>(
    stream: S,
    console: &Arc<Console>,
    error: &Arc<Mutex<Option<ApiError>>>,
    stage_rx: &watch::Receiver<Stage>,
    running: &Arc<AtomicUsize>,
    chan_done: &mpsc::Sender<()>,
) {
    use futures_util::future::{select, Either};
    let console = Arc::clone(console);
    let error = Arc::clone(error);
    let stage_rx = stage_rx.clone();
    let running = Arc::clone(running);
    let chan_done = chan_done.clone();
    running.fetch_add(1, Ordering::SeqCst);
    tokio::spawn(async move {
        let mut stage_rx = stage_rx;
        // Counts the task down at whatever its end is.
        let _counted = Counted { running, chan_done };
        // At Cut the connection never starts; at Finish it still
        // carries what its socket holds (plan row O8).
        if *stage_rx.borrow() == Stage::Cut {
            return;
        }
        // A server that ends the console also ends a half-open channel.
        let opened = {
            let opening = std::pin::pin!(console.open_channel());
            let cut = std::pin::pin!(stage_rx.wait_for(|stage| *stage == Stage::Cut));
            match select(opening, cut).await {
                Either::Left((opened, _)) => opened,
                Either::Right(_) => return,
            }
        };
        let channel = match opened {
            Ok(channel) => channel,
            Err(failed) => {
                // The first error of any channel decides the status
                // (plan row O10); later ones are dropped.
                let mut guard = error
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if guard.is_none() {
                    *guard = Some(failed);
                }
                return;
            }
        };
        // At Cut the connection stops at once; otherwise the carry runs
        // its course (plan row O8).
        let carry = std::pin::pin!(carry(stream, channel));
        let cut = std::pin::pin!(stage_rx.wait_for(|stage| *stage == Stage::Cut));
        let _ = select(carry, cut).await;
    });
}

/// Counts one channel task down at its end; the last one tells the
/// end thread that every channel is gone.
#[cfg(any(unix, windows))]
struct Counted {
    running: Arc<AtomicUsize>,
    chan_done: mpsc::Sender<()>,
}

#[cfg(any(unix, windows))]
impl Drop for Counted {
    fn drop(&mut self) {
        if self.running.fetch_sub(1, Ordering::SeqCst) == 1 {
            let _ = self.chan_done.send(());
        }
    }
}

/// Owns the control websocket and reads it until it ends; when the
/// server ends it, every channel is cut at once (plan row O7). At Cut
/// it answers with a close frame of its own and goes.
#[cfg(any(unix, windows))]
async fn control_task(
    mut ws: Socket,
    stage_tx: watch::Sender<Stage>,
    mut stage_rx: watch::Receiver<Stage>,
    ended: Arc<AtomicBool>,
    done: mpsc::Sender<()>,
) {
    use futures_util::future::{select, Either};
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;
    // True while the websocket ended by itself, not at our Cut.
    let by_server = loop {
        let next = std::pin::pin!(ws.next());
        let cut = std::pin::pin!(stage_rx.wait_for(|stage| *stage == Stage::Cut));
        match select(next, cut).await {
            Either::Left((msg, _)) => match msg {
                None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break true,
                Some(Ok(_)) => {}
            },
            Either::Right(_) => break false,
        }
    };
    if by_server {
        log::debug!("the control websocket ended; cutting every connection");
        ended.store(true, Ordering::SeqCst);
        // Once the bridge is dropped its end thread decides when to cut.
        stage_tx.send_if_modified(|stage| {
            let running = *stage == Stage::Run;
            if running {
                *stage = Stage::Cut;
            }
            running
        });
    }
    // Answer any close with a close frame, then go; the end thread
    // waits for this message (plan row O8).
    let _ = ws.send(Message::Close(None)).await;
    let _ = done.send(());
}

/// How long the server gets to answer the close frame.
#[cfg(any(unix, windows))]
const CLOSE_LIMIT: std::time::Duration = std::time::Duration::from_millis(500);

/// Carries one connection both ways: socket bytes become binary messages,
/// binary messages are written to the socket. The directions run side by
/// side, so a slow reader on one side never holds up the other direction.
#[cfg(any(unix, windows))]
async fn carry<S: AsyncRead + AsyncWrite>(stream: S, channel: Socket) {
    use futures_util::future::{select, Either};
    use futures_util::{SinkExt, StreamExt};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio_tungstenite::tungstenite::{Bytes, Message};

    let (mut sock_read, mut sock_write) = tokio::io::split(stream);
    let (mut sink, mut messages) = channel.split();
    let finished = {
        let up = std::pin::pin!(async {
            let mut buf = vec![0u8; MAX_CHUNK];
            while let Ok(size @ 1..) = sock_read.read(&mut buf).await {
                let message = Message::Binary(Bytes::copy_from_slice(&buf[..size]));
                if sink.send(message).await.is_err() {
                    return;
                }
            }
            // Everything read has been sent.
            let _ = tokio::time::timeout(CLOSE_LIMIT, sink.send(Message::Close(None))).await;
        });
        let down = std::pin::pin!(async {
            let mut socket_open = true;
            while let Some(Ok(message)) = messages.next().await {
                let bytes = match message {
                    Message::Binary(bytes) => bytes,
                    Message::Close(_) => break,
                    _ => continue,
                };
                // With the socket gone `up` ends by itself; until then the
                // server must not get stuck on what nobody reads.
                socket_open = socket_open && sock_write.write_all(&bytes).await.is_ok();
            }
            let _ = sock_write.shutdown().await;
        });
        matches!(select(up, down).await, Either::Left(_))
    };
    if finished {
        // Closing TCP with unread pictures would reset the connection, and
        // the server could lose the last input: read until it answers.
        let rest = async { while let Some(Ok(_)) = messages.next().await {} };
        let _ = tokio::time::timeout(CLOSE_LIMIT, rest).await;
    }
}

/// What the SPICE driver takes ready socket pairs from on Windows. One
/// `ChannelSockets` holds the pairs; `take()` gives one end at a time and
/// starts carrying the other.
#[cfg(windows)]
#[derive(Clone)]
pub struct ChannelSockets(Arc<Mutex<Option<Ready>>>);

/// What `spawn_channel` needs, kept with the unused pairs.
#[cfg(windows)]
struct Ready {
    pairs: Vec<crate::socket_pair::SocketPair>,
    handle: tokio::runtime::Handle,
    console: Arc<Console>,
    error: Arc<Mutex<Option<ApiError>>>,
    stage_rx: watch::Receiver<Stage>,
    running: Arc<AtomicUsize>,
    chan_done: mpsc::Sender<()>,
}

#[cfg(windows)]
impl ChannelSockets {
    fn new(
        pairs: Vec<crate::socket_pair::SocketPair>,
        handle: tokio::runtime::Handle,
        console: Arc<Console>,
        error: Arc<Mutex<Option<ApiError>>>,
        stage_rx: watch::Receiver<Stage>,
        running: Arc<AtomicUsize>,
        chan_done: mpsc::Sender<()>,
    ) -> Self {
        let ready = Ready {
            pairs,
            handle,
            console,
            error,
            stage_rx,
            running,
            chan_done,
        };
        Self(Arc::new(Mutex::new(Some(ready))))
    }

    /// Takes one ready socket and starts carrying the other end. Returns
    /// `None` when the pairs are used up, when the bridge has been dropped,
    /// or when the stage is no longer `Run`. Never waits for the network.
    pub fn take(&self) -> Option<std::net::TcpStream> {
        let mut guard = self
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let ready = guard.as_mut()?;
        if *ready.stage_rx.borrow() != Stage::Run {
            return None;
        }
        let pair = ready.pairs.pop()?;
        let ours = match pair.ours.set_nonblocking(true) {
            Ok(()) => pair.ours,
            Err(_) => return None,
        };
        let tokio_stream = {
            let _guard = ready.handle.enter();
            match tokio::net::TcpStream::from_std(ours) {
                Ok(stream) => stream,
                Err(_) => return None,
            }
        };
        spawn_channel(
            tokio_stream,
            &ready.console,
            &ready.error,
            &ready.stage_rx,
            &ready.running,
            &ready.chan_done,
        );
        Some(pair.theirs)
    }
}