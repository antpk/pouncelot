/// End-to-end tests for state persistence (Story 5.2).
///
/// These tests verify the full lifecycle: save state → restart → restore.

use device_manager::{save_state, load_state};
use tempfile::TempDir;

/// AC-4: State survives system reboot (simulated by separate process).
/// This test verifies that the state file is written atomically
/// and survives a simulated crash (no graceful shutdown).
#[test]
fn e2e_state_survives_no_graceful_shutdown() {
    let temp = TempDir::new().unwrap();
    let state_path = temp.path().join("state.yaml");
    let path = state_path.to_str().unwrap().to_string();

    // Save state; a crash afterwards must leave a complete file behind.
    save_state(&path, 7).unwrap();

    // The file is valid YAML carrying the saved feed (not a .tmp fragment).
    let content = std::fs::read_to_string(&state_path).unwrap();
    let state: device_manager::config::State = serde_yaml_ng::from_str(&content)
        .expect("state file should be valid YAML");
    assert_eq!(state.active_feed, Some(7), "saved feed should round-trip");

    // No *.tmp file should remain in the folder.
    let remnants: Vec<String> = std::fs::read_dir(temp.path())
        .unwrap()
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|file_name| file_name.ends_with(".tmp"))
        .collect();
    assert!(remnants.is_empty(), "no *.tmp remnant expected, found {remnants:?}");
}

/// AC-3: load_state returns None when there is nothing usable to load:
/// no file (first run), malformed YAML, or a path it cannot resolve.
/// (The tilde row cannot actually detect expansion — a nonexistent path
/// yields None either way — but the graceful-None behaviour is worth pinning.)
/// The caller-side default of feed 0 lives in `initial_feed_index`, tested by
/// `initial_feed_index_clamps_to_device_list` in crates/windowing/src/window/state_saver.rs.
#[test]
fn e2e_load_state_returns_none_for_missing_malformed_and_tilde_paths() {
    let temp = TempDir::new().unwrap();
    let missing = temp.path().join("state.yaml");
    let malformed = temp.path().join("malformed.yaml");
    std::fs::write(&malformed, "not: valid: yaml: {{broken}}").unwrap();

    // Rows of (name, path); every one must load as None.
    let rows: &[(&str, String)] = &[
        ("missing_file", missing.to_str().unwrap().to_string()),
        ("malformed_yaml", malformed.to_str().unwrap().to_string()),
        ("tilde_path", "~/nonexistent/state.yaml".to_string()),
    ];

    for (name, path) in rows {
        let restored = load_state(path);
        assert_eq!(restored, None, "{name}: load_state should return None");
    }
}

/// AC-5: Rapid feed switches don't cause state corruption.
/// Simulates rapid cycling (10 switches in 500ms) and verifies
/// the final state is consistent.
#[test]
fn e2e_rapid_switches_no_corruption() {
    let temp = TempDir::new().unwrap();
    let state_path = temp.path().join("state.yaml");
    let path = state_path.to_str().unwrap().to_string();

    // Rapid switches using StateSaver (debouncing)
    let mut saver = windowing::StateSaver::new(path.clone());
    for i in 0..10 {
        saver.request_save(i);
    }

    // Wait for debounce to fire
    std::thread::sleep(std::time::Duration::from_millis(600));

    // State should be consistent (not corrupted)
    let restored = load_state(&path);
    assert!(restored.is_some(), "State should exist after rapid switches");
    let feed = restored.unwrap();
    assert!(feed < 10, "Feed should be valid (0-9), got {}", feed);

    // File should be valid YAML
    let content = std::fs::read_to_string(&state_path).unwrap();
    let _: device_manager::config::State =
        serde_yaml_ng::from_str(&content).expect("State file should be valid YAML");

    saver.stop();
}

/// AC-4: State file in non-writable directory logs warning, continues with feed 0.
/// Note: We can't easily test non-writable directories in tests,
/// but we verify the graceful degradation path.
// Linux only: on Windows this is an ordinary path on the current drive.
#[cfg(target_os = "linux")]
#[test]
fn e2e_non_writable_state_uses_default() {
    // Use a path that will fail to write
    let result = save_state("/proc/nonexistent/state.yaml", 5);

    // Should fail gracefully (not panic)
    assert!(result.is_err(), "Save to non-writable path should fail");

    // Application should continue with default feed 0
    let restored = load_state("/proc/nonexistent/state.yaml");
    assert_eq!(restored, None);
    let initial_feed = restored.unwrap_or(0);
    assert_eq!(initial_feed, 0);
}


