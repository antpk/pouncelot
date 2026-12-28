//! Start-up step: the sound pipeline for the capture cards.

use std::sync::{Arc, Mutex};

use core_pipeline::audio::AudioPipeline;
use device_manager::{AppConfig, DeviceRegistry};
use log::{info, warn};
use pouncelot_config::ConfigDevice;

use crate::capture_loop::card_path;

/// What to register for one configured card, decided once at start-up
/// (plan T9 task A3): the name for the per-device config, the by-hand name
/// for the registration call, and whether the card is missing.
struct CardEntry {
    name: String,
    /// The per-device config's input name: the name set by hand, else the
    /// auto-detected one, else none. A missing card gets its by-hand name
    /// or none — detection never runs for it (row N1).
    input: Option<String>,
    /// The input name set by hand, for `add_capture` /
    /// `add_missing_capture` (row N13). Blank counts as not set.
    by_hand: Option<String>,
    /// True when the card has a path that does not exist at start-up.
    missing: bool,
}

/// The by-hand name of a device: `audio_input_device` when it has text,
/// `None` when it is unset, empty or only spaces — a blank name must not
/// end in a search for an empty name.
fn by_hand_name(device: &ConfigDevice) -> Option<String> {
    device
        .audio_input_device
        .clone()
        .filter(|s| !s.trim().is_empty())
}

/// Whether the card at `device` is missing at start-up: it has a path
/// (by_id, else video_node — [`card_path`]) and that path does not exist.
/// A card with no path at all is not missing; it keeps today's way.
fn is_missing(device: &ConfigDevice) -> bool {
    match card_path(device) {
        Some(path) => !std::path::Path::new(path).exists(),
        None => false,
    }
}

/// What to register for one card. `detect` looks the ALSA name up at a
/// video path; it runs only for a card that is there and has no name set
/// by hand, never for a missing card (rows N1, N2, N3).
fn card_entry(
    device: &ConfigDevice,
    registry: &DeviceRegistry,
    detect: impl Fn(&str) -> Option<String>,
) -> CardEntry {
    let by_hand = by_hand_name(device);
    if is_missing(device) {
        // No detection for a missing card: no name is found now, the
        // restart path finds one once the card is back (row N1).
        return CardEntry {
            name: device.name.clone(),
            input: by_hand.clone(),
            by_hand,
            missing: true,
        };
    }
    // Today's resolution, exactly (rows N2, N3): the name set by hand,
    // else the auto-detected one, else none. The per-device config keeps
    // the raw config value, even when it is blank.
    let input = match device.audio_input_device.clone() {
        Some(dev) => Some(dev),
        None => registry.resolve(&device.name).and_then(|mapping| {
            let path = mapping
                .video_node
                .as_deref()
                .unwrap_or(mapping.by_id_path.as_str());
            let detected = detect(path);
            match &detected {
                Some(alsa_dev) => info!(
                    "Auto-detected ALSA device for '{}': {} (via {})",
                    device.name, alsa_dev, path
                ),
                None => log::debug!(
                    "Could not auto-detect ALSA device for '{}' (path: {})",
                    device.name, path
                ),
            }
            detected
        }),
    };
    CardEntry {
        name: device.name.clone(),
        input,
        by_hand,
        missing: false,
    }
}

/// What to register for every card that has audio on, in config order.
/// Network feeds and cards with sound turned off are not in the list at
/// all. The decision is made once per card, before either loop runs, so a
/// card plugged in between the loops cannot be missing in one and there
/// in the other.
fn card_entries(
    config: &AppConfig,
    registry: &DeviceRegistry,
    detect: impl Fn(&str) -> Option<String>,
) -> Vec<CardEntry> {
    let mut entries = Vec::new();
    for device in &config.devices {
        // Network feeds (GameStream, VNC and SPICE) have no local audio
        // path — skip them. GameStream stream audio is registered at
        // runtime by the capture thread (network_feed::sync_network_audio)
        // once connected; VNC audio arrives with its driver.
        if !device.caps().local_device {
            log::debug!(
                "Skipping audio pre-mapping for network feed '{}' (stream audio starts when it connects)",
                device.name
            );
            continue;
        }

        if !config.audio_enabled_for(device) {
            log::debug!(
                "Audio disabled for device '{}' (audio.enabled={}, audio_enabled={:?}, per_device={:?})",
                device.name,
                config.audio.enabled,
                device.audio_enabled,
                config.audio.per_device.get(&device.name).map(|s| s.audio_enabled),
            );
            continue;
        }

        entries.push(card_entry(device, registry, &detect));
    }
    entries
}

/// Build and start the sound pipeline. The caller keeps it until the capture
/// thread is joined: dropping it closes the sound device.
pub(crate) fn start(config: &AppConfig, registry: &DeviceRegistry) -> Arc<Mutex<AudioPipeline>> {
    // Build per-device audio config and pre-register capture streams.
    // The pipeline will start the first enabled device automatically,
    // and switch audio when video feeds change via set_active_device().
    let mut audio_config = core_pipeline::audio::AudioConfig {
        enabled: config.audio.enabled,
        sample_rate: config.audio.sample_rate,
        channels: config.audio.channels,
        capture_latency_ms: config.audio.capture_latency_ms,
        output_device: config.audio.output_device.clone(),
        per_device: std::collections::HashMap::new(),
    };

    // Decide once per card, before either loop: a card plugged in between
    // the loops must not be missing in one and there in the other.
    let entries = card_entries(config, registry, |path| {
        core_pipeline::audio::auto_detect_alsa_device(path)
    });

    for entry in &entries {
        audio_config.per_device.insert(
            entry.name.clone(),
            core_pipeline::audio::DeviceAudioConfig {
                audio_enabled: Some(true),
                audio_input_device: entry.input.clone(),
                sample_rate: None,
            },
        );
    }

    let mut pipeline = core_pipeline::audio::AudioPipeline::new(audio_config);

    // Register capture streams for all enabled devices (they start lazily).
    // A card whose path was missing at start-up is registered as missing:
    // `start` skips it — no search, no open — and only the restart path
    // gives it sound once the card is back (plan T9 row N1).
    for entry in &entries {
        let result = if entry.missing {
            pipeline.add_missing_capture(&entry.name, entry.by_hand.clone())
        } else {
            pipeline.add_capture(&entry.name, entry.by_hand.clone())
        };
        if let Err(e) = result {
            warn!("Failed to register audio capture for '{}': {}", entry.name, e);
        }
    }

    // Start the pipeline (starts first enabled device + playback stream)
    if let Err(e) = pipeline.start() {
        warn!("Audio pipeline failed to start: {}", e);
    } else if pipeline.capture_count() > 0 {
        info!(
            "Audio pipeline started: {} streams registered, active: {:?}",
            pipeline.capture_count(),
            pipeline.active_device_name()
        );
    }

    Arc::new(Mutex::new(pipeline))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pouncelot_config::{AppConfig, ConfigDevice, VncConfig};
    use std::cell::Cell;
    use tempfile::TempDir;

    /// Counts how often the detection closure ran. The tests never touch a
    /// sound device: detection is a closure, and this stands in for it.
    struct DetectCounter {
        calls: Cell<usize>,
    }

    impl DetectCounter {
        fn new() -> Self {
            Self { calls: Cell::new(0) }
        }

        fn calls(&self) -> usize {
            self.calls.get()
        }

        fn run(&self, path: &str) -> Option<String> {
            self.calls.set(self.calls.get() + 1);
            Some(format!("detected-at-{path}"))
        }
    }

    fn config_with(devices: Vec<ConfigDevice>) -> AppConfig {
        AppConfig { devices, ..Default::default() }
    }

    /// A file that exists inside `dir`, as a stand-in for a plugged-in card.
    fn present_file(dir: &TempDir, name: &str) -> String {
        let path = dir.path().join(name);
        std::fs::write(&path, b"").expect("write test file");
        path.to_str().expect("utf-8 path").to_string()
    }

    /// A path that does not exist, as a stand-in for an unplugged card.
    fn absent_file(dir: &TempDir, name: &str) -> String {
        dir.path().join(name).to_str().expect("utf-8 path").to_string()
    }

    #[test]
    fn missing_by_id_path_is_registered_missing_without_detection() {
        // Row N1: the by_id path does not exist -> missing, no detection.
        let dir = TempDir::new().unwrap();
        let device = ConfigDevice::with_defaults("card", &absent_file(&dir, "gone"));
        let config = config_with(vec![device]);
        let registry = DeviceRegistry::new();
        let detect = DetectCounter::new();

        let entries = card_entries(&config, &registry, |p| detect.run(p));

        assert_eq!(entries.len(), 1);
        assert!(entries[0].missing);
        assert_eq!(entries[0].input, None);
        assert_eq!(entries[0].by_hand, None);
        assert_eq!(detect.calls(), 0);
    }

    #[test]
    fn present_by_id_path_keeps_today_detection() {
        // Row N2: the path exists -> there, detection runs once.
        let dir = TempDir::new().unwrap();
        let by_id = present_file(&dir, "card");
        let mut device = ConfigDevice::with_defaults("card", &by_id);
        device.video_node = Some("/dev/video9".to_string());
        let config = config_with(vec![device]);
        let mut registry = DeviceRegistry::new();
        registry
            .register("card".into(), by_id, Some("/dev/video9".into()))
            .unwrap();
        let detect = DetectCounter::new();

        let entries = card_entries(&config, &registry, |p| detect.run(p));

        assert_eq!(entries.len(), 1);
        assert!(!entries[0].missing);
        assert_eq!(detect.calls(), 1);
        assert_eq!(entries[0].input.as_deref(), Some("detected-at-/dev/video9"));
        assert_eq!(entries[0].by_hand, None);
    }

    #[test]
    fn empty_by_id_falls_back_to_video_node() {
        // Row N1 via video_node: the fallback path does not exist.
        let dir = TempDir::new().unwrap();
        let gone = absent_file(&dir, "gone");
        let mut device = ConfigDevice::with_defaults("card", "");
        device.video_node = Some(gone);
        let config = config_with(vec![device]);
        let registry = DeviceRegistry::new();
        let detect = DetectCounter::new();

        let entries = card_entries(&config, &registry, |p| detect.run(p));

        assert!(entries[0].missing);
        assert_eq!(detect.calls(), 0);
    }

    #[test]
    fn empty_by_id_with_present_video_node_is_there() {
        // Row N2 via video_node: the fallback path exists -> there.
        let dir = TempDir::new().unwrap();
        let node = present_file(&dir, "node");
        let mut device = ConfigDevice::with_defaults("card", "");
        device.video_node = Some(node.clone());
        let config = config_with(vec![device]);
        let mut registry = DeviceRegistry::new();
        registry.register("card".into(), String::new(), Some(node)).unwrap();
        let detect = DetectCounter::new();

        let entries = card_entries(&config, &registry, |p| detect.run(p));

        assert!(!entries[0].missing);
        assert_eq!(detect.calls(), 1);
        assert!(entries[0].input.is_some());
    }

    #[test]
    fn present_by_id_wins_over_missing_video_node() {
        // The by_id path decides; a missing video_node does not make the
        // card missing when the by_id path is there.
        let dir = TempDir::new().unwrap();
        let by_id = present_file(&dir, "card");
        let mut device = ConfigDevice::with_defaults("card", &by_id);
        device.video_node = Some(absent_file(&dir, "gone"));
        let config = config_with(vec![device]);
        let mut registry = DeviceRegistry::new();
        registry
            .register("card".into(), by_id, Some("/dev/video9".into()))
            .unwrap();
        let detect = DetectCounter::new();

        let entries = card_entries(&config, &registry, |p| detect.run(p));

        assert!(!entries[0].missing);
    }

    #[test]
    fn no_path_at_all_is_not_missing() {
        // A card with no path keeps today's way: it is never "missing".
        let device = ConfigDevice::with_defaults("card", "");
        let config = config_with(vec![device]);
        let registry = DeviceRegistry::new();
        let detect = DetectCounter::new();

        let entries = card_entries(&config, &registry, |p| detect.run(p));

        assert!(!entries[0].missing);
        assert_eq!(entries[0].input, None);
        assert_eq!(detect.calls(), 0);
    }

    #[test]
    fn by_hand_name_is_passed_for_missing_and_present_cards() {
        // Row N13: the by-hand name reaches both registrations.
        let dir = TempDir::new().unwrap();
        let mut missing = ConfigDevice::with_defaults("gone", &absent_file(&dir, "gone"));
        missing.audio_input_device = Some("plughw:2,0".to_string());
        let mut present = ConfigDevice::with_defaults("here", &present_file(&dir, "card"));
        present.audio_input_device = Some("plughw:3,0".to_string());
        let config = config_with(vec![missing, present]);
        let registry = DeviceRegistry::new();
        let detect = DetectCounter::new();

        let entries = card_entries(&config, &registry, |p| detect.run(p));

        assert_eq!(entries.len(), 2);
        assert!(entries[0].missing);
        assert_eq!(entries[0].by_hand.as_deref(), Some("plughw:2,0"));
        assert!(!entries[1].missing);
        assert_eq!(entries[1].by_hand.as_deref(), Some("plughw:3,0"));
        // A name set by hand ends the resolution: no detection at all.
        assert_eq!(entries[1].input.as_deref(), Some("plughw:3,0"));
        assert_eq!(detect.calls(), 0);
    }

    #[test]
    fn blank_by_hand_name_is_not_set() {
        // Empty or spaces-only: not a by-hand name. The per-device config
        // of a card that is there keeps the raw config value.
        let dir = TempDir::new().unwrap();
        let mut blank = ConfigDevice::with_defaults("blank", &present_file(&dir, "card"));
        blank.audio_input_device = Some("   ".to_string());
        let mut empty = ConfigDevice::with_defaults("empty", &present_file(&dir, "card2"));
        empty.audio_input_device = Some(String::new());
        let mut missing_blank = ConfigDevice::with_defaults("mblank", &absent_file(&dir, "gone"));
        missing_blank.audio_input_device = Some("  ".to_string());
        let config = config_with(vec![blank, empty, missing_blank]);
        let registry = DeviceRegistry::new();
        let detect = DetectCounter::new();

        let entries = card_entries(&config, &registry, |p| detect.run(p));

        assert_eq!(entries[0].by_hand, None);
        assert_eq!(entries[0].input.as_deref(), Some("   "));
        assert_eq!(entries[1].by_hand, None);
        assert_eq!(entries[1].input.as_deref(), Some(""));
        assert!(entries[2].missing);
        assert_eq!(entries[2].by_hand, None);
        assert_eq!(entries[2].input, None);
        assert_eq!(detect.calls(), 0);
    }

    #[test]
    fn network_source_and_muted_card_are_not_registered() {
        // A network feed and a card with its sound turned off stay out of
        // the list entirely (the gate as before).
        let dir = TempDir::new().unwrap();
        let mut net = ConfigDevice::with_defaults("desk", "");
        net.vnc = Some(VncConfig::default());
        let mut muted = ConfigDevice::with_defaults("muted", &present_file(&dir, "card"));
        muted.audio_enabled = Some(false);
        let config = config_with(vec![net, muted]);
        let registry = DeviceRegistry::new();
        let detect = DetectCounter::new();

        let entries = card_entries(&config, &registry, |p| detect.run(p));

        assert!(entries.is_empty());
        assert_eq!(detect.calls(), 0);
    }

    #[test]
    fn present_card_without_registry_mapping_does_not_detect() {
        // There, no by-hand name, no registry mapping: today's resolution
        // finds nothing and detection never runs (nothing to detect at).
        let dir = TempDir::new().unwrap();
        let device = ConfigDevice::with_defaults("card", &present_file(&dir, "card"));
        let config = config_with(vec![device]);
        let registry = DeviceRegistry::new();
        let detect = DetectCounter::new();

        let entries = card_entries(&config, &registry, |p| detect.run(p));

        assert!(!entries[0].missing);
        assert_eq!(entries[0].input, None);
        assert_eq!(detect.calls(), 0);
    }
}
