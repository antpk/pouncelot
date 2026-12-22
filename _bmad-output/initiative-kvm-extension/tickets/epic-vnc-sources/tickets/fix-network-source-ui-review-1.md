# Review fixes, UI tasks 1-2 (Opus and Helium, checked against the code)

Each item: write the test first and see it fail, then fix.

- [x] **R1. A real Mac never gets the password request** (`vnc_client/src/driver.rs`, `login`).
  A Mac greets with `RFB 003.889`. Without ARD credentials vnc-rs answers 3.3, where an Apple login cannot be offered, so the handshake ends in `ConnectError`, an IO error, a timeout or a `General` reason. Today that is an endless retry or "Login refused".
  - Add `is_apple_server(&TcpStream) -> io::Result<bool>`: `peek` 12 bytes, repeat every 10 ms while fewer have arrived, false when 0 bytes (closed). Nothing is consumed. It runs inside the existing handshake timeout and stop watcher; check that it does.
  - `VncLogin::None`: Apple greeting gives `PasswordRequired` at once, without a handshake. A failed peek carries on into the normal handshake.
  - `VncLogin::Password`: on an Apple greeting still try the handshake, since a Mac can have a classic VNC password (type 2 as a u32 in 3.3). Only if it ends in `ConnectError`, `ArdNotOffered` or the `General` unimplemented-security-type string, return `ArdLoginFailed { host, reason: "this Mac needs the Apple Screen Sharing login" }`, which parks. On any other host, the unimplemented-security-type string alone gives the same kind of parking error, with the reason "the host does not offer a VNC password login". IO errors keep retrying: a restarting Mac must not park the feed.
  - Do not send made-up ARD credentials. Do not change `map_connect_error`.
  - Tests in `fake_server.rs`: `VERSION_APPLE` with `[30]` and `[30, 2]`, login none, give `PasswordRequired`; a greeting sent in two parts; password login against 3.8 `[30]` parks; password login against a server that says 889 and then speaks real 3.3 (u32 2) still logs in.
- [x] **R2. A rejected feed switch erases the status** (`windowing/src/window.rs`).
  `create_capture_for_feed` publishes status `None` before it can fail, and the window goes back to a feed that is still parked, now with no pill, no request and no F12 shortcut. Remember the status in the window when a switch is requested and put it back when the switch is rejected. A second switch request while one is pending must not overwrite the remembered value with `None`. Forget it once a switch succeeds. A status that arrives after the rejection wins.
- [x] **R3. The request in the way, and the dead end behind it** (`overlay.rs`, `window.rs`, `vnc_editor.rs`).
  - Do not draw the centred request while the settings panel or welcome page is open (it shines through the translucent panel), nor while the error overlay shows its own centred text.
  - Login "No password": the password field is greyed out with no reason. Show a line under it: "Choose a login above to use a password".
- [ ] **R4. F12 can select the wrong row** (`window.rs`, `active_source_row`). A disabled source with the same name and no id, listed first, wins over the id match. Two passes: by id if the active source has one; only then by name, an enabled row first. Test with that exact list, and one where the names differ but the ids match.
- [ ] **R5. Tests that would pass without the code.**
  - `Overlay::render` output: request drawn in `PasswordNeeded`; not drawn with a capture problem, with no sources, or after the status changes.
  - The settings key with KVM on through the real key path (`handle_keyboard_input` or the function the handler calls), for `PasswordNeeded` (opens) and `LoginRefused` (does not).
  - Replace `e5b_password_and_config_saves_in_either_order` with a test on the `vnc_e2e.rs` capture thread: a server demanding VNC auth, `RetrySource` and `ApplySources` in both orders; it connects only after the second.

Not taken: the notice drawing above the feed flash (intended, one notice layer), and the 2% tolerance in the GPU test (anti-aliased edges; the background really differs).
