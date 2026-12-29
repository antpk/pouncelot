---
title: 'T13 B3: the bridge on Windows with five ready sockets'
type: feature
ticket: '6.3 (epic-windows-app tickets 5 and 6)'
created: '2026-12-29'
status: in-progress
baseline_revision: 'HEAD'
route: oneshot
route_source: pinned
risk: high
review: none
review_source: pinned
lenses_ran: []
review_loop_iteration: 0
followup_review_recommended: false
warnings: []
context:
  - 'AGENTS.md'
  - '_bmad-output/plan-t13-windows-incus.md'
---

<intent-contract>

## Intent

**Problem:** The bridge works on Unix with a private local socket; Windows has only a stub. The Incus bridge must work on Windows with five ready socket pairs instead of a path.

**Approach:** Change the bridge's shared parts from `#[cfg(unix)]` to `#[cfg(any(unix, windows))]`, keep Unix-specific parts (`socket_path`, folder, accept_loop) as `#[cfg(unix)]`, add Windows-specific `ChannelSockets` and `Ready` that hand out socket pairs, and make `open_console` create the pairs first before asking the server. Tests verify the Windows behaviour: two channels echo, five sockets then None, drop releases, server end gives None, refuse gives error, bytes right before drop arrive.

</intent-contract>

## Implementation Notes

<!-- Agent-owned. Append-only during implementation. -->

Started implementing the Windows bridge with ready socket pairs.

**What changed:**

1. Changed all shared bridge components from `#[cfg(unix)]` to `#[cfg(any(unix, windows))]`: Stage, Bridge struct fields, Drop, Ending, wait_for_ends, EndingRuntime, spawn_channel, Counted, control_task, carry, and their constants (CHANNEL_WAIT, CONTROL_WAIT, DROP_WAIT, CLOSE_LIMIT, MAX_CHUNK).

2. Kept Unix-only parts as `#[cfg(unix)]`: socket_path field, folder field, make_folder, accept_loop, ACCEPT_WAIT.

3. Removed the `#[cfg(not(unix))]` stub entirely; the bridge now exists on both Unix and Windows.

4. Added Windows-specific components:
   - `const CHANNELS: usize = 5;` for the number of channels (main, display, cursor, inputs, playback)
   - In `open_console`: makes socket pairs first with `socket_pair::make_pairs(CHANNELS, 2s)` before building the runtime or asking the server; logs the error kind and returns `ApiError::LocalSocket` on failure
   - `struct Ready` holds the unused pairs, runtime handle, console, error, stage_rx, running, and chan_done sender
   - `#[derive(Clone)] pub struct ChannelSockets(Arc<Mutex<Option<Ready>>>)` with `pub fn take() -> Option<TcpStream>` that:
     - locks the mutex (poisoned lock is used, not panicked)
     - returns None if no Ready, or if stage != Run
     - pops one pair, sets `ours` to non-blocking
     - under `handle.enter()`, converts to tokio TcpStream and calls spawn_channel
     - returns `theirs` (the end given to SPICE)
     - if any step fails, drops both ends and returns None
     - lock is held until spawn_channel counts the channel
   - `Bridge` gets field `sockets: ChannelSockets` (Windows only) and method `pub fn channel_sockets(&self) -> ChannelSockets`
   - `Drop for Bridge` on Windows first takes Ready out under lock, drops it, then moves stage to Finish

5. Updated `lib.rs`: removed `#[allow(dead_code)]` comment, fixed crate comment to mention both Unix and Windows.

6. Wrote Windows tests in `bridge_windows.rs` covering:
   - two channels echo different bytes, each gets only its own
   - five take() calls give sockets, sixth gives None
   - after bridge dropped, kept ChannelSockets gives None
   - after fake.close_control() and has_ended(): take() gives None, channel taken before reads its end, error() is None
   - DataMode::Refuse: taken socket reads its end (0 bytes) and error() gives the error
   - bytes written right after take(), then bridge dropped: all bytes reach fake.recorded()

**Verification:**

- Linux tests: `CARGO_TARGET_DIR=target/host cargo test --locked -p incus_client -- --test-threads=1` passes all 61 tests.
- Windows build: `wbuild.sh incus_client` completes successfully; only pre-existing warnings from test files (fake_incus/mod.rs unused PathBuf, console.rs unused imports).

**Uncertainties:**

- The Windows tests cannot be run on this Linux computer; the thread will run them on a Windows computer.
- The exact timing of when bytes written right before drop arrive depends on the end thread's CHANNEL_WAIT and DROP_WAIT timing.
