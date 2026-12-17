---
title: 'Feed Lifecycle Wiring in cli_interface'
type: feature
ticket: '3'
created: '2026-12-17'
status: built
baseline_revision: 25f4202 # HEAD at planning; confirmed at step-03 baseline before any code change
route: full
route_source: auto
risk: medium
review: quick
review_source: pinned
lenses_ran: [quick]
review_loop_iteration: 0
followup_review_recommended: false
context:
  - AGENTS.md
  - _bmad-output/initiative-remote-stream/architecture-remote-stream.md
warnings: []
deferred: []
---

<intent-contract>

## Intent

**Traces:** R3

**Problem:** `create_capture_for_feed` (cli_interface/src/main.rs:232) rejects devices with a `gamestream` block ("video capture for network feeds is not yet supported"), so a paired Sunshine host can never appear as a feed even though `Session` (2.1) and `GameStreamProvider` (2.2) exist.

**Approach:** Wire gamestream devices into the existing feed path on the capture thread: switch-to starts (or resumes) a `Session` and feeds decoded NV12 through `GameStreamProvider` → `VideoCapture`; switch-away calls `Session::stop()` (LiStopConnection, never `/cancel`); app exit stops the session cleanly. Exactly one session at a time; V4L2 behaviour unchanged.

## Boundaries & Constraints

**Always:**
- Keep the winit event-loop hot path non-blocking — all session lifecycle (HTTP, LiStart/StopConnection, session-thread join) runs on the capture thread or its own pump thread, never in `create_capture_for_feed` callers on the winit thread.
- No `.unwrap()` in production code; propagate with `?` or log.
- `log` macros, never `println!`/`eprintln!` outside existing CLI output.
- One file per module — network-feed setup goes in new `cli_interface/src/network_feed.rs`.
- Dependencies added to `cli_interface/Cargo.toml` (member), never root `Cargo.toml`.

**Never:**
- Do not call `/cancel` on switch-away (story 2.3 only; the ticket forbids it so switch-back resumes fast).
- Do not implement audio for gamestream feeds (story 4.1 is being built in parallel) — leave clearly marked `// story 4.1 hook` comments at the two audio-skip sites.
- Do not touch `gamestream_client` session/host/provider internals; consume their public APIs.
- Do not run real-host verification (orchestrator does that against 192.168.1.20).
- Do not resolve the `TODO(story-2.3)` at windowing/src/kvm_manager.rs:305 with new plumbing — `Session` exposes no error channel (status flows via `SessionEvent`/`event_receiver`); leave an updated note there.
- Do not change V4L2/mock capture behaviour.

## I/O & Edge-Case Matrix

| ID | Scenario | Input / State | Expected Output / Behavior | Error Handling |
|----|----------|--------------|---------------------------|----------------|
| R3-a | Switch TO gamestream feed, paired host | Device has `gamestream` block; pinned cert exists; app found in `app_list` | Session started (resume if `currentgame` == configured app id, else launch); `VideoCapture` fed by `GameStreamProvider`; video renders | HTTP/launch/start failure: log actionable error, capture thread keeps running with idle (no-frame) capture, event loop unaffected |
| R3-b | Switch TO gamestream feed, host not paired | No pinned cert for host in identity dir | No frames shown; error log names the fix: run `project-x pair <host>`; no crash, no block | Log + idle capture (same as R3-a error path) |
| R3-c | Configured app not in `app_list` | `gamestream.app` (default "Desktop") not found, case-insensitive | Log actionable error (list available app titles), idle capture | Log + idle capture |
| R3-d | Switch AWAY from gamestream feed | `Session` active | `Session::stop()` called (LiStopConnection / LiInterruptConnection while starting); NO `/cancel`; host app keeps running | Stop error logged, not fatal |
| R3-e | Switch network→network | Two gamestream devices | Old session fully stopped before new one starts (single-session guard in `Session::start` never trips) | — |
| R3-f | Switch to V4L2 feed | V4L2 device | Exactly current V4L2 behaviour; any prior session stopped (R3-d) | Unchanged |
| R3-g | App exit with session active | Shutdown flag set | Capture loop exits → session dropped → `Session::stop()` runs on capture thread within existing shutdown grace | Stop logged |
| R3-h | Color | Gamestream feed displayed | Renderer uses BT.709 matrix + limited range for that feed (GameStreamProvider emits NV12 tagged BT.709 limited) | — |
| R3-i | Session events | Session lifecycle events fire | Each `SessionEvent` logged and forwarded on the status channel (consumed by overlay in story 5.1) | Pump thread exits when session receivers close |

</intent-contract>

## Code Map

- `cli_interface/src/main.rs:232` — `create_capture_for_feed`: the `device.gamestream.is_some()` rejection (~line 252) is the wiring point; replace with network-feed construction. Keep V4L2/mock paths byte-identical.
- `cli_interface/src/main.rs:339` — `spawn_capture_thread(...)`: thread body creates `capture` itself at start (so provider need not be `Send`); feed-switch drain `while let Ok(new_feed) = feed_switch_rx.try_recv()` (~:398) calls `create_capture_for_feed` and swaps capture — session stop/start belongs here, on this thread.
- `cli_interface/src/main.rs:~944, ~1018` — two `device.gamestream.is_some()` audio-skip loops (pre-map + `add_capture` registration): leave skipping; add `// story 4.1 hook` comments (Opus worker would take `Session::audio_receiver()` + `Session::opus_config()`).
- `cli_interface/src/main.rs:~1052-1117` — `device_matrices` / `device_ranges` built from `config.devices` and passed via `wm.set_device_matrices` / `wm.set_device_ranges` (windowing/src/window.rs:1319/1324): override gamestream devices to `Bt709` + `Limited` here (R3-h).
- `cli_interface/src/main.rs:~1407-1445` — shutdown sequence: sets `shutdown`, waits ≤2.5 s for capture thread; dropping the session on capture-thread exit fits this (R3-g).
- `core_pipeline/src/lib.rs:158` — `VideoCapture { provider: Box<dyn VideoCaptureProvider>, pool: FramePool, ... }`; constructors `new_mock` (:306) / `new_v4l2` (:251) show the pattern. Add `new_with_provider(provider: Box<dyn VideoCaptureProvider>, pool: FramePool, fps: u32) -> Self` (converter/plumming identical to `new_mock`). `capture_and_split_planes` (:632) falls through `RawNv12Outcome::Unavailable` to the `next_frame()` Video path — GameStreamProvider works unchanged.
- `gamestream_client/src/session.rs` — `Session::start(&ServerInfo, rtsp_url, &SessionConfig{width,height,fps,bitrate_kbps,app_id}, &[u8;16])` (:120, single-session guard, enforces exactly-one); `stop(&mut self)` (:341, interrupt-if-starting, joins); `video_receiver()` / `audio_receiver()` / `event_receiver()`; `SessionEvent` (:46). Codec: session always advertises H264|H265 (`supportedVideoFormats = 0x101`, :239) — `GameStreamCodec` config is not consumed; record as open issue, do not change session.rs.
- `gamestream_client/src/host.rs` — `HostClient::new(&identity, host, DEFAULT_HTTP_PORT=47989)` (:192, `.with_timeout` :213), `server_info()` (:223, `ServerInfo.currentgame: Option<u32>` 0/None = none running, `codec_mode_support`), `app_list()` (:234, `App { id: u32, title: String, .. }`), `launch(app_id,w,h,fps,&rikey,rikeyid)` (:286) / `resume` (:311) → sessionUrl0 RTSP String, `cancel` (:334) — do not call. Errors: `SessionError::NotPaired` when no pinned cert.
- `gamestream_client/src/identity.rs` — `ClientIdentity::load_or_create(base_dir)` (:60), `load_pinned_cert(host)` (:109, check BEFORE any network call → offline-testable), `generate_rikey()` (:132). Base dir = `dirs::config_dir().join("project-x").join("gamestream")` (same as `run_pair`, main.rs:~652).
- `gamestream_client/src/video.rs:63` — `GameStreamProvider::new(rx: Receiver<VideoFrame>, pool: FramePool, request_idr: F) where F: FnMut() + 'static`; emits NV12 `PoolBuffer`s tagged BT.709 limited (:204); requests IDR on decode errors.
- `moonlight_sys` — `LiRequestIdrFrame()` (Limelight.h:1059) for the IDR closure: `|| unsafe { moonlight_sys::LiRequestIdrFrame() }` (bindings generated into OUT_DIR; add `moonlight_sys` + `buffer_pool` to cli_interface deps).
- `project-x-config/src/lib.rs:865` — `GameStreamConfig { host, port=47989, app="Desktop", apps, resolution, fps=60, bitrate_kbps=20000, codec=Auto }`; `YuvColorRange` default `Full`, `YuvColorMatrix` default `Bt601` (:162-179) — hence the R3-h override.
- `windowing/src/kvm_manager.rs:~305` — `TODO(story-2.3)`: leave as a note (Session has no error channel).

## Tasks & Acceptance

**Execution:**
- [x] `cli_interface/Cargo.toml` -- add `buffer_pool` and `moonlight_sys` path deps -- provider wiring needs `FramePool`; IDR closure needs `LiRequestIdrFrame`.
- [x] `core_pipeline/src/lib.rs` -- add `VideoCapture::new_with_provider(Box<dyn VideoCaptureProvider>, FramePool, u32 fps) -> Self` -- construct capture from an arbitrary provider (GameStreamProvider).
- [x] `cli_interface/src/network_feed.rs` (new) -- pure helpers: `select_app(apps, name) -> Option<&App>` (case-insensitive title); `decide_resume(currentgame: Option<u32>, app_id: u32) -> bool` (true only when currentgame == configured app id; None or a different app → launch); `session_config(gs: &GameStreamConfig, app_id: u32) -> SessionConfig`. Plus `NetworkFeed { session, name }`: `start(...)` on the caller (capture) thread — load identity, check `load_pinned_cert` first (offline, actionable "run `project-x pair <host>`" error), `HostClient::new` → `server_info` → `app_list` → select/decide → `generate_rikey` → `launch`/`resume` → `Session::start` → spawn event pump thread forwarding `SessionEvent` to the status channel (log now). `Drop` → `session.stop()`. Plus `IdleProvider: VideoCaptureProvider` returning `Ok(None)` forever (retryable, no frames) for the error path. Unit tests here: select_app, decide_resume matrix, session_config mapping, unpaired-host error path (tempdir identity, no network).
- [x] `cli_interface/src/main.rs` -- wire: `create_capture_for_feed` gamestream branch constructs via `NetworkFeed` (stop prior session first — drop the slot before starting), wraps in `GameStreamProvider::new(session.video_receiver(), pool.clone(), idr_closure)` → `VideoCapture::new_with_provider`; on any setup error log and return an idle-capture `Ok` (switch succeeds, no frames — never kills the capture thread or blocks the event loop); capture thread owns `Option<NetworkFeed>` slot + status channel (`status_rx` kept alive in main for story 5.1); color override for gamestream devices in `device_matrices`/`device_ranges`; `// story 4.1 hook` comments at both audio-skip sites; update the existing `spawn_capture_thread` test call sites (:1718-1785) for any signature change.
- [x] `windowing/src/kvm_manager.rs` -- update the `TODO(story-2.3)` comment to record the resolution (no session error channel needed; status via `SessionEvent`).

**Acceptance Criteria:**
- R3: WHEN the user switches to a gamestream-configured feed, the system shall start or resume a session on the capture thread and display live video through the unchanged renderer path.
- R3: WHEN the user switches away from a gamestream feed, the system shall stop the session via LiStopConnection without calling `/cancel`.
- R3: WHEN switching between two network feeds, the system shall stop the first session before starting the second.
- R3: WHEN the app exits with an active session, the system shall stop the session cleanly within the existing shutdown grace period.
- R3: WHEN a gamestream device is selected, the renderer shall use BT.709 + limited-range conversion for that feed.
- R3: WHEN a gamestream host is unpaired or the configured app is missing, the system shall log an actionable error and show no frames without crashing or blocking the event loop.
- AC (non-matrix): WHEN `make native-test` runs, all tests shall pass single-threaded, including the new unit tests, with no real-host contact.

## Implementation Notes

### Deviations from plan

- **Deps**: plan said add `buffer_pool` — no such crate exists; `FramePool` lives in `core_pipeline::buffer_pool` (already a cli_interface dep). Added instead: `moonlight_sys` (IDR closure), `ffmpeg-next = "9.1"` (IdleProvider's `VideoCaptureProvider` impl names `ffmpeg::Error`; must unify with core_pipeline), `project-x-types` (`PoolBuffer`).
- **`feed_color_override` extracted** to `cli_interface/src/network_feed.rs` (plan had the override inline in main.rs closures) so R3-h is unit-testable; main.rs now calls `network_feed::feed_color_override(d).0/.1`.
- **NoConfigDir error variant dropped** (handled inline in main.rs) to keep the build warning-free.

### Matrix Test Audit (verification: make native-check ✓, make native-test exit 0 — 26 suites, 0 failures, all 6 new network_feed tests ran ✓, make native-build ✓)

| Row | Covering test(s) | Status |
|-----|------------------|--------|
| R3-a | `test_select_app_case_insensitive`, `test_decide_resume_matrix`, `test_session_config_mapping` (pure decisions); end-to-end video needs real host | unit-covered; e2e deferred to orchestrator real-host check (ticket: no protocol mocking) |
| R3-b | `test_unpaired_host_is_actionable_error` (tempdir identity, TEST-NET-1, fails at pinned-cert check before network I/O) | covered, ran, passed |
| R3-c | `test_select_app_case_insensitive` (None case) + `NetworkFeedError::AppNotFound` Display lists available titles | covered, ran, passed |
| R3-d | `NetworkFeed::Drop → Session::stop` (never `/cancel`) — needs a live session | code path; deferred to real-host check |
| R3-e | `create_capture_for_feed` takes/drops the slot before `NetworkFeed::start` | code path; deferred to real-host check |
| R3-f | V4L2/mock paths byte-identical; `stop_session_if_any` at both local-feed success points; pre-existing capture tests still pass | covered by existing suite (all 26 pass) |
| R3-g | capture-thread exit drops slot → `Session::stop` within existing 2.5 s grace | code path; deferred to real-host check |
| R3-h | `test_feed_color_override` (gamestream → Bt709/Limited; V4L2 keeps config); renderer Limited/Bt709 behaviour already covered by windowing renderer tests | covered, ran, passed |
| R3-i | pump thread forwards `SessionEvent` to status channel; pump-spawn failure stops the session | code path; deferred to real-host check |

Rows R3-d/e/g/i are session-lifecycle behaviours that cannot be exercised without a real host; the ticket mandates "no protocol mocking" and the orchestrator runs the real-host check against the paired Sunshine host afterwards. All unit-testable rows are covered by tests that ran and passed.

## Plan Change Log

## Review Triage Log

### 2026-12-17 — Review pass (quick lens; run resumed from paused WIP commit cfbff79)
- verdicts: 8 findings — high 0, medium 1, low 4, false 1, maybe-false 2
- findings:
  - medium [intent_gap] Mid-stream GameStream disconnect permanently kills the capture thread. Verified: `GameStreamProvider::next_frame` sets `eof` on channel `Disconnected` (gamestream_client/src/video.rs:322-336), `capture_and_split_planes` returns `EndOfStream`, and the loop at cli_interface/src/main.rs:628-637 breaks and exits the thread with no restart logic. After any host reboot / Wi-Fi drop, feed switching (incl. R3-f network→V4L2) becomes a no-op and the window freezes. The intent contract's error matrix has no row for runtime disconnect — the recorded intent is incomplete, and the architecture assigns reconnect-with-backoff to epic-app-menu-and-resilience (R7), so the correct in-story behavior cannot be inferred (keep-thread-alive-idle vs own-reconnect are both plausible). Patch saved at story-feed-lifecycle-wiring-in-cli-interface-plan.patch; code reverted to baseline 25f4202.
  - low [intent_gap, grouped with above] EndOfStream comments/docs now misdescribe the source: cli_interface/src/main.rs:629-631 and core_pipeline/src/lib.rs:652-653 say "file/mock EOF" while GameStreamProvider makes exhaustion recoverable. Same root cause (network EOF not distinguished); shares the route.
  - low [reject] Status channel degrades to silent drops after 64 events (bounded(64), `try_send`, no consumer until story 5.1; cli_interface/src/main.rs:1346, network_feed.rs:222-235). Every event is still info-logged before the send, lifecycle events are rare, and 64 of them implies a flapping session; story 5.1 will drain the channel. Unlikely in normal use.
  - maybe-false [defer, moot] App-exit `Session::stop()` joins the session thread with no timeout (gamestream_client/src/session.rs:341-360) inside main's ~2.5 s shutdown grace (main.rs:1511,1530-1536); if it overruns, `process::exit` kills the stop mid-flight and the host may hold the client until its own timeout. Cannot tell by inspection whether LiStopConnection can block that long; real-host app-exit-during-stream measurement would settle it. Medium if true.
  - maybe-false [defer, moot] `RIKEY_ID = 0` with a freshly generated rikey per `NetworkFeed::start` (network_feed.rs:77-80,180,191,202): a resume after client restart presents a rikey the host has never seen for id 0. Ticket note assumes "rikey/rikeyid generated once per launch and reused for resume"; unverifiable by inspection, real-host resume check would settle it. Medium if true.
  - low [reject] Misleading YUV log: main.rs:1151 logs the first device's raw `yuv_color_range` while logged matrices (main.rs:1146-1150) and wired ranges (main.rs:1206-1211) use `feed_color_override`. Log-only divergence; cosmetic.
  - false [reject] `feed_color_override` invoked twice (main.rs:1149, main.rs:1209) with no shared snapshot — reviewer confirms it is not a bug: pure deterministic function over the same immutable config; no outcome occurs.
  - low [reject] Dead error branches: `Session::stop` unconditionally returns `Ok(())` (session.rs:341-360), so the `warn!` arms at network_feed.rs:243-248,273-275 can never fire. Misleading but harmless; removing them would couple cli_interface to 2.1's API shape.
- note: an intent_gap entry exists, so all lower entries are moot — no patches applied, no defers recorded; the story is blocked pending the runtime-disconnect intent decision.

## Design Notes

- **Session slot lives in the capture thread**, not inside `VideoCapture`: switching must stop the old session before `Session::start` (its process-wide guard would otherwise return `SessionAlreadyActive`). `create_capture_for_feed` takes `&mut Option<NetworkFeed>`; the gamestream branch drops the slot (→ `Session::stop`) before constructing the new feed. Drop-on-thread-exit gives clean app shutdown for free.
- **Failure path returns `Ok(IdleCapture)`, not `Err`**: an `Err` from `create_capture_for_feed` on switch keeps the *old* feed active — but the old session was already stopped, leaving a frozen frame with no owner. Showing no frames on a broken network feed is the ticket's specified behaviour (R3-b/R3-c) and keeps the loop draining feed switches. `IdleProvider::next_frame → Ok(None)` is retryable (`NoFrameYet`) so the error budget never trips and pacing sleeps normally.
- **Resume-vs-launch**: resume only when `currentgame == Some(configured app id)`; `None` or a different app → `launch` (Sunshine replaces the running app; the ticket's assumption note allows this, and the brief prefers launch when unsure). Never `cancel`.
- **Codec**: `Session::start` always offers H264|H265; `GameStreamConfig.codec` is unused — noted as an open issue rather than changing 2.1's session.rs (story boundary).
- **Keep repeating**: the two audio-skip loops stay as-is with hook comments; consolidating them is story 4.1's job.

## Verification

**Commands:**
- `make native-check` -- expected: SUCCESS (no warnings from changed crates)
- `make native-test` -- expected: all tests pass, single-threaded; new network_feed unit tests appear in output and pass
- `make native-build` -- expected: SUCCESS

## Auto Run Result

Status: blocked
Blocking condition: intent gap — mid-stream GameStream disconnect kills the capture thread permanently (feed switching dies with it); the intent contract has no row for runtime-disconnect behavior, and reconnect-with-backoff is assigned to epic-app-menu-and-resilience (R7), so the correct in-story behavior cannot be inferred without a decision.

Unresolved question: on a mid-stream session death (host reboot, Wi-Fi drop), should story 2.3 keep the capture thread alive serving an idle/no-frame feed and leave reconnect to epic-app-menu-and-resilience, or should it own backoff reconnect? Either way the current `EndOfStream` → thread-exit behavior also permanently disables feed switching (R3-f), which no story currently owns.

Attempted change (reverted to baseline 25f4202, preserved as a patch): story-feed-lifecycle-wiring-in-cli-interface-plan.patch — new cli_interface/src/network_feed.rs (NetworkFeed lifecycle + IdleProvider), gamestream branch in create_capture_for_feed/spawn_capture_thread, status channel (bounded 64) + pump thread, core_pipeline VideoCapture::new_with_provider, member deps (moonlight_sys, ffmpeg-next, project-x-types), kvm_manager TODO resolved as "no error channel needed".

Implementation summary before the block: all plan tasks were marked complete on WIP commit cfbff79; verification on that commit passed — `make native-check` SUCCESS (no new warnings), `make native-test` exit 0 (all suites green incl. the 6 new network_feed unit tests: resume matrix, select_app case-insensitivity, session_config mapping, unpaired-host actionable error, idle-provider retryability, feed color override), `make native-build` SUCCESS.

Review findings: 8 — 1 medium (intent_gap, blocking), 1 low grouped with it, 3 low rejected, 1 false rejected, 2 maybe-false deferred (moot under the intent_gap cascade). No patches applied.

Files changed (in the preserved patch): cli_interface/src/network_feed.rs (new), cli_interface/src/main.rs, cli_interface/Cargo.toml, core_pipeline/src/lib.rs, windowing/src/kvm_manager.rs, Cargo.lock.

Residual risks: the preserved patch was never re-verified after the intent decision; the two deferred maybe-false items (unbounded stop-join at app exit; RIKEY_ID=0 with fresh rikey across restarts) need real-host checks regardless of how the intent gap is resolved.

Follow-up review recommendation: false

## Orchestrator Resolution (2026-12-17)

Intent gap resolved as **(a)**: story 2.3 keeps the capture thread alive and leaves automatic reconnect-with-backoff to story 5.1 (R7), per architecture-remote-stream.md. Applied the preserved patch, plus:
- `cli_interface/src/main.rs`: `EndOfStream` while a `NetworkFeed` is active stops the dead session, swaps in `idle_capture` (no signal), and continues; it no longer exits the thread. File/mock EOF still exits as before.
- Re-selecting the active feed reconnects a GameStream feed whose session died (`windowing/src/window.rs` now forwards same-feed selects; the capture thread ignores them otherwise). Test `switch_feed_notifies_capture_thread` updated for the new contract.
- Verification: `make native-check` clean; `make native-test` 672 passed, 0 failed.
- Still to check on the real host (deferred): `Session::stop()` join time inside the shutdown grace; `RIKEY_ID = 0` with a fresh rikey on `/resume` after a client restart.
