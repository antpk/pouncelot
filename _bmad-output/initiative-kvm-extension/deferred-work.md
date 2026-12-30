# Deferred Work

- source_plan: `_bmad-output/initiative-kvm-extension/plan-overlay-osd-timing-alpha.md`
  summary: `Overlay::record_telemetry` (windowing/src/overlay.rs) changes what is drawn (telemetry strip) without bumping `state_generation`, so a telemetry-only change never schedules a redraw on its own.
  evidence: Verified real but pre-existing — `record_telemetry` never bumped the counter before this change either, and the frozen intent for the overlay fix enumerated exactly five bump sites (flash_feed_id, show_pulse, show_toggle_indicator, show_osd, update_osd_info) which exclude it. Telemetry is recorded from the frame pipeline, so video frames normally drive the redraw; the gap only matters if frames stop while telemetry keeps being recorded. Not caused by the overlay fix; left for a follow-up that can also revisit the redraw-throttle contract. Note (2026-12-16): `record_telemetry` currently has no production callers, so the strip never shows; stale entries are now hidden after 1 s and `needs_repaint` includes fresh telemetry so the clear frame happens.
  status: done 2026-12-27 — moot, `record_telemetry` was removed (T5). The strip now has no writer, see below.

- source_plan: `_bmad-output/initiative-kvm-extension/tickets/epic-spice-sources/tickets/story-spice-driver-view-only-plan.md`
  summary: A malicious SPICE server can crash Pouncelot, and in two cases corrupt its memory, through faults inside spice-gtk that act before our own checks. Put on the backlog by the owner on 2026-12-23; until then connect only to trusted servers.
  evidence: Found by reading the C source, not reproduced. The details are kept private until the spice-gtk developers know about them.
- source_plan: story-one-interface-for-network-sources-plan.md
  summary: Move `Password` and `private_file` out of `device_manager` into a small crate, so a driver no longer pulls in keyring, discovery and config code.
  evidence: `vnc_client` and `spice_client` use only `Password`, `gamestream_client` only `private_file`. Wait for RDP, which shows what a fourth driver needs.
- source_plan: story-one-interface-for-network-sources-plan.md
  summary: Free `VideoCaptureProvider` from FFmpeg types for sources that deliver ready pictures.
  evidence: `core_pipeline/src/lib.rs:53` returns `ffmpeg::Error`, so VNC and SPICE depend on FFmpeg without using it.
- source_plan: story-one-interface-for-network-sources-plan.md
  summary: Move the picture-placement functions `video_draw_rect` and `map_to_video_rect` from `gamestream_client/src/input.rs` to `windowing`.
  evidence: They are used for every source and have nothing to do with GameStream. About 250 lines with their tests.
- source_plan: story-one-interface-for-network-sources-plan.md
  summary: Split `window.rs` a piece at a time: welcome page, then clipboard and chord memory, then pointer forwarding together with its retry queues.
  evidence: `WindowManager` has 97 fields. Key and mouse forwarding and the retry queues depend on each other and must move as one, last. Remove the old single-target KVM fields first.
- source_plan: story-one-interface-for-network-sources-plan.md
  summary: Move the start-up, command-line and audio set-up parts of `cli_interface/src/main.rs` into files of their own.
  evidence: `main()` alone is about 900 lines. No network-source work depends on it.
- source_plan: `_bmad-output/plan-t1-window-tests-and-old-kvm.md`
  summary: With the triple Right Ctrl gesture and no sources, the pointer is hidden and kept in the window, and the gesture does not give it back.
  evidence: Found by reading, not tried. `handle_keyboard_input` calls `set_kvm_state` without asking `can_control()`, unlike the hold gesture and the bar button. With no active target the state stays Passive, so each further gesture runs `toggle_to_active` again. It was so before T1.
  status: done 2026-12-27 — fixed in T5: the gesture only switches on when `can_control()`, and gives the pointer back otherwise.
- source_plan: `_bmad-output/plan-t4-source-errors.md`
  summary: Errors of FFmpeg are logged without their text: the line reads `CaptureThread ERROR (#1): ` and then nothing.
  evidence: `ffmpeg::Error` prints its codes from a table that only `ffmpeg_next::init()` fills, and Pouncelot never calls that; `init_ffmpeg()` in `core_pipeline/src/lib.rs` only registers the devices. Only `Other { errno }` has a text. The useful text is in the `error!` line before it. Was so before T4, which kept every log line as it was.
  status: done 2026-12-27 — fixed in T5: `init_ffmpeg()` calls `ffmpeg::error::register_all()`.
- source_plan: `_bmad-output/plan-t5-small-cleanups.md`
  summary: The telemetry strip is still drawn but nothing writes to it.
  evidence: `record_telemetry` had no production caller and was removed; `Overlay.telemetry` is only set by tests. Either give it a writer or remove the strip.
  status: done 2026-12-27 — it shows the frame rate (T5c, 4.11).
- source_plan: `_bmad-output/plan-t5-small-cleanups.md`
  summary: Switching the source while controlling (stdin `feed N`) leaves the pointer hidden.
  evidence: Found by reading, not tried. The new source may be Passive, and nothing releases the pointer on the switch. Triple Right Ctrl gives it back, but with the hold gesture a view-only source cannot.
  status: done 2026-12-27 — fixed in T5c (4.9): the pointer follows the control state of the new source.
- source_plan: `_bmad-output/plan-t5-small-cleanups.md`
  summary: Closing the settings panel takes control again without asking `can_control()`, so a source that became view-only meanwhile hides the pointer.
  evidence: Found by reading (both T5 reviewers). `apply_panel_action` (`windowing/src/window.rs`, `PanelAction::Closed`) calls `set_kvm_state(Active)`. Triple Right Ctrl gets the pointer back.
  status: done 2026-12-27 — fixed in T5c (4.9): control is taken again only if the source can be controlled.
- source_plan: `_bmad-output/plan-t5-small-cleanups.md`
  summary: Holding Right Ctrl may count as the triple gesture through key repeat.
  evidence: Found by reading, not tried. `handle_keyboard_input` counts every `Pressed` event and never looks at `repeat`.
  status: done 2026-12-27 — not a bug (T5c, 4.8): the function returns on `event.repeat` before it looks at the gestures.
- source_plan: `_bmad-output/plan-t5-small-cleanups.md`
  summary: `--benchmark` with real hardware opens devices before `init_ffmpeg()`, so its FFmpeg errors have no text and its devices are not registered.
  evidence: Found by reading. `run_early_commands` runs before `init_ffmpeg()` in `cli_interface/src/main.rs`.
  status: done 2026-12-27 — fixed in T5c (4.10): the benchmark sets FFmpeg up itself.
- source_plan: `_bmad-output/plan-t5c-control-and-fps.md`
  summary: Closing the settings takes control again of a source that got another address under the same name.
  evidence: `apply_sources` calls a source the same when its name is the same, so `panel_resume_kvm` stays set. Was so before T5c. A fix has to compare what the source connects to; the key of a network source is its id and does not change with the address.
  status: done 2026-12-29 — fixed in T12: `apply_sources` compares what the source connects to.
- source_plan: `_bmad-output/plan-t5c-control-and-fps.md`
  summary: Control can start while the feeds or apps list is open; the pointer is then hidden while the mouse still goes to the list.
  evidence: Found by reading. `handle_keyboard_input` checks `modal_open()` but not `list_open()` before triple Right Ctrl; `feed N` to a source left controlled does the same.
  status: done 2026-12-29 — fixed in T12.
- source_plan: `_bmad-output/plan-t5c-control-and-fps.md`
  summary: On Linux and macOS the pointer appears over the picture while controlling when it touches a screen edge.
  evidence: Found by reading. `apply_cursor_visibility` returns early while controlling only on Windows.
  status: done 2026-12-29 — fixed in T12.
- source_plan: `_bmad-output/plan-t5c-control-and-fps.md`
  summary: When the connection of a controlled source is lost, control stays on and the pointer stays hidden.
  evidence: `mark_target_unavailable` shows "Control lost" but does not switch control off. Perhaps wanted, because control goes on after a reconnect: decide first.
  status: done 2026-12-29 — done in T12 (item 6.5): control goes off and comes back only within the waiting time.
- source_plan: `_bmad-output/plan-t5c-control-and-fps.md`
  summary: After losing and getting back the focus the pointer may be free while control is on.
  evidence: Not verified. `Focused(false)` releases the keys but `Focused(true)` does not confine the pointer again. To settle: try it on X11, Wayland, Windows and macOS.
  status: done 2026-12-29 — fixed in T12: the pointer is grabbed again on focus. Not tried on a real desktop.
- source_plan: `_bmad-output/initiative-tidy-sound-platforms/initiative-tidy-sound-platforms.md` (item 4.6)
  summary: Unconfirmed: one slow frame may switch frame-rate limiting off until the feed changes.
  evidence: Found by reading, not seen happening. In the throttling at the end of the capture loop (`cli_interface/src/capture_loop.rs`, `frame_accumulator`), the total is only reset after a sleep of more than 1 ms. Once it reaches the frame interval no sleep happens, so it is never reset; the cap at twice the interval does not help. Only a feed switch or a read error resets it. No test runs this code; the `test_adaptive_pacing_*` tests in `main.rs` test a copy of the calculation.
- source_plan: `_bmad-output/initiative-tidy-sound-platforms/initiative-tidy-sound-platforms.md` (item 4.6)
  summary: Unconfirmed: with the default keys, Shift+Tab goes to the next source instead of the previous one.
  evidence: Found by reading, not tried. `InputManager::process_key` (`windowing/src/input.rs`) checks `next_key` first, and a binding without a modifier ("Tab") matches whatever modifiers are held, so "Shift+Tab" is never reached. No test asserts `CyclePrev`: `test_cycle_prev_shift_tab` swaps the two bindings and expects `CycleNext`, and the two tests in `integration_input.rs` only check that some event came.
- source_plan: `_bmad-output/plan-t5b-fewer-tests.md`
  summary: `cargo test -p gamestream_client` alone does not compile.
  evidence: winit stops with "platform not supported": the crate takes it with no default features, so no platform is enabled unless another workspace crate is built with it. Older than the T5b branch.
- source_plan: `_bmad-output/initiative-tidy-sound-platforms/review-t3-t4-t5c.md` (D1)
  summary: VNC: held keys are not released when the driver is stopped while it waits to send a refresh request.
  evidence: Found by reading. Rare; the timeout next to it does release. A test needs a server that stops reading.
- source_plan: `_bmad-output/initiative-tidy-sound-platforms/review-t3-t4-t5c.md` (D2)
  summary: Quitting while a key release for an earlier source still waits for a full queue leaves the key down there.
  evidence: Found by reading. Rare: the queue must be full at that moment. The same holds for a source just switched to passive.
- source_plan: `_bmad-output/initiative-tidy-sound-platforms/review-t3-t4-t5c.md` (D3)
  summary: "Control lost" can name the source before.
  evidence: Found by reading. Rare: a switch behind the open settings must land on a controlled source whose worker is gone.
- source_plan: `_bmad-output/initiative-tidy-sound-platforms/review-t3-t4-t5c.md` (D4)
  summary: RDP: a password saved while a login breaks off does not start a new try.
  evidence: Found by reading. Rare; the message says to choose the source again.
- source_plan: `_bmad-output/initiative-tidy-sound-platforms/review-t3-t4-t5c.md` (D5)
  summary: Every redraw makes a new list for the received pictures, and the slow-redraw log line counts one picture too few.
  evidence: Found by reading (`windowing/src/window.rs`). Small; no test can show it.
- source_plan: `_bmad-output/initiative-tidy-sound-platforms/review-t3-t4-t5c.md` (D6)
  summary: YUYV pictures: two small lists are made for every picture, only for a debug line.
  evidence: Found by reading (`capture_and_split_planes`, `core_pipeline/src/lib.rs`). A `log_enabled!` check around the block would do.
- source_plan: `_bmad-output/plan-t5d-review-and-two-bugs.md`
  summary: Moving the mouse over a visible system pointer keeps the window redrawing for a second, though no pointer dot is drawn.
  evidence: Found by reading. `CursorDot::is_animating` (`windowing/src/cursor_dot.rs`) calls `should_show` with a hidden system pointer, so the event loop goes on redrawing until the fade would be over. Only extra work; it shows when no pictures arrive.
- source_plan: `_bmad-output/plan-t5e-lost-capture-card.md`
  summary: Closing the sound player after its device failed can hang, or leave the dead stream open.
  evidence: Found by reading. `AudioPlaybackStream::stop` (`core_pipeline/src/audio.rs`) has the two faults that T5e removed from `AudioCaptureStream::stop`: it returns early when the error callback cleared `active`, and it holds that lock while the stream is dropped, which joins the thread that may wait for it. Left for step 5.
  status: done 2026-12-29 — fixed in T9: the player and the captures are closed by the same function, `close_stream_and_deactivate`.
- source_plan: `_bmad-output/plan-t5e-lost-capture-card.md`
  summary: At start-up a capture card whose sound device is not found is given the default input, which can be a microphone.
  evidence: Found by reading. `select_input_device` (`core_pipeline/src/audio.rs`) falls back on purpose; the search before it also accepts a device whose text only contains the card's number. A card that is plugged in after the start then plays that input when it is chosen. Only the restart after a lost card is strict.
  status: done 2026-12-29 — fixed in T9 (5.11, decided by the owner): the default input is never opened for a card. Only a name set by hand is still searched for loosely at start-up.
- source_plan: `_bmad-output/plan-t5e-lost-capture-card.md`
  summary: A capture card whose sound could not start with Pouncelot has no sound until a restart, also when it is plugged in and chosen later.
  evidence: Found by reading. `restart_capture` (`core_pipeline/src/audio.rs`) leaves a capture alone that never had a stream, and nothing else starts one after `AudioPipeline::start`. The strict restart could be used for it. Since T8c this also shows when such a card comes back by itself.
  status: done 2026-12-29 — fixed in T9 (5.11) for a card, or a card's sound, that was missing or could not be opened at start-up.
- source_plan: `_bmad-output/plan-t6-tidy-repository.md`
  summary: The test `vnc_input_a_b_a_keeps_each_source_clean` (`crates/cli_interface/src/vnc_e2e_tests.rs`) failed once in the Mac build on 28 December 2026 and passed on the second run of the same commit; the cause is unknown.
  evidence: It checks that key presses do not reach the wrong source. It did not fail again on the same commit, so it looks like a flake; left to watch for a repeat before digging in. T7 found and fixed a gap that can cause it: the VNC driver released nothing when it was stopped while sending a refresh request (`fix(vnc)`, shown on a Mac with the sibling test `vnc_input_switch_away_and_back_releases_everything`). That this test failed for the same reason is likely but not shown.
- source_plan: `_bmad-output/plan-t6-tidy-repository.md`
  summary: scripts/draw-diagrams.py and assets/diagram-crates.svg say "13 crates"; there are 14.
  evidence: `git grep "13 crates"` finds the phrase in `scripts/draw-diagrams.py` (line 244) and `assets/diagram-crates.svg` (lines 2 and 13); `crates/` holds 14 crates.
- source_plan: `_bmad-output/plan-t6-tidy-repository.md`
  summary: The troubleshooting line in `README.md` says a source needs exactly one of `by_id`, `gamestream`, `vnc`, `spice` or `rdp`, and leaves out Incus.
  evidence: Found by the T6 review. An Incus source is a `spice` block with `incus` inside, so the line may be read as true; check the wording against `crates/pouncelot-config/src/lib.rs`.
- source_plan: `_bmad-output/plan-t6-tidy-repository.md`
  summary: `scripts/check-source-kinds.sh` passes when its paths match no file at all.
  evidence: `check()` takes "nothing found" as a pass, so a later move of the sources would switch the guard off without a sign.
- source_plan: `_bmad-output/plan-t6-tidy-repository.md`
  summary: `scripts/run-tests-macos.sh` picks a package folder by the test file's name, and `spice_client` and `vnc_client` both have `tests/qemu.rs`.
  evidence: The first folder wins for both. Those tests are ignored on the Mac, so nothing fails today.
- source_plan: `_bmad-output/plan-t6b-source-folders.md`
  summary: `scripts/check-source-kinds.sh` ignores a failing filter (`grep -vE ... || true`), so a broken allow pattern would pass.
  evidence: Found by the T6b review; the line is older than T6b. `grep` exits 2 on an invalid pattern and `|| true` hides it. All names listed today give a valid pattern.
- source_plan: `_bmad-output/plan-t6b-source-folders.md`
  summary: Some files that `scripts/check-source-kinds.sh` allows to use a source's crate no longer do, such as `vnc_keysym.rs` and several `*_e2e_tests.rs`.
  evidence: Found by the T6b review; true before the move. A later import in one of them would not be reported.
- source_plan: `_bmad-output/plan-t6b-source-folders.md`
  summary: `scripts/check-source-kinds.sh` searches `src/` only, not the crates' `tests/` folders.
  evidence: Found by the T6b review; true before the move. Say in the script whether that is meant.
- source_plan: `_bmad-output/plan-t7-update-libraries.md`
  summary: `pouncelot-config` declares `dirs` but does not use it.
  evidence: Rust 1.101 warns: `unused dependency dirs` in `crates/pouncelot-config/Cargo.toml`.
- source_plan: `_bmad-output/plan-t7-update-libraries.md`
  summary: No test checks that SIGINT or SIGTERM shuts Pouncelot down (`cli_interface/src/startup/stop_signals.rs`).
  evidence: Found by the T7 review; no test names `stop_signals` or the signals.
- source_plan: `_bmad-output/plan-t7-update-libraries.md`
  summary: The real keyring round trip is an ignored test, so CI never saves and loads a password through the Secret Service.
  evidence: `real_keyring_round_trip` in `crates/device_manager/src/secret_store.rs`. A throwaway gnome-keyring in a D-Bus session in a container works for it.
- source_plan: `_bmad-output/plan-t7-update-libraries.md`
  summary: moonlight-common-c can now check the server's identity when pairing; we leave it off.
  evidence: `PAIRING_CONFIG.expectedServerId` in `crates/gamestream_client/src/pairing.rs`. Turning it on needs a stored server ID and a mapping for `LI_PS_SERVER_ID_MISMATCH`.
- source_plan: `_bmad-output/plan-t7-update-libraries.md`
  summary: The VNC stop path gives up at the first release that fails, so later keys and buttons are not tried.
  evidence: Found by the review of the refresh fix. `release_on_stop` in `crates/vnc_client/src/driver.rs` returns on the first `send_stop_input` error. Older than the fix.
- source_plan: `_bmad-output/plan-t8-update-wgpu-egui.md`
  summary: No automated test opens the real window and resizes, hides or loses its surface, or checks that egui's texture changes are applied there.
  evidence: The match on `CurrentSurfaceTexture` and the egui part of the render loop in `crates/windowing/src/window/window.rs` run only in the program. A scripted run under Xvfb showed no error for resizing and hiding; a lost surface was not forced.
- source_plan: `_bmad-output/plan-t8b-remove-unused-code.md`
  summary: `core_pipeline::benchmark::benchmark_mjpeg_decode` only writes advice to the log and nothing calls it.
  evidence: `git grep benchmark_mjpeg_decode` finds the definition only. It had no caller before T8b either.
- source_plan: `_bmad-output/plan-t8b-remove-unused-code.md`
  summary: `VideoCapture::latency_target_ms` is always 0 and, like `fps()`, seems to be read only by tests.
  evidence: `crates/core_pipeline/src/lib.rs`; every constructor sets `latency_target_ms: 0`, and the `fps` argument of `new_with_provider` only fills `fps`.
- source_plan: `_bmad-output/plan-t8b-remove-unused-code.md`
  summary: `--benchmark` with the mock source always misses its 15 ms target and exits 1.
  evidence: The measured time includes the mock's frame pacing (about 33 ms at 30 fps). Seen on `main` before T8b.
- source_plan: `_bmad-output/plan-t9-sound-player.md`
  summary: After the sound player's device fails, nothing opens the player again until a restart.
  evidence: Found by reading. The error handler marks the player as closed and logs it (`core_pipeline/src/audio.rs`); only `AudioPipeline::start` opens it. True before T9 too. A dropout no longer counts as such a failure.
- source_plan: `_bmad-output/plan-t9-sound-player.md`
  summary: Searching for a card's sound reads the list of sound devices on the capture thread, so the picture can hitch for a moment.
  evidence: Found by the T9 review. `restart_capture` runs in the capture loop, at a switch and at up to four tries after it. A card that is away is ruled out before the list is read. How long the list takes on a real computer is not measured.
- source_plan: `_bmad-output/plan-t10-spice-sound.md`
  summary: GameStream sound ignores a source's `audio_enabled` and `audio.per_device`.
  evidence: Found by reading. `Config::audio_enabled_for` is asked for capture cards and SPICE sources; `gamestream_feed.rs` hands out its sound without asking. Only the global `audio.enabled` silences it, because no player is opened then.
- source_plan: `_bmad-output/plan-t10-spice-sound.md`
  summary: SPICE sound does not report its delay to the server, so lip sync with video streams is not adjusted.
  evidence: `spice_playback_channel_set_delay` is not called, because it moves the clock the video streams are timed with. To be judged when a real VM is listened to.
- source_plan: `_bmad-output/plan-t10-spice-sound.md`
  summary: No automatic check builds Pouncelot without the `audio` feature.
  evidence: Found by the T10 review. `ci-local` uses `--all-features` and default features; `cargo check -p cli_interface --no-default-features` was run by hand only.
- source_plan: `_bmad-output/plan-t11-rdp-sound.md`
  summary: A sound message that arrives during the RDP login would probably end the login.
  evidence: Found by reading. The library's login loop hands every message to its own steps. Windows starts sound for a logged-on session, so this is not expected; a real machine has to show it.
- source_plan: `_bmad-output/plan-t11-rdp-sound.md`
  summary: After a sound message out of order, RDP sound stays off until the next connection.
  evidence: Found by reading ironrdp-rdpsnd 0.12. A message other than the expected one during the format or training step stops the channel for good.
- source_plan: `_bmad-output/plan-t11-rdp-sound.md`
  summary: No test sees that the RDP driver hands its sound sink to the connection.
  evidence: Found by the T11 review. Passing `None` in `rdp_feed.rs` would break no test. A test needs a trusted certificate and a stored password, so a secret store that tests may use.
- source_plan: `_bmad-output/plan-t11-rdp-sound.md`
  summary: A server that sends a control message where old-style sound data is due gets it played as noise.
  evidence: Found by the T11 review in ironrdp-rdpsnd 0.12 (`ExpectingWave`). Needs a server that breaks the protocol.
- source_plan: `_bmad-output/plan-t11-rdp-sound.md`
  summary: While the next source opens, a sound that newly begins on the old RDP or SPICE connection can be heard for a moment.
  evidence: Found by the T11 fix review. `SoundFeed::stop` does not prevent a later `start`, and the old connection runs until the new source is in place.
- source_plan: `_bmad-output/plan-t12-system-keys.md`
  summary: Unverified: Windows+L during control may not lock this computer, because the hook keeps the Windows key from Windows (medium).
  evidence: Press Windows+L on a real Windows computer while control is on.

- source_plan: `_bmad-output/plan-t11b-rdp-sound-rdpdr.md`
  summary: A device channel message that arrives during the RDP login would probably end the login.
  evidence: Found by reading (unverified, would be serious). The login library reads every frame as its own message. Teleport and IronRDP's client use the same channels and login against Windows, so it is not expected; a login that fails only with sound on would show it.
- source_plan: `_bmad-output/plan-t13-windows-incus.md`
  summary: On Linux, Pouncelot ignores `XDG_CONFIG_HOME` when it looks for the Incus client's folder.
  evidence: Found by reading Incus (commit f843eaf2ae, in 7.0.1 and later). The client uses `$XDG_CONFIG_HOME/incus` and moves `~/.config/incus` there; Pouncelot looks only in `~/.config/incus`. `INCUS_CONF` works around it.
- source_plan: `_bmad-output/plan-t13-windows-incus.md`
  summary: Incus servers from the client's system-wide settings are not listed.
  evidence: Found by reading Incus. The client adds the remotes of `/etc/incus/config.yml` (folder set by `INCUS_GLOBAL_CONF`) to the user's own; Pouncelot reads only the user's.

- source_plan: `_bmad-output/plan-t12c-sound-output-reopen.md`
  summary: On Windows, the thread that reopens the sound output uses cpal's shared device list object and waits for Windows without a time limit.
  evidence: Not verified either way (review findings E10 and E11). The owner's check over Remote Desktop settles the first; a log with the output lost and no later try would show the second.
