---
stepsCompleted: ['step-01-context', 'step-02-draft', 'step-03-review']
status: ready-for-dev
route: oneshot
plan_path: _bmad-output/initiative-remote-stream/tickets/epic-network-video-feed/tickets/story-gamestream-session-thread-listartconnection-listopconnection-plan.md
---

# Story 2.1: GameStream Session Thread — Implementation Plan

## Summary

Implement `Session` in `gamestream_client/session.rs` that owns a dedicated thread running `LiStartConnection` (blocking until connected), with `stop()` calling `LiStopConnection` (and `LiInterruptConnection` if still starting). Add `launch`, `resume`, `cancel` methods to `HostClient` for the HTTPS pinned launch/resume/cancel flow. Expose bounded crossbeam channels for video frames (story 2.2) and audio packets (story 4.1), plus a `SessionEvent` status channel for connection lifecycle. Enforce a process-wide single-session guard. All C trampolines wrap bodies in `catch_unwind` and never block.

## Key Decisions

1. **Session owns the thread**: `Session` struct holds a `JoinHandle<()>` for the dedicated thread running `LiStartConnection`. `stop()` sets an atomic flag, calls `LiInterruptConnection` if starting, then `LiStopConnection` once connected, and joins the thread.
2. **Process-wide guard**: `static ACTIVE_SESSION: OnceLock<Mutex<Option<SessionGuard>>>` installed before `LiStartConnection`, cleared after. `Session::start` checks and installs; panics if already active (single-session invariant).
3. **Trampoline state**: `static HANDLERS: OnceLock<Mutex<Option<SessionHandlers>>>` holds `Option<SessionHandlers>` (video tx, audio tx, event tx, opus config). Installed before start, cleared after stop. Each `extern "C"` trampoline reads `HANDLERS`, locks, and forwards; wraps body in `catch_unwind`.
4. **Video channel**: `crossbeam::channel::Sender<VideoFrame>` capacity 8. `submitDecodeUnit` trampoline concatenates `LENTRY` bufferList into `Vec<u8>`, constructs `VideoFrame { data, frame_type, frame_number, video_format }`, `try_send`; on full, drops and returns `DR_NEED_IDR`.
5. **Audio channel**: `crossbeam::channel::Sender<Vec<u8>>` capacity 16. `decodeAndPlaySample` trampoline copies `sampleData` into `Vec<u8>`, `try_send`; on full, drops (audio is lossy).
6. **Event channel**: `crossbeam::channel::Sender<SessionEvent>` unbounded (lifecycle events are rare). `SessionEvent` enum: `StageStarting{stage}`, `StageComplete{stage}`, `StageFailed{stage,code}`, `ConnectionStarted`, `ConnectionTerminated{code}`, `ConnectionStatusUpdate{status}`.
7. **rikey/rikeyid**: Generate 16-byte random AES key via `identity.rs::ClientIdentity::generate_rikey()` (add new method). rikeyid = 0 (first key). Pass rikey hex (32 chars) and rikeyid (0) to launch query. Set `STREAM_CONFIGURATION.remoteInputAesKey` = rikey bytes, `remoteInputAesIv` = 16 zero bytes (moonlight-qt uses zero IV for rikeyid=0).
8. **Launch query**: Use `host.rs::build_launch_query` (new helper) to construct query string with uniqueid, uuid, appid, mode, additionalStates, sops, rikey, rikeyid, localAudioPlayMode, surroundAudioInfo, remoteControllersBitmap, gcmap. Append `LiGetLaunchUrlQueryParameters()` result.
9. **sessionUrl0 parsing**: Use `quick_xml::Reader` to extract `<sessionUrl0>` from launch/resume response XML. Return as `String`.
10. **ServerInformation**: Build from `HostInfo` (address, appVersion, gfeVersion) + `sessionUrl0` from launch. Set `serverCodecModeSupport` from `HostInfo::server_codec_mode_support` (already parsed).
11. **StreamConfiguration**: Use `LiInitializeStreamConfiguration` to zero, then set width/height/fps/bitrate from `SessionConfig`, packetSize=1392, streamingRemotely=STREAM_CFG_AUTO (2), audioConfiguration=AUDIO_CONFIGURATION_STEREO, supportedVideoFormats=VIDEO_FORMAT_H264|VIDEO_FORMAT_H265, colorSpace=COLORSPACE_REC_709, colorRange=COLOR_RANGE_LIMITED, encryptionFlags=ENCFLG_ALL, remoteInputAesKey/Iv from rikey.
12. **CString lifetime**: Allocate `CString` for address, appVersion, gfeVersion, rtspSessionUrl in a `SessionData` struct owned by the session thread; pointers in `SERVER_INFORMATION` point into these CStrings. Drop `SessionData` after `LiStartConnection` returns.

## Files to Create/Modify

### New Files

1. **`gamestream_client/src/session.rs`** (~400 lines)
   - `SessionConfig` struct: width, height, fps, bitrate_kbps, app_id
   - `SessionData` struct: address CString, app_version CString, gfe_version CString, rtsp_url CString, server_info SERVER_INFORMATION, stream_config STREAM_CONFIGURATION, dr_callbacks DECODER_RENDERER_CALLBACKS, ar_callbacks AUDIO_RENDERER_CALLBACKS, cl_callbacks CONNECTION_LISTENER_CALLBACKS
   - `Session` struct: join_handle Option<JoinHandle<()>>, video_rx crossbeam::Receiver<VideoFrame>, audio_rx crossbeam::Receiver<Vec<u8>>, event_rx crossbeam::Receiver<SessionEvent>, stop_flag Arc<AtomicBool>, state_flag Arc<AtomicBool> (0=starting, 1=connected, 2=stopped)
   - `VideoFrame` struct: data Vec<u8>, frame_type i32, frame_number i32, video_format i32
   - `SessionEvent` enum: StageStarting{stage:i32}, StageComplete{stage:i32}, StageFailed{stage:i32,code:i32}, ConnectionStarted, ConnectionTerminated{code:i32}, ConnectionStatusUpdate{status:i32}
   - `SessionHandlers` struct: video_tx Sender<VideoFrame>, audio_tx Sender<Vec<u8>>, event_tx Sender<SessionEvent>, opus_config OPUS_MULTISTREAM_CONFIGURATION
   - `static HANDLERS: OnceLock<Mutex<Option<SessionHandlers>>>`
   - `static ACTIVE_SESSION: OnceLock<Mutex<Option<()>>>` (guard token)
   - `impl Session`:
     - `pub fn start(host: &HostInfo, config: &SessionConfig, rikey: &[u8; 16], rikeyid: i32) -> Result<Self, SessionError>` — checks guard, installs handlers, spawns thread, returns Session
     - `pub fn stop(&mut self) -> Result<(), SessionError>` — sets stop_flag, calls LiInterruptConnection if state==0, calls LiStopConnection if state==1, joins thread, clears handlers and guard
     - `pub fn video_receiver(&self) -> crossbeam::Receiver<VideoFrame>` — clone
     - `pub fn audio_receiver(&self) -> crossbeam::Receiver<Vec<u8>>` — clone
     - `pub fn event_receiver(&self) -> crossbeam::Receiver<SessionEvent>` — clone
   - `extern "C" fn` trampolines: `dr_setup`, `dr_start`, `dr_stop`, `dr_cleanup`, `dr_submit_decode_unit`, `ar_init`, `ar_start`, `ar_stop`, `ar_cleanup`, `ar_decode_and_play_sample`, `cl_stage_starting`, `cl_stage_complete`, `cl_stage_failed`, `cl_connection_started`, `cl_connection_terminated`, `cl_connection_status_update` — each wraps body in `catch_unwind`, reads `HANDLERS`, forwards to channel
   - `fn build_server_info(data: &SessionData) -> SERVER_INFORMATION`
   - `fn build_stream_config(config: &SessionConfig, rikey: &[u8; 16]) -> STREAM_CONFIGURATION`
   - Tests: `test_launch_query_builder`, `test_session_url_parsing`, `test_rikey_generation`, `test_single_session_guard`, `test_trampoline_panic_safety`, `test_channel_overflow_returns_need_idr`

2. **`gamestream_client/src/host.rs`** (add ~80 lines)
   - `pub fn build_launch_query(identity: &ClientIdentity, app_id: &str, width: u32, height: u32, fps: u32, rikey: &[u8; 16], rikeyid: i32) -> String` — constructs query string with all params
   - `impl HostClient`:
     - `pub fn launch(&self, app_id: &str, width: u32, height: u32, fps: u32, rikey: &[u8; 16], rikeyid: i32) -> Result<String, Error>` — calls build_launch_query, sends HTTPS GET to /launch, parses sessionUrl0 from XML
     - `pub fn resume(&self, app_id: &str, width: u32, height: u32, fps: u32, rikey: &[u8; 16], rikeyid: i32) -> Result<String, Error>` — same but /resume
     - `pub fn cancel(&self, app_id: &str) -> Result<(), Error>` — sends HTTPS GET to /cancel?uniqueid=...&uuid=...&appid=..., checks status 200

3. **`gamestream_client/src/error.rs`** (add ~10 lines)
   - Add `SessionError` enum: `NotPaired{host}`, `LaunchFailed{code:i32,message:Option<String>}`, `ResumeFailed{code:i32,message:Option<String>}`, `CancelFailed{code:i32,message:Option<String>}`, `SessionAlreadyActive`, `ConnectionFailed(String)`, `Xml(#[from quick_xml::DeError])`, `MissingSessionUrl`

4. **`gamestream_client/src/identity.rs`** (add ~15 lines)
   - `impl ClientIdentity`:
     - `pub fn generate_rikey() -> [u8; 16]` — generates 16 random bytes using `rand::rngs::OsRng`

5. **`gamestream_client/src/lib.rs`** (add 1 line)
   - `pub mod session;`

6. **`gamestream_client/Cargo.toml`** (add deps)
   - `crossbeam = "0.8"`
   - `rand = "0.8"` (already present? check)

### Modified Files

- `gamestream_client/src/error.rs` — add SessionError
- `gamestream_client/src/host.rs` — add build_launch_query, launch, resume, cancel methods
- `gamestream_client/src/identity.rs` — add generate_rikey method
- `gamestream_client/src/lib.rs` — add `pub mod session;`
- `gamestream_client/Cargo.toml` — add crossbeam, rand deps

## API Contract

### Public API for Story 2.2 (Video Decoder)

```rust
// gamestream_client::session
pub struct VideoFrame {
    pub data: Vec<u8>,
    pub frame_type: i32,  // FRAME_TYPE_PFRAME or FRAME_TYPE_IDR
    pub frame_number: i32,
    pub video_format: i32,  // VIDEO_FORMAT_H264, etc.
}

impl Session {
    pub fn video_receiver(&self) -> crossbeam::Receiver<VideoFrame>;
}
```

### Public API for Story 4.1 (Audio)

```rust
impl Session {
    pub fn audio_receiver(&self) -> crossbeam::Receiver<Vec<u8>>;
}
```

### Public API for Story 5.1 (Input)

```rust
// Story 5.1 will use moonlight_sys directly for LiSend* functions.
// No additional API needed from Session.
```

## Verification

1. `make native-check` — compile without errors
2. `make native-test` — all tests pass (no real host contact)
3. Manual inspection: no `.unwrap()` in production, `log` not `println`, one file per module, deps in member crate

## Out of Scope

- Video decoder integration (story 2.2)
- Audio decoder integration (story 4.1)
- Input forwarding integration (story 5.1)
- Real host testing (deferred to integration story)
- Config file loading (uses SessionConfig struct passed in)