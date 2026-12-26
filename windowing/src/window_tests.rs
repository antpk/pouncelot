use super::{

    active_edges_mask, apply_key_press_supersede, clamp_to_i8_with_remainder,
    cycle_feed_index, local_shortcut_allowed, mouse_send_allowed, next_mouse_report,
    overlay_redraw_due, window_title, AppConfig, Ch9329Sink, KvmManager, KvmState,
    NetworkFeedStatus, SinkError, WindowAppHandler, WindowConfig, WheelSteps, WindowManager,
};

use crate::config::Edge;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};
use winit::event::ElementState;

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
fn cycle_next_wraps_around() {
    // 0-based device 0 → device 1 → feed 2
    assert_eq!(cycle_feed_index(0, 3, true), Some(2));
    // last device wraps to device 0 → feed 1
    assert_eq!(cycle_feed_index(2, 3, true), Some(1));
}

#[test]
fn cycle_prev_wraps_around() {
    // first device wraps to last device → feed 3
    assert_eq!(cycle_feed_index(0, 3, false), Some(3));
    assert_eq!(cycle_feed_index(2, 3, false), Some(2));
}

#[test]
fn cycle_with_no_devices_is_none() {
    assert_eq!(cycle_feed_index(0, 0, true), None);
    assert_eq!(cycle_feed_index(0, 0, false), None);
}

#[test]
fn cycle_single_device_stays_on_it() {
    assert_eq!(cycle_feed_index(0, 1, true), Some(1));
    assert_eq!(cycle_feed_index(0, 1, false), Some(1));
}

#[test]
fn cycle_out_of_range_active_feed_is_clamped() {
    // active_feed >= device_count must not yield an out-of-range feed
    // (e.g. Some(3) when only 2 devices exist) — treat it as device 0.
    assert_eq!(cycle_feed_index(3, 2, true), Some(2));
    assert_eq!(cycle_feed_index(3, 2, false), Some(2));
    assert_eq!(cycle_feed_index(2, 2, true), Some(2));
    assert_eq!(cycle_feed_index(99, 1, false), Some(1));
}

#[test]
fn test_clamp_to_i8_with_remainder_zero() {
    let (clamped, remainder) = clamp_to_i8_with_remainder(0);
    assert_eq!(clamped, 0);
    assert_eq!(remainder, 0);
}

#[test]
fn test_clamp_to_i8_with_remainder_within_range() {
    let (clamped, remainder) = clamp_to_i8_with_remainder(50);
    assert_eq!(clamped, 50);
    assert_eq!(remainder, 0);

    let (clamped, remainder) = clamp_to_i8_with_remainder(-50);
    assert_eq!(clamped, -50);
    assert_eq!(remainder, 0);
}

#[test]
fn test_clamp_to_i8_with_remainder_positive_overflow() {
    // 200 exceeds MAX (127) by 73
    let (clamped, remainder) = clamp_to_i8_with_remainder(200);
    assert_eq!(clamped, 127);
    assert_eq!(remainder, 73);

    // 128 is just over the boundary
    let (clamped, remainder) = clamp_to_i8_with_remainder(128);
    assert_eq!(clamped, 127);
    assert_eq!(remainder, 1);

    // 255 exceeds by 128
    let (clamped, remainder) = clamp_to_i8_with_remainder(255);
    assert_eq!(clamped, 127);
    assert_eq!(remainder, 128);
}

#[test]
fn test_clamp_to_i8_with_remainder_negative_overflow() {
    // -200 exceeds MIN (-127) by -73
    let (clamped, remainder) = clamp_to_i8_with_remainder(-200);
    assert_eq!(clamped, -127);
    assert_eq!(remainder, -73);

    // -129 is just under the boundary
    let (clamped, remainder) = clamp_to_i8_with_remainder(-129);
    assert_eq!(clamped, -127);
    assert_eq!(remainder, -2);

    // -256 exceeds by -129
    let (clamped, remainder) = clamp_to_i8_with_remainder(-256);
    assert_eq!(clamped, -127);
    assert_eq!(remainder, -129);
}

#[test]
fn test_clamp_to_i8_with_remainder_at_boundaries() {
    // Exactly at MAX
    let (clamped, remainder) = clamp_to_i8_with_remainder(127);
    assert_eq!(clamped, 127);
    assert_eq!(remainder, 0);

    // Exactly at MIN
    let (clamped, remainder) = clamp_to_i8_with_remainder(-127);
    assert_eq!(clamped, -127);
    assert_eq!(remainder, 0);

    // One below MIN: clamps to MIN, remainder carries the overflow
    let (clamped, remainder) = clamp_to_i8_with_remainder(-128);
    assert_eq!(clamped, -127);
    assert_eq!(remainder, -1);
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
    #[allow(deprecated)]
    {
        wm.kvm_active = true;
    }
    wm.set_kvm_sender(tx);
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
    #[allow(deprecated)]
    {
        wm.kvm_active = true;
    }
    wm.set_kvm_sender(tx);
    // A button is held on the old target, so switch_feed tries to flush
    // ReleaseAll — but the channel is full.
    wm.kvm_mouse_buttons = 0x01;

    wm.switch_feed(2); // active_feed 0 -> device index 1

    // Legacy single-sender mode: the "old" and new target share this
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
    #[allow(deprecated)]
    {
        wm.kvm_active = true;
    }
    wm.set_kvm_sender(tx);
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
    #[allow(deprecated)]
    {
        wm.kvm_active = true;
    }
    wm.set_kvm_sender(tx);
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
    #[allow(deprecated)]
    {
        wm.kvm_active = true;
    }
    wm.set_kvm_sender(tx);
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
    #[allow(deprecated)]
    {
        wm.kvm_active = true;
    }
    wm.set_kvm_sender(tx);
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
    #[allow(deprecated)]
    {
        wm.kvm_active = true;
    }
    wm.set_kvm_sender(tx);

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
    #[allow(deprecated)]
    {
        wm.kvm_active = true;
    }
    wm.set_kvm_sender(tx);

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
    #[allow(deprecated)]
    {
        wm.kvm_active = true;
    }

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
    #[allow(deprecated)]
    {
        wm.kvm_active = true;
    }
    wm.set_kvm_sender(tx);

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
    #[allow(deprecated)]
    {
        wm.kvm_active = true;
    }
    wm.set_kvm_sender(tx);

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
    #[allow(deprecated)]
    {
        wm.kvm_active = true;
    }
    wm.set_kvm_sender(tx);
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
    #[allow(deprecated)]
    {
        wm.kvm_active = true;
    }
    wm.set_kvm_sender(tx);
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
    #[allow(deprecated)]
    {
        wm.kvm_active = true;
    }
    wm.set_kvm_sender(tx);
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
    #[allow(deprecated)]
    {
        wm.kvm_active = true;
    }
    wm.set_kvm_sender(tx);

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
    #[allow(deprecated)]
    {
        wm.kvm_active = true;
    }
    wm.set_kvm_sender(tx);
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
    #[allow(deprecated)]
    {
        wm.kvm_active = true;
    }
    wm.set_kvm_sender(tx);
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
    #[allow(deprecated)]
    {
        wm.kvm_active = true;
    }
    wm.set_kvm_sender(tx);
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
    #[allow(deprecated)]
    {
        wm.kvm_active = true;
    }
    wm.set_kvm_sender(tx);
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
fn test_mouse_coalescing_remainder_carry() {
    // Simulate accumulating a large delta over multiple events.
    // First event: accumulate 200px rightward.
    let mut pending_dx: i32 = 200;
    
    // First send attempt: clamp to 127, carry 73.
    let (dx1, remainder1) = clamp_to_i8_with_remainder(pending_dx);
    assert_eq!(dx1, 127);
    assert_eq!(remainder1, 73);
    
    // Carry the remainder back for the next send.
    pending_dx = remainder1;
    
    // Second send attempt: send the remaining 73.
    let (dx2, remainder2) = clamp_to_i8_with_remainder(pending_dx);
    assert_eq!(dx2, 73);
    assert_eq!(remainder2, 0);
    
    // Total sent: 127 + 73 = 200 ✓
    assert_eq!(dx1 as i32 + dx2 as i32, 200);
}

#[test]
fn test_mouse_coalescing_multiple_clamped_sends() {
    // Simulate a very large delta requiring multiple sends.
    let mut pending_dx: i32 = 400;
    let mut total_sent: i32 = 0;
    
    // First send: 127, carry 273.
    let (dx1, rem1) = clamp_to_i8_with_remainder(pending_dx);
    pending_dx = rem1;
    total_sent += dx1 as i32;
    
    // Second send: 127, carry 146.
    let (dx2, rem2) = clamp_to_i8_with_remainder(pending_dx);
    pending_dx = rem2;
    total_sent += dx2 as i32;
    
    // Third send: 127, carry 19.
    let (dx3, rem3) = clamp_to_i8_with_remainder(pending_dx);
    pending_dx = rem3;
    total_sent += dx3 as i32;
    
    // Fourth send: 19, done.
    let (dx4, rem4) = clamp_to_i8_with_remainder(pending_dx);
    pending_dx = rem4;
    total_sent += dx4 as i32;
    
    // Verify all sent correctly
    assert_eq!(total_sent, 400);
    assert_eq!(pending_dx, 0);
    assert_eq!(dx1, 127);
    assert_eq!(dx2, 127);
    assert_eq!(dx3, 127);
    assert_eq!(dx4, 19);
}

#[test]
fn test_mouse_coalescing_negative_delta() {
    // Simulate accumulating a large negative delta. CH9329 relative
    // deltas are symmetric, so each step clamps at -127, never -128.
    let mut pending_dx: i32 = -300;
    
    // First send: -127, carry -173.
    let (dx1, rem1) = clamp_to_i8_with_remainder(pending_dx);
    assert_eq!(dx1, -127);
    assert_eq!(rem1, -173);
    
    pending_dx = rem1;
    
    // Second send: -127, carry -46.
    let (dx2, rem2) = clamp_to_i8_with_remainder(pending_dx);
    assert_eq!(dx2, -127);
    assert_eq!(rem2, -46);
    
    pending_dx = rem2;
    
    // Third send: -46, done.
    let (dx3, rem3) = clamp_to_i8_with_remainder(pending_dx);
    assert_eq!(dx3, -46);
    assert_eq!(rem3, 0);
    
    // Verify total
    assert_eq!(dx1 as i32 + dx2 as i32 + dx3 as i32, -300);
}

#[test]
fn test_next_mouse_report_zero_returns_none() {
    assert_eq!(next_mouse_report(0, 0), None);
}

#[test]
fn test_next_mouse_report_small_values_pass_through() {
    assert_eq!(next_mouse_report(10, -20), Some((10, -20, 0, 0)));
}

#[test]
fn test_next_mouse_report_positive_overflow_carries_remainder() {
    // 300 sends 127 now, carries 173 for the next flush.
    assert_eq!(next_mouse_report(300, 0), Some((127, 0, 173, 0)));
    // One past the boundary: sends 127, carries 1.
    assert_eq!(next_mouse_report(128, 0), Some((127, 0, 1, 0)));
}

#[test]
fn test_next_mouse_report_negative_overflow_carries_remainder() {
    // -300 sends -127 now, carries -173 for the next flush (CH9329
    // relative deltas are symmetric: the floor is -127, not -128).
    assert_eq!(next_mouse_report(0, -300), Some((0, -127, 0, -173)));
    // One past the negative boundary: sends -127, carries -2.
    assert_eq!(next_mouse_report(0, -129), Some((0, -127, 0, -2)));
}

#[test]
fn test_next_mouse_report_mixed_axes() {
    // Both axes overflow independently.
    assert_eq!(next_mouse_report(200, -200), Some((127, -127, 73, -73)));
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
    wm.set_kvm_sender(tx);
    #[allow(deprecated)]
    {
        wm.kvm_active = true;
    }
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
fn test_mouse_send_allowed_capacity_one_still_sends_when_empty() {
    // Capacity 1: half would be 0, which would block forever — the floor
    // of 1 lets an empty capacity-1 channel send.
    assert!(mouse_send_allowed(0, 1));
    assert!(!mouse_send_allowed(1, 1));
}

#[test]
fn test_mouse_send_allowed_capacity_two() {
    // Capacity 2: limit is max(1, 1) = 1 — only an empty channel sends.
    assert!(mouse_send_allowed(0, 2));
    assert!(!mouse_send_allowed(1, 2));
}

#[test]
fn test_mouse_send_allowed_capacity_32() {
    // Capacity 32: limit is 16 — send while less than half full.
    assert!(mouse_send_allowed(0, 32));
    assert!(mouse_send_allowed(15, 32));
    assert!(!mouse_send_allowed(16, 32));
    assert!(!mouse_send_allowed(32, 32));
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
    wm.set_kvm_sender(tx);
    #[allow(deprecated)]
    {
        wm.kvm_active = true;
    }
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
    wm.set_kvm_sender(tx);
    #[allow(deprecated)]
    {
        wm.kvm_active = true;
    }
    wm.pending_release_all = true;
    wm.pending_key_release = true;

    wm.flush_pending_key_releases();

    assert!(!wm.pending_release_all);
    assert!(!wm.pending_key_release);
    // ReleaseAll goes out first, then ReleaseKeys (same priority as the
    // about_to_wait retry path) — the target sees the old key state
    // released before the new press lands.
    let mut commands = Vec::new();
    while let Ok(msg) = rx.try_recv() {
        commands.push(msg.command);
    }
    assert_eq!(commands.len(), 2);
    assert!(matches!(commands[0], input_forwarder::Command::ReleaseAll));
    assert!(matches!(commands[1], input_forwarder::Command::ReleaseKeys));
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
    wm.set_kvm_sender(tx);
    #[allow(deprecated)]
    {
        wm.kvm_active = true;
    }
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
    wm.set_kvm_sender(tx);
    #[allow(deprecated)]
    {
        wm.kvm_active = true;
    }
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
    wm.kvm_sender = Some(Box::new(fake.clone()));
    wm.kvm_active = true;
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
        vec![Call::ReleaseAll, Call::ReleaseKeys, Call::KeyDown(KeyCode::KeyB, 0)]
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
    wm.kvm_state = KvmState::Active;
    wm.set_kvm_state(KvmState::Passive);
    assert_eq!(fake.take(), vec![Call::SetForwarding(false), Call::ReleaseAll]);
    wm.set_kvm_state(KvmState::Active);
    assert_eq!(fake.take(), vec![Call::SetForwarding(true)]);
}

#[test]
fn sink_full_on_toggle_to_passive_is_retried_in_order() {
    let (mut wm, fake) = wm_with_fake_sink();
    wm.kvm_state = KvmState::Active;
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
    let (mut wm, legacy) = wm_with_fake_sink();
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
    assert_eq!(legacy.take(), vec![], "the manager's target wins over the legacy sink");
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
    let (mut wm, legacy) = wm_with_fake_sink();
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
    assert_eq!(legacy.take(), vec![], "no stray input reaches the legacy sink");
}

// Review fix: a late SwitchRejected must not revert a LATER successful
// switch. The window moves A → B → C; the rejection of B arrives after
// C succeeded and carries B's seq: stale, ignored, the window stays on
// C. A rejection stamped with the latest seq is still honoured.
#[test]
fn stale_switch_rejected_after_a_newer_switch_is_ignored() {
    let (mut wm, _sink) = wm_with_fake_sink();
    wm.kvm_active = false;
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
    wm.kvm_active = false;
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
    let (mut wm, _legacy) = wm_with_fake_sink();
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

    // KVM off and on through both setters.
    wm.set_kvm_state(KvmState::Passive);
    assert_eq!(fake.take(), vec![Inhibit::Release]);
    wm.set_kvm_active(true);
    assert_eq!(fake.take(), vec![Inhibit::Acquire]);
    wm.set_kvm_active(false);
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
fn overlay_redraw_throttles_live_overlay() {
    // Live within the throttle window: no redraw due yet.
    assert!(!overlay_redraw_due(
        true, true, false, Duration::from_millis(5)
    ));
    assert!(!overlay_redraw_due(
        true, true, false, Duration::from_millis(14)
    ));
    // Live after the interval has passed: redraw due.
    assert!(overlay_redraw_due(
        true, true, false, Duration::from_millis(15)
    ));
    // First frame of a newly live overlay is still throttled (spaced out
    // like every other live-overlay redraw).
    assert!(!overlay_redraw_due(
        true, false, false, Duration::from_millis(0)
    ));
}

#[test]
fn overlay_redraw_clear_frame_throttled_within_interval() {
    // Overlay just expired (was live, not live now): the clear frame is
    // still throttled inside the interval — a window that cannot present
    // (minimized/occluded) would otherwise request a redraw on every
    // event-loop pass. At most one interval late is imperceptible.
    assert!(!overlay_redraw_due(
        false, true, false, Duration::from_millis(0)
    ));
    assert!(!overlay_redraw_due(
        false, true, false, Duration::from_millis(1)
    ));
    // After the interval: the clear frame fires.
    assert!(overlay_redraw_due(
        false, true, false, Duration::from_millis(15)
    ));
}

#[test]
fn overlay_redraw_generation_change_throttled_within_interval() {
    // Overlay state changed: same throttle as every other path — within
    // the interval it is not due (one interval late is fine), after it
    // the redraw fires even with nothing live.
    assert!(!overlay_redraw_due(
        true, true, true, Duration::from_millis(0)
    ));
    assert!(!overlay_redraw_due(
        false, false, true, Duration::from_millis(1)
    ));
    assert!(overlay_redraw_due(
        false, false, true, Duration::from_millis(15)
    ));
}

#[test]
fn overlay_redraw_idle_never_fires() {
    // Nothing live, no transition, no state change: never request a
    // redraw, no matter how much time passed.
    assert!(!overlay_redraw_due(
        false, false, false, Duration::from_secs(60)
    ));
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

/// Same as `wm_with_fake_sink`, with KVM Active in both the legacy flag
/// and the state enum (the transition code reads the enum).
fn wm_kvm_active() -> (WindowManager, RecordingSink) {
    let (mut wm, sink) = wm_with_fake_sink();
    wm.kvm_state = KvmState::Active;
    (wm, sink)
}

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
    app.wm.kvm_active = true;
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
    wm.kvm_active = false;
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
    let mut wm = wm_with_devices(2);
    wm.focused = true;
    let t = Instant::now();
    press_right_ctrl(&mut wm, t);
    wm.switch_feed(2);
    assert!(!hold_fires(&mut wm, t + HOLD));
    assert_eq!(wm.kvm_state(), KvmState::Passive);

    // The same when the source list changes under the hold.
    let mut wm = wm_running(two_source_config());
    wm.focused = true;
    press_right_ctrl(&mut wm, t);
    wm.apply_saved_config(&saved_with(|c| {
        c.devices.remove(0);
    }));
    assert!(!hold_fires(&mut wm, t + HOLD));
}

#[test]
fn a_source_that_became_view_only_during_the_hold_is_not_controlled() {
    let (mut wm, _) = wm_with_fake_sink();
    wm.kvm_active = false;
    wm.focused = true;
    let t = Instant::now();
    press_right_ctrl(&mut wm, t);
    wm.set_kvm_manager(KvmManager::with_sinks(Vec::new()));
    assert!(!wm.can_control());
    assert!(!hold_fires(&mut wm, t + HOLD));
    assert_eq!(wm.kvm_state, KvmState::Passive);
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
    let (mut wm, sink) = wm_kvm_active();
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

#[test]
fn focus_loss_during_the_hold_does_not_toggle() {
    let (mut wm, sink) = wm_with_fake_sink();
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
    wm.kvm_active = false;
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
    let (mut wm, sink) = wm_kvm_active();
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
    wm.kvm_active = false;
    wm.open_settings_panel(Section::Display);
    let action = wm.settings_panel.request_close();
    wm.apply_panel_action(action);
    assert!(!wm.kvm_active_state());
    assert!(!sink.take().contains(&Call::SetForwarding(true)));
}

#[test]
fn keys_while_settings_open_never_reach_the_sink_or_quit() {
    let (mut wm, sink) = wm_kvm_active();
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
    wm.kvm_active = false;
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
    wm.kvm_active = false;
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
    let (mut wm, sink) = wm_kvm_active();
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

// ---- Clipboard chord swallowing (review K2) ----

/// A WindowManager whose clipboard is a fake backend: automated tests
/// must never touch the real clipboard.
fn wm_with_fake_clipboard() -> WindowManager {
    let (mut wm, _sink) = wm_with_fake_sink();
    wm.kvm_active = false;
    let fake = crate::clipboard::FakeClipboard::new(Some("host".into()), None);
    let factory: crate::clipboard::BackendFactory =
        Arc::new(move || Ok(Box::new(fake.clone())));
    wm.clipboard = crate::clipboard::ClipboardWorker::new(factory);
    wm
}

#[test]
fn chord_press_owns_its_repeats_and_release() {
    // K2: Ctrl+V held, Ctrl released first, then more repeats and the
    // release: no text and no key event reaches egui at any point.
    let mut wm = wm_with_fake_clipboard();
    wm.open_settings_panel(Section::Display);
    wm.pending_egui_events.clear();
    let ctrl = crate::input::ModifiersState::new(false, true, false, false);
    let plain = crate::input::ModifiersState::new(false, false, false, false);
    let v = winit::keyboard::Key::Character("v".into());

    // Ctrl held, V pressed: the paste chord is consumed (the request
    // goes to the fake clipboard; nothing reaches egui).
    wm.input_manager_mut().update_modifiers(ctrl);
    assert!(wm.route_panel_key(true, false, Some(KeyCode::KeyV), Some(&v), Some("v")));
    // Ctrl released first; V still held: repeats arrive without Ctrl.
    wm.input_manager_mut().update_modifiers(plain);
    assert!(wm.route_panel_key(true, true, Some(KeyCode::KeyV), Some(&v), Some("v")));
    assert!(wm.route_panel_key(true, true, Some(KeyCode::KeyV), Some(&v), Some("v")));
    // The release, also without Ctrl: swallowed, the cycle ends.
    assert!(wm.route_panel_key(false, false, Some(KeyCode::KeyV), Some(&v), None));
    // No text and no key event: egui saw neither the press nor the release.
    assert!(
        !wm.pending_egui_events
            .iter()
            .any(|e| matches!(e, egui::Event::Text(_) | egui::Event::Key { .. })),
        "egui saw a raw chord key: {:?}",
        wm.pending_egui_events
    );
    // The release cleared the memory: a plain V now types.
    wm.route_panel_key(true, false, Some(KeyCode::KeyV), Some(&v), Some("v"));
    assert!(
        wm.pending_egui_events
            .iter()
            .any(|e| matches!(e, egui::Event::Text(t) if t == "v")),
        "after the cycle a plain V must reach egui"
    );
}

#[test]
fn shift_delete_cycle_is_swallowed_too() {
    // K2: Shift+Delete — same pattern: the press is consumed as Cut;
    // Shift released first; repeats and the release are swallowed.
    let mut wm = wm_with_fake_clipboard();
    wm.open_settings_panel(Section::Display);
    // L1b: the cut chord only lands while the copy worker is opened
    // and idle; wait for the pre-warm before pressing.
    assert!(wait_cut_ready(&mut wm), "the pre-warmed worker is ready for a cut");
    wm.pending_egui_events.clear();
    let shift = crate::input::ModifiersState::new(true, false, false, false);
    let plain = crate::input::ModifiersState::new(false, false, false, false);
    let del = winit::keyboard::Key::Named(winit::keyboard::NamedKey::Delete);

    wm.input_manager_mut().update_modifiers(shift);
    assert!(wm.route_panel_key(true, false, Some(KeyCode::Delete), Some(&del), None));
    assert_eq!(
        wm.pending_egui_events
            .iter()
            .filter(|e| matches!(e, egui::Event::Cut))
            .count(),
        1,
        "the press acts once"
    );
    // Shift released first; repeats without Shift.
    wm.input_manager_mut().update_modifiers(plain);
    assert!(wm.route_panel_key(true, true, Some(KeyCode::Delete), Some(&del), None));
    assert!(wm.route_panel_key(true, true, Some(KeyCode::Delete), Some(&del), None));
    // The release: swallowed.
    assert!(wm.route_panel_key(false, false, Some(KeyCode::Delete), Some(&del), None));
    // Still exactly one Cut, and no raw key or text reached egui.
    assert_eq!(
        wm.pending_egui_events
            .iter()
            .filter(|e| matches!(e, egui::Event::Cut))
            .count(),
        1
    );
    assert!(!wm.pending_egui_events
        .iter()
        .any(|e| matches!(e, egui::Event::Text(_) | egui::Event::Key { .. })));
}

#[test]
fn a_key_that_went_to_egui_keeps_its_release() {
    // K2: the swallow memory belongs to a chord press only. A plain key
    // press went to egui; its release must reach egui too.
    let mut wm = wm_with_fake_clipboard();
    wm.open_settings_panel(Section::Display);
    wm.pending_egui_events.clear();
    wm.input_manager_mut()
        .update_modifiers(crate::input::ModifiersState::new(false, false, false, false));
    let a = winit::keyboard::Key::Character("a".into());
    // Press: egui's (key event + text).
    assert!(wm.route_panel_key(true, false, Some(KeyCode::KeyA), Some(&a), Some("a")));
    // Release: also egui's.
    assert!(wm.route_panel_key(false, false, Some(KeyCode::KeyA), Some(&a), None));
    assert!(
        wm.pending_egui_events
            .iter()
            .any(|e| matches!(e, egui::Event::Key { pressed: false, .. })),
        "the release of a key egui saw must reach it: {:?}",
        wm.pending_egui_events
    );
}

#[test]
fn chord_memory_clears_on_modal_close_and_focus_loss() {
    // K2: the memory does not outlive the modal; focus loss drops it too.
    let mut wm = wm_with_fake_clipboard();
    wm.open_settings_panel(Section::Display);
    wm.input_manager_mut()
        .update_modifiers(crate::input::ModifiersState::new(false, true, false, false));
    let v = winit::keyboard::Key::Character("v".into());
    wm.route_panel_key(true, false, Some(KeyCode::KeyV), Some(&v), Some("v"));
    assert_eq!(wm.consumed_chord_keys, vec![KeyCode::KeyV]);
    let action = wm.settings_panel.request_close();
    wm.apply_panel_action(action);
    assert!(!wm.settings_panel_open());
    assert!(
        wm.consumed_chord_keys.is_empty(),
        "modal close clears the chord memory"
    );
    // Focus loss: the WindowManager method the Focused(false) arm calls.
    wm.consumed_chord_keys.push(KeyCode::KeyV);
    wm.clear_chord_memory();
    assert!(wm.consumed_chord_keys.is_empty());
}

#[test]
fn a_chord_press_followed_by_a_modifiers_change_keeps_its_release() {
    // L2: press V (plain, egui's), then Ctrl goes down, then V is
    // released. The release must not be classified as a chord by the
    // modifiers that arrived after the press: egui saw the V press, so
    // it must see the V release, and nothing may be pasted.
    let mut wm = wm_with_fake_clipboard();
    wm.open_settings_panel(Section::Display);
    wm.pending_egui_events.clear();
    let plain = crate::input::ModifiersState::new(false, false, false, false);
    let ctrl = crate::input::ModifiersState::new(false, true, false, false);
    let v = winit::keyboard::Key::Character("v".into());
    // Plain V press: egui's (key event + text), no chord.
    wm.input_manager_mut().update_modifiers(plain);
    assert!(wm.route_panel_key(true, false, Some(KeyCode::KeyV), Some(&v), Some("v")));
    // Ctrl goes down while V is held.
    wm.input_manager_mut().update_modifiers(ctrl);
    // V release with Ctrl now held: egui's, not a chord.
    assert!(wm.route_panel_key(false, false, Some(KeyCode::KeyV), Some(&v), None));
    assert!(
        wm.pending_egui_events
            .iter()
            .any(|e| matches!(e, egui::Event::Key { pressed: false, .. })),
        "the release of a key egui saw must reach it: {:?}",
        wm.pending_egui_events
    );
    // Nothing was pasted: no chord press ever happened.
    assert!(
        wm.consumed_chord_keys.is_empty(),
        "a plain press must not be remembered as a chord: {:?}",
        wm.consumed_chord_keys
    );
}

#[test]
fn two_chords_held_at_once_both_keep_their_events() {
    // L2: Ctrl+V held, then Ctrl+C pressed: both presses are chords and
    // both are remembered. Releasing either order must swallow both
    // releases; egui sees no raw V or C press or release.
    let mut wm = wm_with_fake_clipboard();
    wm.open_settings_panel(Section::Display);
    wm.pending_egui_events.clear();
    let ctrl = crate::input::ModifiersState::new(false, true, false, false);
    let v = winit::keyboard::Key::Character("v".into());
    let c = winit::keyboard::Key::Character("c".into());
    wm.input_manager_mut().update_modifiers(ctrl);
    // Ctrl+V press: chord, paste.
    assert!(wm.route_panel_key(true, false, Some(KeyCode::KeyV), Some(&v), None));
    // Ctrl+C press while V is still held: chord, copy.
    assert!(wm.route_panel_key(true, false, Some(KeyCode::KeyC), Some(&c), None));
    assert_eq!(
        wm.consumed_chord_keys,
        vec![KeyCode::KeyV, KeyCode::KeyC],
        "both held chords are remembered"
    );
    // Release in one order: V then C. Both swallowed.
    assert!(wm.route_panel_key(false, false, Some(KeyCode::KeyV), Some(&v), None));
    assert!(wm.route_panel_key(false, false, Some(KeyCode::KeyC), Some(&c), None));
    assert!(wm.consumed_chord_keys.is_empty());
    // The other order, from a fresh start: C then V. Both swallowed.
    assert!(wm.route_panel_key(true, false, Some(KeyCode::KeyC), Some(&c), None));
    assert!(wm.route_panel_key(true, false, Some(KeyCode::KeyV), Some(&v), None));
    assert!(wm.route_panel_key(false, false, Some(KeyCode::KeyC), Some(&c), None));
    assert!(wm.route_panel_key(false, false, Some(KeyCode::KeyV), Some(&v), None));
    assert!(wm.consumed_chord_keys.is_empty());
    // No raw V or C press or release reached egui; only the Copy event
    // (from the C chords) may be there — never a Key or Text event.
    assert!(
        !wm.pending_egui_events
            .iter()
            .any(|e| matches!(e, egui::Event::Key { .. } | egui::Event::Text(_))),
        "no raw key or text reached egui: {:?}",
        wm.pending_egui_events
    );
}

// ---- Paste-token invalidation (review K3) ----

#[test]
fn token_moves_when_the_source_list_changes_under_the_selection() {
    // K3: the wrong-source paste scenario — row 0 is selected and a paste
    // is asked for; the list is then replaced under it and the selection
    // stays row 0. The token must differ even though section, source and
    // focus are unchanged.
    let (mut wm, _sink) = wm_with_fake_sink();
    wm.kvm_active = false;
    wm.set_app_config(two_source_config());
    wm.open_settings_panel(Section::Sources);
    wm.settings_panel.select_source(0);
    let token_before = wm.clipboard_token();
    assert_eq!(token_before.source, 0);

    // The list shrinks to one source; the selection clamps to row 0.
    let mut single = two_source_config();
    single.devices.truncate(1);
    wm.settings_panel.reload_working(&single);
    let token_after = wm.clipboard_token();
    assert_eq!(token_after.source, token_before.source, "the row number is the same");
    assert_eq!(token_after.modal_session, token_before.modal_session);
    assert_ne!(token_after, token_before, "the generation moved");

    // Even selecting the row that is already selected raises the counter
    // — over-invalidating is the safe direction.
    let g = wm.settings_panel.sources_generation();
    wm.settings_panel.select_source(0);
    assert!(
        wm.settings_panel.sources_generation() > g,
        "a same-row select still raises the generation"
    );
}

#[test]
fn welcome_token_moves_when_the_card_rows_change() {
    // K3: the welcome card rows belong to the paste token — a discovery
    // sync that changes the rows must move the token; an identical
    // rebuild must not.
    let (mut wm, _sink) = wm_with_fake_sink();
    wm.kvm_active = false;
    wm.show_welcome();
    let token_before = wm.clipboard_token();
    let card = || device_manager::CaptureCandidate {
        by_id: "card-a".to_string(),
        display_name: "Card A".to_string(),
        video_node: Some("/dev/video0".to_string()),
        connected: true,
        configured_as: None,
    };
    wm.welcome.sync_rows(&[card()]);
    let token_after = wm.clipboard_token();
    assert_ne!(token_after, token_before, "a row appeared: the token moved");
    wm.welcome.sync_rows(&[card()]);
    assert_eq!(wm.clipboard_token(), token_after, "an identical rebuild does not move it");
}

#[test]
fn welcome_save_bumps_the_modal_session() {
    // K3: starting the welcome save and its success move the modal
    // session, so a paste in flight cannot land after the screen
    // switches state.
    let dir = tempfile::TempDir::new().expect("tempdir");
    let path = dir.path().join("config.yaml");
    let (mut wm, _sink) = wm_with_fake_sink();
    wm.kvm_active = false;
    wm.set_app_config(pouncelot_config::AppConfig::default());
    wm.set_config_path(path.clone(), Some(device_manager::fingerprint(&path)));
    wm.show_welcome();
    let session_at_open = wm.modal_session;
    wm.welcome.remotes.push(crate::welcome::WelcomeRemote {
        kind: crate::welcome::WelcomeRemoteKind::GameStream,
        host: "192.168.1.20".to_string(),
        port: 47989,
    });
    wm.apply_welcome_action(crate::welcome::WelcomeAction::Start);
    assert!(wm.welcome.is_saving());
    assert_eq!(
        wm.modal_session,
        session_at_open + 1,
        "starting the save bumps the session"
    );
    for _ in 0..500 {
        wm.poll_welcome();
        if wm.welcome_save_rx.is_none() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(wm.welcome_save_rx.is_none(), "save worker reported");
    assert_eq!(
        wm.modal_session,
        session_at_open + 2,
        "the successful save bumps the session again"
    );
}

#[test]
fn cut_is_consumed_when_the_clipboard_cannot_open() {
    // K4/L1b: egui deletes the selection before the cut text reaches
    // the clipboard. A cut is only pushed when the copy worker has
    // opened and is idle (`cut_ready`); while the first open runs —
    // and after it failed — the cut chord is consumed without
    // Event::Cut, so the field keeps its text. The next modal open
    // re-probes; once that open completes the cut works again.
    use std::sync::atomic::{AtomicUsize, Ordering};
    let opens = Arc::new(AtomicUsize::new(0));
    let factory: crate::clipboard::BackendFactory = {
        let opens = Arc::clone(&opens);
        Arc::new(move || {
            // The first two opens fail (the manual pre-warm and the
            // first panel open); the third succeeds.
            if opens.fetch_add(1, Ordering::SeqCst) < 2 {
                Err(crate::clipboard::ClipboardError::Unavailable(
                    "no clipboard".to_string(),
                ))
            } else {
                Ok(Box::new(crate::clipboard::FakeClipboard::empty()))
            }
        })
    };
    let (mut wm, _sink) = wm_with_fake_sink();
    wm.kvm_active = false;
    wm.clipboard = crate::clipboard::ClipboardWorker::new(factory);
    wm.clipboard.prewarm_copy();
    // Wait for the first failed open: count the factory calls and poll
    // until the OpenFailed reply has retired the worker — cut_ready()
    // is false both while the open runs and after it failed.
    for _ in 0..500 {
        wm.poll_clipboard();
        if opens.load(Ordering::SeqCst) >= 1 && !wm.clipboard.has_live_worker() {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(opens.load(Ordering::SeqCst), 1, "the first open ran");
    assert!(!wm.clipboard.has_live_worker(), "the failed open retires the worker");
    assert!(!wm.clipboard.cut_ready(), "the failed open keeps the cut chord consumed");

    // Opening a modal re-probes — and fails again (the second open).
    wm.open_settings_panel(Section::Display);
    for _ in 0..500 {
        wm.poll_clipboard();
        if opens.load(Ordering::SeqCst) >= 2 && !wm.clipboard.has_live_worker() {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(opens.load(Ordering::SeqCst), 2, "the re-probe open ran");
    assert!(!wm.clipboard.cut_ready(), "the second failed open keeps the cut chord consumed");

    // The cut chord is consumed: no Event::Cut, so egui keeps the
    // selection. Its release closes the cycle.
    wm.pending_egui_events.clear();
    let shift = crate::input::ModifiersState::new(true, false, false, false);
    let del = winit::keyboard::Key::Named(winit::keyboard::NamedKey::Delete);
    wm.input_manager_mut().update_modifiers(shift);
    assert!(wm.route_panel_key(true, false, Some(KeyCode::Delete), Some(&del), None));
    assert!(wm.route_panel_key(false, false, Some(KeyCode::Delete), Some(&del), None));
    assert!(
        !wm.pending_egui_events
            .iter()
            .any(|e| matches!(e, egui::Event::Cut)),
        "the cut chord is consumed without Event::Cut: {:?}",
        wm.pending_egui_events
    );

    // The copy chord still passes (a copy deletes nothing).
    let ctrl = crate::input::ModifiersState::new(false, true, false, false);
    let c = winit::keyboard::Key::Character("c".into());
    wm.input_manager_mut().update_modifiers(ctrl);
    assert!(wm.route_panel_key(true, false, Some(KeyCode::KeyC), Some(&c), Some("c")));
    assert!(wm.pending_egui_events.iter().any(|e| matches!(e, egui::Event::Copy)));
    wm.route_panel_key(false, false, Some(KeyCode::KeyC), Some(&c), None);

    // Closing and reopening re-probes: the third open succeeds. The
    // cut chord only works again once that open has completed — wait
    // for `cut_ready()` instead of assuming the cut lands while the
    // open still runs.
    let close_action = wm.settings_panel.request_close();
    wm.apply_panel_action(close_action);
    wm.open_settings_panel(Section::Display);
    assert!(
        wait_cut_ready(&mut wm),
        "once the third open completes the cut is ready again"
    );
    wm.pending_egui_events.clear();
    wm.input_manager_mut().update_modifiers(shift);
    assert!(wm.route_panel_key(true, false, Some(KeyCode::Delete), Some(&del), None));
    assert!(
        wm.pending_egui_events.iter().any(|e| matches!(e, egui::Event::Cut)),
        "after the re-probe the cut chord works again"
    );
}

// ---- Clipboard through the window (review K5) ----

/// A WindowManager whose clipboard is a fake whose state the test can
/// read and steer. `unblock`: a one-shot receiver that blocks the next
/// read, like a stuck clipboard owner (D4).
fn wm_with_spy_clipboard(
    contents: Option<String>,
    unblock: Option<std::sync::mpsc::Receiver<()>>,
) -> (WindowManager, Arc<std::sync::Mutex<crate::clipboard::FakeState>>) {
    let fake = crate::clipboard::FakeClipboard::new(contents, unblock);
    let state = fake.state();
    let factory: crate::clipboard::BackendFactory =
        Arc::new(move || Ok(Box::new(fake.clone())));
    let (mut wm, _sink) = wm_with_fake_sink();
    wm.kvm_active = false;
    wm.clipboard = crate::clipboard::ClipboardWorker::new(factory);
    (wm, state)
}

/// A Ctrl+<key> chord through route_panel_key, the way
/// handle_keyboard_input calls it for a fresh press.
fn chord_press(wm: &mut WindowManager, code: KeyCode, logical: &str) -> bool {
    let mods = crate::input::ModifiersState::new(false, true, false, false);
    wm.input_manager_mut().update_modifiers(mods);
    wm.route_panel_key(
        true,
        false,
        Some(code),
        Some(&winit::keyboard::Key::Character(logical.into())),
        Some(logical),
    )
}

/// Poll the clipboard worker until a cut is ready (bounded wait): the
/// cut chord needs an opened, idle copy worker with nothing queued
/// (L1b).
fn wait_cut_ready(wm: &mut WindowManager) -> bool {
    for _ in 0..500 {
        wm.poll_clipboard();
        if wm.clipboard.cut_ready() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    wm.clipboard.cut_ready()
}

/// Poll until a paste event lands (bounded wait).
fn wait_for_paste(wm: &mut WindowManager) -> bool {
    for _ in 0..500 {
        if wm.poll_clipboard() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    false
}

/// Poll the worker for a while, then report whether a paste event ever
/// landed (the drop tests need the replies consumed, not just awaited).
fn poll_for_a_while(wm: &mut WindowManager) {
    for _ in 0..500 {
        wm.poll_clipboard();
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn has_paste_event(wm: &WindowManager) -> bool {
    wm.pending_egui_events
        .iter()
        .any(|e| matches!(e, egui::Event::Paste(_)))
}

#[test]
fn paste_arrives_trimmed() {
    // D1/D2 through the window: a Ctrl+V chord drives route_panel_key ->
    // the paste slot -> poll_clipboard, and the event egui receives has
    // the trailing CR/LF removed.
    let (mut wm, _state) = wm_with_spy_clipboard(Some("host\r\n".to_string()), None);
    wm.open_settings_panel(Section::Sources);
    assert!(chord_press(&mut wm, KeyCode::KeyV, "v"));
    assert!(wait_for_paste(&mut wm), "the paste reply landed");
    let pasted = wm.pending_egui_events.iter().find_map(|e| match e {
        egui::Event::Paste(c) => Some(c.to_string()),
        _ => None,
    });
    assert_eq!(pasted.as_deref(), Some("host"), "the paste event carries the trimmed text");
}

#[test]
fn empty_clipboard_gives_no_paste_event() {
    // D1 through the window: an empty clipboard gives no event.
    let (mut wm, _state) = wm_with_spy_clipboard(None, None);
    wm.open_settings_panel(Section::Sources);
    assert!(chord_press(&mut wm, KeyCode::KeyV, "v"));
    // The NoText reply is consumed; wait for the worker to be done by
    // giving it time, then assert nothing was pushed.
    poll_for_a_while(&mut wm);
    assert!(!has_paste_event(&wm), "an empty clipboard pastes nothing");
}

#[test]
fn paste_dropped_after_close() {
    // D5 through the window: the panel closed while the paste was in
    // flight — the reply must not land.
    let (tx, rx) = std::sync::mpsc::channel();
    let (mut wm, _state) = wm_with_spy_clipboard(Some("host".to_string()), Some(rx));
    wm.open_settings_panel(Section::Sources);
    assert!(chord_press(&mut wm, KeyCode::KeyV, "v"));
    // Close while the read is stuck.
    let action = wm.settings_panel.request_close();
    wm.apply_panel_action(action);
    // Release the stuck read; the reply arrives with the old token.
    drop(tx);
    poll_for_a_while(&mut wm);
    assert!(!has_paste_event(&wm), "a paste after close is dropped");
}

#[test]
fn paste_dropped_after_close_and_reopen() {
    // D5 through the window: closed and reopened — the session moved
    // twice; the reply is dropped even though a panel is open again.
    let (tx, rx) = std::sync::mpsc::channel();
    let (mut wm, _state) = wm_with_spy_clipboard(Some("host".to_string()), Some(rx));
    wm.open_settings_panel(Section::Sources);
    assert!(chord_press(&mut wm, KeyCode::KeyV, "v"));
    let action = wm.settings_panel.request_close();
    wm.apply_panel_action(action);
    wm.open_settings_panel(Section::Sources);
    drop(tx);
    poll_for_a_while(&mut wm);
    assert!(!has_paste_event(&wm), "a paste after close and reopen is dropped");
}

#[test]
fn paste_dropped_after_focus_change() {
    // D5 through the window: the focused widget changed while the paste
    // was in flight.
    let (tx, rx) = std::sync::mpsc::channel();
    let (mut wm, _state) = wm_with_spy_clipboard(Some("host".to_string()), Some(rx));
    wm.open_settings_panel(Section::Sources);
    assert!(chord_press(&mut wm, KeyCode::KeyV, "v"));
    // egui focus moved to another widget (the render pass updates this
    // every frame from egui's memory).
    wm.focused_egui_id = Some(egui::Id::new("another-field"));
    drop(tx);
    poll_for_a_while(&mut wm);
    assert!(!has_paste_event(&wm), "a paste after a focus change is dropped");
}

#[test]
fn paste_dropped_after_the_selected_source_is_removed() {
    // D5 + K3 through the window: row 0 is selected and a paste is
    // asked for; the source is removed — the working copy no longer
    // holds it — and the selection stays row 0. The reply must not
    // land; only the generation tells the two lists apart. (The panel's
    // own remove action is private to the panel module; replacing the
    // working copy here is what the remove does to it.)
    let (tx, rx) = std::sync::mpsc::channel();
    let (mut wm, _state) = wm_with_spy_clipboard(Some("host".to_string()), Some(rx));
    wm.set_app_config(two_source_config());
    wm.open_settings_panel(Section::Sources);
    wm.settings_panel.select_source(0);
    assert!(chord_press(&mut wm, KeyCode::KeyV, "v"));
    let mut single = two_source_config();
    single.devices.truncate(1);
    wm.settings_panel.reload_working(&single);
    assert_eq!(wm.settings_panel.selected_source(), 0, "the row number is the same");
    drop(tx);
    poll_for_a_while(&mut wm);
    assert!(
        !has_paste_event(&wm),
        "a paste whose source was removed is dropped"
    );
}

#[test]
fn copy_and_cut_chords_give_events_and_consume_the_key() {
    // D3 through the window: the copy and cut chords push their egui
    // events and consume the key — the caller does not forward it, so
    // no key event reaches egui.
    let (mut wm, _state) = wm_with_spy_clipboard(Some("host".to_string()), None);
    wm.open_settings_panel(Section::Sources);
    wm.pending_egui_events.clear();

    assert!(chord_press(&mut wm, KeyCode::KeyC, "c"), "the chord consumed the press");
    assert!(
        wm.pending_egui_events.iter().any(|e| matches!(e, egui::Event::Copy)),
        "Ctrl+C pushes Event::Copy"
    );
    // The release of the consumed chord is ours too.
    let mods = crate::input::ModifiersState::new(false, true, false, false);
    wm.input_manager_mut().update_modifiers(mods);
    assert!(wm.route_panel_key(
        false,
        false,
        Some(KeyCode::KeyC),
        Some(&winit::keyboard::Key::Character("c".into())),
        None
    ));

    wm.pending_egui_events.clear();
    // L1b: the cut chord only lands while the copy worker is opened
    // and idle; the panel open pre-warmed it — wait for that, then cut.
    assert!(wait_cut_ready(&mut wm), "the pre-warmed worker is ready for a cut");
    assert!(chord_press(&mut wm, KeyCode::KeyX, "x"), "the chord consumed the press");
    assert!(
        wm.pending_egui_events.iter().any(|e| matches!(e, egui::Event::Cut)),
        "Ctrl+X pushes Event::Cut"
    );
}

#[test]
fn cut_during_a_blocked_open_is_consumed_and_works_after_it() {
    // L1b: while the copy worker's open is blocked the cut chord is
    // consumed — no Event::Cut, so the field keeps its text. Once the
    // open completes and `cut_ready()` turns true, the next Ctrl+X
    // pushes Event::Cut.
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    // The closure must be Send + Sync: hold the receiver in a Mutex.
    let rx = std::sync::Mutex::new(Some(rx));
    let factory: crate::clipboard::BackendFactory = Arc::new(move || {
        // The open blocks until the test releases it.
        let blocker = rx.lock().expect("factory lock").take();
        if let Some(rx) = blocker {
            let _ = rx.recv();
        }
        Ok(Box::new(crate::clipboard::FakeClipboard::empty()))
    });
    let (mut wm, _sink) = wm_with_fake_sink();
    wm.kvm_active = false;
    wm.clipboard = crate::clipboard::ClipboardWorker::new(factory);
    wm.open_settings_panel(Section::Sources);
    // The open is blocked: the cut chord is consumed, no Event::Cut.
    wm.pending_egui_events.clear();
    let ctrl = crate::input::ModifiersState::new(false, true, false, false);
    let x = winit::keyboard::Key::Character("x".into());
    wm.input_manager_mut().update_modifiers(ctrl);
    assert!(wm.route_panel_key(true, false, Some(KeyCode::KeyX), Some(&x), Some("x")));
    assert!(
        !wm.pending_egui_events.iter().any(|e| matches!(e, egui::Event::Cut)),
        "a cut during the blocked open is consumed: {:?}",
        wm.pending_egui_events
    );
    // Release the factory; once the worker has opened, the cut works.
    drop(tx);
    assert!(wait_cut_ready(&mut wm), "the open completed: the cut is ready");
    wm.pending_egui_events.clear();
    wm.input_manager_mut().update_modifiers(ctrl);
    assert!(wm.route_panel_key(true, false, Some(KeyCode::KeyX), Some(&x), Some("x")));
    assert!(
        wm.pending_egui_events.iter().any(|e| matches!(e, egui::Event::Cut)),
        "after the open the cut chord pushes Event::Cut"
    );
}

#[test]
fn copy_text_output_reaches_the_clipboard_worker() {
    // K5: the extracted function — egui's CopyText output commands go
    // to the clipboard worker; the fake receives the text.
    let (mut wm, state) = wm_with_spy_clipboard(Some("old".to_string()), None);
    wm.apply_copy_commands(&[egui::OutputCommand::CopyText("secret".to_string())]);
    for _ in 0..500 {
        if state.lock().expect("fake lock").contents.as_deref() == Some("secret") {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(
        state.lock().expect("fake lock").contents.as_deref(),
        Some("secret"),
        "the CopyText command reached the clipboard"
    );
    // Drain the Set reply so nothing lingers.
    wm.poll_clipboard();
}

#[test]
fn masked_password_field_copies_nothing() {
    // D3 through a real egui pass: a masked field never emits a
    // CopyText command, even when the app pushes Event::Copy (what
    // route_panel_key does for Ctrl+C) — egui's copy_if_not_password
    // guard. The plain field next to it does copy, proving the event
    // reaches the widget.
    let ctx = egui::Context::default();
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
            ctx.run_ui(raw, |ui| {
                egui::CentralPanel::default().show(ui.ctx(), |ui| {
                    let r1 = egui::TextEdit::singleline(&mut plain)
                        .id(egui::Id::new("plain"))
                        .show(ui);
                    let r2 = egui::TextEdit::singleline(&mut masked)
                        .id(egui::Id::new("masked"))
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

#[test]
fn welcome_screen_owns_keys_and_skip_closes_it() {
    let (mut wm, sink) = wm_with_fake_sink();
    wm.kvm_active = false;
    wm.show_welcome();
    assert!(wm.welcome_open() && wm.modal_open() && wm.list_open());
    sink.take();
    // Esc does not close the welcome screen; Ctrl+S is not a shortcut;
    // keys go to egui, never to local shortcuts or the KVM sink.
    assert!(wm.route_panel_key(true, false, Some(KeyCode::Escape), None, None));
    assert!(wm.welcome_open());
    assert!(wm.route_panel_key(true, false, Some(KeyCode::KeyA), None, Some("a")));
    assert!(!wm.pending_egui_events.is_empty(), "keys reach egui text fields");
    assert_eq!(sink.take(), Vec::<Call>::new());
    // Start with nothing chosen does nothing.
    wm.apply_welcome_action(crate::welcome::WelcomeAction::Start);
    assert!(wm.welcome_save_rx.is_none());
    wm.apply_welcome_action(crate::welcome::WelcomeAction::Skip);
    assert!(!wm.welcome_open() && !wm.modal_open());
}

#[test]
fn welcome_start_writes_first_config_and_requests_restart() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let path = dir.path().join("config.yaml");
    let (mut wm, _sink) = wm_with_fake_sink();
    wm.kvm_active = false;
    let mut base = pouncelot_config::AppConfig::default();
    base.input.settings_key = "F11".to_string();
    wm.set_app_config(base);
    wm.set_config_path(path.clone(), Some(device_manager::fingerprint(&path)));
    wm.show_welcome();
    wm.welcome.remotes.push(crate::welcome::WelcomeRemote { kind: crate::welcome::WelcomeRemoteKind::GameStream, host: "192.168.1.20".to_string(), port: 47989 });
    wm.apply_welcome_action(crate::welcome::WelcomeAction::Start);
    assert!(wm.welcome.is_saving());
    // Skip is ignored while the first config is being written.
    wm.apply_welcome_action(crate::welcome::WelcomeAction::Skip);
    assert!(wm.welcome_open());
    for _ in 0..500 {
        wm.poll_welcome();
        if wm.welcome_save_rx.is_none() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(wm.welcome_save_rx.is_none(), "save worker reported");
    assert!(wm.welcome_open(), "the screen stays until the restart");
    let written = device_manager::load_config(path.to_str().expect("utf8")).expect("valid config written");
    assert_eq!(written.devices.len(), 1);
    assert_eq!(written.input.settings_key, "F11", "base settings kept");
    assert!(written.devices[0].gamestream.is_some());
    assert!(crate::config_save::restart_requested());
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
fn wait_for_save(wm: &mut WindowManager) {
    for _ in 0..500 {
        wm.poll_save_result();
        if wm.save_rx.is_none() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("save worker did not report");
}

#[test]
fn save_runs_on_worker_writes_file_and_reports_saved() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let path = dir.path().join("config.yaml");
    let (mut wm, _sink) = wm_with_fake_sink();
    wm.kvm_active = false;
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
    wait_for_save(&mut wm);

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
    wm.kvm_active = false;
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
    wm.kvm_active = false;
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
    wm.kvm_active = false;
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
    wm.kvm_active = false;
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
    wm.kvm_active = false;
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
    wm.kvm_active = false;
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
    wait_for_save(&mut wm);
    assert_eq!(stored(), Some(0));
    assert_eq!(wm.full_config.devices[0].name, "C");

    // Second save before restart: B, C, A. Still running on C.
    wm.settings_panel.working_mut().devices.rotate_right(1);
    wm.settings_panel.mark_edited();
    let names: Vec<_> = wm.settings_panel.working().devices.iter().map(|d| d.name.clone()).collect();
    assert_eq!(names, ["B", "C", "A"].map(String::from), "setup: C is in the middle");
    wm.apply_panel_action(crate::settings_panel::PanelAction::SaveRequested);
    wait_for_save(&mut wm);
    assert_eq!(stored(), Some(1), "state.yaml points at the running source C");
    assert_eq!(wm.full_config.devices[1].name, "C");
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
    wm.kvm_active = false;
    wm.set_app_config(two_source_config());
    wm.set_config_path(path, None);
    wm.open_settings_panel(Section::Sources);
    wm.set_device_names(vec!["A".into(), "B".into()]);
    wm.settings_panel.working_mut().devices.swap(0, 1);
    wm.settings_panel.mark_edited();
    wm.active_feed = 1;

    wm.apply_panel_action(crate::settings_panel::PanelAction::SaveRequested);
    wait_for_save(&mut wm);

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
    wm.kvm_active = false;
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
    wm.kvm_active = false;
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
fn live_source_removal_of_all_clears_the_list() {
    let (mut wm, _sink) = wm_with_fake_sink();
    wm.kvm_active = false;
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
fn pending_apply_sources_is_retried_from_the_event_loop() {
    let (mut wm, _sink) = wm_with_fake_sink();
    wm.kvm_active = false;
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

#[test]
fn switch_feed_folds_into_a_pending_apply_instead_of_overtaking() {
    let (mut wm, _sink) = wm_with_fake_sink();
    wm.kvm_active = false;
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
    wm.kvm_active = false;
    wm.set_app_config(two_source_config());
    wm.set_config_path(path.clone(), None);
    wm.open_settings_panel(Section::Sources);
    wm.settings_panel.working_mut().input.feed_menu_key = "F4".into();
    wm.settings_panel.mark_edited();
    wm.apply_panel_action(crate::settings_panel::PanelAction::SaveRequested);
    wait_for_save(&mut wm);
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
    wm.kvm_active = false;
    wm.set_app_config(two_source_config());
    wm.set_config_path(path.clone(), None);
    wm.open_settings_panel(Section::Sources);

    wm.settings_panel.working_mut().window.width = 800;
    wm.settings_panel.mark_edited();
    wm.apply_panel_action(crate::settings_panel::PanelAction::SaveRequested);
    wait_for_save(&mut wm);
    assert!(wm.settings_panel.restart_needed());
    assert_eq!(wm.settings_panel.apply_report().restart, vec!["window settings".to_string()]);

    wm.settings_panel.working_mut().input.feed_menu_key = "F4".into();
    wm.settings_panel.mark_edited();
    wm.apply_panel_action(crate::settings_panel::PanelAction::SaveRequested);
    wait_for_save(&mut wm);
    assert_eq!(wm.settings_panel.apply_report().restart, vec!["window settings".to_string()]);
    assert_eq!(wm.settings_panel.apply_report().applied, vec!["hotkeys".to_string()]);
    assert_eq!(wm.menu_keys.feeds, key(KeyCode::F4));
}

#[test]
fn save_with_validation_errors_never_starts_a_worker() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let path = dir.path().join("config.yaml");
    let (mut wm, _sink) = wm_with_fake_sink();
    wm.kvm_active = false;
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
    wm.kvm_active = false;
    wm.set_app_config(two_source_config());
    wm.set_config_path(path.clone(), Some(device_manager::fingerprint(&path)));
    wm.open_settings_panel(Section::Sources);
    std::fs::write(&path, "devices: []\n# hand edit\n").expect("edit");
    wm.settings_panel.working_mut().devices[0].enabled = false;
    wm.settings_panel.mark_edited();

    wm.apply_panel_action(crate::settings_panel::PanelAction::SaveRequested);
    wait_for_save(&mut wm);
    assert!(wm.settings_panel.is_conflict());
    assert!(wm.settings_panel.is_dirty());
    assert_eq!(std::fs::read_to_string(&path).expect("read"), "devices: []\n# hand edit\n");

    let action = wm.settings_panel.resolve_conflict(true);
    assert_eq!(action, crate::settings_panel::PanelAction::SaveOverwriteRequested);
    wm.apply_panel_action(action);
    wait_for_save(&mut wm);
    assert_eq!(wm.settings_panel.status(), Some(&Ok(())));
    let loaded = device_manager::load_config(path.to_str().expect("utf8")).expect("load");
    assert!(!loaded.devices[0].enabled);
}

#[test]
fn feeds_list_ends_with_the_add_sources_row_that_opens_settings() {
    use crate::feed_menu::{FeedInfo, FeedKind, ListAction, ListKind, ADD_SOURCES_LABEL};

    let (mut wm, _sink) = wm_with_fake_sink();
    wm.kvm_active = false;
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
    wm.kvm_active = false;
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
    wm.kvm_active = kvm_active;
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
    wm.kvm_active = false;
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
    app.wm.kvm_active = true;
    assert!(!app.fullscreen_key_still_held(f, true, ms(10)));
}

#[test]
fn fullscreen_key_works_only_with_nothing_in_the_way() {
    let f = Some(KeyCode::KeyF);
    let mut app = app_with_bar();
    assert!(app.fullscreen_hotkey(f, true));
    assert!(!app.fullscreen_hotkey(f, false), "a release or repeat");

    app.wm.kvm_active = true;
    assert!(!app.fullscreen_hotkey(f, true), "control on");
    app.wm.kvm_active = false;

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
        let _ = app.egui_ctx.clone().run_ui(egui::RawInput::default(), |ui| {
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
    app.wm.kvm_active = true;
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
    let frame = || crate::window::IncomingFrame { width: 1, height: 1, y_plane: vec![0; 4], uv_plane: Vec::new() };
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
    wm.kvm_active = true;
    assert!(!wm.bar_drag_starts(far), "control began during the press");
    wm.kvm_active = false;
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
    let _ = ctx.run_ui(raw, |ui| {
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
    let ctx = egui::Context::default();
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
    let ctx = egui::Context::default();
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
    let ctx = egui::Context::default();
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
    let ctx = egui::Context::default();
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
