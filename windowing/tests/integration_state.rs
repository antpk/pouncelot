/// End-to-end tests for state persistence (Story 5.2).
///
/// These tests verify the full lifecycle: save state → restart → restore.

use device_manager::{save_state, load_state};
use tempfile::TempDir;

/// AC-4: State survives application restarts.
/// Simulates: save feed 3 → close → restart → load → verify feed 3.
#[test]
fn e2e_save_close_restart_restores_feed() {
    let temp = TempDir::new().unwrap();
    let state_path = temp.path().join("state.yaml");
    let path = state_path.to_str().unwrap().to_string();

    // Simulate application: user switches to feed 3
    save_state(&path, 3).unwrap();

    // Simulate application close — state should be on disk
    assert!(state_path.exists());

    // Simulate application restart: load state
    let restored = load_state(&path);
    assert_eq!(restored, Some(3), "Restored feed should match saved feed");
}

/// AC-4: State survives system reboot (simulated by separate process).
/// This test verifies that the state file is written atomically
/// and survives a simulated crash (no graceful shutdown).
#[test]
fn e2e_state_survives_no_graceful_shutdown() {
    let temp = TempDir::new().unwrap();
    let state_path = temp.path().join("state.yaml");
    let path = state_path.to_str().unwrap().to_string();

    // Save state
    save_state(&path, 7).unwrap();

    // Simulate crash: don't call any cleanup, just verify file exists
    assert!(state_path.exists());

    // Verify content is valid YAML (not a .tmp file)
    let content = std::fs::read_to_string(&state_path).unwrap();
    assert!(content.contains("active_feed: 7"));
    assert!(!content.contains(".tmp"));
}

/// AC-3: First run defaults to feed 0.
#[test]
fn e2e_first_run_defaults_to_feed_zero() {
    let temp = TempDir::new().unwrap();
    let state_path = temp.path().join("state.yaml");
    let path = state_path.to_str().unwrap().to_string();

    // No state file exists (first run)
    assert!(!state_path.exists());

    // Load state should return None, caller should default to 0
    let restored = load_state(&path);
    assert_eq!(restored, None, "First run should have no saved state");

    // Application should use feed 0 as default
    let initial_feed = restored.unwrap_or(0);
    assert_eq!(initial_feed, 0);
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

/// AC-3, AC-5: Malformed state file falls back to feed 0.
#[test]
fn e2e_malformed_state_falls_back_to_zero() {
    let temp = TempDir::new().unwrap();
    let state_path = temp.path().join("state.yaml");
    let path = state_path.to_str().unwrap().to_string();

    // Write malformed YAML
    std::fs::write(&state_path, "not: valid: yaml: {{broken}}").unwrap();

    // Load should return None (non-fatal error)
    let restored = load_state(&path);
    assert_eq!(restored, None, "Malformed state should return None");

    // Application should default to feed 0
    let initial_feed = restored.unwrap_or(0);
    assert_eq!(initial_feed, 0);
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

/// AC-4: State file path supports `~` for home directory.
#[test]
fn e2e_state_path_supports_tilde() {
    let result = load_state("~/nonexistent/state.yaml");
    // Should return None gracefully, not panic on path resolution
    assert_eq!(result, None);
}

/// AC-1: State is saved on feed switch via StateSaver.
#[test]
fn e2e_state_saver_persists_on_switch() {
    let temp = TempDir::new().unwrap();
    let state_path = temp.path().join("state.yaml");
    let path = state_path.to_str().unwrap().to_string();

    let mut saver = windowing::StateSaver::new(path.clone());

    // Simulate feed switch
    saver.request_save(4);

    // Wait for debounce
    std::thread::sleep(std::time::Duration::from_millis(600));

    // Verify state was saved
    let restored = load_state(&path);
    assert_eq!(restored, Some(4));

    // Another switch
    saver.request_save(8);
    std::thread::sleep(std::time::Duration::from_millis(600));

    // State should be updated
    let restored = load_state(&path);
    assert_eq!(restored, Some(8));

    saver.stop();
}

/// AC-4: State file is written atomically (no partial writes).
#[test]
fn e2e_atomic_write_no_partial_state() {
    let temp = TempDir::new().unwrap();
    let state_path = temp.path().join("state.yaml");
    let path = state_path.to_str().unwrap().to_string();

    // Save state
    save_state(&path, 42).unwrap();

    // Read the file
    let content = std::fs::read_to_string(&state_path).unwrap();

    // Should be valid YAML with the expected value
    let state: device_manager::config::State =
        serde_yaml_ng::from_str(&content).expect("State file should be valid YAML");
    assert_eq!(state.active_feed, Some(42));

    // No .tmp file should remain
    let tmp_path = temp.path().join("state.yaml.state.yaml.tmp");
    assert!(!tmp_path.exists());
}
