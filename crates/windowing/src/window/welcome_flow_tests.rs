use super::*;

#[test]
fn welcome_token_moves_when_the_card_rows_change() {
    // K3: the welcome card rows belong to the paste token — a discovery
    // sync that changes the rows must move the token; an identical
    // rebuild must not.
    let (mut wm, _sink) = wm_with_fake_sink();
    set_kvm(&mut wm, false);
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
    set_kvm(&mut wm, false);
    wm.set_app_config(pouncelot_config::AppConfig::default());
    wm.set_config_path(path.clone(), Some(device_manager::fingerprint(&path)));
    wm.show_welcome();
    let session_at_open = wm.modal_session;
    wm.welcome.remotes.push(crate::welcome::WelcomeRemote {
        kind: crate::welcome::WelcomeRemoteKind::GameStream,
        host: "192.168.1.20".to_string(),
        port: 47989,
        incus: None,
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
fn welcome_screen_owns_keys_and_skip_closes_it() {
    let (mut wm, sink) = wm_with_fake_sink();
    set_kvm(&mut wm, false);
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
    set_kvm(&mut wm, false);
    let mut base = pouncelot_config::AppConfig::default();
    base.input.settings_key = "F11".to_string();
    wm.set_app_config(base);
    wm.set_config_path(path.clone(), Some(device_manager::fingerprint(&path)));
    wm.show_welcome();
    wm.welcome.remotes.push(crate::welcome::WelcomeRemote { kind: crate::welcome::WelcomeRemoteKind::GameStream, host: "192.168.1.20".to_string(), port: 47989, incus: None });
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


#[test]
fn the_incus_list_arriving_asks_for_a_redraw() {
    let (mut wm, _sink) = wm_with_fake_sink();
    set_kvm(&mut wm, false);
    wm.show_welcome();
    // Only the Incus list is on its way.
    wm.welcome.refresh_without_cards();
    wm.welcome.incus_picker = crate::incus_picker::IncusPicker::with_lister(std::sync::Arc::new(
        crate::incus_picker::fake_listing,
    ));
    wm.welcome.set_remote_kind(crate::welcome::WelcomeRemoteKind::Incus);
    let redrawn = (0..500).any(|_| {
        std::thread::sleep(Duration::from_millis(10));
        wm.poll_welcome()
    });
    assert!(redrawn, "the list arrived without a redraw");
    assert!(!wm.poll_welcome(), "once");
}
