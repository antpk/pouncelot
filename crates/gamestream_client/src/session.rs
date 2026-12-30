//! GameStream session management: owns a dedicated thread running
//! `LiStartConnection`, exposes bounded channels for video/audio frames,
//! and enforces a process-wide single-session guard.

use std::ffi::CString;
use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread::JoinHandle;

use crossbeam::channel::{Receiver, Sender};

use crate::error::SessionError;
use crate::host::ServerInfo;

/// `AUDIO_CONFIGURATION_STEREO` from Limelight.h:
/// `MAKE_AUDIO_CONFIGURATION(2, 0x3)` = `(0x3 << 16) | (2 << 8) | 0xCA`.
const AUDIO_CONFIGURATION_STEREO: i32 = (0x3 << 16) | (2 << 8) | 0xCA;

/// Configuration for a GameStream session.
#[derive(Debug, Clone)]
pub struct SessionConfig {
    /// Target width in pixels.
    pub width: u32,
    /// Target height in pixels.
    pub height: u32,
    /// Target frame rate.
    pub fps: u32,
    /// Target bitrate in kilobits per second.
    pub bitrate_kbps: u32,
    /// Application ID (from `/applist`).
    pub app_id: u32,
    /// Codecs to offer the host, as a `VIDEO_FORMAT_*` bitmask
    /// (see [`VIDEO_FORMATS_AUTO`], [`VIDEO_FORMAT_H264`], [`VIDEO_FORMAT_H265`]).
    pub video_formats: i32,
    /// Take the host's sound. A GameStream host sends it either way; without
    /// this, moonlight throws the packets away and none reach
    /// [`Session::audio_receiver`].
    pub audio: bool,
}

/// `VIDEO_FORMAT_H264` from Limelight.h (H.264 High profile).
pub const VIDEO_FORMAT_H264: i32 = 0x0000_0001;
/// `VIDEO_FORMAT_H265` from Limelight.h (HEVC Main profile).
pub const VIDEO_FORMAT_H265: i32 = 0x0000_0100;
/// Offer H.264 and HEVC and let the host choose. AV1 is not offered yet.
pub const VIDEO_FORMATS_AUTO: i32 = VIDEO_FORMAT_H264 | VIDEO_FORMAT_H265;

/// A decoded video frame received from the host.
#[derive(Debug, Clone)]
pub struct VideoFrame {
    /// Encoded video data (H.264 or H.265 NAL units).
    pub data: Vec<u8>,
    /// Frame type: `FRAME_TYPE_PFRAME` (0) or `FRAME_TYPE_IDR` (1).
    pub frame_type: i32,
    /// Monotonically increasing frame number.
    pub frame_number: i32,
    /// Video format: `VIDEO_FORMAT_H264` or `VIDEO_FORMAT_H265`.
    pub video_format: i32,
}

/// Connection lifecycle events.
#[derive(Debug, Clone)]
pub enum SessionEvent {
    /// A stage started (see `STAGE_*` constants).
    StageStarting {
        /// Stage number.
        stage: i32,
    },
    /// A stage completed successfully.
    StageComplete {
        /// Stage number.
        stage: i32,
    },
    /// A stage failed with the given error code.
    StageFailed {
        /// Stage number.
        stage: i32,
        /// Error code.
        code: i32,
    },
    /// The connection started (video/audio streaming began).
    ConnectionStarted,
    /// The connection terminated with the given code.
    ConnectionTerminated {
        /// Termination code (0 = clean shutdown).
        code: i32,
    },
    /// Connection status update (see `CONN_STATUS_*` constants).
    ConnectionStatusUpdate {
        /// Status code.
        status: i32,
    },
}

/// Internal state shared with C trampolines.
struct SessionHandlers {
    video_tx: Sender<VideoFrame>,
    audio_tx: Sender<Vec<u8>>,
    event_tx: Sender<SessionEvent>,
    /// The Opus configuration moonlight negotiated, set in `ar_init`. `None`
    /// until the audio stream is set up, so callers wait for the real one
    /// (including its channel `mapping`) instead of using a guess.
    opus_config: Option<moonlight_sys::OPUS_MULTISTREAM_CONFIGURATION>,
}

/// Resets the process-wide session state when the session thread exits by
/// any path, so a failed or finished session never blocks the next one.
struct SessionThreadCleanup;

impl Drop for SessionThreadCleanup {
    fn drop(&mut self) {
        if let Some(cell) = HANDLERS.get() {
            if let Ok(mut lock) = cell.lock() {
                *lock = None;
            }
        }
        if let Some(guard) = ACTIVE_SESSION.get() {
            if let Ok(mut lock) = guard.lock() {
                *lock = None;
            }
        }
        SESSION_STATE.store(2, Ordering::SeqCst);
    }
}

/// Process-wide handler registry (single-session invariant).
static HANDLERS: OnceLock<Mutex<Option<SessionHandlers>>> = OnceLock::new();

/// Process-wide session guard (prevents concurrent sessions).
static ACTIVE_SESSION: OnceLock<Mutex<Option<()>>> = OnceLock::new();

/// Session state: 0 = starting, 1 = connected, 2 = stopped.
static SESSION_STATE: AtomicI32 = AtomicI32::new(0);

/// Flag set by `stop()` to request termination.
static STOP_FLAG: AtomicBool = AtomicBool::new(false);

/// Set by `connectionTerminated` when the host ends the stream or the
/// connection drops; wakes the session thread so it can clean up.
static TERMINATED: AtomicBool = AtomicBool::new(false);

/// Codec moonlight negotiated with the host (`VIDEO_FORMAT_*`), recorded in
/// `dr_setup` and attached to every frame so the decoder knows what it gets.
static VIDEO_FORMAT: AtomicI32 = AtomicI32::new(0);

/// Owns a GameStream session running on a dedicated thread.
///
/// Drop calls [`Session::stop`] to cleanly terminate the session.
#[derive(Debug)]
pub struct Session {
    join_handle: Option<JoinHandle<()>>,
    video_rx: Receiver<VideoFrame>,
    audio_rx: Receiver<Vec<u8>>,
    event_rx: Receiver<SessionEvent>,
}

impl Session {
    /// Start a new GameStream session.
    ///
    /// Fails with [`SessionError::SessionAlreadyActive`] if another session
    /// is already running in this process.
    ///
    /// # Safety
    ///
    /// The caller must ensure `host_info` and `session_url` remain valid
    /// until the session stops. The session thread takes ownership of
    /// cloned CStrings internally.
    pub fn start(
        host_info: &ServerInfo,
        address: &str,
        session_url: &str,
        config: &SessionConfig,
        rikey: &[u8; 16],
    ) -> Result<Self, SessionError> {
        // Build every C string up front, before taking the single-session
        // guard, so a bad value fails cleanly instead of stranding the guard.
        // `address` is the host the user configured (IP or DNS name) — not
        // /serverinfo's <hostname>, which the client may not be able to resolve.
        let to_c = |what: &str, value: &str| {
            CString::new(value).map_err(|_| {
                SessionError::ConnectionFailed(format!("{what} contains a NUL byte"))
            })
        };
        let address = to_c("address", address)?;
        let app_version = to_c("appversion", &host_info.appversion)?;
        let gfe_version = to_c("gfe_version", host_info.gfe_version.as_deref().unwrap_or("3.0.0"))?;
        let rtsp_url = to_c("session_url", session_url)?;

        // Enforce single-session guard.
        let guard = ACTIVE_SESSION.get_or_init(|| Mutex::new(None));
        let mut guard_lock = guard
            .lock()
            .map_err(|_| SessionError::ConnectionFailed("guard lock poisoned".into()))?;
        if guard_lock.is_some() {
            return Err(SessionError::SessionAlreadyActive);
        }
        *guard_lock = Some(());
        drop(guard_lock);

        // Reset state.
        SESSION_STATE.store(0, Ordering::SeqCst);
        STOP_FLAG.store(false, Ordering::SeqCst);
        TERMINATED.store(false, Ordering::SeqCst);
        VIDEO_FORMAT.store(0, Ordering::SeqCst);

        // Create channels.
        let (video_tx, video_rx) = crossbeam::channel::bounded(8);
        let (audio_tx, audio_rx) = crossbeam::channel::bounded(16);
        let (event_tx, event_rx) = crossbeam::channel::unbounded();

        // Install handlers for trampolines.
        let handlers = SessionHandlers {
            video_tx,
            audio_tx,
            event_tx,
            opus_config: None,
        };
        let handlers_cell = HANDLERS.get_or_init(|| Mutex::new(None));
        match handlers_cell.lock() {
            Ok(mut handlers_lock) => *handlers_lock = Some(handlers),
            Err(_) => {
                if let Ok(mut lock) = guard.lock() {
                    *lock = None;
                }
                return Err(SessionError::ConnectionFailed("handlers lock poisoned".into()));
            }
        }

        // Spawn the session thread. The CStrings move in (CString is Send);
        // the raw-pointer structs are built inside the thread.
        let host_info_clone = host_info.clone();
        let config_clone = config.clone();
        let rikey_clone = *rikey;

        let join_handle = std::thread::spawn(move || {
            // Reset shared state on every exit path (early return included).
            let _cleanup = SessionThreadCleanup;

            // Build SERVER_INFORMATION.
            // SAFETY: SERVER_INFORMATION is a POD struct; zeroing then setting
            // fields is sound.
            let mut server_info = unsafe { std::mem::zeroed::<moonlight_sys::SERVER_INFORMATION>() };
            // SAFETY: LiInitializeServerInformation zeroes the struct.
            unsafe { moonlight_sys::LiInitializeServerInformation(&mut server_info) };
            server_info.address = address.as_ptr();
            server_info.serverInfoAppVersion = app_version.as_ptr();
            server_info.serverInfoGfeVersion = gfe_version.as_ptr();
            server_info.rtspSessionUrl = rtsp_url.as_ptr();
            server_info.serverCodecModeSupport = host_info_clone.codec_mode_support.unwrap_or(0) as i32;

            // Build STREAM_CONFIGURATION.
            // SAFETY: STREAM_CONFIGURATION is a POD struct; zeroing then setting
            // fields is sound.
            let mut stream_config = unsafe { std::mem::zeroed::<moonlight_sys::STREAM_CONFIGURATION>() };
            // SAFETY: LiInitializeStreamConfiguration zeroes the struct.
            unsafe { moonlight_sys::LiInitializeStreamConfiguration(&mut stream_config) };
            stream_config.width = config_clone.width as i32;
            stream_config.height = config_clone.height as i32;
            stream_config.fps = config_clone.fps as i32;
            stream_config.bitrate = config_clone.bitrate_kbps as i32;
            stream_config.packetSize = 1392;
            stream_config.streamingRemotely = 2; // STREAM_CFG_AUTO
            // AUDIO_CONFIGURATION_STEREO = MAKE_AUDIO_CONFIGURATION(2, 0x3)
            // = (0x3 << 16) | (2 << 8) | 0xCA. The low byte must be the 0xCA
            // magic or LiStartConnection rejects it with -1 before any stage.
            stream_config.audioConfiguration = AUDIO_CONFIGURATION_STEREO;
            stream_config.supportedVideoFormats = config_clone.video_formats;
            stream_config.colorSpace = 1; // COLORSPACE_REC_709
            stream_config.colorRange = 0; // COLOR_RANGE_LIMITED
            stream_config.encryptionFlags = -1i32; // ENCFLG_ALL (0xFFFFFFFF)
            // remoteInputAesKey = rikey bytes, remoteInputAesIv = 16 zero bytes.
            // The C struct uses [i8; 16], so convert from [u8; 16].
            stream_config.remoteInputAesKey = rikey_clone.map(|b| b as i8);
            stream_config.remoteInputAesIv = [0i8; 16];

            // Build callbacks.
            // SAFETY: callback structs are POD; zeroing then initializing via
            // the LiInitialize* helpers is sound.
            let mut dr_callbacks = unsafe { std::mem::zeroed::<moonlight_sys::DECODER_RENDERER_CALLBACKS>() };
            let mut ar_callbacks = audio_callbacks(config_clone.audio);
            let mut cl_callbacks =
                unsafe { std::mem::zeroed::<moonlight_sys::CONNECTION_LISTENER_CALLBACKS>() };
            // SAFETY: LiInitialize* zero the structs and set function pointers.
            unsafe {
                moonlight_sys::LiInitializeVideoCallbacks(&mut dr_callbacks);
                moonlight_sys::LiInitializeConnectionCallbacks(&mut cl_callbacks);
            }

            // Wire the trampolines (the LiInitialize* helpers only set defaults).
            dr_callbacks.setup = Some(dr_setup);
            dr_callbacks.start = Some(dr_start);
            dr_callbacks.stop = Some(dr_stop);
            dr_callbacks.cleanup = Some(dr_cleanup);
            dr_callbacks.submitDecodeUnit = Some(dr_submit_decode_unit);
            cl_callbacks.stageStarting = Some(cl_stage_starting);
            cl_callbacks.stageComplete = Some(cl_stage_complete);
            cl_callbacks.stageFailed = Some(cl_stage_failed);
            cl_callbacks.connectionStarted = Some(cl_connection_started);
            cl_callbacks.connectionTerminated = Some(cl_connection_terminated);
            cl_callbacks.connectionStatusUpdate = Some(cl_connection_status_update);

            // SAFETY: All pointers are valid for the duration of LiStartConnection.
            // The CStrings (address, app_version, gfe_version, rtsp_url) are owned
            // by this thread and dropped after LiStartConnection returns.
            // The bindgen binding expects *mut pointers.
            if STOP_FLAG.load(Ordering::SeqCst) {
                log::debug!("session stopped before LiStartConnection; not connecting");
                return;
            }
            let result = unsafe {
                moonlight_sys::LiStartConnection(
                    &mut server_info,
                    &mut stream_config,
                    &mut cl_callbacks,
                    &mut dr_callbacks,
                    // Null: moonlight puts its own callbacks there, which
                    // do nothing.
                    ar_callbacks
                        .as_mut()
                        .map_or(std::ptr::null_mut(), std::ptr::from_mut),
                    std::ptr::null_mut(), // renderContext
                    0,                    // drFlags
                    std::ptr::null_mut(), // audioContext
                    0,                    // arFlags
                )
            };

            if result != 0 {
                log::error!("LiStartConnection failed with code {result}");
                // Send error event.
                if let Some(handlers) = HANDLERS
                    .get()
                    .and_then(|cell| cell.lock().ok().and_then(|mut h| h.take()))
                {
                    let _ = handlers.event_tx.try_send(SessionEvent::ConnectionTerminated {
                        code: result,
                    });
                }
            }

            if result == 0 {
                // Connected: from here stop() no longer interrupts; this
                // thread calls LiStopConnection when it sees STOP_FLAG.
                SESSION_STATE.store(1, Ordering::SeqCst);
                // LiStartConnection returns once the stream is up; moonlight
                // keeps streaming on its own threads and calls our callbacks.
                // Keep the handlers (and so the frame channels) alive until
                // the caller stops the session or the host ends it, then tear
                // the connection down from this thread.
                while !STOP_FLAG.load(Ordering::SeqCst) && !TERMINATED.load(Ordering::SeqCst) {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                log::debug!("stopping GameStream connection");
                // SAFETY: the connection was started successfully above and is
                // stopped exactly once, from the thread that started it (never
                // from a moonlight callback).
                unsafe { moonlight_sys::LiStopConnection() };
            }

            // `_cleanup` resets HANDLERS, ACTIVE_SESSION and SESSION_STATE
            // here; the CStrings outlive LiStopConnection and drop after it.
        });

        Ok(Self {
            join_handle: Some(join_handle),
            video_rx,
            audio_rx,
            event_rx,
        })
    }

    /// Stop the session and wait for the thread to finish.
    ///
    /// If the session is still starting, calls `LiInterruptConnection`.
    /// If connected, signals the session thread, which calls `LiStopConnection`. Always joins the thread.
    pub fn stop(&mut self) -> Result<(), SessionError> {
        STOP_FLAG.store(true, Ordering::SeqCst);

        if let Some(handle) = self.join_handle.take() {
            // While the session is not yet connected (state 0) the thread may
            // be about to enter, or blocked inside, LiStartConnection.
            // LiStartConnection clears the interrupt flag on entry, so a single
            // LiInterruptConnection can be lost; repeat it until the thread
            // either finishes or reports connected (state 1), at which point
            // it sees STOP_FLAG and calls LiStopConnection itself.
            while !handle.is_finished() && SESSION_STATE.load(Ordering::SeqCst) == 0 {
                // SAFETY: LiInterruptConnection only sets an atomic flag and is
                // safe to call at any time, connected or not.
                unsafe { moonlight_sys::LiInterruptConnection() };
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            let _ = handle.join();
        }

        Ok(())
    }

    /// Get a receiver for video frames (story 2.2).
    #[must_use]
    pub fn video_receiver(&self) -> Receiver<VideoFrame> {
        self.video_rx.clone()
    }

    /// Get a receiver for audio packets (story 4.1).
    #[must_use]
    pub fn audio_receiver(&self) -> Receiver<Vec<u8>> {
        self.audio_rx.clone()
    }

    /// Get a receiver for connection lifecycle events.
    #[must_use]
    pub fn event_receiver(&self) -> Receiver<SessionEvent> {
        self.event_rx.clone()
    }

    /// Get the OPUS multistream configuration negotiated for this session
    /// (story 4.1 audio decoder needs it to initialize the Opus decoder).
    #[must_use]
    pub fn opus_config(&self) -> Option<moonlight_sys::OPUS_MULTISTREAM_CONFIGURATION> {
        HANDLERS
            .get()
            .and_then(|cell| cell.lock().ok())
            .and_then(|opt| opt.as_ref().and_then(|h| h.opus_config))
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Err(e) = self.stop() {
            log::error!("failed to stop session: {e}");
        }
    }
}

// ============================================================================
// C trampolines: extern "C" functions called by moonlight-common-c.
// ============================================================================

/// Video decoder setup callback.
extern "C" fn dr_setup(
    video_format: i32,
    width: i32,
    height: i32,
    redraw_rate: i32,
    _context: *mut std::os::raw::c_void,
    _dr_flags: i32,
) -> i32 {
    let result = panic::catch_unwind(AssertUnwindSafe(|| {
        log::debug!("dr_setup: format {video_format:#010x}, {width}x{height} @ {redraw_rate}Hz");
        VIDEO_FORMAT.store(video_format, Ordering::SeqCst);
        0
    }));
    result.unwrap_or(-1)
}

/// Video decoder start callback.
extern "C" fn dr_start() {
    let _ = panic::catch_unwind(AssertUnwindSafe(|| {
        log::debug!("dr_start");
    }));
}

/// Video decoder stop callback.
extern "C" fn dr_stop() {
    let _ = panic::catch_unwind(AssertUnwindSafe(|| {
        log::debug!("dr_stop");
    }));
}

/// Video decoder cleanup callback.
extern "C" fn dr_cleanup() {
    let _ = panic::catch_unwind(AssertUnwindSafe(|| {
        log::debug!("dr_cleanup");
    }));
}

/// Video decoder submit decode unit callback.
///
/// Concatenates the LENTRY buffer list into a single `Vec<u8>` and sends
/// to the video channel. On channel full, drops the frame and returns
/// `DR_NEED_IDR` to request a keyframe.
extern "C" fn dr_submit_decode_unit(decode_unit: moonlight_sys::PDECODE_UNIT) -> i32 {
    let result = panic::catch_unwind(AssertUnwindSafe(|| {
        if decode_unit.is_null() {
            return -1; // DR_NEED_IDR
        }
        // SAFETY: non-null and valid for the duration of this callback.
        let du = unsafe { &*decode_unit };

        // Concatenate all LENTRY buffers into one Vec.
        let mut data = Vec::with_capacity(usize::try_from(du.fullLength).unwrap_or(0));
        let mut entry = du.bufferList;
        while !entry.is_null() {
            // SAFETY: entry is valid and data/length are consistent.
            let lentry = unsafe { &*entry };
            if !lentry.data.is_null() && lentry.length > 0 {
                let slice = unsafe {
                    std::slice::from_raw_parts(lentry.data as *const u8, lentry.length as usize)
                };
                data.extend_from_slice(slice);
            }
            entry = lentry.next;
        }

        // Try to send to video channel.
        if let Some(cell) = HANDLERS.get() {
            if let Ok(lock) = cell.lock() {
                if let Some(handlers) = lock.as_ref() {
                    let frame = VideoFrame {
                        data,
                        frame_type: du.frameType,
                        frame_number: du.frameNumber,
                        video_format: VIDEO_FORMAT.load(Ordering::SeqCst),
                    };
                    match handlers.video_tx.try_send(frame) {
                        Ok(()) => return 0, // DR_OK
                        Err(crossbeam::channel::TrySendError::Full(_)) => {
                            log::warn!("video channel full, requesting IDR");
                            return -1; // DR_NEED_IDR
                        }
                        Err(crossbeam::channel::TrySendError::Disconnected(_)) => {
                            log::warn!("video channel disconnected");
                            return -1;
                        }
                    }
                }
            }
        }
        -1
    }));
    result.unwrap_or(-1)
}

/// Our audio callbacks, or `None` when the sound is not wanted.
fn audio_callbacks(wanted: bool) -> Option<moonlight_sys::AUDIO_RENDERER_CALLBACKS> {
    wanted.then(|| {
        // SAFETY: a POD struct, zeroed and then initialized by its helper.
        let mut callbacks =
            unsafe { std::mem::zeroed::<moonlight_sys::AUDIO_RENDERER_CALLBACKS>() };
        unsafe { moonlight_sys::LiInitializeAudioCallbacks(&mut callbacks) };
        callbacks.init = Some(ar_init);
        callbacks.start = Some(ar_start);
        callbacks.stop = Some(ar_stop);
        callbacks.cleanup = Some(ar_cleanup);
        callbacks.decodeAndPlaySample = Some(ar_decode_and_play_sample);
        callbacks
    })
}

/// Audio renderer init callback.
extern "C" fn ar_init(
    audio_configuration: i32,
    opus_config: moonlight_sys::POPUS_MULTISTREAM_CONFIGURATION,
    _context: *mut std::os::raw::c_void,
    _ar_flags: i32,
) -> i32 {
    let result = panic::catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: opus_config is non-null and valid for the duration of the callback.
        if opus_config.is_null() {
            log::error!("ar_init: no Opus configuration from moonlight");
            return -1;
        }
        // SAFETY: non-null and valid for the duration of the callback; the
        // struct is POD, so copying it out is sound.
        let config = unsafe { *opus_config };
        log::debug!(
            "ar_init: audioConfiguration={audio_configuration}, channels={}, streams={}, coupled={}, sampleRate={}",
            config.channelCount,
            config.streams,
            config.coupledStreams,
            config.sampleRate
        );
        // Record the negotiated config (with its channel mapping) for
        // Session::opus_config() and the Opus decoder worker.
        if let Some(cell) = HANDLERS.get() {
            if let Ok(mut lock) = cell.lock() {
                if let Some(handlers) = lock.as_mut() {
                    handlers.opus_config = Some(config);
                }
            }
        }
        0
    }));
    result.unwrap_or(-1)
}

/// Audio renderer start callback.
extern "C" fn ar_start() {
    let _ = panic::catch_unwind(AssertUnwindSafe(|| {
        log::debug!("ar_start");
    }));
}

/// Audio renderer stop callback.
extern "C" fn ar_stop() {
    let _ = panic::catch_unwind(AssertUnwindSafe(|| {
        log::debug!("ar_stop");
    }));
}

/// Audio renderer cleanup callback.
extern "C" fn ar_cleanup() {
    let _ = panic::catch_unwind(AssertUnwindSafe(|| {
        log::debug!("ar_cleanup");
    }));
}

/// Audio renderer decode and play sample callback.
///
/// Copies the sample data into a `Vec<u8>` and sends to the audio channel.
/// On channel full, drops the packet (audio is lossy).
extern "C" fn ar_decode_and_play_sample(
    sample_data: *mut std::os::raw::c_char,
    sample_length: i32,
) {
    let _ = panic::catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: sample_data is valid for sample_length bytes.
        if sample_data.is_null() || sample_length <= 0 {
            return;
        }
        let data = unsafe {
            std::slice::from_raw_parts(sample_data as *const u8, sample_length as usize).to_vec()
        };

        // Try to send to audio channel.
        if let Some(cell) = HANDLERS.get() {
            if let Ok(lock) = cell.lock() {
                if let Some(handlers) = lock.as_ref() {
                    match handlers.audio_tx.try_send(data) {
                        Ok(()) => {}
                        Err(crossbeam::channel::TrySendError::Full(_)) => {
                            log::warn!("audio channel full, dropping packet");
                        }
                        Err(crossbeam::channel::TrySendError::Disconnected(_)) => {
                            log::warn!("audio channel disconnected");
                        }
                    }
                }
            }
        }
    }));
}

/// Connection listener: stage starting.
extern "C" fn cl_stage_starting(stage: i32) {
    let _ = panic::catch_unwind(AssertUnwindSafe(|| {
        if let Some(cell) = HANDLERS.get() {
            if let Ok(lock) = cell.lock() {
                if let Some(handlers) = lock.as_ref() {
                    let _ = handlers.event_tx.try_send(SessionEvent::StageStarting { stage });
                }
            }
        }
    }));
}

/// Connection listener: stage complete.
extern "C" fn cl_stage_complete(stage: i32) {
    let _ = panic::catch_unwind(AssertUnwindSafe(|| {
        if let Some(cell) = HANDLERS.get() {
            if let Ok(lock) = cell.lock() {
                if let Some(handlers) = lock.as_ref() {
                    let _ = handlers.event_tx.try_send(SessionEvent::StageComplete { stage });
                }
            }
        }
    }));
}

/// Connection listener: stage failed.
extern "C" fn cl_stage_failed(stage: i32, code: i32) {
    let _ = panic::catch_unwind(AssertUnwindSafe(|| {
        if let Some(cell) = HANDLERS.get() {
            if let Ok(lock) = cell.lock() {
                if let Some(handlers) = lock.as_ref() {
                    let _ = handlers
                        .event_tx
                        .try_send(SessionEvent::StageFailed { stage, code });
                }
            }
        }
    }));
}

/// Connection listener: connection started.
extern "C" fn cl_connection_started() {
    let _ = panic::catch_unwind(AssertUnwindSafe(|| {
        if let Some(cell) = HANDLERS.get() {
            if let Ok(lock) = cell.lock() {
                if let Some(handlers) = lock.as_ref() {
                    let _ = handlers.event_tx.try_send(SessionEvent::ConnectionStarted);
                }
            }
        }
    }));
}

/// Connection listener: connection terminated.
extern "C" fn cl_connection_terminated(code: i32) {
    TERMINATED.store(true, Ordering::SeqCst);
    let _ = panic::catch_unwind(AssertUnwindSafe(|| {
        if let Some(cell) = HANDLERS.get() {
            if let Ok(lock) = cell.lock() {
                if let Some(handlers) = lock.as_ref() {
                    let _ = handlers
                        .event_tx
                        .try_send(SessionEvent::ConnectionTerminated { code });
                }
            }
        }
    }));
}

/// Connection listener: connection status update.
extern "C" fn cl_connection_status_update(status: i32) {
    let _ = panic::catch_unwind(AssertUnwindSafe(|| {
        if let Some(cell) = HANDLERS.get() {
            if let Ok(lock) = cell.lock() {
                if let Some(handlers) = lock.as_ref() {
                    let _ = handlers
                        .event_tx
                        .try_send(SessionEvent::ConnectionStatusUpdate { status });
                }
            }
        }
    }));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::raw::c_char;

    /// Serializes tests that touch the process-wide HANDLERS / ACTIVE_SESSION
    /// state (tests run single-threaded, but this keeps order independent).
    static TEST_LOCK: Mutex<()> = Mutex::new(());

    fn dummy_server_info() -> crate::host::ServerInfo {
        crate::host::ServerInfo {
            hostname: "127.0.0.1".to_string(),
            appversion: "0.0.0".to_string(),
            gfe_version: None,
            uniqueid: None,
            https_port: None,
            external_port: None,
            pair_status: false,
            currentgame: None,
            state: None,
            codec_mode_support: None,
            max_luma_pixels_hevc: None,
        }
    }

    fn dummy_config() -> SessionConfig {
        SessionConfig {
            width: 1280,
            height: 720,
            fps: 60,
            bitrate_kbps: 10_000,
            app_id: 1,
            video_formats: VIDEO_FORMATS_AUTO,
            audio: true,
        }
    }

    /// Build a DECODE_UNIT with a single LENTRY carrying `payload`.
    /// `entry` must outlive the returned DECODE_UNIT (the bufferList pointer
    /// points into it). `payload` must outlive both.
    fn make_decode_unit(
        payload: &[u8],
        entry: &mut moonlight_sys::LENTRY,
    ) -> moonlight_sys::DECODE_UNIT {
        let len = payload.len() as i32;
        entry.next = std::ptr::null_mut();
        entry.data = payload.as_ptr() as *mut c_char;
        entry.length = len;
        entry.bufferType = 0;
        let du = unsafe { std::mem::zeroed::<moonlight_sys::DECODE_UNIT>() };
        moonlight_sys::DECODE_UNIT {
            frameNumber: 7,
            frameType: 1,
            fullLength: len,
            bufferList: entry,
            ..du
        }
    }

    fn empty_entry() -> moonlight_sys::LENTRY {
        moonlight_sys::LENTRY {
            next: std::ptr::null_mut(),
            data: std::ptr::null_mut(),
            length: 0,
            bufferType: 0,
        }
    }

    #[test]
    fn test_rikey_generation() {
        let key1 = crate::identity::ClientIdentity::generate_rikey();
        let key2 = crate::identity::ClientIdentity::generate_rikey();
        // Keys should be different (random).
        assert_ne!(key1, key2);
        // Keys should be 16 bytes.
        assert_eq!(key1.len(), 16);
        // Random keys are not all-zero in practice (1/2^128 chance otherwise).
        assert_ne!(key1, [0u8; 16]);
    }

    #[test]
    fn only_one_session_at_a_time() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());

        // Simulate an active session by occupying the guard.
        let active = ACTIVE_SESSION.get_or_init(|| Mutex::new(None));
        {
            let mut slot = active.lock().unwrap_or_else(|e| e.into_inner());
            *slot = Some(());
        }

        let result = Session::start(
            &dummy_server_info(),
            "127.0.0.1",
            "rtsp://127.0.0.1:47989/",
            &dummy_config(),
            &[0u8; 16],
        );
        assert!(
            matches!(result, Err(SessionError::SessionAlreadyActive)),
            "expected SessionAlreadyActive, got {:?}",
            result.as_ref().err()
        );

        // Release the guard so other tests are unaffected.
        let mut slot = active.lock().unwrap_or_else(|e| e.into_inner());
        *slot = None;
    }

    #[test]
    fn trampolines_are_panic_safe_without_handlers() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());

        // No handlers installed: every trampoline must survive.
        let cell = HANDLERS.get_or_init(|| Mutex::new(None));
        {
            let mut slot = cell.lock().unwrap_or_else(|e| e.into_inner());
            *slot = None;
        }

        let payload = vec![0xAAu8; 8];
        let mut entry = empty_entry();
        let mut du = make_decode_unit(&payload, &mut entry);

        assert_eq!(
            dr_setup(0, 1280, 720, 60, std::ptr::null_mut(), 0),
            0,
            "dr_setup must not panic"
        );
        dr_start();
        dr_stop();
        dr_cleanup();
        // Without handlers the decode unit cannot be delivered.
        assert_eq!(dr_submit_decode_unit(&mut du), -1);

        let opus = unsafe { std::mem::zeroed::<moonlight_sys::OPUS_MULTISTREAM_CONFIGURATION>() };
        assert_eq!(
            ar_init(
                0x0002CA03,
                &opus as *const _ as moonlight_sys::POPUS_MULTISTREAM_CONFIGURATION,
                std::ptr::null_mut(),
                0,
            ),
            0,
            "ar_init must not panic"
        );
        ar_start();
        ar_stop();
        ar_cleanup();
        ar_decode_and_play_sample(
            payload.as_ptr() as *mut c_char,
            payload.len() as i32,
        );

        cl_stage_starting(1);
        cl_stage_complete(2);
        cl_stage_failed(3, 4);
        cl_connection_started();
        cl_connection_terminated(0);
        cl_connection_status_update(5);
    }

    #[test]
    fn trampolines_survive_poisoned_handler_lock() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());

        let cell = HANDLERS.get_or_init(|| Mutex::new(None));
        // Poison the mutex.
        {
            let _ = panic::catch_unwind(AssertUnwindSafe(|| {
                let slot = cell.lock().unwrap_or_else(|e| e.into_inner());
                drop(slot);
                panic!("poison");
            }));
        }

        // Trampolines must not panic on a poisoned lock; they just do nothing.
        let payload = vec![1u8; 4];
        let mut entry = empty_entry();
        let mut du = make_decode_unit(&payload, &mut entry);
        assert_eq!(dr_submit_decode_unit(&mut du), -1);
        cl_connection_started();
        ar_decode_and_play_sample(payload.as_ptr() as *mut c_char, payload.len() as i32);
    }

    #[test]
    fn video_channel_overflow_requests_idr() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());

        let (video_tx, video_rx) = crossbeam::channel::bounded(8);
        let (audio_tx, _audio_rx) = crossbeam::channel::bounded(16);
        let (event_tx, _event_rx) = crossbeam::channel::unbounded();
        let cell = HANDLERS.get_or_init(|| Mutex::new(None));
        {
            let mut slot = cell.lock().unwrap_or_else(|e| e.into_inner());
            *slot = Some(SessionHandlers {
                video_tx,
                audio_tx,
                event_tx,
                opus_config: None,
            });
        }

        let payload = vec![0xBBu8; 4];
        let mut entry = empty_entry();
        let mut du = make_decode_unit(&payload, &mut entry);

        // Fill the bounded channel (capacity 8).
        for i in 0..8 {
            du.frameNumber = i;
            assert_eq!(
                dr_submit_decode_unit(&mut du),
                0,
                "frame {i} should be accepted"
            );
        }
        // The 9th must be dropped and report DR_NEED_IDR (-1).
        assert_eq!(
            dr_submit_decode_unit(&mut du),
            -1,
            "overflow must return DR_NEED_IDR"
        );

        // The eight accepted frames are on the receiver, concatenated correctly.
        let mut count = 0;
        for frame in video_rx.try_iter() {
            assert_eq!(frame.data, payload);
            count += 1;
        }
        assert_eq!(count, 8);

        // Restore global state.
        let mut slot = cell.lock().unwrap_or_else(|e| e.into_inner());
        *slot = None;
    }
}
#[cfg(test)]
mod audio_config_tests {
    #[test]
    fn audio_callbacks_only_when_the_sound_is_wanted() {
        assert!(super::audio_callbacks(false).is_none());
        let callbacks = super::audio_callbacks(true).expect("callbacks");
        // A missing one would be filled with a no-op, silently.
        assert!(callbacks.init.is_some());
        assert!(callbacks.start.is_some());
        assert!(callbacks.stop.is_some());
        assert!(callbacks.cleanup.is_some());
        assert!(callbacks.decodeAndPlaySample.is_some());
    }

    #[test]
    fn stereo_audio_configuration_has_magic_low_byte() {
        // LiStartConnection rejects any audioConfiguration whose low byte is
        // not 0xCA (MAGIC_BYTE_FROM_AUDIO_CONFIG) with -1.
        assert_eq!(super::AUDIO_CONFIGURATION_STEREO, 0x0003_02CA);
        assert_eq!(super::AUDIO_CONFIGURATION_STEREO & 0xFF, 0xCA);
    }
}
