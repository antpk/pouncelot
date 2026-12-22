# Review 4: findings on the VNC keys and the second clipboard round

From the Opus and Helium reviews of `b1b0c0b..0fa8177`. M1, M2 and M7 were fixed before the merge; the rest waits until after the reboots of 2026-12-22. Check each item against the code before it goes to Qwen. Qwen's own review of this range has not been done.

- [x] **M1 (must-fix). Alt or Super is not sent when the layout calls it Meta.** `vnc_keysym.rs` / `input_sink.rs`. With `altwin:meta_alt` (Shift+Alt) or `altwin:meta_win`, winit reports `Unidentified` without text (keysym 0xffe7/0xffe8), so the key becomes `NoCharacter` and nothing is sent. Regression. For `NoCharacter`, use the table entry when the physical key is a non-printing, non-keypad key. Test with `Key::Unidentified(NativeKey::Xkb(0xffe7))` on `AltLeft`.
- [x] **M2. A status on the wrong source after two quick switches.** `remember_status_for_switch` in `window.rs`. A waits for a password; switch to B and then C before B's `None` is processed: the memory becomes {B, A's status}. Return early also while a memory exists with `erased == false`. Tests: B opens and C is rejected; both are rejected.
- [x] **M3. A dead key with a shortcut is lost.** US International Ctrl+` and Ctrl+'. Carry winit's character in `Dead(Option<char>)`, send it when `shortcut` is true (acute as `'`), and still nothing without a shortcut (V1). A pending dead key also turns Ctrl+A into Ctrl+á; consider the key without modifiers for shortcuts.
- [x] **M4 (minor). Caps Lock changes non-ASCII shortcuts.** German Ctrl+ö sends `Ö`. Apply the Shift rule to every letter whose other case is one character at or below U+00FF.
- [x] **M5 (minor). Compose sequences send stray keys.** Send nothing for `Named(Compose)` and for `Named(Space)` without text; KP_Begin only when the native keysym is 0xff9d.

From Helium:

- [x] **M6. A failed clipboard open can be missed.** `clipboard.rs`, `copy_flush` (SendError arm) and `request_paste` (before `abandon`). If the worker failed to open and the user copies before the next poll, the unread `OpenFailed` is dropped with the worker and the clipboard is opened once more. Read a waiting `OpenFailed` before a worker is retired.
- [x] **M7. Selecting the active feed again stores a status.** `switch_feed` in `window.rs` calls `remember_status_for_switch` even when nothing switches, so an old "password needed" can come back later. Call it only when the feed changes. Goes with M2.
- [x] **M8 (test). `while_one_copy_is_in_flight_only_the_newest_next_is_written` cannot fail.** Record every written text and compare the whole list.
- [x] **M9 (minor). Control characters on named keys.** `key_text`: ignore a control character in `text` for `Key::Named`, so keypad Delete stays KP_Delete on platforms that report "\x7f". Matters for the Windows and macOS port.
- [x] **M10 (minor).** `poll_reply` skips the stuck-copy check on a tick that brought a paste reply; a needless second borrow in `copy_flush`; no overlay test for `PasswordLoginUnavailable { apple: true }`.

Confirmed fine by both, apart from the items above: V1, V2, V4-V12 as written, L1a-L1d, L2, L4, L5; no keys left held, no blocking, no panic, no secrets in logs.

**Left as they are, on purpose:** a space without text is still sent (dropping it could lose real spaces on platforms that report none), keypad 5 after a dead key still sends KP_Begin, and a dead key followed by Ctrl+A still sends Ctrl+á. In M6 only the copy path needed a change: a paste is refused while its worker has something in flight.

**After the Opus review of these fixes:** M1 now covers only Meta_L and Meta_R (a level-5 shift or a disabled Caps Lock sends nothing again). M4 no longer capitalises non-ASCII letters with Shift. A dead key used in a shortcut resets winit's compose state. M2, M7 and L3 are replaced: the window no longer remembers a status, the capture thread publishes the running feed's status again after a rejected switch.
