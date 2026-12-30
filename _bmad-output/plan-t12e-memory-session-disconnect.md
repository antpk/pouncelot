---
title: 'T12e: memory, handles and processor after a Windows session disconnect'
type: bugfix
ticket: ''
created: '2026-12-30'
status: in-progress
baseline_revision: '6ee7099'
route: full
route_source: auto
risk: 'medium'
review: ''
review_source: ''
lenses_ran: []
review_loop_iteration: 0
context: []
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Problem:** Pouncelot on Windows, watching an Incus VM over SPICE, ran overnight in a disconnected session and ended at 6,850 MB private memory, 200,448 handles and 3.6 busy cores. The cause is not known.

**Approach:** Step 1 finds the cause by measurement; no fix is written before that. Step 2 fixes it, with a test that fails without the fix where possible and a before/after measurement.

**Success signal:** the same disconnect run keeps memory and handles level, and the processor load is explained.

</frozen-after-approval>

## Seen (2026-12-30)

Private 6,850 MB, working set 3,180 MB, 200,448 handles, 19 threads; main thread and four or five changing pool threads busy; no growth in 24 s; no log line after 23:13:32 (audio device gone). The VM draws in software.

**Sample of the overnight copy (08:36, two reads 15 s apart):** 199,854 of 200,482 handles are Events; 20 threads by type, 39 files, 2 shared graphics resources. Main thread processor time did not move (10,083.5 s); ntdll pool threads used about 3.6 cores. Private memory level at 6,991 MB, mostly blocks up to 1 MB (13,067 of up to 64 KB, about 9,000 of 256 KB to 1 MB) and ten of 128 MB. Events stayed after the owner reconnected.

This fits C1 and C7 better than C2, C3 and C5. It does not prove them. In the wgpu 30 D3D12 code every event it creates itself is closed again, and nothing waits for finished work per frame except the frame-latency wait in `acquire` (1 s limit): the events are likely made below wgpu (runtime or software renderer), not yet shown.

**After the sample (08:38):** with the desktop visible again, private memory fell from 6,993 to 6,378 MB in about a minute (events unchanged), processor near 100 %, and closing the window gave "not responding". So queued work was being worked off, which speaks for C1. The log wrote again from 08:33:44; there is no "session ended" line for the night.

**Wanted by the owner:** closing works at once, and coming back to the desktop leaves no minutes of old drawing work. The fix and its checks must cover both.

**Second reading (Qwen, checked against its own references only):** D3D12 `acquire` ignores the result of its 1 s frame-latency wait and goes on (`wgpu-hal` `dx12/mod.rs:1734-1740`), so a presentation that stalls slows drawing to about one frame a second but never stops it. The other `Acquired` arms cannot happen on D3D12 (only success or lost), so C2 is out there. C3 would have logged. The capture channel holds one frame. A failed present is not reported to our code.

## Possible causes (checked before measuring)

| # | Cause | Result |
|---|---|---|
| C1 | Drawing is not held back when the screen stops pacing it | **Confirmed** (below) |
| C2 | Drawing area rebuilt over and over | ruled out: no such arm counted |
| C3, C4, C5 | Reconnects, dead sound stream, SPICE objects | ruled out as the cause: level for 6 minutes disconnected with them present |
| C6 | Continuous drawing | real, separate: see (b) |
| C7 | Log stopped or a thread hangs | the log kept writing |

## Measured 2026-12-30 in the VM (test build with temporary logging, not committed)

4 cores, software D3D12 (Microsoft Basic Render Driver), Mailbox.

| State | Draws/s | Unfinished | Memory, handles |
|---|---|---|---|
| connected, source on | 57 | 0-1 | 325 MB, 790, 3 min level |
| disconnected, source on | 58 | 0-1 | 328 MB, 1,060, 6 min level |
| connected, source off | 32 | 1, acquire waits about 20 ms | 319 MB, 1,037, level |
| disconnected, source off | 51, finished about 35 | +16/s without limit, acquire waits 0 ms | 917 MB and 19,735 handles (19,128 events) after 75 s |

**Cause:** disconnected, waiting for the screen no longer slows drawing, and nothing else limits how many submitted pictures may be unfinished. Each one holds memory and about 17 event handles. It only shows when a picture costs more to draw than the drawing rate allows (the source-off page).

**Source off not noticed (c):** after the source went off, no SPICE session was created (no spice_glib lines after 09:18:32), so the Incus opener was waiting for the VM to run. It waits without any log line and shows the status in the window (`incus_wait.rs`, `spice_feed.rs` `on_idle`). Requests have a 10 s limit. Same code on Linux. Not shown: what the window showed; ask in the next run.

**Continuous drawing (b):** `render()` gives egui a `PointerMoved` on every draw once the pointer was ever over the window. Input events make egui ask for another draw at once, so it never stops. To be proven by the new test.

**Wanted by the owner:** closing works at once; coming back leaves no old drawing work.

## Code Map

- `crates/windowing/src/window/window.rs` -- `render()` (upload, acquire, egui input, submit, present); `about_to_wait` asks for a redraw again every 15 ms while `frame_dirty` (`present_owed`)
- `crates/windowing/src/render/renderer.rs` -- `Renderer` owns device and queue
- `crates/cli_interface/src/feeds/incus_feed.rs` -- `Opener::run`, the silent wait

## Tasks & Acceptance

Approved by the hub thread, which gave the order; each is its own commit.

- [x] (a) new `crates/windowing/src/render/in_flight.rs`, `renderer.rs`, `window.rs` -- count submitted and finished; with 2 unfinished, `render()` returns before the upload, leaving `frame_dirty` and `new_frame_pending` set; poll the device without blocking first
- [ ] (b) `window.rs` -- give egui the pointer position only when it changed (and again to a new egui context)
- [ ] (c) `incus_feed.rs` -- one log line each time the waiting status changes

**Acceptance Criteria:**
- While 2 submitted pictures are unfinished, the window shall not upload or submit another one, and shall not block.
- When one finishes, the newest picture shall be drawn without a new event from the source.
- When nothing changes and the pointer rests, egui shall not ask for another draw.
- When the Incus opener starts waiting or its reason changes, the log shall say so once.

## Design Notes

Limit 2: one being drawn and one queued, matching `desired_maximum_frame_latency: 1`; a renderer that keeps up never reaches it, so no delay is added. The completion callbacks run during `device.poll`, on the window thread. A skipped draw is retried by the existing `present_owed` path.

## Verification

- `make native-test` (single thread), `make native-check`, `make check-windows`, `make check-macos`
- in the VM: source off, connected, RDP closed 2-3 min, connected again, close by hand

## Implementation Notes

**Task (a) implemented 2026-12-30** (branch `fix/memory-session-disconnect`, baseline `6ee7099`; not committed).

Files touched:

- `crates/windowing/src/render/in_flight.rs` (new, 98 lines) — `InFlight` counter: `MAX_IN_FLIGHT = 2`, `may_submit()`, `unfinished()`, `submit()` returning a `Send + 'static` finish closure that owns an `Arc<AtomicUsize>` clone (valid on another thread and after the counter is dropped). Four unit tests in the same file, all passing.
- `crates/windowing/src/lib.rs` (+2) — `#[path = "render/in_flight.rs"] pub mod in_flight;` next to the renderer declaration.
- `crates/windowing/src/render/renderer.rs` (+6) — `pub in_flight: InFlight` field on `Renderer`, initialised `InFlight::new()` in `with_config`, so every renderer starts at zero.
- `crates/windowing/src/window/window.rs` (+22) — in `render()`: after the `frame_dirty` check and before any texture upload, `let _ = renderer.device.poll(wgpu::PollType::Poll);` (never waiting) then `if !renderer.in_flight.may_submit() { return; }`; right after `renderer.queue.submit(...)` in the same function, `renderer.queue.on_submitted_work_done(renderer.in_flight.submit())`.

Decisions and checks:

- The early return sits before the `new_frame_pending` upload block, so a skipped picture writes nothing to the queue and `frame_dirty`/`new_frame_pending` both stay set.
- **Retry path verified for every bail-out:** `about_to_wait` computes `present_owed = self.frame_dirty` and feeds it into `overlay_redraw_due(..., generation_changed || present_owed || list_open, ...)`. Because `present_owed` is OR-ed into the `generation_changed` argument, `overlay_redraw_due` returns true (throttled to 15 ms via `last_overlay_redraw`) whenever `frame_dirty` is set — including after this new return, and the same holds for the existing acquire Timeout/Occluded/Outdated/Lost bail-outs. `last_overlay_redraw` only advances when a redraw is actually requested or a present succeeds, so the retry cannot be starved. The newest picture is therefore drawn as soon as a slot frees, with no new event from the source.
- Poll result ignored with `let _ =`: a poll error means the device is gone, and the existing acquire/present paths report and recover from that.
- `capture_frame_ppm` also submits, but it is the screenshot path, not `render()`; per the story only `render()`'s submit is registered.
- No new dependencies; no `cargo fmt` run.

Verification run: `make native-check` clean (only the pre-existing `Rejected` dead-code warning in `cli_interface`); `cargo test -p windowing -- --test-threads=1` with `DISPLAY=:99` — 1010 lib + 7 + 4 + 7 + 23 + 3 + 1 tests, all passing, including the four new `in_flight` tests and both overlay render snapshot suites; `make check-windows` and `make check-macos` both finish clean. The in-VM disconnect measurement (source off, RDP closed, close by hand) is still outstanding — it needs the Windows VM.

## Plan Change Log

## Review Triage Log
