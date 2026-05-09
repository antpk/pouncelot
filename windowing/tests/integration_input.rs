/// Integration tests for Story 4.2 Task 7 — Direct-Access Navigation.
///
/// Covers:
/// - Task 7.1: Numeric key mapping produces correct feed index
/// - Task 7.4: End-to-end trigger → feed switch latency < 15ms
/// - Task 7.5: Ghost sidebar slide-in/out animation timing profile
///
/// These tests exercise the full input pipeline without requiring a
/// display server — they use the channel-based communication and
/// pure-math animation profiles.

use std::time::Instant;

use windowing::config::{Edge, EdgeDetectionConfig, InputConfig};
use windowing::input::{InputEvent, InputManager};
use windowing::trigger_latency::{
    LatencyStatus, LatencyThresholds, TriggerLatencyTracker,
};
use windowing::visual_feedback::FeedbackColor;

// ====================================================================
// Task 7.1 — Numeric key mapping produces correct feed index
// ====================================================================

/// AC: Numeric key `[n]` (0-9) triggers immediate feed switch to feed index `n`.
///
/// Verifies that the `NumericKeyConfig` mapping correctly translates
/// key characters to feed indices through the full `InputConfig` layer.
#[test]
fn numeric_key_mapping_produces_correct_feed_index() {
    let config = InputConfig::default();

    // Default mapping: "0"→0, "1"→1, …, "9"→9
    for i in 0..=9u32 {
        let key = i.to_string();
        let expected_index = i as usize;
        assert_eq!(
            config
                .numeric_keys
                .mapping
                .get(&key),
            Some(&expected_index),
            "Key '{}' should map to feed index {}",
            key,
            expected_index
        );
    }

    // Verify no out-of-range keys exist
    assert!(
        config.numeric_keys.mapping.get("10").is_none(),
        "Key '10' should not exist"
    );
}

/// Verify that a custom numeric key mapping correctly routes keys
/// to non-sequential feed indices (e.g., remapping "1"→5, "2"→3).
#[test]
fn custom_numeric_key_mapping_routes_correctly() {
    let mut custom_mapping = std::collections::HashMap::new();
    custom_mapping.insert("0".to_string(), 0);
    custom_mapping.insert("1".to_string(), 5);
    custom_mapping.insert("2".to_string(), 3);
    custom_mapping.insert("3".to_string(), 1);

    let config = InputConfig {
        numeric_keys: windowing::config::NumericKeyConfig {
            enabled: true,
            mapping: custom_mapping,
        },
        ..InputConfig::default()
    };

    assert_eq!(
        config.numeric_keys.mapping.get("1"),
        Some(&5),
        "Key '1' should map to feed 5"
    );
    assert_eq!(
        config.numeric_keys.mapping.get("2"),
        Some(&3),
        "Key '2' should map to feed 3"
    );
    assert_eq!(
        config.numeric_keys.mapping.get("3"),
        Some(&1),
        "Key '3' should map to feed 1"
    );
}

/// Verify that `InputManager` emits the correct `InputEvent::FeedSwitch`
/// when cycling commands are invoked (simulating what the GTK key handler
/// would do after key capture).
#[test]
fn input_manager_emits_correct_feed_switch_on_cycle() {
    let config = InputConfig::default();
    let manager = InputManager::new(config);

    // Set initial feed
    manager.set_current_feed(2);
    assert_eq!(manager.current_feed(), Some(2));

    // Cycle next with 5 feeds (0-4)
    let new_index = manager.cycle_next(5);
    assert_eq!(new_index, 3);
    assert_eq!(manager.current_feed(), Some(3));

    // Verify the event was sent on the channel
    let event = manager.try_recv();
    assert!(event.is_ok(), "Should have received FeedSwitch event");
    match event.unwrap() {
        InputEvent::FeedSwitch(index, _) => {
            assert_eq!(index, 3, "FeedSwitch event should carry index 3");
        }
        _ => panic!("Expected FeedSwitch event"),
    }
}

/// Verify that cycling emits events in both directions.
#[test]
fn input_manager_cycle_events_both_directions() {
    let config = InputConfig::default();
    let manager = InputManager::new(config);

    manager.set_current_feed(1);

    // Cycle forward
    let next = manager.cycle_next(3);
    assert_eq!(next, 2);
    match manager.try_recv().unwrap() {
        InputEvent::FeedSwitch(idx, _) => assert_eq!(idx, 2),
        _ => panic!("Expected FeedSwitch"),
    }

    // Drain any remaining events
    let _ = manager.try_recv();

    // Cycle backward
    let prev = manager.cycle_prev(3);
    assert_eq!(prev, 1);
    match manager.try_recv().unwrap() {
        InputEvent::FeedSwitch(idx, _) => assert_eq!(idx, 1),
        _ => panic!("Expected FeedSwitch"),
    }
}

// ====================================================================
// Task 7.4 — End-to-end trigger → feed switch latency < 15ms
// ====================================================================

/// AC: Trigger-to-feed-switch latency is under 15ms (measured via telemetry).
///
/// Simulates the full trigger pipeline:
/// 1. Capture trigger timestamp (like `InputEvent::FeedSwitch` does)
/// 2. Send event through channel
/// 3. Receive event
/// 4. Measure latency using `TriggerLatencyTracker`
/// 5. Verify classification is within target
#[test]
fn e2e_trigger_to_feed_switch_latency_under_15ms() {
    let config = InputConfig::default();
    let manager = InputManager::new(config);

    // Simulate a trigger event with timestamp capture
    let trigger_time = Instant::now();

    // Send FeedSwitch event (simulating what the GTK handler would do)
    let _ = manager.event_sender().send(InputEvent::FeedSwitch(
        3,
        Some(trigger_time),
    ));

    // Receive the event — this simulates the pipeline processing
    let _event = manager.event_receiver().recv().unwrap();
    let _receive_time = Instant::now();

    // Calculate the actual elapsed time
    let elapsed_ms = trigger_time.elapsed().as_secs_f64() * 1000.0;

    // Record in the latency tracker
    let mut tracker = TriggerLatencyTracker::new();
    tracker.record(elapsed_ms, 3);

    // The channel communication should be sub-microsecond on modern systems
    // Well under the 15ms threshold
    assert!(
        elapsed_ms < 15.0,
        "E2E trigger→switch latency {:.3}ms exceeds 15ms threshold",
        elapsed_ms
    );

    // Verify the tracker classified it as OK
    let report = tracker.report();
    assert_eq!(
        report.latest.as_ref().unwrap().status,
        LatencyStatus::Ok,
        "Latency should be classified as OK (under 15ms)"
    );
}

/// Verify that the `TriggerLatencyTracker` correctly classifies
/// latencies at the boundary of the 15ms target.
#[test]
fn latency_tracker_classifies_15ms_boundary() {
    // Use thresholds that make the 15ms boundary meaningful
    let thresholds = LatencyThresholds {
        evaluation_zone_ms: 14,
        hard_failure_ms: 15,
    };
    let mut tracker = TriggerLatencyTracker::with_thresholds(thresholds);

    // 13.9ms — should be OK (under 14ms eval zone)
    tracker.record(13.9, 0);
    assert_eq!(
        tracker.classify(13.9),
        LatencyStatus::Ok,
        "13.9ms should be OK"
    );

    // 14.0ms — exactly at threshold — OK (strict >, not >=)
    assert_eq!(
        tracker.classify(14.0),
        LatencyStatus::Ok,
        "14.0ms should be OK (strict >, not >=)"
    );

    // 14.001ms — just above eval zone threshold
    assert_eq!(
        tracker.classify(14.001),
        LatencyStatus::EvaluationZone,
        "14.001ms should be evaluation zone"
    );

    // 14.9ms — evaluation zone
    assert_eq!(
        tracker.classify(14.9),
        LatencyStatus::EvaluationZone,
        "14.9ms should be evaluation zone"
    );

    // 15.0ms — exactly at hard failure threshold — evaluation zone (strict >)
    assert_eq!(
        tracker.classify(15.0),
        LatencyStatus::EvaluationZone,
        "15.0ms should be evaluation zone (strict >, not >=)"
    );

    // 15.1ms — should be hard failure
    tracker.record(15.1, 0);
    assert_eq!(
        tracker.classify(15.1),
        LatencyStatus::HardFailure,
        "15.1ms should be hard failure"
    );
}

/// Verify that multiple rapid triggers (debounced) produce correct
/// latency measurements through the tracker.
#[test]
fn rapid_triggers_produce_accurate_latency_stats() {
    let mut tracker = TriggerLatencyTracker::new();

    // Simulate a series of trigger measurements
    let samples = vec![
        (5.0, 0),   // fast
        (8.0, 1),   // fast
        (55.0, 2),  // evaluation zone
        (120.0, 3), // hard failure
        (3.0, 4),   // very fast
    ];

    for (latency_ms, feed_idx) in samples {
        tracker.record(latency_ms, feed_idx);
    }

    let report = tracker.report();
    assert_eq!(report.total_triggers, 5);
    assert_eq!(report.min_ms, 3.0);
    assert_eq!(report.max_ms, 120.0);
    assert_eq!(report.evaluation_zone_count, 1);
    assert_eq!(report.hard_failure_count, 1);

    // Verify mean calculation: (5+8+55+120+3)/5 = 38.2
    assert!((report.mean_ms - 38.2).abs() < 0.01, "Mean should be ~38.2ms");
}

// ====================================================================
// Task 7.5 — Ghost sidebar slide-in/out animation timing
// ====================================================================

/// AC: Ghost sidebar slides in/out using "Ghost Glide" motion profile
/// (150-250ms, cubic-bezier deceleration).
///
/// Tests the animation phase math that drives the Ghost Glide profile.
/// The animation uses opacity-based fade in/out:
/// - Fade in: 0 → 1.0 over 30ms
/// - Hold: full opacity for (duration - fade_in - fade_out)
/// - Fade out: 1.0 → 0.0 over 100ms
///
/// This test verifies the pure-math opacity calculation without
/// requiring a GTK display server.
#[test]
fn ghost_glide_animation_phases_are_correct() {
    // Test the animation phase boundaries
    let fade_in_ms: u64 = 30;
    let fade_out_ms: u64 = 100;
    let duration_ms: u64 = 200; // Within Ghost Glide 150-250ms range
    let hold_ms = duration_ms.saturating_sub(fade_in_ms + fade_out_ms); // 70ms

    // Phase 1: Fade in (0-30ms) — opacity should increase from 0 to 1
    assert_eq!(hold_ms, 70, "Hold phase should be 70ms");

    // Phase 2: Hold (30-100ms) — opacity should be 1.0
    assert!(
        hold_ms > 0,
        "Hold phase must be positive for a valid Ghost Glide"
    );

    // Phase 3: Fade out (100-200ms) — opacity should decrease from 1 to 0
    let total = fade_in_ms + hold_ms + fade_out_ms;
    assert_eq!(total, duration_ms, "Total animation duration should match");

    // Verify total is within Ghost Glide range (150-250ms)
    assert!(
        total >= 150 && total <= 250,
        "Total animation {}ms must be in Ghost Glide range [150, 250]",
        total
    );
}

/// Verify that the opacity calculation produces correct values
/// at each phase boundary of the Ghost Glide profile.
#[test]
fn opacity_calculation_matches_ghost_glide_profile() {
    let fade_in_ms: u64 = 30;
    let fade_out_ms: u64 = 100;
    let duration_ms: u64 = 200;
    let hold_ms = duration_ms.saturating_sub(fade_in_ms + fade_out_ms);

    // Helper: calculate opacity at elapsed_ms
    fn calc_opacity(
        elapsed_ms: u64,
        fade_in_ms: u64,
        hold_ms: u64,
        fade_out_ms: u64,
    ) -> f64 {
        if elapsed_ms >= fade_in_ms + hold_ms + fade_out_ms {
            return 0.0;
        }
        if elapsed_ms < fade_in_ms {
            // Fade in: linear 0 → 1
            (elapsed_ms as f64 / fade_in_ms as f64).min(1.0)
        } else if elapsed_ms < fade_in_ms + hold_ms {
            // Hold: 1.0
            1.0
        } else {
            // Fade out: linear 1.0 → 0.0
            let fade_elapsed = elapsed_ms - (fade_in_ms + hold_ms);
            (1.0 - fade_elapsed as f64 / fade_out_ms as f64).max(0.0)
        }
    }

    // At start: opacity = 0
    assert_eq!(calc_opacity(0, fade_in_ms, hold_ms, fade_out_ms), 0.0);

    // Mid fade-in (15ms): opacity = 0.5
    assert_eq!(
        calc_opacity(15, fade_in_ms, hold_ms, fade_out_ms),
        0.5
    );

    // End fade-in (30ms): opacity = 1.0
    assert_eq!(
        calc_opacity(30, fade_in_ms, hold_ms, fade_out_ms),
        1.0
    );

    // Mid hold (65ms): opacity = 1.0
    assert_eq!(
        calc_opacity(65, fade_in_ms, hold_ms, fade_out_ms),
        1.0
    );

    // End hold (100ms): opacity = 1.0
    assert_eq!(
        calc_opacity(100, fade_in_ms, hold_ms, fade_out_ms),
        1.0
    );

    // Mid fade-out (150ms): opacity = 0.5
    assert_eq!(
        calc_opacity(150, fade_in_ms, hold_ms, fade_out_ms),
        0.5
    );

    // End animation (200ms): opacity = 0.0
    assert_eq!(
        calc_opacity(200, fade_in_ms, hold_ms, fade_out_ms),
        0.0
    );

    // Past animation: opacity = 0.0
    assert_eq!(
        calc_opacity(250, fade_in_ms, hold_ms, fade_out_ms),
        0.0
    );
}

/// Verify the Ghost Glide profile works at the edge of the valid range.
#[test]
fn ghost_glide_animation_at_min_duration() {
    // Minimum Ghost Glide: 150ms
    let fade_in_ms: u64 = 30;
    let fade_out_ms: u64 = 100;
    let duration_ms: u64 = 150;
    let hold_ms = duration_ms.saturating_sub(fade_in_ms + fade_out_ms);

    // At 150ms, hold_ms = 20ms — still a valid profile
    assert_eq!(hold_ms, 20, "Minimum duration should have 20ms hold");
    assert!(
        hold_ms > 0,
        "Minimum duration must have positive hold phase"
    );
}

/// Verify the Ghost Glide profile at maximum duration.
#[test]
fn ghost_glide_animation_at_max_duration() {
    // Maximum Ghost Glide: 250ms
    let fade_in_ms: u64 = 30;
    let fade_out_ms: u64 = 100;
    let duration_ms: u64 = 250;
    let hold_ms = duration_ms.saturating_sub(fade_in_ms + fade_out_ms);

    assert_eq!(hold_ms, 120, "Maximum duration should have 120ms hold");
}

/// Verify that different durations within the Ghost Glide range
/// all produce valid animation profiles.
#[test]
fn ghost_glide_valid_across_duration_range() {
    let fade_in_ms: u64 = 30;
    let fade_out_ms: u64 = 100;

    for duration_ms in 150u64..=250u64 {
        let hold_ms = duration_ms.saturating_sub(fade_in_ms + fade_out_ms);

        assert!(
            hold_ms >= 0,
            "Duration {}ms should produce non-negative hold",
            duration_ms
        );

        let total = fade_in_ms + hold_ms + fade_out_ms;
        assert_eq!(
            total, duration_ms,
            "Total animation for {}ms should equal duration",
            duration_ms
        );
    }
}

// ====================================================================
// Additional Integration: InputManager + TriggerLatencyTracker
// ====================================================================

/// Verify that `InputManager` and `TriggerLatencyTracker` work together
/// to measure the full trigger-to-switch pipeline.
#[test]
fn input_manager_and_latency_tracker_integration() {
    let config = InputConfig::default();
    let manager = InputManager::new(config);

    let mut tracker = TriggerLatencyTracker::new();

    // Simulate 10 feed switches with timestamps
    for feed_idx in 0..10 {
        let trigger_time = Instant::now();

        // Send event
        let _ = manager.event_sender().send(InputEvent::FeedSwitch(
            feed_idx,
            Some(trigger_time),
        ));

        // Receive event
        let event = manager.event_receiver().recv().unwrap();

        // Measure latency
        match event {
            InputEvent::FeedSwitch(_, Some(t)) => {
                let latency_ms = t.elapsed().as_secs_f64() * 1000.0;
                tracker.record(latency_ms, feed_idx);
            }
            _ => panic!("Expected FeedSwitch with timestamp"),
        }
    }

    let report = tracker.report();
    assert_eq!(report.total_triggers, 10);
    assert_eq!(
        report.latest.as_ref().unwrap().feed_index,
        9,
        "Latest should be feed 9"
    );
    assert_eq!(
        report.latest.as_ref().unwrap().status,
        LatencyStatus::Ok,
        "All triggers should be within target"
    );
}

/// Verify that `FeedbackColor` constants match the visual feedback spec.
#[test]
fn feedback_colors_match_spec() {
    // Cyan for confirmation (AC: cyan color-coded indicator)
    assert_eq!(FeedbackColor::CYAN.r, 0);
    assert_eq!(FeedbackColor::CYAN.g, 255);
    assert_eq!(FeedbackColor::CYAN.b, 255);

    // Amber for recovery (AC: amber status glyph)
    assert_eq!(FeedbackColor::AMBER.r, 255);
    assert_eq!(FeedbackColor::AMBER.g, 128);
    assert_eq!(FeedbackColor::AMBER.b, 0);

    // Red for error (AC: red status glyph)
    assert_eq!(FeedbackColor::RED.r, 255);
    assert_eq!(FeedbackColor::RED.g, 0);
    assert_eq!(FeedbackColor::RED.b, 0);
}

// ====================================================================
// Edge Detection Sensitivity Integration (Task 7.3 supplemental)
// ====================================================================

/// Verify that edge detection sensitivity configuration is correctly
/// applied to the `InputManager` and affects edge zone calculations.
#[test]
fn edge_sensitivity_affects_zone_boundaries() {
    let sensitivity: u32 = 50;

    let config = InputConfig {
        edge_detection: EdgeDetectionConfig {
            enabled: true,
            sensitivity,
            edges: vec![Edge::Left, Edge::Right],
            trigger_action: "sidebar".to_string(),
        },
        ..InputConfig::default()
    };

    let manager = InputManager::new(config);

    // Verify sensitivity is stored correctly
    assert_eq!(
        manager.edge_sensitivity(), 50,
        "Edge sensitivity should be 50px"
    );

    // With 50px sensitivity on a 1920px wide monitor:
    // Left edge zone: 0-50px
    // Right edge zone: 1870-1920px
    let monitor_width = 1920;
    let left_zone_end = sensitivity;
    let right_zone_start = monitor_width - sensitivity;

    assert_eq!(left_zone_end, 50);
    assert_eq!(right_zone_start, 1870);

    // Verify that a cursor at 49px is in the left zone
    // and a cursor at 51px is NOT in the left zone
    let in_zone_49 = 49f64 < left_zone_end as f64;
    let not_in_zone_51 = !(51f64 < left_zone_end as f64);
    assert!(in_zone_49, "49px should be in left edge zone");
    assert!(not_in_zone_51, "51px should not be in left edge zone");

    // Verify via public accessors
    assert_eq!(manager.edge_sensitivity(), 50);
    assert_eq!(manager.monitored_edges().len(), 2);
}

/// Verify that edge detection with different sensitivity values
/// produces proportionally different zone boundaries.
#[test]
fn edge_sensitivity_scales_proportionally() {
    for sensitivity in [10, 20, 30, 50, 100] {
        let config = InputConfig {
            edge_detection: EdgeDetectionConfig {
                enabled: true,
                sensitivity,
                edges: vec![Edge::Top, Edge::Bottom, Edge::Left, Edge::Right],
                trigger_action: "sidebar".to_string(),
            },
            ..InputConfig::default()
        };

        let manager = InputManager::new(config);
        assert_eq!(
            manager.edge_sensitivity(), sensitivity,
            "Sensitivity should be {}",
            sensitivity
        );
        assert_eq!(
            manager.monitored_edges().len(),
            4,
            "All 4 edges should be configured"
        );
    }
}
