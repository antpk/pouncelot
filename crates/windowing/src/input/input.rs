/// Input handling using winit keyboard events.
///
/// Runtime config types are structurally different from YAML config types.
/// Conversion is handled by `InputConfig::from_app()` which maps
/// YAML fields (sensitivity, edges) to runtime fields (edge_width, activation_threshold).

use std::collections::HashSet;
use std::time::Instant;

use log::debug;
pub use pouncelot_config::Edge;

use pouncelot_config::{CyclingConfig, NumericKeyConfig, PulseConfig};
use winit::keyboard::KeyCode;

/// Local modifier state — winit 0.30.13 in this build doesn't export it
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ModifiersState {
    shift: bool,
    ctrl: bool,
    alt: bool,
    logo: bool,
}

impl ModifiersState {
    pub fn new(shift: bool, ctrl: bool, alt: bool, logo: bool) -> Self {
        Self { shift, ctrl, alt, logo }
    }
    /// Convert winit's ModifiersState to our local ModifiersState.
    pub fn from_winit(winit: &winit::keyboard::ModifiersState) -> Self {
        Self::new(
            winit.shift_key(),
            winit.control_key(),
            winit.alt_key(),
            winit.super_key(),
        )
    }
    pub fn shift_key(&self) -> bool { self.shift }
    pub fn control_key(&self) -> bool { self.ctrl }
    pub fn alt_key(&self) -> bool { self.alt }
    pub fn logo_key(&self) -> bool { self.logo }

    /// Convert to the input_forwarder modifier byte.
    pub fn to_mod_byte(&self) -> u8 {
        let mut b: u8 = 0;
        if self.shift { b |= 0x02; }
        if self.ctrl { b |= 0x01; }
        if self.alt { b |= 0x04; }
        if self.logo { b |= 0x08; }
        b
    }
}

// ============================================================
// Runtime EdgeDetectionConfig — structurally different from YAML schema
// ============================================================

/// Runtime edge detection config.
/// Uses `edge_width` and `activation_threshold` instead of the YAML fields
/// `sensitivity`, `edges`, `trigger_action`. Conversion is handled by
/// `InputConfig::from_app()`.
#[derive(Debug, Clone)]
pub struct EdgeDetectionConfig {
    pub edge_width: u32,
    pub activation_threshold: u32,
}

impl Default for EdgeDetectionConfig {
    fn default() -> Self { Self { edge_width: 20, activation_threshold: 5 } }
}

// ============================================================
// Runtime InputConfig — structurally different from YAML schema
// ============================================================

/// Runtime input config.
/// Use `InputConfig::from_app()` to convert from the deserialized YAML config.
#[derive(Debug, Clone)]
pub struct InputConfig {
    pub numeric_keys: NumericKeyConfig,
    pub cycling: CyclingConfig,
    pub edge_detection: EdgeDetectionConfig,
    pub pulse_confirmation: PulseConfig,
    /// Key name that toggles the overlay feeds list (story 5.5), e.g. "F2".
    pub feed_menu_key: String,
    /// Key name that toggles the overlay apps list (stories 5.2, 5.5), e.g. "F3".
    pub app_menu_key: String,
    /// Key name that opens the settings panel (epic 8), e.g. "F12".
    pub settings_key: String,
    /// Key name that switches full screen, e.g. "F".
    pub fullscreen_key: String,
    /// Show a fading dot at the pointer while the system cursor is hidden.
    pub cursor_dot: bool,
    /// Show the dot while KVM input forwarding is active.
    pub cursor_dot_in_kvm: bool,
}

impl Default for InputConfig {
    fn default() -> Self {
        Self {
            numeric_keys: NumericKeyConfig::default(),
            cycling: CyclingConfig::default(),
            edge_detection: EdgeDetectionConfig::default(),
            pulse_confirmation: PulseConfig::default(),
            feed_menu_key: "F2".to_string(),
            app_menu_key: "F3".to_string(),
            settings_key: "F12".to_string(),
            fullscreen_key: "F".to_string(),
            cursor_dot: true,
            cursor_dot_in_kvm: true,
        }
    }
}

/// Type alias for the YAML deserialized input config.
pub use crate::config::InputConfig as AppConfig;

impl InputConfig {
    /// Convert from the app-level InputConfig (YAML-loaded via pouncelot_config).
    /// Maps YAML fields to runtime equivalents:
    /// - `sensitivity` → `edge_width`
    /// - `edges`, `trigger_action` → dropped (runtime computes dynamically)
    /// - `activation_threshold` is fixed at 5 in the runtime schema
    pub fn from_app(app: AppConfig) -> Self {
        Self {
            numeric_keys: app.numeric_keys,
            cycling: app.cycling,
            edge_detection: EdgeDetectionConfig {
                edge_width: app.edge_detection.sensitivity,
                activation_threshold: 5,
            },
            pulse_confirmation: app.pulse_confirmation,
            feed_menu_key: app.feed_menu_key,
            app_menu_key: app.app_menu_key,
            settings_key: app.settings_key,
            fullscreen_key: app.fullscreen_key,
            cursor_dot: app.cursor_dot,
            cursor_dot_in_kvm: app.cursor_dot_in_kvm,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputEvent {
    FeedSwitch(usize),
    CycleNext,
    CyclePrev,
    EdgeEntered(Edge),
    EdgeExited(Edge),
    Screenshot(String), // Path to save PNG screenshot
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CycleDirection { Next, Prev }

struct Debouncer {
    last_event: Instant,
    debounce_ms: u64,
}
impl Debouncer {
    fn new(debounce_ms: u64) -> Self {
        Self { last_event: Instant::now() - std::time::Duration::from_millis(debounce_ms * 2), debounce_ms }
    }
    fn should_process(&mut self) -> bool {
        let now = Instant::now();
        if now.duration_since(self.last_event).as_millis() >= self.debounce_ms as u128 {
            self.last_event = now;
            true
        } else { false }
    }
}

pub struct InputManager {
    config: InputConfig,
    modifiers: ModifiersState,
    debouncer: Debouncer,
    last_mouse_pos: Option<(f64, f64)>,
    active_edges: HashSet<Edge>,
}

impl InputManager {
    pub fn new(config: InputConfig) -> Self {
        Self {
            config,
            modifiers: ModifiersState::default(),
            debouncer: Debouncer::new(50),
            last_mouse_pos: None,
            active_edges: HashSet::new(),
        }
    }

    /// Replace the runtime config (live settings apply). Modifier state, the
    /// debouncer and the currently active edges are kept, so a save never
    /// drops a held modifier or fakes an edge exit.
    pub fn set_config(&mut self, config: InputConfig) {
        self.config = config;
    }

    pub fn update_modifiers(&mut self, modifiers: ModifiersState) {
        self.modifiers = modifiers;
    }

    pub fn modifiers(&self) -> ModifiersState {
        self.modifiers
    }

    pub fn process_key(
        &mut self,
        physical_key: KeyCode,
        modifiers: ModifiersState,
        text: Option<&str>,
    ) -> Option<InputEvent> {
        if !self.debouncer.should_process() { return None; }

        if self.config.numeric_keys.enabled {
            if let Some(ch) = text {
                if let Some(&index) = self.config.numeric_keys.mapping.get(ch) {
                    debug!("Feed switch: '{}' → {}", ch, index);
                    return Some(InputEvent::FeedSwitch(index));
                }
            }
        }

        if self.config.cycling.enabled {
            let next_parsed = parse_key_name(&self.config.cycling.next_key);
            let prev_parsed = parse_key_name(&self.config.cycling.prev_key);

            // The more exact binding wins: with "Tab" and "Shift+Tab",
            // Shift+Tab belongs to the second one. A key bound without a
            // modifier still works while one is held, as long as no
            // binding with that modifier wants the press.
            for with_modifier in [true, false] {
                for (binding, event) in [
                    (&next_parsed, InputEvent::CycleNext),
                    (&prev_parsed, InputEvent::CyclePrev),
                ] {
                    if let Some(key) = binding {
                        if key.code == physical_key
                            && key.required_modifier.is_some() == with_modifier
                            && key.required_modifier.map_or(true, |m| m.matches(modifiers))
                        {
                            return Some(event);
                        }
                    }
                }
            }
        }

        None
    }

    pub fn process_mouse_motion(
        &mut self,
        x: f64, y: f64,
        window_width: f64, window_height: f64,
    ) {
        self.last_mouse_pos = Some((x, y));
        let edge_width = self.config.edge_detection.edge_width as f64;
        let threshold = self.config.edge_detection.activation_threshold as f64;
        let mut new_edges = HashSet::new();
        if y < edge_width && y > threshold { new_edges.insert(Edge::Top); }
        if y > window_height - edge_width && y < window_height - threshold { new_edges.insert(Edge::Bottom); }
        if x < edge_width && x > threshold { new_edges.insert(Edge::Left); }
        if x > window_width - edge_width && x < window_width - threshold { new_edges.insert(Edge::Right); }
        for edge in &new_edges {
            if !self.active_edges.contains(edge) { self.active_edges.insert(*edge); }
        }
        self.active_edges.retain(|edge| new_edges.contains(edge));
    }

    pub fn active_edges(&self) -> &HashSet<Edge> { &self.active_edges }
}

/// Parsed key specification: a KeyCode plus optional required modifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParsedKey {
    pub code: KeyCode,
    /// If Some, the modifier must be held for this key to match.
    pub required_modifier: Option<Modifier>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Modifier {
    Shift,
    Ctrl,
    Alt,
    Logo,
}

impl Modifier {
    pub(crate) fn matches(&self, m: ModifiersState) -> bool {
        match self {
            Modifier::Shift => m.shift_key(),
            Modifier::Ctrl => m.control_key(),
            Modifier::Alt => m.alt_key(),
            Modifier::Logo => m.logo_key(),
        }
    }
}

/// Parse a key name string (e.g., "Tab", "Right", "Shift+Tab") into a ParsedKey.
/// Returns `None` if the key name is unrecognized.
pub fn parse_key_name(name: &str) -> Option<ParsedKey> {
    let (key_name, required_modifier) = if let Some((before, after)) = name.split_once('+') {
        let modifier = match before.trim() {
            "Shift" => Modifier::Shift,
            "Ctrl" | "Control" => Modifier::Ctrl,
            "Alt" => Modifier::Alt,
            "Meta" | "Super" => Modifier::Logo,
            _ => return None, // Unknown modifier
        };
        (after.trim(), Some(modifier))
    } else {
        (name.trim(), None)
    };

    let code = match key_name {
        "Tab" => KeyCode::Tab,
        "Escape" => KeyCode::Escape,
        "Enter" | "Return" => KeyCode::Enter,
        "Space" => KeyCode::Space,
        "Left" => KeyCode::ArrowLeft,
        "Right" => KeyCode::ArrowRight,
        "Up" => KeyCode::ArrowUp,
        "Down" => KeyCode::ArrowDown,
        "Home" => KeyCode::Home,
        "End" => KeyCode::End,
        "PageUp" => KeyCode::PageUp,
        "PageDown" => KeyCode::PageDown,
        "Insert" => KeyCode::Insert,
        "Delete" => KeyCode::Delete,
        "Backspace" => KeyCode::Backspace,
        // Function keys — the list hotkeys default to F2 and F3 (story 5.5).
        "F1" => KeyCode::F1,
        "F2" => KeyCode::F2,
        "F3" => KeyCode::F3,
        "F4" => KeyCode::F4,
        "F5" => KeyCode::F5,
        "F6" => KeyCode::F6,
        "F7" => KeyCode::F7,
        "F8" => KeyCode::F8,
        "F9" => KeyCode::F9,
        "F10" => KeyCode::F10,
        "F11" => KeyCode::F11,
        "F12" => KeyCode::F12,
        // The only letter: the default full screen key.
        "F" => KeyCode::KeyF,
        _ => return None,
    };

    Some(ParsedKey { code, required_modifier })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    // Story 5.2: the app-menu hotkey name parses like any other key name.
    #[test]
    fn test_parse_key_name_function_keys() {
        let parsed = parse_key_name("F9").expect("F9 must parse");
        assert_eq!(parsed.code, winit::keyboard::KeyCode::F9);
        assert_eq!(parse_key_name("F1").map(|p| p.code), Some(winit::keyboard::KeyCode::F1));
        assert_eq!(parse_key_name("F12").map(|p| p.code), Some(winit::keyboard::KeyCode::F12));
        assert!(parse_key_name("F13").is_none(), "unrecognized key names must not parse");
    }

    // Story 5.5: default list hotkeys and custom names, incl. a modifier.
    #[test]
    fn list_hotkey_defaults_and_custom_names() {
        let cfg = InputConfig::default();
        assert_eq!(cfg.feed_menu_key, "F2");
        assert_eq!(cfg.app_menu_key, "F3");
        assert_eq!(cfg.settings_key, "F12");
        assert_eq!(
            parse_key_name(&cfg.settings_key),
            Some(ParsedKey { code: KeyCode::F12, required_modifier: None })
        );
        assert_eq!(
            parse_key_name(&cfg.feed_menu_key),
            Some(ParsedKey { code: KeyCode::F2, required_modifier: None })
        );
        assert_eq!(
            parse_key_name(&cfg.app_menu_key),
            Some(ParsedKey { code: KeyCode::F3, required_modifier: None })
        );
        assert_eq!(
            parse_key_name("Shift+F6"),
            Some(ParsedKey { code: KeyCode::F6, required_modifier: Some(Modifier::Shift) })
        );
        assert_eq!(
            parse_key_name("Ctrl+F10"),
            Some(ParsedKey { code: KeyCode::F10, required_modifier: Some(Modifier::Ctrl) })
        );
        assert!(parse_key_name("Hyper+F2").is_none());
    }

    // process_mouse_motion(x, y, 1920, 1080) lights exactly the edge zones
    // the pointer sits in.
    #[test]
    fn test_edge_detection_table() {
        // (name, x, y, expected edges)
        let rows: &[(&str, f64, f64, &[Edge])] = &[
            ("top edge", 100.0, 15.0, &[Edge::Top]),
            ("bottom edge", 100.0, 1065.0, &[Edge::Bottom]),
            ("left edge", 15.0, 540.0, &[Edge::Left]),
            ("right edge", 1905.0, 540.0, &[Edge::Right]),
            ("no edge", 960.0, 540.0, &[]),
        ];
        for (name, x, y, expected) in rows {
            let mut mgr = InputManager::new(InputConfig::default());
            mgr.process_mouse_motion(*x, *y, 1920.0, 1080.0);
            let edges = mgr.active_edges();
            for edge in *expected {
                assert!(edges.contains(edge), "{name}: {edge:?} is active");
            }
            assert_eq!(edges.len(), expected.len(), "{name}: only the expected edges are active");
        }
    }

    #[test]
    fn test_feed_switch_numeric() {
        let mut mgr = InputManager::new(InputConfig::default());
        let event = mgr.process_key(KeyCode::Digit5, ModifiersState::default(), Some("5"));
        assert_eq!(event, Some(InputEvent::FeedSwitch(5)));
    }

    #[test]
    fn test_cycle_next_tab() {
        let mut mgr = InputManager::new(InputConfig::default());
        let event = mgr.process_key(KeyCode::Tab, ModifiersState::default(), None);
        assert_eq!(event, Some(InputEvent::CycleNext));
    }

    /// The event of one press, with a new manager each time: the debouncer
    /// drops a second key within 50 ms.
    fn cycle_event(next: &str, prev: &str, code: KeyCode, modifiers: ModifiersState) -> Option<InputEvent> {
        let mut cfg = InputConfig::default();
        cfg.cycling.next_key = next.to_string();
        cfg.cycling.prev_key = prev.to_string();
        InputManager::new(cfg).process_key(code, modifiers, None)
    }

    const SHIFT: ModifiersState = ModifiersState { shift: true, ctrl: false, alt: false, logo: false };
    const CTRL: ModifiersState = ModifiersState { shift: false, ctrl: true, alt: false, logo: false };
    const ALT: ModifiersState = ModifiersState { shift: false, ctrl: false, alt: true, logo: false };

    #[test]
    fn default_keys_shift_tab_goes_to_the_previous_source() {
        let mut mgr = InputManager::new(InputConfig::default());
        assert_eq!(mgr.process_key(KeyCode::Tab, SHIFT, None), Some(InputEvent::CyclePrev));
    }

    #[test]
    fn a_plain_key_still_works_with_a_modifier_no_binding_uses() {
        for modifiers in [ModifiersState::default(), CTRL, ALT] {
            assert_eq!(
                cycle_event("Tab", "Shift+Tab", KeyCode::Tab, modifiers),
                Some(InputEvent::CycleNext),
                "{modifiers:?}"
            );
        }
        assert_eq!(cycle_event("Right", "Left", KeyCode::ArrowLeft, SHIFT), Some(InputEvent::CyclePrev));
    }

    #[test]
    fn swapped_keys_shift_tab_is_next_and_tab_is_previous() {
        assert_eq!(cycle_event("Shift+Tab", "Tab", KeyCode::Tab, SHIFT), Some(InputEvent::CycleNext));
        assert_eq!(
            cycle_event("Shift+Tab", "Tab", KeyCode::Tab, ModifiersState::default()),
            Some(InputEvent::CyclePrev)
        );
    }

    #[test]
    fn next_wins_when_both_modifiers_are_held() {
        let both = ModifiersState { shift: true, ctrl: true, alt: false, logo: false };
        assert_eq!(cycle_event("Shift+Tab", "Ctrl+Tab", KeyCode::Tab, both), Some(InputEvent::CycleNext));
    }

    #[test]
    fn test_debounce_drops_rapid_events() {
        let mut mgr = InputManager::new(InputConfig::default());
        // First event should process
        let e1 = mgr.process_key(KeyCode::Tab, ModifiersState::default(), None);
        assert!(e1.is_some());
        // Second event immediately after should be dropped
        let e2 = mgr.process_key(KeyCode::Tab, ModifiersState::default(), None);
        assert!(e2.is_none());
    }

    #[test]
    fn test_from_app_conversion() {
        let app_config = AppConfig {
            numeric_keys: pouncelot_config::NumericKeyConfig {
                enabled: true,
                mapping: { let mut m = HashMap::new(); m.insert("1".to_string(), 1); m },
            },
            cycling: pouncelot_config::CyclingConfig::default(),
            edge_detection: pouncelot_config::EdgeDetectionConfig {
                enabled: true,
                sensitivity: 50,
                edges: vec![Edge::Top],
                trigger_action: "overlay".to_string(),
            },
            pulse_confirmation: pouncelot_config::PulseConfig {
                enabled: true,
                duration_ms: 500,
                color: "red".to_string(),
            },
            feed_menu_key: "Shift+F6".to_string(),
            app_menu_key: "F7".to_string(),
            settings_key: "Shift+F11".to_string(),
            fullscreen_key: "F10".to_string(),
            cursor_dot: false,
            cursor_dot_in_kvm: true,
            kvm_gesture: pouncelot_config::KvmGesture::TripleRightCtrl,
            kvm_hold_seconds: 2.5,
            kvm_lost_timeout_seconds: 7.5,
        };
        let runtime = InputConfig::from_app(app_config);
        assert_eq!(runtime.edge_detection.edge_width, 50);
        assert_eq!(runtime.feed_menu_key, "Shift+F6");
        assert_eq!(runtime.app_menu_key, "F7");
        assert_eq!(runtime.settings_key, "Shift+F11");
        assert_eq!(runtime.fullscreen_key, "F10");
        assert_eq!(runtime.pulse_confirmation.color, "red");
        assert_eq!(runtime.pulse_confirmation.duration_ms, 500);
        assert!(!runtime.cursor_dot);
        assert!(runtime.cursor_dot_in_kvm);
    }
}
