use super::{

    active_edges_mask, apply_key_press_supersede, clamp_to_i8_with_remainder,
    cycle_feed_index, local_shortcut_allowed, mouse_send_allowed, next_mouse_report,
    overlay_redraw_due, window_title, AppConfig, KvmManager, KvmState,
    NetworkFeedStatus, SinkError, WindowAppHandler, WindowConfig, WheelSteps, WindowManager,
};

use crate::config::Edge;
use crate::input_sink::Ch9329Sink;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};
use winit::event::ElementState;

#[path = "clipboard_flow_tests.rs"]
mod clipboard_flow_tests;

#[path = "welcome_flow_tests.rs"]
mod welcome_flow_tests;

#[test]
fn window_title_falls_back_to_app_name_when_blank() {
    // Empty and whitespace-only titles both mean "Pouncelot".
    assert_eq!(window_title(""), device_manager::app_paths::APP_NAME);
    assert_eq!(window_title(" \t\n "), device_manager::app_paths::APP_NAME);
    // A custom title is used unchanged.
    assert_eq!(window_title("My Capture Wall"), "My Capture Wall");
}

#[test]
fn local_shortcut_fires_only_on_pressed() {
    assert!(local_shortcut_allowed(ElementState::Pressed, false, false));
    // A release must never trigger a local action.
    assert!(!local_shortcut_allowed(ElementState::Released, false, false));
}

#[test]
fn local_shortcut_blocked_while_kvm_active() {
    assert!(!local_shortcut_allowed(ElementState::Pressed, false, true));
    assert!(!local_shortcut_allowed(ElementState::Released, false, true));
}

#[test]
fn local_shortcut_blocked_when_egui_wants_keyboard() {
    assert!(!local_shortcut_allowed(ElementState::Pressed, true, false));
    assert!(!local_shortcut_allowed(ElementState::Released, true, false));
    // egui's grab still suppresses LOCAL shortcuts while KVM is Active —
    // the keys belong to the target. (KVM forwarding itself is NOT gated
    // by egui; see the conditional guard in handle_keyboard_input.)
    assert!(!local_shortcut_allowed(ElementState::Pressed, true, true));
    assert!(!local_shortcut_allowed(ElementState::Released, true, true));
}

#[test]
fn test_cycle_feed_index() {
    // Rows: (name, active feed, device count, next, expected feed).
    let cases: &[(&str, usize, usize, bool, Option<usize>)] = &[
        // 0-based device 0 → device 1 → feed 2.
        ("next from the first device", 0, 3, true, Some(2)),
        // Last device wraps to device 0 → feed 1.
        ("next wraps around", 2, 3, true, Some(1)),
        // First device wraps to last device → feed 3.
        ("prev wraps around", 0, 3, false, Some(3)),
        ("prev steps back one", 2, 3, false, Some(2)),
        ("no devices, next", 0, 0, true, None),
        ("no devices, prev", 0, 0, false, None),
        ("single device stays, next", 0, 1, true, Some(1)),
        ("single device stays, prev", 0, 1, false, Some(1)),
        // active_feed >= device_count must not yield an out-of-range feed
        // (e.g. Some(3) when only 2 devices exist) — treat it as device 0.
        ("past the end, next clamps", 3, 2, true, Some(2)),
        ("past the end, prev clamps", 3, 2, false, Some(2)),
        ("at the end, next clamps", 2, 2, true, Some(2)),
        ("far past the end, prev clamps", 99, 1, false, Some(1)),
    ];
    for (name, active, count, next, expect) in cases {
        assert_eq!(
            cycle_feed_index(*active, *count, *next),
            *expect,
            "{name}: cycle_feed_index({active}, {count}, {next})"
        );
    }
}

#[test]
fn test_clamp_to_i8_with_remainder() {
    // Rows: (name, input, expected clamped, expected remainder). CH9329
    // relative deltas are symmetric: -127..=127, not the full i8 range.
    let cases: &[(&str, i32, i8, i32)] = &[
        ("zero", 0, 0, 0),
        ("within range 50", 50, 50, 0),
        ("within range -50", -50, -50, 0),
        // 200 exceeds MAX (127) by 73.
        ("positive overflow 200", 200, 127, 73),
        // 128 is just over the boundary.
        ("just over positive boundary 128", 128, 127, 1),
        // 255 exceeds by 128.
        ("positive overflow 255", 255, 127, 128),
        // -200 exceeds MIN (-127) by -73.
        ("negative overflow -200", -200, -127, -73),
        // -129 is just under the boundary.
        ("just under negative boundary -129", -129, -127, -2),
        // -256 exceeds by -129.
        ("negative overflow -256", -256, -127, -129),
        ("exactly at max 127", 127, 127, 0),
        ("exactly at min -127", -127, -127, 0),
        // One below MIN: clamps to MIN, remainder carries the overflow.
        ("one below min -128", -128, -127, -1),
    ];
    for &(name, input, expect_clamped, expect_remainder) in cases {
        let (clamped, remainder) = clamp_to_i8_with_remainder(input);
        assert_eq!(clamped, expect_clamped, "{}: clamped value", name);
        assert_eq!(remainder, expect_remainder, "{}: remainder", name);
    }
}

fn wm_with_devices(n: usize) -> WindowManager {
    WindowManager::new(
        WindowConfig::default(),
        AppConfig::default(),
        device_manager::YuvColorRange::default(),
        0.0,
        1.0,
        n,
    )
}

/// Set the active target's KVM state without the window's transitions.
fn set_kvm(wm: &mut WindowManager, active: bool) {
    wm.kvm_manager
        .as_mut()
        .expect("a KVM manager is installed")
        .set_active_kvm_state(if active { KvmState::Active } else { KvmState::Passive });
}

/// Give every feed a target on the same CH9329 channel, with control on for
/// the active one.
fn wire_ch9329(wm: &mut WindowManager, tx: crossbeam_channel::Sender<input_forwarder::CH9329Message>) {
    let sinks = (0..wm.device_count)
        .map(|_| Box::new(Ch9329Sink::new(tx.clone())) as Box<dyn crate::input_sink::InputSink>)
        .collect();
    wm.set_kvm_manager(KvmManager::with_sinks(sinks));
    set_kvm(wm, true);
}

#[test]
fn zero_sources_feed_keys_and_cycling_are_noops() {
    let mut wm = wm_with_devices(0);
    wm.switch_feed(1);
    wm.switch_feed(0);
    wm.switch_feed(9);
    assert_eq!(wm.active_feed(), 0);
    assert_eq!(cycle_feed_index(wm.active_feed, wm.device_count, true), None);
    assert_eq!(cycle_feed_index(wm.active_feed, wm.device_count, false), None);
    wm.set_initial_feed(0);
    assert_eq!(wm.active_feed(), 0);
    // Empty feed table and list rows: only the settings row remains.
    let (tx, rx) = crossbeam_channel::unbounded();
    wm.set_feeds(Vec::new(), tx, rx);
    wm.set_device_names(Vec::new());
    wm.list_sections_dirty = true;
    let rows = wm.list_sections(crate::feed_menu::ListKind::Feeds);
    assert!(!rows.is_empty());
}

#[test]
fn zero_sources_sets_no_sources_overlay_state() {
    let mut wm = wm_with_devices(0);
    wm.overlay = Some(crate::overlay::Overlay::default());
    wm.sync_top_bar();
    assert!(wm.overlay.as_ref().map_or(false, |o| o.no_sources()));

    let mut wm = wm_with_devices(2);
    wm.overlay = Some(crate::overlay::Overlay::default());
    wm.sync_top_bar();
    assert!(!wm.overlay.as_ref().map_or(true, |o| o.no_sources()));
}

/// Task 1 (B1/B2): while the first-run welcome page is open the "No
/// sources — press …" hint must not be switched on (the welcome Area
/// paints over the overlay, so the hint would be hidden anyway and
/// only confuse the state); once it is skipped, the hint returns.
#[test]
fn no_sources_hint_is_suppressed_while_welcome_is_open() {
    let mut wm = wm_with_devices(0);
    wm.overlay = Some(crate::overlay::Overlay::default());
    wm.sync_top_bar();
    assert!(
        wm.overlay.as_ref().map_or(false, |o| o.no_sources()),
        "no sources and no welcome page: the hint is shown"
    );

    wm.show_welcome();
    wm.sync_top_bar();
    assert!(
        !wm.overlay.as_ref().map_or(true, |o| o.no_sources()),
        "welcome page open: the hint must stay off"
    );

    wm.apply_welcome_action(crate::welcome::WelcomeAction::Skip);
    wm.sync_top_bar();
    assert!(
        wm.overlay.as_ref().map_or(false, |o| o.no_sources()),
        "welcome page skipped: the hint is shown again"
    );
}

/// R3: the overlay must know a modal screen is open — the centred
/// password request must not shine through the translucent settings
/// panel or welcome page. `sync_top_bar` passes it the same way it
/// passes the welcome state for the "No sources" hint.
#[test]
fn sync_top_bar_passes_the_modal_state_to_the_overlay() {
    let mut wm = wm_with_devices(2);
    wm.overlay = Some(crate::overlay::Overlay::default());
    wm.sync_top_bar();
    assert!(!wm.overlay.as_ref().map_or(true, |o| o.modal_open()));

    wm.show_welcome();
    wm.sync_top_bar();
    assert!(
        wm.overlay.as_ref().map_or(false, |o| o.modal_open()),
        "welcome page open: the overlay must know"
    );

    wm.apply_welcome_action(crate::welcome::WelcomeAction::Skip);
    wm.sync_top_bar();
    assert!(!wm.overlay.as_ref().map_or(true, |o| o.modal_open()));

    wm.open_settings_panel(crate::settings_panel::Section::Sources);
    wm.sync_top_bar();
    assert!(
        wm.overlay.as_ref().map_or(false, |o| o.modal_open()),
        "settings panel open: the overlay must know"
    );
}

#[test]
fn initial_feed_is_applied_and_switches_are_saved() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let state = dir.path().join("state.yaml");
    let mut wm = wm_with_devices(3);
    wm.set_initial_feed(5); // out of range: ignored
    assert_eq!(wm.active_feed(), 0);
    wm.set_initial_feed(2);
    assert_eq!(wm.active_feed(), 2);
    wm.set_device_names(vec!["a".into(), "b".into(), "c".into()]);
    assert_eq!(wm.device_name, "c");
    wm.set_state_saver(crate::state_saver::StateSaver::new(
        state.to_string_lossy().into_owned(),
    ));
    wm.switch_feed(2); // feed number 2 -> device index 1
    assert_eq!(wm.active_feed(), 1);
    drop(wm); // stops the saver and flushes
    assert_eq!(device_manager::load_state(&state.to_string_lossy()), Some(1));
}

/// Regression: switching feeds with a mouse button HELD (no pending
/// flag set) must still flush ReleaseAll to the OLD target and reset
/// the tracked button masks. Previously the cleanup was gated on the
/// pending flags alone, so a held button stayed stuck on the old
/// target and the mask leaked into the new target's first report.
#[test]
fn test_switch_feed_resets_held_buttons_and_flushes_release_all() {
    let (tx, rx) = crossbeam_channel::unbounded();
    let mut wm = WindowManager::new(
        WindowConfig::default(),
        AppConfig::default(),
        device_manager::YuvColorRange::default(),
        0.0,
        1.0,
        2,
    );
    wire_ch9329(&mut wm, tx);
    // Simulate a held right button with NO pending flags set — the
    // exact state that used to slip through the old gated cleanup.
    wm.kvm_mouse_buttons = 0x02;
    wm.pending_release_all = false;
    wm.pending_key_release = false;
    // A queued button report that switch_feed must clear (it belongs to
    // the OLD target; it must not leak into a retry against the new one).
    wm.kvm_mouse_buttons = 0x02;
    wm.enqueue_pending_button_mask();

    wm.switch_feed(2); // active_feed 0 -> device index 1

    // ReleaseAll must have been sent to the OLD target's channel.
    match rx.try_recv() {
        Ok(msg) => assert!(
            matches!(msg.command, input_forwarder::Command::ReleaseAll),
            "expected ReleaseAll, got {:?}",
            msg.command
        ),
        Err(e) => panic!("expected ReleaseAll on the old target's channel: {:?}", e),
    }
    // All tracked state must be cleared — nothing may leak to the new target.
    assert_eq!(wm.kvm_mouse_buttons, 0);
    assert_eq!(wm.kvm_delivered_buttons, 0);
    assert!(!wm.pending_release_all);
    assert!(!wm.pending_key_release);
    assert_eq!(wm.pending_button_len, 0, "the button queue must not leak to the new target");
    assert_eq!(wm.pre_click_motion, (0, 0), "the pre-click snapshot must not leak to the new target");
    assert!(wm.pending_toggle_forward.is_none());
}

/// Regression (fix #5): when the old target's channel is FULL during a
/// feed switch, its ReleaseAll must not be dropped — a held key would
/// stay stuck on the old target. The release is kept pending for the OLD
/// target's sender and retried until it is delivered.
#[test]
fn test_switch_feed_keeps_release_all_pending_when_old_channel_full() {
    // Bounded channel with capacity 1, already filled: the ReleaseAll
    // switch_feed tries to flush to the old target cannot fit.
    let (tx, rx) = crossbeam_channel::bounded(1);
    tx.try_send(input_forwarder::CH9329Message {
        id: 0,
        command: input_forwarder::Command::ReleaseKeys,
    })
    .expect("filler send");

    let mut wm = WindowManager::new(
        WindowConfig::default(),
        AppConfig::default(),
        device_manager::YuvColorRange::default(),
        0.0,
        1.0,
        2,
    );
    wire_ch9329(&mut wm, tx);
    // A button is held on the old target, so switch_feed tries to flush
    // ReleaseAll — but the channel is full.
    wm.kvm_mouse_buttons = 0x01;

    wm.switch_feed(2); // active_feed 0 -> device index 1

    // Both feeds share one CH9329: the "old" and new target use this
    // channel, so the kept release must NOT sit in the old-target list
    // (it could land after a fresh key press on the current target). It
    // is handed to the current target's must-deliver ReleaseAll instead.
    assert!(
        wm.pending_old_target_releases.is_empty(),
        "a pending release for the CURRENT target's channel must leave the old-target list"
    );
    assert!(
        wm.pending_release_all,
        "the release must become the current target's must-deliver ReleaseAll"
    );

    // Drain the filler so the channel has room; one retry tick delivers it.
    let filler = rx.try_recv().expect("filler message");
    assert!(matches!(filler.command, input_forwarder::Command::ReleaseKeys));
    wm.retry_pending_kvm_must_deliver();
    match rx.try_recv() {
        Ok(msg) => assert!(
            matches!(msg.command, input_forwarder::Command::ReleaseAll),
            "expected retried ReleaseAll, got {:?}",
            msg.command
        ),
        Err(e) => panic!("expected retried ReleaseAll: {:?}", e),
    }
}

/// Old-target releases on a DIFFERENT channel than the current target:
/// kept while Full, delivered once there is room, dropped when the
/// channel disconnects — filtered in place, never retried forever.
#[test]
fn test_old_target_release_retry_full_delivered_disconnected() {
    let mut wm = WindowManager::new(
        WindowConfig::default(),
        AppConfig::default(),
        device_manager::YuvColorRange::default(),
        0.0,
        1.0,
        2,
    );
    let msg = || input_forwarder::CH9329Message {
        id: 0,
        command: input_forwarder::Command::ReleaseKeys,
    };
    let (full_tx, full_rx) = crossbeam_channel::bounded(1);
    full_tx.try_send(msg()).expect("filler");
    let (dead_tx, dead_rx) = crossbeam_channel::bounded::<input_forwarder::CH9329Message>(1);
    drop(dead_rx);
    wm.pending_old_target_releases.push(Box::new(Ch9329Sink::new(full_tx)));
    wm.pending_old_target_releases.push(Box::new(Ch9329Sink::new(dead_tx)));

    wm.retry_pending_kvm_must_deliver();
    assert_eq!(
        wm.pending_old_target_releases.len(),
        1,
        "disconnected entry dropped, full entry kept"
    );

    full_rx.try_recv().expect("filler");
    wm.retry_pending_kvm_must_deliver();
    assert!(wm.pending_old_target_releases.is_empty());
    let got = full_rx.try_recv().expect("retried ReleaseAll");
    assert!(matches!(got.command, input_forwarder::Command::ReleaseAll));
}

/// Regression: while a button report is pending retry, flush_kvm_mouse
/// must not send ANY motion — post-click motion would overtake the
/// button report, which the target would read as a drag with a press it
/// has not accepted yet. Motion accumulates in the normal bucket until
/// the retry delivers the button; afterwards it flows with the NEW mask.
#[test]
fn test_flush_kvm_mouse_holds_motion_while_button_pending() {
    let (tx, rx) = crossbeam_channel::unbounded();
    let mut wm = WindowManager::new(
        WindowConfig::default(),
        AppConfig::default(),
        device_manager::YuvColorRange::default(),
        0.0,
        1.0,
        1,
    );
    wire_ch9329(&mut wm, tx);
    // Target holds mask 0x01; a newer press (0x03) is tracked locally
    // but its button report has not been delivered yet.
    wm.kvm_delivered_buttons = 0x01;
    wm.kvm_mouse_buttons = 0x03;
    wm.enqueue_pending_button_mask();
    wm.kvm_pending_mouse_dx = 10;

    wm.flush_kvm_mouse(false);

    assert!(
        rx.is_empty(),
        "no motion may be sent while a button report is pending"
    );
    assert_eq!(
        wm.kvm_pending_mouse_dx, 10,
        "motion stays accumulated until the button is delivered"
    );
    assert_eq!(wm.pending_button_len, 1);

    // The retry delivers the button report; now the post-click motion
    // may flow, carrying the delivered (new) mask.
    wm.clear_pending_button_queue();
    wm.kvm_delivered_buttons = 0x03;

    wm.flush_kvm_mouse(false);

    let msg = rx.try_recv().expect("motion report expected");
    match msg.command {
        input_forwarder::Command::SendMouse { buttons, dx, .. } => {
            assert_eq!(buttons, 0x03, "motion after button delivery carries the new mask");
            assert_eq!(dx, 10);
        }
        other => panic!("expected SendMouse, got {:?}", other),
    }
}

/// Regression: click ordering. A button press must first force-flush
/// ALL pending motion with the OLD (delivered) mask, then update the
/// tracked mask, then send the button report with the NEW mask — so
/// the target sees motion-then-press, never press-then-drag.
#[test]
fn test_forward_mouse_button_flushes_motion_before_press() {
    let (tx, rx) = crossbeam_channel::unbounded();
    let mut wm = WindowManager::new(
        WindowConfig::default(),
        AppConfig::default(),
        device_manager::YuvColorRange::default(),
        0.0,
        1.0,
        1,
    );
    wire_ch9329(&mut wm, tx);
    // 300px of pending motion, nothing delivered yet (mask 0).
    wm.kvm_pending_mouse_dx = 300;

    wm.forward_mouse_button(0x01, true); // left press

    let mut dxs: Vec<i8> = Vec::new();
    let mut buttons: Vec<u8> = Vec::new();
    while let Ok(msg) = rx.try_recv() {
        match msg.command {
            input_forwarder::Command::SendMouse { buttons: b, dx, .. } => {
                dxs.push(dx);
                buttons.push(b);
            }
            other => panic!("unexpected command {:?}", other),
        }
    }
    // 300 -> (127, rem 173) -> (127, rem 46) -> (46, rem 0), all with
    // the OLD mask 0, then the button report with the NEW mask 0x01.
    assert_eq!(dxs, vec![127, 127, 46, 0]);
    assert_eq!(buttons, vec![0, 0, 0, 0x01]);
    assert_eq!(wm.kvm_mouse_buttons, 0x01);
    assert_eq!(wm.kvm_delivered_buttons, 0x01);
    assert_eq!(wm.pending_button_len, 0);
    assert_eq!(wm.kvm_pending_mouse_dx, 0);
}

/// Fix #1 regression: under channel backpressure a pending mouse button
/// report must NOT overtake the pre-click motion snapshot. The retry
/// drains the snapshot first; if the channel refuses it, the button
/// report stays armed for a later tick instead of being sent out of
/// order — which the target would read as a drag with the button
/// already held.
#[test]
fn test_retry_pending_mouse_button_skipped_while_motion_pending() {
    // A FULL bounded channel: the snapshot cannot drain, so the button
    // report must stay armed rather than overtake it.
    let cap = 4;
    let (tx, rx) = crossbeam_channel::bounded(cap);
    // Fill the channel to capacity so any mouse send is refused.
    for _ in 0..cap {
        let sent = tx.try_send(input_forwarder::CH9329Message {
            id: 0,
            command: input_forwarder::Command::ReleaseKeys,
        });
        assert!(sent.is_ok(), "test setup: filling the channel should succeed");
    }
    let mut wm = WindowManager::new(
        WindowConfig::default(),
        AppConfig::default(),
        device_manager::YuvColorRange::default(),
        0.0,
        1.0,
        1,
    );
    wire_ch9329(&mut wm, tx);
    // The pre-click snapshot (300px needs several clamped steps) plus an
    // armed button report — the exact state that used to let the button
    // overtake the motion under backpressure.
    wm.pre_click_motion = (300, 0);
    wm.kvm_mouse_buttons = 0x01;
    wm.enqueue_pending_button_mask();

    wm.retry_pending_kvm_must_deliver();

    // The channel was full, so NOTHING may have been sent: no snapshot
    // motion (it could not fit) and, critically, no button report
    // overtaking it.
    let mut saw_send_mouse = false;
    while let Ok(msg) = rx.try_recv() {
        if matches!(msg.command, input_forwarder::Command::SendMouse { .. }) {
            saw_send_mouse = true;
        }
    }
    assert!(
        !saw_send_mouse,
        "button report must not overtake the pre-click motion snapshot"
    );
    // Both the snapshot and the button report stay armed for a later tick.
    assert_eq!(wm.pre_click_motion, (300, 0));
    assert_eq!(wm.pending_button_len, 1);
}

/// Fix #1 (S2 starvation) regression: a click made while the mouse keeps
/// moving over a backpressured channel. The button report is latched
/// pending with the pre-click motion snapshotted; motion arriving AFTER
/// the click accumulates in the normal bucket and must NOT overtake the
/// button report. As the channel drains, the received sequence must be:
/// pre-click motion (OLD mask) -> button report (NEW mask) -> post-click
/// motion (NEW mask). A second button change while pending collapses
/// into the SAME pending report carrying the latest mask.
#[test]
fn test_pre_click_motion_delivered_before_button_then_post_click_motion() {
    // Capacity 8: full at click time (the button report is refused and
    // the pre-click motion is snapshotted). Once the filler drains, the
    // delivery tick carries the two clamped pre-click steps plus BOTH
    // queued button reports (len 4 == limit 4); the trailing post-click
    // flush is then deferred to the next retry tick, which the loop
    // below accommodates.
    let cap = 8;
    let (tx, rx) = crossbeam_channel::bounded(cap);
    // Fill the channel so the button report and any motion is refused.
    for _ in 0..cap {
        let sent = tx.try_send(input_forwarder::CH9329Message {
            id: 0,
            command: input_forwarder::Command::ReleaseKeys,
        });
        assert!(sent.is_ok(), "test setup: filling the channel should succeed");
    }
    let mut wm = WindowManager::new(
        WindowConfig::default(),
        AppConfig::default(),
        device_manager::YuvColorRange::default(),
        0.0,
        1.0,
        1,
    );
    wire_ch9329(&mut wm, tx);
    // Pre-click motion: 200px pending (needs two clamped steps).
    wm.kvm_pending_mouse_dx = 200;
    // Click: the channel is full, so the button report is refused, the
    // pre-click motion is snapshotted, and the mask is queued.
    wm.forward_mouse_button(0x01, true);
    assert_eq!(wm.pending_button_len, 1);
    assert_eq!(wm.pre_click_motion, (200, 0));
    assert_eq!(
        wm.kvm_pending_mouse_dx, 0,
        "pre-click motion moved into the snapshot"
    );
    // Post-click motion keeps accumulating in the normal bucket.
    wm.kvm_pending_mouse_dx = 50;
    // A second button change while pending: the queue keeps BOTH masks
    // as separate reports — the press (0x01) is never collapsed into
    // the newer state (0x03).
    wm.forward_mouse_button(0x02, true);
    assert_eq!(wm.kvm_mouse_buttons, 0x03);
    assert_eq!(wm.pending_button_len, 2, "both button changes are queued");
    assert_eq!(wm.pre_click_motion, (200, 0), "the snapshot is preserved");

    // The link drains: the filler leaves the channel, then the retry
    // pipeline delivers on its ticks — pre-click snapshot (OLD mask),
    // the two queued button reports, then the post-click motion
    // (delivered mask), in that order.
    while rx.try_recv().is_ok() {}

    let mut got: Vec<(u8, i8, i8)> = Vec::new();
    for _ in 0..40 {
        wm.retry_pending_kvm_must_deliver();
        while let Ok(msg) = rx.try_recv() {
            if let input_forwarder::Command::SendMouse { buttons, dx, dy, .. } = msg.command {
                got.push((buttons, dx, dy));
            }
        }
        if wm.pending_button_len == 0
            && wm.pre_click_motion == (0, 0)
            && wm.kvm_pending_mouse_dx == 0
            && wm.kvm_pending_mouse_dy == 0
        {
            break;
        }
    }
    // Final drain for whatever the last retry sent.
    while let Ok(msg) = rx.try_recv() {
        if let input_forwarder::Command::SendMouse { buttons, dx, dy, .. } = msg.command {
            got.push((buttons, dx, dy));
        }
    }

    // Sequence: 200px pre-click (127+73, OLD mask 0), the press report
    // 0x01, the newer report 0x03 (NOT collapsed into the first), then
    // the 50px post-click motion with the delivered mask.
    assert_eq!(
        got,
        vec![(0, 127, 0), (0, 73, 0), (0x01, 0, 0), (0x03, 0, 0), (0x03, 50, 0)],
        "sequence must be pre-click motion -> press -> newer press -> post-click motion"
    );
    assert_eq!(wm.pending_button_len, 0);
    assert_eq!(wm.kvm_delivered_buttons, 0x03);
}

/// Button-queue regression (a): a quick press→release made while the
/// channel is Full must reach the target as TWO ordered reports — the
/// press (buttons=1) first, then the release (buttons=0). The old
/// single-pending-flag collapsed both into one buttons=0 report and the
/// target never saw the click.
#[test]
fn test_pending_button_queue_preserves_press_then_release_order() {
    // Capacity 4: full at click time, so both button changes queue up.
    let cap = 4;
    let (tx, rx) = crossbeam_channel::bounded(cap);
    for _ in 0..cap {
        let sent = tx.try_send(input_forwarder::CH9329Message {
            id: 0,
            command: input_forwarder::Command::ReleaseKeys,
        });
        assert!(sent.is_ok(), "test setup: filling the channel should succeed");
    }
    let mut wm = WindowManager::new(
        WindowConfig::default(),
        AppConfig::default(),
        device_manager::YuvColorRange::default(),
        0.0,
        1.0,
        1,
    );
    wire_ch9329(&mut wm, tx);

    // Press, then release — both refused by the full channel, both queued.
    wm.forward_mouse_button(0x01, true);
    wm.forward_mouse_button(0x01, false);
    assert_eq!(wm.pending_button_len, 2, "press and release are queued separately");
    assert_eq!(wm.kvm_mouse_buttons, 0x00);

    // The link drains; one retry tick delivers the queue in order.
    while rx.try_recv().is_ok() {}
    wm.retry_pending_kvm_must_deliver();

    let mut got: Vec<(u8, i8, i8, i8)> = Vec::new();
    while let Ok(msg) = rx.try_recv() {
        if let input_forwarder::Command::SendMouse { buttons, dx, dy, wheel } = msg.command {
            got.push((buttons, dx, dy, wheel));
        }
    }
    assert_eq!(
        got,
        vec![(0x01, 0, 0, 0), (0x00, 0, 0, 0)],
        "the press must reach the target BEFORE the release"
    );
    assert_eq!(wm.pending_button_len, 0);
    assert_eq!(wm.kvm_delivered_buttons, 0x00);
}

/// Button-queue regression (b): press, drag motion, release — all made
/// while the channel is Full. GUARANTEE: the queued button reports keep
/// their exact order (press before release) and the pre-click snapshot
/// precedes all of them; motion that arrives AFTER a queued report
/// cannot interleave between the queued reports — it is flushed only
/// after the queue drains, tagged with the final delivered mask. A drag
/// under backpressure therefore degrades to press→release→motion, but
/// no click edge is ever lost.
#[test]
fn test_pending_button_queue_preserves_button_order_with_motion() {
    let cap = 8;
    let (tx, rx) = crossbeam_channel::bounded(cap);
    for _ in 0..cap {
        let sent = tx.try_send(input_forwarder::CH9329Message {
            id: 0,
            command: input_forwarder::Command::ReleaseKeys,
        });
        assert!(sent.is_ok(), "test setup: filling the channel should succeed");
    }
    let mut wm = WindowManager::new(
        WindowConfig::default(),
        AppConfig::default(),
        device_manager::YuvColorRange::default(),
        0.0,
        1.0,
        1,
    );
    wire_ch9329(&mut wm, tx);

    // Press (queued), drag motion accumulates, release (queued).
    wm.forward_mouse_button(0x01, true);
    wm.kvm_pending_mouse_dx = 50;
    wm.forward_mouse_button(0x01, false);
    assert_eq!(wm.pending_button_len, 2);

    // Tick 1 delivers the queued button reports; the post-queue motion
    // is held by the channel-headroom gate (the queue filled the
    // channel) and goes out on a later tick.
    while rx.try_recv().is_ok() {}
    wm.retry_pending_kvm_must_deliver();
    wm.retry_pending_kvm_must_deliver();

    let mut got: Vec<(u8, i8, i8, i8)> = Vec::new();
    while let Ok(msg) = rx.try_recv() {
        if let input_forwarder::Command::SendMouse { buttons, dx, dy, wheel } = msg.command {
            got.push((buttons, dx, dy, wheel));
        }
    }
    assert_eq!(
        got,
        vec![(0x01, 0, 0, 0), (0x00, 0, 0, 0), (0x00, 50, 0, 0)],
        "queued reports keep their order; post-queue motion follows the queue"
    );
    assert_eq!(wm.kvm_pending_mouse_dx, 0, "the motion bucket is drained after delivery");
    assert_eq!(wm.pending_button_len, 0);
}

/// Button-queue regression (c): when the ring is full the NEWEST entry
/// is overwritten, never the oldest — the first press survives so a
/// release is never reported without its press.
#[test]
fn test_pending_button_queue_overflow_keeps_first_press() {
    let mut wm = WindowManager::new(
        WindowConfig::default(),
        AppConfig::default(),
        device_manager::YuvColorRange::default(),
        0.0,
        1.0,
        1,
    );
    // Fill the ring with 8 distinct masks (no sender involved).
    for mask in [0x01u8, 0x03, 0x02, 0x06, 0x04, 0x0C, 0x08, 0x18] {
        wm.kvm_mouse_buttons = mask;
        wm.enqueue_pending_button_mask();
    }
    assert_eq!(wm.pending_button_len, super::PENDING_BUTTON_MASK_CAPACITY);

    // Overflow: the newest entries are replaced, the first press stays.
    wm.kvm_mouse_buttons = 0x10;
    wm.enqueue_pending_button_mask();
    wm.kvm_mouse_buttons = 0x11;
    wm.enqueue_pending_button_mask();
    assert_eq!(wm.pending_button_len, super::PENDING_BUTTON_MASK_CAPACITY, "overflow must not grow the ring");
    assert_eq!(
        wm.pending_button_masks[wm.pending_button_head],
        0x01,
        "the oldest (press) entry must survive an overflow"
    );
    assert_eq!(
        wm.pending_button_masks[(wm.pending_button_head + super::PENDING_BUTTON_MASK_CAPACITY - 1)
            % super::PENDING_BUTTON_MASK_CAPACITY],
        0x11,
        "the newest entry carries the latest mask"
    );

    // A consecutive duplicate is skipped, not appended.
    wm.kvm_mouse_buttons = 0x11;
    wm.enqueue_pending_button_mask();
    assert_eq!(wm.pending_button_len, super::PENDING_BUTTON_MASK_CAPACITY);
}

/// Button-queue regression (d): reset_kvm_mouse_state clears the queue
/// and the snapshot, and nothing leaks to a later retry.
#[test]
fn test_reset_kvm_mouse_state_clears_pending_button_queue() {
    let (tx, rx) = crossbeam_channel::bounded(4);
    let mut wm = WindowManager::new(
        WindowConfig::default(),
        AppConfig::default(),
        device_manager::YuvColorRange::default(),
        0.0,
        1.0,
        1,
    );
    wire_ch9329(&mut wm, tx);

    wm.kvm_mouse_buttons = 0x07;
    wm.enqueue_pending_button_mask();
    wm.kvm_mouse_buttons = 0x03;
    wm.enqueue_pending_button_mask();
    wm.pre_click_motion = (45, -67);
    assert_eq!(wm.pending_button_len, 2);

    wm.reset_kvm_mouse_state();
    assert_eq!(wm.pending_button_len, 0, "the queue must be cleared");
    assert_eq!(wm.pre_click_motion, (0, 0));

    // A later retry must not leak any report.
    wm.retry_pending_kvm_must_deliver();
    let mut leaked = false;
    while let Ok(msg) = rx.try_recv() {
        if matches!(msg.command, input_forwarder::Command::SendMouse { .. }) {
            leaked = true;
        }
    }
    assert!(!leaked, "no button report may leak after a reset");
}

/// Scope A regression: when force_flush_kvm_mouse stops early on Full
/// with leftover motion in the bucket, the button must NOT be sent
/// directly (a freed worker slot would let it overtake the leftover
/// pre-click motion). The leftover is snapshotted and the button
/// enqueued; the retry delivers snapshot-then-button in order.
#[test]
fn test_forward_mouse_button_snapshots_leftover_when_force_flush_stops_early() {
    // Capacity 4: three fillers leave exactly one free slot, so the
    // forced motion flush fills the channel and stops with a remainder.
    let cap = 4;
    let (tx, rx) = crossbeam_channel::bounded(cap);
    for _ in 0..cap - 1 {
        let sent = tx.try_send(input_forwarder::CH9329Message {
            id: 0,
            command: input_forwarder::Command::ReleaseKeys,
        });
        assert!(sent.is_ok(), "test setup: filling the channel should succeed");
    }
    let mut wm = WindowManager::new(
        WindowConfig::default(),
        AppConfig::default(),
        device_manager::YuvColorRange::default(),
        0.0,
        1.0,
        1,
    );
    wire_ch9329(&mut wm, tx);

    // Leftover motion of 300px: the forced flush sends the clamped 127
    // and stops Full with 173 left in the bucket.
    wm.kvm_pending_mouse_dx = 300;
    wm.forward_mouse_button(0x01, true);

    assert_eq!(wm.pending_button_len, 1, "the button is queued, not sent");
    assert_eq!(wm.pre_click_motion, (173, 0), "the leftover motion is snapshotted");
    assert_eq!(wm.kvm_pending_mouse_dx, 0, "the bucket is drained into the snapshot");
    assert_eq!(wm.kvm_delivered_buttons, 0x00, "the button was not sent directly");

    // The channel holds the 3 fillers plus the one flushed motion report.
    let mut first_reports: Vec<(u8, i8, i8, i8)> = Vec::new();
    while let Ok(msg) = rx.try_recv() {
        if let input_forwarder::Command::SendMouse { buttons, dx, dy, wheel } = msg.command {
            first_reports.push((buttons, dx, dy, wheel));
        }
    }
    assert_eq!(first_reports, vec![(0x00, 127, 0, 0)], "only the clamped motion went out on the click path");

    // The retry tick delivers the snapshot BEFORE the queued button.
    wm.retry_pending_kvm_must_deliver();
    let mut got: Vec<(u8, i8, i8, i8)> = Vec::new();
    while let Ok(msg) = rx.try_recv() {
        if let input_forwarder::Command::SendMouse { buttons, dx, dy, wheel } = msg.command {
            got.push((buttons, dx, dy, wheel));
        }
    }
    assert_eq!(
        got,
        vec![(0x00, 127, 0, 0), (0x00, 46, 0, 0), (0x01, 0, 0, 0)],
        "leftover motion (old mask) must precede the queued press"
    );
    assert_eq!(wm.pending_button_len, 0);
    assert_eq!(wm.kvm_delivered_buttons, 0x01);
}

/// Scope B regression: while a ReleaseAll is pending (e.g. after a feed
/// switch onto a shared channel, until about_to_wait delivers it), no
/// mouse report may go out — motion, wheel and button changes
/// accumulate and are delivered in order AFTER the ReleaseAll.
#[test]
fn test_pending_release_all_holds_motion_wheel_and_buttons() {
    let (tx, rx) = crossbeam_channel::bounded(8);
    let mut wm = WindowManager::new(
        WindowConfig::default(),
        AppConfig::default(),
        device_manager::YuvColorRange::default(),
        0.0,
        1.0,
        1,
    );
    wire_ch9329(&mut wm, tx);
    wm.pending_release_all = true;

    // A button change is enqueued, not sent.
    wm.forward_mouse_button(0x01, true);
    assert_eq!(wm.pending_button_len, 1, "the button waits for the ReleaseAll");

    // Motion accumulates in the bucket, unsent.
    wm.kvm_pending_mouse_dx = 100;
    wm.flush_kvm_mouse(false);
    assert_eq!(wm.kvm_pending_mouse_dx, 100, "motion waits for the ReleaseAll");

    // The wheel accumulates, unsent.
    wm.send_kvm_wheel(5);
    assert_eq!(wm.pending_wheel, 5, "the wheel waits for the ReleaseAll");

    // Nothing went out yet.
    assert!(rx.try_recv().is_err(), "no report may precede the pending ReleaseAll");

    // One retry tick: ReleaseAll first, then the queued button, the
    // deferred wheel, and the held motion — in that order.
    wm.retry_pending_kvm_must_deliver();
    let mut got: Vec<String> = Vec::new();
    while let Ok(msg) = rx.try_recv() {
        match msg.command {
            input_forwarder::Command::ReleaseAll => got.push("release_all".to_string()),
            input_forwarder::Command::SendMouse { buttons, dx, dy, wheel } => {
                got.push(format!("mouse({:#04x},{},{},{})", buttons, dx, dy, wheel));
            }
            _ => got.push("other".to_string()),
        }
    }
    assert_eq!(
        got,
        vec!["release_all", "mouse(0x01,0,0,0)", "mouse(0x01,0,0,5)", "mouse(0x01,100,0,0)"],
        "everything held behind the ReleaseAll goes out in order after it"
    );
    assert!(!wm.pending_release_all);
    assert_eq!(wm.pending_button_len, 0);
    assert_eq!(wm.pending_wheel, 0);
    assert_eq!(wm.kvm_pending_mouse_dx, 0);
}

/// R5 SF-1 regression: motion made BEFORE a click while a ReleaseAll is
/// pending must reach the target before the press (old, all-up mask);
/// otherwise the press lands at the old cursor position and the earlier
/// motion follows with the button held — a spurious drag.
#[test]
fn test_pre_click_motion_precedes_press_queued_behind_release_all() {
    let (tx, rx) = crossbeam_channel::bounded(8);
    let mut wm = WindowManager::new(
        WindowConfig::default(),
        AppConfig::default(),
        device_manager::YuvColorRange::default(),
        0.0,
        1.0,
        1,
    );
    wire_ch9329(&mut wm, tx);
    wm.pending_release_all = true;

    // Motion first (held behind the ReleaseAll), then the click.
    wm.kvm_pending_mouse_dx = 100;
    wm.forward_mouse_button(0x01, true);
    assert!(rx.try_recv().is_err(), "nothing may precede the pending ReleaseAll");

    wm.retry_pending_kvm_must_deliver();
    let mut got: Vec<String> = Vec::new();
    while let Ok(msg) = rx.try_recv() {
        match msg.command {
            input_forwarder::Command::ReleaseAll => got.push("release_all".to_string()),
            input_forwarder::Command::SendMouse { buttons, dx, dy, wheel } => {
                got.push(format!("mouse({:#04x},{},{},{})", buttons, dx, dy, wheel));
            }
            _ => got.push("other".to_string()),
        }
    }
    assert_eq!(
        got,
        vec!["release_all", "mouse(0x00,100,0,0)", "mouse(0x01,0,0,0)"],
        "pre-click motion (button up) must precede the press"
    );
    assert_eq!(wm.pending_button_len, 0);
    assert_eq!(wm.pre_click_motion, (0, 0));
    assert_eq!(wm.kvm_pending_mouse_dx, 0);
}

/// R5 (Neon SF-2): with the target marked unavailable, a click queues
/// nothing and sends nothing, and a wheel is not parked.
#[test]
fn test_unavailable_target_queues_no_button_or_wheel() {
    let (tx, rx) = crossbeam_channel::bounded(8);
    let mut wm = WindowManager::new(
        WindowConfig::default(),
        AppConfig::default(),
        device_manager::YuvColorRange::default(),
        0.0,
        1.0,
        1,
    );
    wire_ch9329(&mut wm, tx);
    wm.kvm_target_unavailable = true;

    wm.forward_mouse_button(0x01, true);
    wm.send_kvm_wheel(3);

    assert!(rx.try_recv().is_err(), "nothing is sent to an unavailable target");
    assert_eq!(wm.pending_button_len, 0, "no button report is queued");
    assert_eq!(wm.pending_wheel, 0, "no wheel is parked");
    assert_eq!(wm.pre_click_motion, (0, 0));
}

/// Scope C regression: when the channel disconnects mid-tick, every
/// pending mouse item (button queue, pre-click snapshot, deferred wheel)
/// is cleared — the invariant "nothing is pending when the target is
/// unavailable" holds. And send_kvm_wheel must not accumulate into
/// pending_wheel once the target is known to be gone.
#[test]
fn test_disconnect_clears_all_pending_mouse_state() {
    let (tx, rx) = crossbeam_channel::bounded(4);
    let mut wm = WindowManager::new(
        WindowConfig::default(),
        AppConfig::default(),
        device_manager::YuvColorRange::default(),
        0.0,
        1.0,
        1,
    );
    wire_ch9329(&mut wm, tx);

    // Arm every pending mouse item, then kill the channel.
    wm.enqueue_pending_button_mask();
    wm.pre_click_motion = (10, 20);
    wm.pending_wheel = 5;
    drop(rx);

    wm.retry_pending_kvm_must_deliver();

    assert!(wm.kvm_target_unavailable, "the disconnect is noticed");
    assert_eq!(wm.pending_button_len, 0, "the button queue is cleared");
    assert_eq!(wm.pre_click_motion, (0, 0), "the snapshot is cleared");
    assert_eq!(wm.pending_wheel, 0, "the deferred wheel is cleared");

    // send_kvm_wheel must not accumulate into a queue that will never
    // be delivered once the target is gone.
    wm.send_kvm_wheel(7);
    assert_eq!(wm.pending_wheel, 0, "no wheel accumulates for a gone target");
}

/// Fix #1 regression (second gate): a pending mouse button report must not
/// be retried ahead of a still-pending ReleaseAll. When the channel is
/// full the ReleaseAll retry fails and stays armed; the button report is
/// then held for a later tick rather than jumping the release.
#[test]
fn test_retry_pending_mouse_button_skipped_while_release_all_pending() {
    let cap = 4;
    let (tx, rx) = crossbeam_channel::bounded(cap);
    for _ in 0..cap {
        let sent = tx.try_send(input_forwarder::CH9329Message {
            id: 0,
            command: input_forwarder::Command::ReleaseKeys,
        });
        assert!(sent.is_ok(), "test setup: filling the channel should succeed");
    }
    let mut wm = WindowManager::new(
        WindowConfig::default(),
        AppConfig::default(),
        device_manager::YuvColorRange::default(),
        0.0,
        1.0,
        1,
    );
    wire_ch9329(&mut wm, tx);
    // No pending motion; both a ReleaseAll and a button report are armed.
    // The full channel makes the ReleaseAll retry fail, so it stays
    // pending and must gate the button report.
    wm.kvm_pending_mouse_dx = 0;
    wm.kvm_pending_mouse_dy = 0;
    wm.pending_release_all = true;
    wm.kvm_mouse_buttons = 0x01;
    wm.enqueue_pending_button_mask();

    wm.retry_pending_kvm_must_deliver();

    let mut saw_send_mouse = false;
    while let Ok(msg) = rx.try_recv() {
        if matches!(msg.command, input_forwarder::Command::SendMouse { .. }) {
            saw_send_mouse = true;
        }
    }
    assert!(
        !saw_send_mouse,
        "button report must not overtake a still-pending ReleaseAll"
    );
    assert!(wm.pending_release_all, "ReleaseAll stays armed while the channel is full");
    assert_eq!(wm.pending_button_len, 1, "button report stays armed");
}

/// Fix #2 regression: the trailing motion flush in the retry belongs to
/// the button-retry pipeline. While a ReleaseAll is still pending, and
/// when no button retry is armed at all, the retry must not send
/// coalesced motion — motion must never overtake the highest-priority
/// release.
#[test]
fn test_retry_sends_no_motion_while_release_all_pending() {
    // Phase 1: a FULL channel keeps the ReleaseAll pending; nothing —
    // not even best-effort motion — may go out.
    let cap = 4;
    let (tx, rx) = crossbeam_channel::bounded(cap);
    for _ in 0..cap {
        let sent = tx.try_send(input_forwarder::CH9329Message {
            id: 0,
            command: input_forwarder::Command::ReleaseKeys,
        });
        assert!(sent.is_ok(), "test setup: filling the channel should succeed");
    }
    let mut wm = WindowManager::new(
        WindowConfig::default(),
        AppConfig::default(),
        device_manager::YuvColorRange::default(),
        0.0,
        1.0,
        1,
    );
    wire_ch9329(&mut wm, tx);
    wm.pending_release_all = true;
    wm.kvm_pending_mouse_dx = 50;

    wm.retry_pending_kvm_must_deliver();

    // Only the filler may remain; no motion, and the ReleaseAll stays armed.
    let mut saw_other = false;
    while let Ok(msg) = rx.try_recv() {
        if !matches!(msg.command, input_forwarder::Command::ReleaseKeys) {
            saw_other = true;
        }
    }
    assert!(!saw_other, "no motion while the ReleaseAll is pending");
    assert!(
        wm.pending_release_all,
        "the ReleaseAll stays armed while the channel is full"
    );
    assert_eq!(wm.kvm_pending_mouse_dx, 50, "motion is untouched");

    // Phase 2: the filler is drained, so the ReleaseAll delivers this
    // tick FIRST, and only then does the leftover motion follow it.
    wm.retry_pending_kvm_must_deliver();

    let mut got = Vec::new();
    while let Ok(msg) = rx.try_recv() {
        got.push(msg.command);
    }
    assert!(
        matches!(got.first(), Some(input_forwarder::Command::ReleaseAll)),
        "the ReleaseAll must go out before any motion, got {:?}",
        got
    );
    assert!(!wm.pending_release_all, "the ReleaseAll delivered");
    assert!(
        got.iter().skip(1).any(|c| matches!(c, input_forwarder::Command::SendMouse { .. })),
        "leftover motion follows the delivered ReleaseAll, got {:?}",
        got
    );
}

/// Regression (R4 B1): a single large move leaves a >127 remainder that
/// only the per-tick flush drains. With no button retry armed and no
/// further mouse events, successive ticks must still deliver all of it.
#[test]
fn test_large_move_remainder_drains_without_new_events() {
    let (tx, rx) = crossbeam_channel::unbounded();
    let mut wm = WindowManager::new(
        WindowConfig::default(),
        AppConfig::default(),
        device_manager::YuvColorRange::default(),
        0.0,
        1.0,
        1,
    );
    wire_ch9329(&mut wm, tx);
    wm.kvm_pending_mouse_dx = 400;

    for _ in 0..8 {
        wm.retry_pending_kvm_must_deliver();
    }

    let mut total_dx: i32 = 0;
    while let Ok(msg) = rx.try_recv() {
        if let input_forwarder::Command::SendMouse { dx, .. } = msg.command {
            total_dx += dx as i32;
        }
    }
    assert_eq!(total_dx, 400, "the whole move reaches the target");
    assert_eq!(wm.kvm_pending_mouse_dx, 0, "nothing left pending");
}

/// Fix #3: while a button report is pending, a wheel event must NOT
/// overtake it — the wheel defers into pending_wheel and goes out only
/// after the button report is delivered, carrying the fresh delivered
/// mask. The held coalesced motion stays gated until then too.
#[test]
fn test_wheel_during_pending_button_delivered_after_button() {
    let (tx, rx) = crossbeam_channel::unbounded();
    let mut wm = WindowManager::new(
        WindowConfig::default(),
        AppConfig::default(),
        device_manager::YuvColorRange::default(),
        0.0,
        1.0,
        1,
    );
    wire_ch9329(&mut wm, tx);
    // The target holds L (0x01); the local mask is ahead (R also held,
    // report still pending).
    wm.kvm_delivered_buttons = 0x01;
    wm.kvm_mouse_buttons = 0x03;
    wm.enqueue_pending_button_mask();
    // Coalesced motion is pending; while the button report is pending
    // it must NOT be flushed ahead of the button.
    wm.kvm_pending_mouse_dx = 40;
    wm.kvm_pending_mouse_dy = 0;

    // Two wheel ticks during the pending button: deferred, nothing sent.
    wm.send_kvm_wheel(-2);
    wm.send_kvm_wheel(-2);
    assert_eq!(
        wm.pending_wheel,
        -4,
        "wheel clicks accumulate while the button report is pending"
    );
    let mut msgs = Vec::new();
    while let Ok(msg) = rx.try_recv() {
        msgs.push(msg);
    }
    assert_eq!(
        msgs.len(),
        0,
        "the wheel must not overtake the pending button report, got {} message(s)",
        msgs.len()
    );
    // The held motion stays accumulated for after the button delivery.
    assert_eq!(wm.kvm_pending_mouse_dx, 40);

    // The retry delivers the pending button report (latest mask), then
    // the deferred wheel (fresh delivered mask), then the held motion.
    wm.retry_pending_kvm_must_deliver();

    let mut got = Vec::new();
    while let Ok(msg) = rx.try_recv() {
        if let input_forwarder::Command::SendMouse { buttons, dx, dy, wheel } = msg.command {
            got.push((buttons, dx, dy, wheel));
        }
    }
    assert_eq!(
        got,
        vec![(0x03, 0, 0, 0), (0x03, 0, 0, -4), (0x03, 40, 0, 0)],
        "sequence must be button -> deferred wheel -> held motion"
    );
    assert_eq!(wm.pending_wheel, 0);
    assert_eq!(wm.pending_button_len, 0);
    assert_eq!(wm.kvm_delivered_buttons, 0x03);
}

#[test]
fn test_next_mouse_report() {
    // Rows: (name, pending dx, pending dy, expected report).
    let cases: &[(&str, i32, i32, Option<(i8, i8, i32, i32)>)] = &[
        ("zero returns None", 0, 0, None),
        ("small values pass through", 10, -20, Some((10, -20, 0, 0))),
        // 300 sends 127 now, carries 173 for the next flush.
        ("positive overflow 300", 300, 0, Some((127, 0, 173, 0))),
        // One past the boundary: sends 127, carries 1.
        ("just over positive boundary 128", 128, 0, Some((127, 0, 1, 0))),
        // -300 sends -127 now, carries -173 for the next flush (CH9329
        // relative deltas are symmetric: the floor is -127, not -128).
        ("negative overflow -300", 0, -300, Some((0, -127, 0, -173))),
        // One past the negative boundary: sends -127, carries -2.
        ("just under negative boundary -129", 0, -129, Some((0, -127, 0, -2))),
        // Both axes overflow independently.
        ("mixed axes", 200, -200, Some((127, -127, 73, -73))),
    ];
    for &(name, dx, dy, expect) in cases {
        assert_eq!(
            next_mouse_report(dx, dy),
            expect,
            "{}: next_mouse_report({}, {})",
            name, dx, dy
        );
    }
}

#[test]
fn test_flush_kvm_mouse_drains_large_pending_delta() {
    // Repeated flushes drain a large pending delta to zero in successive
    // clamped steps, without losing or doubling any part of it.
    let (tx, rx) = crossbeam_channel::bounded(64);
    let mut wm = WindowManager::new(
        WindowConfig::default(),
        AppConfig::default(),
        device_manager::YuvColorRange::default(),
        0.0,
        0.0,
        1,
    );
    wire_ch9329(&mut wm, tx);
    wm.kvm_pending_mouse_dx = 1000;
    wm.kvm_pending_mouse_dy = -1000;

    let mut sent_dx: i32 = 0;
    let mut sent_dy: i32 = 0;
    let mut steps = 0;
    while wm.kvm_pending_mouse_dx != 0 || wm.kvm_pending_mouse_dy != 0 {
        wm.flush_kvm_mouse(false);
        steps += 1;
        assert!(steps <= 100, "flush did not converge");
        // Drain the channel so the headroom gate stays open (the worker
        // consumes messages just as realistically).
        while let Ok(msg) = rx.try_recv() {
            if let input_forwarder::Command::SendMouse { dx, dy, .. } = msg.command {
                sent_dx += dx as i32;
                sent_dy += dy as i32;
            }
        }
    }
    // Pick up whatever the final flush left in the channel.
    while let Ok(msg) = rx.try_recv() {
        if let input_forwarder::Command::SendMouse { dx, dy, .. } = msg.command {
            sent_dx += dx as i32;
            sent_dy += dy as i32;
        }
    }

    assert_eq!(sent_dx, 1000);
    assert_eq!(sent_dy, -1000);
    // 1000 needs at least 8 clamped steps of 127; make sure the delta was
    // actually sent in steps rather than one report.
    assert!(steps >= 8, "expected multiple clamped steps, got {}", steps);
}

#[test]
fn test_mouse_send_allowed() {
    // Rows: (name, queued length, channel capacity, expected allowed).
    let cases: &[(&str, usize, usize, bool)] = &[
        // Capacity 1: half would be 0, which would block forever — the floor
        // of 1 lets an empty capacity-1 channel send.
        ("capacity 1 empty sends", 0, 1, true),
        ("capacity 1 full blocks", 1, 1, false),
        // Capacity 2: limit is max(1, 1) = 1 — only an empty channel sends.
        ("capacity 2 empty sends", 0, 2, true),
        ("capacity 2 one queued blocks", 1, 2, false),
        // Capacity 32: limit is 16 — send while less than half full.
        ("capacity 32 empty sends", 0, 32, true),
        ("capacity 32 15 queued sends", 15, 32, true),
        ("capacity 32 16 queued blocks", 16, 32, false),
        ("capacity 32 full blocks", 32, 32, false),
    ];
    for &(name, len, capacity, expect) in cases {
        assert_eq!(
            mouse_send_allowed(len, capacity),
            expect,
            "{}: mouse_send_allowed({}, {})",
            name, len, capacity
        );
    }
}

#[test]
fn test_reset_kvm_mouse_state_clears_everything() {
    let mut wm = WindowManager::new(
        WindowConfig::default(),
        AppConfig::default(),
        device_manager::YuvColorRange::default(),
        0.0,
        0.0,
        1,
    );
    wm.kvm_mouse_buttons = 0x07;
    wm.kvm_pending_mouse_dx = 123;
    wm.kvm_pending_mouse_dy = -456;
    wm.kvm_last_mouse_pos = Some((10, 20));
    wm.enqueue_pending_button_mask();
    wm.pre_click_motion = (45, -67);

    wm.reset_kvm_mouse_state();

    assert_eq!(wm.kvm_mouse_buttons, 0);
    assert_eq!(wm.kvm_pending_mouse_dx, 0);
    assert_eq!(wm.kvm_pending_mouse_dy, 0);
    assert_eq!(wm.kvm_last_mouse_pos, None);
    assert_eq!(wm.pending_button_len, 0);
    assert_eq!(wm.pre_click_motion, (0, 0));
}

#[test]
fn test_flush_kvm_mouse_skipped_when_target_unavailable() {
    // Once the target is marked unavailable, flush must not try_send:
    // pending deltas are left untouched for a later reset.
    let (tx, rx) = crossbeam_channel::bounded(4);
    let mut wm = WindowManager::new(
        WindowConfig::default(),
        AppConfig::default(),
        device_manager::YuvColorRange::default(),
        0.0,
        0.0,
        1,
    );
    wire_ch9329(&mut wm, tx);
    wm.kvm_target_unavailable = true;
    wm.kvm_pending_mouse_dx = 50;

    wm.flush_kvm_mouse(false);
    wm.flush_kvm_mouse(true); // force must not bypass the unavailable guard

    assert_eq!(wm.kvm_pending_mouse_dx, 50);
    assert!(rx.is_empty());
}

#[test]
fn test_apply_key_press_supersede_not_accepted_keeps_pending() {
    // The press never reached the chip (Full/Disconnected/skipped key):
    // the latched keyboard state is unchanged, so pending releases stay
    // valid and nothing becomes a mouse resend.
    assert_eq!(apply_key_press_supersede(false, true, true), (true, true, false));
    assert_eq!(apply_key_press_supersede(false, true, false), (true, false, false));
    assert_eq!(apply_key_press_supersede(false, false, true), (false, true, false));
    assert_eq!(apply_key_press_supersede(false, false, false), (false, false, false));
}

#[test]
fn test_apply_key_press_supersede_accepted_drops_stale_release() {
    // An accepted press REPLACED the chip's keyboard state: a pending
    // ReleaseKeys is stale (retrying it would release the key the user
    // is now holding) and must be dropped, with no mouse resend.
    assert_eq!(apply_key_press_supersede(true, false, true), (false, false, false));
    assert_eq!(apply_key_press_supersede(true, false, false), (false, false, false));
}

#[test]
fn test_apply_key_press_supersede_accepted_release_all_becomes_mouse_resend() {
    // An accepted press supersedes the pending ReleaseAll's keyboard
    // half, but its mouse-button release survives as a button-mask
    // resend so the target's mouse buttons are not left stuck down.
    assert_eq!(apply_key_press_supersede(true, true, false), (false, false, true));
    assert_eq!(apply_key_press_supersede(true, true, true), (false, false, true));
}

#[test]
fn test_flush_pending_key_releases_sends_and_clears() {
    let (tx, rx) = crossbeam_channel::unbounded();
    let mut wm = WindowManager::new(
        WindowConfig::default(),
        AppConfig::default(),
        device_manager::YuvColorRange::default(),
        0.0,
        0.0,
        1,
    );
    wire_ch9329(&mut wm, tx);
    wm.pending_release_all = true;
    wm.pending_key_release = true;

    wm.flush_pending_key_releases();

    assert!(!wm.pending_release_all);
    assert!(!wm.pending_key_release);
    // The target sees the old key state released before the new press
    // lands. ReleaseAll covers the keys: no ReleaseKeys follows it.
    let mut commands = Vec::new();
    while let Ok(msg) = rx.try_recv() {
        commands.push(msg.command);
    }
    assert_eq!(commands.len(), 1);
    assert!(matches!(commands[0], input_forwarder::Command::ReleaseAll));
}

/// Once everything is released, an older owed key release is settled too.
/// Sent later, it could let go of a key pressed since.
#[test]
fn a_delivered_release_all_settles_the_owed_key_release() {
    type Step = fn(&mut WindowManager);
    let rows: [(&str, bool, Step); 4] = [
        ("retry", true, |wm| wm.retry_pending_kvm_must_deliver()),
        ("before a key press", true, |wm| wm.flush_pending_key_releases()),
        ("control off", false, |wm| wm.toggle_to_passive()),
        ("focus lost", false, |wm| wm.release_everything("focus lost")),
    ];
    for (name, release_all_waits, step) in rows {
        let (mut wm, fake) = wm_with_fake_sink();
        wm.pending_release_all = release_all_waits;
        wm.pending_key_release = true;
        step(&mut wm);
        wm.retry_pending_kvm_must_deliver();
        let releases: Vec<Call> =
            fake.take().into_iter().filter(|c| matches!(c, Call::ReleaseAll | Call::ReleaseKeys)).collect();
        assert_eq!(releases, [Call::ReleaseAll], "{name}");
        assert!(!wm.pending_release_all && !wm.pending_key_release, "{name}");
    }
}

/// A refused ReleaseAll keeps both: nothing was released yet.
#[test]
fn a_refused_release_all_is_sent_later_and_then_settles_both() {
    let (mut wm, fake) = wm_with_fake_sink();
    wm.pending_key_release = true;
    fake.fail_next(SinkError::Full);
    wm.release_everything("focus lost");
    assert!(wm.pending_release_all && wm.pending_key_release);
    wm.retry_pending_kvm_must_deliver();
    assert!(!wm.pending_release_all && !wm.pending_key_release);
    assert_eq!(fake.take(), [Call::ReleaseAll, Call::ReleaseAll]);
}

#[test]
fn test_flush_pending_key_releases_full_leaves_flags_for_retry() {
    // Bounded channel filled: the flush must never block — on Full the
    // flag stays set and about_to_wait keeps retrying.
    let (tx, _rx) = crossbeam_channel::bounded(1);
    let filler = input_forwarder::CH9329Message {
        id: 0,
        command: input_forwarder::Command::ReleaseAll,
    };
    assert!(tx.try_send(filler).is_ok());

    let mut wm = WindowManager::new(
        WindowConfig::default(),
        AppConfig::default(),
        device_manager::YuvColorRange::default(),
        0.0,
        0.0,
        1,
    );
    wire_ch9329(&mut wm, tx);
    wm.pending_release_all = true;

    wm.flush_pending_key_releases();

    assert!(wm.pending_release_all);
}

#[test]
fn test_flush_pending_key_releases_disconnected_latches_unavailable() {
    let (tx, rx) = crossbeam_channel::unbounded();
    drop(rx);

    let mut wm = WindowManager::new(
        WindowConfig::default(),
        AppConfig::default(),
        device_manager::YuvColorRange::default(),
        0.0,
        0.0,
        1,
    );
    wire_ch9329(&mut wm, tx);
    wm.pending_release_all = true;
    wm.pending_key_release = true;

    wm.flush_pending_key_releases();

    assert!(wm.kvm_target_unavailable);
    assert!(!wm.pending_release_all);
    assert!(!wm.pending_key_release);
}

// Call-site routing: what WindowManager asks of its InputSink.

use crate::input_sink::fake::{Call, RecordingSink};
use crate::input_sink::KeyText;
use crate::kvm_gesture::{LetGo, QuitKey};
use crate::overlay::{FeedbackColor, HoldAction};
use crate::settings_panel::{ConfirmChoice, Section};
use pouncelot_config::KvmGesture;
use remote_input::InputRegistry;
use winit::event::MouseButton;
use winit::keyboard::KeyCode;

fn wm_with_fake_sink() -> (WindowManager, RecordingSink) {
    let fake = RecordingSink::default();
    let mut wm = WindowManager::new(
        WindowConfig::default(),
        AppConfig::default(),
        device_manager::YuvColorRange::default(),
        0.0,
        1.0,
        2,
    );
    // One recording sink behind both feeds, control on.
    wm.set_kvm_manager(KvmManager::with_sinks(vec![Box::new(fake.clone()), Box::new(fake.clone())]));
    set_kvm(&mut wm, true);
    (wm, fake)
}

fn report(buttons: u8, dx: i8, dy: i8, wheel: i8) -> Call {
    Call::MouseReport { buttons, dx, dy, wheel }
}

#[test]
fn sink_receives_key_down_and_up() {
    let (mut wm, fake) = wm_with_fake_sink();
    wm.forward_kvm_key_press(KeyCode::KeyA, KeyText::NoCharacter);
    wm.forward_kvm_key_release(KeyCode::KeyA);
    assert_eq!(
        fake.take(),
        vec![Call::KeyDown(KeyCode::KeyA, 0), Call::KeyUp(KeyCode::KeyA, 0)]
    );
}

#[test]
fn sink_full_on_key_up_is_retried_as_release_keys() {
    let (mut wm, fake) = wm_with_fake_sink();
    fake.fail_next(SinkError::Full);
    wm.forward_kvm_key_release(KeyCode::KeyA);
    assert!(wm.pending_key_release);
    wm.retry_pending_kvm_must_deliver();
    assert!(!wm.pending_key_release);
    assert_eq!(fake.take(), vec![Call::KeyUp(KeyCode::KeyA, 0), Call::ReleaseKeys]);
}

#[test]
fn sink_disconnect_on_key_up_latches_unavailable() {
    let (mut wm, fake) = wm_with_fake_sink();
    fake.fail_next(SinkError::Disconnected);
    wm.forward_kvm_key_release(KeyCode::KeyA);
    assert!(wm.kvm_target_unavailable);
    assert!(!wm.pending_key_release);
}

#[test]
fn sink_pending_releases_precede_key_down() {
    let (mut wm, fake) = wm_with_fake_sink();
    wm.pending_release_all = true;
    wm.pending_key_release = true;
    wm.forward_kvm_key_press(KeyCode::KeyB, KeyText::NoCharacter);
    assert_eq!(
        fake.take(),
        vec![Call::ReleaseAll, Call::KeyDown(KeyCode::KeyB, 0)]
    );
}

#[test]
fn sink_accepted_key_down_supersedes_pending_release_all() {
    let (mut wm, fake) = wm_with_fake_sink();
    wm.pending_release_all = true;
    fake.fail_next(SinkError::Full);
    wm.forward_kvm_key_press(KeyCode::KeyB, KeyText::NoCharacter);
    assert_eq!(fake.take(), vec![Call::ReleaseAll, Call::KeyDown(KeyCode::KeyB, 0)]);
    assert!(!wm.pending_release_all);
    assert_eq!(wm.pending_button_len, 1, "the mouse-button release survives as a resend");
}

#[test]
fn sink_refused_key_down_keeps_pending_release_all() {
    let (mut wm, fake) = wm_with_fake_sink();
    wm.pending_release_all = true;
    fake.fail_next(SinkError::Full); // the flush
    fake.fail_next(SinkError::Full); // the press
    wm.forward_kvm_key_press(KeyCode::KeyB, KeyText::NoCharacter);
    assert!(wm.pending_release_all);
    assert_eq!(wm.pending_button_len, 0);
}

#[test]
fn sink_disconnect_on_key_press_latches_unavailable() {
    // E09-REQ-13 (story 9.3): a press refused with `Disconnected`
    // means the channel is dead — the target latches unavailable.
    // A `Full` refusal does not latch: the channel exists, it is
    // just busy.
    let (mut wm, fake) = wm_with_fake_sink();
    fake.fail_next(SinkError::Disconnected);
    wm.forward_kvm_key_press(KeyCode::KeyA, KeyText::NoCharacter);
    assert!(wm.kvm_target_unavailable);

    let (mut wm, fake) = wm_with_fake_sink();
    fake.fail_next(SinkError::Full);
    wm.forward_kvm_key_press(KeyCode::KeyA, KeyText::NoCharacter);
    assert!(!wm.kvm_target_unavailable);
}

#[test]
fn accepted_press_from_a_state_preserving_sink_keeps_pending_releases() {
    // P5: the CH9329 rule — an accepted press supersedes a pending
    // release — must not fire for a sink whose presses do not replace
    // state (VNC): the pending release is still owed to the target,
    // so Ctrl stays held there until it is actually released.
    let (mut wm, fake) = wm_with_fake_sink();
    fake.set_press_replaces_state(false);
    wm.pending_release_all = true;
    fake.fail_next(SinkError::Full); // the pre-press flush of the release
    wm.forward_kvm_key_press(KeyCode::KeyB, KeyText::NoCharacter);
    assert!(
        wm.pending_release_all,
        "the pending release survives an accepted VNC press"
    );
    assert_eq!(wm.pending_button_len, 0);
    assert_eq!(
        fake.take(),
        vec![Call::ReleaseAll, Call::KeyDown(KeyCode::KeyB, 0)]
    );
}

#[test]
fn toggle_to_active_keeps_pending_releases_for_a_remote_sink() {
    // Story 9.3 review C7: toggle_to_active used to clear the pending
    // release flags unconditionally. For a VNC sink — whose presses do
    // not replace state — a release that was refused is still owed, so
    // the flags must survive re-activation; clearing them would leave the
    // key held on the remote.
    let (mut wm, fake) = wm_with_fake_sink();
    fake.set_press_replaces_state(false);
    wm.pending_release_all = true;
    wm.pending_key_release = true;
    wm.toggle_to_active();
    assert!(
        wm.pending_release_all,
        "the pending ReleaseAll survives re-activation for a VNC sink"
    );
    assert!(
        wm.pending_key_release,
        "the pending ReleaseKeys survives re-activation for a VNC sink"
    );
}

#[test]
fn toggle_to_active_clears_pending_releases_for_a_ch9329_sink() {
    // The CH9329 rule is unchanged: a press replaces state, so pending
    // releases from the previous Active session are stale and cleared.
    let (mut wm, fake) = wm_with_fake_sink();
    fake.set_press_replaces_state(true);
    wm.pending_release_all = true;
    wm.pending_key_release = true;
    wm.toggle_to_active();
    assert!(!wm.pending_release_all);
    assert!(!wm.pending_key_release);
}

#[test]
fn streaming_clears_the_latch_only_for_an_active_vnc_target() {
    // E09-REQ-13 / P7: a VNC feed reporting Streaming clears the input
    // latch and the per-connection mouse state; a GameStream feed does
    // not (its reconnect path has its own state machine).
    let vnc_device = pouncelot_config::ConfigDevice {
        name: "V".to_string(),
        id: None,
        enabled: true,
        auto_control: false,
        by_id: String::new(),
        video_node: None,
        yuv_color_range: device_manager::YuvColorRange::default(),
        yuv_color_matrix: Default::default(),
        brightness_offset: None,
        contrast: None,
        preferred_format: None,
        target_resolution: None,
        target_fps: None,
        audio_enabled: None,
        audio_input_device: None,
        controls: None,
        kvm: Some(pouncelot_config::KvmConfig {
            enabled: true,
            ..Default::default()
        }),
        gamestream: None,
        vnc: Some(pouncelot_config::VncConfig {
            host: "h".to_string(),
            port: 5900,
            ..Default::default()
        }),
        spice: None,
        rdp: None,
        unknown: Default::default(),
    };
    let mut gs_device = vnc_device.clone();
    gs_device.vnc = None;
    gs_device.gamestream = Some(pouncelot_config::GameStreamConfig::default());

    // VNC: Streaming clears the latch and the mouse state — but only
    // when the active VNC sink is online (story 9.3 review C8).
    let key = vnc_device
        .input_slot_key()
        .expect("the VNC device has a source key");
    let registry = Arc::new(InputRegistry::new());
    let mut manager = KvmManager::new(&[vnc_device], Arc::clone(&registry));
    manager.switch_target(0).expect("the only target is valid");
    // Bring the VNC slot online so the C8 gate sees a live channel.
    let slot = registry.slot_for(&key);
    let gen = slot.begin_connection();
    slot.go_online(gen).expect("the slot goes online");
    let mut wm = WindowManager::new(
        WindowConfig::default(),
        AppConfig::default(),
        device_manager::YuvColorRange::default(),
        0.0,
        0.0,
        1,
    );
    wm.set_kvm_manager(manager);
    wm.kvm_target_unavailable = true;
    wm.pending_release_all = true;
    wm.pending_key_release = true;
    wm.kvm_last_mouse_pos = Some((10, 20));
    wm.set_network_status(Some(super::NetworkFeedStatus::Streaming));
    assert!(!wm.kvm_target_unavailable);
    assert!(!wm.pending_release_all);
    assert!(!wm.pending_key_release);
    assert_eq!(wm.kvm_last_mouse_pos, None);

    // GameStream: Streaming leaves the latch alone.
    let mut manager = KvmManager::new(&[gs_device], Arc::new(InputRegistry::new()));
    manager.switch_target(0).expect("the only target is valid");
    let mut wm = WindowManager::new(
        WindowConfig::default(),
        AppConfig::default(),
        device_manager::YuvColorRange::default(),
        0.0,
        0.0,
        1,
    );
    wm.set_kvm_manager(manager);
    wm.kvm_target_unavailable = true;
    wm.set_network_status(Some(super::NetworkFeedStatus::Streaming));
    assert!(
        wm.kvm_target_unavailable,
        "the GameStream reconnect path owns its own state"
    );
}

#[test]
fn streaming_keeps_the_latch_when_the_active_remote_sink_is_offline() {
    // Story 9.3 review C8: a SetNetworkStatus carries no source, so a
    // Streaming queued while VNC feed A was active can land after the
    // user switched to feed B — while B is still connecting. The active
    // VNC sink has no live input channel yet (queue_load answers None),
    // so that Streaming is stale and B's owed releases must survive.
    let vnc_device = pouncelot_config::ConfigDevice {
        name: "V".to_string(),
        id: None,
        enabled: true,
        auto_control: false,
        by_id: String::new(),
        video_node: None,
        yuv_color_range: device_manager::YuvColorRange::default(),
        yuv_color_matrix: Default::default(),
        brightness_offset: None,
        contrast: None,
        preferred_format: None,
        target_resolution: None,
        target_fps: None,
        audio_enabled: None,
        audio_input_device: None,
        controls: None,
        kvm: Some(pouncelot_config::KvmConfig {
            enabled: true,
            ..Default::default()
        }),
        gamestream: None,
        vnc: Some(pouncelot_config::VncConfig {
            host: "h".to_string(),
            port: 5900,
            ..Default::default()
        }),
        spice: None,
        rdp: None,
        unknown: Default::default(),
    };

    let mut manager = KvmManager::new(&[vnc_device], Arc::new(InputRegistry::new()));
    manager.switch_target(0).expect("the only target is valid");
    // The slot stays offline — no begin_connection/go_online — so the
    // VNC source is still connecting and its sink has no live channel.
    let mut wm = WindowManager::new(
        WindowConfig::default(),
        AppConfig::default(),
        device_manager::YuvColorRange::default(),
        0.0,
        0.0,
        1,
    );
    wm.set_kvm_manager(manager);
    wm.kvm_target_unavailable = true;
    wm.pending_release_all = true;
    wm.pending_key_release = true;
    wm.kvm_last_mouse_pos = Some((10, 20));
    wm.set_network_status(Some(super::NetworkFeedStatus::Streaming));
    assert!(
        wm.kvm_target_unavailable,
        "a stale Streaming must not clear the latch while the VNC sink is offline"
    );
    assert!(wm.pending_release_all, "the owed ReleaseAll survives");
    assert!(wm.pending_key_release, "the owed key release survives");
    assert_eq!(
        wm.kvm_last_mouse_pos,
        Some((10, 20)),
        "the per-connection mouse state survives"
    );
}

#[test]
fn wheel_steps_accumulates_whole_lines() {
    // Each row is one scenario: a sequence of `units` calls and the
    // wheel units each must return; the fraction carries between the
    // calls of a row. (Five 0.2 calls would be a float-rounding trap
    // — they sum to 0.9999999999999999 — so the accumulation case
    // uses 0.25 four times.)
    let scenarios: &[&[(f64, i8)]] = &[
        // One touchpad step (15 px) is one wheel line = 4 units.
        &[(1.0, 4)],
        // Fractions wait until four of them make a line.
        &[(0.25, 0), (0.25, 0), (0.25, 0), (0.25, 4)],
        // A direction reversal drops the leftover fraction.
        &[(0.75, 0), (-0.5, 0), (-0.5, -4)],
        // More than ten lines in one event: the excess is dropped.
        &[(100.0, 40), (0.0, 0)],
        // Non-finite input is ignored.
        &[(f64::NAN, 0)],
    ];
    for scenario in scenarios {
        let mut steps = WheelSteps::default();
        for &(lines, expected) in *scenario {
            assert_eq!(steps.units(lines), expected, "units({})", lines);
        }
    }
}

#[test]
fn kvm_wheel_value_scales_driver_targets_in_whole_lines() {
    // VNC and SPICE targets turn every 4 wheel units into a guest
    // notch, so a touchpad's 15 px step (one line) must not become
    // 60 units — and the fraction must accumulate, not vanish.
    let vnc_device = pouncelot_config::ConfigDevice {
        name: "V".to_string(),
        id: None,
        enabled: true,
        auto_control: false,
        by_id: String::new(),
        video_node: None,
        yuv_color_range: device_manager::YuvColorRange::default(),
        yuv_color_matrix: Default::default(),
        brightness_offset: None,
        contrast: None,
        preferred_format: None,
        target_resolution: None,
        target_fps: None,
        audio_enabled: None,
        audio_input_device: None,
        controls: None,
        kvm: Some(pouncelot_config::KvmConfig {
            enabled: true,
            ..Default::default()
        }),
        gamestream: None,
        vnc: Some(pouncelot_config::VncConfig {
            host: "h".to_string(),
            port: 5900,
            ..Default::default()
        }),
        spice: None,
        rdp: None,
        unknown: Default::default(),
    };
    let mut spice_device = vnc_device.clone();
    spice_device.vnc = None;
    spice_device.spice = Some(pouncelot_config::SpiceConfig {
        host: "h".to_string(),
        ..Default::default()
    });

    let mut manager =
        KvmManager::new(&[vnc_device, spice_device], Arc::new(InputRegistry::new()));
    manager.switch_target(0).expect("the VNC target is valid");
    let mut wm = WindowManager::new(
        WindowConfig::default(),
        AppConfig::default(),
        device_manager::YuvColorRange::default(),
        0.0,
        0.0,
        1,
    );
    wm.set_kvm_manager(manager);

    // One touchpad step (15 px at scale 1) is one line = 4 units.
    let step = winit::event::MouseScrollDelta::PixelDelta(
        winit::dpi::PhysicalPosition::new(0.0, 15.0),
    );
    assert_eq!(wm.kvm_wheel_value(&step, 1.0), 4);
    // A 3 px nudge is a fraction: it waits for the next event.
    let nudge = winit::event::MouseScrollDelta::PixelDelta(
        winit::dpi::PhysicalPosition::new(0.0, 3.0),
    );
    assert_eq!(wm.kvm_wheel_value(&nudge, 1.0), 0);
    // 12 px complete the line (3 + 12 = 15 px).
    let rest = winit::event::MouseScrollDelta::PixelDelta(
        winit::dpi::PhysicalPosition::new(0.0, 12.0),
    );
    assert_eq!(wm.kvm_wheel_value(&rest, 1.0), 4);
    // A line delta of 1 is one line = 4 units.
    let line = winit::event::MouseScrollDelta::LineDelta(0.0, 1.0);
    assert_eq!(wm.kvm_wheel_value(&line, 1.0), 4);

    // The SPICE target on feed 1 accumulates the same way.
    wm.kvm_manager
        .as_mut()
        .expect("the manager is set")
        .switch_target(1)
        .expect("the SPICE target is valid");
    assert_eq!(wm.kvm_wheel_value(&step, 1.0), 4);

    // A leftover fraction dies with the connection.
    assert_eq!(wm.kvm_wheel_value(&nudge, 1.0), 0);
    wm.reset_kvm_mouse_state();
    let rest = winit::event::MouseScrollDelta::PixelDelta(
        winit::dpi::PhysicalPosition::new(0.0, 14.0),
    );
    assert_eq!(wm.kvm_wheel_value(&rest, 1.0), 0);
}

#[test]
fn kvm_wheel_value_keeps_the_capture_card_formulas() {
    // A capture card target (no VNC/SPICE driver) must keep the legacy
    // per-event scaling byte for byte.
    let card = pouncelot_config::ConfigDevice {
        name: "C".to_string(),
        id: None,
        enabled: true,
        auto_control: false,
        by_id: String::new(),
        video_node: None,
        yuv_color_range: device_manager::YuvColorRange::default(),
        yuv_color_matrix: Default::default(),
        brightness_offset: None,
        contrast: None,
        preferred_format: None,
        target_resolution: None,
        target_fps: None,
        audio_enabled: None,
        audio_input_device: None,
        controls: None,
        kvm: None,
        gamestream: None,
        vnc: None,
        spice: None,
        rdp: None,
        unknown: Default::default(),
    };
    let mut manager = KvmManager::new(&[card], Arc::new(InputRegistry::new()));
    manager.switch_target(0).expect("the only target is valid");
    let mut wm = WindowManager::new(
        WindowConfig::default(),
        AppConfig::default(),
        device_manager::YuvColorRange::default(),
        0.0,
        0.0,
        1,
    );
    wm.set_kvm_manager(manager);

    // PixelDelta 15 → 15 * 4 = 60, LineDelta 1 → 1 * 4 = 4.
    let step = winit::event::MouseScrollDelta::PixelDelta(
        winit::dpi::PhysicalPosition::new(0.0, 15.0),
    );
    assert_eq!(wm.kvm_wheel_value(&step, 1.0), 60);
    let line = winit::event::MouseScrollDelta::LineDelta(0.0, 1.0);
    assert_eq!(wm.kvm_wheel_value(&line, 1.0), 4);
}

#[test]
fn sink_receives_mouse_move_in_clamped_steps() {
    let (mut wm, fake) = wm_with_fake_sink();
    wm.kvm_delivered_buttons = 0x02;
    wm.kvm_mouse_buttons = 0x02;
    wm.kvm_pending_mouse_dx = 200;
    wm.kvm_pending_mouse_dy = -30;
    wm.flush_kvm_mouse(false);
    wm.flush_kvm_mouse(false);
    assert_eq!(fake.take(), vec![report(0x02, 127, -30, 0), report(0x02, 73, 0, 0)]);
}

#[test]
fn sink_receives_click_after_pending_motion() {
    let (mut wm, fake) = wm_with_fake_sink();
    wm.kvm_pending_mouse_dx = 10;
    wm.forward_mouse_button(0x01, true);
    wm.forward_mouse_button(0x01, false);
    assert_eq!(
        fake.take(),
        vec![report(0, 10, 0, 0), report(0x01, 0, 0, 0), report(0, 0, 0, 0)]
    );
}

#[test]
fn sink_full_on_click_replays_press_then_release() {
    let (mut wm, fake) = wm_with_fake_sink();
    fake.fail_next(SinkError::Full);
    wm.forward_mouse_button(0x01, true);
    wm.forward_mouse_button(0x01, false);
    assert_eq!(fake.take(), vec![report(0x01, 0, 0, 0)]);
    assert_eq!(wm.pending_button_len, 2);
    wm.retry_pending_kvm_must_deliver();
    assert_eq!(fake.take(), vec![report(0x01, 0, 0, 0), report(0, 0, 0, 0)]);
    assert_eq!(wm.pending_button_len, 0);
}

#[test]
fn sink_receives_scroll_with_delivered_mask() {
    let (mut wm, fake) = wm_with_fake_sink();
    wm.kvm_delivered_buttons = 0x04;
    wm.kvm_mouse_buttons = 0x04;
    wm.send_kvm_wheel(-4);
    assert_eq!(fake.take(), vec![report(0x04, 0, 0, -4)]);
}

#[test]
fn sink_receives_release_all_on_toggle_to_passive() {
    let (mut wm, fake) = wm_with_fake_sink();
    wm.set_kvm_state(KvmState::Passive);
    assert_eq!(fake.take(), vec![Call::SetForwarding(false), Call::ReleaseAll]);
    wm.set_kvm_state(KvmState::Active);
    assert_eq!(fake.take(), vec![Call::SetForwarding(true)]);
}

#[test]
fn sink_full_on_toggle_to_passive_is_retried_in_order() {
    let (mut wm, fake) = wm_with_fake_sink();
    fake.fail_next(SinkError::Full);
    fake.fail_next(SinkError::Full);
    wm.set_kvm_state(KvmState::Passive);
    fake.take();
    assert_eq!(wm.pending_toggle_forward, Some(false));
    assert!(wm.pending_release_all);
    wm.retry_pending_kvm_must_deliver();
    assert_eq!(fake.take(), vec![Call::SetForwarding(false), Call::ReleaseAll]);
    assert_eq!(wm.pending_toggle_forward, None);
    assert!(!wm.pending_release_all);
}

#[test]
fn sink_of_old_target_gets_release_all_retry_after_feed_switch() {
    let (old, new) = (RecordingSink::default(), RecordingSink::default());
    let (mut wm, _) = wm_with_fake_sink();
    let mut manager =
        KvmManager::with_sinks(vec![Box::new(old.clone()), Box::new(new.clone())]);
    manager.set_active_kvm_state(KvmState::Active);
    wm.set_kvm_manager(manager);

    old.fail_next(SinkError::Full);
    wm.switch_feed(2);
    assert_eq!(old.take(), vec![Call::ReleaseAll]);
    assert_eq!(wm.pending_old_target_releases.len(), 1);

    wm.retry_pending_kvm_must_deliver();
    assert_eq!(old.take(), vec![Call::ReleaseAll]);
    assert!(wm.pending_old_target_releases.is_empty());
    assert_eq!(new.take(), vec![], "nothing is sent to the new target");
}

// Ticket 10 review: when the capture thread rejects a switch (Busy / open
// failure) it reports the feed it is actually still on via
// SwitchRejected. The window must restore its feed-dependent state
// through the same code path a normal switch uses — and must NOT command
// the capture thread again (the desync made F2 show the wrong row and the
// claims worker mark our own streaming card as claimed elsewhere).
#[test]
fn rejected_switch_restores_the_window_to_the_running_feed() {
    let (old, new) = (RecordingSink::default(), RecordingSink::default());
    let (mut wm, _) = wm_with_fake_sink();
    let mut manager =
        KvmManager::with_sinks(vec![Box::new(old.clone()), Box::new(new.clone())]);
    manager.set_active_kvm_state(KvmState::Active);
    wm.set_kvm_manager(manager);
    wm.set_app_config(two_source_config());
    wm.set_device_names(vec!["A".into(), "B".into()]);
    let (tx, rx) = crossbeam::channel::unbounded();
    wm.set_feed_switch_tx(tx);

    // The user switches to feed 2 (device index 1): the window moves
    // there, KVM follows, and the capture thread is commanded.
    wm.switch_feed(2);
    assert_eq!(wm.active_feed(), 1);
    assert_eq!(wm.device_name, "B");
    assert_eq!(wm.kvm_manager.as_ref().unwrap().active_feed(), Some(1));
    match rx.try_recv() {
        Ok(crate::live_apply::CaptureCommand::Switch { feed: 1, .. }) => {}
        other => panic!("expected Switch {{ feed: 1, .. }}, got {other:?}"),
    }

    // The capture thread rejects (the claimed feed is busy) and reports
    // the feed it is still on: the window restores that feed — and sends
    // no further command to the capture thread.
    wm.on_switch_rejected(0, wm.switch_seq, wm.capture_epoch);
    assert_eq!(wm.active_feed(), 0, "restored to the running feed");
    assert_eq!(wm.device_name, "A");
    assert_eq!(
        wm.kvm_manager.as_ref().unwrap().active_feed(),
        Some(0),
        "the KVM target is restored"
    );
    match rx.try_recv() {
        Err(_) => {}
        other => panic!("a rejected switch must not send another command, got {other:?}"),
    }

    // No-ops: the feed the window is already on, and unknown indices.
    wm.on_switch_rejected(0, wm.switch_seq, wm.capture_epoch);
    assert_eq!(wm.active_feed(), 0);
    wm.on_switch_rejected(9, wm.switch_seq, wm.capture_epoch);
    assert_eq!(wm.active_feed(), 0, "unknown indices are ignored");
    assert!(matches!(rx.try_recv(), Err(_)));
}

// Review fix: a late SwitchRejected must not revert a LATER successful
// switch. The window moves A → B → C; the rejection of B arrives after
// C succeeded and carries B's seq: stale, ignored, the window stays on
// C. A rejection stamped with the latest seq is still honoured.
#[test]
fn stale_switch_rejected_after_a_newer_switch_is_ignored() {
    let (mut wm, _sink) = wm_with_fake_sink();
    set_kvm(&mut wm, false);
    let mut cfg = two_source_config();
    cfg.devices
        .push(pouncelot_config::ConfigDevice::with_defaults("C", "/dev/v4l/by-id/c"));
    // Seed the two-source baseline, then apply the three-source list:
    // `device_count` only follows `apply_sources`.
    wm.set_app_config(two_source_config());
    wm.apply_saved_config(&cfg);
    assert_eq!(wm.device_count, 3);
    wm.set_device_names(vec!["A".into(), "B".into(), "C".into()]);
    let (tx, _rx) = crossbeam::channel::unbounded();
    wm.set_feed_switch_tx(tx);

    wm.switch_feed(2); // B
    let rejected_seq = wm.switch_seq;
    wm.switch_feed(3); // C — the window moves on; B's switch is stale now
    assert_eq!(wm.active_feed(), 2);

    // B's rejection arrives late: stale seq, ignored.
    assert!(
        !wm.on_switch_rejected(1, rejected_seq, wm.capture_epoch),
        "a rejection of a superseded switch must be ignored"
    );
    assert_eq!(wm.active_feed(), 2, "a stale rejection must not move the window back");

    // A rejection stamped with the latest seq is honoured: restore B.
    assert!(wm.on_switch_rejected(1, wm.switch_seq, wm.capture_epoch));
    assert_eq!(wm.active_feed(), 1);
}

// Review fix: a SwitchRejected stamped with a source-list epoch older
// than the window's current one is stale (an ApplySources superseded
// the switch): ignored even when the seq matches.
#[test]
fn switch_rejected_with_a_pre_apply_epoch_is_ignored() {
    let (mut wm, _sink) = wm_with_fake_sink();
    set_kvm(&mut wm, false);
    wm.set_app_config(two_source_config());
    wm.set_device_names(vec!["A".into(), "B".into()]);
    let (tx, _rx) = crossbeam::channel::unbounded();
    wm.set_feed_switch_tx(tx);

    wm.switch_feed(2); // B (index 1); the capture thread would report epoch 0
    let epoch_before_apply = wm.capture_epoch;
    // A save that reorders the sources moves the window to a new epoch.
    wm.apply_saved_config(&saved_with(|c| c.devices.reverse()));
    let epoch_after_apply = wm.capture_epoch;
    assert!(epoch_after_apply > epoch_before_apply, "the apply moved the epoch");
    // The reversed list keeps feed B, now at index 0.
    assert_eq!(wm.active_feed(), 0);

    // A rejection stamped with the pre-apply epoch: stale, ignored.
    assert!(
        !wm.on_switch_rejected(1, wm.switch_seq, epoch_before_apply),
        "a pre-apply rejection must be ignored"
    );
    assert_eq!(wm.active_feed(), 0, "a stale-epoch rejection must not move the window");

    // The same rejection with the current epoch: honoured.
    assert!(wm.on_switch_rejected(1, wm.switch_seq, epoch_after_apply));
    assert_eq!(wm.active_feed(), 1);
}

// Story 5.5: keyboard picks in the apps list reach the capture thread.
#[test]
fn apps_list_pick_sends_the_title_and_closes_the_list() {
    use crate::app_menu::AppMenuItem;
    use crate::feed_menu::{ListAction, ListKind};

    let (mut wm, _sink) = wm_with_fake_sink();
    let (tx, rx) = crossbeam::channel::unbounded();
    wm.set_app_switch_tx(tx);
    let apps = ["Desktop", "Steam"]
        .iter()
        .enumerate()
        .map(|(i, t)| AppMenuItem { app_id: i as u32, title: t.to_string() })
        .collect();
    wm.set_app_list(true, apps, Some("Desktop".to_string()));

    // Opens on the streamed app; picking it only closes the list.
    assert!(wm.apply_list_action(ListAction::Open(ListKind::Apps)));
    assert!(wm.list_open());
    assert!(wm.apply_list_action(ListAction::Pick));
    assert!(!wm.list_open());
    assert!(rx.try_recv().is_err());

    // Another app is sent to the capture thread.
    assert!(wm.apply_list_action(ListAction::Open(ListKind::Apps)));
    assert!(wm.apply_list_action(ListAction::Move(1)));
    assert!(wm.apply_list_action(ListAction::Pick));
    assert!(!wm.list_open());
    assert_eq!(rx.try_recv().ok().as_deref(), Some("Steam"));
}

// Story 5.5: a feed pick goes through the event loop proxy; without one
// it is logged and dropped, and nothing switches behind the proxy's back.
#[test]
fn feeds_list_pick_without_a_proxy_closes_without_switching() {
    use crate::feed_menu::{FeedInfo, FeedKind, ListAction, ListKind};

    let (mut wm, _sink) = wm_with_fake_sink();
    let feeds = ["A", "B"]
        .iter()
        .map(|n| FeedInfo { name: n.to_string(), kind: FeedKind::Capture })
        .collect();
    let (tx, rx) = crossbeam::channel::unbounded();
    wm.set_feeds(feeds, tx, rx);
    let before = wm.active_feed();

    assert!(wm.apply_list_action(ListAction::Open(ListKind::Feeds)));
    assert!(wm.apply_list_action(ListAction::Move(1)));
    assert!(wm.apply_list_action(ListAction::Pick));
    assert!(!wm.list_open());
    assert_eq!(wm.active_feed(), before);
}

// Ticket 11: Shift+Enter / the row button opens the selected source in
// a new window: the list closes, the spawner runs with the feed's name,
// and the overlay shows the transient notice. The active row offers
// nothing — attempting it there does nothing and the list stays open.
#[test]
fn pick_new_window_row_opens_the_feed_in_a_new_window() {
    use crate::feed_menu::{FeedInfo, FeedKind, ListAction, ListKind};
    use std::sync::{Arc, Mutex};

    let (mut wm, _sink) = wm_with_fake_sink();
    let feeds = ["A", "B"]
        .iter()
        .map(|n| FeedInfo { name: n.to_string(), kind: FeedKind::Capture })
        .collect();
    let (tx, rx) = crossbeam::channel::unbounded();
    wm.set_feeds(feeds, tx, rx);
    let spawned: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    {
        let spawned = spawned.clone();
        wm.new_window_spawner = Some(Box::new(move |name: &str| {
            spawned.lock().expect("spawner lock").push(name.to_string())
        }));
    }
    wm.overlay = Some(crate::overlay::Overlay::default());

    // The list opens on the active row (A); the second row (B) opens in
    // a new window.
    assert!(wm.apply_list_action(ListAction::Open(ListKind::Feeds)));
    assert!(wm.apply_list_action(ListAction::Move(1)));
    assert!(wm.apply_list_action(ListAction::PickNewWindow));
    assert!(!wm.list_open());
    assert_eq!(*spawned.lock().expect("spawner lock"), vec!["B".to_string()]);
    assert_eq!(
        wm.overlay.as_ref().and_then(|o| o.notice()),
        Some("Opening B in a new window")
    );

    // The active row (A) offers no new window: attempting it there does
    // nothing — no spawn, and the list stays open.
    assert!(wm.apply_list_action(ListAction::Open(ListKind::Feeds)));
    assert!(wm.apply_list_action(ListAction::PickNewWindow));
    assert!(wm.list_open());
    assert_eq!(spawned.lock().expect("spawner lock").len(), 1);
}

// Ticket 11: a copy started with --source has no StateSaver — its feed
// switches are not remembered, so the spawner's remembered feed survives.
#[test]
fn a_window_without_a_state_saver_forgets_feed_switches() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let state = dir.path().join("state.yaml");
    // With a saver (the normal copy), a switch is remembered.
    let mut wm = wm_with_devices(3);
    wm.set_state_saver(crate::state_saver::StateSaver::new(
        state.to_string_lossy().into_owned(),
    ));
    wm.switch_feed(2); // feed number 2 -> device index 1
    drop(wm);
    assert_eq!(device_manager::load_state(&state.to_string_lossy()), Some(1));
    // The --source copy never installs one: switching must not touch
    // the remembered feed on disk.
    let mut wm = wm_with_devices(3);
    wm.switch_feed(3); // feed number 3 -> device index 2
    drop(wm);
    assert_eq!(
        device_manager::load_state(&state.to_string_lossy()),
        Some(1),
        "a --source copy must not overwrite the remembered feed"
    );
}

// Story 5.5: losing the app list closes the apps list but not the feeds list.
#[test]
fn losing_the_app_list_closes_only_the_apps_list() {
    use crate::app_menu::AppMenuItem;
    use crate::feed_menu::{ListAction, ListKind};

    let (mut wm, _sink) = wm_with_fake_sink();
    let apps = vec![AppMenuItem { app_id: 1, title: "Desktop".to_string() }];
    wm.set_app_list(true, apps, None);
    wm.apply_list_action(ListAction::Open(ListKind::Apps));
    wm.set_app_list(false, Vec::new(), None);
    assert!(!wm.list_open());

    wm.apply_list_action(ListAction::Open(ListKind::Feeds));
    wm.set_app_list(false, Vec::new(), None);
    assert!(wm.list_open());

    assert!(!wm.apply_list_action(ListAction::NotHandled));
}

// The open list's rows are cached: a frame with no input change must not
// rebuild them, and every input the rows depend on must invalidate.
#[test]
fn list_sections_cache_rebuilds_only_when_an_input_changes() {
    use crate::app_menu::AppMenuItem;
    use crate::feed_menu::{FeedInfo, FeedKind, FeedStatusEvent, ListAction, ListKind};

    let (mut wm, _sink) = wm_with_fake_sink();
    let apps = ["Desktop", "Steam"]
        .iter()
        .enumerate()
        .map(|(i, t)| AppMenuItem { app_id: i as u32, title: t.to_string() })
        .collect::<Vec<_>>();
    wm.set_app_list(true, apps, Some("Desktop".to_string()));
    assert!(wm.apply_list_action(ListAction::Open(ListKind::Apps)));
    // Opening built the cache; the flag is clear again.
    assert!(!wm.list_sections_dirty);
    assert_eq!(wm.list_sections_cache.len(), 1);
    assert_eq!(wm.list_sections_cache[0].rows.len(), 2);

    // A frame with no input change: the cache must not be rebuilt —
    // same allocation, no fresh Vec.
    let ptr_before = wm.list_sections_cache.as_ptr();
    wm.refresh_list_sections();
    assert_eq!(wm.list_sections_cache.as_ptr(), ptr_before, "a clean cache must not be rebuilt");

    // An app list update invalidates; the next refresh picks up the rows.
    wm.set_app_list(
        true,
        vec![
            AppMenuItem { app_id: 1, title: "Desktop".to_string() },
            AppMenuItem { app_id: 2, title: "Steam".to_string() },
            AppMenuItem { app_id: 3, title: "Browser".to_string() },
        ],
        None,
    );
    assert!(wm.list_sections_dirty);
    wm.refresh_list_sections();
    assert!(!wm.list_sections_dirty);
    assert_eq!(wm.list_sections_cache[0].rows.len(), 3, "cache must reflect the new app list");

    // Feed table changes: handing over new feeds invalidates; a presence
    // event drained from the probe channel invalidates; an empty drain
    // does not.
    let (tx, rx) = crossbeam::channel::unbounded();
    wm.set_feeds(
        vec![FeedInfo { name: "A".to_string(), kind: FeedKind::Capture }],
        tx.clone(),
        rx,
    );
    assert!(wm.list_sections_dirty);
    wm.refresh_list_sections();
    wm.apply_feed_status_updates();
    assert!(!wm.list_sections_dirty, "an empty drain must not invalidate the cache");
    tx.send(FeedStatusEvent::Presence { name: "A".to_string(), present: true })
        .expect("status channel open");
    wm.apply_feed_status_updates();
    assert!(wm.list_sections_dirty, "a queued presence event must invalidate the cache");
}

#[test]
fn shortcut_inhibit_follows_kvm_state_focus_feed_switch_and_shutdown() {
    use crate::shortcut_inhibit::tests::{Call as Inhibit, FakeBackend};

    let fake = FakeBackend::default();
    let (mut wm, _sink) = wm_with_fake_sink();
    wm.set_kvm_manager(KvmManager::with_sinks(vec![
        Box::new(RecordingSink::default()),
        Box::new(RecordingSink::default()),
    ]));
    wm.shortcut_inhibit.attach_backend(fake.boxed());

    // KVM on while unfocused: nothing held until focus arrives.
    wm.set_focused(false);
    wm.set_kvm_state(KvmState::Active);
    assert_eq!(fake.take(), vec![]);
    wm.set_focused(true);
    assert_eq!(fake.take(), vec![Inhibit::Acquire]);
    wm.set_focused(true);
    assert_eq!(fake.take(), vec![]);

    // Focus loss and regain.
    wm.set_focused(false);
    assert_eq!(fake.take(), vec![Inhibit::Release]);
    wm.set_focused(true);
    assert_eq!(fake.take(), vec![Inhibit::Acquire]);

    // KVM off and on.
    wm.set_kvm_state(KvmState::Passive);
    assert_eq!(fake.take(), vec![Inhibit::Release]);
    wm.set_kvm_state(KvmState::Active);
    assert_eq!(fake.take(), vec![Inhibit::Acquire]);

    // Feed switch from the Active target to a Passive one.
    wm.switch_feed(2);
    assert!(!wm.kvm_active());
    assert_eq!(fake.take(), vec![Inhibit::Release]);

    // Exit while held.
    wm.set_kvm_state(KvmState::Active);
    assert_eq!(fake.take(), vec![Inhibit::Acquire]);
    wm.shortcut_inhibit.shutdown();
    assert_eq!(fake.take(), vec![Inhibit::Release, Inhibit::Dropped]);
    wm.set_focused(false);
    wm.set_focused(true);
    assert_eq!(fake.take(), vec![]);
}

#[test]
fn overlay_redraw_due_table() {
    // Every redraw path goes through the one pure helper: all of them are
    // throttled to one redraw per 15 ms, and an idle overlay never fires.
    // Rows: (name, live, was_live, generation_changed, since, expected).
    let rows = [
        // Live within the throttle window: no redraw due yet.
        ("live_5ms", true, true, false, Duration::from_millis(5), false),
        ("live_14ms", true, true, false, Duration::from_millis(14), false),
        // Live after the interval has passed: redraw due.
        ("live_after_interval", true, true, false, Duration::from_millis(15), true),
        // First frame of a newly live overlay is still throttled (spaced
        // out like every other live-overlay redraw).
        ("newly_live_first_frame", true, false, false, Duration::from_millis(0), false),
        // Overlay just expired (was live, not live now): the clear frame is
        // still throttled inside the interval — a window that cannot present
        // (minimized/occluded) would otherwise request a redraw on every
        // event-loop pass. At most one interval late is imperceptible.
        ("clear_frame_0ms", false, true, false, Duration::from_millis(0), false),
        ("clear_frame_1ms", false, true, false, Duration::from_millis(1), false),
        // After the interval: the clear frame fires.
        ("clear_frame_after_interval", false, true, false, Duration::from_millis(15), true),
        // Overlay state changed: same throttle as every other path — within
        // the interval it is not due (one interval late is fine), after it
        // the redraw fires even with nothing live.
        ("gen_change_live_0ms", true, true, true, Duration::from_millis(0), false),
        ("gen_change_idle_1ms", false, false, true, Duration::from_millis(1), false),
        ("gen_change_after_interval", false, false, true, Duration::from_millis(15), true),
        // Nothing live, no transition, no state change: never request a
        // redraw, no matter how much time passed.
        ("idle_never_fires", false, false, false, Duration::from_secs(60), false),
    ];
    for (name, live, was_live, generation_changed, since, expected) in rows {
        assert_eq!(
            overlay_redraw_due(live, was_live, generation_changed, since),
            expected,
            "{name}: live={live} was_live={was_live} gen_changed={generation_changed} since={since:?}"
        );
    }
}

#[test]
fn active_edges_mask_encodes_all_four_edges() {
    assert_eq!(active_edges_mask(&HashSet::new()), 0);

    let mut edges = HashSet::new();
    edges.insert(Edge::Top);
    assert_eq!(active_edges_mask(&edges), 1);

    edges.insert(Edge::Bottom);
    assert_eq!(active_edges_mask(&edges), 3);

    edges.insert(Edge::Left);
    assert_eq!(active_edges_mask(&edges), 7);

    edges.insert(Edge::Right);
    assert_eq!(active_edges_mask(&edges), 15);
}

// ---- Settings panel (epic 8, story 1) ----

// ---- Hold-gesture KVM toggle (hold Right Ctrl / both mouse buttons) ----
//
// The real path minus the winit event: winit KeyEvent is crate-private,
// so the tests feed the detector directly and drive the toggle through
// poll_hold_gesture, which is exactly what about_to_wait calls.

/// One-second hold for the tests; the default gesture and time.
const HOLD: Duration = Duration::from_secs(1);

/// Whether the hold fires at `now`: due at one poll, fired at the next.
fn hold_fires(wm: &mut WindowManager, now: Instant) -> bool {
    wm.poll_hold_gesture(now) || wm.poll_hold_gesture(now)
}

/// Hold Right Ctrl from `t` on.
fn press_right_ctrl(wm: &mut WindowManager, t: Instant) {
    let may = wm.hold_may_start();
    wm.hold_gesture.on_key(Some(KeyCode::ControlRight), true, may, t);
}

fn letter(c: &str) -> winit::keyboard::Key {
    winit::keyboard::Key::Character(c.into())
}

fn escape() -> winit::keyboard::Key {
    winit::keyboard::Key::Named(winit::keyboard::NamedKey::Escape)
}

#[test]
fn holding_esc_or_a_typed_q_quits_and_a_tap_explains() {
    let t = Instant::now();
    // On AZERTY the letter Q is at the A position.
    for (code, logical, key) in [
        (KeyCode::Escape, escape(), QuitKey::Esc),
        (KeyCode::KeyA, letter("q"), QuitKey::Q),
        (KeyCode::KeyQ, letter("Q"), QuitKey::Q),
    ] {
        let mut app = app_with_bar();
        app.wm.focused = true;
        assert!(app.quit_hotkey(Some(code), &logical, t));
        assert!(!hold_fires(&mut app.wm, t + HOLD), "waits for the release");
        assert!(app.wm.hold_progress().is_some(), "and still says so");
        let let_go = app.wm.hold_gesture.on_key(Some(code), false, true, t + HOLD);
        assert_eq!(let_go, Some(LetGo::Quit(key)));

        assert!(app.quit_hotkey(Some(code), &logical, t));
        let let_go = app.wm.hold_gesture.on_key(Some(code), false, true, t + HOLD / 2);
        assert_eq!(let_go, Some(LetGo::Tapped(key)));
        app.quit_key_let_go(LetGo::Tapped(key));
        let hint = format!("Hold {} to quit", key.name());
        assert_eq!(app.wm.overlay.as_ref().and_then(|o| o.notice()), Some(hint.as_str()));
        assert!(!hold_fires(&mut app.wm, t + HOLD + HOLD));
    }
    let mut app = app_with_bar();
    app.wm.focused = true;
    assert!(!app.quit_hotkey(Some(KeyCode::KeyQ), &letter("a"), t), "types another letter");
    assert!(super::tap_leaves_fullscreen(QuitKey::Esc, true));
    assert!(!super::tap_leaves_fullscreen(QuitKey::Esc, false));
    assert!(!super::tap_leaves_fullscreen(QuitKey::Q, true));
}

#[test]
fn quit_keys_need_nothing_in_the_way() {
    let t = Instant::now();
    let blocked = |app: &mut WindowAppHandler, why: &str| {
        assert!(!app.quit_hotkey(Some(KeyCode::Escape), &escape(), t), "{why}");
        assert!(!app.quit_hotkey(Some(KeyCode::KeyQ), &letter("q"), t), "{why}");
    };
    let ready = || {
        let mut app = app_with_bar();
        app.wm.focused = true;
        app
    };
    let mut app = ready();
    app.wm.focused = false;
    blocked(&mut app, "no focus");
    let mut app = ready();
    set_kvm(&mut app.wm, true);
    blocked(&mut app, "control on");
    let mut app = ready();
    app.wm.apply_list_action(crate::feed_menu::ListAction::Open(crate::feed_menu::ListKind::Feeds));
    blocked(&mut app, "list open");
    let mut app = ready();
    app.wm.open_settings_panel(Section::Sources);
    blocked(&mut app, "settings panel");
    let mut app = ready();
    app.wm.show_welcome();
    blocked(&mut app, "welcome page");
    for held in [
        winit::keyboard::ModifiersState::SHIFT,
        winit::keyboard::ModifiersState::CONTROL,
        winit::keyboard::ModifiersState::ALT,
        winit::keyboard::ModifiersState::SUPER,
    ] {
        let mut app = ready();
        app.wm.input_manager.update_modifiers(crate::input::ModifiersState::from_winit(&held));
        blocked(&mut app, "modifier");
    }
    // A panel that opens during the hold ends it.
    let mut app = ready();
    assert!(app.quit_hotkey(Some(KeyCode::Escape), &escape(), t));
    app.wm.open_settings_panel(Section::Sources);
    assert!(!hold_fires(&mut app.wm, t + HOLD));
    assert_eq!(app.wm.hold_gesture.running(), None);
}

#[test]
fn a_lost_target_is_told_once_per_loss_and_only_during_control() {
    let (mut wm, sink) = wm_with_fake_sink();
    set_kvm(&mut wm, false);
    wm.device_name = "Mac mini".to_string();
    wm.overlay = Some(crate::overlay::Overlay::default());
    // The colour of the notice shown since the last look.
    let shown = |wm: &mut WindowManager| {
        let overlay = wm.overlay.replace(crate::overlay::Overlay::default());
        overlay.and_then(|o| o.get_kvm_toggle_flash()).map(|(color, _)| color)
    };
    wm.mark_target_unavailable();
    assert_eq!(shown(&mut wm), None, "control is off");

    for round in ["first", "after a restart"] {
        wm.set_kvm_state(KvmState::Active);
        assert_eq!(shown(&mut wm), Some(FeedbackColor::Green), "{round}");
        sink.fail_next(SinkError::Disconnected);
        wm.forward_kvm_key_press(KeyCode::KeyA, KeyText::NoCharacter);
        assert_eq!(shown(&mut wm), Some(FeedbackColor::Red), "{round}");
        // Every later failure is the same loss.
        sink.fail_next(SinkError::Disconnected);
        wm.forward_kvm_key_press(KeyCode::KeyB, KeyText::NoCharacter);
        wm.mark_target_unavailable();
        assert_eq!(shown(&mut wm), None, "{round}");
        sink.fail_next(SinkError::Disconnected);
        wm.set_kvm_state(KvmState::Passive);
        assert_eq!(shown(&mut wm), Some(FeedbackColor::Yellow), "{round}");
    }

    // Gone already when control starts: no "Control on" over it.
    sink.fail_next(SinkError::Disconnected);
    wm.set_kvm_state(KvmState::Active);
    assert_eq!(shown(&mut wm), Some(FeedbackColor::Red));
}

#[test]
fn the_countdown_says_what_the_hold_does_and_goes_with_it() {
    let t = Instant::now();
    let mut app = app_with_bar();
    app.wm.focused = true;
    assert!(app.quit_hotkey(Some(KeyCode::Escape), &escape(), t));
    let action = |wm: &WindowManager| wm.hold_progress().map(|p| p.action);
    assert_eq!(action(&app.wm), Some(HoldAction::Quit));
    app.wm.poll_hold_gesture(t);
    assert!(app.wm.overlay.as_ref().is_some_and(|o| o.needs_repaint()), "no video needed");
    app.wm.hold_gesture.on_wheel();
    app.wm.poll_hold_gesture(t);
    assert!(app.wm.overlay.as_ref().is_some_and(|o| !o.needs_repaint()), "gone after a cancel");

    press_right_ctrl(&mut app.wm, t);
    assert_eq!(action(&app.wm), Some(HoldAction::StartControl));
    assert!(hold_fires(&mut app.wm, t + HOLD));
    assert_eq!(action(&app.wm), None);
    press_right_ctrl(&mut app.wm, t);
    assert_eq!(action(&app.wm), Some(HoldAction::StopControl));
}

#[test]
fn a_source_change_cancels_the_hold() {
    let (mut wm, _) = wm_with_fake_sink();
    set_kvm(&mut wm, false);
    wm.focused = true;
    let t = Instant::now();
    press_right_ctrl(&mut wm, t);
    assert!(wm.hold_gesture.running().is_some());
    wm.switch_feed(2);
    assert_eq!(wm.hold_gesture.running(), None);
    assert!(!hold_fires(&mut wm, t + HOLD));
    assert_eq!(wm.kvm_state(), KvmState::Passive);

    // The same when the source list changes under the hold.
    let mut wm = wm_running(two_source_config());
    wm.set_kvm_manager(KvmManager::with_sinks(vec![
        Box::new(RecordingSink::default()),
        Box::new(RecordingSink::default()),
    ]));
    wm.focused = true;
    press_right_ctrl(&mut wm, t);
    assert!(wm.hold_gesture.running().is_some());
    wm.apply_saved_config(&saved_with(|c| {
        c.devices.remove(0);
    }));
    assert_eq!(wm.hold_gesture.running(), None);
    assert!(!hold_fires(&mut wm, t + HOLD));
}

#[test]
fn a_source_that_became_view_only_during_the_hold_is_not_controlled() {
    let (mut wm, _) = wm_with_fake_sink();
    set_kvm(&mut wm, false);
    wm.focused = true;
    let t = Instant::now();
    press_right_ctrl(&mut wm, t);
    wm.set_kvm_manager(KvmManager::with_sinks(Vec::new()));
    assert!(!wm.can_control());
    assert!(!hold_fires(&mut wm, t + HOLD));
    assert_eq!(wm.kvm_state(), KvmState::Passive);
}

/// Without a KvmManager there is nothing to control.
#[test]
fn without_a_kvm_manager_control_cannot_be_taken() {
    let mut wm = wm_with_devices(1);
    wm.focused = true;
    assert!(!wm.can_control());
    assert!(!wm.hold_may_start());
    let t = Instant::now();
    press_right_ctrl(&mut wm, t);
    assert!(!hold_fires(&mut wm, t + HOLD));
    assert_eq!(wm.kvm_state(), KvmState::Passive);
    assert!(!wm.kvm_active());
    assert!(wm.get_kvm_sink().is_none());
    assert!(wm.get_kvm_sink_mut().is_none());
}

#[test]
fn the_hold_time_shown_is_the_one_used() {
    for wrong in [9.0, f64::NAN] {
        let mut input = AppConfig::default();
        input.kvm_hold_seconds = wrong;
        let mut wm = wm_with_devices(1);
        wm.apply_input_config(&input);
        assert_eq!(wm.control_gesture.1, 1.0);
    }
}

#[test]
fn hold_right_ctrl_toggles_kvm_after_the_hold_time() {
    let (mut wm, sink) = wm_with_fake_sink();
    set_kvm(&mut wm, false);
    wm.focused = true;
    let t = Instant::now();
    wm.hold_gesture
        .on_key(Some(KeyCode::ControlRight), true, wm.hold_may_start(), t);
    // A poll just short of the hold time does nothing.
    assert!(!hold_fires(&mut wm, t + HOLD - Duration::from_millis(100)));
    assert_eq!(wm.kvm_state(), KvmState::Passive);
    // At the hold time: Passive → Active, forwarding enabled on the sink.
    assert!(hold_fires(&mut wm, t + HOLD));
    assert_eq!(wm.kvm_state(), KvmState::Active);
    assert!(sink.take().contains(&Call::SetForwarding(true)));
    // No second toggle without a new press.
    assert!(!hold_fires(&mut wm, t + HOLD + HOLD));
    assert_eq!(wm.kvm_state(), KvmState::Active);
}

#[test]
fn hold_right_ctrl_again_toggles_back_to_passive() {
    let (mut wm, sink) = wm_with_fake_sink();
    wm.focused = true;
    let t = Instant::now();
    wm.hold_gesture
        .on_key(Some(KeyCode::ControlRight), true, wm.hold_may_start(), t);
    assert!(hold_fires(&mut wm, t + HOLD));
    assert_eq!(wm.kvm_state(), KvmState::Passive);
    assert!(sink.take().contains(&Call::ReleaseAll));
}

#[test]
fn another_key_press_during_the_hold_does_not_toggle() {
    let (mut wm, sink) = wm_with_fake_sink();
    set_kvm(&mut wm, false);
    wm.focused = true;
    let t = Instant::now();
    wm.hold_gesture
        .on_key(Some(KeyCode::ControlRight), true, wm.hold_may_start(), t);
    wm.hold_gesture
        .on_key(Some(KeyCode::KeyA), true, wm.hold_may_start(), t);
    assert!(!hold_fires(&mut wm, t + HOLD + HOLD));
    assert_eq!(wm.kvm_state(), KvmState::Passive);
    assert!(sink.take().is_empty());
}

// T12d: a key already down blocks a Right Ctrl hold, in both directions.
#[test]
fn a_key_already_down_blocks_the_right_ctrl_hold_in_both_directions() {
    // Off -> on: a key down first keeps control off.
    let (mut wm, _sink) = wm_with_fake_sink();
    set_kvm(&mut wm, false);
    wm.focused = true;
    let t = Instant::now();
    wm.hold_gesture.note_key(winit::keyboard::PhysicalKey::Code(KeyCode::KeyA), true);
    press_right_ctrl(&mut wm, t);
    assert!(!hold_fires(&mut wm, t + HOLD), "blocked by the key down first");
    assert_eq!(wm.kvm_state(), KvmState::Passive);

    // On -> off: a key down first keeps control on.
    let (mut wm, _sink) = wm_with_fake_sink();
    wm.focused = true; // wm_with_fake_sink leaves control on.
    let t = Instant::now();
    wm.hold_gesture.note_key(winit::keyboard::PhysicalKey::Code(KeyCode::KeyA), true);
    press_right_ctrl(&mut wm, t);
    assert!(!hold_fires(&mut wm, t + HOLD), "blocked by the key down first");
    assert_eq!(wm.kvm_state(), KvmState::Active);
}

// T12d (M4): a full blocked hold forgets a lost key release, so the next
// Right Ctrl hold switches.
#[test]
fn a_full_blocked_hold_forgets_a_lost_key_release() {
    let (mut wm, _sink) = wm_with_fake_sink();
    set_kvm(&mut wm, false);
    wm.focused = true;
    let t = Instant::now();
    // The key's release was lost: it stays counted.
    wm.hold_gesture.note_key(winit::keyboard::PhysicalKey::Code(KeyCode::KeyA), true);
    // Right Ctrl is blocked while the key is down.
    press_right_ctrl(&mut wm, t);
    assert!(!hold_fires(&mut wm, t + HOLD));
    // Holding Right Ctrl a full hold time, then releasing, forgets the key.
    wm.hold_gesture
        .on_key(Some(KeyCode::ControlRight), false, wm.hold_may_start(), t + HOLD);
    // The next Right Ctrl hold switches.
    press_right_ctrl(&mut wm, t + HOLD);
    assert!(hold_fires(&mut wm, t + HOLD + HOLD));
    assert_eq!(wm.kvm_state(), KvmState::Active);
}

// T12d (M7): losing focus forgets a counted key, so the next hold switches.
#[test]
fn losing_focus_forgets_a_counted_key() {
    let (mut wm, _sink) = wm_with_fake_sink();
    set_kvm(&mut wm, false);
    wm.focused = true;
    let t = Instant::now();
    wm.hold_gesture.note_key(winit::keyboard::PhysicalKey::Code(KeyCode::KeyA), true);
    // Focus loss forgets the key (set_focused calls forget_keys).
    wm.set_focused(false);
    wm.set_focused(true);
    press_right_ctrl(&mut wm, t);
    assert!(hold_fires(&mut wm, t + HOLD));
    assert_eq!(wm.kvm_state(), KvmState::Active);
}

#[test]
fn focus_loss_during_the_hold_does_not_toggle() {
    let (mut wm, sink) = wm_with_fake_sink();
    set_kvm(&mut wm, false);
    wm.focused = true;
    let t = Instant::now();
    wm.hold_gesture
        .on_key(Some(KeyCode::ControlRight), true, wm.hold_may_start(), t);
    wm.set_focused(false);
    assert!(!hold_fires(&mut wm, t + HOLD + HOLD));
    wm.set_focused(true);
    // Refocusing does not resurrect the cancelled hold.
    assert!(!hold_fires(&mut wm, t + HOLD + HOLD + HOLD));
    assert_eq!(wm.kvm_state(), KvmState::Passive);
    assert!(sink.take().is_empty());
}

#[test]
fn opening_the_settings_panel_during_the_hold_does_not_toggle() {
    let (mut wm, sink) = wm_with_fake_sink();
    // KVM off, so closing the panel does not resume it to Active and
    // confuse the assertion below.
    set_kvm(&mut wm, false);
    wm.focused = true;
    let t = Instant::now();
    wm.hold_gesture
        .on_key(Some(KeyCode::ControlRight), true, wm.hold_may_start(), t);
    wm.open_settings_panel(Section::Display);
    sink.take();
    // While the panel is open: cancelled, no toggle.
    assert!(!hold_fires(&mut wm, t + HOLD + HOLD));
    assert_eq!(wm.kvm_state(), KvmState::Passive);
    let action = wm.settings_panel.request_close();
    wm.apply_panel_action(action);
    assert!(!wm.settings_panel_open());
    sink.take();
    // After the panel closed: the hold stayed cancelled.
    assert!(!hold_fires(&mut wm, t + HOLD + HOLD + HOLD));
    assert_eq!(wm.kvm_state(), KvmState::Passive);
    assert!(sink.take().is_empty());
}

#[test]
fn hold_mouse_buttons_toggles_and_releases_the_egui_presses() {
    let (mut wm, sink) = wm_with_fake_sink();
    set_kvm(&mut wm, false);
    wm.focused = true;
    let mut input = AppConfig::default();
    input.kvm_gesture = KvmGesture::HoldMouseButtons;
    wm.apply_input_config(&input);
    let t = Instant::now();
    let may = wm.hold_may_start();
    wm.hold_gesture
        .on_mouse_button(MouseButton::Left, true, Some((100.0, 100.0)), may, t);
    for button in [egui::PointerButton::Primary, egui::PointerButton::Secondary] {
        assert!(wm.push_egui_button(button, true, egui::pos2(100.0, 100.0)));
    }
    wm.pending_egui_events.clear();
    // One button is not a hold.
    assert!(!hold_fires(&mut wm, t + HOLD + HOLD));
    wm.hold_gesture
        .on_mouse_button(MouseButton::Right, true, Some((100.0, 100.0)), may, t);
    assert!(hold_fires(&mut wm, t + HOLD));
    assert_eq!(wm.kvm_state(), KvmState::Active);
    assert!(sink.take().contains(&Call::SetForwarding(true)));
    // The two egui presses get far-away releases: a move to (-10000,
    // -10000), then Primary and Secondary released there.
    let ev = &wm.pending_egui_events;
    assert_eq!(ev.len(), 3, "exactly the move + two releases: {ev:?}");
    assert!(matches!(
        ev[0],
        egui::Event::PointerMoved(p) if p == egui::pos2(-10000.0, -10000.0)
    ));
    for (i, button) in [egui::PointerButton::Primary, egui::PointerButton::Secondary]
        .into_iter()
        .enumerate()
    {
        assert!(matches!(
            ev[i + 1],
            egui::Event::PointerButton { pos, button: b, pressed: false, .. }
                if pos == egui::pos2(-10000.0, -10000.0) && b == button
        ));
    }
}

#[test]
fn hold_mouse_buttons_one_released_early_does_not_toggle() {
    let (mut wm, sink) = wm_with_fake_sink();
    set_kvm(&mut wm, false);
    wm.focused = true;
    let mut input = AppConfig::default();
    input.kvm_gesture = KvmGesture::HoldMouseButtons;
    wm.apply_input_config(&input);
    let t = Instant::now();
    let may = wm.hold_may_start();
    wm.hold_gesture
        .on_mouse_button(MouseButton::Left, true, Some((50.0, 50.0)), may, t);
    wm.hold_gesture
        .on_mouse_button(MouseButton::Right, true, Some((50.0, 50.0)), may, t);
    wm.hold_gesture
        .on_mouse_button(MouseButton::Left, false, None, may, t);
    assert!(!hold_fires(&mut wm, t + HOLD + HOLD));
    assert_eq!(wm.kvm_state(), KvmState::Passive);
    assert!(sink.take().is_empty());
    assert!(wm.pending_egui_events.is_empty());
}

#[test]
fn default_gesture_ignores_mouse_holds() {
    let (mut wm, sink) = wm_with_fake_sink();
    set_kvm(&mut wm, false);
    wm.focused = true;
    assert_eq!(wm.hold_gesture.gesture(), KvmGesture::HoldRightCtrl);
    let t = Instant::now();
    let may = wm.hold_may_start();
    wm.hold_gesture
        .on_mouse_button(MouseButton::Left, true, Some((0.0, 0.0)), may, t);
    wm.hold_gesture
        .on_mouse_button(MouseButton::Right, true, Some((0.0, 0.0)), may, t);
    assert!(!hold_fires(&mut wm, t + HOLD + HOLD));
    assert_eq!(wm.kvm_state(), KvmState::Passive);
    assert!(sink.take().is_empty());
}

#[test]
fn triple_right_ctrl_gesture_ignores_holds() {
    let (mut wm, sink) = wm_with_fake_sink();
    set_kvm(&mut wm, false);
    wm.focused = true;
    let mut input = AppConfig::default();
    input.kvm_gesture = KvmGesture::TripleRightCtrl;
    wm.apply_input_config(&input);
    let t = Instant::now();
    wm.hold_gesture
        .on_key(Some(KeyCode::ControlRight), true, wm.hold_may_start(), t);
    assert!(!hold_fires(&mut wm, t + HOLD + HOLD));
    assert_eq!(wm.kvm_state(), KvmState::Passive);
    assert!(sink.take().is_empty());
}

#[test]
fn settings_open_pauses_kvm_and_close_restores_it() {
    let (mut wm, sink) = wm_with_fake_sink();
    wm.open_settings_panel(Section::Sources);
    assert!(wm.settings_panel_open());
    assert!(!wm.kvm_active_state(), "forwarding is paused while open");
    let calls = sink.take();
    assert!(calls.contains(&Call::SetForwarding(false)), "{calls:?}");
    assert!(calls.contains(&Call::ReleaseAll), "pending releases are flushed: {calls:?}");

    let action = wm.settings_panel.request_close();
    wm.apply_panel_action(action);
    assert!(!wm.settings_panel_open());
    assert!(wm.kvm_active_state(), "previous KVM state is restored");
    assert!(sink.take().contains(&Call::SetForwarding(true)));
}

#[test]
fn settings_open_with_kvm_off_leaves_kvm_off_on_close() {
    let (mut wm, sink) = wm_with_fake_sink();
    set_kvm(&mut wm, false);
    wm.open_settings_panel(Section::Display);
    let action = wm.settings_panel.request_close();
    wm.apply_panel_action(action);
    assert!(!wm.kvm_active_state());
    assert!(!sink.take().contains(&Call::SetForwarding(true)));
}

#[test]
fn keys_while_settings_open_never_reach_the_sink_or_quit() {
    let (mut wm, sink) = wm_with_fake_sink();
    wm.open_settings_panel(Section::Display);
    sink.take();

    // Typing, Tab, number keys, F2/F3/F12, Q, Right Ctrl: all the panel's.
    for (code, text) in [
        (KeyCode::KeyQ, Some("q")),
        (KeyCode::KeyQ, Some("q")),
        (KeyCode::Digit1, Some("1")),
        (KeyCode::Tab, None),
        (KeyCode::F2, None),
        (KeyCode::F3, None),
        (KeyCode::F12, None),
        (KeyCode::ControlRight, None),
        (KeyCode::KeyA, Some("a")),
    ] {
        assert!(wm.route_panel_key(true, false, Some(code), None, text));
        assert!(wm.route_panel_key(false, false, Some(code), None, None));
    }
    assert!(wm.settings_panel_open(), "none of these closes or quits");
    assert!(!wm.list_menu.is_open(), "F2/F3 do not open lists over the panel");
    assert_eq!(sink.take(), Vec::<Call>::new(), "nothing reaches the KVM sink");
    // Typed text and keys were queued for egui instead.
    assert!(wm.pending_egui_events.iter().any(|e| matches!(e, egui::Event::Text(t) if t == "q")));
    assert!(wm.pending_egui_events.iter().any(|e| matches!(
        e,
        egui::Event::Key { key: egui::Key::Tab, pressed: true, .. }
    )));
}

#[test]
fn armed_capture_field_gets_raw_keys_and_esc_cancels_only_the_capture() {
    let (mut wm, sink) = wm_with_fake_sink();
    set_kvm(&mut wm, false);
    wm.open_settings_panel(Section::InputHotkeys);
    wm.settings_panel.arm_capture(crate::settings_sections::Binding::AppMenu);

    // F-keys and Tab never reach egui (no mapping / no focus move): they
    // become the binding.
    assert!(wm.route_panel_key(true, false, Some(KeyCode::F6), None, None));
    assert!(wm.route_panel_key(false, false, Some(KeyCode::F6), None, None));
    assert_eq!(wm.settings_panel.working().input.app_menu_key, "F6");
    assert!(wm.settings_panel.is_dirty());
    assert!(!wm.settings_panel.is_capturing());
    assert!(wm.pending_egui_events.is_empty(), "the captured key is not forwarded to egui");

    // Esc while armed cancels the capture; the panel stays open.
    wm.settings_panel.arm_capture(crate::settings_sections::Binding::CycleNext);
    wm.route_panel_key(true, false, Some(KeyCode::Escape), None, None);
    assert!(wm.settings_panel_open() && !wm.settings_panel.is_capturing());
    assert!(!wm.settings_panel.is_confirming());
    assert_eq!(wm.settings_panel.working().input.cycling.next_key, "Tab");

    // Tab binds too, without moving egui focus.
    wm.settings_panel.arm_capture(crate::settings_sections::Binding::CyclePrev);
    wm.route_panel_key(true, false, Some(KeyCode::Tab), None, None);
    assert_eq!(wm.settings_panel.working().input.cycling.prev_key, "Tab");
    assert!(wm.pending_egui_events.is_empty());
    assert_eq!(sink.take(), Vec::<Call>::new());

    // Disarmed: Esc is the panel's again.
    wm.route_panel_key(true, false, Some(KeyCode::Escape), None, None);
    assert!(wm.settings_panel.is_confirming(), "dirty panel asks before closing");
}

#[test]
fn escape_closes_clean_panel_and_asks_when_dirty() {
    let (mut wm, _sink) = wm_with_fake_sink();
    set_kvm(&mut wm, false);
    wm.open_settings_panel(Section::Display);
    wm.settings_panel.working_mut().input.cursor_dot = false;
    wm.settings_panel.mark_edited();

    wm.route_panel_key(true, false, Some(KeyCode::Escape), None, None);
    assert!(wm.settings_panel_open() && wm.settings_panel.is_confirming());
    wm.confirm_settings_prompt(ConfirmChoice::KeepEditing);
    assert!(wm.settings_panel_open() && wm.settings_panel.is_dirty());

    wm.route_panel_key(true, false, Some(KeyCode::Escape), None, None);
    wm.confirm_settings_prompt(ConfirmChoice::Discard);
    assert!(!wm.settings_panel_open());

    // Clean: Esc closes at once.
    wm.open_settings_panel(Section::Display);
    wm.route_panel_key(true, false, Some(KeyCode::Escape), None, None);
    assert!(!wm.settings_panel_open());
}

#[test]
fn ctrl_s_requests_save_only_when_dirty_and_is_not_forwarded() {
    let (mut wm, sink) = wm_with_fake_sink();
    wm.open_settings_panel(Section::Display);
    sink.take();
    wm.input_manager_mut()
        .update_modifiers(crate::input::ModifiersState::new(false, true, false, false));
    // Clean: nothing to save, still consumed.
    assert!(wm.route_panel_key(true, false, Some(KeyCode::KeyS), None, Some("s")));
    assert!(wm.pending_egui_events.is_empty());
    wm.settings_panel.working_mut().input.cursor_dot = false;
    wm.settings_panel.mark_edited();
    assert!(wm.route_panel_key(true, false, Some(KeyCode::KeyS), None, Some("s")));
    assert!(wm.pending_egui_events.is_empty(), "Ctrl+S is not typed into a field");
    assert_eq!(sink.take(), Vec::<Call>::new());
    assert!(wm.settings_panel.is_dirty(), "the save is only requested, not wired yet");
}

#[test]
fn masked_password_field_copies_nothing() {
    // D3 through a real egui pass: a masked field never emits a
    // CopyText command, even when the app pushes Event::Copy (what
    // route_panel_key does for Ctrl+C) — egui's copy_if_not_password
    // guard. The plain field next to it does copy, proving the event
    // reaches the widget.
    let ctx = crate::egui_look::new_context();
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::new(400.0, 160.0));
    let mut plain = "plain-text".to_string();
    let mut masked = "hunter2".to_string();
    let mut rects = (egui::Rect::NOTHING, egui::Rect::NOTHING);
    let mut t = 0.0f64;
    // Macros, not closures: the frames borrow `plain`, `masked`,
    // `rects` and `t` mutably, and nested closures over them do not
    // compile. Each expansion runs one egui frame.
    macro_rules! frame {
        ($events:expr) => {{
            t += 0.1;
            let raw = egui::RawInput {
                screen_rect: Some(screen),
                time: Some(t),
                events: $events,
                ..Default::default()
            };
            crate::egui_look::run_frame(&ctx, raw, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let r1 = egui::TextEdit::singleline(&mut plain)
                        .id(egui::Id::unique("plain"))
                        .show(ui);
                    let r2 = egui::TextEdit::singleline(&mut masked)
                        .id(egui::Id::unique("masked"))
                        .password(true)
                        .show(ui);
                    rects = (r1.response.rect, r2.response.rect);
                });
            })
        }};
    }
    // Click to focus, Ctrl+A to select all, then the app's Ctrl+C chord
    // (Event::Copy) — and the output commands of that last frame.
    macro_rules! focus_select_copy {
        ($center:expr) => {{
            frame!(vec![egui::Event::PointerMoved($center)]);
            frame!(vec![egui::Event::PointerButton {
                pos: $center,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }]);
            frame!(vec![egui::Event::PointerButton {
                pos: $center,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }]);
            frame!(vec![]);
            frame!(vec![egui::Event::Key {
                key: egui::Key::A,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers {
                    command: true,
                    ..egui::Modifiers::NONE
                },
            }]);
            frame!(vec![egui::Event::Copy]).platform_output.commands
        }};
    }

    frame!(vec![]);
    let masked_center = rects.1.center();
    let masked_cmds = focus_select_copy!(masked_center);
    assert!(
        !masked_cmds
            .iter()
            .any(|c| matches!(c, egui::OutputCommand::CopyText(_))),
        "a masked field copies nothing: {masked_cmds:?}"
    );
    let plain_center = rects.0.center();
    let plain_cmds = focus_select_copy!(plain_center);
    assert!(
        plain_cmds
            .iter()
            .any(|c| matches!(c, egui::OutputCommand::CopyText(t) if t == "plain-text")),
        "the plain field next to it does copy: {plain_cmds:?}"
    );
}

fn two_source_config() -> pouncelot_config::AppConfig {
    let mut cfg = pouncelot_config::AppConfig::default();
    cfg.devices = vec![
        pouncelot_config::ConfigDevice::with_defaults("A", "/dev/v4l/by-id/a"),
        pouncelot_config::ConfigDevice::with_defaults("B", "/dev/v4l/by-id/b"),
    ];
    cfg
}

/// Poll the save worker until it reports (bounded wait).
fn wait_for_save(wm: &mut WindowManager, step: &str) {
    for _ in 0..500 {
        wm.poll_save_result();
        if wm.save_rx.is_none() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("the save worker did not report within 5 s: {step}");
}

#[test]
fn save_runs_on_worker_writes_file_and_reports_saved() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let path = dir.path().join("config.yaml");
    let (mut wm, _sink) = wm_with_fake_sink();
    set_kvm(&mut wm, false);
    wm.set_app_config(two_source_config());
    wm.set_config_path(path.clone(), None);
    // The normal copy remembers the feed: its saves remap state.yaml
    // (a --source copy installs no saver and must not touch it).
    wm.set_state_saver(crate::state_saver::StateSaver::new(
        dir.path().join("state.yaml").to_string_lossy().into_owned(),
    ));
    wm.open_settings_panel(Section::Sources);
    wm.set_device_names(vec!["A".into(), "B".into()]);
    wm.settings_panel.working_mut().devices.swap(0, 1);
    wm.settings_panel.mark_edited();
    wm.active_feed = 1;

    wm.apply_panel_action(crate::settings_panel::PanelAction::SaveRequested);
    assert!(wm.settings_panel.is_saving());
    wait_for_save(&mut wm, "save");

    assert!(!wm.settings_panel.is_saving() && !wm.settings_panel.is_dirty());
    assert_eq!(wm.settings_panel.status(), Some(&Ok(())));
    // The reorder applies live: no restart is needed any more.
    assert!(!wm.settings_panel.restart_needed());
    assert_eq!(wm.settings_panel.apply_report().restart, Vec::<String>::new());
    assert_eq!(wm.settings_panel.apply_report().applied, vec!["Sources".to_string()]);
    // The runtime follows the saved order; active B moved from 1 to 0.
    assert_eq!(wm.device_names, vec!["B".to_string(), "A".to_string()]);
    assert_eq!(wm.active_feed(), 0);
    assert_eq!(wm.device_name, "B");
    assert_eq!(wm.full_config.devices[0].name, "B", "reopening shows the saved order");
    let loaded = device_manager::load_config(path.to_str().expect("utf8")).expect("load");
    assert_eq!(loaded.devices[0].name, "B");
    // Active feed B moved from 1 to 0: state.yaml follows.
    let state = dir.path().join("state.yaml");
    assert_eq!(device_manager::load_state(state.to_str().expect("utf8")), Some(0));
}

/// A config file on disk with a real fingerprint (the watcher's key).
fn temp_config_file(dir: &tempfile::TempDir) -> (std::path::PathBuf, device_manager::ConfigFingerprint) {
    let path = dir.path().join("config.yaml");
    std::fs::write(&path, "devices: []\n").expect("write config");
    let fp = device_manager::fingerprint(&path);
    (path, fp)
}

#[test]
fn config_changed_on_disk_applies_hotkey_live() {
    let (mut wm, _sink) = wm_with_fake_sink();
    set_kvm(&mut wm, false);
    let mut cfg = pouncelot_config::AppConfig::default();
    cfg.input.settings_key = "F12".to_string();
    wm.set_app_config(cfg.clone());
    wm.running_config = cfg.clone();
    wm.full_config = cfg.clone();
    let dir = tempfile::TempDir::new().expect("tempdir");
    let (path, fp) = temp_config_file(&dir);

    cfg.input.settings_key = "F7".to_string();
    wm.on_config_changed_on_disk(cfg, fp);

    // The hotkey applied live, exactly like a successful own save.
    assert_eq!(wm.settings_key_hint, "F7");
    assert_eq!(wm.full_config.input.settings_key, "F7");
    // The window now knows the new file: the watcher ignores its events.
    let snap = wm.current_snapshot().expect("snapshot recorded");
    assert!(!device_manager::changed_since(&path, &snap));
}

#[test]
fn config_changed_on_disk_dirty_panel_keeps_edits_and_asks() {
    let (mut wm, _sink) = wm_with_fake_sink();
    set_kvm(&mut wm, false);
    let cfg = two_source_config();
    wm.set_app_config(cfg.clone());
    wm.running_config = cfg.clone();
    wm.full_config = cfg.clone();
    wm.open_settings_panel(Section::Sources);
    wm.set_device_names(vec!["A".into(), "B".into()]);
    wm.settings_panel.working_mut().devices[0].name = "mine".to_string();
    wm.settings_panel.mark_edited();
    assert!(wm.settings_panel.is_dirty());
    let dir = tempfile::TempDir::new().expect("tempdir");
    let (_path, fp) = temp_config_file(&dir);

    let mut changed = cfg.clone();
    changed.input.settings_key = "F7".to_string();
    wm.on_config_changed_on_disk(changed, fp);

    // The edits stay and the prompt shows; the rest applied anyway.
    assert!(wm.settings_panel.is_external_prompt());
    assert_eq!(wm.settings_panel.working().devices[0].name, "mine");
    assert_eq!(wm.full_config.input.settings_key, "F7");
    // "Keep editing" dismisses the prompt and keeps the edits.
    wm.settings_panel.resolve_external(false);
    assert!(!wm.settings_panel.is_external_prompt());
    assert_eq!(wm.settings_panel.working().devices[0].name, "mine");
    assert!(wm.settings_panel.is_dirty());
}

#[test]
fn config_changed_on_disk_clean_panel_reloads() {
    let (mut wm, _sink) = wm_with_fake_sink();
    set_kvm(&mut wm, false);
    let cfg = two_source_config();
    wm.set_app_config(cfg.clone());
    wm.running_config = cfg.clone();
    wm.full_config = cfg.clone();
    wm.open_settings_panel(Section::Sources);
    wm.set_device_names(vec!["A".into(), "B".into()]);
    assert!(!wm.settings_panel.is_dirty());
    let dir = tempfile::TempDir::new().expect("tempdir");
    let (_path, fp) = temp_config_file(&dir);

    let mut changed = cfg.clone();
    changed.devices[0].name = "theirs".to_string();
    wm.on_config_changed_on_disk(changed, fp);

    // A clean panel adopts the new config without asking.
    assert!(!wm.settings_panel.is_external_prompt());
    assert!(!wm.settings_panel.is_dirty());
    assert_eq!(wm.settings_panel.working().devices[0].name, "theirs");
    assert_eq!(wm.full_config.devices[0].name, "theirs");
}

#[test]
fn config_changed_on_disk_is_ignored_while_welcome_is_open() {
    // Ticket 12 review: while the welcome screen is open the watcher
    // cannot tell the welcome flow's own save from another window's edit,
    // and the welcome flow reports its own outcome — an external change
    // must be ignored entirely: no apply, no snapshot update.
    let (mut wm, _sink) = wm_with_fake_sink();
    set_kvm(&mut wm, false);
    let cfg = two_source_config();
    wm.set_app_config(cfg.clone());
    wm.running_config = cfg.clone();
    wm.full_config = cfg.clone();
    wm.show_welcome();
    assert!(wm.welcome_open());
    let dir = tempfile::TempDir::new().expect("tempdir");
    let (path, fp) = temp_config_file(&dir);
    wm.set_config_path(path, Some(fp.clone()));

    // A different fingerprint than the known one, so only the welcome
    // guard can catch this event.
    let other_path = dir.path().join("other.yaml");
    std::fs::write(&other_path, "devices:\n  - name: theirs\n").expect("write other");
    let other_fp = device_manager::fingerprint(&other_path);

    let mut changed = cfg.clone();
    changed.devices[0].name = "theirs".to_string();
    wm.on_config_changed_on_disk(changed, other_fp);

    assert_eq!(wm.full_config.devices[0].name, "A", "nothing is applied");
    assert_eq!(wm.current_snapshot(), Some(fp), "the snapshot is not updated");
}

#[test]
fn config_changed_on_disk_matching_the_known_fingerprint_is_ignored() {
    // Ticket 12 review: own-save race. The save worker records the new
    // fingerprint in the shared slot on its own thread, but the watcher
    // event may already be in flight. An event whose fingerprint equals
    // the snapshot this window knows is our own save (or a duplicate
    // event), not an external change — ignore it.
    let (mut wm, _sink) = wm_with_fake_sink();
    set_kvm(&mut wm, false);
    let cfg = two_source_config();
    wm.set_app_config(cfg.clone());
    wm.running_config = cfg.clone();
    wm.full_config = cfg.clone();
    let dir = tempfile::TempDir::new().expect("tempdir");
    let (path, fp) = temp_config_file(&dir);
    wm.set_config_path(path, Some(fp.clone()));

    let mut changed = cfg.clone();
    changed.devices[0].name = "theirs".to_string();
    wm.on_config_changed_on_disk(changed, fp);

    assert_eq!(wm.full_config.devices[0].name, "A", "our own save is not re-applied");
}

#[test]
fn second_save_before_restart_remaps_against_the_running_order() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let path = dir.path().join("config.yaml");
    let (mut wm, _sink) = wm_with_fake_sink();
    set_kvm(&mut wm, false);
    let mut cfg = two_source_config();
    cfg.devices.push(pouncelot_config::ConfigDevice::with_defaults("C", "/dev/v4l/by-id/c"));
    wm.set_app_config(cfg);
    wm.set_config_path(path.clone(), None);
    wm.set_device_names(vec!["A".into(), "B".into(), "C".into()]);
    wm.active_feed = 2; // running on C
    let state = dir.path().join("state.yaml");
    let stored = || device_manager::load_state(state.to_str().expect("utf8"));
    // The normal copy remembers the feed: its saves remap state.yaml.
    wm.set_state_saver(crate::state_saver::StateSaver::new(
        state.to_string_lossy().into_owned(),
    ));

    // First save: C, A, B.
    wm.open_settings_panel(Section::Sources);
    wm.settings_panel.working_mut().devices.rotate_right(1);
    wm.settings_panel.mark_edited();
    wm.apply_panel_action(crate::settings_panel::PanelAction::SaveRequested);
    wait_for_save(&mut wm, "first save");
    assert_eq!(stored(), Some(0), "after the first save, state.yaml remembers the running source C at index 0");
    assert_eq!(wm.full_config.devices[0].name, "C", "after the first save, C is at the front of the applied config");

    // Second save before restart: B, C, A. Still running on C.
    wm.settings_panel.working_mut().devices.rotate_right(1);
    wm.settings_panel.mark_edited();
    let names: Vec<_> = wm.settings_panel.working().devices.iter().map(|d| d.name.clone()).collect();
    assert_eq!(names, ["B", "C", "A"].map(String::from), "setup: C is in the middle");
    wm.apply_panel_action(crate::settings_panel::PanelAction::SaveRequested);
    wait_for_save(&mut wm, "second save");
    // The StateSaver may still hold a write from either save. Stopping it, as
    // the program does at its end, writes what is waiting: check what is left.
    wm.state_saver.as_mut().expect("saver").stop();
    assert_eq!(stored(), Some(1), "state.yaml points at the running source C");
    assert_eq!(wm.full_config.devices[1].name, "C", "after the second save, C is in the middle of the applied config");
}

#[test]
fn save_from_a_window_without_a_state_saver_does_not_write_state_yaml() {
    // Ticket 11 review: a --source copy installs no StateSaver, and its
    // settings save must not clobber the state.yaml the normal copy
    // remembers.
    let dir = tempfile::TempDir::new().expect("tempdir");
    let path = dir.path().join("config.yaml");
    let state = dir.path().join("state.yaml");
    std::fs::write(&state, "active_feed: 1\n").expect("seed state");
    let (mut wm, _sink) = wm_with_fake_sink();
    set_kvm(&mut wm, false);
    wm.set_app_config(two_source_config());
    wm.set_config_path(path, None);
    wm.open_settings_panel(Section::Sources);
    wm.set_device_names(vec!["A".into(), "B".into()]);
    wm.settings_panel.working_mut().devices.swap(0, 1);
    wm.settings_panel.mark_edited();
    wm.active_feed = 1;

    wm.apply_panel_action(crate::settings_panel::PanelAction::SaveRequested);
    wait_for_save(&mut wm, "save");

    assert_eq!(wm.settings_panel.status(), Some(&Ok(())));
    assert_eq!(
        device_manager::load_state(state.to_str().expect("utf8")),
        Some(1),
        "a --source copy's save must not remap the remembered feed"
    );
}

fn wm_running(cfg: pouncelot_config::AppConfig) -> WindowManager {
    let mut wm = wm_with_devices(cfg.devices.len());
    wm.set_app_config(cfg);
    wm
}

fn saved_with(edit: impl FnOnce(&mut pouncelot_config::AppConfig)) -> pouncelot_config::AppConfig {
    let mut cfg = two_source_config();
    edit(&mut cfg);
    cfg
}

fn key(code: KeyCode) -> Option<crate::input::ParsedKey> {
    Some(crate::input::ParsedKey { code, required_modifier: None })
}

fn pause_for_debounce() {
    std::thread::sleep(Duration::from_millis(60));
}

#[test]
fn live_apply_hotkeys_replace_menu_keys_settings_key_and_hints() {
    let mut wm = wm_running(two_source_config());
    assert_eq!(wm.menu_keys.feeds, key(KeyCode::F2));
    let report = wm.apply_saved_config(&saved_with(|c| {
        c.input.feed_menu_key = "F4".into();
        c.input.app_menu_key = "F5".into();
        c.input.settings_key = "F6".into();
    }));
    assert_eq!(report.applied, vec!["hotkeys".to_string()]);
    assert!(report.restart.is_empty());
    assert_eq!(wm.menu_keys.feeds, key(KeyCode::F4));
    assert_eq!(wm.menu_keys.apps, key(KeyCode::F5));
    assert_eq!(wm.settings_key, key(KeyCode::F6));
    assert_eq!(
        (wm.feed_menu_key_hint.as_str(), wm.app_menu_key_hint.as_str(), wm.settings_key_hint.as_str()),
        ("F4", "F5", "F6")
    );
    assert!(wm.list_sections_dirty);
}

#[test]
fn live_apply_unparseable_settings_key_disables_the_hotkey_without_panicking() {
    let mut wm = wm_running(two_source_config());
    wm.apply_saved_config(&saved_with(|c| c.input.settings_key = "NotAKey".into()));
    assert_eq!(wm.settings_key, None);
}

#[test]
fn live_apply_input_routing_reaches_the_input_manager() {
    let mods = crate::input::ModifiersState::default();
    let mut wm = wm_running(two_source_config());
    assert_eq!(wm.input_manager.process_key(KeyCode::Tab, mods, None), Some(crate::input::InputEvent::CycleNext));

    let report = wm.apply_saved_config(&saved_with(|c| {
        c.input.cycling.next_key = "F9".into();
        c.input.numeric_keys.mapping.insert("x".into(), 3);
        c.input.edge_detection.sensitivity = 50;
    }));
    assert_eq!(report.applied, vec!["input routing".to_string()]);

    pause_for_debounce();
    assert_eq!(wm.input_manager.process_key(KeyCode::F9, mods, None), Some(crate::input::InputEvent::CycleNext));
    pause_for_debounce();
    assert_eq!(wm.input_manager.process_key(KeyCode::Tab, mods, None), None, "old cycling key released");
    pause_for_debounce();
    assert_eq!(
        wm.input_manager.process_key(KeyCode::KeyX, mods, Some("x")),
        Some(crate::input::InputEvent::FeedSwitch(3))
    );
    // Edge width 50: x = 40 is inside the left edge zone (default 20 is not).
    wm.input_manager.process_mouse_motion(40.0, 500.0, 1000.0, 1000.0);
    assert!(wm.input_manager.active_edges().contains(&Edge::Left));
}

#[test]
fn live_apply_input_config_keeps_modifiers_and_active_edges() {
    let mut wm = wm_running(two_source_config());
    wm.input_manager.update_modifiers(crate::input::ModifiersState::new(true, false, false, false));
    wm.input_manager.process_mouse_motion(10.0, 500.0, 1000.0, 1000.0);
    assert!(wm.input_manager.active_edges().contains(&Edge::Left));
    wm.apply_saved_config(&saved_with(|c| c.input.edge_detection.sensitivity = 30));
    assert!(wm.input_manager.modifiers().shift_key());
    assert!(wm.input_manager.active_edges().contains(&Edge::Left));
}

#[test]
fn live_apply_cursor_dot_flags() {
    let mut wm = wm_running(two_source_config());
    assert!(wm.cursor_dot.enabled && wm.cursor_dot.enabled_in_kvm);
    let report = wm.apply_saved_config(&saved_with(|c| c.input.cursor_dot = false));
    assert_eq!(report.applied, vec!["cursor dot".to_string()]);
    assert!(!wm.cursor_dot.enabled && wm.cursor_dot.enabled_in_kvm);
    wm.apply_saved_config(&saved_with(|c| {
        c.input.cursor_dot = false;
        c.input.cursor_dot_in_kvm = false;
    }));
    assert!(!wm.cursor_dot.enabled_in_kvm);
}

/// The pointer dot's visibility: the master switch off means never; while
/// controlling, the in-kvm switch decides (whatever the system pointer
/// does); otherwise the dot stands in for the hidden system pointer.
#[test]
fn dot_is_shown_follows_the_switches_and_the_control_state() {
    let (mut wm, _sink) = wm_with_fake_sink();
    // (name, dot on, dot in KVM, controlling, system pointer visible, shown)
    let rows: &[(&str, bool, bool, bool, bool, bool)] = &[
        // Master switch off: never shown, whatever else says.
        ("off, not controlling, pointer hidden", false, true, false, false, false),
        ("off, not controlling, pointer visible", false, true, false, true, false),
        ("off, controlling, in-kvm on, pointer hidden", false, true, true, false, false),
        ("off, controlling, in-kvm off, pointer visible", false, false, true, true, false),
        // On and not controlling: only while the system pointer is hidden.
        ("on, not controlling, pointer hidden", true, false, false, false, true),
        ("on, not controlling, pointer visible", true, true, false, true, false),
        // Controlling: the in-kvm switch decides, whatever the pointer is.
        ("on, controlling, in-kvm on, pointer hidden", true, true, true, false, true),
        ("on, controlling, in-kvm on, pointer visible", true, true, true, true, true),
        ("on, controlling, in-kvm off, pointer hidden", true, false, true, false, false),
        ("on, controlling, in-kvm off, pointer visible", true, false, true, true, false),
    ];
    for (name, enabled, in_kvm, controlling, cursor_visible, expected) in rows {
        wm.cursor_dot.enabled = *enabled;
        wm.cursor_dot.enabled_in_kvm = *in_kvm;
        set_kvm(&mut wm, *controlling);
        wm.cursor_visible = *cursor_visible;
        assert_eq!(wm.dot_is_shown(), *expected, "{name}");
    }
}

/// The cursor visibility decision: `None` while controlling (the pointer
/// belongs to the target), else the current visibility state.
#[test]
fn cursor_visibility_decision_is_none_while_controling_and_some_otherwise() {
    let (mut wm, _sink) = wm_with_fake_sink();
    // wm_with_fake_sink turns control on; turn it off for the first part.
    set_kvm(&mut wm, false);

    // Control off: the decision is the current visibility state.
    wm.cursor_visible = false;
    assert_eq!(wm.cursor_visibility_decision(), Some(false));
    wm.cursor_visible = true;
    assert_eq!(wm.cursor_visibility_decision(), Some(true));

    // Control on: no visibility change is applied (None).
    set_kvm(&mut wm, true);
    wm.cursor_visible = false;
    assert_eq!(
        wm.cursor_visibility_decision(),
        None,
        "controlling: the decision is None regardless of cursor_visible"
    );
    wm.cursor_visible = true;
    assert_eq!(
        wm.cursor_visibility_decision(),
        None,
        "controlling: the decision is None regardless of cursor_visible"
    );
}

#[test]
fn live_apply_screenshot_directory() {
    let mut wm = wm_running(two_source_config());
    assert_eq!(wm.config.screenshot_directory, None);
    let report = wm.apply_saved_config(&saved_with(|c| c.window.screenshot_directory = Some("/tmp/shots".into())));
    assert_eq!(report.applied, vec!["screenshot folder".to_string()]);
    assert_eq!(wm.config.screenshot_directory.as_deref(), Some("/tmp/shots"));
    // Cleared again.
    wm.apply_saved_config(&two_source_config());
    assert_eq!(wm.config.screenshot_directory, None);
}

#[test]
fn live_apply_show_frame_rate() {
    let mut wm = wm_running(two_source_config());
    wm.overlay = Some(crate::overlay::Overlay::default());
    // Replaced before the display was switched on: not counted.
    wm.set_drop_counter(Arc::new(std::sync::atomic::AtomicU64::new(40)));
    let report = wm.apply_saved_config(&saved_with(|c| c.window.show_frame_rate = true));
    assert_eq!(report.applied, vec!["frame rate display".to_string()]);
    assert!(report.restart.is_empty());
    assert!(wm.overlay.as_ref().unwrap().has_telemetry());
    wm.update_instability_indicator();
    let overlay = wm.overlay.as_mut().unwrap();
    overlay.tick_frame_rate(Instant::now() + Duration::from_millis(1500));
    assert_eq!(overlay.telemetry_text(), "0 fps");
    let report = wm.apply_saved_config(&saved_with(|c| c.window.show_frame_rate = false));
    assert_eq!(report.applied, vec!["frame rate display".to_string()]);
    assert!(report.restart.is_empty());
    assert!(!wm.overlay.as_ref().unwrap().has_telemetry());
}

#[test]
fn live_apply_toggle_window_of_the_first_source() {
    let mut running = two_source_config();
    running.devices[0].kvm = Some(pouncelot_config::KvmConfig::default());
    let mut wm = wm_running(running.clone());
    let mut saved = running.clone();
    saved.devices[0].kvm.as_mut().unwrap().toggle_window = 2.5;
    let report = wm.apply_saved_config(&saved);
    assert_eq!(report.applied, vec!["Right Ctrl press window".to_string()]);
    assert_eq!(wm.gesture_detector.window_duration(), Duration::from_secs_f64(2.5));
    // Source 2 gains a KVM block with its own window.
    saved.devices[1].kvm = Some(pouncelot_config::KvmConfig { toggle_window: 9.0, ..Default::default() });
    let report = wm.apply_saved_config(&saved);
    // Adding a KVM block to source 2 is a port change (restart), not a toggle change.
    assert_eq!(wm.gesture_detector.window_duration(), Duration::from_secs_f64(2.5));
    assert_eq!(report.restart, vec!["Serial port of \"B\"".to_string()]);
}

#[test]
fn live_apply_color_settings_rebuild_the_per_source_tables() {
    let mut wm = wm_running(two_source_config());
    wm.set_device_matrices(vec![device_manager::YuvColorMatrix::Bt601; 2]);
    wm.set_device_ranges(vec![device_manager::YuvColorRange::Full; 2]);
    let report = wm.apply_saved_config(&saved_with(|c| {
        c.devices[1].yuv_color_matrix = device_manager::YuvColorMatrix::Bt709;
        c.devices[1].yuv_color_range = device_manager::YuvColorRange::Limited;
    }));
    assert_eq!(report.applied, vec!["colour settings".to_string()]);
    assert!(report.restart.is_empty());
    assert_eq!(wm.device_matrices, vec![device_manager::YuvColorMatrix::Bt601, device_manager::YuvColorMatrix::Bt709]);
    assert_eq!(wm.device_ranges, vec![device_manager::YuvColorRange::Full, device_manager::YuvColorRange::Limited]);
}

#[test]
fn live_apply_gamestream_source_colours_stay_forced() {
    let mut cfg = two_source_config();
    cfg.devices[1].by_id.clear();
    cfg.devices[1].gamestream = Some(pouncelot_config::GameStreamConfig { host: "h".into(), ..Default::default() });
    let mut wm = wm_running(cfg.clone());
    let mut saved = cfg;
    saved.devices[0].yuv_color_matrix = device_manager::YuvColorMatrix::Bt709;
    wm.apply_saved_config(&saved);
    assert_eq!(wm.device_matrices[1], device_manager::YuvColorMatrix::Bt709);
    assert_eq!(wm.device_ranges[1], device_manager::YuvColorRange::Limited);
}

#[test]
fn live_apply_reports_restart_reasons_and_keeps_running_baseline() {
    let mut wm = wm_running(two_source_config());
    let report = wm.apply_saved_config(&saved_with(|c| {
        c.window.width = 800;
        c.input.feed_menu_key = "F4".into();
    }));
    assert_eq!(report.applied, vec!["hotkeys".to_string()]);
    assert_eq!(report.restart, vec!["window settings".to_string()]);
    // A later hotkey-only save still reports the pending window change.
    let report = wm.apply_saved_config(&saved_with(|c| {
        c.window.width = 800;
        c.input.feed_menu_key = "F7".into();
    }));
    assert_eq!(report.restart, vec!["window settings".to_string()]);
    assert_eq!(wm.menu_keys.feeds, key(KeyCode::F7));
    assert_eq!(wm.running_config.window.width, two_source_config().window.width);
}

#[test]
fn live_apply_source_changes_apply_live() {
    let mut wm = wm_running(two_source_config());
    wm.set_device_names(vec!["A".into(), "B".into()]);
    wm.active_feed = 1;
    let report = wm.apply_saved_config(&saved_with(|c| {
        c.devices.reverse();
        c.devices.push(pouncelot_config::ConfigDevice::with_defaults("C", "/dev/v4l/by-id/c"));
    }));
    // The reorder applies live; only the new source's audio needs a
    // restart until the live path opens audio. The colour settings are
    // listed too: the per-source colour list changed length with the
    // new source (apply_sources rebuilds it again anyway).
    assert_eq!(report.restart, vec!["audio for new source \"C\"".to_string()]);
    assert_eq!(report.applied, vec!["colour settings".to_string(), "Sources".to_string()]);
    // The runtime follows the saved list: names, count, active by name.
    assert_eq!(wm.device_names, vec!["B".to_string(), "A".to_string(), "C".to_string()]);
    assert_eq!(wm.device_count, 3);
    // Active was B (index 1); B is now at index 0 and stays active.
    assert_eq!(wm.active_feed, 0);
    assert_eq!(wm.device_name, "B");
    // The merged baseline is the new list.
    let names: Vec<_> = wm.running_config.devices.iter().map(|d| d.name.clone()).collect();
    assert_eq!(names, vec!["B", "A", "C"]);
}

#[test]
fn live_source_reorder_follows_active_by_name_and_notifies_capture() {
    let (mut wm, _sink) = wm_with_fake_sink();
    set_kvm(&mut wm, false);
    wm.set_app_config(two_source_config());
    wm.set_device_names(vec!["A".into(), "B".into()]);
    wm.active_feed = 1; // running on B
    let (tx, rx) = crossbeam::channel::unbounded();
    wm.set_feed_switch_tx(tx);

    let report = wm.apply_saved_config(&saved_with(|c| c.devices.reverse()));

    assert_eq!(report.restart, Vec::<String>::new());
    assert_eq!(wm.active_feed(), 0, "active source B moved to index 0");
    assert_eq!(wm.device_name, "B");
    assert_eq!(wm.device_count, 2);
    match rx.try_recv() {
        Ok(crate::live_apply::CaptureCommand::ApplySources { epoch, devices, active }) => {
            assert_eq!(epoch, 1);
            let names: Vec<_> = devices.iter().map(|d| d.name.as_str()).collect();
            assert_eq!(names, ["B", "A"]);
            assert_eq!(active, Some(0));
        }
        other => panic!("expected ApplySources, got {other:?}"),
    }
}

#[test]
fn live_source_removal_of_the_active_source_disarms_panel_resume() {
    let (mut wm, _sink) = wm_with_fake_sink();
    set_kvm(&mut wm, false);
    wm.set_app_config(two_source_config());
    wm.set_device_names(vec!["A".into(), "B".into()]);
    wm.active_feed = 1; // running on B
    wm.panel_resume_kvm = true;
    wm.set_app_list(true, vec![crate::app_menu::AppMenuItem { app_id: 1, title: "Desktop".into() }], Some("Desktop".into()));
    let (tx, rx) = crossbeam::channel::unbounded();
    wm.set_feed_switch_tx(tx);

    let report = wm.apply_saved_config(&saved_with(|c| c.devices.retain(|d| d.name != "B")));
    assert!(!wm.app_menu.feed_active, "the removed host's app menu is cleared");
    assert_eq!(wm.app_menu.current, None);

    assert_eq!(report.restart, Vec::<String>::new());
    assert_eq!(wm.active_feed(), 0, "active falls back to feed 0");
    assert_eq!(wm.device_name, "A");
    assert!(!wm.panel_resume_kvm, "closing the panel must not re-enable KVM on a different PC");
    match rx.try_recv() {
        Ok(crate::live_apply::CaptureCommand::ApplySources { devices, active, .. }) => {
            let names: Vec<_> = devices.iter().map(|d| d.name.as_str()).collect();
            assert_eq!(names, ["A"]);
            assert_eq!(active, Some(0));
        }
        other => panic!("expected ApplySources, got {other:?}"),
    }
}

#[test]
fn live_source_with_a_new_address_under_the_same_name_disarms_panel_resume() {
    let (mut wm, _sink) = wm_with_fake_sink();
    set_kvm(&mut wm, false);
    let at = |host: &str| {
        let mut config = two_source_config();
        config.devices[1].by_id = String::new();
        config.devices[1].vnc = Some(pouncelot_config::VncConfig { host: host.into(), ..Default::default() });
        config
    };
    wm.set_app_config(at("first"));
    wm.set_device_names(vec!["A".into(), "B".into()]);
    wm.active_feed = 1;
    wm.panel_resume_kvm = true;

    wm.apply_sources(&at("first").devices, &at("second").devices);

    assert_eq!(wm.active_feed(), 1, "still the source called B");
    assert!(!wm.panel_resume_kvm, "B is another computer now");
}

#[test]
fn live_source_removal_of_all_clears_the_list() {
    let (mut wm, _sink) = wm_with_fake_sink();
    set_kvm(&mut wm, false);
    wm.set_app_config(two_source_config());
    wm.set_device_names(vec!["A".into(), "B".into()]);
    wm.active_feed = 1;
    wm.last_frame = Some((1, 1, vec![0], vec![0]));
    let (tx, rx) = crossbeam::channel::unbounded();
    wm.set_feed_switch_tx(tx);

    let report = wm.apply_saved_config(&saved_with(|c| c.devices.clear()));

    assert_eq!(report.restart, Vec::<String>::new());
    assert_eq!(wm.device_count, 0);
    assert!(wm.last_frame.is_none(), "no frame survives the last source leaving");
    assert!(!wm.panel_resume_kvm);
    match rx.try_recv() {
        Ok(crate::live_apply::CaptureCommand::ApplySources { devices, active, .. }) => {
            assert!(devices.is_empty());
            assert_eq!(active, None);
        }
        other => panic!("expected ApplySources, got {other:?}"),
    }
}

#[test]
fn apply_sources_moves_the_control_status_to_the_new_active_source() {
    // Source A is a GameStream feed with control on, B is a plain capture
    // card (see-only). A is active, so the overlay shows "Connected".
    // Removing A makes B the active source: the status must follow the
    // new source instead of keeping the removed one's.
    let mut cfg = two_source_config();
    cfg.devices[0].gamestream =
        Some(pouncelot_config::GameStreamConfig { host: "h".into(), ..Default::default() });
    cfg.devices[0].kvm = Some(pouncelot_config::KvmConfig { enabled: true, ..Default::default() });
    let mut wm = wm_running(cfg.clone());
    wm.overlay = Some(crate::overlay::Overlay::default());
    let mut manager = KvmManager::new(&cfg.devices, Arc::new(InputRegistry::new()));
    manager.switch_target(0).expect("the first target is valid");
    wm.set_kvm_manager(manager);
    wm.update_kvm_connection_status();
    assert_eq!(
        wm.overlay.as_ref().unwrap().kvm_connection_status.as_deref(),
        Some("Connected"),
        "the controllable source shows Connected"
    );

    wm.apply_saved_config(&saved_with(|c| c.devices.retain(|d| d.name != "A")));

    assert_eq!(
        wm.overlay.as_ref().unwrap().kvm_connection_status.as_deref(),
        Some("See-only"),
        "the overlay must show the new active source's control status"
    );

    wm.apply_saved_config(&saved_with(|c| c.devices.clear()));
    assert_eq!(
        wm.overlay.as_ref().unwrap().kvm_connection_status.as_deref(),
        Some("Disconnected"),
        "no source is left"
    );
}

#[test]
fn pending_apply_sources_is_retried_from_the_event_loop() {
    let (mut wm, _sink) = wm_with_fake_sink();
    set_kvm(&mut wm, false);
    wm.set_app_config(two_source_config());
    wm.set_device_names(vec!["A".into(), "B".into()]);
    // Bounded channel pre-filled: the apply cannot be sent right away.
    let (tx, rx) = crossbeam::channel::bounded(1);
    tx.try_send(crate::live_apply::CaptureCommand::Switch { feed: 0, seq: 0 }).expect("fill");
    wm.set_feed_switch_tx(tx);

    wm.apply_saved_config(&saved_with(|c| c.devices.reverse()));

    // The apply is kept pending, not dropped.
    assert!(matches!(
        wm.pending_capture_apply,
        Some(crate::live_apply::CaptureCommand::ApplySources { .. })
    ));
    // The older queued command is still first; the apply waits behind it.
    assert!(matches!(
        rx.try_recv(),
        Ok(crate::live_apply::CaptureCommand::Switch { feed: 0, .. })
    ));

    // The about_to_wait retry delivers it once the channel has room.
    wm.retry_pending_capture_apply();
    assert!(wm.pending_capture_apply.is_none());
    match rx.try_recv() {
        Ok(crate::live_apply::CaptureCommand::ApplySources { epoch, devices, active }) => {
            assert_eq!(epoch, 1);
            let names: Vec<_> = devices.iter().map(|d| d.name.as_str()).collect();
            assert_eq!(names, ["B", "A"]);
            assert_eq!(active, Some(1));
        }
        other => panic!("expected ApplySources, got {other:?}"),
    }
}

/// A window with sources A, B and C on the first one, whose capture queue has
/// room for one command and is full.
fn wm_with_full_capture_queue() -> (WindowManager, crossbeam::channel::Receiver<crate::live_apply::CaptureCommand>) {
    let mut wm = wm_with_devices(3);
    let (tx, rx) = crossbeam::channel::bounded(1);
    tx.try_send(crate::live_apply::CaptureCommand::Switch { feed: 0, seq: 0 }).expect("fill");
    wm.set_feed_switch_tx(tx);
    (wm, rx)
}

/// The keyboard already goes to the new source, so the picture must follow,
/// however long the capture thread is busy.
#[test]
fn a_switch_that_finds_the_queue_full_is_sent_later() {
    let (mut wm, rx) = wm_with_full_capture_queue();
    wm.switch_feed(2);
    wm.retry_pending_capture_apply(); // still full
    wm.switch_feed(3); // the newer switch wins
    let latest = wm.switch_seq;
    rx.try_recv().expect("the command that filled the queue");
    wm.retry_pending_capture_apply();
    match rx.try_recv() {
        Ok(crate::live_apply::CaptureCommand::Switch { feed, seq }) => {
            assert_eq!((feed, seq), (wm.active_feed, latest));
            assert_eq!(feed, 2);
        }
        other => panic!("expected the last switch, got {other:?}"),
    }
    wm.retry_pending_capture_apply();
    assert!(rx.try_recv().is_err(), "sent once");
}

/// The user has left the source of the waiting switch: it is not opened first.
#[test]
fn a_newer_switch_replaces_a_waiting_one_when_there_is_room_again() {
    let (mut wm, rx) = wm_with_full_capture_queue();
    wm.switch_feed(2);
    rx.try_recv().expect("the command that filled the queue");
    wm.switch_feed(3);
    match rx.try_recv() {
        Ok(crate::live_apply::CaptureCommand::Switch { feed, .. }) => assert_eq!(feed, 2),
        other => panic!("expected the newer switch, got {other:?}"),
    }
    wm.retry_pending_capture_apply();
    assert!(rx.try_recv().is_err(), "the older switch is gone");
}

/// The number of a waiting switch belongs to the old list; the new list
/// brings its own active source.
#[test]
fn a_new_source_list_drops_a_waiting_switch() {
    let (mut wm, rx) = wm_with_full_capture_queue();
    wm.switch_feed(2);
    rx.try_recv().expect("the command that filled the queue");
    let devices = two_source_config().devices;
    wm.send_capture_apply(crate::live_apply::CaptureCommand::ApplySources { epoch: 1, devices, active: Some(0) });
    assert!(matches!(rx.try_recv(), Ok(crate::live_apply::CaptureCommand::ApplySources { .. })));
    wm.retry_pending_capture_apply();
    assert!(rx.try_recv().is_err(), "nothing follows the list");
}

#[test]
fn switch_feed_folds_into_a_pending_apply_instead_of_overtaking() {
    let (mut wm, _sink) = wm_with_fake_sink();
    set_kvm(&mut wm, false);
    wm.set_app_config(two_source_config());
    wm.set_device_names(vec!["A".into(), "B".into()]);
    let (tx, rx) = crossbeam::channel::bounded(1);
    tx.try_send(crate::live_apply::CaptureCommand::Switch { feed: 0, seq: 0 }).expect("fill");
    wm.set_feed_switch_tx(tx);

    wm.apply_saved_config(&saved_with(|c| c.devices.reverse()));
    assert!(wm.pending_capture_apply.is_some());

    // Switch to feed 2 (index 1): the pending apply must not be overtaken;
    // the switch folds into its active index instead.
    wm.switch_feed(2);
    assert!(wm.pending_capture_apply.is_some(), "still pending");
    assert!(matches!(
        rx.try_recv(),
        Ok(crate::live_apply::CaptureCommand::Switch { feed: 0, .. })
    ));
    wm.retry_pending_capture_apply();
    match rx.try_recv() {
        Ok(crate::live_apply::CaptureCommand::ApplySources { active, .. }) => {
            assert_eq!(active, Some(1), "the switch folded into the pending apply");
        }
        other => panic!("expected ApplySources, got {other:?}"),
    }
    assert_eq!(wm.active_feed(), 1);
}

#[test]
fn hotkey_only_save_applies_without_a_restart_prompt() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let path = dir.path().join("config.yaml");
    let (mut wm, _sink) = wm_with_fake_sink();
    set_kvm(&mut wm, false);
    wm.set_app_config(two_source_config());
    wm.set_config_path(path.clone(), None);
    wm.open_settings_panel(Section::Sources);
    wm.settings_panel.working_mut().input.feed_menu_key = "F4".into();
    wm.settings_panel.mark_edited();
    wm.apply_panel_action(crate::settings_panel::PanelAction::SaveRequested);
    wait_for_save(&mut wm, "save");
    assert_eq!(wm.settings_panel.status(), Some(&Ok(())));
    assert!(!wm.settings_panel.restart_needed());
    assert_eq!(wm.settings_panel.apply_report().applied, vec!["hotkeys".to_string()]);
    assert_eq!(wm.menu_keys.feeds, key(KeyCode::F4), "live without restart");
}

#[test]
fn window_save_lists_its_reason_and_a_later_hotkey_save_keeps_it() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let path = dir.path().join("config.yaml");
    let (mut wm, _sink) = wm_with_fake_sink();
    set_kvm(&mut wm, false);
    wm.set_app_config(two_source_config());
    wm.set_config_path(path.clone(), None);
    wm.open_settings_panel(Section::Sources);

    wm.settings_panel.working_mut().window.width = 800;
    wm.settings_panel.mark_edited();
    wm.apply_panel_action(crate::settings_panel::PanelAction::SaveRequested);
    wait_for_save(&mut wm, "window save");
    assert!(wm.settings_panel.restart_needed());
    assert_eq!(wm.settings_panel.apply_report().restart, vec!["window settings".to_string()]);

    wm.settings_panel.working_mut().input.feed_menu_key = "F4".into();
    wm.settings_panel.mark_edited();
    wm.apply_panel_action(crate::settings_panel::PanelAction::SaveRequested);
    wait_for_save(&mut wm, "hotkey save");
    assert_eq!(wm.settings_panel.apply_report().restart, vec!["window settings".to_string()]);
    assert_eq!(wm.settings_panel.apply_report().applied, vec!["hotkeys".to_string()]);
    assert_eq!(wm.menu_keys.feeds, key(KeyCode::F4));
}

#[test]
fn save_with_validation_errors_never_starts_a_worker() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let path = dir.path().join("config.yaml");
    let (mut wm, _sink) = wm_with_fake_sink();
    set_kvm(&mut wm, false);
    wm.set_app_config(two_source_config());
    wm.set_config_path(path.clone(), None);
    wm.open_settings_panel(Section::Sources);
    wm.settings_panel.working_mut().devices[0].name.clear();
    wm.settings_panel.mark_edited();
    wm.apply_panel_action(crate::settings_panel::PanelAction::SaveRequested);
    assert!(wm.save_rx.is_none());
    assert!(matches!(wm.settings_panel.status(), Some(Err(_))));
    assert!(!path.exists());
}

#[test]
fn external_edit_prompts_then_overwrite_saves() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let path = dir.path().join("config.yaml");
    std::fs::write(&path, "devices: []\n").expect("write");
    let (mut wm, _sink) = wm_with_fake_sink();
    set_kvm(&mut wm, false);
    wm.set_app_config(two_source_config());
    wm.set_config_path(path.clone(), Some(device_manager::fingerprint(&path)));
    wm.open_settings_panel(Section::Sources);
    std::fs::write(&path, "devices: []\n# hand edit\n").expect("edit");
    wm.settings_panel.working_mut().devices[0].enabled = false;
    wm.settings_panel.mark_edited();

    wm.apply_panel_action(crate::settings_panel::PanelAction::SaveRequested);
    wait_for_save(&mut wm, "save");
    assert!(wm.settings_panel.is_conflict());
    assert!(wm.settings_panel.is_dirty());
    assert_eq!(std::fs::read_to_string(&path).expect("read"), "devices: []\n# hand edit\n");

    let action = wm.settings_panel.resolve_conflict(true);
    assert_eq!(action, crate::settings_panel::PanelAction::SaveOverwriteRequested);
    wm.apply_panel_action(action);
    wait_for_save(&mut wm, "overwrite save");
    assert_eq!(wm.settings_panel.status(), Some(&Ok(())));
    let loaded = device_manager::load_config(path.to_str().expect("utf8")).expect("load");
    assert!(!loaded.devices[0].enabled);
}

#[test]
fn feeds_list_ends_with_the_add_sources_row_that_opens_settings() {
    use crate::feed_menu::{FeedInfo, FeedKind, ListAction, ListKind, ADD_SOURCES_LABEL};

    let (mut wm, _sink) = wm_with_fake_sink();
    set_kvm(&mut wm, false);
    let feeds = ["A", "B"]
        .iter()
        .map(|n| FeedInfo { name: n.to_string(), kind: FeedKind::Capture })
        .collect();
    let (tx, rx) = crossbeam::channel::unbounded();
    wm.set_feeds(feeds, tx, rx);

    assert!(wm.apply_list_action(ListAction::Open(ListKind::Feeds)));
    let last = wm.list_sections_cache.last().and_then(|s| s.rows.last());
    assert_eq!(last.map(|r| r.label.as_str()), Some(ADD_SOURCES_LABEL));

    // Select the last row (A, B, add-sources) and pick it.
    assert!(wm.apply_list_action(ListAction::Move(-1)));
    assert!(wm.apply_list_action(ListAction::Pick));
    assert!(!wm.list_menu.is_open());
    assert!(wm.settings_panel_open());
    assert_eq!(wm.settings_panel.section(), Section::Sources);
}

#[test]
fn feeds_list_with_no_feeds_still_offers_add_sources() {
    use crate::feed_menu::{ListAction, ListKind};
    let (mut wm, _sink) = wm_with_fake_sink();
    set_kvm(&mut wm, false);
    assert!(wm.apply_list_action(ListAction::Open(ListKind::Feeds)));
    assert!(wm.apply_list_action(ListAction::Pick));
    assert!(wm.settings_panel_open());
}

// ---- Plan E4: open settings while a feed waits for a password ----

/// A WindowManager whose overlay carries `status`, with `cfg` as both
/// the running and the full config, and KVM `kvm_active`.
fn wm_with_status(
    cfg: pouncelot_config::AppConfig,
    status: NetworkFeedStatus,
    kvm_active: bool,
) -> WindowManager {
    let (mut wm, _sink) = wm_with_fake_sink();
    set_kvm(&mut wm, kvm_active);
    wm.set_app_config(cfg);
    wm.overlay = Some(crate::overlay::Overlay::default());
    wm.set_network_status(Some(status));
    wm
}

/// Two sources, the first disabled: the runtime (enabled) list is
/// ["Waiting"], so active feed 0 is the second row of the full config.
fn cfg_with_disabled_source_before() -> pouncelot_config::AppConfig {
    let mut cfg = pouncelot_config::AppConfig::default();
    cfg.devices = vec![
        pouncelot_config::ConfigDevice::with_defaults("Old", "/dev/v4l/by-id/old"),
        pouncelot_config::ConfigDevice::with_defaults("Waiting", "/dev/v4l/by-id/wait"),
    ];
    cfg.devices[0].enabled = false;
    cfg.devices[1].id = Some("wait-1".to_string());
    cfg
}

#[test]
fn open_settings_panel_selects_the_waiting_source() {
    // Plan E4: the user came to enter the password, so the panel opens
    // on the source that needs it — found by id, with a disabled
    // source before it in the list.
    let mut wm = wm_with_status(
        cfg_with_disabled_source_before(),
        NetworkFeedStatus::PasswordNeeded,
        false,
    );
    wm.active_feed = 0;
    wm.open_settings_panel(crate::settings_panel::Section::Sources);
    assert_eq!(wm.settings_panel.selected_source(), 1);
}

#[test]
fn open_settings_panel_selects_the_waiting_source_without_ids() {
    // Plan E4: old configs carry no ids — the lookup falls back to
    // the name (`saved_source_is_current` would refuse an idless
    // source, so it is deliberately not used).
    let mut cfg = cfg_with_disabled_source_before();
    cfg.devices[1].id = None;
    let mut wm = wm_with_status(cfg, NetworkFeedStatus::PasswordNeeded, false);
    wm.active_feed = 0;
    wm.open_settings_panel(crate::settings_panel::Section::Sources);
    assert_eq!(wm.settings_panel.selected_source(), 1);
}

// --- R4: the id pass runs before the name pass ----------------------

/// The exact list from the review: a disabled source with the same
/// name and no id, listed first, used to win the selection over the
/// id match behind it.
#[test]
fn open_settings_panel_prefers_the_id_match_over_an_earlier_namesake() {
    let mut cfg = pouncelot_config::AppConfig::default();
    cfg.devices = vec![
        pouncelot_config::ConfigDevice::with_defaults("Waiting", "/dev/v4l/by-id/stale"),
        pouncelot_config::ConfigDevice::with_defaults("Waiting", "/dev/v4l/by-id/wait"),
    ];
    cfg.devices[0].enabled = false; // the disabled namesake carries no id
    cfg.devices[1].id = Some("wait-1".to_string());
    let mut wm = wm_with_status(cfg, NetworkFeedStatus::PasswordNeeded, false);
    wm.active_feed = 0;
    wm.open_settings_panel(crate::settings_panel::Section::Sources);
    assert_eq!(
        wm.settings_panel.selected_source(),
        1,
        "the id match must win over an earlier same-named row"
    );
}

/// Names differ but the ids match: the id pass still finds the row —
/// a source renamed in the config selects by its id.
#[test]
fn open_settings_panel_matches_by_id_when_the_names_differ() {
    let mut cfg = pouncelot_config::AppConfig::default();
    cfg.devices = vec![
        pouncelot_config::ConfigDevice::with_defaults("Waiting", "/dev/v4l/by-id/wait"),
        pouncelot_config::ConfigDevice::with_defaults("Other", "/dev/v4l/by-id/other"),
    ];
    cfg.devices[0].id = Some("wait-1".to_string());
    cfg.devices[1].id = Some("other-1".to_string());
    let mut wm = wm_with_status(cfg, NetworkFeedStatus::PasswordNeeded, false);
    // The running config still carries the old name for the same id.
    wm.running_config.devices[0].name = "Old name".to_string();
    wm.active_feed = 0;
    wm.open_settings_panel(crate::settings_panel::Section::Sources);
    assert_eq!(wm.settings_panel.selected_source(), 0);
}

/// No ids anywhere: the name pass takes an enabled row over a
/// disabled namesake listed earlier.
#[test]
fn open_settings_panel_prefers_an_enabled_row_when_matching_by_name() {
    let mut cfg = pouncelot_config::AppConfig::default();
    cfg.devices = vec![
        pouncelot_config::ConfigDevice::with_defaults("Waiting", "/dev/v4l/by-id/stale"),
        pouncelot_config::ConfigDevice::with_defaults("Waiting", "/dev/v4l/by-id/wait"),
    ];
    cfg.devices[0].enabled = false; // both rows stay idless
    let mut wm = wm_with_status(cfg, NetworkFeedStatus::PasswordNeeded, false);
    wm.active_feed = 0;
    wm.open_settings_panel(crate::settings_panel::Section::Sources);
    assert_eq!(
        wm.settings_panel.selected_source(),
        1,
        "the enabled row the feed actually runs must win"
    );
}

#[test]
fn open_settings_panel_keeps_the_first_source_when_not_found() {
    // Plan E4: the active source is not among the panel's rows — the
    // first source, as today.
    let mut cfg = pouncelot_config::AppConfig::default();
    cfg.devices = vec![
        pouncelot_config::ConfigDevice::with_defaults("A", "/dev/v4l/by-id/a"),
        pouncelot_config::ConfigDevice::with_defaults("B", "/dev/v4l/by-id/b"),
    ];
    let mut wm = wm_with_status(cfg, NetworkFeedStatus::PasswordNeeded, false);
    // The runtime list diverged from the config: the active device is
    // not in the full config.
    wm.running_config.devices[0].name = "Ghost".to_string();
    wm.active_feed = 0;
    wm.open_settings_panel(crate::settings_panel::Section::Sources);
    assert_eq!(wm.settings_panel.selected_source(), 0);
}

#[test]
fn open_settings_panel_does_not_select_in_another_status() {
    // Plan E4: only while the feed waits for a password. A refused
    // login keeps today's behaviour: the first source.
    let mut wm = wm_with_status(
        cfg_with_disabled_source_before(),
        NetworkFeedStatus::LoginRefused,
        false,
    );
    wm.active_feed = 0;
    wm.open_settings_panel(crate::settings_panel::Section::Sources);
    assert_eq!(wm.settings_panel.selected_source(), 0);
}

#[test]
fn open_settings_panel_does_not_select_another_section() {
    // Plan E4: only the Sources section carries the selection.
    let mut wm = wm_with_status(
        cfg_with_disabled_source_before(),
        NetworkFeedStatus::PasswordNeeded,
        false,
    );
    wm.active_feed = 0;
    wm.open_settings_panel(crate::settings_panel::Section::Advanced);
    assert_eq!(wm.settings_panel.selected_source(), 0);
}

#[test]
fn open_settings_panel_keeps_the_selection_when_already_open() {
    // Plan E4: an already open panel keeps its selection — re-opening
    // (F12 again) must not yank the row out from under the user.
    let mut wm = wm_with_status(
        cfg_with_disabled_source_before(),
        NetworkFeedStatus::PasswordNeeded,
        false,
    );
    wm.active_feed = 0;
    wm.open_settings_panel(crate::settings_panel::Section::Sources);
    assert_eq!(wm.settings_panel.selected_source(), 1);
    wm.settings_panel.select_source(0);
    wm.open_settings_panel(crate::settings_panel::Section::Sources);
    assert_eq!(wm.settings_panel.selected_source(), 0);
}

#[test]
fn settings_key_opens_with_kvm_on_while_waiting_for_a_password() {
    // Plan E4: with KVM forwarding on the settings key belongs to the
    // target — except while the feed waits for a password, where the
    // key would go to an offline sink. The routing decision is
    // `settings_key_opens` (tested in settings_panel.rs); this checks
    // the flag the window feeds it.
    let wm = wm_with_status(
        cfg_with_disabled_source_before(),
        NetworkFeedStatus::PasswordNeeded,
        true,
    );
    assert!(wm.overlay_waiting_for_password());
    let wm = wm_with_status(
        cfg_with_disabled_source_before(),
        NetworkFeedStatus::LoginRefused,
        true,
    );
    assert!(!wm.overlay_waiting_for_password());
}

// --- R5: the real key path, KVM on -----------------------------------
//
// `handle_keyboard_input` and winit's `KeyEvent` are both unreachable
// from tests (the fields are crate-private), so these drive the
// handler's own hotkey leg — `settings_hotkey`, the function the
// handler calls — with the same pieces it reads off the event.

/// R5: the settings key through the real key path with KVM forwarding
/// on. While the feed waits for a password the key opens the panel (it
/// would otherwise go to the offline sink).
#[test]
fn settings_key_opens_through_the_key_handler_while_waiting() {
    let mut app = WindowAppHandler::new(wm_with_status(
        cfg_with_disabled_source_before(),
        NetworkFeedStatus::PasswordNeeded,
        true, // KVM on
    ));
    assert!(
        app.settings_hotkey(Some(winit::keyboard::KeyCode::F12), true),
        "the hotkey leg must consume the press"
    );
    assert!(
        app.wm.modal_open(),
        "F12 with KVM on must open the panel while the feed waits"
    );
}

/// R5: and with KVM on a refused login keeps the key with the target —
/// the key path must not open the panel.
#[test]
fn settings_key_does_not_open_through_the_key_handler_on_refusal() {
    let mut app = WindowAppHandler::new(wm_with_status(
        cfg_with_disabled_source_before(),
        NetworkFeedStatus::LoginRefused,
        true, // KVM on
    ));
    assert!(
        !app.settings_hotkey(Some(winit::keyboard::KeyCode::F12), true),
        "the hotkey leg must leave the press to the target"
    );
    assert!(
        !app.wm.modal_open(),
        "with KVM on a refusal keeps the settings key with the target"
    );
}

// --- top bar buttons ---

fn rect(x0: f32, x1: f32) -> Option<egui::Rect> {
    Some(egui::Rect::from_min_max(egui::pos2(x0, 0.0), egui::pos2(x1, 64.0)))
}

/// Bar areas as the overlay reports them: feeds, a gap, then the buttons.
fn test_bar_hits() -> crate::overlay::BarHits {
    crate::overlay::BarHits {
        bar: rect(0.0, 1000.0),
        feeds: rect(0.0, 200.0),
        control: rect(500.0, 600.0),
        settings: rect(700.0, 800.0),
        fullscreen: rect(800.0, 900.0),
        quit: rect(900.0, 1000.0),
        ..Default::default()
    }
}

fn app_with_bar() -> WindowAppHandler {
    let (mut wm, _) = wm_with_fake_sink();
    set_kvm(&mut wm, false);
    wm.bar_hits = test_bar_hits();
    wm.overlay = Some(crate::overlay::Overlay::default());
    WindowAppHandler::new(wm)
}

#[test]
fn bar_action_follows_the_drawn_areas() {
    let hits = test_bar_hits();
    let at = |x: f32| super::bar_action_at(&hits, egui::pos2(x, 30.0));
    assert_eq!(at(550.0), Some(super::BarAction::Control));
    assert_eq!(at(850.0), Some(super::BarAction::Fullscreen));
    assert_eq!(at(950.0), Some(super::BarAction::Quit));
    assert_eq!(at(750.0), None);
    assert_eq!(at(400.0), None);
    assert_eq!(super::bar_action_at(&hits, egui::pos2(950.0, 100.0)), None);
}

#[test]
fn control_click_starts_control_only_with_nothing_in_the_way() {
    let control = egui::pos2(550.0, 30.0);
    let mut app = app_with_bar();
    app.handle_list_click(None, Some(control));
    assert!(app.wm.kvm_active_state());
    assert!(!app.handle_bar_click(egui::pos2(950.0, 30.0)), "during control the bar is dead");

    let mut app = app_with_bar();
    app.wm.apply_list_action(crate::feed_menu::ListAction::Open(crate::feed_menu::ListKind::Feeds));
    assert!(!app.handle_bar_click(control));
    assert!(!app.wm.kvm_active_state());

    let mut app = app_with_bar();
    app.wm.open_settings_panel(Section::Sources);
    assert!(!app.handle_bar_click(control));
}

#[test]
fn saved_gesture_reaches_the_overlay_texts() {
    let mut wm = wm_running(two_source_config());
    wm.overlay = Some(crate::overlay::Overlay::default());
    wm.apply_saved_config(&saved_with(|c| {
        c.input.kvm_gesture = pouncelot_config::KvmGesture::HoldMouseButtons;
        c.input.kvm_hold_seconds = 2.5;
    }));
    assert_eq!(wm.control_gesture, (pouncelot_config::KvmGesture::HoldMouseButtons, 2.5));
}

// --- full screen ---

#[test]
fn fullscreen_key_needs_exactly_its_own_modifier() {
    let none = crate::input::ModifiersState::default();
    let with = |state| crate::input::ModifiersState::from_winit(&state);
    let shift = with(winit::keyboard::ModifiersState::SHIFT);
    let ctrl = with(winit::keyboard::ModifiersState::CONTROL);
    let f = Some(KeyCode::KeyF);
    assert!(super::exact_key_match(key(KeyCode::KeyF), f, none));
    assert!(!super::exact_key_match(key(KeyCode::KeyF), f, ctrl));
    assert!(!super::exact_key_match(key(KeyCode::KeyF), f, shift));
    assert!(!super::exact_key_match(key(KeyCode::KeyF), Some(KeyCode::KeyG), none));
    assert!(!super::exact_key_match(None, f, none));
    let shifted = crate::input::parse_key_name("Shift+F");
    assert!(super::exact_key_match(shifted, f, shift));
    assert!(!super::exact_key_match(shifted, f, none));
    let both = with(winit::keyboard::ModifiersState::SHIFT | winit::keyboard::ModifiersState::CONTROL);
    assert!(!super::exact_key_match(shifted, f, both));
}

#[test]
fn letter_keys_count_by_what_they_type() {
    let typed = |c: &str| winit::keyboard::Key::Character(c.into());
    let at = |code, c| super::hotkey_code(Some(code), &typed(c));
    // Dvorak: F is typed at the Y position, and the F position types U.
    assert_eq!(at(KeyCode::KeyY, "f"), Some(KeyCode::KeyF));
    assert_eq!(at(KeyCode::KeyY, "F"), Some(KeyCode::KeyF));
    assert_eq!(at(KeyCode::KeyF, "u"), Some(KeyCode::KeyU));
    assert_eq!(at(KeyCode::Semicolon, "s"), Some(KeyCode::KeyS));
    // Cyrillic and Greek type no ASCII letter: the position counts.
    assert_eq!(at(KeyCode::KeyF, "\u{430}"), Some(KeyCode::KeyF));
    assert_eq!(at(KeyCode::KeyF, "\u{3c6}"), Some(KeyCode::KeyF));
    let named = winit::keyboard::Key::Named(winit::keyboard::NamedKey::F2);
    assert_eq!(super::hotkey_code(Some(KeyCode::F2), &named), Some(KeyCode::F2));
    assert_eq!(super::hotkey_code(None, &named), None);
}

#[test]
fn a_captured_letter_is_the_typed_one() {
    let mut wm = wm_running(two_source_config());
    wm.open_settings_panel(Section::InputHotkeys);
    wm.settings_panel.arm_capture(crate::settings_sections::Binding::AppMenu);
    let f = winit::keyboard::Key::Character("f".into());
    assert!(wm.route_panel_key(true, false, Some(KeyCode::KeyY), Some(&f), Some("f")));
    assert_eq!(wm.settings_panel.working().input.app_menu_key, "F");
}

#[test]
fn a_held_fullscreen_key_switches_only_once() {
    use winit::keyboard::PhysicalKey::Code;
    let f = Code(KeyCode::KeyF);
    let t = Instant::now();
    let ms = |ms| t + Duration::from_millis(ms);
    let held = || {
        let mut app = app_with_bar();
        app.fullscreen_key_held = Some((f, t));
        app
    };
    // Repeats that look like fresh presses: each one keeps it held.
    let mut app = held();
    for at in [700, 1400, 2100] {
        assert!(app.fullscreen_key_still_held(f, true, ms(at)), "{at}");
    }
    assert!(!app.fullscreen_key_still_held(Code(KeyCode::KeyG), true, ms(2101)), "another key");
    // Its release frees it.
    assert!(!app.fullscreen_key_still_held(f, false, ms(2110)));
    assert!(!app.fullscreen_key_still_held(f, true, ms(2120)));
    // And so does silence, when the release was lost.
    assert!(!held().fullscreen_key_still_held(f, true, ms(1000)));
    // During control the key is the source's.
    let mut app = held();
    set_kvm(&mut app.wm, true);
    assert!(!app.fullscreen_key_still_held(f, true, ms(10)));
}

#[test]
fn fullscreen_key_works_only_with_nothing_in_the_way() {
    let f = Some(KeyCode::KeyF);
    let mut app = app_with_bar();
    assert!(app.fullscreen_hotkey(f, true));
    assert!(!app.fullscreen_hotkey(f, false), "a release or repeat");

    set_kvm(&mut app.wm, true);
    assert!(!app.fullscreen_hotkey(f, true), "control on");
    set_kvm(&mut app.wm, false);
    app.wm.apply_list_action(crate::feed_menu::ListAction::Open(crate::feed_menu::ListKind::Feeds));
    assert!(!app.fullscreen_hotkey(f, true), "list open");
    app.wm.close_list();

    app.wm.show_welcome();
    assert!(!app.fullscreen_hotkey(f, true), "welcome page");

    let mut app = app_with_bar();
    app.wm.open_settings_panel(Section::Sources);
    assert!(!app.fullscreen_hotkey(f, true), "settings panel");

    // A focused text field takes the letter.
    let mut app = app_with_bar();
    let mut text = String::new();
    for _ in 0..2 {
        let _ = crate::egui_look::run_frame(&app.egui_ctx.clone(), egui::RawInput::default(), |ui| {
            ui.text_edit_singleline(&mut text).request_focus();
        });
    }
    assert!(!app.fullscreen_hotkey(f, true), "text field");
}

#[test]
fn double_click_switches_full_screen_only_on_the_empty_bar() {
    let empty = Some(egui::pos2(300.0, 30.0));
    let mut app = app_with_bar();
    assert!(app.handle_bar_double_click(empty));
    assert!(!app.handle_bar_double_click(Some(egui::pos2(100.0, 30.0))), "feed name");
    assert!(!app.handle_bar_double_click(Some(egui::pos2(950.0, 30.0))), "a button");
    assert!(!app.handle_bar_double_click(Some(egui::pos2(300.0, 200.0))), "the picture");
    assert!(!app.handle_bar_double_click(None));
    set_kvm(&mut app.wm, true);
    assert!(!app.handle_bar_double_click(empty));
}

#[test]
fn fullscreen_key_applies_live_and_gives_way() {
    let mut wm = wm_running(two_source_config());
    assert_eq!((wm.fullscreen_key, wm.fullscreen_key_hint.as_str()), (key(KeyCode::KeyF), "F"));
    wm.apply_saved_config(&saved_with(|c| c.input.fullscreen_key = "F11".into()));
    assert_eq!((wm.fullscreen_key, wm.fullscreen_key_hint.as_str()), (key(KeyCode::F11), "F11"));
    wm.apply_saved_config(&saved_with(|c| c.input.cycling.next_key = "F".into()));
    assert_eq!((wm.fullscreen_key, wm.fullscreen_key_hint.as_str()), (None, ""));
}

// --- notice after switching source ---

#[test]
fn source_notice_follows_first_picture_and_switches() {
    let repaint = |wm: &mut WindowManager| {
        wm.sync_top_bar();
        wm.overlay.as_ref().is_some_and(|o| o.needs_repaint())
    };
    let frame = || crate::window::IncomingFrame { width: 1, height: 1, y_plane: vec![0; 4], uv_plane: Vec::new(), switch_seq: 0 };
    let mut wm = wm_with_devices(2);
    wm.overlay = Some(crate::overlay::Overlay::default());
    assert!(!repaint(&mut wm), "nothing before the first picture");
    wm.handle_frame(frame());
    assert!(repaint(&mut wm));
    // Later pictures do not bring it back.
    wm.overlay = Some(crate::overlay::Overlay::default());
    wm.handle_frame(frame());
    assert!(!repaint(&mut wm));

    // A rejected switch leaves no notice behind.
    wm.switch_feed(2);
    assert!(repaint(&mut wm));
    wm.overlay = Some(crate::overlay::Overlay::default());
    if let Some(overlay) = wm.overlay.as_mut() {
        overlay.show_source_notice();
    }
    assert!(wm.on_switch_rejected(0, wm.switch_seq, wm.capture_epoch));
    assert!(!repaint(&mut wm));
}

// --- T5e: a lost picture is dimmed until the next picture ---

#[test]
fn picture_stopped_is_cleared_by_the_next_picture() {
    let mut wm = wm_with_devices(1);
    wm.overlay = Some(crate::overlay::Overlay::default());
    wm.picture_stopped();
    assert!(
        wm.overlay.as_ref().expect("overlay").picture_is_stopped(),
        "the command marks the picture as stopped"
    );
    let frame = crate::window::IncomingFrame { width: 1, height: 1, y_plane: vec![0; 4], uv_plane: Vec::new(), switch_seq: 0 };
    wm.handle_frame(frame);
    assert!(
        !wm.overlay.as_ref().expect("overlay").picture_is_stopped(),
        "the next picture clears the dim"
    );
}

/// The status box in the middle is only for a window without a picture; a
/// lost one stays on screen, dimmed.
#[test]
fn the_overlay_learns_that_a_picture_is_shown() {
    let mut wm = wm_with_devices(1);
    wm.overlay = Some(crate::overlay::Overlay::default());
    let shown = |wm: &WindowManager| wm.overlay.as_ref().expect("overlay").picture_is_shown();
    assert!(!shown(&wm), "nothing has arrived yet");
    wm.handle_frame(crate::window::IncomingFrame { width: 1, height: 1, y_plane: vec![0; 4], uv_plane: Vec::new(), switch_seq: 0 });
    assert!(shown(&wm));
    wm.picture_stopped();
    assert!(shown(&wm), "the last picture stays on screen");
    let mut config = pouncelot_config::AppConfig::default();
    config.devices = vec![pouncelot_config::ConfigDevice::with_defaults("A", "")];
    wm.apply_sources(&config.devices, &[]);
    assert!(!shown(&wm), "no source left, no picture");
}

// --- dragging the window by the bar ---

const EMPTY: egui::Pos2 = egui::pos2(300.0, 30.0);

#[test]
fn drag_starts_only_after_four_points_on_the_empty_bar() {
    let mut wm = app_with_bar().wm;
    assert!(!wm.bar_drag_starts(EMPTY + egui::vec2(50.0, 0.0)), "no press");
    wm.track_bar_press(true, true, EMPTY);
    assert!(!wm.bar_drag_starts(EMPTY + egui::vec2(4.0, 0.0)));
    assert!(wm.bar_drag_starts(EMPTY + egui::vec2(3.0, 3.0)));
    assert!(!wm.bar_drag_starts(EMPTY + egui::vec2(50.0, 0.0)), "starts once");

    for (x, y) in [(100.0, 30.0), (550.0, 30.0), (750.0, 30.0), (950.0, 30.0), (300.0, 200.0)] {
        let pos = egui::pos2(x, y);
        wm.track_bar_press(true, true, pos);
        assert!(!wm.bar_drag_starts(pos + egui::vec2(50.0, 0.0)), "{pos:?}");
    }
    // Released, or a second button pressed, before moving.
    wm.track_bar_press(true, true, EMPTY);
    wm.track_bar_press(true, false, EMPTY);
    assert!(!wm.bar_drag_starts(EMPTY + egui::vec2(50.0, 0.0)));
    wm.track_bar_press(true, true, EMPTY);
    wm.track_bar_press(false, true, EMPTY);
    assert!(!wm.bar_drag_starts(EMPTY + egui::vec2(50.0, 0.0)));
}

#[test]
fn nothing_drags_during_control_or_with_a_list_or_panel_open() {
    let far = EMPTY + egui::vec2(50.0, 0.0);
    let mut wm = app_with_bar().wm;
    wm.track_bar_press(true, true, EMPTY);
    set_kvm(&mut wm, true);
    assert!(!wm.bar_drag_starts(far), "control began during the press");
    set_kvm(&mut wm, false);
    assert!(!wm.bar_drag_starts(far), "and the press is forgotten");

    wm.apply_list_action(crate::feed_menu::ListAction::Open(crate::feed_menu::ListKind::Feeds));
    wm.track_bar_press(true, true, EMPTY);
    assert!(!wm.bar_drag_starts(far));
    wm.close_list();
    wm.open_settings_panel(Section::Sources);
    wm.track_bar_press(true, true, EMPTY);
    assert!(!wm.bar_drag_starts(far));
}

/// Runs the queued events through egui like `render`; returns whether a
/// click and a double click came of them.
fn clicks(wm: &mut WindowManager, ctx: &egui::Context, time: f64) -> (bool, bool) {
    let raw = egui::RawInput {
        time: Some(time),
        events: std::mem::take(&mut wm.pending_egui_events),
        ..Default::default()
    };
    let mut seen = (false, false);
    let _ = crate::egui_look::run_frame(&ctx, raw, |ui| {
        seen = ui.ctx().input(|i| {
            (i.pointer.primary_clicked(), i.pointer.button_double_clicked(egui::PointerButton::Primary))
        });
    });
    seen
}

fn button(wm: &mut WindowManager, pressed: bool, pos: egui::Pos2) {
    wm.track_bar_press(true, pressed, pos);
    wm.push_egui_button(egui::PointerButton::Primary, pressed, pos);
}

#[test]
fn releases_after_stopping_control_with_both_buttons_are_no_click() {
    let quit = egui::pos2(950.0, 30.0);
    let ctx = crate::egui_look::new_context();
    let mut wm = app_with_bar().wm;
    // A click before control, so egui knows the place.
    button(&mut wm, true, quit);
    button(&mut wm, false, quit);
    assert_eq!(clicks(&mut wm, &ctx, 0.0), (true, false));
    // Both buttons go down during control: they are the source's, and
    // their releases come after control stopped.
    wm.set_kvm_state(KvmState::Active);
    wm.set_kvm_state(KvmState::Passive);
    for b in [egui::PointerButton::Primary, egui::PointerButton::Secondary] {
        assert!(!wm.push_egui_button(b, false, quit));
    }
    assert!(wm.pending_egui_events.is_empty());
    assert_eq!(clicks(&mut wm, &ctx, 0.1), (false, false));
    button(&mut wm, true, quit);
    button(&mut wm, false, quit);
    assert_eq!(clicks(&mut wm, &ctx, 5.0), (true, false), "the next click works");
}

#[test]
fn no_drag_with_the_right_button_down_and_a_drag_ends_the_mouse_hold() {
    let far = EMPTY + egui::vec2(50.0, 0.0);
    let mut wm = app_with_bar().wm;
    wm.focused = true;
    let mut input = AppConfig::default();
    input.kvm_gesture = KvmGesture::HoldMouseButtons;
    wm.apply_input_config(&input);
    let t = Instant::now();
    wm.hold_gesture.on_mouse_button(MouseButton::Right, true, None, true, t);
    wm.track_bar_press(true, true, EMPTY);
    assert!(!wm.bar_drag_starts(far));
    wm.hold_gesture.on_mouse_button(MouseButton::Right, false, None, true, t);

    // The left release of a drag never arrives: a right press alone
    // must not be a hold then.
    wm.hold_gesture.on_mouse_button(MouseButton::Left, true, None, true, t);
    wm.track_bar_press(true, true, EMPTY);
    assert!(wm.bar_drag_starts(far));
    wm.hold_gesture.on_mouse_button(MouseButton::Right, true, None, true, t);
    assert!(!hold_fires(&mut wm, t + HOLD));
}

#[test]
fn losing_focus_forgets_a_press_on_the_bar() {
    let ctx = crate::egui_look::new_context();
    let mut wm = app_with_bar().wm;
    wm.set_focused(true);
    button(&mut wm, true, EMPTY);
    wm.set_focused(false);
    assert!(!wm.bar_drag_starts(EMPTY + egui::vec2(50.0, 0.0)));
    assert_eq!(clicks(&mut wm, &ctx, 0.0), (false, false));
    assert!(!ctx.input(|i| i.pointer.any_down()), "egui has no button down");
    // A release that still arrives is no click.
    button(&mut wm, false, EMPTY);
    assert_eq!(clicks(&mut wm, &ctx, 0.1), (false, false));
}

#[test]
fn second_click_on_control_stays_away_from_the_source() {
    let mut app = app_with_bar();
    assert!(app.handle_bar_click(egui::pos2(550.0, 30.0)));
    let now = Instant::now();
    assert!(!app.wm.swallow_second_click(false, true, now), "right button");
    assert!(app.wm.swallow_second_click(true, true, now));
    assert!(app.wm.swallow_second_click(true, false, now + Duration::from_secs(1)), "with its release");
    assert!(!app.wm.swallow_second_click(true, true, now), "only one");
    assert!(!app.wm.swallow_second_click(true, false, now));

    let mut app = app_with_bar();
    assert!(app.handle_bar_click(egui::pos2(550.0, 30.0)));
    let late = Instant::now() + Duration::from_millis(300);
    assert!(!app.wm.swallow_second_click(true, true, late));
    assert!(!app.wm.swallow_second_click(true, false, late));
}

#[test]
fn only_a_second_click_on_control_is_swallowed() {
    let clicked = |down_again: bool| {
        let mut app = app_with_bar();
        app.wm.last_mouse_pos = Some((550.0, 30.0));
        app.wm.egui_buttons_down[egui::PointerButton::Primary as usize] = down_again;
        assert!(app.handle_bar_click(egui::pos2(550.0, 30.0)));
        app.wm
    };
    let now = Instant::now();
    // Already pressed again when control began: a third click is real.
    let mut wm = clicked(true);
    assert!(wm.swallow_second_click(true, false, now));
    assert!(!wm.swallow_second_click(true, true, now));
    // Elsewhere, or after control stopped, it is a click of its own.
    let mut wm = clicked(false);
    wm.last_mouse_pos = Some((550.0, 300.0));
    assert!(!wm.swallow_second_click(true, true, now));
    let mut wm = clicked(false);
    wm.set_kvm_state(KvmState::Passive);
    assert!(!wm.swallow_second_click(true, true, now));
    assert!(!wm.swallow_second_click(true, false, now));
}

#[test]
fn losing_focus_forgets_a_press_anywhere() {
    let ctx = crate::egui_look::new_context();
    let mut wm = app_with_bar().wm;
    wm.set_focused(true);
    let quit = egui::pos2(950.0, 30.0);
    button(&mut wm, true, quit);
    wm.set_focused(false);
    wm.set_focused(true);
    button(&mut wm, false, quit);
    assert_eq!(clicks(&mut wm, &ctx, 0.0), (false, false));
    assert!(!ctx.input(|i| i.pointer.any_down()));
}

#[test]
fn a_drag_is_no_click_and_the_next_clicks_work() {
    let ctx = crate::egui_look::new_context();
    for late_release in [false, true] {
        let mut wm = app_with_bar().wm;
        let start = if late_release { 100.0 } else { 0.0 };
        button(&mut wm, true, EMPTY);
        assert_eq!(clicks(&mut wm, &ctx, start), (false, false));
        assert!(wm.bar_drag_starts(EMPTY + egui::vec2(5.0, 0.0)));
        assert_eq!(clicks(&mut wm, &ctx, start + 0.1), (false, false));
        if late_release {
            button(&mut wm, false, EMPTY);
            assert_eq!(clicks(&mut wm, &ctx, start + 0.15), (false, false), "late release");
        }
        // A click, then a second one: click and double click still work,
        // also with a small wobble.
        button(&mut wm, true, EMPTY);
        assert!(!wm.bar_drag_starts(EMPTY + egui::vec2(2.0, 0.0)));
        button(&mut wm, false, EMPTY + egui::vec2(2.0, 0.0));
        assert_eq!(clicks(&mut wm, &ctx, start + 0.2), (true, false));
        button(&mut wm, true, EMPTY);
        button(&mut wm, false, EMPTY);
        assert_eq!(clicks(&mut wm, &ctx, start + 0.3), (true, true));
    }
}

#[test]
fn triple_right_ctrl_with_no_source_does_not_take_control() {
    let mut wm = wm_with_devices(1);
    wm.kvm_target_unavailable = true;
    wm.kvm_mouse_buttons = 1;

    assert!(!wm.triple_ctrl_press());
    assert!(!wm.triple_ctrl_press());
    assert!(wm.triple_ctrl_press());

    assert_eq!(wm.get_kvm_state(), KvmState::Passive);
    assert!(wm.kvm_target_unavailable);
    assert_eq!(wm.kvm_mouse_buttons, 1);
}

#[test]
fn triple_right_ctrl_with_a_view_only_source_does_not_take_control() {
    let (mut wm, fake) = wm_with_fake_sink();
    wm.kvm_manager.as_mut().unwrap().set_target_enabled(0, false);
    set_kvm(&mut wm, false);

    assert!(!wm.triple_ctrl_press());
    assert!(!wm.triple_ctrl_press());
    assert!(wm.triple_ctrl_press());

    assert_eq!(wm.get_kvm_state(), KvmState::Passive);
    assert_eq!(fake.take(), vec![]);
}

#[test]
fn triple_right_ctrl_with_a_controllable_source_toggles_both_ways() {
    let (mut wm, fake) = wm_with_fake_sink();
    // Start Passive so the first gesture reaches Active.
    set_kvm(&mut wm, false);

    assert!(!wm.triple_ctrl_press());
    assert!(!wm.triple_ctrl_press());
    assert!(wm.triple_ctrl_press());
    assert_eq!(wm.get_kvm_state(), KvmState::Active);
    assert_eq!(fake.take(), vec![Call::SetForwarding(true)]);

    assert!(!wm.triple_ctrl_press());
    assert!(!wm.triple_ctrl_press());
    assert!(wm.triple_ctrl_press());
    assert_eq!(wm.get_kvm_state(), KvmState::Passive);
    assert_eq!(fake.take(), vec![Call::SetForwarding(false), Call::ReleaseAll]);
}

#[test]
fn triple_right_ctrl_still_switches_off_after_the_source_stops_taking_input() {
    let (mut wm, fake) = wm_with_fake_sink();
    // Start Passive so the first gesture reaches Active while the target is
    // still controllable, then take control away.
    set_kvm(&mut wm, false);

    assert!(!wm.triple_ctrl_press());
    assert!(!wm.triple_ctrl_press());
    assert!(wm.triple_ctrl_press());
    assert_eq!(wm.get_kvm_state(), KvmState::Active);

    // The source stops taking input: view-only.
    wm.kvm_manager.as_mut().unwrap().set_target_enabled(0, false);
    fake.take(); // drop the SetForwarding(true) from the transition into Active

    // The gesture must still switch off, even though there is nothing to
    // control. The target is disabled, so the sink is unreachable and no
    // ReleaseAll can be delivered (active_sender_mut skips disabled targets)
    // — the state change is what matters here.
    assert!(!wm.triple_ctrl_press());
    assert!(!wm.triple_ctrl_press());
    assert!(wm.triple_ctrl_press());
    assert_eq!(wm.get_kvm_state(), KvmState::Passive);
    assert_eq!(fake.take(), vec![]);
}

#[test]
fn triple_right_ctrl_does_not_start_control_when_a_list_is_open() {
    let (mut wm, _fake) = wm_with_fake_sink();
    // Start Passive so the gesture would reach Active if allowed.
    set_kvm(&mut wm, false);

    // Open a list (feeds or apps) — control must not start behind it.
    use crate::feed_menu::{ListAction, ListKind};
    wm.apply_list_action(ListAction::Open(ListKind::Feeds));

    // The triple-Ctrl gesture completes but must not start control.
    assert!(!wm.triple_ctrl_press());
    assert!(!wm.triple_ctrl_press());
    assert!(wm.triple_ctrl_press());

    // Control stays Passive because the list is open.
    assert_eq!(wm.get_kvm_state(), KvmState::Passive);
}

#[test]
fn sync_pointer_to_control_turns_control_off_when_a_list_is_open() {
    let (mut wm, _sink_a, _sink_b) = wm_two_targets_control_on_first();
    // Control is Active from the helper.
    assert_eq!(wm.get_kvm_state(), KvmState::Active);

    // Open a list — sync_pointer_to_control should turn control off.
    use crate::feed_menu::{ListAction, ListKind};
    wm.apply_list_action(ListAction::Open(ListKind::Feeds));

    // Force a sync (as happens after a source switch or list change).
    wm.sync_pointer_to_control();

    // Control is now Passive because a list is open.
    assert_eq!(wm.get_kvm_state(), KvmState::Passive);
    assert!(!wm.pointer_captured);
}

// --- Control ("KVM Active") is per source: the pointer must follow it ---
//
// The pointer (confined + hidden) used to stay captured when a source change
// (switch_feed, apply_sources) or a settings-panel close moved control to a
// different source. These tests pin the pointer to the active source's
// control state.

/// A WindowManager with TWO separate RecordingSinks, both targets Passive,
/// then control taken on the active source (feed 1) so the pointer is really
/// captured. Both sinks are emptied before the test starts. `switch_feed`
/// takes a 1-based number: `switch_feed(2)` selects source B (device index 1).
fn wm_two_targets_control_on_first() -> (WindowManager, RecordingSink, RecordingSink) {
    let (sink_a, sink_b) = (RecordingSink::default(), RecordingSink::default());
    let mut wm = WindowManager::new(
        WindowConfig::default(),
        AppConfig::default(),
        device_manager::YuvColorRange::default(),
        0.0,
        1.0,
        2,
    );
    wm.set_kvm_manager(KvmManager::with_sinks(vec![
        Box::new(sink_a.clone()),
        Box::new(sink_b.clone()),
    ]));
    wm.set_app_config(two_source_config());
    wm.set_device_names(vec!["A".into(), "B".into()]);
    // Both targets are Passive (with_sinks starts Passive); taking control on
    // the active one must capture the pointer for real. Focus first so the
    // capture succeeds (capture_pointer is gated on focus).
    wm.set_focused(true);
    wm.set_kvm_state(KvmState::Active);
    assert!(wm.pointer_captured, "control is on: the pointer must be captured");
    // Empty both sinks: the helper's own SetForwarding(true) is not the test's.
    sink_a.take();
    sink_b.take();
    (wm, sink_a, sink_b)
}

#[test]
fn switching_to_a_passive_source_releases_the_pointer() {
    let (mut wm, sink_a, sink_b) = wm_two_targets_control_on_first();
    wm.switch_feed(2); // source B is Passive
    assert!(
        !wm.pointer_captured,
        "the pointer follows the new source's state: Passive means released"
    );
    assert!(
        sink_a.take().contains(&Call::ReleaseAll),
        "the old source is released before the switch"
    );
    assert!(sink_b.take().is_empty(), "nothing is sent to a Passive source");
}

#[test]
fn switching_to_a_view_only_source_does_not_capture_the_pointer() {
    let (mut wm, _sink_a, _sink_b) = wm_two_targets_control_on_first();
    wm.kvm_manager.as_mut().unwrap().set_target_enabled(1, false);
    wm.switch_feed(2);
    assert!(
        !wm.pointer_captured,
        "a view-only source takes no control, so no pointer capture"
    );
}

#[test]
fn switching_back_to_the_controlled_source_captures_the_pointer_again() {
    let (mut wm, _sink_a, _sink_b) = wm_two_targets_control_on_first();
    wm.switch_feed(2);
    wm.switch_feed(1); // back to the Active source
    assert!(
        wm.pointer_captured,
        "back on the controlled source the pointer is captured again"
    );
    assert_eq!(wm.get_kvm_state(), KvmState::Active);
}

#[test]
fn a_rejected_switch_back_keeps_control_and_the_pointer() {
    let (mut wm, _sink_a, _sink_b) = wm_two_targets_control_on_first();
    wm.switch_feed(2);
    // The capture thread rejects: the window restores the running feed (0).
    assert!(wm.on_switch_rejected(0, wm.switch_seq, wm.capture_epoch));
    assert!(wm.pointer_captured, "the restored source was Active: pointer captured");
    assert_eq!(wm.get_kvm_state(), KvmState::Active);
}

#[test]
fn removing_the_controlled_source_releases_the_pointer() {
    let (mut wm, _sink_a, _sink_b) = wm_two_targets_control_on_first();
    // The active source (A) leaves the list; the remaining source is Passive.
    wm.apply_saved_config(&saved_with(|c| {
        c.devices.remove(0);
    }));
    assert!(!wm.pointer_captured, "the pointer does not outlive its source");
    assert_eq!(wm.get_kvm_state(), KvmState::Passive);
}

#[test]
fn closing_settings_does_not_resume_control_of_a_disabled_source() {
    let (mut wm, _sink_a, _sink_b) = wm_two_targets_control_on_first();
    wm.open_settings_panel(Section::Sources);
    // While the panel is open the source stops taking input.
    wm.kvm_manager.as_mut().unwrap().set_target_enabled(0, false);
    let action = wm.settings_panel.request_close();
    wm.apply_panel_action(action);
    assert!(!wm.settings_panel_open());
    assert_eq!(
        wm.get_kvm_state(),
        KvmState::Passive,
        "a view-only source is not taken control of on close"
    );
    assert!(!wm.pointer_captured);
}

#[test]
fn closing_settings_after_a_feed_switch_does_not_control_the_new_source() {
    let (mut wm, _sink_a, sink_b) = wm_two_targets_control_on_first();
    wm.open_settings_panel(Section::Sources);
    wm.switch_feed(2);
    let action = wm.settings_panel.request_close();
    wm.apply_panel_action(action);
    assert!(!wm.settings_panel_open());
    assert_eq!(
        wm.get_kvm_state(),
        KvmState::Passive,
        "closing must not take control of a different computer"
    );
    assert!(!wm.pointer_captured);
    assert!(
        !sink_b.take().contains(&Call::SetForwarding(true)),
        "the new source never got forwarding enabled"
    );
}

#[test]
fn switching_feed_while_settings_are_open_pauses_the_source_it_lands_on() {
    let (mut wm, sink_a, _sink_b) = wm_two_targets_control_on_first();
    // Control source 1, then move to source 2: source 1 stays Active in the
    // background (control is per source).
    wm.switch_feed(2);
    wm.open_settings_panel(Section::Sources);
    sink_a.take();
    // Switch back to source 1 while the panel is open.
    wm.switch_feed(1);
    assert_eq!(
        wm.get_kvm_state(),
        KvmState::Passive,
        "nothing is controlled while the settings are open"
    );
    assert!(!wm.pointer_captured);
    let calls = sink_a.take();
    assert!(
        calls.contains(&Call::SetForwarding(false)),
        "the landed source is paused: {calls:?}"
    );
    assert!(calls.contains(&Call::ReleaseAll), "the landed source is released: {calls:?}");
    // Closing keeps it Passive: the pause was not a "resume on close".
    let action = wm.settings_panel.request_close();
    wm.apply_panel_action(action);
    assert_eq!(wm.get_kvm_state(), KvmState::Passive);
    assert!(!wm.pointer_captured);
}

#[test]
fn closing_settings_without_a_change_restores_control_and_the_pointer() {
    let (mut wm, _sink_a, _sink_b) = wm_two_targets_control_on_first();
    wm.open_settings_panel(Section::Sources);
    assert!(!wm.kvm_active_state(), "the panel pauses control");
    let action = wm.settings_panel.request_close();
    wm.apply_panel_action(action);
    assert!(wm.kvm_active_state(), "the same source keeps its control");
    assert!(wm.pointer_captured, "control restored: the pointer is captured again");
}

/// A feed switch restarts the frame-rate window: the strip goes back to
/// the dash instead of keeping the old source's rate.
#[test]
fn switching_feed_restarts_the_frame_rate_display() {
    let mut wm = wm_with_devices(2);
    wm.overlay = Some(crate::overlay::Overlay::default());
    let now = Instant::now();
    let overlay = wm.overlay.as_mut().expect("overlay installed");
    overlay.set_show_frame_rate(true, now);
    overlay.record_frames(40);
    overlay.tick_frame_rate(now + Duration::from_secs(1));
    assert_eq!(overlay.telemetry_text(), "40 fps");

    wm.switch_feed(2);
    let overlay = wm.overlay.as_ref().expect("overlay installed");
    assert_eq!(overlay.telemetry_text(), "– fps");
}

/// The replaced pictures were counted on the old source: the restart of
/// the display empties the shared counter too, so the first rate of the
/// new source leaves them out.
#[test]
fn the_first_frame_rate_leaves_out_pictures_replaced_before() {
    let mut wm = wm_with_devices(2);
    wm.overlay = Some(crate::overlay::Overlay::default());
    let now = Instant::now();
    wm.overlay.as_mut().expect("overlay installed").set_show_frame_rate(true, now);
    // The capture thread already replaced 40 pictures of the old source.
    wm.set_drop_counter(Arc::new(std::sync::atomic::AtomicU64::new(40)));

    // A source switch restarts the frame-rate window ...
    wm.restart_frame_rate(now);
    // ... and the event loop then moves the replaced pictures into it.
    wm.update_instability_indicator();
    wm.overlay.as_mut().expect("overlay installed").tick_frame_rate(now + Duration::from_millis(1500));

    assert_eq!(
        wm.overlay.as_ref().expect("overlay installed").telemetry_text(),
        "0 fps",
        "the 40 pictures replaced before the switch must not count toward the new source's first rate"
    );
}

/// A button held on the bar or a panel while the switch lands on a controlled
/// source: its release goes to that source, so egui must be told now.
#[test]
fn switching_back_to_control_lets_go_of_a_button_held_in_the_window() {
    let (mut wm, _sink_a, _sink_b) = wm_two_targets_control_on_first();
    wm.switch_feed(2);
    wm.push_egui_button(egui::PointerButton::Primary, true, egui::pos2(10.0, 10.0));
    assert!(wm.egui_buttons_down.contains(&true), "setup: the button is held");
    wm.switch_feed(1);
    assert!(wm.pointer_captured);
    assert!(!wm.egui_buttons_down.contains(&true), "the held button is released for egui");
}

// --- Headroom, removed-target releases and the pointer on a list change ---

/// Mouse motion is best-effort: while the CH9329 channel is half full it
/// must wait for headroom — must-deliver commands (key releases,
/// ReleaseAll) need room — but `force` (motion ordered before a button
/// report) bypasses the gate and must not lose the delta either.
#[test]
fn mouse_motion_waits_for_room_but_force_pushes_through() {
    // Capacity 8, half filled: the four fillers leave no room for the
    // best-effort motion.
    let (tx, rx) = crossbeam_channel::bounded(8);
    let filler = || input_forwarder::CH9329Message {
        id: 0,
        command: input_forwarder::Command::ReleaseKeys,
    };
    for _ in 0..4 {
        tx.try_send(filler()).expect("filler send");
    }
    let mut wm = wm_with_devices(1);
    wire_ch9329(&mut wm, tx);
    assert_eq!(rx.len(), 4, "the channel starts half full");

    wm.kvm_pending_mouse_dx = 5;
    wm.flush_kvm_mouse(false);
    assert_eq!(rx.len(), 4, "a half-full channel defers best-effort motion");
    assert_eq!(wm.kvm_pending_mouse_dx, 5, "the deferred motion stays pending");

    wm.flush_kvm_mouse(true);
    assert_eq!(rx.len(), 5, "force sends the motion despite the half-full channel");
    // The four fillers are still ahead in the queue; the forced report is last.
    for _ in 0..4 {
        let filler = rx.try_recv().expect("filler message");
        assert!(matches!(filler.command, input_forwarder::Command::ReleaseKeys));
    }
    match rx.try_recv() {
        Ok(msg) => assert!(
            matches!(
                msg.command,
                input_forwarder::Command::SendMouse { buttons: 0, dx: 5, dy: 0, wheel: 0 }
            ),
            "the forced report carries the pending delta: {:?}",
            msg.command
        ),
        Err(e) => panic!("expected the forced SendMouse: {:?}", e),
    }
    assert_eq!(wm.kvm_pending_mouse_dx, 0, "the sent motion is no longer pending");
}

/// A source removed from the list lets go of its keys: the removed target's
/// sink gets a ReleaseAll. When that channel is Full the release is kept in
/// pending_old_target_releases and the retry delivers it.
///
/// Control stays per source: the tests switch to the other feed first, so
/// the list change has no busy flush of its own and the only call to the
/// removed sink is the removed-target release under test.
#[test]
fn a_removed_source_lets_go_of_its_keys() {
    // Case 1: the removed source's sink gets its ReleaseAll.
    let (mut wm, sink_a, _sink_b) = wm_two_targets_control_on_first();
    wm.switch_feed(2); // B active; A keeps its control state in the background
    sink_a.take(); // the switch's flush release is not the test's

    wm.apply_saved_config(&saved_with(|c| {
        c.devices.remove(0);
    }));
    assert_eq!(
        sink_a.take(),
        vec![Call::ReleaseAll],
        "the removed source is released exactly once"
    );

    // Case 2: the channel is Full — one entry waits in the pending list and
    // the retry delivers it.
    let (mut wm, sink_a, _sink_b) = wm_two_targets_control_on_first();
    wm.switch_feed(2);
    sink_a.take();
    sink_a.fail_next(SinkError::Full);
    wm.apply_saved_config(&saved_with(|c| {
        c.devices.remove(0);
    }));
    assert_eq!(
        wm.pending_old_target_releases.len(),
        1,
        "the refused release waits for retry instead of being dropped"
    );
    wm.retry_pending_kvm_must_deliver();
    assert!(wm.pending_old_target_releases.is_empty(), "the retry delivered the release");
    assert!(
        sink_a.take().contains(&Call::ReleaseAll),
        "the retry delivers the removed source's ReleaseAll"
    );
}

/// The KVM block `KvmManager::with_sinks` built feed 1's target with. A
/// device carrying this block matches that target's connection kind, so a
/// live list change carries the target over instead of rebuilding it.
fn b_kvm() -> pouncelot_config::KvmConfig {
    pouncelot_config::KvmConfig {
        enabled: true,
        serial_port: Some("test-sink-1".to_string()),
        baud_rate: 9_600,
        ..pouncelot_config::KvmConfig::default()
    }
}

/// Like [`wm_two_targets_control_on_first`], but feed 1's device carries
/// [`b_kvm`], so the list changes below land on a carried-over B that keeps
/// its control state instead of a rebuilt one.
fn wm_two_targets_kvm_named() -> (WindowManager, RecordingSink, RecordingSink) {
    let (sink_a, sink_b) = (RecordingSink::default(), RecordingSink::default());
    let mut wm = WindowManager::new(
        WindowConfig::default(),
        AppConfig::default(),
        device_manager::YuvColorRange::default(),
        0.0,
        1.0,
        2,
    );
    wm.set_kvm_manager(KvmManager::with_sinks(vec![
        Box::new(sink_a.clone()),
        Box::new(sink_b.clone()),
    ]));
    let mut cfg = two_source_config();
    cfg.devices[1].kvm = Some(b_kvm());
    wm.set_app_config(cfg);
    wm.set_device_names(vec!["A".into(), "B".into()]);
    // Focus first so the capture succeeds (capture_pointer is gated on focus).
    wm.set_focused(true);
    wm.set_kvm_state(KvmState::Active);
    assert!(wm.pointer_captured, "control is on: the pointer must be captured");
    sink_a.take();
    sink_b.take();
    (wm, sink_a, sink_b)
}

/// A source-list change that lands on another source: the pointer follows
/// the NEW active source's control state (KVM state is per target), and the
/// open settings panel always wins over the state.
#[test]
fn a_changed_list_lands_the_pointer_on_the_new_sources_control() {
    // Case 1: B has control on (state Active) and the settings are closed —
    // the pointer is captured for the source the list lands on.
    let (mut wm, _sink_a, _sink_b) = wm_two_targets_kvm_named();
    wm.switch_feed(2); // B is active and Passive: the pointer is released
    assert!(!wm.pointer_captured);
    set_kvm(&mut wm, true); // B's control state is Active (manager only)
    wm.apply_saved_config(&saved_with(|c| {
        c.devices.remove(0);
        c.devices[0].kvm = Some(b_kvm());
    }));
    assert!(
        wm.pointer_captured,
        "the list lands on a controlled source: the pointer is captured"
    );

    // Case 2: B has control on but the settings panel is open — nothing is
    // controlled while the panel is open, so the pointer is not captured.
    let (mut wm, _sink_a, _sink_b) = wm_two_targets_kvm_named();
    wm.open_settings_panel(Section::Sources); // pauses A's control, frees the pointer
    wm.switch_feed(2); // B becomes active
    wm.set_kvm_state(KvmState::Active); // B takes control — even while the panel is open
    assert!(wm.pointer_captured, "setup: control captures the pointer");
    wm.apply_saved_config(&saved_with(|c| {
        c.devices.remove(0);
        c.devices[0].kvm = Some(b_kvm());
    }));
    assert!(
        !wm.pointer_captured,
        "the open settings panel wins: the pointer is not captured"
    );
    assert_eq!(
        wm.get_kvm_state(),
        KvmState::Passive,
        "the open panel forces the landed source Passive"
    );

    // Case 3: A had control on and B has not — the pointer is freed.
    let (mut wm, _sink_a, _sink_b) = wm_two_targets_kvm_named();
    wm.apply_saved_config(&saved_with(|c| {
        c.devices.remove(0);
        c.devices[0].kvm = Some(b_kvm());
    }));
    assert!(
        !wm.pointer_captured,
        "the pointer does not outlive the controlled source it was captured for"
    );
}

// ---- Task D: losing control when the controlled source goes away ----
//
// There is no third control state: on a loss control goes off at once and
// the window only remembers until when it may turn it on again. The tests
// drive `poll_control_connection` with made-up `Instant`s — never sleep.

/// Control on through the real transitions: pointer captured, forwarding
/// on, and the sink log cleared. `wm_with_fake_sink` only sets the manager
/// state, so the transitions have to run here.
fn wm_controlled() -> (WindowManager, RecordingSink) {
    let (mut wm, sink) = wm_with_fake_sink();
    // Focus first so the capture succeeds (capture_pointer is gated on focus).
    wm.set_focused(true);
    wm.set_kvm_state(KvmState::Passive);
    wm.set_kvm_state(KvmState::Active);
    sink.take();
    (wm, sink)
}

/// The shared shape of "the wait ends" tests: control on, the source goes
/// away and the wait is running — then `end_the_wait` runs, and the source
/// comes back. Control must stay off and the sink must see nothing.
fn wait_ends_with(end_the_wait: impl FnOnce(&mut WindowManager, &RecordingSink, Instant)) {
    let t0 = Instant::now();
    let (mut wm, sink) = wm_controlled();
    sink.set_connected(Some(false));
    wm.poll_control_connection(t0);
    assert!(wm.resume_until.is_some(), "the wait is running before the action");
    sink.take();

    end_the_wait(&mut wm, &sink, t0);

    assert!(wm.resume_until.is_none(), "the action ended the wait");
    sink.set_connected(Some(true));
    sink.take();
    wm.poll_control_connection(t0 + Duration::from_secs(1));
    wm.poll_control_connection(t0 + Duration::from_secs(6));
    assert_eq!(wm.get_kvm_state(), KvmState::Passive, "control stays off after the source returns");
    assert_eq!(sink.take(), vec![], "and the sink sees nothing");
}

#[test]
fn a_control_hold_under_way_is_not_overtaken_by_the_source_coming_back() {
    let t0 = Instant::now();
    let (mut wm, sink) = wm_controlled();
    sink.set_connected(Some(false));
    wm.poll_control_connection(t0);
    press_right_ctrl(&mut wm, t0);
    assert!(wm.hold_gesture.running().is_some(), "setup: the hold runs during the wait");
    sink.set_connected(Some(true));
    sink.take();
    // Also past the deadline: the hold decides, and it means "leave control".
    wm.poll_control_connection(t0 + Duration::from_secs(1));
    wm.poll_control_connection(t0 + Duration::from_secs(6));
    assert_eq!(wm.get_kvm_state(), KvmState::Passive);
    assert!(wm.hold_gesture.running().is_some(), "the hold is not cancelled");
    assert!(!hold_fires(&mut wm, t0 + Duration::from_secs(6)));
    assert_eq!(wm.get_kvm_state(), KvmState::Passive);
    assert!(wm.resume_until.is_none());
    assert_eq!(sink.take(), vec![]);
}

#[test]
fn a_drag_on_the_bar_ends_the_wait() {
    wait_ends_with(|wm, _, t0| {
        wm.bar_press = crate::window::BarPress::Dragging;
        wm.poll_control_connection(t0 + Duration::from_millis(100));
    });
}

#[test]
fn a_button_pressed_on_the_bar_does_not_end_the_wait() {
    // The first of the two buttons of the "hold both" gesture may land on
    // the bar; the wait has to live for the gesture to mean "leave control".
    let t0 = Instant::now();
    let (mut wm, sink) = wm_controlled();
    sink.set_connected(Some(false));
    wm.poll_control_connection(t0);
    wm.bar_press = crate::window::BarPress::Down(egui::pos2(1.0, 1.0));
    wm.poll_control_connection(t0 + Duration::from_millis(16));
    assert!(wm.resume_until.is_some());
}

#[test]
fn a_source_lost_while_the_window_is_away_is_not_waited_for() {
    let t0 = Instant::now();
    let (mut wm, sink) = wm_controlled();
    wm.set_focused(false);
    sink.set_connected(Some(false));
    wm.poll_control_connection(t0);
    assert!(wm.resume_until.is_none(), "the user is doing something else already");
    wm.set_focused(true);
    sink.set_connected(Some(true));
    wm.poll_control_connection(t0 + Duration::from_secs(1));
    assert_eq!(wm.get_kvm_state(), KvmState::Passive);
}

#[test]
fn switching_to_a_source_left_in_control_while_unfocused_does_not_capture_until_focus() {
    // Build a WindowManager with two sources, both Passive initially.
    let (sink_a, sink_b) = (RecordingSink::default(), RecordingSink::default());
    let mut wm = WindowManager::new(
        WindowConfig::default(),
        AppConfig::default(),
        device_manager::YuvColorRange::default(),
        0.0,
        1.0,
        2,
    );
    wm.set_kvm_manager(KvmManager::with_sinks(vec![
        Box::new(sink_a.clone()),
        Box::new(sink_b.clone()),
    ]));
    wm.set_app_config(two_source_config());
    wm.set_device_names(vec!["A".into(), "B".into()]);

    // The window starts unfocused (WindowManager::new sets focused=false).
    assert!(!wm.is_focused());

    // Leave B in control: switch to B, then set its manager state to Active.
    wm.switch_feed(2); // Now B is the active feed.
    set_kvm(&mut wm, true); // B's manager state is now Active.

    // The pointer is NOT captured because the window is unfocused.
    assert!(
        !wm.pointer_captured,
        "unfocused: no capture even if a source is in control"
    );

    // Now switch away and back to B to trigger sync_pointer_to_control.
    wm.switch_feed(1); // Switch to A (Passive).
    wm.switch_feed(2); // Switch back to B (Active).

    // Still not captured because unfocused.
    assert!(
        !wm.pointer_captured,
        "switching to a controlled source while unfocused does not capture"
    );

    // Focus returns: the pointer is captured.
    wm.set_focused(true);
    assert!(
        wm.pointer_captured,
        "focus returns: the pointer is captured again"
    );
}

#[test]
fn losing_the_source_takes_control_off_and_releases() {
    let t0 = Instant::now();
    let (mut wm, sink) = wm_controlled();
    assert!(wm.pointer_captured);

    sink.set_connected(Some(false));
    wm.poll_control_connection(t0);

    assert_eq!(wm.get_kvm_state(), KvmState::Passive);
    assert!(!wm.pointer_captured, "the pointer is free with control off");
    assert_eq!(
        sink.take(),
        vec![Call::SetForwarding(false), Call::ReleaseAll],
        "the sink got the releases"
    );
    // The wait: five seconds from the loss poll (the default timeout).
    assert_eq!(wm.resume_until, Some(t0 + Duration::from_secs(5)));

    // The forward path is gated on `kvm_active && focused`
    // (handle_keyboard_input): during the wait control is off even though
    // the window is focused, so a key press stays local — the sink saw
    // nothing but the loss releases.
    assert!(wm.is_focused());
    assert!(!wm.kvm_active_state());
}

#[test]
fn source_back_within_the_wait_takes_control_on_again() {
    let t0 = Instant::now();
    let (mut wm, sink) = wm_controlled();
    sink.set_connected(Some(false));
    wm.poll_control_connection(t0);
    assert_eq!(wm.get_kvm_state(), KvmState::Passive);
    sink.take();

    sink.set_connected(Some(true));
    wm.poll_control_connection(t0 + Duration::from_secs(3));

    assert_eq!(wm.get_kvm_state(), KvmState::Active);
    assert!(wm.resume_until.is_none(), "the wait ends with the return");
    // Coming back re-enables forwarding, then releases so the target's
    // stale state is cleared before any new input: ReleaseAll is the first
    // release/press call the sink sees after the return.
    assert_eq!(sink.take(), vec![Call::SetForwarding(true), Call::ReleaseAll]);
}

#[test]
fn source_back_after_the_wait_stays_off() {
    let t0 = Instant::now();
    let (mut wm, sink) = wm_controlled();
    sink.set_connected(Some(false));
    wm.poll_control_connection(t0);
    sink.take();

    sink.set_connected(Some(true));
    // Past the five-second wait.
    wm.poll_control_connection(t0 + Duration::from_secs(6));

    assert_eq!(wm.get_kvm_state(), KvmState::Passive);
    assert!(wm.resume_until.is_none(), "the wait ran out");
    assert_eq!(sink.take(), vec![], "nothing reaches the sink once the wait ran out");

    // Later polls with the source there change nothing either.
    wm.poll_control_connection(t0 + Duration::from_secs(30));
    assert_eq!(wm.get_kvm_state(), KvmState::Passive);
    assert_eq!(sink.take(), vec![]);
}

#[test]
fn a_zero_wait_never_brings_control_back() {
    let t0 = Instant::now();
    let (mut wm, sink) = wm_controlled();
    // The live-apply path, the way the setting reaches the window.
    let input = pouncelot_config::InputConfig {
        kvm_lost_timeout_seconds: 0.0,
        ..Default::default()
    };
    wm.apply_input_config(&input);

    sink.set_connected(Some(false));
    wm.poll_control_connection(t0);
    assert_eq!(wm.get_kvm_state(), KvmState::Passive);
    assert!(wm.resume_until.is_none(), "a zero waiting time sets no deadline");
    sink.take();

    sink.set_connected(Some(true));
    wm.poll_control_connection(t0 + Duration::from_secs(1));
    wm.poll_control_connection(t0 + Duration::from_secs(60));
    assert_eq!(wm.get_kvm_state(), KvmState::Passive);
    assert_eq!(sink.take(), vec![]);
}

#[test]
fn a_lost_timeout_outside_the_range_counts_as_five() {
    let (mut wm, _sink) = wm_with_fake_sink();
    for (secs, expected) in [
        (f64::NAN, 5.0),
        (f64::INFINITY, 5.0),
        (-1.0, 5.0),
        (60.1, 5.0),
        (12.0, 12.0),
        (0.0, 0.0),
        (60.0, 60.0),
    ] {
        let input = pouncelot_config::InputConfig {
            kvm_lost_timeout_seconds: secs,
            ..Default::default()
        };
        wm.apply_input_config(&input);
        assert_eq!(wm.kvm_lost_timeout, expected, "kvm_lost_timeout_seconds = {secs}");
    }
}

#[test]
fn switching_feed_ends_the_wait() {
    wait_ends_with(|wm, _sink, _t0| {
        wm.change_feed_state(1);
    });
}

#[test]
fn opening_settings_ends_the_wait() {
    wait_ends_with(|wm, _sink, _t0| {
        wm.open_settings_panel(Section::Sources);
    });
}

#[test]
fn opening_a_list_ends_the_wait() {
    use crate::feed_menu::{FeedInfo, FeedKind, ListAction, ListKind};

    wait_ends_with(|wm, _sink, _t0| {
        let feeds = ["A", "B"]
            .iter()
            .map(|n| FeedInfo { name: n.to_string(), kind: FeedKind::Capture })
            .collect();
        let (tx, _rx) = crossbeam::channel::unbounded();
        wm.set_feeds(feeds, tx, _rx);
        assert!(wm.apply_list_action(ListAction::Open(ListKind::Feeds)));
        assert!(wm.list_open());
    });
}

#[test]
fn focus_lost_and_regained_ends_the_wait() {
    wait_ends_with(|wm, _sink, _t0| {
        wm.set_focused(false);
        wm.set_focused(true);
    });
}

#[test]
fn a_control_gesture_while_waiting_leaves_control_off() {
    wait_ends_with(|wm, _sink, _t0| {
        // Triple Right Ctrl: the wait ends and control stays off.
        assert!(!wm.triple_ctrl_press());
        assert!(!wm.triple_ctrl_press());
        assert!(wm.triple_ctrl_press());
        assert_eq!(wm.get_kvm_state(), KvmState::Passive);
    });
}

#[test]
fn a_changed_source_list_ends_the_wait() {
    wait_ends_with(|wm, _sink, _t0| {
        // Capture-only devices (no KVM config): reconcile rebuilds them as
        // see-only targets without spawning workers.
        let old_cfg = two_source_config();
        let mut new_cfg = two_source_config();
        new_cfg.devices.pop();
        wm.apply_sources(&old_cfg.devices, &new_cfg.devices);
    });
}

#[test]
fn a_gamestream_like_sink_answers_through_the_network_status() {
    let t0 = Instant::now();
    let (mut wm, sink) = wm_controlled();
    // GameStream cannot tell whether the source is connected itself.
    sink.set_connected(None);
    assert!(wm.source_connected(), "nothing heard yet counts as connected");

    // Unreachable: control goes off and the wait starts.
    wm.set_network_status(Some(NetworkFeedStatus::HostUnreachable));
    assert!(!wm.source_connected());
    wm.poll_control_connection(t0);
    assert_eq!(wm.get_kvm_state(), KvmState::Passive);
    assert!(wm.resume_until.is_some());
    sink.take();

    // Streaming again within the wait: control comes back.
    wm.set_network_status(Some(NetworkFeedStatus::Streaming));
    assert!(wm.source_connected());
    wm.poll_control_connection(t0 + Duration::from_secs(2));
    assert_eq!(wm.get_kvm_state(), KvmState::Active);
    assert_eq!(sink.take(), vec![Call::SetForwarding(true), Call::ReleaseAll]);
}

#[test]
fn connecting_is_treated_like_reconnecting_when_the_source_is_lost() {
    let (mut wm, sink) = wm_controlled();
    // GameStream cannot tell whether the source is connected itself.
    sink.set_connected(None);

    // The countdown and the attempt that follows it are the same "down" to
    // the window: the lost-connection rule sees no difference (plan T12b 6.7).
    wm.set_network_status(Some(NetworkFeedStatus::Reconnecting { attempt: 1, retry_in_secs: 1 }));
    assert!(!wm.source_connected(), "a countdown means the source is down");
    wm.set_network_status(Some(NetworkFeedStatus::Connecting));
    assert!(!wm.source_connected(), "the attempt that follows is down too");
    assert_eq!(wm.network_streaming, Some(false));
}

#[test]
fn a_ch9329_like_sink_is_never_lost() {
    let t0 = Instant::now();
    let (mut wm, sink) = wm_controlled();
    // CH9329 reports no connection state and there is no network status:
    // a loss must never be invented.
    sink.set_connected(None);
    assert!(wm.network_streaming.is_none());

    for i in 0..5 {
        wm.poll_control_connection(t0 + Duration::from_secs(i));
    }
    assert_eq!(wm.get_kvm_state(), KvmState::Active);
    assert!(wm.resume_until.is_none());
    assert_eq!(sink.take(), vec![]);
}

// ============================================================
// T12 task G: keys the Windows hook swallowed (6.2 wiring)
// ============================================================

use crate::hook_logic::{KeyOrder, Record};
use crate::shortcut_inhibit::InhibitBackend;
use std::cell::RefCell;
use std::rc::Rc;

/// What a fake hook backend was asked to do.
#[derive(Default)]
struct HookShared {
    /// Records the next `collect` hands over (drained on each call).
    scripted: Vec<Record>,
    /// When set, the next `collect` also reports keys lost.
    lost: bool,
    /// How many times `collect` was called.
    collect_calls: usize,
}

#[derive(Clone, Default)]
struct HookBackend(Rc<RefCell<HookShared>>);

struct BoxedHook(HookBackend);

impl HookBackend {
    fn boxed(&self) -> Box<dyn InhibitBackend> {
        Box::new(BoxedHook(self.clone()))
    }
}

impl InhibitBackend for BoxedHook {
    fn acquire(&mut self) -> Result<(), String> {
        Ok(())
    }
    fn release(&mut self) -> Result<(), String> {
        Ok(())
    }
    fn collect(&mut self, order: &mut KeyOrder) -> bool {
        let mut s = self.0 .0.borrow_mut();
        s.collect_calls += 1;
        for rec in s.scripted.drain(..) {
            order.push(rec);
        }
        std::mem::take(&mut s.lost)
    }
}

/// A window with control on through the real transitions, focused, and a
/// fake hook backend attached — the inhibitor ends up engaged.
fn wm_with_hook_backend() -> (WindowManager, RecordingSink, HookBackend) {
    let (mut wm, sink) = wm_with_fake_sink();
    let hook = HookBackend::default();
    wm.shortcut_inhibit.attach_backend(hook.boxed());
    wm.set_kvm_state(KvmState::Passive);
    wm.set_kvm_state(KvmState::Active);
    wm.set_focused(true);
    let _ = sink.take();
    (wm, sink, hook)
}

fn hook_rec(scan: u16, down: bool, swallowed: bool) -> Record {
    Record {
        scan,
        down,
        swallowed,
    }
}

#[test]
fn hook_keys_go_out_in_order_around_passed_ones() {
    let (mut wm, sink, hook) = wm_with_hook_backend();
    // Alt (passed) then Tab (swallowed by the hook).
    hook.0.borrow_mut().scripted =
        vec![hook_rec(0x38, true, false), hook_rec(0x0F, true, true)];
    // winit delivers Alt: the Tab was recorded AFTER it, so nothing goes out yet.
    wm.forward_hook_keys_before(0x38, true);
    assert_eq!(sink.take(), vec![]);
    // Idle: the leading swallowed Tab goes out now.
    wm.forward_hook_keys_idle(Instant::now());
    assert_eq!(sink.take(), vec![Call::KeyDown(KeyCode::Tab, 0)]);
}

#[test]
fn swallowed_windows_key_precedes_passed_key_and_sets_the_gui_bit() {
    let (mut wm, sink, hook) = wm_with_hook_backend();
    hook.0.borrow_mut().scripted =
        vec![hook_rec(0xE05B, true, true), hook_rec(0x13, true, false)];
    // winit delivers R: the swallowed SuperLeft goes out BEFORE the call returns.
    wm.forward_hook_keys_before(0x13, true);
    assert_eq!(sink.take(), vec![Call::KeyDown(KeyCode::SuperLeft, 0x08)]);
    assert_eq!(wm.hook_win, 1);
    // winit does not see the swallowed Windows key: the GUI bit rides
    // along on the next forwarded press.
    wm.forward_kvm_key_press(KeyCode::KeyR, KeyText::NoCharacter);
    assert_eq!(sink.take(), vec![Call::KeyDown(KeyCode::KeyR, 0x08)]);
    // The release clears the bit BEFORE it goes out, so its own modifier
    // byte is clean and later presses carry no GUI bit.
    hook.0.borrow_mut().scripted = vec![hook_rec(0xE05B, false, true)];
    wm.forward_hook_keys_idle(Instant::now());
    assert_eq!(sink.take(), vec![Call::KeyUp(KeyCode::SuperLeft, 0)]);
    assert_eq!(wm.hook_win, 0);
    wm.forward_kvm_key_press(KeyCode::KeyR, KeyText::NoCharacter);
    assert_eq!(sink.take(), vec![Call::KeyDown(KeyCode::KeyR, 0)]);
}

#[test]
fn control_off_releases_a_forwarded_windows_key_and_drops_queued_records() {
    let (mut wm, sink, hook) = wm_with_hook_backend();
    hook.0.borrow_mut().scripted =
        vec![hook_rec(0xE05B, true, true), hook_rec(0x13, true, false)];
    wm.forward_hook_keys_before(0x13, true);
    assert_eq!(sink.take(), vec![Call::KeyDown(KeyCode::SuperLeft, 0x08)]);
    // A record that stays queued: nothing in it winit can match yet.
    hook.0.borrow_mut().scripted = vec![hook_rec(0x0F, true, true)];
    wm.forward_hook_keys_before(0x99, true);
    // Control off: the forwarded Windows key is released by the usual
    // release-all, and the queued record is forgotten.
    wm.set_kvm_state(KvmState::Passive);
    let calls = sink.take();
    assert!(
        calls.contains(&Call::ReleaseAll),
        "release-all missing: {:?}",
        calls
    );
    assert_eq!(wm.hook_win, 0);
    // Control on again: the queued record must not be sent.
    wm.set_kvm_state(KvmState::Active);
    wm.set_focused(true);
    let _ = sink.take(); // the re-engagement's own SetForwarding(true)
    wm.forward_hook_keys_before(0x38, true);
    wm.forward_hook_keys_idle(Instant::now());
    assert_eq!(sink.take(), vec![]);
}

#[test]
fn focus_lost_and_source_switch_drop_queued_hook_records() {
    let (mut wm, sink, hook) = wm_with_hook_backend();
    hook.0.borrow_mut().scripted = vec![hook_rec(0x0F, true, true)];
    wm.forward_hook_keys_before(0x99, true); // queued, nothing matched
    // Focus lost and regained: the record is dropped.
    wm.set_focused(false);
    wm.set_focused(true);
    wm.forward_hook_keys_idle(Instant::now());
    assert_eq!(sink.take(), vec![]);
    // Source switch to a target that stays ACTIVE: the inhibitor does not
    // let go, so only the explicit forget in `change_feed_state` can drop
    // the queued record — and nothing stale may reach the new source.
    wm.switch_feed(2);
    let _ = sink.take(); // the switch's own ReleaseAll to the old target
    set_kvm(&mut wm, true);
    wm.set_focused(true);
    hook.0.borrow_mut().scripted = vec![hook_rec(0x0F, true, true)];
    wm.forward_hook_keys_before(0x99, true); // queued, nothing matched
    wm.change_feed_state(0);
    let _ = sink.take(); // the switch's own ReleaseAll to the old target
    wm.forward_hook_keys_before(0x38, true);
    wm.forward_hook_keys_idle(Instant::now());
    assert_eq!(sink.take(), vec![]);
}

#[test]
fn collect_reporting_lost_keys_releases_everything() {
    let (mut wm, sink, hook) = wm_with_hook_backend();
    hook.0.borrow_mut().scripted = vec![hook_rec(0x0F, true, true)];
    hook.0.borrow_mut().lost = true;
    wm.kvm_mouse_buttons = 0x01;
    wm.kvm_delivered_buttons = 0x01;
    wm.forward_hook_keys_before(0x38, true);
    let calls = sink.take();
    assert!(
        calls.contains(&Call::ReleaseAll),
        "release-all missing: {:?}",
        calls
    );
    assert_eq!(wm.kvm_mouse_buttons, 0, "a button still held is not pressed again");
    assert_eq!(wm.kvm_delivered_buttons, 0);
    // The scripted record was handed over but the queue was cleared:
    // it must never be sent.
    wm.forward_hook_keys_idle(Instant::now());
    assert_eq!(sink.take(), vec![]);
}

// T12d review gap V1: when the hook reports keys lost, the counted keys
// go with them, so the next Right Ctrl hold switches.
#[test]
fn lost_hook_keys_are_forgotten_and_the_next_hold_switches() {
    let (mut wm, _sink, hook) = wm_with_hook_backend();
    // The hook counted a swallowed Windows key down.
    hook.0.borrow_mut().scripted = vec![hook_rec(0xE05B, true, true)];
    wm.forward_hook_keys_idle(Instant::now());
    let t = Instant::now();
    // Right Ctrl is blocked by it.
    press_right_ctrl(&mut wm, t);
    assert!(!hold_fires(&mut wm, t + HOLD));
    assert_eq!(wm.kvm_state(), KvmState::Active, "control did not switch");
    // The next collect reports keys lost: the counted key is forgotten.
    hook.0.borrow_mut().lost = true;
    wm.forward_hook_keys_idle(Instant::now());
    press_right_ctrl(&mut wm, t + HOLD);
    assert!(hold_fires(&mut wm, t + HOLD + HOLD));
    assert_eq!(wm.kvm_state(), KvmState::Passive, "control switched");
}

#[test]
fn an_open_list_does_not_forward_hook_records() {
    let (mut wm, sink, hook) = wm_with_hook_backend();
    wm.list_menu.open(crate::feed_menu::ListKind::Feeds, &[]);
    hook.0.borrow_mut().scripted = vec![hook_rec(0x0F, true, true)];
    wm.forward_hook_keys_before(0x38, true);
    wm.forward_hook_keys_idle(Instant::now());
    assert_eq!(sink.take(), vec![]);
}

// T12d review gap V2: the hook path counts keys even while a list is
// open; its release record counts out the same way.
#[test]
fn hook_keys_are_counted_while_a_list_is_open() {
    let (mut wm, sink, hook) = wm_with_hook_backend();
    // The feeds list is open: nothing is forwarded, but the swallowed
    // Windows key down is still counted.
    wm.list_menu.open(crate::feed_menu::ListKind::Feeds, &[]);
    hook.0.borrow_mut().scripted = vec![hook_rec(0xE05B, true, true)];
    wm.forward_hook_keys_idle(Instant::now());
    assert_eq!(sink.take(), vec![], "the record was swallowed, not forwarded");
    // With the list closed, Right Ctrl is blocked by the counted key.
    wm.list_menu.close();
    let t = Instant::now();
    press_right_ctrl(&mut wm, t);
    assert!(!hold_fires(&mut wm, t + HOLD));
    assert_eq!(wm.kvm_state(), KvmState::Active, "control did not switch");
    // The release record arrives while the list is open again: it stops
    // counting the key.
    wm.list_menu.open(crate::feed_menu::ListKind::Feeds, &[]);
    hook.0.borrow_mut().scripted = vec![hook_rec(0xE05B, false, true)];
    wm.forward_hook_keys_idle(Instant::now());
    wm.list_menu.close();
    press_right_ctrl(&mut wm, t + HOLD);
    assert!(hold_fires(&mut wm, t + HOLD + HOLD));
    assert_eq!(wm.kvm_state(), KvmState::Passive, "control switched");
}

#[test]
fn a_disengaged_inhibitor_is_never_asked_to_collect() {
    let (mut wm, _sink, hook) = wm_with_hook_backend();
    // Control off: the inhibitor is out, so the backend is not asked.
    wm.set_kvm_state(KvmState::Passive);
    assert_eq!(hook.0.borrow().collect_calls, 0);
    wm.forward_hook_keys_before(0x38, true);
    wm.forward_hook_keys_idle(Instant::now());
    assert_eq!(hook.0.borrow().collect_calls, 0);
}

// T12d: a key the Windows hook swallowed is counted by the hook path and
// blocks a Right Ctrl hold; its release record unblocks it.
#[test]
fn a_swallowed_hook_key_blocks_and_its_release_unblocks() {
    let (mut wm, _sink, hook) = wm_with_hook_backend();
    let t = Instant::now();
    // The hook swallowed a Windows key down; winit never sees it, but the
    // hook path counts it.
    hook.0.borrow_mut().scripted = vec![hook_rec(0xE05B, true, true)];
    wm.forward_hook_keys_idle(Instant::now());
    // Right Ctrl is now blocked by the swallowed key.
    press_right_ctrl(&mut wm, t);
    assert!(!hold_fires(&mut wm, t + HOLD));
    assert_eq!(wm.kvm_state(), KvmState::Active, "control did not switch");
    // The hook's release record unblocks it.
    hook.0.borrow_mut().scripted = vec![hook_rec(0xE05B, false, true)];
    wm.forward_hook_keys_idle(Instant::now());
    press_right_ctrl(&mut wm, t + HOLD);
    assert!(hold_fires(&mut wm, t + HOLD + HOLD));
    assert_eq!(wm.kvm_state(), KvmState::Passive, "control switched");
}

// ============================================================
// Task D: auto-control on pick — the wish (first half).
// ============================================================

/// A two-source config where source `marked` asks for auto-control and has
/// the serial KVM it needs to take control.
fn auto_control_config(marked: usize) -> pouncelot_config::AppConfig {
    let mut cfg = two_source_config();
    let dev = &mut cfg.devices[marked];
    dev.auto_control = true;
    dev.kvm = Some(pouncelot_config::KvmConfig {
        enabled: true,
        serial_port: Some("/dev/ttyUSB0".to_string()),
        ..pouncelot_config::KvmConfig::default()
    });
    cfg
}

/// A window with control off, focus on, and one source marked for
/// auto-control: the wish is the only thing that can turn control on.
fn wm_auto_control(marked: usize) -> (WindowManager, RecordingSink) {
    let (mut wm, sink) = wm_with_fake_sink();
    set_kvm(&mut wm, false);
    wm.set_app_config(auto_control_config(marked));
    wm.focused = true;
    (wm, sink)
}

/// A frame of the capture output carrying the given switch number.
fn frame_of(switch_seq: u64) -> super::IncomingFrame {
    super::IncomingFrame {
        width: 1,
        height: 1,
        y_plane: vec![0; 4],
        uv_plane: Vec::new(),
        switch_seq,
    }
}

#[test]
fn pick_of_a_marked_source_starts_control_on_its_own_picture() {
    let (mut wm, _sink) = wm_auto_control(1); // feed 2 is the marked one
    let now = Instant::now();
    wm.pick_feed(2, now);
    assert_eq!(wm.active_feed(), 1);
    assert!(wm.auto_wish.is_some(), "picking a marked source arms the wish");
    assert!(!wm.kvm_active());

    // A picture of the old switch is not a picture of the new source.
    wm.handle_frame(frame_of(0));
    wm.poll_auto_control(now);
    assert!(!wm.kvm_active(), "an old picture does not start control");
    assert!(wm.auto_wish.is_some(), "the wish waits for the new picture");

    // The picture of this switch starts control.
    wm.handle_frame(frame_of(1));
    wm.poll_auto_control(now);
    assert!(wm.kvm_active(), "the source's own picture starts control");
    assert!(wm.auto_wish.is_none(), "starting consumes the wish");
}

#[test]
fn an_unmarked_source_never_starts_control() {
    let (mut wm, _sink) = wm_auto_control(0); // feed 1 is the marked one
    let now = Instant::now();
    wm.pick_feed(2, now); // the unmarked source
    assert!(wm.auto_wish.is_none(), "an unmarked pick arms nothing");
    wm.handle_frame(frame_of(1));
    wm.poll_auto_control(now);
    assert!(!wm.kvm_active(), "an unmarked source never starts control");

    // Picking the marked source does arm — the difference is the config.
    wm.pick_feed(1, now);
    assert!(wm.auto_wish.is_some());
}

#[test]
fn a_watch_only_source_never_starts_control() {
    // auto_control without a usable input path: watched, never controlled.
    let mut cfg = auto_control_config(1);
    cfg.devices[1].kvm = None;
    let (mut wm, _sink) = wm_with_fake_sink();
    set_kvm(&mut wm, false);
    wm.set_app_config(cfg);
    wm.focused = true;
    let now = Instant::now();
    wm.pick_feed(2, now);
    assert!(
        wm.auto_wish.is_none(),
        "a source that cannot take control arms nothing"
    );
    wm.handle_frame(frame_of(1));
    wm.poll_auto_control(now);
    assert!(!wm.kvm_active());
}

#[test]
fn repicking_the_shown_source_starts_at_once_or_waits_for_a_picture() {
    // Live picture: the re-pick starts control at the next poll.
    let (mut wm, _sink) = wm_auto_control(0); // feed 1 is marked and shown
    let now = Instant::now();
    wm.handle_frame(frame_of(0));
    wm.pick_feed(1, now);
    assert!(wm.auto_wish.is_some());
    wm.poll_auto_control(now);
    assert!(wm.kvm_active(), "a live picture starts the re-pick at once");

    // Stopped picture: the same re-pick waits for a new picture.
    let (mut wm, _sink) = wm_auto_control(0);
    wm.handle_frame(frame_of(0));
    wm.picture_stopped(); // the picture dims: not a picture to start on
    wm.pick_feed(1, now);
    wm.poll_auto_control(now);
    assert!(!wm.kvm_active(), "a stopped picture waits");
    assert!(wm.auto_wish.is_some());
    wm.handle_frame(frame_of(0));
    wm.poll_auto_control(now);
    assert!(wm.kvm_active(), "the next picture starts it");
}

#[test]
fn a_network_source_waits_for_its_stream() {
    let mut cfg = auto_control_config(1);
    cfg.devices[1].gamestream = Some(pouncelot_config::GameStreamConfig {
        host: "pc".to_string(),
        ..pouncelot_config::GameStreamConfig::default()
    });
    let (mut wm, _sink) = wm_with_fake_sink();
    set_kvm(&mut wm, false);
    wm.set_app_config(cfg);
    wm.focused = true;
    let now = Instant::now();
    wm.pick_feed(2, now);
    assert!(wm.auto_wish.is_some(), "a marked network source arms the wish");
    wm.handle_frame(frame_of(1));
    wm.poll_auto_control(now);
    assert!(
        !wm.kvm_active(),
        "a picture alone is not enough for a network source"
    );
    assert!(wm.auto_wish.is_some());
    wm.set_network_status(Some(NetworkFeedStatus::Streaming));
    wm.poll_auto_control(now);
    assert!(wm.kvm_active(), "the stream coming up starts control");
}

#[test]
fn plain_switches_and_rejected_switches_never_start_control() {
    let (mut wm, _sink) = wm_auto_control(1); // feed 2 is marked; feed 1 shown
    let now = Instant::now();

    // A pick of the marked source arms the wish…
    wm.pick_feed(2, now);
    assert!(wm.auto_wish.is_some());

    // …but the capture thread refuses the switch: the window is really
    // still on the unmarked feed, and the wish goes with the switch.
    assert!(wm.on_switch_rejected(0, wm.switch_seq, wm.capture_epoch));
    assert_eq!(wm.active_feed(), 0);
    assert!(wm.auto_wish.is_none(), "a rejected switch clears the wish");
    wm.handle_frame(frame_of(1));
    wm.poll_auto_control(now);
    assert!(!wm.kvm_active(), "a rejected switch never starts control");

    // The cycling/stdin path is a plain switch even on a marked source:
    // it arms nothing and never starts control.
    wm.switch_feed(2);
    wm.handle_frame(frame_of(1));
    wm.poll_auto_control(now);
    assert!(wm.auto_wish.is_none(), "a plain switch arms nothing");
    assert!(!wm.kvm_active(), "a plain switch never starts control");
}

#[test]
fn the_wish_expires_after_the_wait_and_nothing_starts() {
    use super::auto_control::AUTO_CONTROL_WAIT;
    let (mut wm, _sink) = wm_auto_control(1);
    let now = Instant::now();
    wm.pick_feed(2, now);
    wm.handle_frame(frame_of(1)); // picture ready — only the deadline holds it
    wm.poll_auto_control(now + AUTO_CONTROL_WAIT + Duration::from_millis(1));
    assert!(wm.auto_wish.is_none(), "the wish ran out");
    assert!(!wm.kvm_active(), "nothing starts after the wait");
    wm.handle_frame(frame_of(1));
    wm.poll_auto_control(now + AUTO_CONTROL_WAIT + Duration::from_millis(1));
    assert!(!wm.kvm_active(), "a late picture does not resurrect the wish");
}

#[test]
fn an_unfocused_window_waits_and_starts_after_focus() {
    let (mut wm, _sink) = wm_auto_control(1);
    wm.focused = false;
    let now = Instant::now();
    wm.pick_feed(2, now);
    assert!(wm.auto_wish.is_some());
    wm.handle_frame(frame_of(1));
    wm.poll_auto_control(now);
    assert!(!wm.kvm_active(), "an unfocused window waits");
    assert!(wm.auto_wish.is_some(), "the wish survives the wait");
    wm.focused = true;
    wm.poll_auto_control(now);
    assert!(wm.kvm_active(), "coming back to focus starts control");
}

#[test]
fn stopped_control_stays_off_until_picked_again() {
    let (mut wm, _sink) = wm_auto_control(0); // feed 1 is marked and shown
    let now = Instant::now();
    wm.handle_frame(frame_of(0));
    wm.pick_feed(1, now);
    wm.poll_auto_control(now);
    assert!(wm.kvm_active(), "the pick started control");

    // The user stops control (the bar's Control button): it stays off.
    wm.set_kvm_state(KvmState::Passive);
    assert!(!wm.kvm_active());
    wm.poll_auto_control(now);
    assert!(!wm.kvm_active(), "control stays off without a new pick");
    assert!(wm.auto_wish.is_none());

    // Picking the shown source again starts it once more.
    wm.pick_feed(1, now);
    wm.poll_auto_control(now);
    assert!(wm.kvm_active(), "a new pick starts control again");
}

// ============================================================
// Task G: `--picked` — a start-up that is a pick.
// ============================================================

#[test]
fn a_picked_start_waits_for_focus_then_the_first_picture() {
    let (mut wm, _sink) = wm_auto_control(1); // feed 2 is the marked one
    wm.set_initial_feed(1);
    wm.focused = false; // the new window is not in front yet
    let now = Instant::now();
    wm.arm_picked_start(now);
    assert!(wm.auto_wish.is_some(), "a picked start-up arms the wish");
    assert!(!wm.auto_wish.as_ref().unwrap().had_focus);

    // The first picture of the start-up counts (feed_seq 0), but without
    // focus the wish waits.
    wm.handle_frame(frame_of(0));
    wm.poll_auto_control(now);
    assert!(!wm.kvm_active(), "an unfocused window waits");
    assert!(wm.auto_wish.is_some(), "the wish survives the wait");

    // Focus comes back: the picture already there starts control.
    wm.focused = true;
    wm.poll_auto_control(now);
    assert!(wm.kvm_active(), "focus plus the first picture starts control");
    assert!(wm.auto_wish.is_none(), "starting consumes the wish");
}

#[test]
fn a_picked_start_of_an_unmarked_source_arms_nothing() {
    let (mut wm, _sink) = wm_auto_control(0); // feed 1 is marked; the start is on feed 2
    wm.set_initial_feed(1);
    wm.focused = false;
    wm.arm_picked_start(Instant::now());
    assert!(wm.auto_wish.is_none(), "an unmarked source arms nothing");
    wm.handle_frame(frame_of(0));
    wm.poll_auto_control(Instant::now());
    assert!(!wm.kvm_active(), "an unmarked source never starts control");
}

#[test]
fn a_picked_start_with_the_welcome_open_leaves_no_wish() {
    // A welcome page at start-up (first run) is the user doing something
    // else: the wish must not survive it.
    let (mut wm, _sink) = wm_auto_control(0);
    wm.show_welcome();
    wm.arm_picked_start(Instant::now());
    assert!(wm.auto_wish.is_none(), "the welcome page leaves no wish");
}

#[test]
fn number_keys_and_list_rows_send_a_pick_feed() {
    use crate::feed_menu::{FeedInfo, FeedKind, ListKind};

    // Number key: the digit becomes a FeedSwitch event — the event the
    // keyboard handler sends as a PickFeed command (the same process_key
    // seam the input-routing tests drive; the handler itself needs a winit
    // KeyEvent, unreachable here).
    let (mut wm, _sink) = wm_auto_control(1);
    let mods = crate::input::ModifiersState::new(false, false, false, false);
    assert_eq!(
        wm.input_manager
            .process_key(KeyCode::Digit2, mods, Some("2")),
        Some(crate::input::InputEvent::FeedSwitch(2)),
        "the number key must produce a feed switch"
    );

    // List row: a row of the feeds list resolves to a pick of its feed
    // number — the number pick_list_row sends as a PickFeed command.
    let feeds = ["A", "B"]
        .iter()
        .map(|n| FeedInfo {
            name: n.to_string(),
            kind: FeedKind::Capture,
        })
        .collect();
    let (tx, rx) = crossbeam::channel::unbounded();
    wm.set_feeds(feeds, tx, rx);
    let sections = wm.list_sections(ListKind::Feeds);
    assert!(
        matches!(
            crate::feed_menu::resolve_pick(ListKind::Feeds, &sections, 1),
            Some(crate::feed_menu::Pick::Feed(2))
        ),
        "the second list row must resolve to feed 2"
    );

    // Both senders end at the same command: PickFeed switches to the feed
    // and arms the wish (the marked source is feed 2).
    let mut app = WindowAppHandler::new(wm);
    app.handle_window_command(super::WindowCommand::PickFeed(2));
    assert_eq!(app.wm.active_feed(), 1);
    assert!(app.wm.auto_wish.is_some(), "PickFeed arms the wish");
}

// ============================================================
// Task E: the auto-control toggle — the list button and the C key.
// ============================================================

/// A window with control off, focus on, both sources able to take control
/// (each has its serial KVM) and only feed 1 marked for auto-control.
/// Feeds are set, so the list has rows and feed numbers resolve.
fn wm_two_control_sources() -> (WindowManager, RecordingSink) {
    use crate::feed_menu::{FeedInfo, FeedKind};
    let (mut wm, sink) = wm_with_fake_sink();
    set_kvm(&mut wm, false);
    let mut cfg = two_source_config();
    for (i, dev) in cfg.devices.iter_mut().enumerate() {
        dev.kvm = Some(pouncelot_config::KvmConfig {
            enabled: true,
            serial_port: Some(format!("/dev/ttyUSB{i}")),
            ..pouncelot_config::KvmConfig::default()
        });
    }
    cfg.devices[0].auto_control = true; // feed 1 (A) is marked; feed 2 (B) is not
    wm.set_app_config(cfg);
    wm.focused = true;
    let feeds = ["A", "B"]
        .iter()
        .map(|n| FeedInfo {
            name: n.to_string(),
            kind: FeedKind::Capture,
        })
        .collect();
    let (tx, rx) = crossbeam::channel::unbounded();
    wm.set_feeds(feeds, tx, rx);
    (wm, sink)
}

#[test]
fn toggle_auto_control_flips_both_configs_and_marks_the_list_dirty() {
    let (mut wm, _sink) = wm_two_control_sources();
    // Feed 1 (A) starts marked, feed 2 (B) does not.
    assert!(wm.running_config.devices[0].auto_control);
    assert!(!wm.running_config.devices[1].auto_control);
    wm.toggle_auto_control(1); // A: on -> off
    assert!(!wm.running_config.devices[0].auto_control);
    assert!(!wm.full_config.devices[0].auto_control, "the save config carries the flip");
    wm.toggle_auto_control(2); // B: off -> on
    assert!(wm.running_config.devices[1].auto_control);
    assert!(wm.full_config.devices[1].auto_control, "the save config carries the flip");
    assert!(wm.list_sections_dirty, "the list redraws its buttons");
    // Zero and out-of-range numbers change nothing.
    wm.toggle_auto_control(0);
    wm.toggle_auto_control(99);
    assert!(!wm.running_config.devices[0].auto_control);
    assert!(wm.running_config.devices[1].auto_control);
}

#[test]
fn the_c_key_toggles_the_selected_row_and_the_next_pick_arms_the_wish() {
    use crate::feed_menu::{ListAction, ListKind};
    let (mut wm, _sink) = wm_two_control_sources();
    wm.apply_list_action(ListAction::Open(ListKind::Feeds));
    assert_eq!(wm.list_menu.open_kind(), Some(ListKind::Feeds));
    // Row 2 is B, unmarked: it shows the button, off.
    wm.apply_list_action(ListAction::Move(1));
    assert_eq!(wm.list_menu.selected(), 1);
    // The plain C toggles the selected row.
    wm.apply_list_action(ListAction::ToggleAutoControl);
    assert!(wm.running_config.devices[1].auto_control, "C flipped B in memory");
    assert!(wm.full_config.devices[1].auto_control, "C flipped B for the save");
    assert!(wm.running_config.devices[0].auto_control, "A kept its mark");
    // The toggle does not pick and does not close the list.
    assert_eq!(wm.list_menu.open_kind(), Some(ListKind::Feeds));
    assert_eq!(wm.active_feed(), 0, "the toggle switched no source");
    assert!(wm.auto_wish.is_none(), "the toggle armed no wish");
    // The next pick sees the flip: picking B arms the wish.
    let now = Instant::now();
    wm.pick_feed(2, now);
    assert!(wm.auto_wish.is_some(), "the toggled source arms on the next pick");
}

#[test]
fn the_c_key_does_nothing_on_a_row_without_the_button() {
    use crate::feed_menu::{ListAction, ListKind};
    // B is watch-only (no input path): no button, and C does nothing.
    let (mut wm, _sink) = wm_two_control_sources();
    wm.running_config.devices[1].kvm = None;
    wm.full_config.devices[1].kvm = None;
    wm.apply_list_action(ListAction::Open(ListKind::Feeds));
    wm.apply_list_action(ListAction::Move(1));
    wm.apply_list_action(ListAction::ToggleAutoControl);
    assert!(!wm.running_config.devices[1].auto_control, "watch-only: C does nothing");
    assert_eq!(wm.list_menu.open_kind(), Some(ListKind::Feeds), "the list stays open");
    // Row 1 (A, marked and controllable) still toggles.
    wm.apply_list_action(ListAction::Move(-1));
    wm.apply_list_action(ListAction::ToggleAutoControl);
    assert!(!wm.running_config.devices[0].auto_control, "A toggles off");
}

#[test]
fn the_list_button_click_toggles_the_row_source() {
    use crate::feed_menu::{ListAction, ListClick, ListKind};
    let (mut wm, _sink) = wm_two_control_sources();
    wm.apply_list_action(ListAction::Open(ListKind::Feeds));
    let mut app = WindowAppHandler::new(wm);
    // The button of row 2 (B, display order index 1).
    app.handle_list_click(Some(ListClick::AutoControl(1)), None);
    assert!(app.wm.running_config.devices[1].auto_control, "the button flipped B");
    assert!(app.wm.full_config.devices[1].auto_control);
    assert_eq!(app.wm.list_menu.open_kind(), Some(ListKind::Feeds), "the list stays open");
    assert_eq!(app.wm.active_feed(), 0, "the button switched no source");
    // An out-of-range row does nothing.
    app.handle_list_click(Some(ListClick::AutoControl(9)), None);
    assert!(
        app.wm.running_config.devices[1].auto_control,
        "an out-of-range row does nothing"
    );
}

// ============================================================
// Task D2: cancelling the wish — other actions stop auto-control.
// ============================================================

/// Arm the wish on the marked feed with its picture already ready: at the
/// next poll control starts, unless something cancelled the wish.
fn armed_with_picture(marked: usize) -> (WindowManager, RecordingSink, Instant) {
    let (mut wm, sink) = wm_auto_control(marked);
    let now = Instant::now();
    wm.pick_feed(marked + 1, now);
    assert!(wm.auto_wish.is_some(), "the setup must arm the wish");
    wm.handle_frame(frame_of(wm.switch_seq));
    (wm, sink, now)
}

/// After a cancel, the very same state starts control once more: the
/// trigger was the only difference.
fn repick_starts_control(wm: &mut WindowManager, now: Instant) {
    wm.pick_feed(wm.active_feed + 1, now);
    wm.poll_auto_control(now);
    assert!(
        wm.kvm_active(),
        "without the trigger the same state starts control"
    );
}

#[test]
fn a_mouse_button_press_cancels_the_wish() {
    // window_event calls cancel_auto_wish on every button PRESS (any
    // button); the winit event itself cannot be built in a test.
    let (mut wm, _sink, now) = armed_with_picture(1);
    wm.cancel_auto_wish();
    assert!(wm.auto_wish.is_none(), "the press cancels the wish");
    wm.poll_auto_control(now);
    assert!(!wm.kvm_active(), "a cancelled wish never starts control");
    repick_starts_control(&mut wm, now);
}

#[test]
fn a_mouse_wheel_cancels_the_wish() {
    // window_event calls cancel_auto_wish on every wheel event.
    let (mut wm, _sink, now) = armed_with_picture(1);
    wm.cancel_auto_wish();
    assert!(wm.auto_wish.is_none(), "the wheel cancels the wish");
    wm.poll_auto_control(now);
    assert!(!wm.kvm_active(), "a cancelled wish never starts control");
    repick_starts_control(&mut wm, now);
}

#[test]
fn only_a_real_key_press_cancels_the_wish() {
    use super::auto_control::key_cancels_wish;
    // A real press cancels; a repeat (the picking key still held), a
    // synthetic event and a release do not.
    assert!(key_cancels_wish(true, false, false));
    assert!(!key_cancels_wish(true, true, false), "a repeat does not cancel");
    assert!(!key_cancels_wish(true, false, true), "synthetic does not cancel");
    assert!(!key_cancels_wish(false, false, false), "a release does not cancel");
}

#[test]
fn losing_focus_after_having_it_cancels_the_wish() {
    let (mut wm, _sink, now) = armed_with_picture(1);
    wm.set_focused(false);
    assert!(wm.auto_wish.is_none(), "focus loss cancels the wish");
    wm.poll_auto_control(now);
    assert!(!wm.kvm_active(), "a cancelled wish never starts control");
    // Back and a new pick: the same state starts control again.
    wm.set_focused(true);
    repick_starts_control(&mut wm, now);
}

#[test]
fn a_window_that_never_had_focus_survives_losing_focus() {
    let (mut wm, _sink) = wm_auto_control(1);
    wm.focused = false;
    let now = Instant::now();
    wm.pick_feed(2, now);
    assert!(wm.auto_wish.is_some());
    // A new window that never had focus keeps waiting.
    wm.set_focused(false);
    assert!(wm.auto_wish.is_some(), "it never had focus: the wish waits");
    // Focus gained marks the wish, so losing it again cancels.
    wm.set_focused(true);
    assert!(
        wm.auto_wish.as_ref().is_some_and(|wish| wish.had_focus),
        "focus gained marks the wish"
    );
    wm.set_focused(false);
    assert!(wm.auto_wish.is_none(), "focus gained and lost again cancels");
    wm.handle_frame(frame_of(wm.switch_seq));
    wm.poll_auto_control(now);
    assert!(!wm.kvm_active(), "a cancelled wish never starts control");
}

#[test]
fn opening_a_list_cancels_the_wish() {
    use crate::feed_menu::{ListAction, ListKind};
    let (mut wm, _sink, now) = armed_with_picture(1);
    assert!(wm.apply_list_action(ListAction::Open(ListKind::Feeds)));
    assert!(wm.auto_wish.is_none(), "opening the list cancels the wish");
    wm.close_list();
    wm.poll_auto_control(now);
    assert!(!wm.kvm_active(), "a cancelled wish never starts control");
    repick_starts_control(&mut wm, now);
}

#[test]
fn opening_the_settings_panel_cancels_the_wish() {
    let (mut wm, _sink, now) = armed_with_picture(1);
    wm.open_settings_panel(crate::settings_panel::Section::Sources);
    assert!(wm.auto_wish.is_none(), "opening the panel cancels the wish");
    wm.poll_auto_control(now);
    assert!(!wm.kvm_active(), "a cancelled wish never starts control");
    // Close the panel the way the app does (the request returns the action
    // the window applies), then the same state starts control again.
    let action = wm.settings_panel.request_close();
    wm.apply_panel_action(action);
    assert!(!wm.settings_panel_open(), "the panel must be closed for the re-pick");
    repick_starts_control(&mut wm, now);
}

#[test]
fn opening_the_welcome_page_cancels_the_wish() {
    let (mut wm, _sink, now) = armed_with_picture(1);
    wm.show_welcome();
    assert!(wm.welcome_open(), "the setup must open the welcome page");
    assert!(wm.auto_wish.is_none(), "opening the welcome cancels the wish");
    wm.poll_auto_control(now);
    assert!(!wm.kvm_active(), "a cancelled wish never starts control");
}

#[test]
fn a_new_kvm_state_cancels_the_wish() {
    let (mut wm, _sink, now) = armed_with_picture(1);
    // The user takes control by hand while the wish waits: the wish goes.
    wm.set_kvm_state(KvmState::Active);
    assert!(wm.auto_wish.is_none(), "a new state cancels the wish");
    // And stopping it keeps control off until a new pick.
    wm.set_kvm_state(KvmState::Passive);
    wm.handle_frame(frame_of(wm.switch_seq));
    wm.poll_auto_control(now);
    assert!(!wm.kvm_active(), "staying off until picked again");
    repick_starts_control(&mut wm, now);
}

#[test]
fn apply_sources_cancels_the_wish() {
    let (mut wm, _sink, now) = armed_with_picture(1);
    let old_rt: Vec<pouncelot_config::ConfigDevice> =
        crate::live_apply::runtime_devices(&wm.running_config)
            .into_iter()
            .cloned()
            .collect();
    // The same list: nothing about the sources changed, yet the apply
    // still cancels the wish (task D2).
    wm.apply_sources(&old_rt, &old_rt);
    assert!(wm.auto_wish.is_none(), "an apply cancels the wish");
    wm.poll_auto_control(now);
    assert!(!wm.kvm_active(), "a cancelled wish never starts control");
    repick_starts_control(&mut wm, now);
}

#[test]
fn an_apply_that_moves_the_source_invalidates_its_picture() {
    let (mut wm, _sink, now) = armed_with_picture(1);
    let old_rt: Vec<pouncelot_config::ConfigDevice> =
        crate::live_apply::runtime_devices(&wm.running_config)
            .into_iter()
            .cloned()
            .collect();
    let mut new_rt = old_rt.clone();
    // The same name now reaches another computer: the picture on screen
    // belongs to the old one and must never count for a later pick.
    new_rt[1].by_id = "/dev/v4l/by-id/other-computer".to_string();
    wm.apply_sources(&old_rt, &new_rt);
    assert!(
        !wm.picture_live,
        "a moved source drops the old picture"
    );
    // Re-pick the (marked) active source: the wish arms, but the old
    // picture does not start control.
    wm.pick_feed(2, now);
    assert!(wm.auto_wish.is_some());
    wm.poll_auto_control(now);
    assert!(!wm.kvm_active(), "the old picture never starts control");
    // A new frame of this switch starts it.
    wm.handle_frame(frame_of(wm.switch_seq));
    wm.poll_auto_control(now);
    assert!(wm.kvm_active(), "a new picture starts control");
}

#[test]
fn a_password_request_cancels_the_wish() {
    let (mut wm, _sink, now) = armed_with_picture(1);
    wm.set_network_status(Some(NetworkFeedStatus::PasswordNeeded));
    assert!(wm.auto_wish.is_none(), "the password request cancels at once");
    wm.poll_auto_control(now);
    assert!(!wm.kvm_active(), "a cancelled wish never starts control");
    // Even after the stream comes up, nothing starts without a new pick.
    wm.set_network_status(Some(NetworkFeedStatus::Streaming));
    wm.handle_frame(frame_of(wm.switch_seq));
    wm.poll_auto_control(now);
    assert!(!wm.kvm_active(), "the password cancel is not undone");
    repick_starts_control(&mut wm, now);
}

// ---- Review fixes: what else ends a wish ----

#[test]
fn every_question_that_needs_the_user_cancels_the_wish() {
    let questions = [
        NetworkFeedStatus::NotPaired { host: "h".to_string() },
        NetworkFeedStatus::LoginRefused,
        NetworkFeedStatus::PasswordLoginUnavailable { apple: false },
        NetworkFeedStatus::CertificateNotTrusted,
        NetworkFeedStatus::EncryptionRequired,
        NetworkFeedStatus::Message {
            text: "t".to_string(),
            tone: crate::network_status::StatusTone::Waiting,
            request: Some("do this".to_string()),
        },
    ];
    for status in questions {
        let (mut wm, _sink, _now) = armed_with_picture(1);
        wm.set_network_status(Some(status.clone()));
        assert!(wm.auto_wish.is_none(), "{status:?} must cancel");
    }
    // A state the capture thread gets past by itself keeps the wish.
    let (mut wm, _sink, _now) = armed_with_picture(1);
    wm.set_network_status(Some(NetworkFeedStatus::Connecting));
    assert!(wm.auto_wish.is_some());
}

#[test]
fn a_capture_problem_cancels_the_wish() {
    let (mut wm, _sink, now) = armed_with_picture(1);
    wm.set_capture_problem(Some("no such device".to_string()));
    wm.poll_auto_control(now);
    assert!(!wm.kvm_active(), "a card that comes back later is not a pick");
    assert!(wm.auto_wish.is_none());
}

#[test]
fn a_plain_switch_to_the_source_on_screen_ends_the_wish() {
    let (mut wm, _sink, now) = armed_with_picture(1);
    wm.switch_feed(wm.active_feed + 1);
    wm.poll_auto_control(now);
    assert!(wm.auto_wish.is_none() && !wm.kvm_active());
}

#[test]
fn a_config_change_from_outside_ends_the_wish() {
    let (mut wm, _sink, now) = armed_with_picture(1);
    let mut saved = wm.running_config.clone();
    saved.devices[1].auto_control = false;
    wm.apply_saved_config(&saved);
    wm.poll_auto_control(now);
    assert!(wm.auto_wish.is_none() && !wm.kvm_active());
}

#[test]
fn a_rejected_restart_of_the_source_on_screen_ends_the_wish() {
    let (mut wm, _sink, _now) = armed_with_picture(1);
    let (seq, epoch, active) = (wm.switch_seq, wm.capture_epoch, wm.active_feed);
    wm.on_switch_rejected(active, seq, epoch);
    assert!(wm.auto_wish.is_none());
}

// ============================================================
// Task F: the auto-control toggle is saved to config.yaml by one
// writer thread; the event loop never does the disk I/O.
// ============================================================

/// A config file on disk with two sources (A and B), no `auto_control`
/// keys, and a comment that must survive the edit.
fn auto_control_save_config(dir: &tempfile::TempDir) -> std::path::PathBuf {
    let path = dir.path().join("config.yaml");
    std::fs::write(
        &path,
        "# keep me\ndevices:\n  - name: \"A\"\n    by_id: \"/dev/v4l/by-id/a\"\n  - name: \"B\"\n    by_id: \"/dev/v4l/by-id/b\"\n",
    )
    .expect("write config");
    path
}

#[test]
fn a_toggle_reaches_the_file_and_only_that_source_changes() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let path = auto_control_save_config(&dir);
    let fp = device_manager::fingerprint(&path);
    let (mut wm, _sink) = wm_two_control_sources();
    wm.set_config_path(path.clone(), Some(fp));

    // Feed 2 (B) is unmarked: the toggle turns it on.
    wm.toggle_auto_control(2);
    // Join the writer through the saver (no sleeping): the channel is
    // closed and the thread joined, so the file is final.
    wm.auto_control_saver.join();

    let text = std::fs::read_to_string(&path).expect("read config");
    assert!(
        text.contains("  - name: \"B\"\n    by_id: \"/dev/v4l/by-id/b\"\n    auto_control: true\n"),
        "B must carry the new flag: {text}"
    );
    assert!(text.contains("# keep me"), "comments survive: {text}");
    assert!(
        !text.contains("A\"\n    by_id: \"/dev/v4l/by-id/a\"\n    auto_control"),
        "A must not gain a flag: {text}"
    );

    // The writer thread already recorded the new fingerprint as known (it
    // was current before); polling only drains the outcome.
    assert!(wm.poll_auto_control_saves(), "the success outcome is handled");
    let snap = wm.current_snapshot().expect("snapshot recorded");
    assert_eq!(snap, device_manager::fingerprint(&path));
}

#[test]
fn two_quick_toggles_end_with_the_second_value() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let path = auto_control_save_config(&dir);
    let (mut wm, _sink) = wm_two_control_sources();
    wm.set_config_path(path.clone(), None);

    // Two toggles of the same source back to back: on, then off. The
    // writer's channel is FIFO, so the file must end with the second.
    wm.toggle_auto_control(2);
    wm.toggle_auto_control(2);
    wm.auto_control_saver.join();

    let text = std::fs::read_to_string(&path).expect("read config");
    assert!(
        text.contains("auto_control: false"),
        "the second toggle's value must win: {text}"
    );
    assert!(
        !text.contains("auto_control: true"),
        "the first toggle's value must not survive: {text}"
    );
    assert!(!wm.running_config.devices[1].auto_control);
}

#[test]
fn the_known_fingerprint_follows_only_when_it_was_current_before() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let path = auto_control_save_config(&dir);
    let fp = device_manager::fingerprint(&path);
    // A fingerprint of something else: stands in for "somebody else edited
    // the file and the watcher already applied it" — the snapshot must not
    // be overwritten by our own save's fingerprint.
    let other = dir.path().join("other.yaml");
    std::fs::write(&other, "devices: []\n").expect("write other");
    let other_fp = device_manager::fingerprint(&other);

    // Case 1: the snapshot was current before the save — it follows.
    let (mut wm, _sink) = wm_two_control_sources();
    wm.set_config_path(path.clone(), Some(fp.clone()));
    wm.toggle_auto_control(2);
    wm.auto_control_saver.join();
    wm.poll_auto_control_saves();
    assert_eq!(
        wm.current_snapshot(),
        Some(device_manager::fingerprint(&path)),
        "a current snapshot follows the save"
    );

    // Case 2: the snapshot moved on before the save landed — it stays.
    let (mut wm, _sink) = wm_two_control_sources();
    wm.set_config_path(path.clone(), Some(other_fp.clone()));
    wm.toggle_auto_control(2);
    wm.auto_control_saver.join();
    wm.poll_auto_control_saves();
    assert_eq!(
        wm.current_snapshot(),
        Some(other_fp),
        "a snapshot that moved on is left alone, so the watcher still sees the file"
    );
}

#[test]
fn a_failed_save_is_reported_and_puts_the_flag_back() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    // A path whose parent does not exist: the writer cannot even take the
    // lock, so the save fails.
    let bad = dir.path().join("nope").join("config.yaml");
    let (mut wm, _sink) = wm_two_control_sources();
    wm.set_config_path(bad, None);

    // Feed 2 (B) off -> on in memory; the save of `true` will fail.
    wm.toggle_auto_control(2);
    assert!(wm.running_config.devices[1].auto_control, "the flip lands in memory first");
    wm.auto_control_saver.join();
    let outcomes = wm.auto_control_saver.drain();
    assert_eq!(outcomes.len(), 1, "exactly one outcome");
    match &outcomes[0] {
        crate::window::auto_control_save::AutoControlOutcome::Failed { source, wanted, .. } => {
            assert_eq!(source, "B");
            assert!(*wanted, "the failed value is the one it tried to write");
        }
        other => panic!("expected a failure, got {other:?}"),
    }

    // The event loop's handler (what the WindowCommand reaches) puts the
    // flag back and marks the list dirty.
    let mut app = WindowAppHandler::new(wm);
    app.handle_window_command(super::WindowCommand::AutoControlSaveFailed {
        name: "B".to_string(),
        wanted: true,
        message: "test failure".to_string(),
    });
    assert!(
        !app.wm.running_config.devices[1].auto_control,
        "the flag goes back in the running config"
    );
    assert!(
        !app.wm.full_config.devices[1].auto_control,
        "the flag goes back in the save config"
    );
    assert!(app.wm.list_sections_dirty, "the list rows are marked dirty");

    // A later toggle wins: with the flag already back, a stale failure for
    // `wanted: true` changes nothing.
    app.wm.running_config.devices[1].auto_control = false;
    app.handle_window_command(super::WindowCommand::AutoControlSaveFailed {
        name: "B".to_string(),
        wanted: true,
        message: "stale".to_string(),
    });
    assert!(!app.wm.running_config.devices[1].auto_control);
}

/// Task H: a flag flipped in the list is what the settings show when they
/// open afterwards, and saving the settings keeps it instead of putting an
/// old copy of the file back.
#[test]
fn a_list_toggle_shows_in_the_settings_and_a_save_keeps_it() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let path = auto_control_save_config(&dir);
    let fp = device_manager::fingerprint(&path);
    let (mut wm, _sink) = wm_two_control_sources();
    wm.set_config_path(path.clone(), Some(fp));

    // Feed 2 (B) off -> on: the list writes the one line, in memory at once.
    wm.toggle_auto_control(2);
    wm.auto_control_saver.join();
    wm.poll_auto_control_saves();

    // The settings open from the running config, so they must show the flip.
    wm.open_settings_panel(Section::Sources);
    assert!(
        wm.settings_panel.working().devices[1].auto_control,
        "the settings must show the value the list toggle saved"
    );

    wm.apply_panel_action(crate::settings_panel::PanelAction::SaveRequested);
    wait_for_save(&mut wm, "settings save after a list toggle");
    wm.poll_auto_control_saves();

    let after = std::fs::read_to_string(&path).expect("read config");
    let parsed: pouncelot_config::AppConfig = serde_yaml_ng::from_str(&after).expect("parse");
    assert!(parsed.devices[1].auto_control, "the settings save must keep the flag:\n{after}");
    assert!(parsed.devices[0].auto_control, "the other source keeps its own flag:\n{after}");
}

#[test]
fn no_config_path_means_memory_only() {
    let (mut wm, _sink) = wm_two_control_sources();
    // No set_config_path: the flip stays in memory, no thread starts.
    wm.toggle_auto_control(2);
    assert!(wm.running_config.devices[1].auto_control);
    assert!(wm.full_config.devices[1].auto_control);
    assert!(!wm.auto_control_saver.is_running(), "no writer thread without a config path");
    // Dropping the window manager must not hang or panic.
    drop(wm);
}

// ============================================================
// Item 6.8: a click outside an open list closes it.
// ============================================================

/// Draw the open list headlessly (three passes, like an Area needs) so
/// `panel_rect` holds the rect as drawn; presses are then classified
/// against the real geometry.
fn draw_list(wm: &mut WindowManager) {
    let ctx = crate::egui_look::new_context();
    let sections = wm.list_sections_cache.clone();
    for n in 0..3u32 {
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::Vec2::new(1920.0, 1080.0),
            )),
            time: Some(n as f64 * 0.1),
            ..Default::default()
        };
        let _ = crate::egui_look::run_frame(&ctx, raw, |ui| {
            wm.list_menu.render(ui.ctx(), &sections);
        });
    }
}

/// A window with the feeds list open and drawn, and a bar rect standing in
/// for the top bar: everything at y < 64 is the bar, the panel starts below
/// it. Returns the window and the drawn panel rect.
fn wm_list_open_drawn() -> (WindowManager, egui::Rect) {
    let (mut wm, _sink) = wm_two_control_sources();
    wm.apply_list_action(crate::feed_menu::ListAction::Open(crate::feed_menu::ListKind::Feeds));
    draw_list(&mut wm);
    let panel = wm.list_menu.panel_rect().expect("the list drew a panel");
    wm.bar_hits.bar = Some(egui::Rect::from_min_size(
        egui::Pos2::ZERO,
        egui::Vec2::new(1920.0, panel.min.y - 6.0),
    ));
    (wm, panel)
}

/// A point clearly outside the panel and off the bar: right of and below
/// it, still inside the 1920x1080 screen.
fn point_outside(panel: egui::Rect) -> egui::Pos2 {
    egui::pos2(
        (panel.max.x + 60.0).min(1900.0),
        (panel.max.y + 30.0).min(1070.0),
    )
}

const ALL_BUTTONS: [egui::PointerButton; 3] = [
    egui::PointerButton::Primary,
    egui::PointerButton::Secondary,
    egui::PointerButton::Middle,
];

#[test]
fn press_zone_classifies_bar_panel_and_outside() {
    use super::{press_zone, PressZone};
    let panel = Some(egui::Rect::from_min_size(egui::pos2(16.0, 70.0), egui::vec2(556.0, 900.0)));
    let bar = Some(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1920.0, 64.0)));
    assert_eq!(press_zone(egui::pos2(300.0, 30.0), panel, bar), PressZone::OnBar);
    assert_eq!(press_zone(egui::pos2(300.0, 200.0), panel, bar), PressZone::InPanel);
    assert_eq!(press_zone(egui::pos2(1500.0, 200.0), panel, bar), PressZone::Outside);
    assert_eq!(press_zone(egui::pos2(300.0, 1000.0), panel, bar), PressZone::Outside);
    // Boundaries: a point on the panel's edge is inside; one past it, out.
    assert_eq!(press_zone(egui::pos2(16.0, 70.0), panel, bar), PressZone::InPanel);
    assert_eq!(press_zone(egui::pos2(15.9, 70.0), panel, bar), PressZone::Outside);
    assert_eq!(press_zone(egui::pos2(300.0, 64.0), panel, bar), PressZone::OnBar);
    assert_eq!(press_zone(egui::pos2(300.0, 64.1), panel, bar), PressZone::Outside);
    // No rects: nothing contains a point; the bar wins an overlap.
    assert_eq!(press_zone(egui::pos2(300.0, 30.0), None, None), PressZone::Outside);
    assert_eq!(press_zone(egui::pos2(300.0, 200.0), panel, None), PressZone::InPanel);
    let overlap = Some(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1920.0, 200.0)));
    assert_eq!(press_zone(egui::pos2(300.0, 100.0), panel, overlap), PressZone::OnBar);
}

#[test]
fn a_press_outside_the_list_closes_it_for_every_button() {
    for button in ALL_BUTTONS {
        let (mut wm, _sink) = wm_list_open_drawn();
        let outside = point_outside(wm.list_menu.panel_rect().unwrap());
        // The press closes the list and is used up.
        assert!(
            wm.handle_list_mouse_button(button, true, Some(outside)),
            "the press is used up"
        );
        assert!(!wm.list_menu.is_open(), "the list closed");
        assert!(wm.dismiss_pending[button as usize], "the release owes a swallow");
        // The release is swallowed even though the list is already closed,
        // and wherever it lands.
        assert!(wm.handle_list_mouse_button(button, false, Some(egui::pos2(5.0, 5.0))));
        assert!(!wm.dismiss_pending[button as usize], "the swallow is spent");
        // A later release follows the normal path.
        assert!(!wm.handle_list_mouse_button(button, false, Some(outside)));
    }
}

#[test]
fn a_press_inside_the_panel_or_on_the_bar_keeps_the_list() {
    for button in ALL_BUTTONS {
        let (mut wm, _sink) = wm_list_open_drawn();
        let panel = wm.list_menu.panel_rect().unwrap();
        // Inside the panel where no row is (the title row): stays open and
        // the event follows the normal path.
        let inside = egui::pos2(panel.center().x, panel.min.y + 8.0);
        assert!(!wm.handle_list_mouse_button(button, true, Some(inside)));
        assert_eq!(wm.list_menu.open_kind(), Some(crate::feed_menu::ListKind::Feeds));
        // On the top bar: its buttons act at once with the click; the
        // dismissal keeps out of the way.
        let on_bar = egui::pos2(panel.center().x, 30.0);
        assert!(!wm.handle_list_mouse_button(button, true, Some(on_bar)));
        assert_eq!(wm.list_menu.open_kind(), Some(crate::feed_menu::ListKind::Feeds));
    }
}

#[test]
fn a_drag_from_inside_to_outside_does_not_close_the_list() {
    let (mut wm, _sink) = wm_list_open_drawn();
    let panel = wm.list_menu.panel_rect().unwrap();
    let inside = egui::pos2(panel.center().x, panel.center().y);
    let outside = point_outside(panel);
    // The press starts inside: normal path, the list stays open.
    assert!(!wm.handle_list_mouse_button(egui::PointerButton::Primary, true, Some(inside)));
    assert!(wm.list_menu.is_open());
    // The release ends outside: still open, and nothing is swallowed.
    assert!(!wm.handle_list_mouse_button(egui::PointerButton::Primary, false, Some(outside)));
    assert!(wm.list_menu.is_open());
    assert!(!wm.dismiss_pending[egui::PointerButton::Primary as usize]);
}

#[test]
fn closing_by_a_click_outside_is_no_pick() {
    let (mut wm, _sink) = wm_list_open_drawn();
    let outside = point_outside(wm.list_menu.panel_rect().unwrap());
    let before = wm.active_feed();
    assert!(wm.handle_list_mouse_button(egui::PointerButton::Primary, true, Some(outside)));
    assert!(!wm.list_menu.is_open());
    assert_eq!(wm.active_feed(), before, "no source switched");
    assert!(wm.auto_wish.is_none(), "the dismissal armed no wish");
}

#[test]
fn with_no_list_open_the_dismissal_touches_nothing() {
    let (mut wm, _sink) = wm_two_control_sources();
    // No list open: every event follows the normal path.
    for button in ALL_BUTTONS {
        for pressed in [true, false] {
            assert!(!wm.handle_list_mouse_button(button, pressed, Some(egui::pos2(1500.0, 500.0))));
        }
    }
    // An unknown pointer position never closes anything.
    wm.apply_list_action(crate::feed_menu::ListAction::Open(crate::feed_menu::ListKind::Feeds));
    draw_list(&mut wm);
    for button in ALL_BUTTONS {
        assert!(!wm.handle_list_mouse_button(button, true, None));
    }
    assert!(wm.list_menu.is_open());
    // A closed list leaves no panel rect: a stale rect never closes a press.
    wm.close_list();
    assert!(wm.list_menu.panel_rect().is_none());
    for button in ALL_BUTTONS {
        assert!(!wm.handle_list_mouse_button(button, true, Some(egui::pos2(1500.0, 500.0))));
    }
}

#[test]
fn a_stale_swallow_does_not_eat_a_later_press_release() {
    let (mut wm, _sink) = wm_list_open_drawn();
    let outside = point_outside(wm.list_menu.panel_rect().unwrap());
    // The dismissing press is used up; its release never arrives (focus
    // lost, the window gone for good).
    assert!(wm.handle_list_mouse_button(egui::PointerButton::Primary, true, Some(outside)));
    // A later press of the same button drops the stale swallow ...
    wm.apply_list_action(crate::feed_menu::ListAction::Open(crate::feed_menu::ListKind::Feeds));
    draw_list(&mut wm);
    let inside = egui::pos2(wm.list_menu.panel_rect().unwrap().center().x, 100.0);
    assert!(!wm.handle_list_mouse_button(egui::PointerButton::Primary, true, Some(inside)));
    // ... and its release goes through, not into the stale swallow.
    assert!(!wm.handle_list_mouse_button(egui::PointerButton::Primary, false, Some(inside)));
    assert!(!wm.dismiss_pending[egui::PointerButton::Primary as usize]);
    assert!(wm.list_menu.is_open());
}

#[test]
fn focus_loss_between_press_and_release_leaves_no_button_held() {
    let (mut wm, _sink) = wm_list_open_drawn();
    let outside = point_outside(wm.list_menu.panel_rect().unwrap());
    // Focus loss mid-click ends every held state, the swallow flag aside:
    // the used-up press's release is still swallowed when it arrives.
    wm.hold_gesture.on_mouse_button(
        winit::event::MouseButton::Right,
        true,
        None,
        true,
        Instant::now(),
    );
    assert!(wm.hold_gesture.right_button_down(), "the setup holds a button");
    assert!(wm.handle_list_mouse_button(egui::PointerButton::Primary, true, Some(outside)));
    wm.set_focused(false);
    assert!(!wm.hold_gesture.right_button_down(), "no button held");
    assert!(wm.handle_list_mouse_button(egui::PointerButton::Primary, false, Some(outside)));
    assert!(!wm.dismiss_pending[egui::PointerButton::Primary as usize]);
}

/// The status of a VM that offers this action.
fn offered(action: crate::VmAction) -> crate::NetworkFeedStatus {
    crate::NetworkFeedStatus::VmActionable { vm: "r/default/vm".to_string(), action, problem: None }
}

/// A window that shows a stopped VM with its "Start VM" button, past the
/// half second the button waits, and the commands it sends.
fn app_with_start_button() -> (WindowAppHandler, crossbeam::channel::Receiver<crate::live_apply::CaptureCommand>) {
    let mut app = app_with_bar();
    let (tx, rx) = crossbeam::channel::unbounded();
    app.wm.set_feed_switch_tx(tx);
    app.wm.set_network_status(Some(offered(crate::VmAction::Start)));
    app.wm.bar_hits.vm_button = rect(1100.0, 1200.0);
    let overlay = app.wm.overlay.as_mut().expect("an overlay");
    overlay.backdate_network_animations(Duration::from_secs(1));
    (app, rx)
}

fn starts(rx: &crossbeam::channel::Receiver<crate::live_apply::CaptureCommand>) -> Vec<String> {
    rx.try_iter()
        .filter_map(|command| match command {
            crate::live_apply::CaptureCommand::ChangeVm { vm, action } => Some(format!("{action:?} {vm}")),
            _ => None,
        })
        .collect()
}

const START_BUTTON: egui::Pos2 = egui::pos2(1150.0, 30.0);

#[test]
fn a_click_on_the_vm_button_asks_once_for_the_vm_the_status_names() {
    let (mut app, rx) = app_with_start_button();
    // A click elsewhere asks for nothing.
    app.handle_list_click(None, Some(egui::pos2(1300.0, 30.0)));
    app.handle_list_click(None, None);
    assert!(starts(&rx).is_empty());
    app.handle_list_click(None, Some(START_BUTTON));
    assert_eq!(starts(&rx), ["Start r/default/vm"]);
}

#[test]
fn the_vm_button_takes_nothing_at_once_or_with_something_in_the_way() {
    // A button that has only just appeared.
    let (mut app, rx) = app_with_start_button();
    let overlay = app.wm.overlay.as_mut().expect("an overlay");
    overlay.set_network_status(None);
    overlay.set_network_status(Some(offered(crate::VmAction::Start)));
    app.handle_bar_click(START_BUTTON);
    assert!(starts(&rx).is_empty(), "at once");

    let (mut app, rx) = app_with_start_button();
    set_kvm(&mut app.wm, true);
    app.handle_bar_click(START_BUTTON);
    assert!(starts(&rx).is_empty(), "during control");

    let (mut app, rx) = app_with_start_button();
    app.wm.apply_list_action(crate::feed_menu::ListAction::Open(crate::feed_menu::ListKind::Feeds));
    app.handle_bar_click(START_BUTTON);
    assert!(starts(&rx).is_empty(), "list open");

    let (mut app, rx) = app_with_start_button();
    app.wm.overlay.as_mut().expect("an overlay").set_modal_open(true);
    app.handle_bar_click(START_BUTTON);
    assert!(starts(&rx).is_empty(), "settings open");

    // The status has moved on: the old button's place does nothing.
    let (mut app, rx) = app_with_start_button();
    app.wm.set_network_status(Some(crate::NetworkFeedStatus::VmActing(crate::VmAction::Start)));
    app.handle_bar_click(START_BUTTON);
    assert!(starts(&rx).is_empty(), "starting");
}

#[test]
fn the_vm_button_has_ctrl_enter_and_no_other_key() {
    use winit::keyboard::KeyCode;
    let mods = |shift, ctrl, alt, logo| crate::input::ModifiersState::new(shift, ctrl, alt, logo);
    let ctrl = mods(false, true, false, false);
    let press = |app: &mut WindowAppHandler, held, code| {
        app.wm.input_manager.update_modifiers(held);
        app.vm_button_hotkey(Some(code))
    };

    let (mut app, rx) = app_with_start_button();
    for code in [KeyCode::Enter, KeyCode::NumpadEnter, KeyCode::Space, KeyCode::KeyS] {
        assert!(!press(&mut app, mods(false, false, false, false), code), "{code:?}");
    }
    assert!(!press(&mut app, ctrl, KeyCode::Space));
    for held in [mods(true, true, false, false), mods(false, true, true, false), mods(false, true, false, true)] {
        assert!(!press(&mut app, held, KeyCode::Enter), "{held:?}");
    }
    assert!(starts(&rx).is_empty());
    assert!(press(&mut app, ctrl, KeyCode::Enter));
    assert!(press(&mut app, ctrl, KeyCode::NumpadEnter));
    assert_eq!(starts(&rx).len(), 2);

    let (mut app, rx) = app_with_start_button();
    set_kvm(&mut app.wm, true);
    assert!(!press(&mut app, ctrl, KeyCode::Enter), "during control");
    set_kvm(&mut app.wm, false);
    app.wm.bar_hits.vm_button = None;
    assert!(!press(&mut app, ctrl, KeyCode::Enter), "no button drawn");
    assert!(starts(&rx).is_empty());
}

#[test]
fn a_vm_button_that_comes_back_has_only_just_appeared() {
    let (mut app, rx) = app_with_start_button();
    let armed = |app: &WindowAppHandler| {
        let overlay = app.wm.overlay.as_ref().expect("an overlay");
        overlay.vm_button_armed(Instant::now()).is_some()
    };
    assert!(armed(&app));
    set_kvm(&mut app.wm, true);
    app.wm.sync_top_bar();
    assert!(!armed(&app), "during control");
    set_kvm(&mut app.wm, false);
    app.wm.sync_top_bar();
    app.handle_bar_click(START_BUTTON);
    assert!(starts(&rx).is_empty(), "right after control");

    let (mut app, _rx) = app_with_start_button();
    let overlay = app.wm.overlay.as_mut().expect("an overlay");
    overlay.set_modal_open(true);
    overlay.set_modal_open(false);
    assert!(!armed(&app), "right after the settings");

    let (mut app, _rx) = app_with_start_button();
    app.wm.apply_list_action(crate::feed_menu::ListAction::Open(crate::feed_menu::ListKind::Feeds));
    app.wm.sync_top_bar();
    assert!(!armed(&app), "with a list open");
    app.wm.apply_list_action(crate::feed_menu::ListAction::Close);
    app.wm.sync_top_bar();
    assert!(!armed(&app), "right after the list");
}

/// The button changes under the pointer, from "Resume VM" to "Start VM" or
/// back: a click meant for the old one does nothing, and a later click asks
/// for what the button says then.
#[test]
fn a_button_with_a_new_label_has_only_just_appeared() {
    use crate::VmAction::{Resume, Start};
    for (old, new) in [(Resume, Start), (Start, Resume)] {
        let (mut app, rx) = app_with_start_button();
        let overlay = app.wm.overlay.as_mut().expect("an overlay");
        overlay.set_network_status(Some(offered(old)));
        overlay.backdate_network_animations(Duration::from_secs(1));
        app.handle_bar_click(START_BUTTON);
        assert_eq!(starts(&rx), [format!("{old:?} r/default/vm")]);
        let overlay = app.wm.overlay.as_mut().expect("an overlay");
        overlay.set_network_status(Some(offered(new)));
        app.handle_bar_click(START_BUTTON);
        assert!(starts(&rx).is_empty(), "{old:?} to {new:?}");
        let overlay = app.wm.overlay.as_mut().expect("an overlay");
        overlay.backdate_network_animations(Duration::from_secs(1));
        app.handle_bar_click(START_BUTTON);
        assert_eq!(starts(&rx), [format!("{new:?} r/default/vm")]);
    }
}
