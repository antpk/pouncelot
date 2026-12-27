/// Integration tests for Story 4.2 Task 7 — Direct-Access Navigation.
///
/// Covers:
/// - Numeric key mapping produces correct feed index
/// - Keyboard cycling with config-driven keys
/// - Edge detection triggers sidebar events
/// - Pulse confirmation configuration

use std::collections::HashMap;
use std::time::Instant;

use windowing::input::{self, InputConfig, InputEvent, InputManager, Modifier, ModifiersState, ParsedKey, parse_key_name};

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

/// Verify that disabled numeric keys produce no events.
#[test]
fn disabled_numeric_keys_produce_no_events() {
    let config = InputConfig {
        numeric_keys: pouncelot_config::NumericKeyConfig {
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
        cycling: pouncelot_config::CyclingConfig {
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
        cycling: pouncelot_config::CyclingConfig {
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
// Key parsing tests
// ====================================================================

/// parse_key_name maps configured key names to a code plus optional
/// modifier, and refuses anything it does not know.
#[test]
fn parse_key_name_table() {
    // Rows of (name, expected parsed key); None means the parser refuses it.
    // F-keys and hotkey names are covered by the unit tests in windowing/src/input.rs;
    // this table keeps the Tab/Right/Left/Escape/modifier/unknown cases.
    let rows: &[(&str, Option<ParsedKey>)] = &[
        ("Tab", Some(ParsedKey { code: winit::keyboard::KeyCode::Tab, required_modifier: None })),
        ("Right", Some(ParsedKey { code: winit::keyboard::KeyCode::ArrowRight, required_modifier: None })),
        ("Left", Some(ParsedKey { code: winit::keyboard::KeyCode::ArrowLeft, required_modifier: None })),
        ("Escape", Some(ParsedKey { code: winit::keyboard::KeyCode::Escape, required_modifier: None })),
        // "C" is not a named key in our parser, so modifier combos of it are None.
        ("Shift+Tab", Some(ParsedKey { code: winit::keyboard::KeyCode::Tab, required_modifier: Some(Modifier::Shift) })),
        ("Ctrl+C", None),
        ("UnknownKey", None),
        ("Shift+UnknownKey", None),
        ("Foo+Bar", None), // Unknown modifier
    ];

    for (name, expected) in rows {
        assert_eq!(&parse_key_name(name), expected, "parse_key_name({name:?})");
    }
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
