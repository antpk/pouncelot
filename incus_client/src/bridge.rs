//! A private local socket that carries SPICE connections over the
//! Incus websockets (epic-spice-sources, story 2; plan rows O8, O10).
//!
//! [`Bridge::open`] opens one console and listens on a socket in a
//! new private folder; every connection accepted there is carried over
//! one data websocket of that console, and the control websocket stays
//! open while the bridge lives.

use std::path::Path;

#[cfg(unix)]
use std::path::PathBuf;

#[cfg(unix)]
use std::sync::{Arc, Mutex};

use crate::api::{ApiError, Server};

#[cfg(unix)]
use crate::api::{Console, Socket};

use crate::files::Remote;

/// The most bytes read from one socket connection at a time; more
/// arrives as further websocket messages.
#[cfg(unix)]
const MAX_CHUNK: usize = 64 * 1024;

/// The most bytes a socket path may hold; the SPICE driver refuses
/// longer ones.
#[cfg(unix)]
const MAX_SOCKET_PATH: usize = 100;

/// One open console carried over a private local socket. Dropping the
/// bridge stops its runtime in the background and removes the folder;
/// the orderly end (plan row O8) comes with a later task.
#[cfg(unix)]
pub struct Bridge {
    socket_path: PathBuf,
    /// Held so the folder is removed when the bridge is dropped.
    #[allow(dead_code)]
    folder: tempfile::TempDir,
    runtime: Option<tokio::runtime::Runtime>,
    /// Held so the control websocket stays open while the bridge lives.
    #[allow(dead_code)]
    console: Arc<Console>,
    error: Arc<Mutex<Option<ApiError>>>,
}

#[cfg(unix)]
impl Bridge {
    /// Opens the console of `instance` and listens on a private local
    /// socket in a new folder. An ordinary function that blocks, for a
    /// worker thread.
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
        let started = runtime.block_on(async {
            let console = server.open_console(project, instance).await?;
            let (folder, socket_path) = make_folder()?;
            let listener = tokio::net::UnixListener::bind(&socket_path)
                .map_err(|_| ApiError::LocalSocket)?;
            let console = Arc::new(console);
            tokio::spawn(accept_loop(
                listener,
                Arc::clone(&console),
                Arc::clone(&error),
            ));
            Ok::<(tempfile::TempDir, PathBuf, Arc<Console>), ApiError>((
                folder,
                socket_path,
                console,
            ))
        });
        match started {
            Ok((folder, socket_path, console)) => Ok(Bridge {
                socket_path,
                folder,
                runtime: Some(runtime),
                console,
                error,
            }),
            Err(error) => {
                runtime.shutdown_background();
                Err(error)
            }
        }
    }

    /// The socket the SPICE driver connects to.
    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    /// The first error any data channel met, if one was met.
    pub fn error(&self) -> Option<ApiError> {
        let guard = self
            .error
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.clone()
    }
}

#[cfg(unix)]
impl Drop for Bridge {
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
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

/// Accepts connections until the runtime ends; each one gets its own
/// task and its own data websocket.
#[cfg(unix)]
async fn accept_loop(
    listener: tokio::net::UnixListener,
    console: Arc<Console>,
    error: Arc<Mutex<Option<ApiError>>>,
) {
    loop {
        let Ok((stream, _)) = listener.accept().await else {
            break;
        };
        let console = Arc::clone(&console);
        let error = Arc::clone(&error);
        tokio::spawn(async move {
            let channel = match console.open_channel().await {
                Ok(channel) => channel,
                Err(failed) => {
                    // The first error of any channel decides the
                    // status (plan row O10); later ones are dropped.
                    let mut guard = error
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    if guard.is_none() {
                        *guard = Some(failed);
                    }
                    return;
                }
            };
            carry(stream, channel).await;
        });
    }
}

/// How long the server gets to answer the close frame.
#[cfg(unix)]
const CLOSE_LIMIT: std::time::Duration = std::time::Duration::from_millis(500);

/// Carries one connection both ways: socket bytes become binary messages,
/// binary messages are written to the socket. The directions run side by
/// side, so a slow reader on one side never holds up the other direction.
#[cfg(unix)]
async fn carry(stream: tokio::net::UnixStream, channel: Socket) {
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
            let _ = sink.send(Message::Close(None)).await;
        });
        let down = std::pin::pin!(async {
            while let Some(Ok(message)) = messages.next().await {
                let bytes = match message {
                    Message::Binary(bytes) => bytes,
                    Message::Close(_) => break,
                    _ => continue,
                };
                if sock_write.write_all(&bytes).await.is_err() {
                    // The socket is gone: `up` ends by itself.
                    return std::future::pending().await;
                }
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

/// No local sockets off unix; every opening gives
/// [`ApiError::LocalSocket`].
#[cfg(not(unix))]
pub struct Bridge;

#[cfg(not(unix))]
impl Bridge {
    /// Never available off unix; gives [`ApiError::LocalSocket`].
    pub fn open(
        _dir: &Path,
        _remote: &Remote,
        _project: &str,
        _instance: &str,
    ) -> Result<Bridge, ApiError> {
        Err(ApiError::LocalSocket)
    }

    /// Never available off unix; gives [`ApiError::LocalSocket`].
    #[doc(hidden)]
    pub fn open_console(
        _server: Server,
        _project: &str,
        _instance: &str,
    ) -> Result<Bridge, ApiError> {
        Err(ApiError::LocalSocket)
    }

    /// Always empty; a bridge never opens off unix.
    pub fn socket_path(&self) -> &Path {
        Path::new("")
    }

    /// Always `None` off unix.
    pub fn error(&self) -> Option<ApiError> {
        None
    }
}
