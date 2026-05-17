/// Input handling using winit keyboard events.
///
/// Uses the same config schemas as `config.rs` so YAML-loaded settings
/// can be passed directly to InputManager without transformation.

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use log::debug;
use serde::{Deserialize, Serialize};
use winit::keyboard::KeyCode;

/// Local modifier state — winit 0.30.13 in this build doesn't export it
#[derive(Debug, Clone, Copy, Default)]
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
}

// ============================================================
// Numeric key config — matches config.rs schema exactly
// ============================================================

fn default_numeric_mapping() -> HashMap<String, usize> {
    let mut m = HashMap::new();
    for i in 0..=9u32 {
        m.insert(i.to_string(), i as usize);
    }
    m
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NumericKeyConfig {
    /// Whether numeric key switching is enabled.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Mapping from key character to feed index.
    #[serde(default = "default_numeric_mapping")]
    pub mapping: HashMap<String, usize>,
}

fn default_true() -> bool { true }

impl Default for NumericKeyConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            mapping: default_numeric_mapping(),
        }
    }
}

// ============================================================
// Cycling config — matches config.rs schema exactly
// ============================================================

fn default_next_key() -> String { "Tab".to_string() }
fn default_prev_key() -> String { "Shift+Tab".to_string() }

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CyclingConfig {
    /// Whether cycling is enabled.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Key for cycling to the next feed (e.g., "Tab", "Right").
    #[serde(default = "default_next_key")]
    pub next_key: String,
    /// Key for cycling to the previous feed (e.g., "Shift+Tab", "Left").
    #[serde(default = "default_prev_key")]
    pub prev_key: String,
}

impl Default for CyclingConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            next_key: default_next_key(),
            prev_key: default_prev_key(),
        }
    }
}

// ============================================================
// Edge detection config — matches config.rs schema
// ============================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EdgeDetectionConfig {
    pub edge_width: u32,
    pub activation_threshold: u32,
}
impl Default for EdgeDetectionConfig {
    fn default() -> Self { Self { edge_width: 20, activation_threshold: 5 } }
}

// ============================================================
// Pulse config — matches config.rs schema
// ============================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PulseConfig {
    pub duration_ms: u64,
    pub color: String,
}
impl Default for PulseConfig {
    fn default() -> Self { Self { duration_ms: 300, color: "green".to_string() } }
}

// ============================================================
// Top-level InputConfig — matches config.rs schema
// ============================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InputConfig {
    pub numeric_keys: NumericKeyConfig,
    pub cycling: CyclingConfig,
    pub edge_detection: EdgeDetectionConfig,
    pub pulse_confirmation: PulseConfig,
}
impl Default for InputConfig {
    fn default() -> Self {
        Self {
            numeric_keys: NumericKeyConfig::default(),
            cycling: CyclingConfig::default(),
            edge_detection: EdgeDetectionConfig::default(),
            pulse_confirmation: PulseConfig::default(),
        }
    }
}

// Re-export the app-level config type so WindowManager can accept it directly.
// The runtime InputConfig and the app-level InputConfig have identical schemas,
// so we provide a conversion that passes them through unchanged.
pub use crate::config::InputConfig as AppConfig;

impl InputConfig {
    /// Convert from the app-level InputConfig (YAML-loaded via device_manager).
    /// The schemas are identical — this is a pass-through with a type boundary.
    pub fn from_app(app: AppConfig) -> Self {
        // Both types have identical fields, so we can reconstruct directly.
        // This avoids serde deserialization duplication.
        Self {
            numeric_keys: NumericKeyConfig {
                enabled: app.numeric_keys.enabled,
                mapping: app.numeric_keys.mapping,
            },
            cycling: CyclingConfig {
                enabled: app.cycling.enabled,
                next_key: app.cycling.next_key,
                prev_key: app.cycling.prev_key,
            },
            edge_detection: EdgeDetectionConfig {
                edge_width: app.edge_detection.sensitivity,
                activation_threshold: 5,
            },
            pulse_confirmation: PulseConfig {
                duration_ms: app.pulse_confirmation.duration_ms,
                color: app.pulse_confirmation.color,
            },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Hash)]
#[serde(rename_all = "lowercase")]
pub enum Edge { Top, Bottom, Left, Right }

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputEvent {
    FeedSwitch(usize),
    CycleNext,
    CyclePrev,
    EdgeEntered(Edge),
    EdgeExited(Edge),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CycleDirection { Next, Prev }

struct Debouncer {
    last_event: Instant,
    debounce_ms: u64,
}
impl Debouncer {
    fn new(debounce_ms: u64) -> Self {
        // Initialize last_event to the past so the first event always passes through.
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

        // --- Numeric key feed switching (config-driven) ---
        if self.config.numeric_keys.enabled {
            if let Some(ch) = text {
                if let Some(&index) = self.config.numeric_keys.mapping.get(ch) {
                    debug!("Feed switch: '{}' → {}", ch, index);
                    return Some(InputEvent::FeedSwitch(index));
                }
            }
        }

        // --- Keyboard cycling (config-driven) ---
        if self.config.cycling.enabled {
            let next_parsed = parse_key_name(&self.config.cycling.next_key);
            let prev_parsed = parse_key_name(&self.config.cycling.prev_key);

            match physical_key {
                code => {
                    // Check if this key matches the next-key config
                    if let Some(ref np) = next_parsed {
                        if code == np.code && np.required_modifier.map_or(true, |m| m.matches(modifiers)) {
                            return Some(InputEvent::CycleNext);
                        }
                    }
                    // Check if this key matches the prev-key config
                    if let Some(ref pp) = prev_parsed {
                        if code == pp.code && pp.required_modifier.map_or(true, |m| m.matches(modifiers)) {
                            return Some(InputEvent::CyclePrev);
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
    fn matches(&self, m: ModifiersState) -> bool {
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
        _ => return None,
    };

    Some(ParsedKey { code, required_modifier })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn test_edge_detection_top_edge() {
        let mut mgr = InputManager::new(InputConfig::default());
        // Mouse at top edge (within 20px)
        mgr.process_mouse_motion(100.0, 15.0, 1920.0, 1080.0);
        assert!(mgr.active_edges().contains(&Edge::Top));
        assert_eq!(mgr.active_edges().len(), 1);
    }

    #[test]
    fn test_edge_detection_bottom_edge() {
        let mut mgr = InputManager::new(InputConfig::default());
        // Mouse at bottom edge (within 20px of 1080)
        mgr.process_mouse_motion(100.0, 1065.0, 1920.0, 1080.0);
        assert!(mgr.active_edges().contains(&Edge::Bottom));
        assert_eq!(mgr.active_edges().len(), 1);
    }

    #[test]
    fn test_edge_detection_left_edge() {
        let mut mgr = InputManager::new(InputConfig::default());
        // Mouse at left edge (within 20px)
        mgr.process_mouse_motion(15.0, 540.0, 1920.0, 1080.0);
        assert!(mgr.active_edges().contains(&Edge::Left));
        assert_eq!(mgr.active_edges().len(), 1);
    }

    #[test]
    fn test_edge_detection_right_edge() {
        let mut mgr = InputManager::new(InputConfig::default());
        // Mouse at right edge (within 20px of 1920)
        mgr.process_mouse_motion(1905.0, 540.0, 1920.0, 1080.0);
        assert!(mgr.active_edges().contains(&Edge::Right));
        assert_eq!(mgr.active_edges().len(), 1);
    }

    #[test]
    fn test_edge_detection_multiple_edges() {
        let mut mgr = InputManager::new(InputConfig::default());
        // Mouse in top-left corner
        mgr.process_mouse_motion(10.0, 10.0, 1920.0, 1080.0);
        assert!(mgr.active_edges().contains(&Edge::Top));
        assert!(mgr.active_edges().contains(&Edge::Left));
        assert_eq!(mgr.active_edges().len(), 2);
    }

    #[test]
    fn test_edge_detection_center_no_active() {
        let mut mgr = InputManager::new(InputConfig::default());
        // Mouse in center of window (far from all edges)
        mgr.process_mouse_motion(960.0, 540.0, 1920.0, 1080.0);
        assert!(mgr.active_edges().is_empty());
    }

    #[test]
    fn test_edge_detection_threshold_exclusion() {
        let mut mgr = InputManager::new(InputConfig::default());
        // Mouse within threshold zone (y < 5) — should NOT trigger edge detection
        // activation_threshold defaults to 5, so y=3 is below the threshold
        mgr.process_mouse_motion(100.0, 3.0, 1920.0, 1080.0);
        assert!(!mgr.active_edges().contains(&Edge::Top));
    }

    #[test]
    fn test_edge_detection_threshold_inclusion() {
        let mut mgr = InputManager::new(InputConfig::default());
        // Mouse within edge zone but above threshold (y=10, threshold=5)
        mgr.process_mouse_motion(100.0, 10.0, 1920.0, 1080.0);
        assert!(mgr.active_edges().contains(&Edge::Top));
    }

    #[test]
    fn test_edge_detection_leaves_when_moving_center() {
        let mut mgr = InputManager::new(InputConfig::default());
        // Start at top edge
        mgr.process_mouse_motion(100.0, 15.0, 1920.0, 1080.0);
        assert!(mgr.active_edges().contains(&Edge::Top));
        // Move to center — edge should be cleared
        mgr.process_mouse_motion(960.0, 540.0, 1920.0, 1080.0);
        assert!(!mgr.active_edges().contains(&Edge::Top));
    }

    #[test]
    fn test_edge_detection_custom_sensitivity() {
        let mut config = InputConfig::default();
        config.edge_detection.edge_width = 50;
        let mut mgr = InputManager::new(config);
        // With 50px sensitivity, y=40 should trigger top edge
        mgr.process_mouse_motion(100.0, 40.0, 1920.0, 1080.0);
        assert!(mgr.active_edges().contains(&Edge::Top));
    }
}
