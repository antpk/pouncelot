---
title: 'T12e: memory, handles and processor after a Windows session disconnect'
type: bugfix
ticket: ''
created: '2026-12-30'
status: done
baseline_revision: '6ee7099'
route: full
route_source: auto
risk: 'medium'
review: thorough
review_source: pinned
lenses_ran: [adversarial, edge-case-hunter, verification-gap]
review_loop_iteration: 0
context: []
followup_review_recommended: false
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

**Continuous drawing (b):** `render()` gives egui a `PointerMoved` on every draw once the pointer was ever over the window. Input events make egui ask for another draw at once, so it never stops. **Proven 2026-12-30** by `the_same_pointer_moved_every_pass_never_stops_repainting`: with the same `PointerMoved` on every pass, egui's `repaint_delay` stays `Duration::ZERO`.

**Wanted by the owner:** closing works at once; coming back leaves no old drawing work.

## After the fix (2026-12-30, in the same VM, test builds with temporary logging, not committed)

The owner closed RDP, connected again and closed the window by hand.

| State | Memory, handles | Processor | Skipped at the limit |
|---|---|---|---|
| connected, source on | 324 MB, 804 | busy drawing the picture | 0 |
| connected, source off | 315 MB, about 760 | 0.2 s in 12 s (before: about 2.8 s a second) | 0 |
| disconnected, source off, over 5 min | 315 MB, 722-755, level | almost none | 0 |
| second copy that redraws without pause, disconnected, about 100 s | 309 MB, 692-701, level | about 3.5 cores | 100, each with 2 unfinished |
| before the fix, disconnected, source off, 75 s | 917 MB, 19,735, growing | | |

The window said the virtual machine is stopped. It closed right away; the log shows the shutdown complete in the same second.

**Limit of the proof for (a):** with (b) the normal copy drew almost nothing, so its level numbers prove (b), not the limit. The limit was seen to act only in the second copy, and there the pressure was much lower than before the fix: about 1 skipped draw a second, against 16 more unfinished drawings a second then. That copy was also started after RDP was already closed. The case of fast unfinished growth with the limit in place was not reproduced. The sampling of the first copy stopped at 10:21, before the window was closed.

## Code Map

- `crates/windowing/src/window/window.rs` -- `render()` (upload, acquire, egui input, submit, present); `about_to_wait` asks for a redraw again every 15 ms while `frame_dirty` (`present_owed`)
- `crates/windowing/src/render/renderer.rs` -- `Renderer` owns device and queue
- `crates/cli_interface/src/feeds/incus_feed.rs` -- `Opener::run`, the silent wait

## Tasks & Acceptance

Approved by the hub thread, which gave the order; each is its own commit.

- [x] (a) new `crates/windowing/src/render/in_flight.rs`, `renderer.rs`, `window.rs` -- count submitted and finished; with 2 unfinished, `render()` returns before the upload, leaving `frame_dirty` and `new_frame_pending` set; poll the device without blocking first
- [x] (b) `window.rs` -- give egui the pointer position only when it changed (and again to a new egui context)
- [x] (c) `incus_feed.rs` -- one log line each time the waiting status changes

**Acceptance Criteria:**
- While 2 submitted pictures are unfinished, the window shall not upload or submit another one, and shall not block.
- When one finishes, the newest picture shall be drawn without a new event from the source.
- When nothing changes and the pointer rests, egui shall not ask for another draw.
- When the Incus opener starts waiting or its reason changes, the log shall say so once.

## Design Notes

Limit 2: one being drawn and one queued, matching `desired_maximum_frame_latency: 1`; a renderer that keeps up never reaches it, so no delay is added. The completion callbacks run during `Instance::poll_all`, on the window thread. A skipped draw is retried by the existing `present_owed` path.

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

**Tasks (b) and (c) implemented 2026-12-30** (branch `fix/memory-session-disconnect`, on top of task (a)'s commit `252008d`; not committed, per the dispatch order).

Files touched:

- `crates/windowing/src/window/pointer_forward.rs` (new, 195 lines) — `PointerForward`: remembers the pointer position (points) last given to the current egui context and pushes `Event::PointerMoved` only when it changed (`forward`), forgets it when a queued `PointerMoved`/`PointerButton` moved egui's pointer elsewhere (`note_queued`) or the egui context is new (`reset`). Five tests in the same file, no window needed.
- `crates/windowing/src/window/window.rs` (+24/−4) — field `pointer_forward` on `WindowAppHandler`, initialised in `new()`; `reset()` where `egui_ctx` is made anew (surface-format change); `render()` forwards through `forward()` instead of pushing every draw, and calls `note_queued()` before appending `pending_egui_events`; module declared `#[path = "pointer_forward.rs"] pub(crate) mod pointer_forward;`.
- `crates/cli_interface/src/feeds/incus_feed.rs` (+22/−1) — `Opener::run` keeps `last_wait_status` and emits one `log::info!("incus {vm}: waiting, {words}")` when the waiting status is first set and each time it changes, not on every retry; new `wait_words()` maps the four wait statuses (`VmStopped`, `VmPaused`, `ConsoleInUse`, `Connecting`) to plain words, anything else to "waiting". No password or address in the line; no new test (the existing opener tests cover the wait path).

Decisions and checks:

- **The bug, proved:** egui 0.38 `InputState::wants_repaint_after` returns `Some(ZERO)` whenever `!events.is_empty()`, so any event — even a `PointerMoved` to the position egui already holds — makes `repaint_delay` zero and `about_to_wait` obey it. Test `the_same_pointer_moved_every_pass_never_stops_repainting` shows five passes with the same position all ending at `Duration::ZERO`.
- **The fix, proved:** with the gate, the first pass sends the position (`repaint_delay` zero), the passes after send nothing, and from the second empty pass on `repaint_delay` is idle (≥ 5 s, the threshold `render()` already reads as idle). One quirk measured: the FIRST empty pass still reports zero, because egui settles each immediate repaint request over two passes; the test allows exactly that one pass.
- **A changed position is passed on**, even by 0.5 points (`a_changed_position_is_passed_on`) — hover and clicks follow the pointer; a scale-factor change alters the position in points, so it goes through too.
- **Queued events checked:** `pending_egui_events` carries `Key`, `Text`, `PointerButton { pos }`, `PointerMoved(FAR_AWAY)` (from `release_egui_buttons`) and `MouseWheel`. Only the button and the far-away move change egui's pointer, so `note_queued` forgets the remembered position for exactly those; without it, egui would stay at `FAR_AWAY` after a cancelled release while the gate kept believing the real position. Keys, text and wheel do not reset. `last_mouse_pos` is never set back to `None`, so the gate cannot go stale that way.
- **Nothing else relied on the per-draw event:** hover in lists and the settings panel reads egui's remembered pointer position; clicks arrive as `PointerButton` events with their own position; both overlay snapshot suites and all 1015 windowing lib tests pass unchanged.
- No new dependencies; no `cargo fmt` run; the stray untracked `moonlight_sys/` folder at the repo root is a leftover from before the crates move (`crates/moonlight_sys` is the real one) and was left alone.

Verification run for (b)+(c): `make native-check` clean (only the pre-existing `Rejected` warning); `CARGO_TARGET_DIR=target/host DISPLAY=:99 cargo test -p windowing -- --test-threads=1` — 1015 lib (1010 + 5 new) + 7 + 4 + 7 + 23 + 3 + 1, all passing; `cargo test -p cli_interface -- --test-threads=1` — 223 + 2 + 3, all passing; `make check-windows` and `make check-macos` clean. The in-VM disconnect measurement is still outstanding.

## Auto Run Result

Status: built

Tasks (b) and (c) of T12e implemented on top of task (a) (commit `252008d`).

**Summary of implemented change:** (b) the window no longer feeds egui the same `PointerMoved` on every draw — a new `PointerForward` type forwards the pointer position only when it changed (in points), forgets it for a new egui context or when a queued button/far-away move took egui's pointer elsewhere; this stops the endless redraw loop proved in the measurement. (c) the Incus opener logs one `log::info!` line when it starts waiting and each time the waiting reason changes, naming the VM and the reason in plain words, nothing else.

**Files changed:**

- `crates/windowing/src/window/pointer_forward.rs` (new) — the change-only pointer gate, five tests.
- `crates/windowing/src/window/window.rs` — gate wired into `render()`, reset on egui-context recreation.
- `crates/cli_interface/src/feeds/incus_feed.rs` — one log line per waiting-status change in `Opener::run`, `wait_words()` helper.
- `_bmad-output/plan-t12e-memory-session-disconnect.md` — this file.

**Review:** none, no lenses launched (dispatch order).

**Verification performed:** `make native-check` clean (pre-existing `Rejected` dead-code warning only); windowing tests single-threaded with `DISPLAY=:99`: 1015 lib + 7 + 4 + 7 + 23 + 3 + 1 all passing (includes the 5 new gate tests and both overlay snapshot suites); cli_interface tests single-threaded: 223 + 2 + 3 all passing; `make check-windows` and `make check-macos` clean. Diff since baseline `6ee7099` read in full (includes task (a)'s committed work).

**Residual risks:**

- The in-VM disconnect measurement (source off, RDP closed 2–3 min, connected again, close by hand) is still outstanding — it needs the Windows VM; it covers task (a) mainly, and (b) reduces the redraw load it measures.
- After an immediate repaint request egui settles over two passes, so one extra draw can follow the last pointer move; that is egui's own logic, bounded, and the window's 5 s idle threshold absorbs it.
- Tasks (b) and (c) are uncommitted; the plan asks for each task as its own commit, which the dispatch order left to the hub.

## Plan Change Log

## Review Triage Log

| Lens | Finding | Verdict | Route | Evidence |
|---|---|---|---|---|
| edge | The new per-frame `Device::poll` aborts the app when the device is lost | high | patch | wgpu 30 treats a poll error it cannot name as fatal (panic, release aborts), while submit and present ignore a lost device. Fixed: `Instance::poll_all`, which ignores a failing device. |
| edge, verification-gap | With the device lost and the limit reached, `render()` returns early for good; the comment claiming recovery is wrong | low | reject | The app never recreates a lost device, so nothing could be drawn without the limit either; events and closing do not pass through this path. The wrong comment was removed with the fix above. |
| edge | A completion callback that is dropped uncalled leaks a slot | low | reject | Only possible when the device itself is gone. |
| edge | A queued `PointerGone` is not handled by `note_queued` | false | reject | Nothing in the windowing crate queues `PointerGone`. |
| edge | A NaN pointer position is forwarded on every draw | false | reject | The position is the window system's cursor position divided by a non-zero scale. |
| edge | `wait_words` has a catch-all arm | low | reject | It only words a log line. |
| verification-gap | No test observes the Incus waiting line | low | reject | Log line only; a test needs a log capture harness. |
| verification-gap | Nothing tests that `render()` uses the in-flight limit | medium | defer | `render()` needs a window and a GPU; the limit is unit tested and the wiring is checked by the measurement in the VM. |
| verification-gap | Nothing tests that `render()` uses `PointerForward` | medium | defer | Same reason; the type is tested against a real egui context. |
| adversarial | With the device lost and two pictures unfinished, the limit never opens again, with no log line | low | reject | Same as the edge and verification-gap row above: a lost device is never recreated, so nothing can be drawn either way. |
| adversarial | A completion callback that is dropped uncalled leaks a slot | low | reject | As the edge row above. |
| adversarial | `Renderer::in_flight` is public and a skipped draw is not logged | low | reject | One caller; the screenshot path waits for its own work. A log or a wrapper adds code for no case seen. |
| adversarial | A draw skipped at the limit waits for the next 15 ms retry, not for the GPU to finish | low | reject | Only at the limit, which the connected runs never reached; waking from the callback needs new plumbing. |
| adversarial | A limit of 2 may be reached on healthy GPUs and drop frames | maybe-false | defer | Unfinished stayed 0 or 1 on the software renderer; not counted on a real GPU. Medium if true, unverified. |
| adversarial | Closing queues behind posted redraws | low | reject | `render()` does not block at the limit, so the queued events drain at once. The order of events is unchanged. |
| adversarial | A click makes the next draw send the same pointer position again | low | patch | Fixed: `note_queued` remembers the queued position instead of forgetting. |
| adversarial | The pointer position goes to egui before the queued button events, which can cancel a click | maybe-false | reject | The order is the one before this change; it needs a move between the click and the draw. Low if true. |
| adversarial | A NaN position is forwarded on every draw | false | reject | As the edge row above. |
| adversarial | No test runs hover, clicks or tooltips with the forwarding | low | reject | An unchanged position is the only thing skipped, and egui keeps it. |
| adversarial | No test covers the skipped draw in `render()` | medium | defer | Same as the verification-gap rows above. |
| adversarial | No log line when a wait ends | low | patch | Fixed: one line when the console opens after a wait. |
| adversarial | `wait_words` has a catch-all arm | low | reject | As the edge row above. |
| qwen, adversarial | The screenshot path submits without taking a slot | low | reject | It waits for its own work on the window thread, so `render()` cannot run beside it. |
| qwen, adversarial | The counter uses `Relaxed` although the closure may run on another thread | low | reject | The count guards no other memory, and wgpu runs the callbacks on the thread that polls. |
| qwen, adversarial | A surface format change at the limit is applied one retry later | low | reject | Harmless delay of at most one retry. |
| qwen, verification-gap | The queued-event test does not look at egui's own pointer position | low | reject | egui's behaviour was read in its source; the test would only guard a later egui change. |

Second pass, on the fixed branch: Qwen read the three lens files and found the
three fixes correct and no blocking defect.

Checks on the fixed code: `ci-local` in the project image (2354 tests, 0
failed), `check-windows`, `check-macos`, `scripts/check-source-kinds.sh` and a
build without `audio` pass; the `in_flight` and `pointer_forward` tests passed
30 times in a row.
