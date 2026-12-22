# Review 4: findings on the VNC keys and the second clipboard round

From the Opus review of `b1b0c0b..0fa8177`. Not started: paused for reboots on 2026-12-22. Helium's findings are to be added, and each item checked against the code before it goes to Qwen.

- [ ] **M1 (must-fix). Alt or Super is not sent when the layout calls it Meta.** `vnc_keysym.rs` / `input_sink.rs`. With `altwin:meta_alt` (Shift+Alt) or `altwin:meta_win`, winit reports `Unidentified` without text (keysym 0xffe7/0xffe8), so the key becomes `NoCharacter` and nothing is sent. Regression. For `NoCharacter`, use the table entry when the physical key is a non-printing, non-keypad key. Test with `Key::Unidentified(NativeKey::Xkb(0xffe7))` on `AltLeft`.
- [ ] **M2. A status on the wrong source after two quick switches.** `remember_status_for_switch` in `window.rs`. A waits for a password; switch to B and then C before B's `None` is processed: the memory becomes {B, A's status}. Return early also while a memory exists with `erased == false`. Tests: B opens and C is rejected; both are rejected.
- [ ] **M3. A dead key with a shortcut is lost.** US International Ctrl+` and Ctrl+'. Carry winit's character in `Dead(Option<char>)`, send it when `shortcut` is true (acute as `'`), and still nothing without a shortcut (V1). A pending dead key also turns Ctrl+A into Ctrl+á; consider the key without modifiers for shortcuts.
- [ ] **M4 (minor). Caps Lock changes non-ASCII shortcuts.** German Ctrl+ö sends `Ö`. Apply the Shift rule to every letter whose other case is one character at or below U+00FF.
- [ ] **M5 (minor). Compose sequences send stray keys.** Send nothing for `Named(Compose)` and for `Named(Space)` without text; KP_Begin only when the native keysym is 0xff9d.

Confirmed fine: V1, V2, V4-V12 as written, L1a-L1d, L2, L4, L5; no keys left held, no blocking, no panic, no secrets in logs.
