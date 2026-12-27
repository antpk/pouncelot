# Review of T3, T4 and T5c with BMad's lenses (item 4.13)

Reviewed on 2026-12-27 as the code is on `main` at `f3f6174`, with `bmad-review`: the adversarial, edge-case and verification-gap lenses, each reviewer reading the lens's own instruction file. Every finding below was then checked in the code by the thread's own agent (Opus). Nothing was tried on a real machine.

**Verdicts:** *real* (the code does this), *rare* (real, but only when a queue is full or a connection ends at the same moment, and the effect passes by itself), *known* (already in item 6.5 or `deferred-work.md`), *wanted* (the code or a test says so on purpose), *no* (does not happen).

**Models:** H = Gemini Helium, Q = Qwen. **Lenses:** A = adversarial, E = edge-case, V = verification-gap.

| Part | A | E | V |
|---|---|---|---|
| T3 key and pointer forwarding | H | H, Q | H |
| T4 errors | H, Q | H | H |
| T5c control and frame rate | H | H, Q | H |

## Result

The ranges themselves hold: T3 moved code without changing it, T4 changed no "try again" into "give up" and lost no error text, and T5c's pointer rules are right for a window that has the focus. Most findings are older than the three threads.

### Fixed in this branch

F1 `d92686f` and `c19e9db`, F2 `3d8b7a4`, F3 `2580cdb`, F4 `c3569c1`, F5 `70e5d7f`, F6 `27485d1` and `7fa481b`, F7 `aaecfbd` and `6e5cdc5`.

| # | Finding | Lens, model | Evidence |
|---|---|---|---|
| F1 | A source switch can be lost while the capture thread is busy: the window and the keyboard are then on another computer than the picture | T3 E, H | `send_capture_command` (`window.rs`) drops a `Switch` when the queue of 16 is full; `change_feed_state` has already moved the target. The queue is not read while a source is being opened. Only `ApplySources` is kept for later |
| F2 | After everything was released, an older owed key release is still sent, and can let go of a key pressed since (VNC, SPICE, RDP) | T3 A and E, H | `retry_pending_kvm_must_deliver` and `flush_pending_key_releases` (`forward_flow.rs`) clear only `pending_release_all`; focus loss and `toggle_to_passive` (`window.rs`) clear neither flag |
| F3 | After the list of sources changed, the status still belongs to the source before | T5c A, H | `apply_sources` never calls `update_kvm_connection_status`; `change_feed_state` does |
| F4 | The first frame rate shown is too high: it includes pictures replaced before the window existed or before the switch | T5c A and E, H | `drop_counter` is only emptied by `update_instability_indicator`, which does nothing without an overlay; `restart_frame_rate` does not empty it |
| F5 | With the pointer dot switched off, every mouse move still redraws the window | T3 A, H | the `CursorMoved` arm (`window.rs`) does not ask `cursor_dot.enabled`, unlike `cursor_dot::should_show`, which decides about drawing |
| F6 | A capture card that only FFmpeg can open may end after eleven pictures: FFmpeg's "send me more first" counts as an error | T4 A and E, H and Q | `FfmpegProvider::next_frame` (`core_pipeline/src/lib.rs`) goes on only for `Eof`, not for `EAGAIN`; `new_auto` uses it when V4L2 fails. Needs a video format whose pictures arrive out of order |
| F7 | Missing tests for behaviour that is easy to break: room kept for releases in a half-full queue, releases for a removed source, a list change that lands on a controlled source, the frame rate after a restart at the same rate, redraw when the frame-rate text changes | T3 and T5c V, H | no test fails when the line in question is removed |

### For the planning thread and the owner

| # | Finding | Lens, model | Evidence | Recommendation |
|---|---|---|---|---|
| O1 | Eleven read errors in a row, about one second, end the capture thread for good, for example when a capture card is unplugged. The last picture stays, there is no message, and no other source can be chosen until Pouncelot is restarted | T4 A and E, H and Q | `current.errors > 10` in `capture_loop.rs` leaves the thread; `the_eleventh_error_in_a_row_ends_the_thread` tests it. The count is not reset by hours without a signal, only by a picture (Q). Older than T4 | An item of its own: show the reason, keep the thread, let the user choose a source again. It changes what the user sees |

### New facts for item 6.5

| # | Finding | Lens, model | Evidence |
|---|---|---|---|
| N1 | On macOS the pointer is hidden but never held in the window | T3 and T5c A, T5c E, H | `capture_pointer` ignores the error of `set_cursor_grab(Confined)`; winit 0.30.13 answers "not supported" on macOS and offers only `Locked` |
| N2 | The pointer can be captured while the window does not have the focus: `feed N` or a changed settings file that lands on a controlled source, and closing the settings | T5c A and E, H | `sync_pointer_to_control` and `apply_panel_action` do not ask `focused` |

### To `deferred-work.md`

| # | Finding | Lens, model | Verdict |
|---|---|---|---|
| D1 | VNC: if the driver is stopped while it waits to send a refresh request, held keys are not released | T4 A, H | rare; the timeout next to it does release. A test needs a server that stops reading |
| D2 | Quitting while a release for an earlier source, or for a source just switched to passive, still waits for a full queue: the key stays down there | T3 A and E, H | rare |
| D3 | "Control lost" can name the source before, if a switch behind the open settings lands on a controlled source whose worker is gone | T3 and T5c A, H | rare |
| D4 | RDP: a password saved while a login breaks off does not start a new try | T4 A, H | rare; the message says to choose the source again |
| D5 | Every redraw makes a new list for the received pictures, and the slow-redraw log line counts one too few | T3 A and E, H | real, small, older; nothing a test can show |
| D6 | YUYV pictures: two small lists are made for every picture, only for a debug line (`capture_and_split_planes`, `core_pipeline/src/lib.rs`) | T4 A, Q | real, small, older |

## Not taken over

| Finding | Lens, model | Verdict and reason |
|---|---|---|
| Pending flags stay set after a disconnect; more calls to a dead sink in the same tick | T3 A, E, V, H | no effect: nothing is sent while the target is unavailable, a new connection releases everything and clears the flags, and calls to a dead sink only fail |
| `ToggleForward` is dropped on a switch | T3 E, T5c A, H | no: the CH9329 worker only remembers the value and does not hold back input; the other sinks ignore it |
| A key press on a dead CH9329 does not show "Control lost" | T3 A and E, H and Q | no: the key-up right after it does |
| Shared CH9329: taking control drops a waiting release | T3 E, H | wanted, with the reason in `toggle_to_active`; the next press or mouse report replaces the state |
| Wheel, motion or an absolute move overtakes something waiting | T3 A, E, H | rare, one step in a full queue, nothing stays held |
| Mouse input is forwarded without focus | T3 A, H | wanted: "regardless of focus" in the `MouseInput` arm |
| Another "Streaming" clears held buttons | T3 E, H | no stuck button: the sinks keep their own mask and the release still goes out |
| Overflow for a wheel step or pointer position above 500 million | T3 A, E, H | no: no system sends that |
| The first click on a new source is swallowed; a button held during a switch sends a stray release | T3, T5c A, H | rare, needs a switch within the double-click time; the extra release is a report with nothing held |
| `switch_target` fails and input stays with the old computer | T5c A, H | no: there is one target for every source |
| Control without a manager hides the pointer | T5c A, H | no: every caller asks `can_control()` first |
| A rejected switch restarts the frame rate | T5c A and E, H and Q | no harm: one second of "– fps" |
| Height of the strip measured with "0" | T5c A, E, H | no: line height comes from the font, not from the letters |
| The frame-rate strip lays out its text on every redraw | T5c E, Q | no harm: only while the strip is switched on, and egui keeps the finished layout; what is left is one short text, as for every other overlay text |
| `init_ffmpeg()` runs before `--benchmark` checks its arguments | T5c A, H | no harm |
| `--benchmark` test only checks a log line | T5c V, H | known limit: a real device would be needed; `ffmpeg_error_texts.rs` covers the table |
| A read error of FFmpeg's reader counts as the end of the stream | T4 A, H | older than T4, and only for a card that FFmpeg has to open; the thread ends with a log line, see O1 |
| V4L2 errors become "Unknown error" | T4 A, H and Q | as before T4; the real text is in the `error!` line before it |
| `CaptureError` holds only FFmpeg errors, has no `source()`, and becomes text in `capture_and_split_planes` | T4 A, H and Q | wanted in T4: the network sources report their errors through their drivers, and nothing asks for the kind of error |
| A GameStream session whose pictures cannot be decoded never gives up | T4 A, Q | wanted: it asks the host for a new full picture every time and goes on (header of `video.rs`) |
| `init_ffmpeg()` could be called while threads run | T4 A, Q | no: the two callers run before any thread starts, and the function says so |
| YUYV pictures less than 4 pixels wide | T4 A, Q | no: no such card |
| Control taken on a dead CH9329 keeps the pointer hidden | T3 E, Q | known: item 6.5 |
| Control on a source without an input path | T3 E, Q | no: an enabled target always has one (`build_target`) |
| A failing second password store hides "password needed" | T4 A, H | wanted: `fallback_reports_a_store_failure` tests it |
| RDP retries protocol errors; no clean close when placing the pointer fails; input off after a reactivation | T4 A, H | wanted by the table in `rdp_feed.rs`; nothing is held at that point; the server takes no input any more |
| A "failed" message could be replaced by a picture (VNC, SPICE) | T4 A, H | no: both are sent by one thread, "failed" last |
| Incus: the opening thread cannot be started | T4 A, H | no harm: logged, and tried again |
| Pictures wider than 32,767 pixels; half a pixel at the picture's edge | T4 A, E, H | no: no such source; the edge column is half black |
