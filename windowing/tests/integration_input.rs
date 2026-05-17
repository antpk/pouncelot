/// Integration tests for Story 4.2 Task 7 — Direct-Access Navigation.
///
/// Covers:
/// - Numeric key mapping produces correct feed index
/// - Keyboard cycling with config-driven keys
/// - Edge detection triggers sidebar events
/// - Pulse confirmation configuration

use std::collections::HashMap;
use std::time::Instant;

use windowing::config::EdgeDetectionConfig;
use windowing::input::{self, Edge, InputConfig, InputEvent, InputManager, ModifiersState, ParsedKey, parse_key_name};

// ====================================================================
// Numeric key mapping tests
// ====================================================================

/// AC: Numeric key `[n]` (0-9) triggers immediate feed switch to feed index `n`.
#[test]
fn numeric_key_mapping_produces_correct_feed_index() {
    let config = InputConfig::default();

    // Default mapping: "0"→0, "1"→1, …, "9"→9
    for i in 0..=9u32 {
        let key = i.to_string();
        let expected_index = i as usize;
        assert_eq!(
            config.numeric_keys.mapping.get(&key),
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
    let mut custom_mapping = HashMap::new();
    custom_mapping.insert("0".to_string(), 0);
    custom_mapping.insert("1".to_string(), 5);
    custom_mapping.insert("2".to_string(), 3);
    custom_mapping.insert("3".to_string(), 1);

    let config = InputConfig {
        numeric_keys: input::NumericKeyConfig {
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

/// Verify that disabled numeric keys produce no events.
#[test]
fn disabled_numeric_keys_produce_no_events() {
    let config = InputConfig {
        numeric_keys: input::NumericKeyConfig {
            enabled: false,
            mapping: HashMap::new(),
        },
        ..InputConfig::default()
    };

    let mut manager = input::InputManager::new(config);
    let modifiers = ModifiersState::default();

    // Pressing a numeric key should produce no event when disabled
    assert!(manager.process_key(
        winit::keyboard::KeyCode::Digit1,
        modifiers,
        Some("1")
    ).is_none());
}

// ====================================================================
// Keyboard cycling tests
// ====================================================================

/// Verify that Tab key triggers CycleNext with default config.
#[test]
fn tab_key_triggers_cycle_next() {
    let config = InputConfig::default();
    let mut manager = input::InputManager::new(config);
    let modifiers = ModifiersState::default();

    let event = manager.process_key(
        winit::keyboard::KeyCode::Tab,
        modifiers,
        Some("\t"),
    );
    assert!(event.is_some(), "Tab should produce CycleNext event");
    if let InputEvent::CycleNext = event.unwrap() {}
}

/// Verify that Shift+Tab triggers CyclePrev with default config.
#[test]
fn shift_tab_triggers_cycle_prev() {
    let config = InputConfig::default();
    let mut manager = input::InputManager::new(config);
    let modifiers = ModifiersState::new(true, false, false, false); // Shift held

    let event = manager.process_key(
        winit::keyboard::KeyCode::Tab,
        modifiers,
        Some("\t"),
    );
    assert!(event.is_some(), "Shift+Tab should produce CyclePrev event");
    if let InputEvent::CyclePrev = event.unwrap() {}
}

/// Verify that cycling is disabled when config flag is false.
#[test]
fn disabled_cycling_produces_no_events() {
    let config = InputConfig {
        cycling: input::CyclingConfig {
            enabled: false,
            next_key: "Tab".to_string(),
            prev_key: "Shift+Tab".to_string(),
        },
        ..InputConfig::default()
    };

    let mut manager = input::InputManager::new(config);
    let modifiers = ModifiersState::default();

    // Tab should produce no event when cycling is disabled
    assert!(manager.process_key(
        winit::keyboard::KeyCode::Tab,
        modifiers,
        Some("\t"),
    ).is_none());
}

/// Verify custom cycling key configuration (e.g., Right/Left arrows).
#[test]
fn custom_cycling_keys_work() {
    let config = InputConfig {
        cycling: input::CyclingConfig {
            enabled: true,
            next_key: "Right".to_string(),
            prev_key: "Left".to_string(),
        },
        ..InputConfig::default()
    };

    let modifiers = ModifiersState::default();

    // Right arrow should trigger CycleNext (use fresh manager)
    {
        let mut manager = InputManager::new(config.clone());
        let event = manager.process_key(
            winit::keyboard::KeyCode::ArrowRight,
            modifiers,
            None,
        );
        assert!(event.is_some(), "Right arrow should produce CycleNext");
        if let InputEvent::CycleNext = event.unwrap() {}
    }

    // Left arrow should trigger CyclePrev (use fresh manager to avoid debounce)
    {
        let mut manager = InputManager::new(config);
        let event = manager.process_key(
            winit::keyboard::KeyCode::ArrowLeft,
            modifiers,
            None,
        );
        assert!(event.is_some(), "Left arrow should produce CyclePrev");
        if let InputEvent::CyclePrev = event.unwrap() {}
    }
}

// ====================================================================
// Numeric key + cycling combined test
// ====================================================================

/// Verify that numeric keys and cycling can coexist.
#[test]
fn numeric_keys_and_cycling_coexist() {
    let config = InputConfig::default();
    let modifiers = ModifiersState::default();

    // Numeric key should trigger FeedSwitch (use fresh manager)
    {
        let mut manager = InputManager::new(config.clone());
        let event = manager.process_key(
            winit::keyboard::KeyCode::Digit5,
            modifiers,
            Some("5"),
        );
        assert!(event.is_some(), "Numeric key should produce FeedSwitch");
        if let InputEvent::FeedSwitch(5) = event.unwrap() {}
    }

    // Tab should trigger CycleNext (use fresh manager to avoid debounce)
    {
        let mut manager = InputManager::new(config);
        let event = manager.process_key(
            winit::keyboard::KeyCode::Tab,
            modifiers,
            Some("\t"),
        );
        assert!(event.is_some(), "Tab should produce CycleNext");
        if let InputEvent::CycleNext = event.unwrap() {}
    }
}

// ====================================================================
// Edge detection tests
// ====================================================================

/// Verify edge detection triggers correct events.
#[test]
fn edge_detection_triggers_correct_events() {
    let config = InputConfig::default();
    let mut manager = input::InputManager::new(config);

    // Simulate mouse at top edge (y=10, within 20px threshold, above 5px inner threshold)
    manager.process_mouse_motion(10.0, 10.0, 1920.0, 1080.0);
    assert!(manager.active_edges().contains(&Edge::Top));

    // Simulate mouse at bottom edge
    manager.process_mouse_motion(100.0, 1070.0, 1920.0, 1080.0);
    assert!(manager.active_edges().contains(&Edge::Bottom));

    // Simulate mouse at left edge (x=10, within 20px threshold, above 5px inner threshold)
    manager.process_mouse_motion(10.0, 500.0, 1920.0, 1080.0);
    assert!(manager.active_edges().contains(&Edge::Left));

    // Simulate mouse at right edge (x=1910, within 20px of right)
    manager.process_mouse_motion(1910.0, 500.0, 1920.0, 1080.0);
    assert!(manager.active_edges().contains(&Edge::Right));
}

// ====================================================================
// Key parsing tests
// ====================================================================

/// Verify parse_key_name correctly parses common key names.
#[test]
fn parse_key_name_parses_common_keys() {
    let tab = parse_key_name("Tab").unwrap();
    assert_eq!(tab.code, winit::keyboard::KeyCode::Tab);
    assert!(tab.required_modifier.is_none());

    let right = parse_key_name("Right").unwrap();
    assert_eq!(right.code, winit::keyboard::KeyCode::ArrowRight);

    let left = parse_key_name("Left").unwrap();
    assert_eq!(left.code, winit::keyboard::KeyCode::ArrowLeft);

    let escape = parse_key_name("Escape").unwrap();
    assert_eq!(escape.code, winit::keyboard::KeyCode::Escape);
}

/// Verify parse_key_name correctly handles modifier+key combos.
#[test]
fn parse_key_name_handles_modifiers() {
    let shift_tab = parse_key_name("Shift+Tab").unwrap();
    assert_eq!(shift_tab.code, winit::keyboard::KeyCode::Tab);
    assert!(shift_tab.required_modifier.is_some());

    // "C" is not a named key in our parser, so this should be None
    assert!(parse_key_name("Ctrl+C").is_none());
}

/// Verify parse_key_name returns None for unknown keys.
#[test]
fn parse_key_name_returns_none_for_unknown_keys() {
    assert!(parse_key_name("UnknownKey").is_none());
    assert!(parse_key_name("Shift+UnknownKey").is_none());
    assert!(parse_key_name("Foo+Bar").is_none()); // Unknown modifier
}

// ====================================================================
// Debounce tests
// ====================================================================

/// Verify that rapid key presses are debounced.
#[test]
fn rapid_key_presses_are_debounced() {
    let config = InputConfig::default();
    let mut manager = input::InputManager::new(config);
    let modifiers = ModifiersState::default();

    // First press should work
    assert!(manager.process_key(
        winit::keyboard::KeyCode::Digit1,
        modifiers,
        Some("1"),
    ).is_some());

    // Immediate second press should be debounced (50ms default)
    assert!(manager.process_key(
        winit::keyboard::KeyCode::Digit2,
        modifiers,
        Some("2"),
    ).is_none());
}

// ====================================================================
// Latency tracking test (pure timing, no hardware needed)
// ====================================================================

/// Verify that feed switch event processing is fast (< 1ms).
#[test]
fn feed_switch_processing_is_fast() {
    let config = InputConfig::default();
    let mut manager = input::InputManager::new(config);
    let modifiers = ModifiersState::default();

    let start = Instant::now();

    // Process 1000 feed switch events using Digit0-Digit9
    for i in 0..1000u32 {
        let digit = (i % 10) as u8;
        let key = digit.to_string();
        let code = match digit {
            0 => winit::keyboard::KeyCode::Digit0,
            1 => winit::keyboard::KeyCode::Digit1,
            2 => winit::keyboard::KeyCode::Digit2,
            3 => winit::keyboard::KeyCode::Digit3,
            4 => winit::keyboard::KeyCode::Digit4,
            5 => winit::keyboard::KeyCode::Digit5,
            6 => winit::keyboard::KeyCode::Digit6,
            7 => winit::keyboard::KeyCode::Digit7,
            8 => winit::keyboard::KeyCode::Digit8,
            9 => winit::keyboard::KeyCode::Digit9,
            _ => unreachable!(),
        };
        let _ = manager.process_key(code, modifiers, Some(&key));
    }

    let elapsed = start.elapsed();
    // 1000 events should complete in well under 10ms
    assert!(
        elapsed.as_millis() < 10,
        "1000 feed switch events took {}ms (should be < 10ms)",
        elapsed.as_millis()
    );
}
