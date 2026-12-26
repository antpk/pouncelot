//! Start-up step: the sound pipeline for the capture cards.

use std::sync::{Arc, Mutex};

use core_pipeline::audio::AudioPipeline;
use device_manager::{AppConfig, DeviceRegistry};
use log::{info, warn};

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

        let is_audio_enabled = config.audio_enabled_for(device);

        if !is_audio_enabled {
            log::debug!(
                "Audio disabled for device '{}' (audio.enabled={}, audio_enabled={:?}, per_device={:?})",
                device.name,
                config.audio.enabled,
                device.audio_enabled,
                config.audio.per_device.get(&device.name).map(|s| s.audio_enabled),
            );
            continue;
        }

        // Resolve audio_input_device: explicit config > auto-detect > None
        let input_dev = match device.audio_input_device.clone() {
            Some(dev) => Some(dev),
            None => {
                if let Some(mapping) = registry.resolve(&device.name) {
                    let detect_path = mapping.video_node.as_deref()
                        .or_else(|| Some(mapping.by_id_path.as_str()));

                    if let Some(path) = detect_path {
                        match core_pipeline::audio::auto_detect_alsa_device(path) {
                            Some(alsa_dev) => {
                                info!(
                                    "Auto-detected ALSA device for '{}': {} (via {})",
                                    device.name, alsa_dev, path
                                );
                                Some(alsa_dev)
                            }
                            None => {
                                log::debug!(
                                    "Could not auto-detect ALSA device for '{}' (path: {})",
                                    device.name, path
                                );
                                None
                            }
                        }
                    } else {
                        None
                    }
                } else {
                    None
                }
            }
        };

        audio_config.per_device.insert(
            device.name.clone(),
            core_pipeline::audio::DeviceAudioConfig {
                audio_enabled: Some(is_audio_enabled),
                audio_input_device: input_dev,
                sample_rate: None,
            },
        );
    }

    let mut pipeline = core_pipeline::audio::AudioPipeline::new(audio_config);

    // Register capture streams for all enabled devices (they start lazily).
    // Use the same precedence gate as the config loop above (global switch,
    // device-level setting, then the per-device map), so a device skipped
    // there is skipped here too.
    for device in &config.devices {
        // Network feeds (GameStream, VNC and SPICE) were skipped in the
        // mapping loop above; their stream audio is registered at runtime
        // by the capture thread.
        if !device.caps().local_device {
            continue;
        }
        if !config.audio_enabled_for(device) {
            continue;
        }

        if let Err(e) = pipeline.add_capture(&device.name, None) {
            warn!("Failed to register audio capture for '{}': {}", device.name, e);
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
