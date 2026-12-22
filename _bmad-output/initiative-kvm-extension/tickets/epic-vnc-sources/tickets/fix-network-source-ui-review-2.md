# Review fixes, UI tasks 3-4: clipboard (Opus and Helium, checked against the code)

Each item: test first, see it fail, then fix.

- [x] **K1. Rework `ClipboardWorker`** (`windowing/src/clipboard.rs`). Faults today: the clipboard is opened on the event-loop thread (INV-1); a cut waiting behind a hung read is lost, and may be written much later over newer text; three slow reads switch the clipboard off for good; the first reply clears the state of a second job.
  - Two independent slots, `paste` and `copy`, each with its own thread, channels and **at most one job in flight**. The factory runs inside the thread, before its first job. A failure to open is sent back as a reply.
  - Paste slot: a request while one is in flight is ignored (D7); after `STUCK_THRESHOLD` it replaces the worker.
  - Copy slot: keep the text in flight and one `next` text (a newer copy replaces it). On the reply send `next`. On a new copy after `STUCK_THRESHOLD`, replace the worker and send the newest text. If the thread is gone, start a new one and send again.
  - Each worker has an `Arc<AtomicBool>` cancelled flag, set when it is abandoned and checked before each job is run.
  - Abandoned workers: keep their `JoinHandle`s, drop those where `is_finished()`, and count only the rest against `MAX_ABANDONED_WORKERS`.
  - `FakeClipboard`, `FakeState` under `#[cfg(test)]`. Use `thread::Builder::spawn` and handle its error: `thread::spawn` panics.
  - Tests: factory runs on another thread (compare thread ids); a cut during a hung paste arrives; a cancelled worker does not write after it is released; the cap opens again once the stuck threads end (the present cap test must block every worker); newest of three quick copies wins.
- [ ] **K2. Chords** (`clipboard.rs`, `window.rs` `route_panel_key`).
  - Remember the physical key whose press was consumed as a chord and swallow its repeats and release whatever the modifiers are by then. Do not swallow the release of a key whose press went to egui. Clear on modal close and on window focus loss.
  - Match C, V and X on the logical key, any letter case. Use the physical key only when the logical key is not a Latin letter (Cyrillic, Greek). Insert and Delete stay as they are. `route_panel_key` gets the logical key from its caller.
  - Tests: Ctrl+V held, Ctrl released first, more repeats: no text and no key event. Shift+Delete the same. Dvorak (physical KeyK, logical "v") pastes; physical KeyV, logical "k" does not. Cyrillic (physical KeyV, logical "м") pastes.
- [ ] **K3. A paste must not land in another source** (`window.rs`). The token has only the row number, so removing, moving, duplicating or undoing can put another source under it. Add a counter to the token, raised whenever the source list or the selection changes in the panel, and when the welcome page's card rows change. Also raise `modal_session` in `begin_welcome_save` and after a successful welcome save.
- [ ] **K4. Cut with no usable clipboard** (`window.rs`, `clipboard.rs`). egui deletes the selection before the text is handed over. Start the copy worker when a modal opens (still off the event loop). If opening failed, or the cap is reached, consume the cut chord without sending `Event::Cut`. After a failure to open, try again only when the next modal opens, so arboard's own warnings do not repeat for each key press. While the first open is still running, treat the clipboard as usable.
- [ ] **K5. Tests through the window.** Let tests give `WindowManager` a fake `ClipboardWorker`. Drive `route_panel_key` and `poll_clipboard`: the paste event arrives trimmed (D1, D2); dropped after close, after close and reopen, after a focus change, after the selected source is removed (D5, K3); empty clipboard gives no event; copy and cut chords give `Event::Copy` / `Event::Cut` and no key event (D3); `CopyText` output reaches the fake, by moving that loop out of the render function into a small function that takes the commands. A masked password field copies nothing.

Not taken: Tab and Ctrl+V within one 16 ms frame drops the paste (harmless, press again); the X11 hand-over to a clipboard manager after quitting.
