---
title: 'Overlay Status Line and Reconnect with Backoff'
type: feature
ticket: 1
created: '2026-12-17'
status: ready-for-dev
baseline_revision: 'b8c4ee2f756f86c44c8850aab95922ed78cb215b'
route: 'full'
route_source: 'auto'
risk: 'medium'
review: ''
review_source: ''
lenses_ran: []
review_loop_iteration: 0
followup_review_recommended: false
context:
  - _bmad-output/initiative-remote-stream/architecture-remote-stream.md
  - AGENTS.md
warnings: []
deferred: []
---

<intent-contract>

## Intent

**Traces:** R1 (epic-app-menu-and-resilience), parent R7 (initiative-remote-stream)

**Problem:** When a gamestream (network) feed dies mid-stream the app swaps in the idle capture and only recovers if the user re-selects the feed; nothing on screen says what the network feed is doing (connecting, streaming, reconnecting, unpaired, host unreachable).

**Approach:** The capture thread — sole owner of the feed lifecycle — publishes a small `NetworkFeedStatus` enum through the existing redraw-proxy `EventLoopProxy` as a new `WindowCommand::SetNetworkStatus(Option<NetworkFeedStatus>)`; the overlay stores it and renders a bottom-left status pill. On `EndOfStream` the capture thread retries `create_capture_for_feed` for the same feed with exponential backoff (1s→30s cap, reset on success), stopping on feed switch, shutdown, or an unpaired host.

## Boundaries & Constraints

**Always:** INV-1 winit hot path non-blocking — status reaches the overlay only via channel/proxy events drained in the event loop; the overlay does no I/O and no per-frame allocation. INV-2 reconnect runs on the capture thread only, never the event loop. INV-3 one file per module (`<crate>/src/*.rs`). INV-4 no `.unwrap()` in production code; `log` macros only in library crates. INV-5 reconnect reuses the feed lifecycle (`NetworkFeed::start` already does resume-if-running-else-launch), so the assumption in the ticket notes holds by construction.

**Never:** Do not touch CH9329 config-write code. Do not mock the Sunshine protocol for verification (real-host AC is user-run). Do not retry an unpaired host. Do not show network status for V4L2/mock/file feeds (status `None`). Do not change the V4L2 capture path behavior.

## I/O & Edge-Case Matrix

| ID | Scenario | Input / State | Expected Output / Behavior | Error Handling |
|----|----------|--------------|---------------------------|----------------|
| R1-01 | Session dies mid-stream | `Ok(CaptureOutcome::EndOfStream)` with active network feed | Stop session, swap idle capture, publish `Reconnecting {attempt:1, retry_in_secs:1}`; retry `create_capture_for_feed` after 1s, 2s, 4s, 8s, 16s, 30s (cap 30s) until success | Setup failure → publish `HostUnreachable`, double delay, retry |
| R1-02 | Reconnect succeeds | `create_capture_for_feed` Ok for gamestream feed | New capture installed, backoff reset, publish `Streaming` | — |
| R1-03 | User switches feed during backoff | `feed_switch_rx` non-empty while waiting | Reconnect loop exits without consuming the switch; main loop handles it; status follows the new feed | — |
| R1-04 | Shutdown during backoff | `shutdown` flag set while waiting | Reconnect loop exits at sub-second granularity | — |
| R1-05 | Host unpaired on setup | `NetworkFeedError::NotPaired { host }` | Publish `NotPaired { host }`; log that `project-x pair <host>` is needed; NO retry | Terminal state; re-selecting the feed retries setup |
| R1-06 | V4L2/mock/file feed selected | Feed index is non-network | Publish `None`; overlay shows nothing new | — |
| INV-1 | Status delivery | Capture thread publishes status | Delivered via `EventLoopProxy::send_event` (also wakes the loop); event loop stores it in the overlay; generation bump schedules the redraw | `send_event` errors ignored |
| R1-07 | SessionEvents arrive | `ConnectionTerminated {code}`, `StageFailed` on `status_rx` | Capture thread drains and logs them (reconnect is driven by `EndOfStream`) | Channel bounded(64), try_send drops when full |

</intent-contract>

## Code Map

- `cli_interface/src/main.rs` -- capture thread: `create_capture_for_feed` (~:237, returns `Result<VideoCapture, String>` today), EndOfStream branch (~:621), feed-switch branch (~:648), initial creation (~:445), `status_tx`/`_status_rx` creation (:1376, receiver currently unused), `spawn_capture_thread` call (:1381).
- `cli_interface/src/network_feed.rs` -- `NetworkFeed::start` (:157) = identity → cert check → serverinfo → applist → resume-or-launch → `Session::start`; `NetworkFeedError::NotPaired { host }` (:41); pump thread forwards `SessionEvent` to `status_tx`. Add `ReconnectBackoff` here.
- `windowing/src/window.rs` -- `WindowCommand` enum (:59, derives Clone :51), `handle_window_command` (:2184, `SetDeviceStatus` at :2197), `WindowManager::set_device_status` (:1342) as the setter pattern, `about_to_wait` (:2784) redraw scheduling via `state_generation` change.
- `windowing/src/overlay.rs` -- `Overlay` struct fields (:204-222), setter-bumps-generation pattern (`set_kvm_connection_status` :384-391), `render` (:419) call order, `render_kvm_status_pill` (:631, bottom-left above telemetry strip), `FeedbackColor` (:45).
- `windowing/src/lib.rs` -- module list + re-exports (:6-20, :28).
- `windowing/tests/overlay_gpu_render.rs` -- offscreen egui-wgpu render check (skips without adapter); pattern for a per-status render test.
- `gamestream_client/src/session.rs` -- `SessionEvent` variants (:60-90); `Session::start` returns once the stream is up (success = connected session).

## Tasks & Acceptance

**Execution:**
- [ ] `windowing/src/network_status.rs` -- NEW: `NetworkFeedStatus` enum (`Connecting`, `Streaming`, `NotPaired { host }`, `HostUnreachable`, `Reconnecting { attempt, retry_in_secs }`) + `display()` returning the overlay string per state; derive `Debug, Clone, PartialEq, Eq`. Unit tests for `display()`.
- [ ] `windowing/src/overlay.rs` -- add `network_status: Option<NetworkFeedStatus>` field (+ manual `Default`), `set_network_status()` bumping `state_generation` only on change, `render_network_status_pill()` bottom-left above the telemetry strip (KVM pill stacks above it when both visible), color per state; unit tests for setter/generation semantics.
- [ ] `windowing/src/window.rs` -- `WindowCommand::SetNetworkStatus(Option<NetworkFeedStatus>)` + handler arm calling `WindowManager::set_network_status` (delegates to overlay).
- [ ] `windowing/src/lib.rs` -- `pub mod network_status;` + re-export `NetworkFeedStatus`.
- [ ] `cli_interface/src/network_feed.rs` -- `ReconnectBackoff` (attempt counter; `next_delay()` → 1, 2, 4, 8, 16, 30, 30…; `reset()`; `attempt()`); unit test covers the full schedule and reset-on-success.
- [ ] `cli_interface/src/main.rs` -- (a) change `create_capture_for_feed` error type `String` → structured `FeedSetupError { NotPaired { host }, Other(String) }` and publish status at the choke point (`Connecting` before session start, `Streaming` on success, `NotPaired`/`HostUnreachable` on failure, `None` for non-network feeds); (b) move `status_rx` into `spawn_capture_thread` and drain/log `SessionEvent`s each loop iteration; (c) replace the EndOfStream idle-swap branch with `reconnect_network_feed()` implementing the R1-01..R1-05 matrix (1s-granular sleep publishing the countdown, shutdown + `feed_switch_rx.is_empty()` checks, reuse of `create_capture_for_feed`); (d) status publisher helper via `redraw_proxy_holder`.
- [ ] `windowing/tests/overlay_gpu_render.rs` -- render each `NetworkFeedStatus` state without panic (skips without a GPU adapter).

**Acceptance Criteria:**
- R1-01: WHEN the network session ends mid-stream, the overlay shall show a reconnect countdown with attempt number and the capture thread shall retry with delays 1, 2, 4, 8, 16, then 30s capped, while the feed stays active.
- R1-02: WHEN a reconnect attempt succeeds, the backoff shall reset to 1s for the next failure and the overlay shall show Streaming.
- R1-05: WHEN setup fails because the host is unpaired, the system shall show Not paired with the `project-x pair <host>` hint and shall not retry.
- R1-06: WHEN a V4L2 or mock feed is active, the overlay shall show no network status.
- INV-1: the event loop shall receive status only through the existing proxy/channel machinery with no I/O or allocation per frame.

## Implementation Notes

## Plan Change Log

- 2026-12-17 (implementation): dropped the planned `FeedSetupError { NotPaired{host}, Other(String) }` type. `create_capture_for_feed` keeps `Result<VideoCapture, String>` because gamestream setup errors never surface as `Err` on the initial-capture/feed-switch path (R3 contract: log + fall back to idle capture, the switch still succeeds). The structured `NetworkFeedError` is carried instead by the new `try_start_gamestream` helper (used by both `create_capture_for_feed`'s gamestream branch and `reconnect_network_feed`), which is where the NotPaired-vs-unreachable distinction is needed. No behavior change vs the plan.
- 2026-12-17 (implementation): reconnect reuses a new `try_start_gamestream(app_config, device_index, network_feed, status_tx, [telemetry]) -> Result<VideoCapture, NetworkFeedError>` extracted from `create_capture_for_feed`'s gamestream branch rather than calling `create_capture_for_feed` verbatim — identical feed lifecycle (stop old session → `NetworkFeed::start` resume-or-launch → provider wrap), but returns the structured error the backoff loop needs. Design Notes' "reuses create_capture_for_feed verbatim" is satisfied in substance.
- 2026-12-17 (implementation): status publishing is split — `create_capture_for_feed` clears the status (`None`) at entry and the gamestream branch publishes `Connecting` → `Streaming`/`NotPaired`/`HostUnreachable`; V4L2 and mock feeds show nothing new (INV-4).
- 2026-12-17 (implementation): fixed two test-authoring errors found by `make native-test`: `reconnect_backoff_schedule_and_reset` miscounted attempts (8 calls → attempt 8, not 9) and `kvm_and_network_pills_stack_without_overlap` had an inverted y-comparison (egui y grows downward; the network pill sits at the very bottom, so net y > kvm y). Render layout itself was correct.

## Review Triage Log

## Design Notes

Status flows capture-thread → event loop through `EventLoopProxy::send_event` (same proxy the capture thread already uses for `RedrawRequested`), so delivery is push-based and wakes the loop immediately; `about_to_wait`'s existing `state_generation`-change detection schedules the throttled redraw. The overlay change is one `Option` field read by the painter — no channels or locks on the render path.

Reconnect reuses `create_capture_for_feed` verbatim, which satisfies the ticket assumption that reconnect re-runs the feed lifecycle (resume if the app is still running, else launch) — `NetworkFeed::start` already implements resume-or-launch. Backoff reset happens on a successful `create_capture_for_feed` (which returns only after `Session::start`, i.e. a connected session); `ConnectionStarted` is logged, not used as the reset trigger, to avoid a second source of truth.

Countdown publishing: during each backoff wait, publish `Reconnecting { attempt, retry_in_secs }` once per elapsed second (sleep in ≤1s steps checking shutdown and `feed_switch_rx.is_empty()`), so the overlay shows a live countdown without the event loop doing any timing of its own.

```rust
// cli_interface/src/network_feed.rs
pub struct ReconnectBackoff { attempt: u32 }
impl ReconnectBackoff {
    pub fn next_delay(&mut self) -> Duration { // 1,2,4,8,16,30,30,...
        self.attempt += 1;
        let secs = 1u64 << (self.attempt - 1).min(5); // saturates at 32
        Duration::from_secs(secs.min(30))
    }
}
```

## Verification

**Commands:**
- `make native-check` -- expected: SUCCESS (clippy-clean on the changed crates)
- `make native-test` -- expected: all tests pass, including the new `ReconnectBackoff` schedule test and overlay status tests

**Results (2026-12-17):**
- `make native-check`: SUCCESS.
- `make native-test`: 685 passed, 0 failed, 5 ignored (single-threaded). New tests included: `network_feed::tests::reconnect_backoff_schedule_and_reset`, `overlay::tests::network_status_hidden_when_none`, `overlay::tests::network_status_renders_each_state`, `overlay::tests::set_network_status_bumps_generation_only_on_change`, `overlay::tests::kvm_and_network_pills_stack_without_overlap`, `network_status::tests::*` (6), and `overlay_gpu_render::network_status_pill_reaches_pixels` (GPU pill render, skips without an adapter — ran and passed here).
- Live verification against a real Sunshine host at 60 fps: NOT performed in this worktree run (story 3 established the live baseline; this story's reconnect path re-runs the same `NetworkFeed::start` lifecycle).