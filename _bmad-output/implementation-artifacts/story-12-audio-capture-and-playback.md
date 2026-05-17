---
title: 'Audio Capture & Low-Latency Playback from Capture Cards'
type: 'feature'
created: '2026-05-13'
status: 'todo'
baseline_commit: ''
context: []
---

## Problem Statement

Capture cards (Elgato HD60 X, MacroSilicon USB3) pass through both video AND audio from the source device. Currently, only video is captured and displayed. Audio needs to be captured from the capture cards and played back through the system's default audio output device with minimal latency.

## Requirements

- Capture audio stream from each capture card (per-device)
- Play back to the default audio output device
- **No A/V sync required** — audio can run independently of video timing
- **Low latency target**: ≤ 20ms end-to-end (capture → playback)
- Audio should be optional per-device (config-driven enable/disable)
- No regression to existing video-only capture

## Technical Investigation Plan

### Step 1: Identify audio capabilities of capture cards

**Actions:**
1. Use `arecord -L` and `pactl list sources` to enumerate available audio capture devices on the system
2. Check if capture cards expose audio as separate V4L2 devices (e.g., `/dev/video1` for audio) or as ALSA devices (e.g., `hw:3,0`)
3. Use `v4l2-ctl --list-devices` to see if audio nodes are listed alongside video nodes
4. Use `aplay -L` to identify playback devices

**Expected findings:**
- Elgato HD60 X typically exposes audio as a separate ALSA device (e.g., `plughw:3,0`)
- MacroSilicon USB3 cards may expose audio via UAC (USB Audio Class) as an ALSA device
- Some cards embed audio in the video stream (requires demuxing)

### Step 2: Choose audio capture library

**Options:**
1. **CPAL** (https://github.com/RustAudio/cpal) — cross-platform Rust audio library, supports both capture and playback
   - Pros: Rust-native, clean API, supports ALSA/PipeWire via PortAudio backend
   - Cons: May add PortAudio dependency; latency tuning needed
   
2. **alsa-rs** (https://github.com/RustAudio/alsa-rs) — direct ALSA bindings
   - Pros: Lower level, potentially lower latency, no PortAudio dependency
   - Cons: ALSA-only (no PulseAudio/PipeWire support), more manual setup

3. **PortAudio via cpal** with custom buffer size tuning
   - Pros: Well-tested for low-latency audio on Linux
   - Cons: Extra dependency layer

**Recommendation**: Start with CPAL — it supports both capture and playback, has good Linux ALSA support, and is actively maintained. If latency proves insufficient, drop to raw ALSA.

### Step 3: Design the audio pipeline

```
┌─────────────┐     ┌──────────────┐     ┌─────────────────┐
│ Capture Card │────▶│ Audio Capture│────▶│ Audio Playback   │
│ (per device) │     │ (CPAL stream)│     │ (CPAL stream)    │
└─────────────┘     └──────────────┘     └─────────────────┘
                      raw PCM              to default output
                      (16-bit, 48kHz)      device
```

**Design decisions:**
- One audio capture stream per active capture card (not per configured device — only devices with audio enabled)
- Capture → direct ring buffer → playback (no processing/resampling unless needed)
- If capture format ≠ playback format, minimal resampling in the callback
- Audio thread runs independently of video pipeline (no shared locks)

### Step 4: Configuration schema

Add to `config.yaml`:

```yaml
audio:
  enabled: true                    # Global audio toggle
  output_device: null              # null = default system device
  capture:
    latency_ms: 10                 # Target capture latency (buffer size)
    sample_rate: 48000             # Target sample rate
    channels: 2                    # Stereo
```

Per-device override:
```yaml
devices:
  - name: "Elgato HD60 X"
    by_id: "/dev/v4l/by-id/..."
    audio_enabled: true            # Enable audio for this device
    audio_input_device: "hw:3,0"   # ALSA device name (optional — auto-detected if omitted)
```

### Step 5: Implementation

**New module**: `core_pipeline/src/audio.rs` or new crate `audio_pipeline/`

**Core types:**
- `AudioCaptureStream` — CPAL input stream for a capture card
- `AudioPlaybackStream` — CPAL output stream to default device (shared across all cards)
- `AudioRouter` — routes captured audio from active device → playback stream
- Ring buffer for zero-copy transfer between capture and playback callbacks

**Key implementation details:**
- Capture callback: reads PCM samples → writes to ring buffer → non-blocking
- Playback callback: reads from ring buffer → if empty, outputs silence (prevents underrun)
- Ring buffer size tuned for target latency (e.g., 10ms = 960 samples @ 48kHz stereo)
- Handle device disconnection gracefully: stop capture stream, output silence on playback

## Acceptance Criteria

- [ ] Audio is captured from capture cards that expose audio (Elgato HD60 X verified)
- [ ] Audio plays back through the default system output device
- [ ] End-to-end latency ≤ 20ms (measured with audio loopback test)
- [ ] Audio can be enabled/disabled per-device via config
- [ ] No audio when `audio_enabled: false` or no audio device detected
- [ ] Graceful handling of capture card disconnect (no crashes, no stuck audio)
- [ ] Works on Linux (ALSA and/or PipeWire backends)
- [ ] No regression to video-only capture paths
- [ ] Audio module is optional — project builds and runs without it if CPAL can't initialize

## Implementation Notes

**Files likely involved:**
- New: `core_pipeline/src/audio.rs` (or new `audio_pipeline/` crate)
- Modified: `core_pipeline/src/lib.rs` — integrate audio pipeline into capture flow
- Modified: `core_pipeline/src/config.rs` — add audio config schema
- Modified: `device_manager/src/config.rs` — per-device audio settings
- Modified: `sample_config.yaml` — add audio configuration examples

**Dependencies to add (conditional):**
```toml
[dependencies]
cpal = { version = "0.15", optional = true }

[features]
audio = ["dep:cpal"]
```

Or make it a separate crate in the workspace that's optionally included.

**Testing approach:**
- Loopback test: HDMI source → capture card → Project X → speakers/headphones
- Measure latency with a clap-test method (record system output, measure delay)
- Stress test: run for 4+ hours to check for buffer underruns/overruns
