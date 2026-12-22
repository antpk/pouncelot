# Review 3: findings on the R and K batches

From the Opus and Helium reviews of `b1b0c0b`, checked against the code. L1 replaces the parts of K1 and K4 it contradicts.

L1a-L1d all change `windowing/src/clipboard.rs` and are sent one at a time. No `expect` or `unreachable!` in the code they touch.

- [x] **L1a. A worker that opened and is idle is not stuck** (about 70 lines).
  A good open sends no reply, so an idle worker counts as stuck after 5 s and is replaced. `SlotWorker` gets `opened: Arc<AtomicBool>`, set by the thread when the factory succeeds. `is_stuck` is false for a worker that has opened and has no job sent. `prewarm_copy` replaces a stuck worker (within the cap) before it decides whether to spawn. No new message type. Test: idle longer than the threshold, then copy: the factory ran once.

- [x] **L1b. A cut needs a ready worker** (about 80 lines, after L1a).
  A cut during an open that then fails loses the text. Replace `copy_unusable()` with `cut_ready()`: the copy worker has opened, has no job in flight and no queued `next`. Otherwise the chord is consumed and the field keeps its text. Test: a cut during a blocked open gives no `Event::Cut`; after the open, a cut works.

- [x] **L1c. A failed clipboard is reopened only by the next modal** (about 100 lines).
  Ctrl+C and Ctrl+V reopen it on every press. One "open failed" flag per slot; while set, that slot spawns no thread and a copy is dropped, not queued. Opening a modal clears both flags. Test: failed open, then three Ctrl+C and three Ctrl+V: no more factory calls until a modal opens.

- [x] **L1d. The newest copy is written promptly or not at all** (about 120 lines, two commits).
  A copy queued behind a hung one is never sent, or is written much later over newer text. `poll_reply` replaces a stuck copy worker and sends `next` without another key press. `prewarm_copy` drops an old `next`. The worker thread tries a failed `set_text` once more itself; a second failure is logged once as a warning, without the text. Tests: a hung write with a newer copy waiting is resolved by polling alone; a `set_text` that fails once is written on the second try; of three copies made while one is in flight, only the last is written; an old `next` is not written when a modal opens. Second commit: no `expect` or `unreachable!` in the production part of the file.

- [ ] **L2. A key egui saw keeps its release** (`route_panel_key`).
  Press V, press Ctrl, release V: the release is swallowed. Only a press can start a chord; a repeat or release is consumed only when its key is remembered. Remember more than one key, so that holding Ctrl+V and then pressing C keeps both. Tests for both cases.

- [ ] **L3. A remembered status never reaches another source** (`pending_switch_status`).
  Clear it in `apply_sources`. While a switch is pending, a real status that arrives before the first `None` updates the memory; after that `None`, statuses belong to the new feed and must not. Tests: the removed-source case (A waiting, switch to B, remove A, switch to C rejected: no status on B), and Connecting then PasswordNeeded before the rejection gives PasswordNeeded.

- [ ] **L4. A wrong login type says so.**
  A Mac that needs the Apple login, and a host without a VNC password login, both show "Login refused — check the password". For those two `ArdLoginFailed` reasons only, park with a status that reads "This Mac needs the Apple login" and "This host has no VNC password login". Other `ArdLoginFailed` errors, such as a refused Apple login, stay as they are. Do not compare message strings across crates: use a field or a separate `VncError` variant. F12 and a saved change restart the feed exactly as for `LoginRefused`.

- [ ] **L5. Test the real Mac case** (`vnc_client`).
  Fake server with an Apple greeting that answers RFB 3.3 with security type 30 as a u32, password login: expect the "needs the Apple login" error, not a retry. The test must fail when the `ConnectError` arm is removed.

Not changed: a peer that sends a few bytes and closes waits for the handshake timeout; it is bounded.
