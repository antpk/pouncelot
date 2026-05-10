/// Input handling using winit keyboard events.

use std::collections::HashSet;
use std::time::Instant;

use log::debug;
use serde::{Deserialize, Serialize};

/// Local modifier state — winit 0.30.13 in this build doesn't export it
#[derive(Debug, Clone, Copy, Default)]
pub struct ModifiersState {
    shift: bool,
    ctrl: bool,
    alt: bool,
    logo: bool,
}

impl ModifiersState {
    pub fn shift_key(&self) -> bool { self.shift }
    pub fn control_key(&self) -> bool { self.ctrl }
    pub fn alt_key(&self) -> bool { self.alt }
    pub fn logo_key(&self) -> bool { self.logo }
}

use winit::keyboard::KeyCode;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NumericKeyConfig {
    pub prefix: Vec<String>,
    pub feed_keys: Vec<String>,
}
impl Default for NumericKeyConfig {
    fn default() -> Self {
        Self { prefix: vec!["ctrl".to_string()], feed_keys: (0..10).map(|i| i.to_string()).collect() }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CyclingConfig {
    pub next_key: String,
    pub prev_key: String,
}
impl Default for CyclingConfig {
    fn default() -> Self {
        Self { next_key: "tab".to_string(), prev_key: "shift+tab".to_string() }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EdgeDetectionConfig {
    pub edge_width: u32,
    pub activation_threshold: u32,
}
impl Default for EdgeDetectionConfig {
    fn default() -> Self { Self { edge_width: 20, activation_threshold: 5 } }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PulseConfig {
    pub duration_ms: u64,
    pub color: String,
}
impl Default for PulseConfig {
    fn default() -> Self { Self { duration_ms: 300, color: "green".to_string() } }
}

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
    fn new(debounce_ms: u64) -> Self { Self { last_event: Instant::now(), debounce_ms } }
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

        if self.is_modifier_pressed(&self.config.numeric_keys.prefix, modifiers) {
            if let Some(ch) = text {
                if let Some(index) = ch.parse::<usize>().ok() {
                    if index < 10 {
                        debug!("Feed switch: {} → {}", index, index);
                        return Some(InputEvent::FeedSwitch(index));
                    }
                }
            }
        }

        match physical_key {
            KeyCode::Tab => {
                if modifiers.shift_key() { return Some(InputEvent::CyclePrev); }
                else { return Some(InputEvent::CycleNext); }
            }
            _ => {}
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

    fn is_modifier_pressed(&self, keys: &[String], modifiers: ModifiersState) -> bool {
        keys.iter().all(|key| match key.as_str() {
            "ctrl" => modifiers.control_key(),
            "alt" => modifiers.alt_key(),
            "shift" => modifiers.shift_key(),
            "meta" => modifiers.logo_key(),
            _ => false,
        })
    }
}
