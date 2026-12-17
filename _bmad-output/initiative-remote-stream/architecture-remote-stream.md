---
type: architecture
title: "Remote Stream architecture"
parent: initiative-remote-stream
status: ready
---

# Remote Stream architecture

Facts below were checked against moonlight-common-c `master` @ 10f876bf (2026-12-15) `src/Limelight.h`, and the Project X code as of commit 8386b66.

## Existing seams in Project X (reuse, do not redesign)

- Video: `trait VideoCaptureProvider` (`core_pipeline/src/lib.rs:47`) — `next_frame() -> Result<Option<PoolBuffer>, ffmpeg::Error>`. `VideoCapture` wraps a `Box<dyn VideoCaptureProvider>`. Feeds are created in `create_capture_for_feed` (`cli_interface/src/main.rs:232`); the capture thread (`spawn_capture_thread`, `main.rs:327`) recreates the `VideoCapture` on feed switch (`main.rs:388-425`) and sends Y/UV planes over a bounded(1) channel to the window. The renderer needs no change.
- Config: `AppConfig.devices: Vec<ConfigDevice>` (`project-x-config/src/lib.rs:224,845`), `deny_unknown_fields`, missing fields fall back to defaults.
- Input: windowing talks to CH9329 concretely (`kvm_sender`, `KvmManager`/`TargetKvmState` in `windowing/src/kvm_manager.rs`, gesture in `kvm_gesture.rs`). Triple-Ctrl toggles forwarding per target.
- Audio: `AudioPipeline` (`core_pipeline/src/audio.rs:1177`) with per-device `AudioCaptureStream` writing i16 into a `RingBuffer`, one `AudioPlaybackStream`. `set_active_device(name)` on feed switch.

## New crates

### `moonlight_sys` (workspace member)
- Vendors moonlight-common-c as a git submodule at `moonlight_sys/moonlight-common-c` pinned to a specific commit, with its `enet` and `nanors` submodules (the cgutman enet fork is mandatory — never system libenet).
- `build.rs`: build with the `cmake` crate (static lib, OpenSSL backend, `BUILD_SHARED_LIBS=OFF`), link OpenSSL (`openssl-sys` or pkg-config) and expat, run `bindgen` over `src/Limelight.h` (allowlist `Li.*`, `LI_.*`, `DR_.*`, `CAPABILITY_.*`, `VIDEO_FORMAT_.*`, `AUDIO_CONFIGURATION.*`, structs used). Raw FFI only, no safe wrappers.
- Image deps: add `cmake clang expat openssl opus` (and `git` for submodules if missing) to the Dockerfile pacman list; native builds on cachyos need the same packages.

### `gamestream_client` (workspace member, depends on `moonlight_sys`)
Safe Rust wrapper. Files (one per module): `identity.rs`, `http.rs`, `pairing.rs`, `host.rs` (serverinfo/applist/launch/resume/cancel), `session.rs` (LiStartConnection + callbacks), `video.rs` (decode units → FFmpeg), `audio.rs` (Opus), `input.rs` (key/mouse sending), `keymap.rs` (winit KeyCode → Windows VK), `error.rs`.

- **Identity**: generate once with `LiGenerateClientKeyPair(NULL)` (RSA-4096 default is fine for Sunshine) and a random 16-hex `uniqueid`; persist to `$XDG_CONFIG_HOME/project-x/gamestream/client.crt|client.key|uniqueid` (mode 0600 for key). Per-host pinned server cert at `gamestream/hosts/<host>.crt`. These are new files created by the app at runtime, not edits to config.yaml.
- **HTTP**: blocking client with mTLS + per-request certificate pinning (accept exactly the pinned PEM, ignore hostname). Use `reqwest` (blocking, rustls) with a custom `ServerCertVerifier`, or `ureq` + rustls — builder's choice, but pinning is mandatory and no "accept any cert" fallback. Ports: HTTP = base (default 47989), HTTPS = base − 5 (47984); `/serverinfo` returns `HttpsPort` — prefer it. All HTTP runs off the winit thread.
- **Pairing**: Sans-IO in moonlight-common-c: `LiAllocatePairingContext(PAIRING_CONFIG{pin, cert, key, uniqueId, clientDeviceName})`, loop `LiNextPairingStep` → execute `HTTP_REQUEST_DATA` (http/https, `unverifiedCertPem` = temporary pin, `timeoutMs` 0 = wait for PIN entry) → feed body back, until `LI_PS_OK` or negative. On OK persist the host cert. PIN from `LiGeneratePairingPin`. Entry point: `project-x pair <host[:port]>` CLI subcommand that prints the PIN and tells the user to enter it in Sunshine's web UI (https://host:47990 → PIN).
- **Host API**: `/serverinfo` (PairStatus, appversion, GfeVersion, ServerCodecModeSupport, currentgame, HttpsPort), `/applist` (App: AppTitle, ID), `/launch` and `/resume` with `uniqueid, uuid, appid, mode=WxHxFPS, additionalStates=1, sops=0, rikey=<hex 16B AES key>, rikeyid=<i32 IV seed>, localAudioPlayMode=0, surroundAudioInfo, remoteControllersBitmap=0, gcmap=0` + `LiGetLaunchUrlQueryParameters()`; response `sessionUrl0` = RTSP URL. `/cancel` quits the app. Parse XML with `quick-xml`; check `status_code` attribute.
- **Session**: moonlight-common-c holds global state — **only one connection per process**. `LiStartConnection(SERVER_INFORMATION, STREAM_CONFIGURATION, CONNECTION_LISTENER_CALLBACKS, DECODER_RENDERER_CALLBACKS, AUDIO_RENDERER_CALLBACKS, ...)` blocks until connected — run it on a dedicated session thread. Stop with `LiStopConnection` (interrupt pending starts with `LiInterruptConnection`). Callbacks are `extern "C"` trampolines that reach Rust state through a process-global `OnceLock<Mutex<..>>`/channel set before start; they must never panic across FFI (wrap in `catch_unwind`, return error codes) and must not block.
- **STREAM_CONFIGURATION**: width/height/fps/bitrate from config; `supportedVideoFormats` = H264 | H265 (| AV1 if FFmpeg has a decoder); `colorSpace` REC_709, `colorRange` LIMITED; `audioConfiguration` stereo; `encryptionFlags` ENCFLG_ALL; `remoteInputAesKey/Iv` matching `rikey/rikeyid`; `streamingRemotely` STREAM_CFG_AUTO; `packetSize` 1392.

## Video path
`submitDecodeUnit(PDECODE_UNIT)` concatenates the `bufferList` into one packet and pushes it to a bounded channel (drop + request IDR via `LiRequestIdrFrame` when full); capabilities `CAPABILITY_DIRECT_SUBMIT` is not required. A `GameStreamProvider: VideoCaptureProvider` owns an `ffmpeg-next` decoder (h264/hevc/av1 chosen from the `setup` videoFormat), decodes on the capture thread, converts to NV12 via the existing converter path, and returns `PoolBuffer`s. Decode errors → `LiRequestIdrFrame`. Colour: BT.709 limited (set the feed's `yuv_color_matrix/range` accordingly by default).

## Feed lifecycle
Switching to a network feed: session thread runs serverinfo → (resume if `currentgame` = our app, else launch) → `LiStartConnection`. Switching away: `LiStopConnection` but do **not** `/cancel`, so returning is a fast `/resume`. Only one network feed streams at a time (global state), which is also Sunshine's one-client rule.

## Input path
Introduce `trait InputSink` in `windowing` (one file, `input_sink.rs`) covering: key down/up (winit `KeyCode` + modifiers), mouse move absolute (x, y within video rect, ref w/h) and relative, button down/up, scroll. `Ch9329Sink` wraps the existing sender with no behaviour change; `GameStreamSink` (in `gamestream_client::input`) calls `LiSendKeyboardEvent(vk | 0x8000, KEY_ACTION_DOWN/UP, modifiers)`, `LiSendMousePositionEvent`, `LiSendMouseButtonEvent`, `LiSendHighResScrollEvent`. `LiSend*` only enqueue — safe on the event loop thread. `KvmManager` holds a `Box<dyn InputSink>` per target. Triple-Ctrl gesture unchanged. Absolute mouse maps window coords through the letterboxed video rect.

## Audio path
`AUDIO_RENDERER_CALLBACKS.init` receives `OPUS_MULTISTREAM_CONFIGURATION`; support stereo (2ch, 48 kHz) with the `opus`/`audiopus` crate multistream or plain decoder; `decodeAndPlaySample` decodes to i16 and writes into a `RingBuffer` registered with `AudioPipeline` under the feed's name, so `set_active_device` works unchanged. All behind `#[cfg(feature = "audio")]`.

## App menu & resilience
Overlay (egui) menu opened by a hotkey (default F9, configurable in `InputConfig`) while a network feed is active: lists apps from `/applist` (fetched off-thread, cached), marks the current one, selecting one does `/cancel` + `/launch` + reconnect. Status line in overlay: Connecting / Streaming / Not paired (run `project-x pair`) / Host offline / Reconnecting in Ns. Connection-terminated callback → backoff 1s→30s reconnect while the feed is active.

## Config schema (ConfigDevice)
`by_id` becomes `#[serde(default)]`; validation requires exactly one of non-empty `by_id` or `gamestream`. New optional block:
```yaml
- name: "Office PC"
  gamestream:
    host: "192.168.1.50"   # or hostname
    port: 47989            # optional, HTTP base port
    app: "Desktop"         # default app
    apps: ["Desktop", "Steam Big Picture"]  # optional menu filter/order; empty = all from /applist
    resolution: { width: 2560, height: 1440 }  # default 1920x1080
    fps: 60                # default 60
    bitrate_kbps: 20000    # default 20000
    codec: auto            # auto | h264 | hevc | av1
  kvm: { enabled: true }   # forwarding allowed; transport implied by gamestream
```
For gamestream feeds `kvm.serial_port` is ignored.
