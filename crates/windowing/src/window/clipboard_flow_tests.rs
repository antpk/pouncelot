use super::*;

// ---- Clipboard chord swallowing (review K2) ----

/// A WindowManager whose clipboard is a fake backend: automated tests
/// must never touch the real clipboard.
fn wm_with_fake_clipboard() -> WindowManager {
    let (mut wm, _sink) = wm_with_fake_sink();
    set_kvm(&mut wm, false);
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
    set_kvm(&mut wm, false);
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
    set_kvm(&mut wm, false);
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
    set_kvm(&mut wm, false);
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
    wm.focused_egui_id = Some(egui::Id::unique("another-field"));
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
    set_kvm(&mut wm, false);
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
