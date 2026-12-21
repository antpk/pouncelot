---
title: 'Watch a VNC machine'
type: feature
ticket: 2
created: '2026-12-21'
status: in-progress
baseline_revision: '438ad1067e60e949088f9863799b10421730dea1'
route: full
route_source: pinned
risk: medium
review: quick
review_source: pinned
lenses_ran: [quick]
review_loop_iteration: 1
context: [AGENTS.md]
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Traces:** E09-REQ-05, E09-REQ-06, E09-REQ-08, E09-REQ-09, E09-REQ-10, E09-REQ-14, E09-REQ-15, E09-REQ-16, INV-1, INV-3, INV-4

**Problem:** The VNC driver (story 9.5) and the password store (story 9.4) exist, but a VNC machine cannot be added, selected or watched in Pouncelot.

**Approach:** Add a `vnc:` source block and `SourceKind::Vnc`, open the driver when a VNC source is selected, show its status and reconnect it with the GameStream backoff, and add a VNC tab to "Add source" plus a VNC editor with the password field, store choice and warnings. View only: input is story 9.3.

## Boundaries & Constraints

**Always:**
- INV-1 — keyring and network calls never run on the event-loop thread; the editor saves and removes passwords on a worker thread and shows what it is waiting for.
- INV-3 — no password in `config.yaml`, logs, errors or the overlay.
- INV-4 — capture cards and GameStream behave as before.
- Every kind decision stays an exhaustive `match` on `SourceKind` (story 9.1 rule).
- Keyring trouble is shown with an offer to switch to the private file; the app never switches by itself (E09-REQ-16).

**Never:**
- Keyboard or mouse input to VNC; a VNC KVM target is see-only (story 9.3).
- Encrypted VNC, clipboard, sound (epic non-goals).
- A general driver trait (story 11.1).

## I/O & Edge-Case Matrix

| ID | Scenario | Input / State | Expected Output / Behavior | Error Handling |
|----|----------|--------------|---------------------------|----------------|
| E09-REQ-05 | Add VNC source | "Add source" → VNC tab, host `mac.local`, port 5900 | New source with a `vnc:` block appears in the list and in `config.yaml` | Empty host refused |
| E09-REQ-05 | Edit and remove | Change port; remove source | `config.yaml` follows; removing deletes its stored password | Removal of a missing password is not an error |
| E09-REQ-06 | Select VNC source | VNC source selected, server reachable | Remote screen shown; status "Connecting…" then cleared/"Streaming" | — |
| E09-REQ-08 | Unreachable | Nothing on the port | Overlay "Host unreachable", other sources still switch and show | Retries with backoff |
| E09-REQ-08 | Login refused | Wrong password | Overlay names a refused login; no retry loop until the user re-selects or edits | Parked like GameStream "not paired" |
| E09-REQ-09 | Drop | Server goes away while shown | "Reconnecting in Ns (attempt n)", reconnects by itself, backoff resets after success | — |
| E09-REQ-10 | Editor warning | VNC editor open | Text says the connection is not encrypted; use only on a trusted network, VPN or SSH tunnel | — |
| E09-REQ-14 | Save password, keyring | Password typed, Save | Stored in keyring under the source id; `config.yaml` has no password | Waiting text while the keyring prompt is open |
| E09-REQ-15 | File store chosen | Store set to "Private file", Save | Password in the 0600 secrets file; `secrets: {store: file}` in config | — |
| E09-REQ-16 | Keyring missing | Keyring unavailable on Save | Editor shows the reason and a "Use private file instead" button; nothing saved until the user picks | — |
| INV-4 | Old config | Config with only cards and GameStream | Loads and behaves as before | — |
| E09-REQ-05 | Bad config | `vnc:` with empty host, or `vnc:` plus `by_id` | Validation error naming the source | — |

</frozen-after-approval>

## Code Map

Lines checked at e743c37; they move as tasks land, so grep.

- `pouncelot-config/src/lib.rs` -- `GameStreamConfig` (pattern for `VncConfig`), `ConfigDevice` 224 (`gamestream` field), `SourceKind` + `kind()`, `validate_all` source check (~1310), `SecretsConfig`.
- `device_manager/src/config.rs` -- `load_config` source checks (~134-190).
- `vnc_client` (story 9.5) -- `VncTarget`, `VncProvider::connect`, `error_handle()` (a cloneable `VncErrorHandle` that still reads the driver's error after the provider is moved into `VideoCapture`; `last_error()` reads the same slot); `device_manager::{Password, SecretStore}` (story 9.4).
- `cli_interface/src/main.rs` -- `create_capture_for_feed` 283, `try_start_gamestream` 493, `reconnect_network_feed` 661 (GameStream only today), `setup_failure_parks_reconnect` 253, `switch_capture_for_feed` 782, capture loop `EndOfStream if network_feed.is_some()` arm (~1600), auto-reconnect gate (~1426). `network_feed` holds the GameStream session; a VNC source needs its own small state (the provider owns the connection).
- `cli_interface/src/network_feed.rs` -- `ReconnectBackoff` 538, `IdleProvider` 515.
- `windowing/src/network_status.rs` -- `NetworkFeedStatus` 18 and `display()`.
- `windowing/src/settings_panel.rs` -- `render_add_chooser` 1563 (tabs "Capture card", "Remote PC"), add action ~1190, `render_source_detail` ~1517.
- `windowing/src/source_editor.rs` -- `new_remote_source` 404 (pattern for `new_vnc_source`).
- `windowing/src/remote_editor.rs` -- GameStream editor: the pattern for a worker-thread job with a busy state (`RemoteEditor`, `is_busy`).
- `windowing/src/sources_list.rs` -- `remove` 137, `tag` ~36.
- `windowing/src/live_apply.rs`, `feed_menu.rs` (`FeedKind` 30), `kvm_manager.rs` -- the compiler lists every match to extend.

## Tasks & Acceptance

**Execution:**
- [x] 1. `pouncelot-config/src/lib.rs`, `device_manager/src/config.rs` -- `VncConfig { host, port (default 5900), login: none | password | apple, user }`, `ConfigDevice.vnc`, `SourceKind::Vnc(&VncConfig)`, validation (exactly one of `by_id`, `gamestream`, `vnc`; host not empty; `user` required for apple) -- E09-REQ-05. Then extend every `match` the compiler reports, keeping behaviour for existing kinds: VNC behaves like a network source with no audio and a see-only KVM target; `same_endpoint` compares host and port; `FeedKind` gets a VNC entry. Tests for the config rows.
- [x] 2. `windowing/src/network_status.rs` -- add `LoginRefused` (overlay text says the VNC login was refused and to check the password) -- E09-REQ-08. Test its text.
- [x] 3. `cli_interface/src/main.rs` (+ a new `cli_interface/src/vnc_feed.rs`) -- open `VncProvider` when a VNC source is selected (password loaded from `SecretStore` on the capture thread), publish statuses, reconnect with `ReconnectBackoff` when the provider reaches end of stream, park on login refused, reset backoff after the first frame -- E09-REQ-06, 08, 09. Tests for the decision helpers (which error parks, which retries).
- [x] 4. `windowing/src/settings_panel.rs`, `source_editor.rs`, new `windowing/src/vnc_editor.rs`, `sources_list.rs` -- VNC tab in "Add source"; VNC editor with host, port, login kind, user, password field (masked, never pre-filled), store choice, unencrypted warning, keyring trouble message with the file option; save/remove passwords on a worker thread; `ensure_id()` before the first save; removing a source removes its password -- E09-REQ-05, 10, 14, 15, 16. Tests for the editor logic without a GPU (state and save decisions).
- [x] 5. `vnc_client/tests` or `cli_interface` -- an end-to-end test that a config with a `vnc:` source pointed at the fake server from story 9.5 produces frames through the capture path -- E09-REQ-06.

**Acceptance Criteria:**
- INV-3: WHEN any VNC error is logged or shown, the text shall not contain the password.
- E09-REQ-08: WHILE a VNC source is unreachable, switching to another source shall work at once.

## Implementation Notes

- Task 1 (commit e510a93, 2026-12-21): `VncConfig { host, port (default 5900), login: none | password | apple, user }` in `pouncelot-config` — the block is `deny_unknown_fields`, so a `password:` key cannot sneak into config.yaml (INV-3); `VncLoginKind` serde-renames to the lowercase YAML names. `ConfigDevice.vnc` and `SourceKind::Vnc(&VncConfig)`; `kind()` stays total (GameStream wins if both blocks somehow survive validation). Validation — exactly one of by_id/gamestream/vnc in both `validate_all` and `load_config`, empty host and apple-without-user refused, errors name the source. Every exhaustive `match` on `SourceKind` extended, no `_` arms: `cli_interface` — `create_capture_for_feed` fails a VNC feed with "VNC source '<name>' (host:port) is not supported yet — VNC capture arrives in a later step" (the caller shows it and keeps the old feed; task 3 wires the driver), `try_start_gamestream` refuses a VNC device, `reconnect_network_feed` and both auto-reconnect gates answer "not a GameStream session", the app-switch gate stays false, and both audio paths treat VNC as a network feed (silence placeholder, no pre-map); `windowing` — `kvm_manager` sees VNC as a see-only `TargetKind` (warns if a kvm block is enabled, ignores any `serial_port`), `settings_panel` renders a placeholder editor until task 4, `source_editor` shows "VNC is see-only — input forwarding arrives in a later step" in the KVM block, keeps VNC out of the shared-port warnings and lists its port column as "see-only", `sources_list` tags VNC rows "VNC", `live_apply` compares VNC endpoints by host+port in `same_endpoint`, and `feed_info` exposes `FeedKind::Vnc { host, port }`, which `feed_menu` puts in the network section with its own reachability probe worker (reusing the GameStream probe). `feed_color_override` gives VNC the neutral network default (Bt709/limited) — VNC frames arrive as RGB and bypass the YUV shader, so it is cosmetic. Tests: pouncelot-config 47 passed (5 new: defaults/round-trip, login-kind parsing, validate, kind(), validate_all errors), device_manager 127 passed (new `load_config_accepts_vnc_source_and_rejects_conflicts`); the three pre-9.2 tests that used `vnc:` as the unknown-key example now use `spice:`.

- Task 2 (commit 9b82311, 2026-12-21): `NetworkFeedStatus::LoginRefused` with display text "Login refused — check the password" (E09-REQ-08); the overlay colours it red like the other hard failures. Test `login_refused_displays` covers the text. Nothing publishes it yet — task 3 parks the reconnect on it.

- Verification (both tasks): `make native-check` clean; `CARGO_TARGET_DIR=target/host cargo test -p pouncelot-config -p device_manager -- --test-threads=1` → 47 + 127 passed, 0 failed; `DISPLAY=:99 make native-test` → 1273 passed, 0 failed, 7 ignored; `CARGO_TARGET_DIR=target/host cargo clippy --all --all-targets` → no errors (pre-existing warnings only, the known backlog). Commit e510a93 alone compiles (task 2's files stashed).

- Task 3 (2026-12-21, this commit): new `cli_interface/src/vnc_feed.rs` holds the pure decisions — `session_end_action(Option<&VncError>) -> VncFeedAction` (plan Change Log C1: no error / `CannotReachHost` / `Protocol` retry with backoff; `LoginRefused` / `ArdLoginFailed` park with `NetworkFeedStatus::LoginRefused`; `ScreenTooLarge` parks with a `StreamFailed` error status), `login_outcome(login, user, stored)` (none login needs no credential; missing password → `MissingPassword`, park; store failure → `StoreFailed`, retry — the keyring may come back) and `missing_password_action` / `store_failed_action` for the setup path. 12 unit tests incl. INV-3 (no status carries a secret). `main.rs`: `try_start_vnc` loads the password from `device_manager::SecretStore` keyed by the source id ON THE CAPTURE THREAD, takes `provider.error_handle()` BEFORE boxing into `VideoCapture` (C1), and publishes the app-list clear + statuses like GameStream; `create_capture_for_feed`'s VNC arm stops any live GameStream session first, then follows the GameStream R3-a/b/c pattern (log + idle capture fallback, never Err on a switch); `reconnect_vnc_feed` reuses `ReconnectBackoff` and the `Reconnecting` countdown; the capture loop's VNC `EndOfStream` arm reads `vnc_error.take().last_error()` → `session_end_action` → park or `reconnect_vnc_feed`; the Frame arm resets the backoff on VNC frames (a provider that dies before its first frame keeps the backoff growing); the switch-drain gate treats VNC like GameStream (`feed_is_network`), and re-selecting the current VNC feed always (re)starts it — that is also how a parked feed un-parks. `not_paired` renamed to `park_reconnect` (it now also carries VNC's missing-password park). The secret store is lazy (`SecretStore::new` never connects), so a `none` login with no keyring in the environment is fine.

- Task 5 (2026-12-21, this commit): new `cli_interface/src/vnc_e2e.rs` (test-only module) — a minimal no-auth fake RFB server (subset of `vnc_client/tests/fake_server.rs`: version exchange, security None, ServerInit, client SetPixelFormat/SetEncodings, one full-screen raw update per update request) plus `vnc_config_source_feeds_frames_through_the_capture_path`: an in-memory `AppConfig` with one `vnc:` source (login `none`, no `id` so the store is never touched) goes through the real `create_capture_for_feed` → `capture_and_split_planes` path; asserts the handle was taken (C1), no claim, no GameStream session, no park, and the frame is exactly the server's pattern (64×48 RGBA in the Y slot, empty UV plane, alpha forced to 255) within a 10 s deadline. The config is built in memory, not parsed from YAML — the YAML side is covered by the pouncelot-config tests; this test proves story 9.2's wiring. (Superseded by review fix N below: the config is now written as YAML and parsed through `device_manager::load_config`.)

- Verification (tasks 3 + 5): `make native-check` clean; `CARGO_TARGET_DIR=target/host cargo test -p cli_interface -p vnc_client -- --test-threads=1` → 56 + 3 + 14 + 19 passed, 0 failed (12 new vnc_feed decision tests + 1 e2e test); `DISPLAY=:99 make native-test` → 1286 passed, 0 failed, 7 ignored; `CARGO_TARGET_DIR=target/host cargo clippy --all --all-targets` → no errors (pre-existing warnings only, the known backlog).

- Task 4 (commits 4ba24f9, 5093bef, d0b14f0, 2026-12-21): new `windowing/src/vnc_editor.rs` follows the `RemoteEditor` worker-thread pattern (story 8.7): a `PasswordBackend` trait of blocking `save`/`remove`, a production `StoreBackend` over `device_manager::SecretStore`, one mpsc channel drained by `VncEditor::poll()` with `try_recv` once per frame, and generation numbers so an abandoned worker's late result is dropped — nothing blocks the winit thread (INV-1). The editor renders host, port (default 5900), login kind, the Apple user field, and the password section: a masked field that is never pre-filled from the store and is cleared after a successful save (INV-3), the store choice (keyring default / private file, written to `working.secrets.store`; changing it does not move saved passwords — the note says so), and the always-on unencrypted-connection warning (E09-REQ-10). `ensure_id()` runs before the first save so the password is stored under a stable id that outlives renames (E09-REQ-14); the pure `save_failure_state` classifies keyring-family errors under the keyring store as `KeyringTrouble` — the editor shows the reason and a "Use private file instead" button, and nothing is saved or switched by itself (E09-REQ-16). Removal sweeps both stores (`removal_stores`), because the store choice does not move passwords that are already saved; removing a missing password is not an error. `PasswordJobs` — fire-and-forget removals for removed sources (E09-REQ-05) — lives on `SettingsPanel` outside the editor, so a removal survives the `after_sources_edit` reset that removing a source triggers; sources without an id start no job. The add chooser grows a VNC tab beside Capture card and Remote PC (host + port starting at 5900, empty host refused) through `source_editor::new_vnc_source`, mirroring `new_remote_source`. The task-1 placeholder editor line is gone; `sources_list`'s "VNC" row tag stays (it labels VNC rows accurately); the feed-menu section header is now a neutral "Network" so VNC feeds no longer sit under "Network (Sunshine)". 24 new tests, all GPU-free: 16 in `vnc_editor` (pure classifiers, save/remove flows, binding and resets, removal jobs, warning text), 6 in `settings_panel` (chooser add, remove-password job, editor resets), 1 in `source_editor`, 1 in `feed_menu`.

- Verification (task 4): `make native-check` clean; `DISPLAY=:99 make native-test` → 1310 passed, 0 failed, 7 ignored (24 new); `CARGO_TARGET_DIR=target/host cargo clippy --all --all-targets` → no errors (pre-existing warnings only, the known backlog; the one new `io::Error::other` lint was fixed).

- Review fixes (pass 1 of the triage log above, commits 7db05b7..724feec, 2026-12-21), one line per row:
  - A (7db05b7): capture-thread `vnc_session_live` flag — true on every `try_start_vnc` success, false on VNC end of stream, failed start, Recreate/Idle and switching away, with `vnc_error` cleared on the same paths; VNC auto-reconnect, the switch-gate dead-session test and the Retarget un-park gate on it. Decisions live in pure helpers `vnc_feed::should_auto_reconnect` / `reselect_restarts`, tested live/dead/parked for both kinds (`session_is_live_reads_the_right_signal_per_kind`, `auto_reconnect_gamestream_unchanged_live_dead_parked`, `auto_reconnect_vnc_uses_the_live_flag_not_the_slot`, `reselect_restarts_only_a_dead_session`); GameStream behaviour unchanged.
  - B (398672e): removed-source password deletions are queued on the panel (`queue_remove`) and flushed only when the config save succeeds; Undo and Discard drop the queued ids (`confirm_remove_deletes_the_stored_password`, `undo_drops_the_queued_removal`, `discard_drops_the_queued_removal`).
  - C (43b2fab, f4a2535): ids assigned during the editing session (`ensure_id`) are tracked, and passwords saved under them are removed on Discard or close-without-save through the same worker, while an existing source's overwritten password stays; the button is relabeled "Save password now" (`discard_removes_passwords_saved_under_session_ids`, `close_without_save_removes_session_passwords`, `save_success_stops_tracking_session_ids`).
  - D (9951841): `Streaming` is published in the capture loop's Frame arm on the session's first frame only, not when the driver thread starts (`first_frame_publishes_streaming_once_per_session`).
  - E (cdce574): `vnc_feed::load_password_fallback` loads from the configured store first and, on a miss or a failure, from the other one — first hit wins, a clean miss in both parks on "missing password", any failure retries (`fallback_uses_the_configured_store_first`, `fallback_tries_the_other_store_on_a_miss`, `fallback_tries_the_other_store_on_a_failure`, `fallback_reports_a_clean_miss_as_none`, `fallback_reports_a_store_failure`, all with a fake backend).
  - F (82ad191): `try_start_vnc` skips the store load entirely for `login: none` (the login outcome would ignore it anyway).
  - G (deferred, no code): keyring load can block the capture thread behind an unlock prompt — needs a cancellable loader on its own thread; noted for 9.3 hardening, same exposure as story 8.7 pairing.
  - H (9baa388): per-editor `Arc<AtomicBool>` job-running flag that reset/sync do not clear — Save and Remove stay disabled while an abandoned worker still runs (`abandoned_save_keeps_save_blocked_until_the_worker_finishes`).
  - I (19cb913, bf8bc29 lockfile): the typed password is held in `zeroize::Zeroizing<String>` (zeroed on drop, not on `clear()`) and `VncEditor`'s `Debug` redacts it (`debug_output_never_shows_the_typed_password`).
  - J (83142bc): `VncConfig::validate` rejects port 0 (folding into the panel's error display via `validate_all`) and the port DragValue range is 1..=65535 (`vnc_config_validate_rejects_port_zero`).
  - K (a4d461c): for `login: none` the password field and Save are disabled; Remove stays available when the device has an id (`login_none_offers_no_password_storage`).
  - L (c9d9204): `restart_reasons` lists a dedicated `REASON_PASSWORD_STORE` ("password store") instead of hiding the change behind the "other settings" backstop (`password_store_reason_lists_alongside_others`, plus the updated `unlisted_pipeline_audio_monitor_fields_default_to_restart`).
  - M (deferred, no code): a rejected out-of-range switch during reconnect leaves the feed parked — same shape as the GameStream path (pre-existing); re-selecting the feed recovers.
  - N (724feec): the e2e test writes its config as YAML and parses it through `device_manager::load_config`, covering the parse-and-validate path the app takes at startup (`vnc_config_source_feeds_frames_through_the_capture_path`).

- Review fixes (pass 2 — owner test rows O and P, commits e173371, e04c8c4, 2026-12-21):
  - O (e173371): the connector's SetEncodings list now orders CopyRect, Zrle, Raw last — RFC 6143 §7.5.2 treats the list as a preference order and Raw is always implicitly allowed, so servers that honour the order (e.g. Mac Screen Sharing) stop sending uncompressed Raw, which capped the stream at 1-2 fps; the desktop-size pseudo encodings are kept and CursorPseudo still stays out. The wrong "Raw first" comment is fixed. The fake-server test asserts Zrle comes before Raw in the received list.
  - P (e04c8c4): a successful password save now un-parks the feed the window is showing instead of waiting for an app restart. The editor queues the source id on SaveDone (`saved_ids`, drained by `take_saved_ids`; reset drops the queue), the panel collects it during render, and the window matches the saved source against the current feed — `live_apply::saved_source_is_current`, by id when both lists know it and by name when the runtime list has not seen the fresh id yet — and sends a new `CaptureCommand::RetrySource { id }` to the capture thread. The capture loop attaches the id when the runtime list has not seen it, clears the park and resets the reconnect backoff, so the usual reconnect path restarts the feed; a live session is not interrupted. GameStream feeds never signal (`vnc_feed::password_saved_restarts`). Tests: pure helpers (`password_saved_restarts`, `saved_source_is_current`, `latest_apply` keeps retry signals in order), editor queue tests (successful save queues, failed save queues nothing, reset drops), and two capture-loop tests in `vnc_e2e` against an auth-capable fake server: a missing-password park restarts after the save signal, and a refused-login park retries after a new password is saved.


**Owner retest after O (2026-12-21):** still 1-2 fps, colours correct. A throwaway probe from my-workstation (vnc-rs direct, release build) measured the Mac itself: each update decodes in 12-18 ms (a full 1080p screen in ~43 ms), but the server waits ~520-600 ms before answering an incremental request and ~375 ms for a full one, with either pixel format (rgba or native bgra) and either request pacing. Updates top out at 1.5-2.4/s. The Mac is a Macmini5,1 (2011, i5-2415M, Intel HD 3000) running macOS 15.8.3 through OpenCore Legacy Patcher, so its screen capture is the limit, not Pouncelot. O stays (correct per RFC 6143); the speed check moves to a faster VNC server.

- Review fixes (pass 3 — owner test row R, this commit, 2026-12-21):
  - R (this commit): the driver's incremental refresh is end-driven instead of free-running. `stream_session` keeps one request outstanding: the connect-time request vnc-rs sends counts as outstanding, and the next `Refresh` goes out when `FramebufferUpdateEnd` arrives — but never sooner than `REFRESH_INTERVAL` (34 ms) after the previous request, so an update that ends early waits out the remainder (E09-REQ-06's 30/s cap) instead of sending loose. While the outstanding request has had no answer at all since it went out (no pixel rectangle and no update end; handshake events like `SetResolution` do not count as answers), it is re-sent after a 1 s `KEEPALIVE_INTERVAL`, so a dropped request or a server that ignores incremental requests on a still screen cannot stall the pull — but a slow update still in progress is never stacked on a second request. The `REFRESH_TIMEOUT` / stop-watcher select around `client.input`, the `mid_update` / `pixels_seen` frame gating, `FRAME_INTERVAL` and the `next_event_wait` semantics are kept; its deadlines now cover the keepalive re-send and the scheduled request. Fake-server tests: `slow_server_sees_one_request_per_update` (a server answering after ~100 ms sees one request per update, never a flood — the old free-running timer would have pushed ~35 requests through it for the 10 updates), `instant_server_stays_under_thirty_requests_per_second` (an instantly-answered server still sees at most 31 requests in the busiest sliding second, with a lower bound proving the pull keeps flowing), and `silent_server_gets_a_re_request_after_the_keepalive` (a server that never answers sees the re-request at ~1 s — never earlier, not much later — and a second re-request after the next keepalive). The fake server grew a `reply_delay` script field for the slow-server case.

- Review fixes (pass 3 — owner test row R2, this commit, 2026-12-21):
  - R2 (this commit): the driver's pace follows the configured display rate instead of a fixed 30/s (owner decision C4). `VncTarget` grows `max_fps: u32`, set from `app_config.pipeline.fps` at every construction site — `try_start_vnc` is the only one main.rs builds, so the initial start and the reconnect path both get it — and the test helpers. The driver clamps it into 1..=120 itself (`clamp_max_fps`, so a 0 can never divide by zero) and derives one per-session `interval = 1 s / max_fps` (`session_interval`) that paces both the minimum gap between refresh requests and the minimum gap between frames, replacing R's fixed 34 ms `REFRESH_INTERVAL` and 17 ms `FRAME_INTERVAL`. Everything else from R is kept: one request outstanding, the next `Refresh` goes out at `FramebufferUpdateEnd` as soon as the gap has passed (waiting out only the remainder), the 1 s keepalive, the `REFRESH_TIMEOUT` / stop-watcher select, and the `mid_update` / `pixels_seen` gating. Why: the owner's QEMU probe (triage row R2) — the 34 ms gap made QEMU slower (24.6 fps, 3-4 step jumps) because QEMU backs off its refresh when no request is pending at its ~30 ms tick; a request on arrival with no gap gave 32.0 fps and zero skipped steps. Tests: unit tests for the clamp (0 → 1, 500 → 120) and the interval; `max_fps_20_caps_requests_and_frames_at_the_configured_rate` (an instantly-answered server at max_fps = 20 sees at most 21 requests and 21 frames in the busiest sliding second, with lower bounds proving the pull keeps flowing); `max_fps_60_keeps_the_pull_flowing_above_thirty_per_second` (at the app's default 60, at least 60 requests in 1.5 s — clearly above the old 30/s cap's ~45 — and at most 61 in the busiest second). The 30/s-era tests (`still_screen_sends_nothing_and_paces_refreshes`, `instant_server_stays_under_thirty_requests_per_second`, `responsive_server_yields_at_least_twenty_frames_per_second`) now pin an explicit `max_fps = 30` through the new `FakeServer::target_with_max_fps` helper; the default target is 60, the app's default display rate. Verification: `make native-check` clean; `DISPLAY=:99 make native-test` → 1350 passed, 0 failed, 7 ignored; `CARGO_TARGET_DIR=target/host cargo clippy --all --all-targets` → 0 errors (296 warnings, identical to the pre-change baseline — the known backlog); the ignored QEMU test (`cargo test -p vnc_client --test qemu -- --ignored --test-threads=1`) passes.

## Plan Change Log

- C3 (2026-12-21, owner): supersedes C2. The torn-frame stopgap is gone; the driver now waits for vnc-rs's end-of-update event (PR #26 via `[patch.crates-io]`, see story 9.5 O2). The Mac check still looks for half-drawn pictures on a busy screen, now as a confirmation.

- C2 (2026-12-21, owner): keep the 4 ms torn-frame stopgap from story 9.5. During the owner check on the Mac, watch for half-drawn pictures on a busy screen; patch vnc-rs (end-of-update marker) only if tearing shows.

- C1 (2026-12-21, before build, from the story 9.5 review): read the driver's error through `VncProvider::error_handle()`, taken before the provider is boxed into `VideoCapture` (`last_error()` is unreachable after that). Two driver facts to handle: end of stream with no error means the connection was lost (server closed, crashed or the network dropped) and is retried with backoff like `CannotReachHost`/`Protocol`; a mid-session resize past the size limit arrives as `Protocol`, and the reconnect then fails with `ScreenTooLarge`, which parks. Only `LoginRefused`, `ArdLoginFailed` and `ScreenTooLarge` park.

- C4 (2026-12-21, owner): the VNC request/frame cap follows `pipeline.fps` (the rate Pouncelot is set to display) instead of story 9.5's fixed 30 requests/s; see triage row R2.

## Review Triage Log

Pass 1 (lens quick, run by Opus, Qwen and Helium) over 438ad10..3994d0b, including d335cbd. Counts: high 3, medium 6, low 4, deferred 2. All three confirmed d335cbd's `mid_update` cannot stick (vnc-rs emits `FramebufferUpdateEnd` after every FramebufferUpdate, including empty, LastRect and resize-only ones).

| # | Source | Finding | Verdict | Route | Evidence / action |
|---|---|---|---|---|---|
| A | all three | The auto-reconnect gate uses `network_feed.is_none()` as "session dead", which is always true for VNC: every loop pass tears down the live provider and reconnects; no VNC picture ever shows. The switch gate and the Retarget arm have the same flaw (re-selecting a live feed reconnects it; Retarget un-parks a refused login) | high | patch | Add a capture-thread `vnc_session_live` flag: true on every `try_start_vnc` success, false on VNC end of stream, on failed start, on Recreate/Idle and on switching away; clear `vnc_error` on the same paths. Gate VNC reconnect, the switch-gate "dead session" test and the Retarget un-park on it. Put the decisions in pure helpers in `vnc_feed.rs` (`should_auto_reconnect`, `reselect_restarts`) with unit tests covering live / dead / parked for both kinds |
| B | Helium+Opus | Removing a source deletes its password at once; Undo or Discard bring the source back with no password | high | patch | Queue removed ids on the panel; start `PasswordJobs` removal only when the config save succeeds; drop the id from the queue on Undo and Discard. Tests for queue on remove, cleared on undo, cleared on discard, flushed on save |
| C | Helium | A password saved in the editor survives Discard: a new source's freshly assigned id leaves an orphan password | medium | patch | Track ids assigned in this editing session (`ensure_id` created them) that got a password; on Discard or close-without-save remove those passwords (queue through the same worker). An existing source's overwritten password stays (the button says it saves now: label it "Save password now") |
| D | Helium+Opus | `Streaming` is published as soon as the driver thread starts, before connect or login | high | patch | Keep `Connecting` / `Reconnecting` until the first VNC frame; publish `Streaming` in the Frame arm beside the backoff reset (once per session) |
| E | Opus+Helium | The store choice is restart-only, but the editor writes to the working-copy store: after "Use private file instead" the running feed still reads the keyring until restart; on Discard the password sits in the other store | medium | patch | `try_start_vnc` loads from the configured store and, if it has nothing (or fails), from the other store. Unit-test the fallback order with a fake backend |
| F | Helium+Qwen | The store is read even for `none` logins | low | patch | Skip the load when `vnc.login` is `none` |
| G | Opus | Keyring load can block the capture thread behind an unlock prompt (switching and shutdown wait; the window stays responsive) | medium | defer | Needs a cancellable loader on its own thread; noted for 9.3 hardening. Same exposure as story 8.7 pairing |
| H | Opus | Abandoned save (reset/sync bumps the generation) frees the Save button while the old worker still runs: two saves can race, older one winning | medium | patch | Per-editor `Arc<AtomicBool>` "job running" that reset/sync do not clear; Save disabled while set. Test: start a slow save (fake backend), reset, Save stays blocked |
| I | Opus+Qwen | `VncEditor` derives `Debug` over the typed password; `clear()` does not zero it | low | patch | Manual redacting `Debug`; hold it in `Zeroizing<String>` |
| J | Helium | VNC port widgets clamp to 6..=65535 (copied from GameStream); config accepts port 0 | low | patch | UI range 1..=65535; `VncConfig::validate` rejects 0, with a test |
| K | Helium | Password section active for `none` login | low | patch | Disable the field and Save for `none`; keep Remove when an id exists |
| L | Helium | Changing `secrets.store` reports "other settings" as the restart reason | low | patch | Add a "password store" reason in `restart_reasons`, with a test |
| M | Qwen | A rejected out-of-range switch during reconnect leaves the feed parked | low | defer | Same shape as the GameStream path (pre-existing); re-selecting the feed recovers |
| N | Helium | The e2e test bypasses the capture loop and builds config in memory | medium | patch | Covered for the loop by A's helper tests; also parse the e2e config from YAML through `device_manager`'s loader |
| O | Owner test (Mac, my-desktop) | Mac Screen Sharing streams at 1-2 fps: the driver lists Raw first in SetEncodings, and RFC 6143 treats the list as a preference order, so the server sends uncompressed pixels (up to 8 MB per 1080p update). The code comment claiming RFC 6143 requires Raw first is wrong (Raw is always implicitly allowed) | high | patch | `vnc_client/src/driver.rs` connector: order CopyRect, Zrle, then Raw last (keep the pseudo encodings, still no CursorPseudo); fix the comment; fake-server test asserts Zrle comes before Raw in the received list |
| P | Owner test (Mac, my-desktop) | A VNC source parked on "no password saved" stays failed after the password is saved in Settings; only an app restart recovered | high | patch | After a successful password save ("Save password now" or the settings Save) for the source the feed is showing, un-park and retry it on the capture thread (same path as `reselect_restarts`); a pure-helper test plus a capture-loop-level test that a parked missing-password feed restarts after the save signal |
| R | Owner test (QEMU VM via tunnel) | Uneven motion: the driver sends incremental requests on its own fixed 34 ms timer, unrelated to when updates arrive, so frames repeat or skip (probe on a 30 steps/s pattern: 240 one-step moves, 14 repeats, 29 skips in 285; driver 23-28 fps vs 31.7/s when the next request follows each update end) | medium | patch | `vnc_client/src/driver.rs` `stream_session`: keep one request outstanding — send the next incremental Refresh when `FramebufferUpdateEnd` arrives, but never sooner than `REFRESH_INTERVAL` after the previous request (E09-REQ-06 cap; wait out the remainder, don't skip). While a request is outstanding and nothing arrives, re-send it after a keepalive interval (1 s) so a dropped request or a static screen cannot stall the pull; keep the `REFRESH_TIMEOUT` / stop-watcher handling around `client.input`. Fake-server tests: requests follow update ends (no flood while one is outstanding: count requests over a window with a slow server), the 30/s cap holds with a fast server, and the keepalive re-request fires on a silent server |
| R2 | Owner test + probe (QEMU VM) | R's 34 ms minimum gap made QEMU worse (24.6 fps, 3-4 step jumps): QEMU slows its refresh when no request is pending at its tick. Same VM, side by side: old timer 20.5 fps / 47 skipped steps; R 24.6 / 31; request-on-arrival with no gap 32.0 fps / 0 skipped | high | patch | Owner decision: cap the driver at the configured display rate `pipeline.fps` (default 60, 1-120) instead of a fixed 30/s. Pass it into the driver (a `max_fps` on `VncTarget` or a `VncProvider::connect` argument, set from `app_config.pipeline.fps` in main.rs); derive both the request gap and the frame gap from it (1/max_fps). Request on update end immediately when the gap has passed (keep R's one-outstanding rule and 1 s keepalive). Tests: cap holds at a configured 20 fps and at 60 fps against an instant fake server; requests still follow update ends |

## Design Notes

- **Ordering:** task 1 makes the build fail at every place a kind is matched; fix each so the build passes before task 2.
- **Parking:** login refused, Apple login failed and screen too large park the reconnect (retrying cannot help); unreachable and protocol errors retry with backoff. Re-selecting the source or saving its editor un-parks, as for GameStream.
- **Password lookup:** missing password with login `password` or `apple` → status "Login refused"-style message saying no password is saved, parked.
- **Store choice:** one global setting (`AppConfig.secrets.store`), shown in the VNC editor because that is where it matters; changing it does not move existing passwords (say so in the editor).
- **Owner's Mac:** the first real target; checked by the owner after this story (needs their Screen Sharing login).

## Verification

**Commands:**
- `make native-check` -- expected: no errors
- `make native-test` -- expected: all pass (`DISPLAY=:99` with Xvfb)
- `CARGO_TARGET_DIR=target/host cargo clippy --all --all-targets` -- expected: no errors

**Matrix test audit** (every I/O & Edge-Case Matrix row → the test that covers it, or "owner check on the Mac" for rows that need a real VNC server):

- E09-REQ-05 Add VNC source → `chooser_adds_a_vnc_source_and_refuses_empty_host` (settings_panel) + `new_vnc_source_defaults_and_rejects_empty_host` (source_editor); the `vnc:` block reaching config.yaml is the existing save path, covered by the pouncelot-config round-trip tests.
- E09-REQ-05 Edit and remove → `confirm_remove_deletes_the_stored_password` + `confirm_remove_without_an_id_starts_no_job` (settings_panel); `start_remove_sweeps_both_stores` + `removing_a_missing_password_is_not_an_error` (vnc_editor).
- E09-REQ-06 Select VNC source → `vnc_config_source_feeds_frames_through_the_capture_path` (cli_interface/src/vnc_e2e.rs, fake server); the real screen, "Connecting…"→"Streaming" status: owner check on the Mac.
- E09-REQ-08 Unreachable → `no_error_retries` + `transient_errors_retry` (vnc_feed: end of stream with no error retries with backoff); overlay text and other sources still switching: owner check on the Mac.
- E09-REQ-08 Login refused → `login_failures_park` + `missing_password_parks_with_clear_reason` (vnc_feed) + `login_refused_displays` (network_status); the overlay and the parked re-select: owner check on the Mac.
- E09-REQ-09 Drop → `no_error_retries` covers the retry decision; the backoff reset on the first frame lives in the capture loop's Frame arm (needs a live session); the "Reconnecting in Ns" countdown: owner check on the Mac.
- E09-REQ-10 Editor warning → `the_unencrypted_warning_names_the_escalations` (vnc_editor); the warning renders whenever the editor is open (`render_vnc_editor`).
- E09-REQ-14 Save password, keyring → `start_save_stores_under_the_id_and_clears_the_field` + `password_store_id_assigns_once_and_is_stable` (vnc_editor); the "Saving…" waiting text is the `PasswordState::Saving` render arm; no password in config.yaml: `VncConfig` is `deny_unknown_fields` (task 1's pouncelot-config tests).
- E09-REQ-15 File store chosen → `secrets_file_choice_round_trips` + `secrets_section_is_omitted_while_default` (pouncelot-config); the store combo writes `working.secrets.store` and saves go to the chosen store (`start_save_stores_under_the_id_and_clears_the_field` covers the save call with the chosen kind).
- E09-REQ-16 Keyring missing → `save_failure_classifies_keyring_trouble` + `save_failure_keeps_the_field_and_shows_the_reason` + `use_private_file_clears_the_trouble_state` (vnc_editor).
- INV-4 Old config → the existing config load/validate suites (pouncelot-config, device_manager); no new test needed — task 1 kept every existing behaviour.
- E09-REQ-05 Bad config → `vnc_config_validate_requires_host_and_apple_user` (pouncelot-config) + `load_config_accepts_vnc_source_and_rejects_conflicts` (device_manager).

**Manual checks (if no CLI):**
- Owner: add the Mac in the panel, see its screen, wrong password and unreachable messages, reconnect after a network drop, password read back after restart.
