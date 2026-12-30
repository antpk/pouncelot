use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use crate::output_watch::{OutputWatch, RetryPause};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use log::{debug, error, info, warn};
use serde::{Deserialize, Serialize};

use crate::sound_convert::{
    choose_format, FromPlayer, Offer, PLAYER_CHANNELS, PLAYER_RATE, SampleKind, SoundFormat,
    ToPlayer,
};
use crate::sound_lookup::{usb_sound_card, UsbSound};

/// Every PCM sample format cpal can name, as one match (rows F10,
/// F11): the player and the capture stream build from it, so a format
/// cpal names later is handled here and nowhere else. `$fmt` is the
/// device's format; `$S` is the name the body uses for the Rust type
/// that carries it; `$body` runs in every arm; the last arm (`$other`)
/// takes whatever cpal may name later — DSD is not PCM and never gets
/// an arm. The expansion is a `match` expression, so the call stands
/// in expression position; the coverage test ties it to every format
/// choose_format can choose.
macro_rules! with_pcm_type {
    ($fmt:expr, $S:ident => $body:expr, $other:ident => $else:expr) => {
        match $fmt {
            cpal::SampleFormat::I8 => { type $S = i8; $body }
            cpal::SampleFormat::I16 => { type $S = i16; $body }
            cpal::SampleFormat::I24 => { type $S = cpal::I24; $body }
            cpal::SampleFormat::I32 => { type $S = i32; $body }
            cpal::SampleFormat::I64 => { type $S = i64; $body }
            cpal::SampleFormat::U8 => { type $S = u8; $body }
            cpal::SampleFormat::U16 => { type $S = u16; $body }
            cpal::SampleFormat::U24 => { type $S = cpal::U24; $body }
            cpal::SampleFormat::U32 => { type $S = u32; $body }
            cpal::SampleFormat::U64 => { type $S = u64; $body }
            cpal::SampleFormat::F32 => { type $S = f32; $body }
            cpal::SampleFormat::F64 => { type $S = f64; $body }
            $other => $else,
        }
    };
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioConfig {
    #[serde(default = "default_audio_enabled")]
    pub enabled: bool,
    #[serde(default = "default_sample_rate")]
    pub sample_rate: u32,
    #[serde(default = "default_channels")]
    pub channels: u16,
    #[serde(default = "default_capture_latency_ms")]
    pub capture_latency_ms: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_device: Option<String>,
    #[serde(default)]
    pub per_device: std::collections::HashMap<String, DeviceAudioConfig>,
}

impl Default for AudioConfig {
    fn default() -> Self {
        Self {
            enabled: default_audio_enabled(),
            sample_rate: default_sample_rate(),
            channels: default_channels(),
            capture_latency_ms: default_capture_latency_ms(),
            output_device: None,
            per_device: std::collections::HashMap::new(),
        }
    }
}

fn default_audio_enabled() -> bool { true }
fn default_sample_rate() -> u32 { 48_000 }
fn default_channels() -> u16 { 2 }
fn default_capture_latency_ms() -> u32 { 20 }

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DeviceAudioConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_input_device: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sample_rate: Option<u32>,
}

impl Default for DeviceAudioConfig {
    fn default() -> Self {
        Self {
            audio_enabled: None,
            audio_input_device: None,
            sample_rate: None,
        }
    }
}

/// Internal state protected by a single lock for simplicity.
pub struct RingBufferInner {
    buffer: Vec<i16>,
    read_pos: usize,
    write_pos: usize,
    /// True when the buffer is full (write_pos == read_pos but data exists).
    full: bool,
}

pub struct RingBuffer {
    inner: Mutex<RingBufferInner>,
    capacity: usize,
}

impl RingBuffer {
    /// Lock the inner state, recovering from mutex poison (logs and recovers).
    /// On recovery, resets indices to discard any in-flight data that may be
    /// corrupted by the panic that caused the poison.
    #[inline]
    fn lock_safe(&self) -> std::sync::MutexGuard<'_, RingBufferInner> {
        match self.inner.lock() {
            Ok(g) => g,
            Err(poisoned) => {
                warn!("[ring-buffer] mutex poisoned — recovering (discard in-flight data)");
                let mut g = poisoned.into_inner();
                // Discard any unwritten/partially-written data to prevent
                // stale index corruption from propagating into audio output.
                g.read_pos = g.write_pos;
                g.full = false;
                g
            }
        }
    }

    pub fn new(capacity: usize) -> Self {
        // Enforce minimum capacity to prevent panic on zero-capacity (e.g., latency_ms=0).
        // Sound is written as whole stereo frames (left, right): an even
        // capacity keeps the number of dropped samples on overflow even, so
        // left and right never swap.
        let capacity = capacity.max(64);
        let capacity = capacity + (capacity % 2);
        Self {
            inner: Mutex::new(RingBufferInner {
                buffer: vec![0i16; capacity],
                read_pos: 0,
                write_pos: 0,
                full: false,
            }),
            capacity,
        }
    }

    /// Copy `src` into `buffer` starting at `pos`, wrapping around the end.
    /// At most two block copies, no allocation — the audio callbacks must not
    /// allocate.
    fn copy_block(buffer: &mut [i16], pos: usize, src: &[i16]) {
        let first = src.len().min(buffer.len() - pos);
        buffer[pos..pos + first].copy_from_slice(&src[..first]);
        if first < src.len() {
            buffer[..src.len() - first].copy_from_slice(&src[first..]);
        }
    }

    pub fn write(&self, samples: &[i16]) -> usize {
        let n = samples.len();
        if n == 0 {
            return 0;
        }
        let mut inner = self.lock_safe();
        let avail = Self::calc_avail(inner.read_pos, inner.write_pos, self.capacity, inner.full);
        let free = self.capacity - avail;

        if n >= self.capacity {
            // More samples than the ring can hold: keep only the newest ones.
            let tail = &samples[n - self.capacity..];
            let wp = inner.write_pos;
            Self::copy_block(&mut inner.buffer, wp, tail);
            inner.read_pos = wp;
            inner.full = true;
        } else {
            // Drop the oldest samples the write would otherwise overwrite.
            let drop = n.saturating_sub(free);
            if drop > 0 {
                inner.read_pos = (inner.read_pos + drop) % self.capacity;
            }
            let wp = inner.write_pos;
            Self::copy_block(&mut inner.buffer, wp, samples);
            inner.write_pos = (wp + n) % self.capacity;
            inner.full = inner.write_pos == inner.read_pos;
        }

        // The return value stays as before: all samples given.
        n
    }

    pub fn read(&self, output: &mut [i16]) -> usize {
        let mut inner = self.lock_safe();
        let avail = Self::calc_avail(inner.read_pos, inner.write_pos, self.capacity, inner.full);

        if avail == 0 {
            output.fill(0);
            return output.len();
        }

        let n = avail.min(output.len());
        let rp = inner.read_pos;
        let first = n.min(self.capacity - rp);
        output[..first].copy_from_slice(&inner.buffer[rp..rp + first]);
        if first < n {
            output[first..n].copy_from_slice(&inner.buffer[..n - first]);
        }
        // The rest of the output is silence, not whatever was in it before.
        output[n..].fill(0);

        inner.read_pos = (rp + n) % self.capacity;
        // A read that took at least one sample frees space: `full` must not
        // survive it, or `available()` would claim the ring is full, old
        // sound would play again, and the next write would drop a sample it
        // need not drop.
        if n > 0 {
            inner.full = false;
        }
        n
    }

    /// Empty the ring: it holds nothing afterwards, `available()` is 0, and
    /// the next read gives silence. Used when a source is switched away.
    pub fn clear(&self) {
        let mut inner = self.lock_safe();
        inner.read_pos = 0;
        inner.write_pos = 0;
        inner.full = false;
    }

    pub fn available(&self) -> usize {
        let inner = self.lock_safe();
        Self::calc_avail(inner.read_pos, inner.write_pos, self.capacity, inner.full)
    }

    pub fn free_space(&self) -> usize {
        let inner = self.lock_safe();
        self.capacity - Self::calc_avail(inner.read_pos, inner.write_pos, self.capacity, inner.full)
    }

    #[inline]
    fn calc_avail(read: usize, write: usize, capacity: usize, full: bool) -> usize {
        if full {
            capacity
        } else if write >= read {
            write - read
        } else {
            capacity - read + write
        }
    }


}

// ============================================================
// ALSA Audio Device Auto-Detection (Story 10.2)
// ============================================================

/// Extract USB bus/device info from a V4L2 video node path.
fn extract_usb_id_from_video_path(video_path: &str) -> Option<String> {
    if let Some(start) = video_path.find("usb-") {
        let rest = &video_path[start..];
        if let Some(end) = rest.find('/') {
            return Some(rest[..end].to_string());
        }
        return Some(rest.to_string());
    }
    None
}

/// Get the USB bus topology string from a V4L2 video device's sysfs entry.
fn get_usb_topology(video_path: &str) -> Option<String> {
    if let Ok(target) = std::fs::read_link(video_path) {
        if let Some(target_str) = target.to_str() {
            return extract_usb_id_from_video_path(target_str);
        }
    }
    let parts: Vec<&str> = video_path.split('/').collect();
    if parts.len() >= 5 && parts[parts.len() - 2] == "video" {
        if let Some(video_num) = parts[parts.len() - 1].strip_prefix("video") {
            if let Ok(video_num) = video_num.parse::<u32>() {
                let uevent_path = format!(
                    "/sys/class/video4linux/video{}/device/uevent",
                    video_num
                );
                if let Ok(content) = std::fs::read_to_string(&uevent_path) {
                    for line in content.lines() {
                        if line.starts_with("ID_BUS=") {
                            return Some(line.trim_start_matches("ID_BUS=").to_string());
                        }
                        if line.starts_with("ID_MODEL=") {
                            let model = line.trim_start_matches("ID_MODEL=");
                            return Some(format!("usb-{}", model.replace(' ', "_")));
                        }
                    }
                }
            }
        }
    }
    None
}

/// Enumerate ALSA capture devices and return a list of (card_name, card_index, device_index).
fn enumerate_alsa_devices() -> Vec<(String, i32, i32)> {
    let mut devices = Vec::new();

    if let Ok(content) = std::fs::read_to_string("/proc/asound/cards") {
        for line in content.lines() {
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() >= 3 {
                if let Ok(card_idx) = parts[0].trim().parse::<i32>() {
                    let card_name = if line.contains('[') && line.contains(']') {
                        line.split('[').nth(1)
                            .and_then(|s| s.split(']').next())
                            .unwrap_or("unknown")
                            .trim()
                            .to_string()
                    } else {
                        parts[2..].join(" ")
                    };
                    devices.push((card_name, card_idx, 0));
                }
            }
        }
    }

    if let Ok(entries) = std::fs::read_dir("/proc/asound/") {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                let card_name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
                if let Ok(pcm_entries) = std::fs::read_dir(path.join("pcm")) {
                    for pcm_entry in pcm_entries.flatten() {
                        if let Some(pcm_str) = pcm_entry.file_name().to_str() {
                            if pcm_str.ends_with('c') {
                                if let Some(idx_str) = pcm_str.strip_suffix('c') {
                                    if let Ok(subdev) = idx_str.parse::<i32>() {
                                        devices.push((card_name.to_string(), card_idx_from_name(card_name), subdev));
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    devices
}

fn card_idx_from_name(name: &str) -> i32 {
    if let Ok(idx) = name.parse::<i32>() {
        idx
    } else {
        name.chars().take_while(|c| c.is_ascii_digit())
            .collect::<String>()
            .parse::<i32>()
            .unwrap_or(0)
    }
}

/// Extract the USB serial number from a V4L2 by-id path.
fn extract_serial_from_by_id(path: &str) -> Option<String> {
    if let Some(video_dash) = path.find("-video-") {
        let before_video = &path[..video_dash];
        if let Some(last_underscore) = before_video.rfind('_') {
            let tail = &before_video[last_underscore + 1..];
            if tail.chars().all(|c| c.is_ascii_digit()) && !tail.is_empty() {
                return Some(tail.to_string());
            }
        }
    }
    None
}

/// Extract the USB vendor prefix from a by-id path.
fn extract_vendor_from_by_id(path: &str) -> Option<String> {
    if let Some(usb_start) = path.find("usb-") {
        let rest = &path[usb_start + 4..];
        if let Some(first_underscore) = rest.find('_') {
            return Some(rest[..first_underscore].to_string());
        }
    }
    None
}

/// Get the USB parent device path for a V4L2 video node from sysfs.
fn get_usb_parent_path(video_path: &str) -> Option<String> {
    let parts: Vec<&str> = video_path.split('/').collect();
    if let Some(last) = parts.last() {
        if let Some(video_num_str) = last.strip_prefix("video") {
            if let Ok(video_num) = video_num_str.parse::<u32>() {
                let sysfs_device = format!("/sys/class/video4linux/video{}/device", video_num);
                if let Ok(target) = std::fs::read_link(&sysfs_device) {
                    return Some(target.to_string_lossy().to_string());
                }
            }
        }
    }
    None
}

/// Get V4L2 device uevent info for USB bus topology matching.
fn get_video_uevent_info(video_path: &str) -> Option<(String, String, String)> {
    let parts: Vec<&str> = video_path.split('/').collect();
    if let Some(last) = parts.last() {
        if let Some(video_num_str) = last.strip_prefix("video") {
            if let Ok(video_num) = video_num_str.parse::<u32>() {
                let uevent_path = format!("/sys/class/video4linux/video{}/device/uevent", video_num);
                if let Ok(content) = std::fs::read_to_string(&uevent_path) {
                    let mut bus = String::new();
                    let mut devname = String::new();
                    let mut id_vendor = String::new();
                    let mut id_model = String::new();

                    for line in content.lines() {
                        if line.starts_with("BUS=") {
                            bus = line.trim_start_matches("BUS=").to_string();
                        } else if line.starts_with("DEVNAME=") {
                            devname = line.trim_start_matches("DEVNAME=").to_string();
                        } else if line.starts_with("ID_VENDOR=") {
                            id_vendor = line.trim_start_matches("ID_VENDOR=").to_lowercase();
                        } else if line.starts_with("ID_MODEL=") {
                            id_model = line.trim_start_matches("ID_MODEL=").to_lowercase();
                        }
                    }

                    return Some((bus, devname, format!("{}:{}", id_vendor, id_model)));
                }
            }
        }
    }
    None
}

/// Get ALSA card info for a given card index.
fn get_alsa_card_info(card_idx: i32) -> Option<(i32, String, String)> {
    let id_path = format!("/proc/asound/card{}/id", card_idx);
    if let Ok(card_id) = std::fs::read_to_string(&id_path) {
        let card_name = if let Ok(cards_content) = std::fs::read_to_string("/proc/asound/cards") {
            for line in cards_content.lines() {
                let parts: Vec<&str> = line.split_whitespace().collect();
                if parts.len() >= 3 {
                    if let Ok(idx) = parts[0].trim().parse::<i32>() {
                        if idx == card_idx {
                            if line.contains('[') && line.contains(']') {
                                return Some((
                                    card_idx,
                                    line.split('[').nth(1)
                                        .and_then(|s| s.split(']').next())
                                        .unwrap_or("unknown")
                                        .trim()
                                        .to_string(),
                                    card_id.trim().to_string(),
                                ));
                            }
                        }
                    }
                }
            }
            String::new()
        } else {
            String::new()
        };
        Some((card_idx, card_name, card_id.trim().to_string()))
    } else {
        None
    }
}

/// Enumerate all ALSA card indices that have an ID file.
fn enumerate_alsa_card_indices() -> Vec<i32> {
    let mut indices = Vec::new();
    if let Ok(content) = std::fs::read_to_string("/proc/asound/cards") {
        for line in content.lines() {
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() >= 3 {
                if let Ok(idx) = parts[0].trim().parse::<i32>() {
                    indices.push(idx);
                }
            }
        }
    }
    if let Ok(dirs) = std::fs::read_dir("/proc/asound/") {
        for dir in dirs.flatten() {
            let name_str = dir.file_name().to_string_lossy().into_owned();
            if let Ok(idx) = name_str.parse::<i32>() {
                if !indices.contains(&idx) {
                    indices.push(idx);
                }
            }
        }
    }
    indices.sort();
    indices
}

/// Find the ALSA capture device that corresponds to a given V4L2 video node.
/// Uses multiple matching strategies in order of reliability:
/// 1. Serial number match (most reliable for USB devices)
/// 2. Vendor name match against ALSA card ID file
/// 3. USB bus topology match via sysfs device tree
/// 4. Word-based matching against card name and ID file (original strategies)
/// 5. UEvent BUS= matching between V4L2 and ALSA devices
pub fn auto_detect_alsa_device(video_path: &str) -> Option<String> {
    debug!("Auto-detecting ALSA device for video path: {}", video_path);

    // Extract identifying information from the V4L2 path
    let usb_id = match get_usb_topology(video_path) {
        Some(id) => id,
        None => extract_usb_id_from_video_path(video_path)?.to_string(),
    };
    let usb_lower = usb_id.to_lowercase();

    // Extract serial and vendor from by-id path (most reliable identifiers)
    let serial = extract_serial_from_by_id(video_path);
    let vendor = extract_vendor_from_by_id(video_path);

    // Get V4L2 device uevent info for bus topology matching
    let v4l2_uevent = get_video_uevent_info(video_path);

    // Enumerate all ALSA cards with their full information
    let alsa_card_indices = enumerate_alsa_card_indices();
    let alsa_cards: Vec<(i32, String, String)> = alsa_card_indices
        .into_iter()
        .filter_map(|idx| get_alsa_card_info(idx))
        .collect();

    debug!("Found {} ALSA cards to check", alsa_cards.len());

    /// Helper: Format a CPAL-compatible ALSA device name from card info.
    /// E.g., (3, "X") -> "plughw:CARD=X,DEV=0"
    /// Card names from /proc/asound/cards may contain trailing spaces — always trim.
    fn to_cpal_name(_card_idx: i32, card_name: &str) -> String {
        let trimmed = card_name.trim();
        format!("plughw:CARD={},DEV=0", trimmed)
    }

    // Strategy 1: Serial number match (MOST RELIABLE for USB devices)
    if let Some(ref serial) = serial {
        debug!("Strategy 1: Trying serial match for '{}'", serial);
        for (card_idx, card_name, card_id) in &alsa_cards {
            let combined = format!("{} {}", card_name, card_id).to_lowercase();
            if combined.contains(&serial.to_lowercase()) {
                debug!("  -> Matched serial '{}' in card {} (id='{}')", serial, card_idx, card_id);
                return Some(to_cpal_name(*card_idx, card_name));
            }
        }
        // Also check /proc/asound/cardN/codec#* and other files
        for (card_idx, card_name, _) in &alsa_cards {
            let card_path = format!("/proc/asound/card{}", card_idx);
            if let Ok(entries) = std::fs::read_dir(&card_path) {
                for entry in entries.flatten() {
                    if let Ok(content) = std::fs::read_to_string(entry.path()) {
                        if content.contains(serial) {
                            debug!("  -> Matched serial '{}' in card {} files", serial, card_idx);
                            return Some(to_cpal_name(*card_idx, card_name));
                        }
                    }
                }
            }
        }
    }

    // Strategy 2: Vendor name match against ALSA card ID
    if let Some(ref vendor) = vendor {
        debug!("Strategy 2: Trying vendor match for '{}'", vendor);
        for (card_idx, card_name, card_id) in &alsa_cards {
            let combined = format!("{} {}", card_name, card_id).to_lowercase();
            if combined.contains(&vendor.to_lowercase()) {
                debug!("  -> Matched vendor '{}' in card {} (id='{}')", vendor, card_idx, card_id);
                return Some(to_cpal_name(*card_idx, card_name));
            }
        }
    }

    // Strategy 3: USB bus topology match via sysfs device tree
    if let Some((ref bus, _, ref id_vendor_model)) = v4l2_uevent {
        debug!("Strategy 3: Trying USB bus topology (bus='{}', vendor_model='{}')", bus, id_vendor_model);

        if let Some(ref usb_parent) = get_usb_parent_path(video_path) {
            debug!("  V4L2 USB parent: {}", usb_parent);

            for (card_idx, card_name, _) in &alsa_cards {
                let card_sysfs = format!("/sys/class/sound/card{}/device", card_idx);
                if let Ok(target) = std::fs::read_link(&card_sysfs) {
                    let card_parent = target.to_string_lossy().to_string();
                    if card_parent.contains(bus.as_str()) || usb_parent.contains(card_parent.as_str()) {
                        debug!("  -> Matched USB parent for card {}", card_idx);
                        return Some(to_cpal_name(*card_idx, card_name));
                    }
                }
            }
        }

        // Also try matching by vendor:model from uevent
        if !id_vendor_model.is_empty() && id_vendor_model != ":" {
            for (card_idx, card_name, card_id) in &alsa_cards {
                let card_id_lower = card_id.to_lowercase();
                let uevent_vendor = id_vendor_model.split(':').next().unwrap_or("");
                if !uevent_vendor.is_empty() && card_id_lower.contains(uevent_vendor) {
                    debug!("  -> Matched uevent vendor '{}' in card {} id='{}'", uevent_vendor, card_idx, card_id);
                    return Some(to_cpal_name(*card_idx, card_name));
                }
            }
        }
    }

    // Strategy 4: Word-based matching (original strategies, kept as fallback)
    debug!("Strategy 4: Trying word-based matching for '{}'", usb_id);

    let usb_words: Vec<&str> = usb_lower.split('_').collect();
    for (card_name, _card_idx, device_idx) in &enumerate_alsa_devices() {
        let card_lower = card_name.to_lowercase();
        for word in &usb_words {
            if word.len() > 3 && card_lower.contains(word) {
                debug!("  -> Matched word '{}' in card name '{}'", word, card_name);
                return Some(format!("plughw:CARD={},DEV={}", card_name, device_idx));
            }
        }
    }

    // 4b: Match USB ID words against ALSA card ID file
    if let Ok(card_dirs) = std::fs::read_dir("/proc/asound/") {
        for card_dir in card_dirs.flatten() {
            let card_name_str = card_dir.file_name().to_string_lossy().to_string();
            let id_path = card_dir.path().join("id");
            if let Ok(card_id) = std::fs::read_to_string(&id_path) {
                let card_id_lower = card_id.trim().to_lowercase();
                for word in &usb_words {
                    if word.len() > 3 && card_id_lower.contains(word) {
                        if let Ok(idx) = card_name_str.parse::<i32>() {
                            debug!("  -> Matched word '{}' in card ID file '{}'", word, card_id);
                            return Some(format!("plughw:CARD={},DEV=0", idx));
                        }
                    }
                }
            }
        }
    }

    // Strategy 5: UEvent BUS= matching between V4L2 and ALSA devices
    if let Some((ref bus, _, _)) = v4l2_uevent {
        debug!("Strategy 5: Trying uevent BUS= match for '{}'", bus);
        if !bus.is_empty() && bus != "usb" {
            if let Ok(asound_dirs) = std::fs::read_dir("/proc/asound/") {
                for asound_dir in asound_dirs.flatten() {
                    let card_name_str = asound_dir.file_name().to_string_lossy().to_string();
                    let dev_uevent = asound_dir.path().join("device/driver/uevent");
                    if let Ok(card_uevent) = std::fs::read_to_string(&dev_uevent) {
                        for line in card_uevent.lines() {
                            if line.starts_with("BUS=") {
                                let card_bus = line.trim_start_matches("BUS=");
                                if bus == card_bus {
                                    if let Ok(idx) = card_name_str.parse::<i32>() {
                                        debug!("  -> Matched BUS= '{}'", bus);
                                        return Some(format!("plughw:CARD={},DEV=0", idx));
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // Strategy 6: Last resort — match by USB serial from by-id path
    if let Some(ref serial) = serial {
        debug!("Strategy 6: Trying last-resort serial match for '{}'", serial);
        if let Ok(card_dirs) = std::fs::read_dir("/proc/asound/") {
            for card_dir in card_dirs.flatten() {
                let card_name_str = card_dir.file_name().to_string_lossy().to_string();
                if let Ok(idx) = card_name_str.parse::<i32>() {
                    let card_path = card_dir.path();
                    if let Ok(entries) = std::fs::read_dir(&card_path) {
                        for entry in entries.flatten() {
                            if let Ok(content) = std::fs::read_to_string(entry.path()) {
                                if content.contains(serial) {
                                    debug!("  -> Matched serial '{}' in card {} files", serial, idx);
                                    return Some(format!("plughw:CARD={},DEV=0", idx));
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    debug!("No ALSA device matched for video path: {}", video_path);
    None
}

/// Parse an ALSA device name like "plughw:3,0" or "hw:CARD=X,DEV=0" and extract
/// the card index (as integer) and card name (as string). Returns (card_idx, card_name).
fn parse_alsa_device_name(name: &str) -> Option<(i32, String)> {
    // Format: plughw:CARDINDEX,DEV or hw:CARD=NAME,DEV
    if let Some(comma_pos) = name.find(',') {
        let prefix = &name[..comma_pos];
        // Try CARD=NAME format first (e.g., "plughw:CARD=X")
        if let Some(eq_pos) = prefix.find('=') {
            let card_name = prefix[eq_pos + 1..].to_string();
            return Some((-1, card_name));
        }
        // Try integer card index after colon (e.g., "plughw:3")
        if let Some(colon_pos) = prefix.find(':') {
            if let Ok(idx) = prefix[colon_pos + 1..].trim().parse::<i32>() {
                return Some((idx, String::new()));
            }
        }
        // Fallback: try parsing the whole prefix as an integer
        if let Ok(idx) = prefix.trim().parse::<i32>() {
            return Some((idx, String::new()));
        }
    }
    None
}

/// Get the ALSA card name for a given card index by reading /proc/asound/cards.
fn get_card_name_for_index(idx: i32) -> Option<String> {
    if let Ok(content) = std::fs::read_to_string("/proc/asound/cards") {
        for line in content.lines() {
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() >= 3 {
                if let Ok(card_idx) = parts[0].trim().parse::<i32>() {
                    if card_idx == idx {
                        if line.contains('[') && line.contains(']') {
                            return Some(
                                line.split('[').nth(1)
                                    .and_then(|s| s.split(']').next())
                                    .unwrap_or("unknown")
                                    .trim()
                                    .to_string(),
                            );
                        }
                    }
                }
            }
        }
    }
    None
}

/// One input device of the host as plain data, so the start search can
/// be tested without a sound device (plan T9 row N3).
struct StartDeviceInfo {
    /// The ALSA id; empty when it cannot be read.
    id: String,
    /// The description as text; None when the description cannot be read.
    description: Option<String>,
    /// The description's name; None when the description cannot be read.
    description_name: Option<String>,
}

/// The plain data of one cpal input device, for [`find_start_device`].
fn start_device_info(device: &cpal::Device) -> StartDeviceInfo {
    StartDeviceInfo {
        id: device.id().map(|id| id.id().to_string()).unwrap_or_default(),
        description: device.description().map(|desc| desc.to_string()).ok(),
        description_name: device
            .description()
            .map(|desc| desc.name().to_string())
            .ok(),
    }
}

/// The start search on plain data (plan T9 row N3): the index of the
/// input device to open for `wanted`, or None — the card stays silent
/// rather than open another input, which may be the user's microphone.
///
/// The looser search runs exactly as the old [`find_device_by_name`]
/// did — both passes, same order — but for a DETECTED name (not set by
/// hand) only devices of the same card count ([`alsa_ids_same_card`]);
/// a name set by hand keeps today's search unchanged, because the user
/// may name any device on purpose. A device whose description cannot be
/// read is skipped by the looser search; it can still match by id in
/// the exact search ([`alsa_device_matches`]). An empty or blank wanted
/// name finds nothing — today `contains("")` would match the first
/// device.
///
/// `card_name_for_index` maps a card index to its ALSA card name (in
/// production [`get_card_name_for_index`]; tests pass a fake).
fn find_start_device(
    devices: &[StartDeviceInfo],
    wanted: &str,
    by_hand: bool,
    card_name_for_index: impl Fn(i32) -> Option<String>,
) -> Option<usize> {
    let wanted = wanted.trim();
    if wanted.is_empty() {
        return None;
    }

    // The looser search, pass 1: a substring match on the description,
    // as today. For a detected name only devices of the same card count.
    for (index, device) in devices.iter().enumerate() {
        let Some(description) = device.description.as_deref() else {
            continue;
        };
        if !by_hand && !alsa_ids_same_card(&device.id, wanted, &card_name_for_index) {
            continue;
        }
        if description.contains(wanted) || wanted.contains(description) {
            return Some(index);
        }
    }

    // The looser search, pass 2: the wanted name parsed as an ALSA name,
    // matched by card index or card name in the description, as today.
    if let Some((card_idx, card_name)) = parse_alsa_device_name(wanted) {
        for (index, device) in devices.iter().enumerate() {
            let Some(description) = device.description.as_deref() else {
                continue;
            };
            if !by_hand && !alsa_ids_same_card(&device.id, wanted, &card_name_for_index) {
                continue;
            }
            // Match by integer card index (e.g., plughw:3,0 -> match "CARD=X" where X is card 3's name)
            if card_idx >= 0 {
                if let Some(expected_name) = card_name_for_index(card_idx) {
                    if description.contains(&expected_name)
                        || description.contains(&card_idx.to_string())
                    {
                        return Some(index);
                    }
                }
                // Also match the raw card number in the device name
                if description.contains(&card_idx.to_string()) {
                    return Some(index);
                }
            }
            // Match by ALSA card name (e.g., CARD=X)
            if !card_name.is_empty() && description.contains(&card_name) {
                return Some(index);
            }
        }
    }

    // The exact search: the id (or the description's name) equals the
    // wanted name exactly — no substring, no default input.
    devices.iter().position(|device| {
        alsa_device_matches(
            &device.id,
            device.description_name.as_deref().unwrap_or(""),
            wanted,
            &card_name_for_index,
        )
    })
}

/// Find the input device to open for `name` at start (plan T9 row N3):
/// the thin part that reads the device list once and hands it to
/// [`find_start_device`]. `by_hand` tells whether the name was set by
/// hand — the capture knows this from its by-hand name.
fn find_device_by_name(
    host: &cpal::Host,
    name: &str,
    by_hand: bool,
) -> Result<cpal::Device, AudioError> {
    let devices: Vec<cpal::Device> = host
        .input_devices()
        .map_err(|e| {
            AudioError::NoCaptureDevice(format!("Failed to enumerate input devices: {}", e))
        })?
        .collect();

    let infos: Vec<StartDeviceInfo> = devices.iter().map(start_device_info).collect();

    let index = match find_start_device(&infos, name, by_hand, get_card_name_for_index) {
        Some(index) => index,
        None => {
            return Err(AudioError::NoCaptureDevice(format!("Device '{}' not found", name)))
        }
    };

    // The index came from this same list, so the device is there.
    devices
        .into_iter()
        .nth(index)
        .ok_or_else(|| AudioError::NoCaptureDevice(format!("Device '{}' not found", name)))
}

/// The card part of an ALSA device id: the text after `CARD=` up to `,`
/// or the end of the id (`sysdefault:CARD=HID` has no comma), else the
/// number right after `:` (`hw:3,0`). An id without a card (`default`,
/// `pulse`, an empty `CARD=`) gives None.
fn alsa_card_text(device_id: &str) -> Option<&str> {
    if let Some((_, rest)) = device_id.split_once("CARD=") {
        let card = rest.split(',').next().unwrap_or("");
        return (!card.is_empty()).then_some(card);
    }
    // No CARD=: the number right after ":" is the card.
    let after_colon = device_id.split_once(':').map(|(_, rest)| rest)?;
    let end = after_colon
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(after_colon.len());
    let card = &after_colon[..end];
    (!card.is_empty()).then_some(card)
}

/// The card id a card number names, when `card_name_for_index` knows the
/// number. A text that is not a number, and an unknown number, give None.
fn number_to_card_id(
    text: &str,
    card_name_for_index: &impl Fn(i32) -> Option<String>,
) -> Option<String> {
    let idx = text.parse::<i32>().ok()?;
    card_name_for_index(idx)
}

/// Whether two ALSA device ids name the same card: their card texts are
/// equal, or one is a card number that `card_name_for_index` turns into
/// the other's card id. An id without a card is never the same card as
/// one with a card, and an unknown number confirms nothing.
fn alsa_ids_same_card(
    a: &str,
    b: &str,
    card_name_for_index: impl Fn(i32) -> Option<String>,
) -> bool {
    let (Some(card_a), Some(card_b)) = (alsa_card_text(a), alsa_card_text(b)) else {
        return false;
    };
    if card_a == card_b {
        return true;
    }
    // One side may name the card by number: turn the number into the
    // card's id and compare again.
    number_to_card_id(card_a, &card_name_for_index).as_deref() == Some(card_b)
        || number_to_card_id(card_b, &card_name_for_index).as_deref() == Some(card_a)
}

/// The device number of an ALSA id: the text after the first `,` with
/// `DEV=` taken off; a missing device number means 0.
fn alsa_dev_number(device_id: &str) -> &str {
    let dev = device_id.split(',').nth(1).unwrap_or("0").trim();
    dev.strip_prefix("DEV=").unwrap_or(dev)
}

/// Decide whether the device with ALSA id `device_id` and description name
/// `description_name` is the capture card the user named as `wanted`.
///
/// Strict by design — a restart must never open the wrong device (e.g. the
/// microphone that happens to be the default input) — so there are no
/// substring matches at all:
/// - the device's ALSA id equals `wanted` exactly;
/// - both are ALSA names with a card ([`alsa_card_text`]): the same plugin
///   prefix before `:`, the same device number (a missing one means 0)
///   and the same card. The numbered and the named form of a card count
///   as the same device ([`alsa_ids_same_card`]), so a card that newer
///   ALSA lists only as "plughw:CARD=0,DEV=0" matches the stored
///   "plughw:CARD=HID,DEV=0"; a card number that `card_name_for_index`
///   does not know matches nothing unless the ids are equal;
/// - `wanted` is not an ALSA name at all and equals the description's name
///   (`DeviceDescription::name()`) exactly.
///
/// An empty `wanted` never matches. `card_name_for_index` maps a card index
/// to its ALSA card name (in production [`get_card_name_for_index`]; tests
/// pass a fake).
fn alsa_device_matches(
    device_id: &str,
    description_name: &str,
    wanted: &str,
    card_name_for_index: impl Fn(i32) -> Option<String>,
) -> bool {
    if wanted.is_empty() {
        return false;
    }

    // Exact id match: covers any exact pcm name, e.g. "plughw:CARD=UVC,DEV=0".
    if device_id == wanted {
        return true;
    }

    // Both are ALSA names with a card: the sub-device (the plugin prefix
    // and the device number) stays the one that was asked for, and the
    // card is the same device in its numbered or named form.
    if alsa_card_text(device_id).is_some() && alsa_card_text(wanted).is_some() {
        let same_prefix = device_id.split(':').next().unwrap_or("")
            == wanted.split(':').next().unwrap_or("");
        let same_dev = alsa_dev_number(device_id) == alsa_dev_number(wanted);
        return same_prefix
            && same_dev
            && alsa_ids_same_card(device_id, wanted, card_name_for_index);
    }

    // Not an ALSA name with a card: only an exact match on the
    // description's name.
    description_name == wanted
}

/// Whether the card `wanted` names is listed in the text of
/// `/proc/asound/cards`. The number of a card line and its trimmed id in
/// brackets count; the matches are exact, so card 1 does not match card
/// 10 and the id "HID" does not match the id "HID2".
///
/// A name that is not in ALSA form cannot be checked here — it counts as
/// "maybe there" and the device search goes on. An empty text lists no
/// card, so an ALSA name is not listed in it.
fn alsa_card_is_listed(cards_text: &str, wanted: &str) -> bool {
    let Some(card) = alsa_card_text(wanted) else {
        return true;
    };
    // A numeric card reference ("plughw:3,0", "plughw:CARD=3,DEV=0") names
    // the card by number; a named one ("sysdefault:CARD=HID") by id.
    match card.parse::<i32>() {
        Ok(number) => cards_text
            .lines()
            .any(|line| cards_line_number(line) == Some(number)),
        Err(_) => cards_text.lines().any(|line| cards_line_id(line) == Some(card)),
    }
}

/// The card number a `/proc/asound/cards` line starts with, when the line
/// is one of the kernel's card lines (" 0 [HID            ]: USB-Audio -
/// USB Audio"). The whole first word must be the number, so card 1 does
/// not match card 10.
fn cards_line_number(line: &str) -> Option<i32> {
    line.split_whitespace().next()?.parse::<i32>().ok()
}

/// The trimmed id in brackets of a `/proc/asound/cards` line, when the
/// line has one (" 0 [HID            ]: USB-Audio - USB Audio" → "HID").
fn cards_line_id(line: &str) -> Option<&str> {
    let start = line.find('[')? + 1;
    let end = line[start..].find(']')? + start;
    let id = line[start..end].trim();
    (!id.is_empty()).then_some(id)
}

/// The name a restart searches for, first match wins (plan T9 row N4):
///
/// 1. the input name the user set by hand;
/// 2. the sound card on the same USB device as the video node
///    ([`UsbSound::Name`]);
/// 3. the name stored when the card was detected at start-up;
/// 4. only for a video node that is not on USB, the old detection
///    ([`auto_detect_alsa_device`]).
///
/// `None` means nothing was found: the restart fails — it never falls
/// back to another input, which may be the user's microphone. The closures
/// run only when they are needed. A name from the USB lookup or the old
/// detection is not stored in the capture: it is looked up again next
/// time, because the card numbers can change between plugs.
fn restart_input_name(
    by_hand: Option<&str>,
    stored: Option<&str>,
    usb: impl FnOnce() -> UsbSound,
    detect: impl FnOnce() -> Option<String>,
) -> Option<String> {
    if let Some(name) = by_hand {
        return Some(name.to_string());
    }
    match usb() {
        // Step 2: the sound card on the same USB device wins over stored.
        UsbSound::Name(name) => Some(name),
        UsbSound::NotOnUsb => {
            // Step 3: the stored name; step 4 only when there is none.
            match stored {
                Some(name) => Some(name.to_string()),
                None => detect(),
            }
        }
        // On USB but no sound card yet: use the stored name if there is
        // one, otherwise the caller retries later.
        UsbSound::NoSoundCardYet => stored.map(|name| name.to_string()),
    }
}

/// Find the input device whose ALSA id or description name equals `name`
/// exactly — no substring matches, no default-input fallback. Used only by
/// the production search of [`AudioPipeline::restart_capture`]: a lost or
/// missing capture card must reopen its own sound device, never the
/// default input (which may be the user's microphone).
fn find_strict_input_device(host: &cpal::Host, name: &str) -> Result<cpal::Device, AudioError> {
    for device in host.input_devices().map_err(|e| {
        AudioError::NoCaptureDevice(format!("Failed to enumerate input devices: {}", e))
    })? {
        // A device whose id or description cannot be read simply cannot be
        // confirmed to match; skip it rather than guess.
        let id = device.id().map(|id| id.id().to_string()).unwrap_or_default();
        let description_name = device
            .description()
            .map(|desc| desc.name().to_string())
            .unwrap_or_default();
        if alsa_device_matches(&id, &description_name, name, get_card_name_for_index) {
            return Ok(device);
        }
    }

    Err(AudioError::NoCaptureDevice(format!(
        "Device '{}' not found",
        name
    )))
}

/// The production device search of [`AudioPipeline::restart_capture`]:
/// before the (slow) list of sound devices is read, a name in ALSA form is
/// checked against the text of `/proc/asound/cards` — a card that is not
/// listed is "not found" at once (row N12: a try stays cheap while the
/// card is away). A name that is not in ALSA form, or a cards file that
/// cannot be read (other systems), counts as "maybe there": the search
/// goes on. The tests inject their own search, so this check does not
/// affect them.
fn find_strict_input_device_checked(
    host: &cpal::Host,
    name: &str,
) -> Result<cpal::Device, AudioError> {
    if alsa_card_text(name).is_some() {
        if let Ok(cards_text) = std::fs::read_to_string("/proc/asound/cards") {
            if !alsa_card_is_listed(&cards_text, name) {
                return Err(AudioError::NoCaptureDevice(format!(
                    "Device '{}' not found",
                    name
                )));
            }
        }
    }
    find_strict_input_device(host, name)
}

fn find_output_device_by_name(host: &cpal::Host, name: &str) -> Result<cpal::Device, AudioError> {
    // First try exact substring match
    for device in host.output_devices().map_err(|_| AudioError::NoPlaybackDevice)? {
        if let Ok(desc) = device.description() {
            let desc_str = desc.to_string();
            if desc_str.contains(name) || name.contains(&desc_str) {
                return Ok(device);
            }
        }
    }

    // Try parsing as ALSA device and matching by card index/name
    if let Some((card_idx, card_name)) = parse_alsa_device_name(name) {
        for device in host.output_devices().map_err(|_| AudioError::NoPlaybackDevice)? {
            if let Ok(desc) = device.description() {
                let desc_str = desc.to_string();
                if card_idx >= 0 {
                    if let Some(expected_name) = get_card_name_for_index(card_idx) {
                        if desc_str.contains(&expected_name) || desc_str.contains(&card_idx.to_string()) {
                            return Ok(device);
                        }
                    }
                    if desc_str.contains(&format!("{}", card_idx)) {
                        return Ok(device);
                    }
                }
                if !card_name.is_empty() && desc_str.contains(&card_name) {
                    return Ok(device);
                }
            }
        }
    }

    Err(AudioError::NoCaptureDevice(format!("Device '{}' not found", name)))
}

/// Audio Error Types (Story 10.2)
#[derive(Debug)]
pub enum AudioError {
    NoCaptureDevice(String),
    NoPlaybackDevice,
    BuildStreamError(cpal::Error),
    PlayStreamError(cpal::Error),
    StreamError(cpal::Error),
    SampleFormatMismatch { capture: String, playback: String },
    DeviceDisconnected(String),
}

impl std::fmt::Display for AudioError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AudioError::NoCaptureDevice(msg) => write!(f, "No capture device: {}", msg),
            AudioError::NoPlaybackDevice => write!(f, "No playback device available"),
            AudioError::BuildStreamError(e) => write!(f, "Failed to build stream: {}", e),
            AudioError::PlayStreamError(e) => write!(f, "Failed to play stream: {}", e),
            AudioError::StreamError(e) => write!(f, "Stream error: {}", e),
            AudioError::SampleFormatMismatch { capture, playback } => {
                write!(f, "Sample format mismatch: capture={}, playback={}", capture, playback)
            }
            AudioError::DeviceDisconnected(name) => write!(f, "Audio device disconnected: {}", name),
        }
    }
}

impl std::error::Error for AudioError {}

/// The one warning a card gets when its sound device was not found
/// (plan T9 row N3): plain words, the card's name, how to set the name
/// by hand, and the error's own text in brackets at the end — so a
/// device that is there but busy, or has no usable format, does not
/// look like a missing one. Shared by the start of the pipeline and the
/// capture loop's last retry, so the same miss reads the same
/// everywhere. Other errors give None — each caller keeps its own line
/// for them.
pub fn card_sound_not_found_warning(card_name: &str, error: &AudioError) -> Option<String> {
    match error {
        AudioError::NoCaptureDevice(text) => Some(format!(
            "[audio-capture {card_name}] sound device not found: the card stays silent. \
             Set its input name by hand (audio_input_device, or \"Input device\" \
             in the settings of the source). [{text}]"
        )),
        _ => None,
    }
}

/// Minimal view of a running audio stream, so [`AudioCaptureStream::stop`]
/// and [`AudioPlaybackStream::stop`] can be tested with a fake stream
/// instead of a real sound device.
/// Dropping the boxed stream closes it (for `cpal::Stream` this joins its
/// worker thread, so it must never happen while a lock is held).
trait RunningStream: Send {
    fn pause(&self);
}

impl RunningStream for cpal::Stream {
    fn pause(&self) {
        // A paused-or-dead device can make pause() fail; nothing to do about it.
        let _ = StreamTrait::pause(self);
    }
}

/// A capture stream that does nothing, for [`AudioPipeline::add_test_capture`]:
/// tests of other crates register it to see the capture loop stop and restart
/// a card's sound without a sound device. Pausing does nothing; dropping the
/// box closes it, like every stream.
#[cfg(feature = "test-support")]
struct TestCaptureStream;

#[cfg(feature = "test-support")]
impl RunningStream for TestCaptureStream {
    fn pause(&self) {}
}

/// Whether a cpal error kind is only news: the stream is not dead and goes
/// on playing. An underrun (Xrun), a changed audio route (DeviceChanged)
/// and a refused real-time priority (RealtimeDenied) are all news; every
/// other kind is a real error. Shared by the capture error handler and the
/// playback stream's error callback, so both treat them the same way.
fn error_kind_is_news(kind: cpal::ErrorKind) -> bool {
    matches!(
        kind,
        cpal::ErrorKind::Xrun | cpal::ErrorKind::DeviceChanged | cpal::ErrorKind::RealtimeDenied
    )
}

/// Throttling error handler for one stream's cpal error callback — the
/// capture stream's and the playback stream's alike (plan T9 row R7).
///
/// After a device is unplugged the ALSA backend calls the error callback in
/// a tight loop. The first real error is logged once and marks the stream
/// inactive; every further error is not logged and sleeps 100 ms holding no
/// lock, so the loop neither floods the log nor burns CPU. News — an
/// underrun (Xrun), a changed route (DeviceChanged), a refused priority
/// (RealtimeDenied) — is not a dead stream: one debug line, the stream
/// stays active and the news never consumes the throttle slot.
/// `label` names the stream in every line: `audio-capture <name>` for a
/// capture, `audio-playback` for the player.
struct StreamErrorHandler {
    label: String,
    active: Arc<Mutex<bool>>,
    /// True once the first real (non-news) error has been handled.
    errored: AtomicBool,
    /// When set, a real error before this instant is logged at `debug`
    /// instead of `error` (T12c rows P7/P8): a reopened output that fails
    /// again at once must not flood the log. `None` — the capture's handler
    /// and the first open — is never quiet.
    quiet_until: Option<Instant>,
}

impl StreamErrorHandler {
    fn new(label: String, active: Arc<Mutex<bool>>) -> Self {
        Self {
            label,
            active,
            errored: AtomicBool::new(false),
            quiet_until: None,
        }
    }

    /// Whether a real error at `now` is to be logged quietly (T12c task
    /// B3): only while `quiet_until` has not passed yet.
    fn logs_quietly(&self, now: Instant) -> bool {
        match self.quiet_until {
            Some(until) => now < until,
            None => false,
        }
    }

    fn on_error(&self, err: cpal::Error) {
        let kind = err.kind();
        if error_kind_is_news(kind) {
            // News, not a dead stream: one debug line, the stream goes on.
            // An underrun keeps its own wording; the other news kinds get one.
            if kind == cpal::ErrorKind::Xrun {
                debug!("[{}] buffer underrun (harmless)", self.label);
            } else {
                debug!("[{}] stream news: {} (harmless)", self.label, kind);
            }
            return;
        }

        if self.errored.swap(true, Ordering::SeqCst) {
            // Already reported: stay quiet and throttle the callback loop.
            std::thread::sleep(Duration::from_millis(100));
            return;
        }

        // The same text either way; a quiet handler (T12c rows P7/P8)
        // only steps it down to debug.
        if self.logs_quietly(Instant::now()) {
            debug!("[{}] stream error: {}", self.label, err);
        } else {
            error!("[{}] stream error: {}", self.label, err);
        }
        let mut a = self.active.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        *a = false;
    }
}

/// Close one stream and mark it inactive — the shared body of
/// [`AudioCaptureStream::stop`] and [`AudioPlaybackStream::stop`] (plan T9
/// row R7).
///
/// Takes the stream out of its mutex and releases the guard at the end of
/// that statement, so the pause and the drop below hold no lock: dropping a
/// cpal stream joins its worker thread, and that thread may be inside the
/// error callback waiting for the `active` lock — holding it here would
/// deadlock. Closes the stream whether or not it is still marked active (an
/// unplugged device makes the error callback clear `active` first).
/// Returns whether a stream was installed or the stream was marked active,
/// so each `stop` can log "stopped" once. `label` names the stream in the
/// poisoned-mutex warning.
fn close_stream_and_deactivate(
    label: &str,
    stream: &Mutex<Option<Box<dyn RunningStream>>>,
    active: &Mutex<bool>,
) -> (bool, bool) {
    let stream = stream
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take();
    let had_stream = stream.is_some();
    let was_active = match active.lock() {
        Ok(g) => *g,
        Err(_) => {
            warn!("[{}] active mutex poisoned — treating as inactive", label);
            false
        }
    };

    if let Some(s) = stream {
        s.pause();
        drop(s);
    }

    {
        let mut a = active.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        *a = false;
    }

    (had_stream, was_active)
}

/// Open one stream and install it — the shared end of
/// [`AudioCaptureStream::start_on_device`] and [`AudioPlaybackStream::start`].
///
/// `open` builds the stream and plays it. The stream is marked active BEFORE
/// that: its error callback can run as soon as it exists, and a device that
/// fails at once must stay marked inactive, or nothing would ever restart
/// it. When `open` fails the stream is inactive.
fn open_stream_and_activate(
    stream: &Mutex<Option<Box<dyn RunningStream>>>,
    active: &Mutex<bool>,
    open: impl FnOnce() -> Result<Box<dyn RunningStream>, AudioError>,
) -> Result<(), AudioError> {
    let set_active =
        |value| *active.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = value;
    set_active(true);
    match open() {
        Ok(opened) => {
            *stream.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(opened);
            Ok(())
        }
        Err(error) => {
            set_active(false);
            Err(error)
        }
    }
}

/// Every format a device offers becomes an `Offer` (rows F7 and F9):
/// one list for [`choose_format`] to pick from. The ranges stay
/// alongside, because the chosen config is built from the range the
/// chosen offer came from.
fn offers_from_ranges(
    ranges: impl Iterator<Item = cpal::SupportedStreamConfigRange>,
) -> Vec<Offer> {
    ranges
        .map(|range| Offer {
            channels: range.channels(),
            min_rate: range.min_sample_rate(),
            max_rate: range.max_sample_rate(),
            sample: range.sample_format(),
        })
        .collect()
}

/// Audio Capture Stream (Story 10.2)
pub struct AudioCaptureStream {
    card_name: String,
    input_device_name: Option<String>,
    /// The input name the user set by hand (plan T9 row N13). It is
    /// remembered across restarts and searched for first; `None` when no
    /// name was set by hand.
    by_hand_name: Option<String>,
    stream: Mutex<Option<Box<dyn RunningStream>>>,
    ring_buffer: Arc<RingBuffer>,
    active: Arc<Mutex<bool>>,
    /// Configured sample rate for this capture stream.
    config_sample_rate: u32,
    /// True when [`AudioPipeline::stop_capture`] closed this capture's
    /// stream because the card was lost. Cleared only when a restart
    /// succeeds; on any restart error it stays set, so the next choice
    /// retries instead of leaving the card silent forever.
    stopped_pending_restart: bool,
}

impl AudioCaptureStream {
    pub fn new(
        card_name: String,
        input_device_name: Option<String>,
        sample_rate: u32,
        latency_ms: u32,
    ) -> Self {
        // The ring always holds the player's 48 kHz stereo (row F9),
        // whatever the device gives, so its size comes from the
        // player's rate and channels and the latency — twice the
        // latency, as always — and not from the configured rate and
        // channels.
        let samples_per_ms = (PLAYER_RATE as f64 * PLAYER_CHANNELS as f64) / 1000.0;
        let capacity = (samples_per_ms * latency_ms as f64 * 2.0) as usize;

        Self {
            card_name,
            input_device_name,
            by_hand_name: None,
            stream: Mutex::new(None),
            ring_buffer: Arc::new(RingBuffer::new(capacity)),
            active: Arc::new(Mutex::new(false)),
            config_sample_rate: sample_rate,
            stopped_pending_restart: false,
        }
    }

    pub fn ring_buffer(&self) -> Arc<RingBuffer> {
        self.ring_buffer.clone()
    }

    pub fn start(&mut self) -> Result<(), AudioError> {
        let is_active = match self.active.lock() {
            Ok(g) => *g,
            Err(_) => {
                warn!("[audio-capture {}] active mutex poisoned — attempting restart", self.card_name);
                false
            }
        };
        if is_active {
            return Ok(());
        }

        // Guard against TOCTOU: another thread may have called stop() or start()
        // between the is_active check above and now. If a stream already exists,
        // don't create a second one on the same device.
        {
            let existing = self.stream.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            if existing.is_some() {
                warn!("[audio-capture {}] another thread already started — skipping", self.card_name);
                return Ok(());
            }
        }

        let host = cpal::default_host();
        let device = self.select_input_device(&host)?;
        self.start_on_device(device)
    }

    /// Builds, plays and installs the capture stream on an already-chosen
    /// device. Split out of [`Self::start`] so
    /// [`AudioPipeline::restart_capture`] can start on the device its strict
    /// search found, instead of [`Self::select_input_device`], which opens
    /// the capture's own name and never another device.
    fn start_on_device(&mut self, device: cpal::Device) -> Result<(), AudioError> {
        // Every format the device offers becomes an Offer, and the one
        // rule picks (row F9) — the hand-rolled loops of the old
        // detect_channels and find_config are gone. The chosen rate
        // lies inside the offer's range, so the config is built from it
        // without a panic.
        let ranges: Vec<cpal::SupportedStreamConfigRange> = device
            .supported_input_configs()
            .map_err(|e| {
                AudioError::NoCaptureDevice(format!("Failed to get input configs: {}", e))
            })?
            .collect();
        let offers = offers_from_ranges(ranges.iter().copied());
        let chosen = choose_format(&offers, self.config_sample_rate).ok_or_else(|| {
            AudioError::NoCaptureDevice(format!(
                "No usable input format for card '{}' at {} Hz (device offers {} configs)",
                self.card_name, self.config_sample_rate, offers.len()
            ))
        })?;
        // with_sample_rate panics only for a rate outside the offer's
        // range; the chosen rate is inside it by construction.
        let config: cpal::StreamConfig =
            ranges[chosen.index].with_sample_rate(chosen.rate).into();

        let ring_buffer = self.ring_buffer.clone();
        // Share the active flag with the error callback for disconnect detection.
        let error_handler = Arc::new(StreamErrorHandler::new(
            format!("audio-capture {}", self.card_name),
            Arc::clone(&self.active),
        ));

        // One arm per PCM type, every one built by the same generic
        // function (row F9): the macro near the top of this file is the
        // one list. DSD never reaches here: choose_format never offers
        // it, and the last arm guards whatever cpal may name later — an
        // error with clear text, never a panic.
        open_stream_and_activate(&self.stream, &self.active, || {
            let stream = with_pcm_type!(
                offers[chosen.index].sample,
                S => build_capture_stream::<S>(
                    &device, config, Arc::clone(&ring_buffer), Arc::clone(&error_handler),
                ),
                other => {
                    error!(
                        "[audio-capture {}] input sample format not supported: {other}",
                        self.card_name
                    );
                    return Err(AudioError::NoCaptureDevice(format!(
                        "Input sample format not supported: {other}"
                    )));
                }
            )?;

            stream.play().map_err(AudioError::PlayStreamError)?;
            Ok(Box::new(stream))
        })?;

        info!(
            "[audio-capture {}] started: device={:?}, rate={}Hz, channels={}, sample_type={}",
            self.card_name,
            // The device that was opened: a restart may have found another
            // name than the stored one.
            device.id().map(|id| id.id().to_string()).ok(),
            chosen.rate,
            offers[chosen.index].channels,
            offers[chosen.index].sample
        );

        Ok(())
    }

    pub fn stop(&mut self) -> Result<(), AudioError> {
        // The shared helper takes the stream out, pauses and drops it with
        // no lock held, and clears `active` (plan T9 row R7).
        let (had_stream, was_active) = close_stream_and_deactivate(
            &format!("audio-capture {}", self.card_name),
            &self.stream,
            &self.active,
        );

        if had_stream || was_active {
            info!("[audio-capture {}] stopped", self.card_name);
        }
        Ok(())
    }

    pub fn is_active(&self) -> bool {
        match self.active.lock() {
            Ok(g) => *g,
            Err(_) => false, // poisoned — treat as inactive
        }
    }

    fn select_input_device(&self, host: &cpal::Host) -> Result<cpal::Device, AudioError> {
        // A card opens the name it has and nothing else (plan T9 row
        // N3): no name, or a name that is not found, is an error — never
        // the default input, which may be another device (the user's
        // microphone). The one warning for this miss is written where
        // the capture starts ([`AudioPipeline::start`]), so this is
        // debug only.
        let device_name = self
            .input_device_name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty());
        let Some(device_name) = device_name else {
            debug!(
                "[audio-capture {}] no input device name set: the card stays silent",
                self.card_name
            );
            return Err(AudioError::NoCaptureDevice(format!(
                "No input device name set for card '{}'",
                self.card_name
            )));
        };

        find_device_by_name(host, device_name, self.by_hand_name.is_some()).map_err(|e| {
            debug!(
                "[audio-capture {}] device '{}' not found: {}",
                self.card_name, device_name, e
            );
            e
        })
    }

}

/// The callback body as a plain function (row F10): one read lock on
/// the ring, the ring's frames through the converter, out to the
/// device. It allocates nothing, takes no other lock and logs nothing
/// on the normal path — the ring's read always fills the block, with
/// silence at the end when the ring runs dry.
fn play_block<S>(
    converter: &mut FromPlayer,
    ring: &RwLock<Arc<RingBuffer>>,
    output: &mut [S],
) where
    S: cpal::SizedSample + cpal::FromSample<f32>,
{
    let ring_buffer = ring.read().unwrap_or_else(|poisoned| poisoned.into_inner());
    converter.fill(output, |block| {
        ring_buffer.read(block);
    });
}

/// Builds the output stream for one sample type (row F11). The
/// converter is made here and lives in the callback: the ring's
/// 48 kHz stereo frames come through it — the rate change, the
/// channel mapping, the conversion to `S` — and out to the device. A
/// device that offers 48 kHz stereo 16-bit plays the ring unchanged
/// (row F6).
fn build_playback_stream<S>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    ring_buffer: Arc<RwLock<Arc<RingBuffer>>>,
    error_handler: Arc<StreamErrorHandler>,
) -> Result<cpal::Stream, AudioError>
where
    S: cpal::SizedSample + cpal::FromSample<f32>,
{
    // choose_format only offers formats the player can convert: 1 to
    // 64 channels and a rate inside 8000..=192000, so new cannot
    // fail; the error is the guard for a future caller.
    let mut converter = match FromPlayer::new(config.channels, config.sample_rate) {
        Ok(converter) => converter,
        Err(error) => {
            error!("[audio-playback] cannot convert the ring to the device format: {error}");
            return Err(AudioError::NoPlaybackDevice);
        }
    };

    device
        .build_output_stream(
            config,
            move |output: &mut [S], _| {
                // catch_unwind keeps a callback panic from poisoning the
                // ring's lock (no double-locking vs set_ring_buffer);
                // the type's equilibrium — silence — goes out instead of
                // stale audio. The callback is FnMut, so the converter
                // lives in the closure.
                let ok = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    play_block(&mut converter, &ring_buffer, output);
                }));
                if ok.is_err() {
                    error!("[audio-playback] callback panicked — outputting silence");
                    for sample in output.iter_mut() {
                        *sample = S::EQUILIBRIUM;
                    }
                }
            },
            move |err| {
                // catch_unwind prevents callback panics from poisoning
                // the error handler's state; the handler deactivates on
                // the first real error and throttles the rest
                // (plan T9 row R7).
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    error_handler.on_error(err);
                }));
            },
            None,
        )
        .map_err(AudioError::BuildStreamError)
}

/// The callback body as a plain function (row F9): the device's
/// samples through the converter — the rate change, the channel
/// mapping, the conversion to 48 kHz stereo — and every finished
/// block into the ring. It allocates nothing, takes no lock but the
/// ring's, and logs nothing per block: the hot path stays quiet.
fn capture_block<S>(converter: &mut ToPlayer, ring: &RingBuffer, input: &[S])
where
    S: cpal::SizedSample,
    f32: cpal::FromSample<S>,
{
    converter.push_samples(input, |block| {
        // The ring's write is the only lock; a full ring drops the
        // oldest samples, which is the capture's one kind of loss.
        let _written = ring.write(block);
    });
}

/// The converter's sample kind for `S`: the byte path only knows
/// 16-bit and float, and the sample path never reads the kind, but
/// the format must name one.
fn sample_kind_of<S: cpal::SizedSample>() -> SampleKind {
    if S::FORMAT.is_float() {
        SampleKind::F32
    } else {
        SampleKind::I16
    }
}

/// Builds the input stream for one sample type (row F9). The
/// converter is made here and lives in the callback: the device's
/// samples come through it — the rate change, the channel mapping,
/// the conversion to 48 kHz stereo — and every finished block into
/// the ring. Whatever the device gives, the ring always gets the
/// player's format.
fn build_capture_stream<S>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    ring_buffer: Arc<RingBuffer>,
    error_handler: Arc<StreamErrorHandler>,
) -> Result<cpal::Stream, AudioError>
where
    S: cpal::SizedSample,
    f32: cpal::FromSample<S>,
{
    // The chosen offer comes from the device, so its channels and rate
    // are inside the limits SoundFormat accepts for a normal device;
    // the error is the guard for a future caller (a device with more
    // than 64 channels, say).
    let format =
        SoundFormat::new(sample_kind_of::<S>(), config.channels, config.sample_rate).map_err(
            |error| {
                AudioError::NoCaptureDevice(format!(
                    "Cannot capture this device's format: {error}"
                ))
            },
        )?;
    let mut converter = ToPlayer::new(format);

    device
        .build_input_stream(
            config,
            move |input: &[S], _| {
                // The callback is FnMut, so the converter lives in the
                // closure; no log line per block keeps the hot path quiet.
                capture_block(&mut converter, &ring_buffer, input);
            },
            move |err| {
                // catch_unwind prevents callback panics from poisoning
                // the error handler's state; the handler deactivates on
                // the first real error and throttles the rest
                // (plan T9 row R7).
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    error_handler.on_error(err);
                }));
            },
            None,
        )
        .map_err(AudioError::BuildStreamError)
}

/// The player's state that outlives one open of the output: the
/// installed stream, the active flag and the ring the callback reads
/// (T12c task B1). Shared behind an `Arc` so a reopen thread can reach
/// it, and never held across a stream drop (plan T9 row R7).
struct PlaybackShared {
    /// Boxed like the capture stream's, so tests can install a fake
    /// [`RunningStream`] instead of a real sound device.
    stream: Mutex<Option<Box<dyn RunningStream>>>,
    active: Arc<Mutex<bool>>,
    /// Shared ring buffer — swapped via set_ring_buffer() when active device changes.
    /// Uses RwLock so the playback callback can read without blocking (single mutex
    /// acquisition instead of two-level lock). Swaps use write lock.
    ring_buffer: Arc<RwLock<Arc<RingBuffer>>>,
}

/// What one open of the output gets: the ring to play and the error
/// handler to wire into the stream's callbacks (plan T9 row R7).
struct OutputRequest {
    ring_buffer: Arc<RwLock<Arc<RingBuffer>>>,
    error_handler: Arc<StreamErrorHandler>,
    /// True for a reopened output, false for the first open (T12c task
    /// B3): a retry logs its open-step lines at `debug` and its error
    /// handler stays quiet for 10 s.
    retry: bool,
}

/// Builds a stream AND plays it — the whole open step of the player,
/// free so the first open, a reopen thread and the tests' fakes all run
/// the same code (T12c task B1).
type OpenOutput =
    Arc<dyn Fn(&OutputRequest) -> Result<Box<dyn RunningStream>, AudioError> + Send + Sync>;

/// How often the watch thread looks at the output while all is well
/// (T12c task B2).
const OUTPUT_LOOK: Duration = Duration::from_millis(500);

/// How long a reopened output that fails again stays quiet (T12c rows
/// P7/P8): an error within this window of the open logs at `debug`, one
/// after the output worked 10 s or more logs as usual.
const RETRY_QUIET: Duration = Duration::from_secs(10);

/// The request one open of the output gets: the player's ring and a fresh
/// error handler wired to the shared `active` flag. One helper for the
/// first open and every reopen, so both wire the stream the same way
/// (T12c task B2); `retry` marks a reopened output, whose handler is quiet
/// until `now + RETRY_QUIET` (T12c task B3).
fn playback_request(shared: &PlaybackShared, retry: bool, now: Instant) -> OutputRequest {
    let mut error_handler = StreamErrorHandler::new(
        "audio-playback".to_string(),
        Arc::clone(&shared.active),
    );
    if retry {
        error_handler.quiet_until = Some(now + RETRY_QUIET);
    }
    OutputRequest {
        ring_buffer: Arc::clone(&shared.ring_buffer),
        error_handler: Arc::new(error_handler),
        retry,
    }
}

/// The reopen side of the player (T12c task B2): one step per look of the
/// watch thread. `step` finds the output lost or back and answers how long
/// to wait until the next look. The lock order is always `stream` then
/// `active`, and no lock is ever held across a stream drop: dropping joins
/// cpal's thread, which may be waiting for `active`.
struct Reopener {
    shared: Arc<PlaybackShared>,
    open: OpenOutput,
    /// Set by [`AudioPlaybackStream::stop`] under the `stream` lock; once
    /// set, nothing is opened or installed again, even mid-try.
    stopped: Arc<AtomicBool>,
    pause: RetryPause,
    /// True while the output is lost and the tries go on.
    waiting: bool,
}

impl Reopener {
    /// One look. Answers how long the watch thread should wait until the
    /// next look: [`OUTPUT_LOOK`] while all is well, the growing pause
    /// while the output is missing. `now` is passed in, so tests drive the
    /// pauses without ever waiting.
    fn step(&mut self, now: Instant) -> Duration {
        if self.stopped.load(Ordering::SeqCst) {
            return OUTPUT_LOOK;
        }
        if !self.waiting {
            let active = {
                let a = self
                    .shared
                    .active
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                *a
            };
            if active {
                return OUTPUT_LOOK;
            }
            // The output is lost: the pause grows from where it was, the
            // dead stream is taken out of the shared state in a statement
            // of its own — the guard is released there — and only then
            // dropped with no lock held. The next look tries the opener.
            let loss = self.pause.lost(now);
            let dead = self
                .shared
                .stream
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .take();
            if let Some(dead) = dead {
                dead.pause();
            }
            self.waiting = true;
            return loss.wait;
        }

        // Waiting: mark the try active before the opener runs — its error
        // callback can fire as soon as the stream exists, and a device
        // that fails at once must stay marked inactive — then open with no
        // lock held.
        {
            let _stream = self
                .shared
                .stream
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if self.stopped.load(Ordering::SeqCst) {
                return OUTPUT_LOOK;
            }
            *self
                .shared
                .active
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = true;
        }
        // P4: old sound that piled up while the output was gone must not
        // burst out — empty the ring just before the opener runs. The
        // locks above are released; the ring lock is never taken while
        // `stream` or `active` is held.
        self.shared
            .ring_buffer
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clear();
        let request = playback_request(&self.shared, true, now);
        let open = &self.open;
        let began = Instant::now();
        match open(&request) {
            Ok(opened) => {
                let mut stream = self
                    .shared
                    .stream
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if self.stopped.load(Ordering::SeqCst) {
                    // Stopped while the opener ran: release the lock,
                    // mark the player inactive and drop the late stream —
                    // it is never installed.
                    drop(stream);
                    *self
                        .shared
                        .active
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner()) = false;
                    opened.pause();
                    drop(opened);
                    return OUTPUT_LOOK;
                }
                *stream = Some(opened);
                drop(stream);
                // P4: and again right after the new stream was installed,
                // so sound written while the opener ran is not heard.
                self.shared
                    .ring_buffer
                    .read()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .clear();
                self.waiting = false;
                if self.pause.opened(now + began.elapsed()) {
                    info!("[audio-playback] the sound output is back");
                }
                OUTPUT_LOOK
            }
            Err(error) => {
                *self
                    .shared
                    .active
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) = false;
                debug!(
                    "[audio-playback] the sound output is not there yet: {error}; trying again"
                );
                self.pause.failed()
            }
        }
    }
}

/// Audio Playback Stream (Story 10.2)
/// Uses a single shared ring buffer that can be swapped when the active capture device changes.
pub struct AudioPlaybackStream {
    /// The stream, the active flag and the ring — shared, so a reopen
    /// thread can reach them (T12c task B1).
    shared: Arc<PlaybackShared>,
    /// Opens a stream and plays it: the real device selection for
    /// `new`, a fake for tests.
    open: OpenOutput,
    /// The watch thread that opens the output again when it was lost
    /// (T12c task B2); `None` until [`Self::start`] has spawned it.
    watch: Option<OutputWatch>,
    /// Set by [`Self::stop`] under the `stream` lock, fresh per start:
    /// once set, the watch thread opens and installs nothing again, even
    /// mid-try.
    stopped: Arc<AtomicBool>,
}

/// "Silence in the player": a fresh empty ring, so the playback stream
/// has nothing to play until a real source's ring takes over. One helper
/// for every place that needs it — the playback stream's first ring and
/// the pipeline's "the active source just went away" swap (task D2) — so
/// the size cannot drift apart between them.
fn silence_ring() -> Arc<RingBuffer> {
    // 10 ms at 48 kHz stereo.
    Arc::new(RingBuffer::new(960))
}

impl AudioPlaybackStream {
    pub fn new(output_device_name: Option<String>) -> Self {
        let shared = Arc::new(PlaybackShared {
            // Start with an empty ring buffer (outputs silence until
            // first capture starts).
            stream: Mutex::new(None),
            active: Arc::new(Mutex::new(false)),
            ring_buffer: Arc::new(RwLock::new(silence_ring())),
        });
        // The device name lives in the opener: every open — the first
        // one or a reopen — selects the same device the same way.
        let open: OpenOutput = Arc::new(move |request: &OutputRequest| {
            open_output(output_device_name.as_deref(), request)
        });
        Self {
            shared,
            open,
            watch: None,
            stopped: Arc::new(AtomicBool::new(false)),
        }
    }

    /// A player whose open step is the given opener, for tests only
    /// (T12c task B1): the same shared state `new` builds, never a
    /// sound device.
    #[cfg(test)]
    fn with_opener(open: OpenOutput) -> Self {
        Self {
            shared: Arc::new(PlaybackShared {
                stream: Mutex::new(None),
                active: Arc::new(Mutex::new(false)),
                ring_buffer: Arc::new(RwLock::new(silence_ring())),
            }),
            open,
            watch: None,
            stopped: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Swap the ring buffer to a new capture device's buffer.
    /// Call this when the active audio source changes (e.g., feed switch).
    pub fn set_ring_buffer(&self, ring_buffer: Arc<RingBuffer>) {
        // Write lock for swapping — blocks only other writers, not readers (callbacks)
        let mut rb = self.shared.ring_buffer.write().unwrap_or_else(|poisoned| poisoned.into_inner());
        *rb = ring_buffer;
    }

    pub fn start(&mut self) -> Result<(), AudioError> {
        if self.watch.is_some() {
            // Already started: the watch thread keeps the output open for
            // the player's whole life (T12c task B2).
            return Ok(());
        }
        let is_active = match self.shared.active.lock() {
            Ok(g) => *g,
            Err(_) => {
                warn!("[audio-playback] active mutex poisoned — attempting restart");
                false
            }
        };
        if is_active {
            return Ok(());
        }

        // Guard against TOCTOU — prevent double streams on same device.
        {
            let existing = self.shared.stream.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            if existing.is_some() {
                warn!("[audio-playback] another thread already started — skipping");
                return Ok(());
            }
        }

        // A fresh `stopped` flag belongs to this run; the watch thread
        // checks it under the `stream` lock before every try.
        self.stopped = Arc::new(AtomicBool::new(false));

        // The first open runs here, as before; from then on the watch
        // thread owns the output. The request comes from the same helper
        // the reopener uses, so both wire the stream the same way; the
        // first open is not a retry and is never quiet (T12c task B3).
        let now = Instant::now();
        let request = playback_request(&self.shared, false, now);
        let open = &self.open;
        let first =
            open_stream_and_activate(&self.shared.stream, &self.shared.active, || open(&request));
        let mut reopener = Reopener {
            shared: Arc::clone(&self.shared),
            open: Arc::clone(&self.open),
            stopped: Arc::clone(&self.stopped),
            pause: RetryPause::new(),
            waiting: false,
        };
        let first_wait = match first {
            Ok(()) => {
                // Remember the open so a loss right after counts against
                // it; there is nothing new to log.
                let _ = reopener.pause.opened(Instant::now());
                OUTPUT_LOOK
            }
            Err(error) => {
                // No output at program start is not fatal: the pipeline
                // goes on to start the captures, and the tries go on.
                // One warning, then the pause takes over.
                warn!("[audio-playback] no sound output: {error}; trying again");
                let loss = reopener.pause.lost(now);
                reopener.waiting = true;
                loss.wait
            }
        };
        match OutputWatch::spawn(
            "sound-output",
            first_wait,
            move || reopener.step(Instant::now()),
        ) {
            Ok(watch) => self.watch = Some(watch),
            Err(error) => {
                // Without the thread the output is opened once, as before
                // T12c; the player keeps running.
                warn!("[audio-playback] cannot watch the sound output: {error}");
            }
        }
        Ok(())
    }

    pub fn stop(&mut self) -> Result<(), AudioError> {
        // Set the stop flag under the `stream` lock, so a try that is
        // opening installs nothing.
        {
            let _stream =
                self.shared
                    .stream
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
            self.stopped.store(true, Ordering::SeqCst);
        }
        // Closes the stream whether or not the error callback already
        // cleared `active`, holding no lock while the stream is dropped
        // (plan T9 row R7).
        let (had_stream, was_active) = close_stream_and_deactivate(
            "audio-playback",
            &self.shared.stream,
            &self.shared.active,
        );

        if had_stream || was_active {
            info!("[audio-playback] stopped");
        }
        // End the watch thread: it waits at most 1 s for a try that is
        // under way, and any stream that opens late is dropped, never
        // installed.
        if let Some(mut watch) = self.watch.take() {
            watch.stop();
        }
        Ok(())
    }

    pub fn is_active(&self) -> bool {
        match self.shared.active.lock() {
            Ok(g) => *g,
            Err(_) => false, // poisoned — treat as inactive
        }
    }
}

impl Drop for AudioPlaybackStream {
    /// A dropped player opens nothing again: the same path as `stop` —
    /// the flag, the close and the end of the watch thread.
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

/// The whole open step of the player, free so a reopen thread and the
/// tests' fakes share exactly this code (T12c task B1): device
/// selection, format choice, build, `play()` and the "started" line.
/// `output_device_name` is the name from the config; `None` takes the
/// system default.
fn open_output(
    output_device_name: Option<&str>,
    request: &OutputRequest,
) -> Result<Box<dyn RunningStream>, AudioError> {
    let host = cpal::default_host();
    let device = select_output_device(&host, output_device_name, request.retry)?;

    // Every format the device offers becomes an Offer, and the one
    // rule picks (row F7) — the two hand-rolled loops of the old
    // find_output_config are gone. The chosen rate lies inside the
    // offer's range and inside 8000..=192000, so the converter
    // always accepts the chosen format.
    let ranges: Vec<cpal::SupportedStreamConfigRange> = device
        .supported_output_configs()
        .map_err(|_| AudioError::NoPlaybackDevice)?
        .collect();
    let offers = offers_from_ranges(ranges.iter().copied());
    let chosen = choose_format(&offers, PLAYER_RATE).ok_or(AudioError::NoPlaybackDevice)?;
    // with_sample_rate panics only for a rate outside the offer's
    // range; the chosen rate is inside it by construction.
    let config: cpal::StreamConfig =
        ranges[chosen.index].with_sample_rate(chosen.rate).into();

    // One arm per PCM type, every one built by the same generic
    // function (row F11): the macro near the top of this file is
    // the one list, and the coverage test ties it to every format
    // choose_format can choose. DSD never reaches here: choose_format
    // never offers it, and the last arm guards whatever cpal may
    // name later — an error with clear text, never a panic.
    let stream = with_pcm_type!(
        offers[chosen.index].sample,
        S => build_playback_stream::<S>(
            &device,
            config,
            Arc::clone(&request.ring_buffer),
            Arc::clone(&request.error_handler),
        ),
        other => {
            // A retry logs at debug (T12c rows P7/P8); the first open as
            // before.
            if request.retry {
                debug!(
                    "[audio-playback] output sample format not supported: {other}"
                );
            } else {
                error!(
                    "[audio-playback] output sample format not supported: {other}"
                );
            }
            return Err(AudioError::NoPlaybackDevice);
        }
    )?;

    // What piled up while the device was looked for and opened is old: the
    // callback starts reading at `play`.
    request
        .ring_buffer
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clear();
    stream.play().map_err(AudioError::PlayStreamError)?;

    // A retry logs at debug (T12c rows P7/P8); the first open as before.
    if request.retry {
        debug!(
            "[audio-playback] started: device={:?}, rate={}Hz, channels={}, sample_type={}",
            output_device_name,
            chosen.rate,
            offers[chosen.index].channels,
            offers[chosen.index].sample
        );
    } else {
        info!(
            "[audio-playback] started: device={:?}, rate={}Hz, channels={}, sample_type={}",
            output_device_name,
            chosen.rate,
            offers[chosen.index].channels,
            offers[chosen.index].sample
        );
    }
    Ok(Box::new(stream))
}

/// The output device the name picks, or the system default when the
/// name is `None` or not found. Free, so every open — the first one or
/// a reopen — runs the same code (T12c task B1).
fn select_output_device(
    host: &cpal::Host,
    output_device_name: Option<&str>,
    retry: bool,
) -> Result<cpal::Device, AudioError> {
    // Asked first also when a name is set: on Windows this is what sets COM
    // up on the calling thread, and listing the devices does not.
    let default = host.default_output_device();
    if let Some(device_name) = output_device_name {
        if let Ok(device) = find_output_device_by_name(host, device_name) {
            return Ok(device);
        }
        // A retry logs at debug (T12c rows P7/P8); the first open as before.
        if retry {
            debug!(
                "[audio-playback] specified device '{}' not found, using default",
                device_name
            );
        } else {
            warn!(
                "[audio-playback] specified device '{}' not found, using default",
                device_name
            );
        }
    }

    default.ok_or(AudioError::NoPlaybackDevice)
}

/// Audio Pipeline Manager (Story 10.2)
/// Manages per-device audio captures with single-active-device switching.
/// Only the audio from the active device flows to playback.
pub struct AudioPipeline {
    config: AudioConfig,
    captures: std::collections::HashMap<String, AudioCaptureStream>,
    /// Non-capture audio sources (e.g. a network feed's Opus decode worker
    /// ring buffer), registered by name so [`Self::set_active_device`] can
    /// switch playback to them exactly like capture streams.
    external_sources: std::collections::HashMap<String, Arc<RingBuffer>>,
    playback: Option<AudioPlaybackStream>,
    /// Name of the currently active capture device (None = no audio).
    active_device: Option<String>,
}

impl AudioPipeline {
    pub fn new(config: AudioConfig) -> Self {
        Self {
            config,
            captures: std::collections::HashMap::new(),
            external_sources: std::collections::HashMap::new(),
            playback: None,
            active_device: None,
        }
    }

    /// Register an external audio source (e.g. a network feed's decoded
    /// Opus ring buffer) under `name` so feed switching can activate it.
    /// The pipeline does not start or stop the source — the owner keeps it
    /// running and drops the registration via [`Self::remove_external_source`].
    pub fn add_external_source(&mut self, name: &str, ring: Arc<RingBuffer>) {
        self.external_sources.insert(name.to_string(), ring);
    }

    /// Remove a previously registered external source. If it was the active
    /// device, the pipeline falls back to having no active device so a later
    /// [`Self::set_active_device`] with the same name fails instead of
    /// silently staying on the removed source — and the player gets a new
    /// empty ring at once, so the rest of the removed source's sound is
    /// never played (and a source that goes on writing into its old ring
    /// cannot sneak its new sound past the switch).
    pub fn remove_external_source(&mut self, name: &str) {
        let was_active = self.active_device.as_deref() == Some(name);
        self.external_sources.remove(name);
        if was_active {
            if let Some(ref playback) = self.playback {
                playback.set_ring_buffer(silence_ring());
            }
            self.active_device = None;
        }
    }

    /// The capture both add functions build: the same "is sound enabled"
    /// gate and the same sample rate, channels and latency. `by_hand` is
    /// the input name the user set by hand (plan T9 row N13); it is
    /// remembered and searched for first when the capture restarts. Used
    /// before the name in `per_device`, as before. Returns `None` when
    /// audio is disabled for the device, so nothing is registered.
    fn build_capture(
        &self,
        device_name: &str,
        by_hand: Option<String>,
    ) -> Option<AudioCaptureStream> {
        let device_audio = self.config.per_device.get(device_name);
        let enabled = device_audio
            .and_then(|d| d.audio_enabled)
            .unwrap_or(self.config.enabled);

        if !enabled {
            debug!("[audio-pipeline] audio disabled for device '{}'", device_name);
            return None;
        }

        let sample_rate = device_audio
            .and_then(|d| d.sample_rate)
            .unwrap_or(self.config.sample_rate);

        let mut capture = AudioCaptureStream::new(
            device_name.to_string(),
            by_hand.clone().or_else(|| {
                device_audio.and_then(|d| d.audio_input_device.clone())
            }),
            sample_rate,
            self.config.capture_latency_ms,
        );
        capture.by_hand_name = by_hand;
        Some(capture)
    }

    /// Register a capture for `device_name`. `by_hand` is the input name
    /// the user set by hand, if any (plan T9 row N13): it is remembered
    /// and searched for first when the capture restarts. Without it, the
    /// name from the per-device config is used, as before.
    pub fn add_capture(
        &mut self,
        device_name: &str,
        by_hand: Option<String>,
    ) -> Result<(), AudioError> {
        if let Some(capture) = self.build_capture(device_name, by_hand) {
            self.captures.insert(device_name.to_string(), capture);
        }
        Ok(())
    }

    /// Register a capture whose card was not there at start-up (plan T9
    /// row N1): the same gate and settings as [`Self::add_capture`], but
    /// it starts marked stopped and with no stream. [`Self::start`] skips
    /// it — no search, no open — and only [`Self::restart_capture`] can
    /// give it sound, once the card is back and chosen again.
    pub fn add_missing_capture(
        &mut self,
        device_name: &str,
        by_hand: Option<String>,
    ) -> Result<(), AudioError> {
        if let Some(mut capture) = self.build_capture(device_name, by_hand) {
            capture.stopped_pending_restart = true;
            self.captures.insert(device_name.to_string(), capture);
        }
        Ok(())
    }

    pub fn start(&mut self) -> Result<(), AudioError> {
        if !self.config.enabled {
            info!("[audio-pipeline] audio globally disabled");
            return Ok(());
        }

        // Start playback stream (feeds silence until first capture data arrives).
        let mut playback = AudioPlaybackStream::new(self.config.output_device.clone());
        playback.start()?;
        self.playback = Some(playback);

        // Start all capture streams upfront so feed switching is instant
        // (no stop/start gap between captures). A capture marked stopped —
        // one registered missing, or one whose card was lost — is skipped:
        // it has no stream to start, and restart_capture serves it once
        // the card is back.
        self.start_captures(|capture| {
            let started = capture.start();
            if let Err(e) = &started {
                // One warning per card at start (plan T9 row N3): when
                // the sound device was not found, plain words that name
                // the card and say how to set the name by hand; other
                // errors keep the old line. select_input_device only
                // debugs its miss, so this stays the card's one warning
                // at start.
                match card_sound_not_found_warning(&capture.card_name, e) {
                    Some(warning) => warn!("{}", warning),
                    None => warn!(
                        "[audio-pipeline] failed to start capture '{}': {}",
                        capture.card_name, e
                    ),
                }
            }
            started
        });

        info!(
            "[audio-pipeline] started, {} capture streams active",
            self.captures.len()
        );
        Ok(())
    }

    /// Hand every capture that is not waiting for a restart to `start_one`.
    /// Split out of [`Self::start`] so a test can run the skip rule
    /// without a sound device: a missing capture must never reach the
    /// start action — no search, no open, only a debug line. A capture that
    /// fails to start waits for a restart too, so choosing its card tries
    /// again.
    fn start_captures(
        &mut self,
        mut start_one: impl FnMut(&mut AudioCaptureStream) -> Result<(), AudioError>,
    ) {
        for capture in self.captures.values_mut() {
            if capture.stopped_pending_restart {
                debug!(
                    "[audio-pipeline] capture '{}' is missing: not started",
                    capture.card_name
                );
                continue;
            }
            if start_one(capture).is_err() {
                // Searched for again when the card is chosen, like a
                // missing one: its sound may only have been late.
                capture.stopped_pending_restart = true;
            }
        }
    }

    /// Switch the active audio source to the specified device.
    /// Only swaps the ring buffer — no stop/start gap. All captures stay running.
    pub fn set_active_device(&mut self, device_name: &str) -> Result<(), AudioError> {
        // If already active, do nothing
        if self.active_device.as_deref() == Some(device_name) {
            return Ok(());
        }

        // Swap the ring buffer so playback reads from this device (zero-gap switch).
        // Capture streams win over external sources on a name collision.
        let ring = if let Some(active_capture) = self.captures.get(device_name) {
            active_capture.ring_buffer()
        } else if let Some(ring) = self.external_sources.get(device_name) {
            Arc::clone(ring)
        } else {
            warn!("[audio-pipeline] unknown device '{}' for audio switch", device_name);
            return Err(AudioError::NoCaptureDevice(format!("Device '{}' not found", device_name)));
        };

        // Empty the ring BEFORE the player gets it: sound the new source
        // collected during an earlier stint (or while it sat inactive) is
        // old, and must not be played after the switch (row W6).
        ring.clear();

        if let Some(ref mut playback) = self.playback {
            playback.set_ring_buffer(ring);
        }

        info!("[audio-pipeline] switched active audio to '{}'", device_name);
        self.active_device = Some(device_name.to_string());

        Ok(())
    }

    /// Close one registered capture's stream — the capture card's sound was
    /// lost with the card. The capture remembers it was stopped this way, so
    /// [`Self::restart_capture`] reopens it only when the card is chosen
    /// again; if it was the active device, the pipeline forgets it, so a
    /// later [`Self::set_active_device`] with the same name really switches.
    /// When the stopped capture was the active device, the player gets a
    /// new empty ring at once, so the rest of its sound is never played.
    /// An unknown name does nothing.
    pub fn stop_capture(&mut self, name: &str) {
        let Some(capture) = self.captures.get_mut(name) else {
            return;
        };
        let had_stream = capture
            .stream
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_some();
        let _ = capture.stop();
        if had_stream {
            capture.stopped_pending_restart = true;
        }
        if self.active_device.as_deref() == Some(name) {
            // The player gets a new empty ring at once, so the rest of
            // the stopped capture's sound is never played (row W5).
            if let Some(ref playback) = self.playback {
                playback.set_ring_buffer(silence_ring());
            }
            self.active_device = None;
        }
    }

    /// Restart one registered capture's sound after its card was lost and
    /// chosen again, or once a card that was missing at start-up is back
    /// and chosen ([`Self::add_missing_capture`]).
    ///
    /// `video_path` is the card's path (the by-id link or the video node)
    /// when it is known: the restart then finds the sound card on the same
    /// USB device ([`usb_sound_card`]) and, for a node that is not on USB,
    /// runs the old name detection. Without a path the USB lookup answers
    /// "no sound card yet" and no detection runs.
    ///
    /// Does something only when [`Self::stop_capture`] closed its stream,
    /// its stream is still there but no longer active (it died by an
    /// error), or it never had one because it was registered missing or
    /// failed to start. The
    /// name searched for comes first from the by-hand name, then the USB
    /// sound card, then the stored name, then — only for a node not on
    /// USB — the old detection ([`restart_input_name`]). The search is
    /// exact (see [`alsa_device_matches`]) and never falls back to the
    /// default input, which may be the user's microphone. On any error the
    /// capture stays marked stopped, so the next choice retries, and no
    /// stream is left open. An unknown name does nothing.
    pub fn restart_capture(
        &mut self,
        name: &str,
        video_path: Option<&str>,
    ) -> Result<(), AudioError> {
        // No path: the USB lookup cannot say anything ("not yet"), and no
        // detection runs.
        let usb_lookup = move || match video_path {
            Some(path) => usb_sound_card(Path::new("/sys/class"), Path::new(path)),
            None => UsbSound::NoSoundCardYet,
        };
        let detect = move || match video_path {
            Some(path) => auto_detect_alsa_device(path),
            None => None,
        };
        self.restart_capture_inner(
            name,
            find_strict_input_device_checked,
            usb_lookup,
            detect,
        )
    }

    /// The body of [`Self::restart_capture`], with the device search, the
    /// USB sound card lookup and the old detection taken as parameters so
    /// tests can pass fakes and never touch a sound device.
    fn restart_capture_inner(
        &mut self,
        name: &str,
        find_device: impl Fn(&cpal::Host, &str) -> Result<cpal::Device, AudioError>,
        usb_lookup: impl FnOnce() -> UsbSound,
        detect: impl FnOnce() -> Option<String>,
    ) -> Result<(), AudioError> {
        let Some(capture) = self.captures.get_mut(name) else {
            return Ok(());
        };

        // Only a capture stopped by stop_capture, or one whose stream is
        // still there but no longer active (it died by an error), is
        // restarted; one registered missing or that failed to start is
        // marked the same way. A running capture stays untouched.
        let stream_present = capture
            .stream
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_some();
        if !capture.stopped_pending_restart && !(stream_present && !capture.is_active()) {
            return Ok(());
        }

        // From here on every error path keeps the flag set, so the next
        // choice retries instead of leaving the card silent forever.
        capture.stopped_pending_restart = true;

        // Close what is left before searching: a stream that died by an
        // error is still installed, and no stream may be left open on any
        // exit path.
        let _ = capture.stop();

        // The name searched for comes first from the by-hand name, then
        // the USB sound card, then the stored name, then — only for a node
        // not on USB — the old detection. A restart must use the card's
        // own sound device: without any of them there is nothing to search
        // for — fail before any device search rather than fall back to the
        // default input. A name from the USB lookup or the detection is
        // not stored in the capture: it is looked up again next time.
        let device_name =
            match restart_input_name(
                capture.by_hand_name.as_deref(),
                capture.input_device_name.as_deref(),
                usb_lookup,
                detect,
            ) {
                Some(device_name) => device_name,
                None => {
                    return Err(AudioError::NoCaptureDevice(format!(
                        "Capture '{}' has no input device name to restart with",
                        name
                    )));
                }
            };

        let host = cpal::default_host();
        let device = find_device(&host, &device_name)?;
        capture.start_on_device(device)?;

        capture.stopped_pending_restart = false;
        info!("[audio-pipeline] restarted capture '{}'", name);
        Ok(())
    }

    /// Registers (or replaces) the capture `name` with a stream that does
    /// nothing and with no input device name, and sets its active flag as
    /// given. For tests of other crates only (feature `test-support`): the
    /// capture loop's tests register it under a card's name, then lose the
    /// card and choose it again, and watch [`Self::has_capture_stream`] go
    /// from `true` to `false` — the loop's [`Self::stop_capture`] and
    /// [`Self::restart_capture`] at work. `active = false` marks a dead
    /// stream, like a card whose error callback has already fired. Neither
    /// function touches a sound device.
    #[cfg(feature = "test-support")]
    pub fn add_test_capture(&mut self, name: &str, active: bool) {
        let mut capture = AudioCaptureStream::new(
            name.to_string(),
            None,
            self.config.sample_rate,
            self.config.capture_latency_ms,
        );
        {
            let mut stream = capture
                .stream
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            *stream = Some(Box::new(TestCaptureStream));
        }
        {
            let mut active_flag = capture
                .active
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            *active_flag = active;
        }
        self.captures.insert(name.to_string(), capture);
    }

    /// Installs a player that never starts. For tests of other crates only
    /// (feature `test-support`): the capture loop's tests need a player to
    /// read what a network source's sound would be played as, without
    /// opening a sound device. [`Self::read_test_playback`] reads from the
    /// ring the player has now. Neither function touches a sound device.
    #[cfg(feature = "test-support")]
    pub fn add_test_playback(&mut self) {
        self.playback = Some(AudioPlaybackStream::new(None));
    }

    /// Reads what the player would play now into `output`: the ring the
    /// player has now, as the real callback does — silence beyond what the
    /// ring holds. For tests of other crates only (feature `test-support`).
    /// Touches no sound device.
    #[cfg(feature = "test-support")]
    pub fn read_test_playback(&self, output: &mut [i16]) {
        let Some(playback) = &self.playback else {
            return;
        };
        let ring = playback
            .shared
            .ring_buffer
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        ring.read(output);
    }

    /// Whether the capture `name` holds a stream. For tests of other crates
    /// only (feature `test-support`): false once [`Self::stop_capture`] or a
    /// [`Self::restart_capture`] has closed it. Touches no sound device.
    #[cfg(feature = "test-support")]
    pub fn has_capture_stream(&self, name: &str) -> bool {
        self.captures
            .get(name)
            .map(|capture| {
                capture
                    .stream
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .is_some()
            })
            .unwrap_or(false)
    }

    /// The restart the capture loop's tests use (feature `test-support`):
    /// the same body as [`Self::restart_capture`] — a stopped test capture
    /// is closed before the search — but the device search always fails, the
    /// USB lookup answers "no sound card yet" and no detection runs, so a
    /// loop test can never reach the computer's sound cards. An unknown name
    /// still does nothing; a running capture still stays untouched.
    #[cfg(feature = "test-support")]
    pub fn restart_test_capture(&mut self, name: &str) -> Result<(), AudioError> {
        fn never_find(_host: &cpal::Host, name: &str) -> Result<cpal::Device, AudioError> {
            Err(AudioError::NoCaptureDevice(format!("Device '{}' not found", name)))
        }
        self.restart_capture_inner(name, never_find, || UsbSound::NoSoundCardYet, || None)
    }

    pub fn stop(&mut self) {
        for capture in self.captures.values_mut() {
            let _ = capture.stop();
        }

        if let Some(ref mut playback) = self.playback {
            let _ = playback.stop();
        }

        info!("[audio-pipeline] stopped");
    }

    pub fn is_active(&self) -> bool {
        self.playback.as_ref().map(|p| p.is_active()).unwrap_or(false)
            || self.active_device.is_some()
    }

    pub fn capture_count(&self) -> usize {
        self.captures.len()
    }

    /// Get the name of the currently active audio device.
    pub fn active_device_name(&self) -> Option<&str> {
        self.active_device.as_deref()
    }

    pub fn update_config(&mut self, new_config: AudioConfig) {
        let was_enabled = self.config.enabled;
        self.config = new_config;

        if !self.config.enabled && was_enabled {
            self.stop();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sound_convert::{PLAYER_CHANNELS, SampleKind, SoundFormat, ToPlayer};
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn ring_buffer_new_is_empty() {
        let rb = RingBuffer::new(1024);
        assert_eq!(rb.available(), 0);
        assert_eq!(rb.free_space(), 1024);
    }

    #[test]
    fn ring_buffer_write_and_read() {
        let rb = RingBuffer::new(1024);
        let samples: Vec<i16> = (0..512).map(|i| i as i16).collect();
        let written = rb.write(&samples);
        assert_eq!(written, 512);
        assert_eq!(rb.available(), 512);

        let mut output = vec![0i16; 512];
        let read = rb.read(&mut output);
        assert_eq!(read, 512);
        assert_eq!(output, samples);
    }

    #[test]
    fn ring_buffer_read_empty_produces_silence() {
        let rb = RingBuffer::new(1024);
        let mut output = vec![-1i16; 100];
        let read = rb.read(&mut output);
        assert_eq!(read, 100);
        assert!(output.iter().all(|&s| s == 0));
    }

    #[test]
    fn ring_buffer_fills_and_wraps() {
        let rb = RingBuffer::new(256);
        let samples: Vec<i16> = (0..512).map(|i| i as i16).collect();
        let written = rb.write(&samples);
        assert!(written <= 512);
        assert_eq!(rb.available(), 256);

        let mut output = vec![0i16; 256];
        rb.read(&mut output);
        assert_eq!(output.len(), 256);
        assert_eq!(output[0], 256);
    }

    #[test]
    fn ring_buffer_partial_read() {
        let rb = RingBuffer::new(1024);
        let samples: Vec<i16> = (0..256).map(|i| i as i16).collect();
        rb.write(&samples);

        let mut output = vec![0i16; 128];
        let read = rb.read(&mut output);
        assert_eq!(read, 128);
        assert_eq!(rb.available(), 128);

        let mut output2 = vec![0i16; 128];
        let read2 = rb.read(&mut output2);
        assert_eq!(read2, 128);
        assert_eq!(rb.available(), 0);
    }

    #[test]
    fn ring_buffer_multiple_writes_and_reads() {
        let rb = RingBuffer::new(512);

        let batch1: Vec<i16> = (0..100).map(|i| i as i16).collect();
        rb.write(&batch1);

        let batch2: Vec<i16> = (100..200).map(|i| i as i16).collect();
        rb.write(&batch2);

        let mut output = vec![0i16; 200];
        let read = rb.read(&mut output);
        assert_eq!(read, 200);
        assert_eq!(&output[0..100], &batch1[..]);
        assert_eq!(&output[100..200], &batch2[..]);
    }

    /// Fills `output` with a marker so any sample the ring does not hand out
    /// is visible as the marker still being there.
    fn marked_output(len: usize) -> Vec<i16> {
        vec![MARKER; len]
    }

    /// A value no real sample has, so "untouched" is easy to see.
    const MARKER: i16 = -999;

    /// Row R1 and R2: a partial read of a full buffer fills the end of the
    /// output with silence and clears `full`, so `available()` is right and
    /// the next read hands out only new sound, never old sound again.
    #[test]
    fn ring_buffer_partial_read_of_a_full_ring_clears_full_and_fills_the_tail() {
        let rb = RingBuffer::new(64);
        let samples: Vec<i16> = (0..64).map(|i| i as i16).collect();
        rb.write(&samples);
        assert_eq!(rb.available(), 64);

        let mut output = marked_output(32);
        assert_eq!(rb.read(&mut output), 32);
        assert_eq!(&output[..32], &samples[..32]);

        // The ring is no longer full: only the 32 samples still held are
        // available, not the whole capacity.
        assert_eq!(rb.available(), 32, "a partial read must clear full");

        // The second read asks for more than is left: the rest, then silence.
        let mut output2 = marked_output(48);
        assert_eq!(rb.read(&mut output2), 32);
        assert_eq!(&output2[..32], &samples[32..]);
        assert!(
            output2[32..].iter().all(|&s| s == 0),
            "the end of the output must be silence, not old sound or the marker"
        );
    }

    /// Row R3: after a partial read of a full buffer, a write that fits drops
    /// no sample too many and keeps the order.
    #[test]
    fn ring_buffer_write_after_a_partial_read_drops_no_sample_too_many() {
        let rb = RingBuffer::new(64);
        let samples: Vec<i16> = (0..64).map(|i| i as i16).collect();
        rb.write(&samples);

        let mut output = marked_output(32);
        assert_eq!(rb.read(&mut output), 32);

        // 32 samples are held, 32 slots are free; a write of 16 fits.
        let more: Vec<i16> = (64..80).map(|i| i as i16).collect();
        assert_eq!(rb.write(&more), 16);
        assert_eq!(rb.available(), 48);

        let mut rest = marked_output(48);
        assert_eq!(rb.read(&mut rest), 48);
        let mut expected = samples[32..].to_vec();
        expected.extend_from_slice(&more);
        assert_eq!(rest, expected, "the write must drop nothing and keep the order");
    }

    /// Row R1: a read longer than the data fills the rest of the output with
    /// silence, also when the data wraps around the end of the buffer.
    #[test]
    fn ring_buffer_read_longer_than_the_data_fills_the_tail_with_silence() {
        // Simple case: less data than the output.
        let rb = RingBuffer::new(64);
        rb.write(&[7i16; 5]);
        let mut output = marked_output(20);
        assert_eq!(rb.read(&mut output), 5);
        assert_eq!(&output[..5], &[7i16; 5]);
        assert!(output[5..].iter().all(|&s| s == 0), "the tail must be silence");

        // The data wraps around the end of the buffer.
        let rb = RingBuffer::new(64);
        rb.write(&[1i16; 60]);
        let mut out = vec![0i16; 60];
        assert_eq!(rb.read(&mut out), 60); // empties it; read_pos is now 60
        rb.write(&[2i16; 8]); // wraps: positions 60..64, then 0..4
        let mut output = marked_output(20);
        assert_eq!(rb.read(&mut output), 8);
        assert_eq!(&output[..8], &[2i16; 8]);
        assert!(output[8..].iter().all(|&s| s == 0), "the tail must be silence");
    }

    /// Samples arrive as whole stereo frames, so the capacity is rounded up
    /// to an even number: with an odd capacity the drop count on overflow is
    /// odd and left and right swap.
    #[test]
    fn ring_buffer_rounds_an_odd_capacity_up_and_keeps_left_right_apart() {
        let rb = RingBuffer::new(65);
        assert_eq!(rb.capacity % 2, 0, "an odd capacity must be rounded up to even");
        assert!(rb.capacity >= 64);

        // Overflow the ring repeatedly with (left, right) pairs, left
        // positive and right negative. Every read must still start with a
        // left sample.
        for counter in 1i16..11 {
            let batch: Vec<i16> = (0..50).flat_map(|_| [counter, -counter]).collect();
            rb.write(&batch); // 100 samples, more than the capacity
        }
        let mut output = vec![0i16; rb.capacity];
        assert_eq!(rb.read(&mut output), rb.capacity);
        // The capacity is even, so the samples form whole pairs.
        for i in (0..output.len()).step_by(2) {
            assert!(
                output[i] > 0 && output[i + 1] < 0,
                "left and right swapped: pair is ({}, {})",
                output[i],
                output[i + 1]
            );
        }
    }

    /// A write longer than the capacity keeps the newest samples; the return
    /// value stays as today: all samples given.
    #[test]
    fn ring_buffer_write_longer_than_the_capacity_keeps_the_newest_samples() {
        let rb = RingBuffer::new(64);
        let samples: Vec<i16> = (0..200).map(|i| i as i16).collect();
        assert_eq!(rb.write(&samples), 200);
        assert_eq!(rb.available(), 64);

        let mut output = marked_output(64);
        assert_eq!(rb.read(&mut output), 64);
        assert_eq!(output, &samples[136..200], "the newest 64 samples must stay");
    }

    /// Row R5: `clear()` empties the ring — empty, half-full, full and
    /// wrapped alike — and the next read is silence.
    #[test]
    fn ring_buffer_clear_empties_the_ring() {
        // Empty ring.
        let rb = RingBuffer::new(64);
        rb.clear();
        assert_eq!(rb.available(), 0);

        // Half full.
        let rb = RingBuffer::new(64);
        rb.write(&[1i16; 32]);
        rb.clear();
        assert_eq!(rb.available(), 0);
        let mut output = marked_output(10);
        assert_eq!(rb.read(&mut output), 10);
        assert!(output.iter().all(|&s| s == 0), "after clear a read is silence");

        // Full.
        let rb = RingBuffer::new(64);
        rb.write(&[3i16; 64]);
        rb.clear();
        assert_eq!(rb.available(), 0);
        assert_eq!(rb.free_space(), 64);

        // Wrapped: read some, write more so the positions wrap around.
        let rb = RingBuffer::new(64);
        rb.write(&[4i16; 60]);
        let mut out = vec![0i16; 60];
        rb.read(&mut out);
        rb.write(&[5i16; 40]); // wraps around the end
        rb.clear();
        assert_eq!(rb.available(), 0);
        let mut output = marked_output(10);
        assert_eq!(rb.read(&mut output), 10);
        assert!(output.iter().all(|&s| s == 0));

        // The ring still works after clear.
        rb.write(&[6i16; 8]);
        let mut output = vec![0i16; 8];
        assert_eq!(rb.read(&mut output), 8);
        assert_eq!(output, vec![6i16; 8]);
    }

    /// A tiny fixed-seed generator (xorshift64), so the random series test is
    /// deterministic without a new dependency.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
    }

    /// Row R6: over a long pseudo-random series of writes and reads of many
    /// lengths — 0 included — the ring gives exactly the same outputs,
    /// return values and `available()` as a simple reference model on a
    /// `VecDeque<i16>` that drops the oldest samples. Block copying must be
    /// indistinguishable from sample-by-sample copying.
    #[test]
    fn ring_buffer_matches_a_reference_model_over_a_long_random_series() {
        const CAP: usize = 300;
        let rb = RingBuffer::new(CAP);
        let mut model: std::collections::VecDeque<i16> = std::collections::VecDeque::new();
        let mut rng = Rng(0x2545_F491_4F6C_DD1D);

        for step in 0..20_000u64 {
            let write = (rng.next() % 400) as usize;
            if write > 0 {
                let samples: Vec<i16> = (0..write)
                    .map(|_| (rng.next() % 20_001) as i16 - 10_000)
                    .collect();
                assert_eq!(rb.write(&samples), write);
                for s in &samples {
                    model.push_back(*s);
                }
                // The ring holds the newest `CAP` samples; the model drops
                // the oldest ones the same way.
                while model.len() > CAP {
                    model.pop_front();
                }
            }

            let read = (rng.next() % 400) as usize; // 0 included
            let mut output = marked_output(read);
            let got = rb.read(&mut output);
            // An empty ring hands out silence for the whole output (row R4),
            // so the return value is the output length there; otherwise it is
            // the number of samples taken.
            let copied = model.len().min(read);
            let want = if model.is_empty() { read } else { copied };
            assert_eq!(got, want, "step {step}: read return value");
            assert_eq!(
                &output[..copied],
                &model.iter().take(copied).copied().collect::<Vec<_>>()[..],
                "step {step}: read contents"
            );
            assert!(output[copied..].iter().all(|&s| s == 0), "step {step}: tail must be silence");
            model.drain(..copied);

            assert_eq!(rb.available(), model.len(), "step {step}: available()");
            assert_eq!(rb.free_space(), CAP - model.len(), "step {step}: free_space()");
        }
    }

    #[test]
    fn audio_pipeline_new_with_disabled_config() {
        let config = AudioConfig {
            enabled: false,
            ..AudioConfig::default()
        };
        let pipeline = AudioPipeline::new(config);
        assert!(!pipeline.is_active());
        assert_eq!(pipeline.capture_count(), 0);
    }

    #[test]
    fn audio_pipeline_add_capture_without_start() {
        let config = AudioConfig::default();
        let mut pipeline = AudioPipeline::new(config);

        let result = pipeline.add_capture("Test Device", None);
        assert!(result.is_ok());
        assert_eq!(pipeline.capture_count(), 1);
        assert!(!pipeline.is_active());
    }

    #[test]
    fn audio_pipeline_add_capture_disabled_device() {
        let mut config = AudioConfig::default();
        config.per_device.insert(
            "Disabled Device".to_string(),
            DeviceAudioConfig {
                audio_enabled: Some(false),
                ..DeviceAudioConfig::default()
            },
        );

        let mut pipeline = AudioPipeline::new(config);
        let result = pipeline.add_capture("Disabled Device", None);
        assert!(result.is_ok());
        assert_eq!(pipeline.capture_count(), 0);
    }

    /// Build a pipeline with a manually installed playback stream. The cpal
    /// stream itself is never started (that needs a real device), so this is
    /// safe to run in unit tests.
    fn pipeline_with_playback() -> AudioPipeline {
        let mut pipeline = AudioPipeline::new(AudioConfig::default());
        pipeline.playback = Some(AudioPlaybackStream::new(None));
        pipeline
    }

    /// Read the ring buffer playback currently consumes (private field, same
    /// module — tests only).
    fn playback_ring(pipeline: &AudioPipeline) -> Arc<RingBuffer> {
        let playback = pipeline.playback.as_ref().expect("playback installed");
        Arc::clone(&playback.shared.ring_buffer.read().expect("ring lock"))
    }

    #[test]
    fn audio_pipeline_external_source_switch() {
        let mut pipeline = pipeline_with_playback();
        let ring = Arc::new(RingBuffer::new(960));
        pipeline.add_external_source("feed", Arc::clone(&ring));

        pipeline
            .set_active_device("feed")
            .expect("external source must activate");

        // Playback consumes exactly the registered ring — same Arc.
        assert!(Arc::ptr_eq(&playback_ring(&pipeline), &ring));
        assert_eq!(pipeline.active_device_name(), Some("feed"));
        // External sources are not capture streams.
        assert_eq!(pipeline.capture_count(), 0);
    }

    #[test]
    fn audio_pipeline_external_source_unknown_name() {
        let mut pipeline = pipeline_with_playback();
        let err = pipeline
            .set_active_device("missing")
            .expect_err("unknown name must fail");
        assert!(matches!(err, AudioError::NoCaptureDevice(_)));
    }

    #[test]
    fn audio_pipeline_external_source_removed() {
        let mut pipeline = pipeline_with_playback();
        let ring = Arc::new(RingBuffer::new(960));
        pipeline.add_external_source("feed", Arc::clone(&ring));

        pipeline.remove_external_source("feed");
        let err = pipeline
            .set_active_device("feed")
            .expect_err("removed source must fail");
        assert!(matches!(err, AudioError::NoCaptureDevice(_)));
    }

    #[test]
    fn audio_pipeline_external_source_removed_while_active() {
        let mut pipeline = pipeline_with_playback();
        let ring = Arc::new(RingBuffer::new(960));
        pipeline.add_external_source("feed", Arc::clone(&ring));
        pipeline
            .set_active_device("feed")
            .expect("external source must activate");

        pipeline.remove_external_source("feed");
        // The removed name is no longer active, so re-activating it must
        // fail instead of silently staying on the removed source.
        assert_eq!(pipeline.active_device_name(), None);
        let err = pipeline
            .set_active_device("feed")
            .expect_err("removed source must fail even after activation");
        assert!(matches!(err, AudioError::NoCaptureDevice(_)));
    }

    #[test]
    fn audio_pipeline_capture_wins_over_external_source_on_collision() {
        let mut pipeline = AudioPipeline::new(AudioConfig::default());
        pipeline.playback = Some(AudioPlaybackStream::new(None));

        pipeline.add_capture("dup", None).expect("capture add");
        let capture_ring = pipeline.captures["dup"].ring_buffer();
        pipeline.add_external_source("dup", Arc::new(RingBuffer::new(960)));

        pipeline.set_active_device("dup").expect("switch");

        // The capture stream's ring wins over the colliding external source.
        assert!(Arc::ptr_eq(&playback_ring(&pipeline), &capture_ring));
    }

    // ============================================================
    // AudioCaptureStream error handling and stop() (task 5, first half)
    // No sound device: a fake RunningStream is installed directly.
    // ============================================================

    /// Fake stream that records whether it was dropped and how often it was
    /// paused. `on_drop` runs inside `Drop`, mirroring a cpal stream whose
    /// worker thread calls the error callback while the stream is being
    /// dropped.
    struct FakeStream {
        dropped: Arc<AtomicBool>,
        pauses: Arc<AtomicUsize>,
        on_drop: Option<Arc<dyn Fn() + Send + Sync>>,
    }

    impl FakeStream {
        fn new() -> (Self, Arc<AtomicBool>, Arc<AtomicUsize>) {
            let dropped = Arc::new(AtomicBool::new(false));
            let pauses = Arc::new(AtomicUsize::new(0));
            let stream = FakeStream {
                dropped: Arc::clone(&dropped),
                pauses: Arc::clone(&pauses),
                on_drop: None,
            };
            (stream, dropped, pauses)
        }
    }

    /// A device that fails while its stream is being opened: the error
    /// callback runs before the stream is installed. It must stay marked
    /// inactive, or a restart would take it for a running stream.
    #[test]
    fn a_stream_that_fails_while_it_opens_is_not_active() {
        let stream = Mutex::new(None);
        let active = Arc::new(Mutex::new(false));
        let handler = StreamErrorHandler::new("test".to_string(), Arc::clone(&active));

        open_stream_and_activate(&stream, &active, || {
            let (fake, _dropped, _pauses) = FakeStream::new();
            handler.on_error(cpal::Error::new(cpal::ErrorKind::DeviceNotAvailable));
            Ok(Box::new(fake))
        })
        .expect("the stream was opened");

        assert!(stream.lock().expect("stream lock").is_some());
        assert!(!*active.lock().expect("active lock"));
    }

    /// The two ordinary ways: opened is active, not opened is inactive.
    #[test]
    fn only_an_opened_stream_is_active() {
        let stream = Mutex::new(None);
        let active = Mutex::new(false);
        open_stream_and_activate(&stream, &active, || Err(AudioError::NoPlaybackDevice))
            .expect_err("nothing was opened");
        assert!(stream.lock().expect("stream lock").is_none());
        assert!(!*active.lock().expect("active lock"));

        open_stream_and_activate(&stream, &active, || Ok(Box::new(FakeStream::new().0)))
            .expect("the stream was opened");
        assert!(stream.lock().expect("stream lock").is_some());
        assert!(*active.lock().expect("active lock"));
    }

    impl RunningStream for FakeStream {
        fn pause(&self) {
            self.pauses.fetch_add(1, Ordering::SeqCst);
        }
    }

    impl Drop for FakeStream {
        fn drop(&mut self) {
            if let Some(f) = &self.on_drop {
                f();
            }
            self.dropped.store(true, Ordering::SeqCst);
        }
    }

    /// Build a capture stream with a fake stream installed and `active` set
    /// to `initial_active`, without touching any cpal host. Returns the
    /// capture and the shared `active` flag so tests can wire a real
    /// `StreamErrorHandler` to the same mutex the capture uses.
    fn capture_with_fake_stream(
        stream: Box<dyn RunningStream>,
        initial_active: bool,
    ) -> (AudioCaptureStream, Arc<Mutex<bool>>) {
        let capture = AudioCaptureStream::new("fake-card".to_string(), None, 48_000, 20);
        *capture.stream.lock().expect("stream lock") = Some(stream);
        let active = Arc::clone(&capture.active);
        *active.lock().expect("active lock") = initial_active;
        (capture, active)
    }

    #[test]
    fn stop_closes_the_stream_after_an_error_cleared_active() {
        // An unplugged device makes the error callback set `active` to false
        // before anyone calls stop(). stop() must still close the stream.
        let (fake, dropped, pauses) = FakeStream::new();
        let (mut capture, active) = capture_with_fake_stream(Box::new(fake), true);
        let handler = StreamErrorHandler::new("fake-card".to_string(), Arc::clone(&active));

        // Simulate the callback having already fired: active is false, the
        // stream is still installed.
        handler.on_error(cpal::Error::new(cpal::ErrorKind::DeviceNotAvailable));
        assert!(!capture.is_active());

        capture.stop().expect("stop must succeed");
        assert!(dropped.load(Ordering::SeqCst), "stop() must drop the dead stream");
        assert_eq!(pauses.load(Ordering::SeqCst), 1, "stop() must pause before dropping");
    }

    #[test]
    fn stop_does_not_deadlock_when_drop_runs_the_error_callback() {
        // Dropping a cpal stream joins its worker thread, which may sit in
        // the error callback waiting for the `active` lock. stop() must hold
        // no lock while dropping. Run stop() on its own thread and give up
        // after 5 s so a deadlock fails the test instead of hanging it.
        let (mut fake, _dropped, _pauses) = FakeStream::new();

        // Build the capture first so the handler shares its `active` mutex.
        let (mut capture, active) =
            capture_with_fake_stream(Box::new(FakeStream::new().0), true);
        let handler = Arc::new(StreamErrorHandler::new(
            "fake-card".to_string(),
            Arc::clone(&active),
        ));

        let drop_handler = Arc::clone(&handler);
        fake.on_drop = Some(Arc::new(move || {
            // Mirrors cpal teardown: the worker thread runs the error
            // callback, which takes the `active` lock. If stop() held that
            // lock across the drop, this join would hang forever.
            let inner = Arc::clone(&drop_handler);
            std::thread::spawn(move || {
                inner.on_error(cpal::Error::new(cpal::ErrorKind::DeviceNotAvailable));
            })
            .join()
            .expect("error-callback thread must not deadlock");
        }));
        *capture.stream.lock().expect("stream lock") = Some(Box::new(fake));

        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let result = capture.stop();
            let _ = tx.send(result.is_ok());
        });
        match rx.recv_timeout(Duration::from_secs(5)) {
            Ok(true) => {}
            Ok(false) => panic!("stop() returned an error"),
            Err(_) => panic!("stop() deadlocked (timed out after 5 s)"),
        }
        // `active` is the same Arc the stopped capture used.
        assert!(!*active.lock().expect("active lock"));
    }

    #[test]
    fn first_error_deactivates_and_later_errors_throttle() {
        let active = Arc::new(Mutex::new(true));
        let handler = StreamErrorHandler::new("fake-card".to_string(), Arc::clone(&active));

        // First real error: logged once, sets active to false.
        handler.on_error(cpal::Error::new(cpal::ErrorKind::DeviceNotAvailable));
        assert!(!*active.lock().expect("active lock"));

        // Second real error: no lock taken while it waits at least 100 ms.
        let start = std::time::Instant::now();
        handler.on_error(cpal::Error::new(cpal::ErrorKind::DeviceNotAvailable));
        assert!(
            start.elapsed() >= Duration::from_millis(100),
            "further errors must sleep ~100 ms, took {:?}",
            start.elapsed()
        );
    }

    #[test]
    fn underrun_error_is_harmless_and_does_not_wait() {
        let active = Arc::new(Mutex::new(true));
        let handler = StreamErrorHandler::new("fake-card".to_string(), Arc::clone(&active));

        let start = std::time::Instant::now();
        handler.on_error(cpal::Error::new(cpal::ErrorKind::Xrun));
        assert!(start.elapsed() < Duration::from_millis(100));
        assert!(*active.lock().expect("active lock"), "underrun must not deactivate");

        // An underrun after a real error must not consume the throttle slot.
        handler.on_error(cpal::Error::new(cpal::ErrorKind::DeviceNotAvailable));
        assert!(!*active.lock().expect("active lock"));
        let start = std::time::Instant::now();
        handler.on_error(cpal::Error::new(cpal::ErrorKind::Xrun));
        assert!(start.elapsed() < Duration::from_millis(100));
    }

    #[test]
    fn device_changed_and_realtime_denied_keep_the_stream_active_and_do_not_wait() {
        // P3: a changed audio route (DeviceChanged) and a refused real-time
        // priority (RealtimeDenied) are news, not a dead stream. The player
        // goes on, so the stream stays active and the handler returns at once.
        let active = Arc::new(Mutex::new(true));
        let handler = StreamErrorHandler::new("fake-card".to_string(), Arc::clone(&active));

        for kind in [cpal::ErrorKind::DeviceChanged, cpal::ErrorKind::RealtimeDenied] {
            let start = std::time::Instant::now();
            handler.on_error(cpal::Error::new(kind));
            assert!(
                start.elapsed() < Duration::from_millis(100),
                "{:?} is news and must not wait",
                kind
            );
            assert!(
                *active.lock().expect("active lock"),
                "{:?} must not deactivate the stream",
                kind
            );
        }
    }

    #[test]
    fn news_kinds_are_not_the_first_error() {
        // P3: news does not consume the throttle slot. A real error after
        // news is still the first real error: it deactivates the stream and
        // is reported at once (no 100 ms wait).
        let active = Arc::new(Mutex::new(true));
        let handler = StreamErrorHandler::new("fake-card".to_string(), Arc::clone(&active));

        handler.on_error(cpal::Error::new(cpal::ErrorKind::DeviceChanged));
        handler.on_error(cpal::Error::new(cpal::ErrorKind::RealtimeDenied));
        handler.on_error(cpal::Error::new(cpal::ErrorKind::Xrun));
        assert!(
            *active.lock().expect("active lock"),
            "news must not deactivate the stream"
        );

        let start = std::time::Instant::now();
        handler.on_error(cpal::Error::new(cpal::ErrorKind::DeviceNotAvailable));
        assert!(
            !*active.lock().expect("active lock"),
            "a real error after news must deactivate the stream"
        );
        assert!(
            start.elapsed() < Duration::from_millis(100),
            "the first real error must be reported at once, took {:?}",
            start.elapsed()
        );
    }

    #[test]
    fn every_other_kind_deactivates() {
        // P3: every kind that is not news is a real error. The first one
        // deactivates the stream and is reported at once (not throttled).
        let real_kinds = [
            cpal::ErrorKind::DeviceBusy,
            cpal::ErrorKind::DeviceNotAvailable,
            cpal::ErrorKind::HostUnavailable,
            cpal::ErrorKind::InvalidInput,
            cpal::ErrorKind::PermissionDenied,
            cpal::ErrorKind::ResourceExhausted,
            cpal::ErrorKind::StreamInvalidated,
            cpal::ErrorKind::UnsupportedConfig,
            cpal::ErrorKind::UnsupportedOperation,
            cpal::ErrorKind::BackendError,
            cpal::ErrorKind::Other,
        ];
        for kind in real_kinds {
            let active = Arc::new(Mutex::new(true));
            let handler = StreamErrorHandler::new("fake-card".to_string(), Arc::clone(&active));
            let start = std::time::Instant::now();
            handler.on_error(cpal::Error::new(kind));
            assert!(
                start.elapsed() < Duration::from_millis(100),
                "{:?} is a real error and its first report must not wait",
                kind
            );
            assert!(
                !*active.lock().expect("active lock"),
                "{:?} must deactivate the stream",
                kind
            );
        }
    }

    #[test]
    fn stop_twice_is_fine() {
        let (fake, dropped, _) = FakeStream::new();
        let (mut capture, _active) = capture_with_fake_stream(Box::new(fake), true);

        capture.stop().expect("first stop");
        assert!(dropped.load(Ordering::SeqCst));
        capture.stop().expect("second stop must be a no-op");
    }

    // ============================================================
    // AudioPlaybackStream stop() and error handling (task C2, row R7)
    // No sound device: a fake RunningStream is installed directly.
    // ============================================================

    /// Build a playback stream with a fake stream installed and `active`
    /// set to `initial_active`, without touching any cpal host. Returns
    /// the playback and its shared `active` flag, so tests can wire the
    /// same `StreamErrorHandler` the start callback uses.
    fn playback_with_fake_stream(
        stream: Box<dyn RunningStream>,
        initial_active: bool,
    ) -> (AudioPlaybackStream, Arc<Mutex<bool>>) {
        let playback = AudioPlaybackStream::new(None);
        *playback.shared.stream.lock().expect("stream lock") = Some(stream);
        let active = Arc::clone(&playback.shared.active);
        *active.lock().expect("active lock") = initial_active;
        (playback, active)
    }

    #[test]
    fn playback_stop_closes_the_stream_after_an_error_cleared_active() {
        // A failed device makes the error callback set `active` to false
        // before anyone calls stop(). stop() must still close the stream
        // (row R7: the capture stream got this in T5e; the player too).
        let (fake, dropped, pauses) = FakeStream::new();
        let (mut playback, active) = playback_with_fake_stream(Box::new(fake), true);
        let handler = StreamErrorHandler::new("audio-playback".to_string(), Arc::clone(&active));

        // Simulate the callback having already fired: active is false, the
        // stream is still installed.
        handler.on_error(cpal::Error::new(cpal::ErrorKind::DeviceNotAvailable));
        assert!(!playback.is_active());

        playback.stop().expect("stop must succeed");
        assert!(dropped.load(Ordering::SeqCst), "stop() must drop the dead stream");
        assert_eq!(pauses.load(Ordering::SeqCst), 1, "stop() must pause before dropping");
    }

    #[test]
    fn playback_stop_does_not_deadlock_when_drop_runs_the_error_callback() {
        // Dropping a cpal stream joins its worker thread, which may sit in
        // the error callback waiting for the `active` lock. stop() must
        // hold no lock while dropping. Run stop() on its own thread and
        // give up after 5 s so a deadlock fails the test instead of
        // hanging it (same bound as the capture's deadlock test).
        let (mut fake, _dropped, _pauses) = FakeStream::new();

        // Build the playback first so the handler shares its `active` mutex.
        let (mut playback, active) =
            playback_with_fake_stream(Box::new(FakeStream::new().0), true);
        let handler = Arc::new(StreamErrorHandler::new(
            "audio-playback".to_string(),
            Arc::clone(&active),
        ));

        let drop_handler = Arc::clone(&handler);
        fake.on_drop = Some(Arc::new(move || {
            // Mirrors cpal teardown: the worker thread runs the error
            // callback, which takes the `active` lock. If stop() held
            // that lock across the drop, this join would hang forever.
            let inner = Arc::clone(&drop_handler);
            std::thread::spawn(move || {
                inner.on_error(cpal::Error::new(cpal::ErrorKind::DeviceNotAvailable));
            })
            .join()
            .expect("error-callback thread must not deadlock");
        }));
        *playback.shared.stream.lock().expect("stream lock") = Some(Box::new(fake));

        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let result = playback.stop();
            let _ = tx.send(result.is_ok());
        });
        match rx.recv_timeout(Duration::from_secs(5)) {
            Ok(true) => {}
            Ok(false) => panic!("stop() returned an error"),
            Err(_) => panic!("stop() deadlocked (timed out after 5 s)"),
        }
        // `active` is the same Arc the stopped playback used.
        assert!(!*active.lock().expect("active lock"));
    }

    #[test]
    fn playback_stop_twice_is_fine() {
        let (fake, dropped, _) = FakeStream::new();
        let (mut playback, _active) = playback_with_fake_stream(Box::new(fake), true);

        playback.stop().expect("first stop");
        assert!(dropped.load(Ordering::SeqCst));
        playback.stop().expect("second stop must be a no-op");
    }

    #[test]
    fn stopped_playback_is_not_active() {
        let (fake, _dropped, _pauses) = FakeStream::new();
        let (mut playback, _active) = playback_with_fake_stream(Box::new(fake), true);

        assert!(playback.is_active());
        playback.stop().expect("stop");
        assert!(!playback.is_active(), "a stopped player must answer is_active() = false");
    }

    // ============================================================
    // AudioPlaybackStream: shared state and a replaceable opener
    // (T12c task B1). No sound device: the opener is a fake.
    // ============================================================

    /// The ring a fake opener was handed, kept for the test to look at.
    type SeenRing = Arc<Mutex<Option<Arc<RwLock<Arc<RingBuffer>>>>>>;
    /// The `retry` flag and the error handler a fake opener was handed.
    type SeenRequest = Arc<Mutex<Option<(bool, Arc<StreamErrorHandler>)>>>;

    /// A fake opener starts the player exactly as the real one does:
    /// active, a stream installed, and the opener got the player's own
    /// ring — the state a reopen thread will need (T12c).
    #[test]
    fn a_fake_opener_starts_the_player_with_its_own_ring() {
        let seen: SeenRing = Arc::new(Mutex::new(None));
        let seen_clone = Arc::clone(&seen);
        let mut playback = AudioPlaybackStream::with_opener(Arc::new(
            move |request: &OutputRequest| -> Result<Box<dyn RunningStream>, AudioError> {
                *seen_clone.lock().expect("seen lock") = Some(Arc::clone(&request.ring_buffer));
                Ok(Box::new(FakeStream::new().0))
            },
        ));

        playback.start().expect("start must succeed");

        assert!(playback.is_active(), "the player must be active after start");
        assert!(
            playback
                .shared
                .stream
                .lock()
                .expect("stream lock")
                .is_some(),
            "the opened stream must be installed"
        );
        let seen = seen
            .lock()
            .expect("seen lock")
            .clone()
            .expect("the opener must run");
        assert!(
            Arc::ptr_eq(&seen, &playback.shared.ring_buffer),
            "the opener must get the player's own ring"
        );
    }

    /// An opener that fails leaves the player inactive with no stream
    /// installed, and start() still answers Ok: the pipeline must go on and
    /// start the captures, and the watch thread keeps trying (P6).
    #[test]
    fn a_failing_opener_leaves_the_player_inactive() {
        let mut playback = AudioPlaybackStream::with_opener(Arc::new(
            |_request: &OutputRequest| -> Result<Box<dyn RunningStream>, AudioError> {
                Err(AudioError::NoPlaybackDevice)
            },
        ));

        playback.start().expect("start must succeed without an output");
        assert!(
            !playback.is_active(),
            "a failed open must leave the player inactive"
        );
        assert!(
            playback
                .shared
                .stream
                .lock()
                .expect("stream lock")
                .is_none(),
            "no stream may be installed after a failed open"
        );
    }

    // ============================================================
    // AudioPlaybackStream: the output is opened again by itself
    // (T12c task B2). No sound device: fake openers and FakeStream
    // only, and Reopener::step is driven by hand with made-up times.
    // No test sleeps and none depends on lucky timing.
    // ============================================================

    /// A player built with the given opener, plus a `Reopener` wired to the
    /// same shared state and a fresh `stopped` flag. Tests drive `step` by
    /// hand and call `set_ring_buffer` on the player they keep.
    fn reopener_with_opener(
        open: OpenOutput,
    ) -> (AudioPlaybackStream, Reopener, Arc<AtomicBool>) {
        let playback = AudioPlaybackStream::with_opener(open);
        let stopped = Arc::new(AtomicBool::new(false));
        let reopener = Reopener {
            shared: Arc::clone(&playback.shared),
            open: Arc::clone(&playback.open),
            stopped: Arc::clone(&stopped),
            pause: RetryPause::new(),
            waiting: false,
        };
        (playback, reopener, stopped)
    }

    /// Marks the installed output dead exactly as the error callback does:
    /// a real error clears `active`; the stream stays installed until the
    /// reopener drops it.
    fn mark_output_lost(playback: &AudioPlaybackStream) {
        let handler = StreamErrorHandler::new(
            "audio-playback".to_string(),
            Arc::clone(&playback.shared.active),
        );
        handler.on_error(cpal::Error::new(cpal::ErrorKind::DeviceNotAvailable));
    }

    /// P1/P2/P7: a lost output is dropped and the opener is not called yet;
    /// the failing tries then wait 1 s, 2 s, 4 s, 4 s ... after the first
    /// 500 ms.
    #[test]
    fn a_lost_output_is_dropped_and_the_tries_wait_longer_and_longer() {
        let opens = Arc::new(AtomicUsize::new(0));
        let opens_seen = Arc::clone(&opens);
        let (playback, mut reopener, _stopped) = reopener_with_opener(Arc::new(
            move |_request: &OutputRequest| -> Result<Box<dyn RunningStream>, AudioError> {
                opens_seen.fetch_add(1, Ordering::SeqCst);
                Err(AudioError::NoPlaybackDevice)
            },
        ));
        let (fake, dropped, pauses) = FakeStream::new();
        *playback.shared.stream.lock().expect("stream lock") = Some(Box::new(fake));
        *playback.shared.active.lock().expect("active lock") = true;
        mark_output_lost(&playback);
        assert!(!playback.is_active(), "the error callback must clear active");

        let t0 = std::time::Instant::now();
        // The first step finds the output lost: it drops the dead stream
        // and does not call the opener yet.
        assert_eq!(reopener.step(t0), Duration::from_millis(500));
        assert!(
            dropped.load(Ordering::SeqCst),
            "the dead stream must be dropped"
        );
        assert_eq!(pauses.load(Ordering::SeqCst), 1, "paused before the drop, like stop()");
        assert_eq!(
            opens.load(Ordering::SeqCst),
            0,
            "the first step must not call the opener"
        );

        // Every later step tries the opener once; the waits grow.
        assert_eq!(
            reopener.step(t0 + Duration::from_secs(1)),
            Duration::from_secs(1)
        );
        assert_eq!(
            reopener.step(t0 + Duration::from_secs(2)),
            Duration::from_secs(2)
        );
        assert_eq!(
            reopener.step(t0 + Duration::from_secs(4)),
            Duration::from_secs(4)
        );
        assert_eq!(
            reopener.step(t0 + Duration::from_secs(8)),
            Duration::from_secs(4),
            "4 s for ever"
        );
        assert_eq!(opens.load(Ordering::SeqCst), 4, "each waiting step tries once");
    }

    /// P4: sound that piled up in the ring while there was no output must
    /// be gone before the opener runs — no burst when the output returns.
    #[test]
    fn the_ring_is_emptied_before_the_opener_runs() {
        let seen: Arc<Mutex<Option<usize>>> = Arc::new(Mutex::new(None));
        let seen_seen = Arc::clone(&seen);
        let (playback, mut reopener, _stopped) = reopener_with_opener(Arc::new(
            move |request: &OutputRequest| -> Result<Box<dyn RunningStream>, AudioError> {
                let ring = request.ring_buffer.read().expect("ring lock");
                *seen_seen.lock().expect("seen lock") = Some(ring.available());
                Err(AudioError::NoPlaybackDevice)
            },
        ));
        // Old sound piles up while the output is lost.
        playback
            .shared
            .ring_buffer
            .read()
            .expect("ring lock")
            .write(&[1i16; 200]);

        let t0 = std::time::Instant::now();
        reopener.step(t0); // finds the output lost, does not try yet
        reopener.step(t0 + Duration::from_secs(1)); // the try

        assert_eq!(
            *seen.lock().expect("seen lock"),
            Some(0),
            "the ring must be empty when the opener runs"
        );
    }

    /// P4: sound written into the ring while the opener runs must be gone
    /// after the step — the new output plays from an empty ring.
    #[test]
    fn sound_written_while_the_opener_runs_is_gone_after_the_step() {
        let (playback, mut reopener, _stopped) = reopener_with_opener(Arc::new(
            move |request: &OutputRequest| -> Result<Box<dyn RunningStream>, AudioError> {
                request
                    .ring_buffer
                    .read()
                    .expect("ring lock")
                    .write(&[2i16; 150]);
                Ok(Box::new(FakeStream::new().0))
            },
        ));

        let t0 = std::time::Instant::now();
        reopener.step(t0);
        reopener.step(t0 + Duration::from_secs(1));

        assert_eq!(
            playback
                .shared
                .ring_buffer
                .read()
                .expect("ring lock")
                .available(),
            0,
            "the ring must be empty again after the step"
        );
        assert!(playback.is_active(), "the try must have installed the stream");
    }

    /// P4 with the locks: the ring lock must be free while the opener runs
    /// and after a failing try — the step never holds it across the open.
    #[test]
    fn a_failing_try_leaves_the_ring_lock_free() {
        let free_in_opener = Arc::new(AtomicBool::new(false));
        let free_seen = Arc::clone(&free_in_opener);
        let (playback, mut reopener, _stopped) = reopener_with_opener(Arc::new(
            move |request: &OutputRequest| -> Result<Box<dyn RunningStream>, AudioError> {
                // The opener takes the ring lock itself; if the step held
                // it across the open, this would fail.
                free_seen.store(
                    request.ring_buffer.try_write().is_ok(),
                    Ordering::SeqCst,
                );
                Err(AudioError::NoPlaybackDevice)
            },
        ));

        let t0 = std::time::Instant::now();
        reopener.step(t0);
        reopener.step(t0 + Duration::from_secs(1));

        assert!(
            free_in_opener.load(Ordering::SeqCst),
            "the ring lock must be free while the opener runs"
        );
        assert!(
            playback.shared.ring_buffer.try_read().is_ok(),
            "the ring lock must be free after a failing try"
        );
    }

    /// P7: the reopen request is a retry, and its handler stays quiet for
    /// 10 s from the step's `now` — an output that fails again at once logs
    /// nothing above debug.
    #[test]
    fn the_reopen_request_is_a_retry_with_a_handler_quiet_for_ten_seconds() {
        let seen: SeenRequest =
            Arc::new(Mutex::new(None));
        let seen_seen = Arc::clone(&seen);
        let (_playback, mut reopener, _stopped) = reopener_with_opener(Arc::new(
            move |request: &OutputRequest| -> Result<Box<dyn RunningStream>, AudioError> {
                *seen_seen.lock().expect("seen lock") =
                    Some((request.retry, Arc::clone(&request.error_handler)));
                Err(AudioError::NoPlaybackDevice)
            },
        ));

        let t0 = std::time::Instant::now();
        let t1 = t0 + Duration::from_secs(1);
        reopener.step(t0);
        reopener.step(t1);

        let (retry, handler) = seen
            .lock()
            .expect("seen lock")
            .clone()
            .expect("the opener must run");
        assert!(retry, "the reopen request must be a retry");
        assert!(
            handler.logs_quietly(t1),
            "quiet just after the step's now"
        );
        assert!(
            !handler.logs_quietly(t1 + Duration::from_secs(10)),
            "not quiet at now + 10 s"
        );
    }

    /// The first open's request is not a retry and its handler is never
    /// quiet — the open at program start logs as it always did (P6, P8).
    #[test]
    fn the_first_open_request_is_not_a_retry_and_is_never_quiet() {
        let seen: SeenRequest =
            Arc::new(Mutex::new(None));
        let seen_seen = Arc::clone(&seen);
        let mut playback = AudioPlaybackStream::with_opener(Arc::new(
            move |request: &OutputRequest| -> Result<Box<dyn RunningStream>, AudioError> {
                *seen_seen.lock().expect("seen lock") =
                    Some((request.retry, Arc::clone(&request.error_handler)));
                Ok(Box::new(FakeStream::new().0))
            },
        ));

        playback.start().expect("start must succeed");
        let t0 = std::time::Instant::now();
        let (retry, handler) = seen
            .lock()
            .expect("seen lock")
            .clone()
            .expect("the opener must run");
        assert!(!retry, "the first open must not be a retry");
        assert!(
            !handler.logs_quietly(t0),
            "the first open's handler is never quiet"
        );
        assert!(
            !handler.logs_quietly(t0 + Duration::from_secs(3600)),
            "never quiet, at any time"
        );
        playback.stop().expect("stop");
    }

    /// P3/P5: a later successful try installs the stream and the player is
    /// active; the opener gets the player's current ring, also after
    /// `set_ring_buffer` swapped it during the tries.
    #[test]
    fn a_later_successful_try_installs_the_stream_with_the_current_ring() {
        let seen: SeenRing = Arc::new(Mutex::new(None));
        let tries = Arc::new(AtomicUsize::new(0));
        let seen_seen = Arc::clone(&seen);
        let tries_seen = Arc::clone(&tries);
        let (playback, mut reopener, _stopped) = reopener_with_opener(Arc::new(
            move |request: &OutputRequest| -> Result<Box<dyn RunningStream>, AudioError> {
                *seen_seen.lock().expect("seen lock") = Some(Arc::clone(&request.ring_buffer));
                if tries_seen.fetch_add(1, Ordering::SeqCst) == 0 {
                    Err(AudioError::NoPlaybackDevice)
                } else {
                    Ok(Box::new(FakeStream::new().0))
                }
            },
        ));
        let (fake, _dropped, _pauses) = FakeStream::new();
        *playback.shared.stream.lock().expect("stream lock") = Some(Box::new(fake));
        *playback.shared.active.lock().expect("active lock") = true;
        mark_output_lost(&playback);

        let t0 = std::time::Instant::now();
        assert_eq!(reopener.step(t0), Duration::from_millis(500));
        // The source changes while there is no output (P5).
        let new_ring = Arc::new(RingBuffer::new(960));
        playback.set_ring_buffer(Arc::clone(&new_ring));

        // The first try fails; the wait grows to 1 s.
        assert_eq!(
            reopener.step(t0 + Duration::from_secs(1)),
            Duration::from_secs(1)
        );
        // The next try succeeds and installs the stream.
        assert_eq!(
            reopener.step(t0 + Duration::from_secs(2)),
            Duration::from_millis(500),
            "a successful try looks again in 500 ms"
        );
        assert!(playback.is_active(), "the player must be active after the reopen");
        assert!(
            playback
                .shared
                .stream
                .lock()
                .expect("stream lock")
                .is_some(),
            "the opened stream must be installed"
        );
        let seen = seen
            .lock()
            .expect("seen lock")
            .clone()
            .expect("the opener must run");
        assert!(
            Arc::ptr_eq(&seen, &playback.shared.ring_buffer),
            "the opener must get the player's current ring"
        );
        let ring = playback.shared.ring_buffer.read().expect("ring lock");
        assert!(
            Arc::ptr_eq(&ring, &new_ring),
            "the player must hold the ring swapped in during the tries"
        );
    }

    /// The dead stream must be dropped with no lock held: its `on_drop`
    /// takes both locks — exactly as a cpal stream's worker thread waits
    /// for `active` while the stream is dropped — and would fail if the
    /// reopener held either across the drop.
    #[test]
    fn the_dead_stream_is_dropped_with_no_lock_held() {
        let check_ran = Arc::new(AtomicBool::new(false));
        let check_passed = Arc::new(AtomicBool::new(false));
        let (playback, mut reopener, _stopped) = reopener_with_opener(Arc::new(
            |_request: &OutputRequest| -> Result<Box<dyn RunningStream>, AudioError> {
                Err(AudioError::NoPlaybackDevice)
            },
        ));
        let shared = Arc::clone(&playback.shared);
        let ran_seen = Arc::clone(&check_ran);
        let passed_seen = Arc::clone(&check_passed);
        let mut fake = FakeStream::new().0;
        fake.on_drop = Some(Arc::new(move || {
            let stream_free = shared.stream.try_lock().is_ok();
            let active_free = shared.active.try_lock().is_ok();
            ran_seen.store(true, Ordering::SeqCst);
            passed_seen.store(stream_free && active_free, Ordering::SeqCst);
        }));
        *playback.shared.stream.lock().expect("stream lock") = Some(Box::new(fake));
        *playback.shared.active.lock().expect("active lock") = true;
        mark_output_lost(&playback);

        reopener.step(std::time::Instant::now());

        assert!(
            check_ran.load(Ordering::SeqCst),
            "the dead stream's on_drop must run"
        );
        assert!(
            check_passed.load(Ordering::SeqCst),
            "both locks must be free while the stream is dropped"
        );
    }

    /// P10: `stopped` set while the opener runs — the fake opener itself
    /// does what `stop` does — so the stream it returns is dropped, not
    /// installed, and the player stays inactive. After `stopped`, no step
    /// ever calls the opener again.
    #[test]
    fn a_stream_that_opens_after_stop_is_dropped_not_installed() {
        // The channel endpoints are not `Sync`, so the opener (which must
        // be) captures them behind mutexes; the test holds the other ends.
        let (late_tx, late_rx) = std::sync::mpsc::channel::<()>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let late_tx = Mutex::new(late_tx);
        let release_rx = Mutex::new(release_rx);
        let opens = Arc::new(AtomicUsize::new(0));
        let opens_seen = Arc::clone(&opens);
        let (playback, mut reopener, stopped) = reopener_with_opener(Arc::new(
            move |_request: &OutputRequest| -> Result<Box<dyn RunningStream>, AudioError> {
                let n = opens_seen.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    // The first try runs while the opener is stopped by
                    // the test below; report the try, wait for the stop.
                    late_tx.lock().expect("late lock").send(()).expect("late send");
                    let _ = release_rx.lock().expect("release lock").recv_timeout(Duration::from_secs(5));
                }
                Ok(Box::new(FakeStream::new().0))
            },
        ));
        let (fake, _dropped, _pauses) = FakeStream::new();
        *playback.shared.stream.lock().expect("stream lock") = Some(Box::new(fake));
        *playback.shared.active.lock().expect("active lock") = true;
        mark_output_lost(&playback);

        let t0 = std::time::Instant::now();
        assert_eq!(reopener.step(t0), Duration::from_millis(500));

        // Run one step on its own thread: it calls the opener, which
        // blocks until the test has set `stopped` the way `stop` does.
        let reopener = Arc::new(Mutex::new(reopener));
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let step_reopener = Arc::clone(&reopener);
        std::thread::spawn(move || {
            let wait = step_reopener.lock().expect("reopener lock").step(t0 + Duration::from_secs(1));
            let _ = done_tx.send(wait);
        });

        late_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the opener must be reached");
        // What `stop` does: the flag under the `stream` lock.
        {
            let _s = playback.shared.stream.lock().expect("stream lock");
            stopped.store(true, Ordering::SeqCst);
        }
        release_tx.send(()).expect("release the opener");

        let wait = done_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the step must finish");
        assert_eq!(wait, Duration::from_millis(500), "the stopped step looks again");
        assert!(
            !playback.is_active(),
            "the player must stay inactive after a stopped reopen"
        );
        assert!(
            playback
                .shared
                .stream
                .lock()
                .expect("stream lock")
                .is_none(),
            "the late stream must not be installed"
        );

        // After `stopped`, no step calls the opener again.
        reopener.lock().expect("reopener lock").step(t0 + Duration::from_secs(2));
        reopener.lock().expect("reopener lock").step(t0 + Duration::from_secs(4));
        assert_eq!(opens.load(Ordering::SeqCst), 1, "only the first try ran");
    }

    /// P11: news — an underrun, a changed route, a refused priority — is not
    /// a dead stream: the stream stays, no step opens anything again.
    #[test]
    fn news_leaves_the_stream_alone() {
        let opens = Arc::new(AtomicUsize::new(0));
        let opens_seen = Arc::clone(&opens);
        let (playback, mut reopener, _stopped) = reopener_with_opener(Arc::new(
            move |_request: &OutputRequest| -> Result<Box<dyn RunningStream>, AudioError> {
                opens_seen.fetch_add(1, Ordering::SeqCst);
                Ok(Box::new(FakeStream::new().0))
            },
        ));
        let (fake, dropped, _pauses) = FakeStream::new();
        *playback.shared.stream.lock().expect("stream lock") = Some(Box::new(fake));
        *playback.shared.active.lock().expect("active lock") = true;
        let handler = StreamErrorHandler::new(
            "audio-playback".to_string(),
            Arc::clone(&playback.shared.active),
        );
        for kind in [cpal::ErrorKind::Xrun, cpal::ErrorKind::DeviceChanged] {
            handler.on_error(cpal::Error::new(kind));
        }
        assert!(playback.is_active(), "news must not deactivate the player");

        let t0 = std::time::Instant::now();
        for i in 0..3 {
            assert_eq!(
                reopener.step(t0 + Duration::from_millis(500 * (i as u64 + 1))),
                Duration::from_millis(500),
                "while the output plays the thread only looks"
            );
        }
        assert!(
            !dropped.load(Ordering::SeqCst),
            "the stream must stay installed"
        );
        assert_eq!(opens.load(Ordering::SeqCst), 0, "nothing may be opened");
    }

    /// P10 with the real `start`/`stop`: the watch thread is inside the
    /// opener when `stop` runs; `stop` returns in under 5 s, and the stream
    /// the opener returns late is dropped, not installed.
    #[test]
    fn stop_during_a_reopen_wait_is_short_and_drops_the_late_stream() {
        let (inside_tx, inside_rx) = std::sync::mpsc::channel::<()>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let (dropped_tx, dropped_rx) = std::sync::mpsc::channel::<usize>();
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_seen = Arc::clone(&calls);
        // The channel endpoints are not `Sync`, so the opener (which must
        // be) captures them behind mutexes; the test holds the other ends.
        let inside = Mutex::new(inside_tx);
        let release_rx = Mutex::new(release_rx);
        // The drop signal travels in a mutex too: an `on_drop` hook must be
        // `Send + Sync`, and a plain `Sender` is not `Sync`.
        let dropped_tx = Arc::new(Mutex::new(dropped_tx));
        let mut playback = AudioPlaybackStream::with_opener(Arc::new(
            move |_request: &OutputRequest| -> Result<Box<dyn RunningStream>, AudioError> {
                let n = calls_seen.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    // The first open succeeds; the watch thread starts.
                    return Ok(Box::new(FakeStream::new().0));
                }
                // Every later try reports that it is inside, then blocks
                // until the test releases it.
                inside.lock().expect("inside lock").send(()).expect("inside send");
                let _ = release_rx
                    .lock()
                    .expect("release lock")
                    .recv_timeout(Duration::from_secs(5));
                // The stream a late try returns signals when it is
                // dropped, so the test can see it was dropped, not
                // installed.
                let (mut fake, _dropped, pauses) = FakeStream::new();
                let late_pauses = Arc::clone(&pauses);
                let on_drop_tx = Arc::clone(&dropped_tx);
                fake.on_drop = Some(Arc::new(move || {
                    let _ = on_drop_tx
                        .lock()
                        .expect("dropped lock")
                        .send(late_pauses.load(Ordering::SeqCst));
                }));
                Ok(Box::new(fake))
            },
        ));

        playback.start().expect("start must succeed");
        assert!(playback.is_active(), "the first open must install a stream");

        // Make the output lost: the watch thread takes the dead stream and
        // tries again — the second call blocks inside the opener.
        mark_output_lost(&playback);

        inside_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the watch thread must reach the opener");

        let start = std::time::Instant::now();
        playback.stop().expect("stop must succeed");
        let elapsed = start.elapsed();
        assert!(
            elapsed < Duration::from_secs(5),
            "stop took far too long: {elapsed:?}"
        );

        // Release the blocked opener: its stream must be dropped, not
        // installed, and the watch thread must end.
        release_tx.send(()).expect("release the opener");
        let pauses_before_drop = dropped_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the late stream must be dropped");
        assert_eq!(pauses_before_drop, 1, "paused before the drop, like stop()");
        assert!(
            playback.shared.stream.lock().expect("stream lock").is_none(),
            "the late stream must not be installed"
        );
        assert!(
            !playback.is_active(),
            "the player must stay inactive after stop"
        );
        assert_eq!(
            calls.load(Ordering::SeqCst),
            2,
            "the first open plus one blocked try"
        );
    }

    /// Dropping a started player, without `stop`, ends the watch thread: the
    /// thread holds the last copies of the opener, so the channel inside it
    /// disconnects only once the thread is gone.
    #[test]
    fn dropping_a_started_player_ends_the_watch_thread() {
        let (alive_tx, alive_rx) = std::sync::mpsc::channel::<()>();
        let alive_tx = Mutex::new(alive_tx);
        let mut playback = AudioPlaybackStream::with_opener(Arc::new(
            move |_request: &OutputRequest| -> Result<Box<dyn RunningStream>, AudioError> {
                let _keep = &alive_tx;
                Err(AudioError::NoPlaybackDevice)
            },
        ));
        playback.start().expect("start must succeed without an output");

        drop(playback);

        assert_eq!(
            alive_rx.recv_timeout(Duration::from_secs(5)),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected),
            "the watch thread must be gone, and the opener with it"
        );
    }

    /// start() twice makes only one open: the watch of the first start is
    /// kept, and the second start changes nothing.
    #[test]
    fn starting_twice_opens_only_once() {
        let opens = Arc::new(AtomicUsize::new(0));
        let opens_seen = Arc::clone(&opens);
        let mut playback = AudioPlaybackStream::with_opener(Arc::new(
            move |_request: &OutputRequest| -> Result<Box<dyn RunningStream>, AudioError> {
                opens_seen.fetch_add(1, Ordering::SeqCst);
                Ok(Box::new(FakeStream::new().0))
            },
        ));

        playback.start().expect("first start");
        playback.start().expect("second start must be a no-op");
        playback.start().expect("third start must be a no-op");

        assert_eq!(opens.load(Ordering::SeqCst), 1, "only one open may happen");
        assert!(playback.is_active());
    }

    #[test]
    fn playback_error_handler_deactivates_on_a_real_error_and_news_do_not() {
        // The player's error callback uses the same handler as the
        // capture's (row R7): a real error deactivates, news does not.
        let active = Arc::new(Mutex::new(true));
        let handler = StreamErrorHandler::new("audio-playback".to_string(), Arc::clone(&active));

        // News first: it must not consume the throttle slot.
        handler.on_error(cpal::Error::new(cpal::ErrorKind::Xrun));
        handler.on_error(cpal::Error::new(cpal::ErrorKind::DeviceChanged));
        assert!(
            *active.lock().expect("active lock"),
            "news must not deactivate the player"
        );

        // A real error deactivates.
        handler.on_error(cpal::Error::new(cpal::ErrorKind::DeviceNotAvailable));
        assert!(
            !*active.lock().expect("active lock"),
            "a real error must deactivate the player"
        );
    }

    // ============================================================
    // AudioPipeline::stop_capture / restart_capture (task 5, second half)
    // No sound device: the restart's device search is injected, and the
    // captures carry fake streams.
    // ============================================================

    /// Build a pipeline (with playback installed) whose single capture `name`
    /// has a fake stream installed and running. Returns the pipeline and the
    /// fake stream's drop flag. No cpal host is touched.
    fn pipeline_with_fake_capture(
        name: &str,
        input_device: Option<String>,
    ) -> (AudioPipeline, Arc<AtomicBool>) {
        let mut pipeline = pipeline_with_playback();
        pipeline
            .add_capture(name, input_device)
            .expect("capture add");
        let (fake, dropped, _pauses) = FakeStream::new();
        let capture = pipeline.captures.get_mut(name).expect("capture installed");
        *capture.stream.lock().expect("stream lock") = Some(Box::new(fake));
        *capture.active.lock().expect("active lock") = true;
        (pipeline, dropped)
    }

    /// A pipeline with one capture that has a stored name — the name
    /// detected at start-up — and no by-hand name. Used by the tests that
    /// exercise the name order below the by-hand name.
    fn pipeline_with_stored_capture(
        name: &str,
        stored: &str,
    ) -> (AudioPipeline, Arc<AtomicBool>) {
        let (mut pipeline, dropped) = pipeline_with_fake_capture(name, None);
        let capture = pipeline.captures.get_mut(name).expect("capture installed");
        capture.input_device_name = Some(stored.to_string());
        (pipeline, dropped)
    }

    /// A device search that counts its calls and always fails: a cpal
    /// `Device` cannot be faked, so these tests exercise every restart path
    /// up to (but not including) the successful start.
    fn counting_failing_search(
        counter: &Arc<AtomicUsize>,
    ) -> impl Fn(&cpal::Host, &str) -> Result<cpal::Device, AudioError> {
        let counter = Arc::clone(counter);
        move |_host: &cpal::Host, name: &str| {
            counter.fetch_add(1, Ordering::SeqCst);
            Err(AudioError::NoCaptureDevice(format!("Device '{}' not found", name)))
        }
    }

    // ---- Rows W5 and W6: silence at once when a source goes away or
    // comes back (task D2). ----

    /// W5: removing the ACTIVE external source puts a new, empty ring into
    /// the player — the old ring is no longer played, so whatever the
    /// removed source (or anything else) still writes into it is not heard.
    #[test]
    fn removing_the_active_external_source_gives_the_player_a_new_empty_ring() {
        let mut pipeline = pipeline_with_playback();
        let ring = Arc::new(RingBuffer::new(960));
        pipeline.add_external_source("feed", Arc::clone(&ring));
        pipeline.set_active_device("feed").expect("activate");
        ring.write(&[1i16; 100]);
        assert_eq!(playback_ring(&pipeline).available(), 100);

        pipeline.remove_external_source("feed");

        let new_ring = playback_ring(&pipeline);
        assert!(
            !Arc::ptr_eq(&new_ring, &ring),
            "the player must get a NEW ring, not the removed one"
        );
        assert_eq!(new_ring.available(), 0, "the new ring must be empty");

        // Sound written to the removed ring afterwards is not heard.
        ring.write(&[2i16; 50]);
        assert_eq!(
            playback_ring(&pipeline).available(),
            0,
            "the removed ring must not feed the player any more"
        );
    }

    /// W5: the same for stopping the ACTIVE capture — the player gets a new
    /// empty ring at once, and the stopped capture's ring is dead.
    #[test]
    fn stopping_the_active_capture_gives_the_player_a_new_empty_ring() {
        let (mut pipeline, _dropped) =
            pipeline_with_fake_capture("card", Some("plughw:3,0".to_string()));
        pipeline.set_active_device("card").expect("activate");
        let capture_ring = pipeline.captures["card"].ring_buffer();
        capture_ring.write(&[3i16; 50]);
        assert_eq!(playback_ring(&pipeline).available(), 50);

        pipeline.stop_capture("card");

        let new_ring = playback_ring(&pipeline);
        assert!(
            !Arc::ptr_eq(&new_ring, &capture_ring),
            "the player must get a NEW ring, not the stopped capture's"
        );
        assert_eq!(new_ring.available(), 0, "the new ring must be empty");

        capture_ring.write(&[4i16; 25]);
        assert_eq!(
            playback_ring(&pipeline).available(),
            0,
            "the stopped capture's ring must not feed the player any more"
        );
    }

    /// W5: removing a source that is NOT active leaves the player's ring
    /// exactly as it is — the active sound keeps playing.
    #[test]
    fn removing_an_inactive_source_leaves_the_player_ring_alone() {
        let mut pipeline = pipeline_with_playback();
        let ring_a = Arc::new(RingBuffer::new(960));
        let ring_b = Arc::new(RingBuffer::new(960));
        pipeline.add_external_source("feed-a", Arc::clone(&ring_a));
        pipeline.add_external_source("feed-b", Arc::clone(&ring_b));
        pipeline.set_active_device("feed-a").expect("activate a");
        ring_a.write(&[5i16; 32]);

        pipeline.remove_external_source("feed-b");

        assert!(
            Arc::ptr_eq(&playback_ring(&pipeline), &ring_a),
            "the player must still consume the active ring"
        );
        assert_eq!(playback_ring(&pipeline).available(), 32);
    }

    /// W5: stopping a capture that is NOT active leaves the player's ring
    /// exactly as it is.
    #[test]
    fn stopping_an_inactive_capture_leaves_the_player_ring_alone() {
        let (mut pipeline, _dropped) =
            pipeline_with_fake_capture("card-a", Some("plughw:3,0".to_string()));
        pipeline.add_capture("card-b", None).expect("capture add");
        let (fake_b, dropped_b, _pauses) = FakeStream::new();
        let cap_b = pipeline.captures.get_mut("card-b").expect("card-b");
        *cap_b.stream.lock().expect("stream lock") = Some(Box::new(fake_b));
        *cap_b.active.lock().expect("active lock") = true;
        pipeline.set_active_device("card-a").expect("activate card-a");
        let ring_a = pipeline.captures["card-a"].ring_buffer();
        ring_a.write(&[6i16; 64]);

        pipeline.stop_capture("card-b");

        assert!(dropped_b.load(Ordering::SeqCst), "card-b's stream closes");
        assert!(
            Arc::ptr_eq(&playback_ring(&pipeline), &ring_a),
            "the player must still consume the active ring"
        );
        assert_eq!(playback_ring(&pipeline).available(), 64);
    }

    /// W6: switching to a source empties its ring BEFORE the player gets
    /// it — old sound from an earlier stint is gone, and sound written
    /// after the switch is heard.
    #[test]
    fn switching_to_a_source_clears_its_ring_before_the_player_gets_it() {
        let mut pipeline = pipeline_with_playback();
        let ring_a = Arc::new(RingBuffer::new(960));
        let ring_b = Arc::new(RingBuffer::new(960));
        pipeline.add_external_source("feed-a", Arc::clone(&ring_a));
        pipeline.add_external_source("feed-b", Arc::clone(&ring_b));

        // feed-b collects old sound while feed-a is active.
        pipeline.set_active_device("feed-a").expect("activate a");
        ring_b.write(&[7i16; 80]);

        pipeline.set_active_device("feed-b").expect("activate b");

        let player_ring = playback_ring(&pipeline);
        assert!(Arc::ptr_eq(&player_ring, &ring_b));
        assert_eq!(
            player_ring.available(),
            0,
            "the old sound in feed-b's ring must be gone after the switch"
        );

        ring_b.write(&[8i16; 16]);
        assert_eq!(playback_ring(&pipeline).available(), 16);
    }

    /// W6: choosing the active source again does nothing — its sound is
    /// kept, not cleared.
    #[test]
    fn choosing_the_active_source_again_keeps_its_sound() {
        let mut pipeline = pipeline_with_playback();
        let ring_a = Arc::new(RingBuffer::new(960));
        pipeline.add_external_source("feed-a", Arc::clone(&ring_a));
        pipeline.set_active_device("feed-a").expect("activate");
        ring_a.write(&[9i16; 64]);

        pipeline.set_active_device("feed-a").expect("choose again");

        assert!(
            Arc::ptr_eq(&playback_ring(&pipeline), &ring_a),
            "the player must still consume the same ring"
        );
        assert_eq!(
            playback_ring(&pipeline).available(),
            64,
            "choosing the active source again must not clear its sound"
        );
    }

    /// W6: switching A → B → A plays nothing from A's first time — the
    /// ring is cleared on every real switch.
    #[test]
    fn switching_a_to_b_to_a_plays_nothing_from_as_first_time() {
        let mut pipeline = pipeline_with_playback();
        let ring_a = Arc::new(RingBuffer::new(960));
        let ring_b = Arc::new(RingBuffer::new(960));
        pipeline.add_external_source("feed-a", Arc::clone(&ring_a));
        pipeline.add_external_source("feed-b", Arc::clone(&ring_b));

        // A's first stint: old sound accumulates.
        pipeline.set_active_device("feed-a").expect("activate a");
        ring_a.write(&[10i16; 64]);

        pipeline.set_active_device("feed-b").expect("activate b");
        pipeline.set_active_device("feed-a").expect("back to a");

        let player_ring = playback_ring(&pipeline);
        assert!(Arc::ptr_eq(&player_ring, &ring_a));
        assert_eq!(
            player_ring.available(),
            0,
            "nothing from A's first time may be played"
        );

        ring_a.write(&[11i16; 16]);
        assert_eq!(playback_ring(&pipeline).available(), 16);
    }

    #[test]
    fn stop_capture_closes_the_stream_and_clears_only_its_own_active_device() {
        let (mut pipeline, dropped) =
            pipeline_with_fake_capture("card-a", Some("plughw:3,0".to_string()));
        // A second capture with its own fake stream, to check that stopping
        // one name leaves everything else alone.
        pipeline.add_capture("card-b", None).expect("capture add");
        let (fake_b, dropped_b, _) = FakeStream::new();
        let cap_b = pipeline.captures.get_mut("card-b").expect("card-b");
        *cap_b.stream.lock().expect("stream lock") = Some(Box::new(fake_b));
        *cap_b.active.lock().expect("active lock") = true;

        pipeline.set_active_device("card-b").expect("activate card-b");
        pipeline.stop_capture("card-a");

        // card-a's stream is closed and remembered as stopped.
        assert!(dropped.load(Ordering::SeqCst), "stop_capture must close the stream");
        assert!(pipeline.captures["card-a"].stopped_pending_restart);
        // The active device was card-b, not card-a: it stays, and card-b is
        // untouched.
        assert_eq!(pipeline.active_device_name(), Some("card-b"));
        assert!(!dropped_b.load(Ordering::SeqCst));
        assert!(!pipeline.captures["card-b"].stopped_pending_restart);

        // Stopping the active capture clears the active device, so a later
        // set_active_device with the same name really switches.
        pipeline.stop_capture("card-b");
        assert!(dropped_b.load(Ordering::SeqCst));
        assert!(pipeline.captures["card-b"].stopped_pending_restart);
        assert_eq!(pipeline.active_device_name(), None);
        pipeline
            .set_active_device("card-b")
            .expect("re-activating the cleared name must work");

        // An unknown name does nothing at all.
        pipeline.stop_capture("missing");
        assert_eq!(pipeline.active_device_name(), Some("card-b"));
    }

    #[test]
    fn restart_after_stop_capture_searches_again_while_the_device_is_missing() {
        let (mut pipeline, dropped) =
            pipeline_with_fake_capture("card", Some("plughw:3,0".to_string()));
        pipeline.stop_capture("card");
        assert!(dropped.load(Ordering::SeqCst));

        let searches = Arc::new(AtomicUsize::new(0));
        let search = counting_failing_search(&searches);

        let err = pipeline
            .restart_capture_inner("card", &search, || UsbSound::NotOnUsb, || None)
            .expect_err("a missing device must fail the restart");
        assert!(matches!(err, AudioError::NoCaptureDevice(_)));
        assert_eq!(searches.load(Ordering::SeqCst), 1, "the search must run once");
        // No stream left open, and the flag stays set so the next choice
        // retries.
        assert!(pipeline.captures["card"]
            .stream
            .lock()
            .expect("stream lock")
            .is_none());
        assert!(pipeline.captures["card"].stopped_pending_restart);

        // A second restart searches again — the failed restart is retried,
        // not forgotten.
        let err = pipeline
            .restart_capture_inner("card", &search, || UsbSound::NotOnUsb, || None)
            .expect_err("still missing");
        assert!(matches!(err, AudioError::NoCaptureDevice(_)));
        assert_eq!(searches.load(Ordering::SeqCst), 2);

        // An unknown name is a no-op, never an error.
        pipeline
            .restart_capture_inner("missing", &search, || UsbSound::NotOnUsb, || None)
            .expect("unknown name must be Ok");
        assert_eq!(searches.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn restart_without_a_device_name_fails_before_any_search() {
        let (mut pipeline, dropped) = pipeline_with_fake_capture("card", None);
        pipeline.stop_capture("card");

        let searches = Arc::new(AtomicUsize::new(0));
        let search = counting_failing_search(&searches);

        let err = pipeline
            .restart_capture_inner("card", &search, || UsbSound::NotOnUsb, || None)
            .expect_err("a capture without a named device must not start");
        assert!(matches!(err, AudioError::NoCaptureDevice(_)));
        assert_eq!(
            searches.load(Ordering::SeqCst),
            0,
            "the device search must never run"
        );
        assert!(dropped.load(Ordering::SeqCst), "the old stream was closed");
    }

    #[test]
    fn restart_leaves_a_running_capture_and_a_streamless_capture_untouched() {
        // The helper installs a running capture: stream present and active.
        let (mut pipeline, dropped) =
            pipeline_with_fake_capture("card", Some("plughw:3,0".to_string()));
        // And one that was added but never started: no stream, no flag.
        pipeline
            .add_capture("never-started", Some("plughw:4,0".to_string()))
            .expect("capture add");

        let searches = Arc::new(AtomicUsize::new(0));
        let search = counting_failing_search(&searches);

        pipeline
            .restart_capture_inner("card", &search, || UsbSound::NotOnUsb, || None)
            .expect("a running capture must be left alone");
        assert_eq!(searches.load(Ordering::SeqCst), 0);
        assert!(!dropped.load(Ordering::SeqCst), "the running stream stays");

        pipeline
            .restart_capture_inner("never-started", &search, || UsbSound::NotOnUsb, || None)
            .expect("a capture that never had a stream must be left alone");
        assert_eq!(searches.load(Ordering::SeqCst), 0);
        assert!(!pipeline.captures["never-started"].stopped_pending_restart);
    }

    #[test]
    fn restart_replaces_a_stream_that_died_by_an_error() {
        // A stream that died by an error is still installed but no longer
        // active: the restart must drop the old stream and search.
        let (mut pipeline, dropped) =
            pipeline_with_fake_capture("card", Some("plughw:3,0".to_string()));
        {
            let capture = pipeline.captures.get_mut("card").expect("card");
            *capture.active.lock().expect("active lock") = false;
        }

        let searches = Arc::new(AtomicUsize::new(0));
        let search = counting_failing_search(&searches);

        let err = pipeline
            .restart_capture_inner("card", &search, || UsbSound::NotOnUsb, || None)
            .expect_err("the search fails in this test");
        assert!(matches!(err, AudioError::NoCaptureDevice(_)));
        assert_eq!(searches.load(Ordering::SeqCst), 1, "the search must run");
        assert!(dropped.load(Ordering::SeqCst), "the dead stream must be dropped");
        // The flag was set on the way in and kept on the error path.
        assert!(pipeline.captures["card"].stopped_pending_restart);
    }

    #[test]
    fn alsa_device_matches_is_exact_only() {
        // Card lookup used by these cases: card 3 is "UVC", card 5 is
        // "Camera"; every other index is unknown.
        let lookup = |idx: i32| -> Option<String> {
            match idx {
                3 => Some("UVC".to_string()),
                5 => Some("Camera".to_string()),
                _ => None,
            }
        };

        // 1. Equal id.
        assert!(alsa_device_matches(
            "plughw:CARD=UVC,DEV=0",
            "UVC Capture",
            "plughw:CARD=UVC,DEV=0",
            &lookup
        ));
        // The same id with a different wanted name does not match by id.
        assert!(!alsa_device_matches(
            "plughw:CARD=UVC,DEV=0",
            "UVC Capture",
            "plughw:CARD=OTHER,DEV=0",
            &lookup
        ));

        // 2. Card number translated through the lookup, for all three forms.
        assert!(alsa_device_matches(
            "plughw:CARD=UVC,DEV=0",
            "UVC Capture",
            "plughw:3,0",
            &lookup
        ));
        assert!(alsa_device_matches(
            "hw:CARD=UVC,DEV=0",
            "UVC Capture",
            "hw:3,0",
            &lookup
        ));
        assert!(alsa_device_matches(
            "plughw:CARD=UVC,DEV=0",
            "UVC Capture",
            "plughw:CARD=3,DEV=0",
            &lookup
        ));
        // The device number counts too.
        assert!(!alsa_device_matches(
            "plughw:CARD=UVC,DEV=0",
            "UVC Capture",
            "plughw:3,1",
            &lookup
        ));
        assert!(alsa_device_matches(
            "plughw:CARD=UVC,DEV=1",
            "UVC Capture",
            "plughw:CARD=3,DEV=1",
            &lookup
        ));
        // A different card number does not match.
        assert!(!alsa_device_matches(
            "plughw:CARD=UVC,DEV=0",
            "UVC Capture",
            "plughw:5,0",
            &lookup
        ));

        // 3. Card number unknown: nothing matches.
        assert!(!alsa_device_matches(
            "plughw:CARD=UVC,DEV=0",
            "UVC Capture",
            "plughw:9,0",
            &lookup
        ));

        // 4. A description that merely contains the digit or part of the
        //    name does NOT match.
        assert!(!alsa_device_matches(
            "plughw:CARD=UVC3,DEV=0",
            "UVC3 Capture",
            "plughw:3,0",
            &lookup
        ));
        assert!(!alsa_device_matches(
            "plughw:CARD=UVC,DEV=0",
            "UVC Capture 1080p",
            "UVC",
            &lookup
        ));
        assert!(!alsa_device_matches(
            "plughw:CARD=HD50,DEV=0",
            "HD50 WebCam",
            "plughw:5,0",
            &lookup
        ));

        // 5. Plain (non-ALSA) wanted name: exact description-name match.
        assert!(alsa_device_matches(
            "plughw:CARD=UVC,DEV=0",
            "UVC Capture",
            "UVC Capture",
            &lookup
        ));

        // 6. An empty wanted name never matches.
        assert!(!alsa_device_matches(
            "plughw:CARD=UVC,DEV=0",
            "UVC Capture",
            "",
            &lookup
        ));
    }

    // ============================================================
    // T9 task A5 (row N3, first half): the numbered and the named
    // form of a card are the same device. Newer ALSA lists a USB
    // card only as "plughw:CARD=0,DEV=0" (cpal adds that form
    // itself), while the search asks for "plughw:CARD=HID,DEV=0"
    // (HID is card 0): the exact search has to find the card either
    // way, or a card that comes back stays silent.
    // ============================================================

    /// The card lookup of the numbered/named tests: card 0 is "HID".
    fn hid_lookup(idx: i32) -> Option<String> {
        match idx {
            0 => Some("HID".to_string()),
            _ => None,
        }
    }

    #[test]
    fn alsa_card_text_extracts_the_card_of_an_id() {
        // The text after CARD= up to "," or the end ...
        assert_eq!(alsa_card_text("plughw:CARD=HID,DEV=0"), Some("HID"));
        assert_eq!(alsa_card_text("sysdefault:CARD=HID"), Some("HID"));
        // ... else the number right after ":" ...
        assert_eq!(alsa_card_text("hw:3,0"), Some("3"));
        assert_eq!(alsa_card_text("plughw:0,0"), Some("0"));
        // ... and no card at all: None.
        assert_eq!(alsa_card_text("default"), None);
        assert_eq!(alsa_card_text("pulse"), None);
        // An empty card text is no card.
        assert_eq!(alsa_card_text("plughw:CARD=,DEV=0"), None);
    }

    #[test]
    fn alsa_ids_same_card_compares_two_ids() {
        // Equal card texts ...
        assert!(alsa_ids_same_card(
            "plughw:CARD=HID,DEV=0",
            "plughw:CARD=HID,DEV=1",
            hid_lookup
        ));
        // ... or a number turned into the card's id, both ways round.
        assert!(alsa_ids_same_card(
            "plughw:CARD=0,DEV=0",
            "plughw:CARD=HID,DEV=0",
            hid_lookup
        ));
        assert!(alsa_ids_same_card(
            "plughw:CARD=HID,DEV=0",
            "plughw:CARD=0,DEV=0",
            hid_lookup
        ));
        // A different card, and a number the lookup does not know.
        assert!(!alsa_ids_same_card(
            "plughw:CARD=0,DEV=0",
            "plughw:CARD=OTHER,DEV=0",
            hid_lookup
        ));
        assert!(!alsa_ids_same_card(
            "plughw:CARD=9,DEV=0",
            "plughw:CARD=HID,DEV=0",
            hid_lookup
        ));
        // No card on one side: not the same card.
        assert!(!alsa_ids_same_card(
            "default",
            "plughw:CARD=HID,DEV=0",
            hid_lookup
        ));
    }

    #[test]
    fn alsa_device_matches_numbered_and_named_form_of_a_card() {
        // The bug of row N3: newer ALSA lists the card only as
        // "plughw:CARD=0,DEV=0" (HID is card 0); the stored name is
        // the named form, and the exact search has to find it.
        assert!(alsa_device_matches(
            "plughw:CARD=0,DEV=0",
            "HID Capture",
            "plughw:CARD=HID,DEV=0",
            hid_lookup
        ));
        // ... and the other way round: a numbered wanted name against
        // a named device id.
        assert!(alsa_device_matches(
            "plughw:CARD=HID,DEV=0",
            "HID Capture",
            "plughw:CARD=0,DEV=0",
            hid_lookup
        ));
        // The same through the plain number forms.
        assert!(alsa_device_matches(
            "plughw:CARD=HID,DEV=0",
            "HID Capture",
            "plughw:0,0",
            hid_lookup
        ));
        assert!(alsa_device_matches(
            "plughw:CARD=0,DEV=0",
            "HID Capture",
            "plughw:0,0",
            hid_lookup
        ));
    }

    #[test]
    fn alsa_device_matches_numbered_form_still_rejects_other_devices() {
        // Another card does not match.
        assert!(!alsa_device_matches(
            "plughw:CARD=OTHER,DEV=0",
            "Other Capture",
            "plughw:CARD=HID,DEV=0",
            hid_lookup
        ));
        // Another DEV number does not match (a missing DEV means 0).
        assert!(!alsa_device_matches(
            "plughw:CARD=HID,DEV=1",
            "HID Capture",
            "plughw:CARD=HID,DEV=0",
            hid_lookup
        ));
        // Another prefix does not match (hw against plughw).
        assert!(!alsa_device_matches(
            "plughw:CARD=HID,DEV=0",
            "HID Capture",
            "hw:CARD=HID,DEV=0",
            hid_lookup
        ));
        assert!(!alsa_device_matches(
            "hw:CARD=HID,DEV=0",
            "HID Capture",
            "plughw:0,0",
            hid_lookup
        ));
        // A card number the lookup does not know matches nothing ...
        assert!(!alsa_device_matches(
            "plughw:CARD=HID,DEV=0",
            "HID Capture",
            "plughw:9,0",
            hid_lookup
        ));
        // ... unless the ids are equal.
        assert!(alsa_device_matches(
            "plughw:9,0",
            "HID Capture",
            "plughw:9,0",
            hid_lookup
        ));
        // A card id that looks like a number is not a card number: it
        // matches only when the ids are equal or the lookup confirms
        // it. Card 0 is "HID"; the id "0" names no card but card 0.
        assert!(!alsa_device_matches(
            "plughw:CARD=0,DEV=0",
            "HID Capture",
            "plughw:1,0",
            hid_lookup
        ));
        assert!(alsa_device_matches(
            "plughw:CARD=0,DEV=0",
            "HID Capture",
            "plughw:CARD=0,DEV=0",
            hid_lookup
        ));
    }

    // ============================================================
    // T9 task A2 (rows N1, N4, N5, N12 first half, N13): missing
    // captures and the restart name order. No sound device: the search,
    // the USB lookup and the old detection are all injected.
    // ============================================================

    /// Like [`counting_failing_search`], but also records the names the
    /// search was asked for, so a test can see which name the restart
    /// chose to search for.
    fn recording_failing_search(
        counter: &Arc<AtomicUsize>,
        names: &Arc<Mutex<Vec<String>>>,
    ) -> impl Fn(&cpal::Host, &str) -> Result<cpal::Device, AudioError> {
        let counter = Arc::clone(counter);
        let names = Arc::clone(names);
        move |_host: &cpal::Host, name: &str| {
            counter.fetch_add(1, Ordering::SeqCst);
            names
                .lock()
                .expect("names lock")
                .push(name.to_string());
            Err(AudioError::NoCaptureDevice(format!(
                "Device '{}' not found",
                name
            )))
        }
    }

    /// Row N1: a capture registered as missing is skipped by `start` — no
    /// search, no open, and the flag stays set. Tested through the small
    /// function the loop in `start` uses, which takes the "start one
    /// capture" action as a closure, so no real playback device is opened.
    #[test]
    fn start_skips_a_missing_capture_and_opens_nothing() {
        let mut pipeline = pipeline_with_playback();
        pipeline
            .add_missing_capture("card", Some("plughw:3,0".to_string()))
            .expect("missing capture add");

        pipeline.start_captures(|_capture| {
            panic!("start must not open anything for a missing capture");
        });

        let capture = &pipeline.captures["card"];
        assert!(
            capture.stream.lock().expect("stream lock").is_none(),
            "a missing capture has no stream"
        );
        assert!(
            capture.stopped_pending_restart,
            "the flag stays set, so restart_capture serves it"
        );
    }

    /// The skip is only for missing captures: a capture that is not marked
    /// still goes through the start action.
    #[test]
    fn start_still_starts_a_capture_that_is_not_missing() {
        let mut pipeline = pipeline_with_playback();
        pipeline.add_capture("card", None).expect("capture add");

        let started = Arc::new(AtomicUsize::new(0));
        {
            let counter = Arc::clone(&started);
            pipeline.start_captures(move |_capture| {
                counter.fetch_add(1, Ordering::SeqCst);
                Ok(())
            });
        }

        assert_eq!(started.load(Ordering::SeqCst), 1, "the capture was started");
        assert!(!pipeline.captures["card"].stopped_pending_restart);
    }

    /// A card that was there at start but got no sound — its sound card
    /// was not up yet, or the device could not be opened — is searched for
    /// again when the card is chosen, like one that was missing.
    #[test]
    fn a_capture_that_failed_at_start_is_searched_for_again() {
        let mut pipeline = pipeline_with_playback();
        pipeline
            .add_capture("card", Some("plughw:CARD=HID,DEV=0".to_string()))
            .expect("capture add");
        pipeline.start_captures(|_capture| {
            Err(AudioError::NoCaptureDevice("not up yet".to_string()))
        });

        let searches = Arc::new(AtomicUsize::new(0));
        let search = counting_failing_search(&searches);
        for tries in 1..=2 {
            pipeline
                .restart_capture_inner("card", &search, || UsbSound::NoSoundCardYet, || None)
                .expect_err("the sound is still not there");
            assert_eq!(searches.load(Ordering::SeqCst), tries, "every try searches");
        }
    }

    /// Row N4 step 1 / N13: the by-hand name wins, and neither the USB
    /// lookup nor the old detection runs.
    #[test]
    fn restart_name_by_hand_wins_and_the_lookups_do_not_run() {
        let usb_calls = Arc::new(AtomicUsize::new(0));
        let detect_calls = Arc::new(AtomicUsize::new(0));
        let name = restart_input_name(
            Some("plughw:CARD=Hand,DEV=0"),
            Some("plughw:CARD=Stored,DEV=0"),
            {
                let counter = Arc::clone(&usb_calls);
                move || {
                    counter.fetch_add(1, Ordering::SeqCst);
                    UsbSound::NotOnUsb
                }
            },
            {
                let counter = Arc::clone(&detect_calls);
                move || {
                    counter.fetch_add(1, Ordering::SeqCst);
                    Some("detected".to_string())
                }
            },
        );

        assert_eq!(name.as_deref(), Some("plughw:CARD=Hand,DEV=0"));
        assert_eq!(usb_calls.load(Ordering::SeqCst), 0);
        assert_eq!(detect_calls.load(Ordering::SeqCst), 0);
    }

    /// Row N4 step 2: the sound card on the same USB device wins over the
    /// stored name.
    #[test]
    fn restart_name_usb_sound_wins_over_the_stored_name() {
        let name = restart_input_name(
            None,
            Some("plughw:CARD=Stored,DEV=0"),
            || UsbSound::Name("plughw:CARD=Own,DEV=0".to_string()),
            || Some("detected".to_string()),
        );
        assert_eq!(name.as_deref(), Some("plughw:CARD=Own,DEV=0"));
    }

    /// Row N4 step 3: the stored name is used when the USB lookup says the
    /// sound card is not up yet, and when the node is not on USB; while a
    /// name is stored, the old detection never runs.
    #[test]
    fn restart_name_stored_name_is_used_for_no_sound_card_yet_and_not_on_usb() {
        for sound in [UsbSound::NoSoundCardYet, UsbSound::NotOnUsb] {
            let detect_calls = Arc::new(AtomicUsize::new(0));
            let name = restart_input_name(
                None,
                Some("plughw:CARD=Stored,DEV=0"),
                move || sound.clone(),
                {
                    let counter = Arc::clone(&detect_calls);
                    move || {
                        counter.fetch_add(1, Ordering::SeqCst);
                        Some("detected".to_string())
                    }
                },
            );
            assert_eq!(name.as_deref(), Some("plughw:CARD=Stored,DEV=0"));
            assert_eq!(detect_calls.load(Ordering::SeqCst), 0);
        }
    }

    /// Row N4 step 4: the old detection runs only for a node that is not
    /// on USB, and only when no name is stored.
    #[test]
    fn restart_name_old_detection_only_for_not_on_usb_without_a_stored_name() {
        // Not on USB, nothing stored: detection runs and its name is used.
        let name = restart_input_name(
            None,
            None,
            || UsbSound::NotOnUsb,
            || Some("detected".to_string()),
        );
        assert_eq!(name.as_deref(), Some("detected"));

        // A USB name is used directly; detection does not run.
        let detect_calls = Arc::new(AtomicUsize::new(0));
        let name = restart_input_name(
            None,
            None,
            || UsbSound::Name("plughw:CARD=Own,DEV=0".to_string()),
            {
                let counter = Arc::clone(&detect_calls);
                move || {
                    counter.fetch_add(1, Ordering::SeqCst);
                    Some("detected".to_string())
                }
            },
        );
        assert_eq!(name.as_deref(), Some("plughw:CARD=Own,DEV=0"));
        assert_eq!(detect_calls.load(Ordering::SeqCst), 0);
    }

    /// Rows N4/N7: no sound card yet and no stored name — the old detection
    /// never runs (it is only for a node not on USB) and no name is found.
    #[test]
    fn restart_name_no_sound_card_yet_without_a_stored_name_finds_nothing() {
        let detect_calls = Arc::new(AtomicUsize::new(0));
        let name = restart_input_name(
            None,
            None,
            || UsbSound::NoSoundCardYet,
            {
                let counter = Arc::clone(&detect_calls);
                move || {
                    counter.fetch_add(1, Ordering::SeqCst);
                    Some("detected".to_string())
                }
            },
        );
        assert_eq!(name, None);
        assert_eq!(detect_calls.load(Ordering::SeqCst), 0);
    }

    /// Row N5 / N13: a name set by hand is remembered and searched for
    /// first; when it no longer exists the restart fails — it is never
    /// replaced by another name (the USB lookup and the detection are not
    /// even asked).
    #[test]
    fn restart_with_a_by_hand_name_that_is_gone_searches_only_that_name() {
        let mut pipeline = pipeline_with_playback();
        pipeline
            .add_capture(
                "card",
                Some("plughw:CARD=Gone,DEV=0".to_string()),
            )
            .expect("capture add");
        // The by-hand name is remembered, and it is also the input name.
        assert_eq!(
            pipeline.captures["card"].by_hand_name.as_deref(),
            Some("plughw:CARD=Gone,DEV=0")
        );
        assert_eq!(
            pipeline.captures["card"].input_device_name.as_deref(),
            Some("plughw:CARD=Gone,DEV=0")
        );
        let (fake, dropped, _pauses) = FakeStream::new();
        {
            let capture = pipeline.captures.get_mut("card").expect("card");
            *capture.stream.lock().expect("stream lock") = Some(Box::new(fake));
            *capture.active.lock().expect("active lock") = true;
        }
        pipeline.stop_capture("card");
        assert!(dropped.load(Ordering::SeqCst));

        let searches = Arc::new(AtomicUsize::new(0));
        let names = Arc::new(Mutex::new(Vec::new()));
        let search = recording_failing_search(&searches, &names);
        let usb_calls = Arc::new(AtomicUsize::new(0));

        let err = pipeline
            .restart_capture_inner(
                "card",
                &search,
                {
                    let counter = Arc::clone(&usb_calls);
                    move || {
                        counter.fetch_add(1, Ordering::SeqCst);
                        UsbSound::Name("plughw:CARD=Late,DEV=0".to_string())
                    }
                },
                || Some("detected".to_string()),
            )
            .expect_err("the gone name must fail the restart");
        assert!(matches!(err, AudioError::NoCaptureDevice(_)));
        // Row N5: the by-hand name is searched for and nothing else is
        // asked for — no other name replaces it.
        assert_eq!(searches.load(Ordering::SeqCst), 1);
        assert_eq!(
            names.lock().expect("names lock").as_slice(),
            ["plughw:CARD=Gone,DEV=0"]
        );
        assert_eq!(
            usb_calls.load(Ordering::SeqCst),
            0,
            "the by-hand name wins before the USB lookup"
        );
        // The flag stays set: the next choice retries.
        assert!(pipeline.captures["card"].stopped_pending_restart);
    }

    /// Row N4 step 2 through the pipeline: the USB sound card name is
    /// searched for before the stored name.
    #[test]
    fn restart_uses_the_usb_sound_card_name_before_the_stored_name() {
        let (mut pipeline, _dropped) =
            pipeline_with_stored_capture("card", "plughw:CARD=Stored,DEV=0");
        pipeline.stop_capture("card");

        let searches = Arc::new(AtomicUsize::new(0));
        let names = Arc::new(Mutex::new(Vec::new()));
        let search = recording_failing_search(&searches, &names);

        let err = pipeline
            .restart_capture_inner(
                "card",
                &search,
                || UsbSound::Name("plughw:CARD=Own,DEV=0".to_string()),
                || None,
            )
            .expect_err("the search fails in this test");
        assert!(matches!(err, AudioError::NoCaptureDevice(_)));
        assert_eq!(
            names.lock().expect("names lock").as_slice(),
            ["plughw:CARD=Own,DEV=0"]
        );
    }

    /// Row N4 step 3 through the pipeline: the stored name is searched for
    /// when the USB lookup finds nothing usable, and the old detection
    /// never runs while a name is stored.
    #[test]
    fn restart_uses_the_stored_name_when_the_usb_lookup_finds_nothing_usable() {
        for sound in [UsbSound::NoSoundCardYet, UsbSound::NotOnUsb] {
            let (mut pipeline, _dropped) =
                pipeline_with_stored_capture("card", "plughw:CARD=Stored,DEV=0");
            pipeline.stop_capture("card");

            let searches = Arc::new(AtomicUsize::new(0));
            let names = Arc::new(Mutex::new(Vec::new()));
            let search = recording_failing_search(&searches, &names);

            let err = pipeline
                .restart_capture_inner(
                    "card",
                    &search,
                    move || sound.clone(),
                    || Some("detected".to_string()),
                )
                .expect_err("the search fails in this test");
            assert!(matches!(err, AudioError::NoCaptureDevice(_)));
            assert_eq!(
                names.lock().expect("names lock").as_slice(),
                ["plughw:CARD=Stored,DEV=0"]
            );
        }
    }

    /// Row N4/N7 through the pipeline: no sound card yet and no stored
    /// name — the restart fails before any search, and the old detection
    /// never runs.
    #[test]
    fn restart_without_a_name_neither_detects_nor_searches() {
        let (mut pipeline, dropped) = pipeline_with_fake_capture("card", None);
        pipeline.stop_capture("card");
        assert!(dropped.load(Ordering::SeqCst));

        let searches = Arc::new(AtomicUsize::new(0));
        let names = Arc::new(Mutex::new(Vec::new()));
        let search = recording_failing_search(&searches, &names);
        let detect_calls = Arc::new(AtomicUsize::new(0));

        let err = pipeline
            .restart_capture_inner(
                "card",
                &search,
                || UsbSound::NoSoundCardYet,
                {
                    let counter = Arc::clone(&detect_calls);
                    move || {
                        counter.fetch_add(1, Ordering::SeqCst);
                        Some("detected".to_string())
                    }
                },
            )
            .expect_err("no name at all must fail the restart");
        assert!(matches!(err, AudioError::NoCaptureDevice(_)));
        assert_eq!(
            searches.load(Ordering::SeqCst),
            0,
            "the device search must never run"
        );
        assert_eq!(
            detect_calls.load(Ordering::SeqCst),
            0,
            "the old detection is only for a node not on USB"
        );
        assert!(pipeline.captures["card"].stopped_pending_restart);
    }

    /// Row N4: a name from the USB lookup is not stored — a second restart
    /// looks it up again.
    #[test]
    fn a_name_from_the_usb_lookup_is_not_stored_and_is_looked_up_again() {
        let (mut pipeline, _dropped) =
            pipeline_with_stored_capture("card", "plughw:CARD=Stored,DEV=0");
        pipeline.stop_capture("card");

        let searches = Arc::new(AtomicUsize::new(0));
        let names = Arc::new(Mutex::new(Vec::new()));
        let search = recording_failing_search(&searches, &names);
        let usb_calls = Arc::new(AtomicUsize::new(0));

        let err = pipeline
            .restart_capture_inner(
                "card",
                &search,
                {
                    let counter = Arc::clone(&usb_calls);
                    move || {
                        counter.fetch_add(1, Ordering::SeqCst);
                        UsbSound::Name("plughw:CARD=Late,DEV=0".to_string())
                    }
                },
                || None,
            )
            .expect_err("the search fails in this test");
        assert!(matches!(err, AudioError::NoCaptureDevice(_)));
        assert_eq!(
            names.lock().expect("names lock").as_slice(),
            ["plughw:CARD=Late,DEV=0"]
        );

        // A second restart looks the USB name up again — the late name was
        // not stored in the capture.
        let err = pipeline
            .restart_capture_inner(
                "card",
                &search,
                {
                    let counter = Arc::clone(&usb_calls);
                    move || {
                        counter.fetch_add(1, Ordering::SeqCst);
                        UsbSound::Name("plughw:CARD=Late,DEV=0".to_string())
                    }
                },
                || None,
            )
            .expect_err("still missing");
        assert!(matches!(err, AudioError::NoCaptureDevice(_)));
        assert_eq!(usb_calls.load(Ordering::SeqCst), 2);
        assert_eq!(names.lock().expect("names lock").len(), 2);
        // The stored name is untouched, and the flag stays set.
        assert_eq!(
            pipeline.captures["card"].input_device_name.as_deref(),
            Some("plughw:CARD=Stored,DEV=0")
        );
        assert!(pipeline.captures["card"].stopped_pending_restart);
    }

    /// Row N1: a missing capture is served by the restart path — it has no
    /// stream and the flag is set, so the restart runs and searches for the
    /// by-hand name.
    #[test]
    fn restart_serves_a_missing_capture() {
        let mut pipeline = pipeline_with_playback();
        pipeline
            .add_missing_capture(
                "card",
                Some("plughw:CARD=Own,DEV=0".to_string()),
            )
            .expect("missing capture add");

        let searches = Arc::new(AtomicUsize::new(0));
        let names = Arc::new(Mutex::new(Vec::new()));
        let search = recording_failing_search(&searches, &names);

        let err = pipeline
            .restart_capture_inner("card", &search, || UsbSound::NoSoundCardYet, || None)
            .expect_err("the search fails in this test");
        assert!(matches!(err, AudioError::NoCaptureDevice(_)));
        assert_eq!(searches.load(Ordering::SeqCst), 1);
        assert_eq!(
            names.lock().expect("names lock").as_slice(),
            ["plughw:CARD=Own,DEV=0"]
        );
        // Still no stream, and the flag stays set: the next try retries.
        assert!(
            pipeline.captures["card"].stream.lock().expect("stream lock").is_none()
        );
        assert!(pipeline.captures["card"].stopped_pending_restart);
    }

    /// Row N12 (first half): a name in ALSA form whose card is not listed
    /// in /proc/asound/cards is "not found" without reading the (slow)
    /// device list. The check runs on the file's text, so the test passes
    /// it directly.
    #[test]
    fn alsa_card_is_listed_checks_number_and_id_exactly() {
        // A multi-card file, shaped like the kernel's.
        let cards = " 0 [HID            ]: USB-Audio - USB Audio\n\
                      USB Audio\n\
 1 [CAMERA        ]: UVC - Camera\n\
10 [OtherCard     ]: USB-Audio - Other\n";

        // By number: listed cards, and card 1 against card 10 — only the
        // exact number counts.
        assert!(alsa_card_is_listed(cards, "plughw:0,0"));
        assert!(alsa_card_is_listed(cards, "hw:1,0"));
        assert!(alsa_card_is_listed(cards, "plughw:10,0"));
        assert!(!alsa_card_is_listed(cards, "plughw:3,0"));
        assert!(!alsa_card_is_listed(cards, "plughw:11,0"));
        // CARD=<number> names the card by number too.
        assert!(alsa_card_is_listed(cards, "plughw:CARD=1,DEV=0"));
        assert!(!alsa_card_is_listed(cards, "plughw:CARD=3,DEV=0"));

        // By id: the trimmed id in brackets, exactly.
        assert!(alsa_card_is_listed(cards, "plughw:CARD=HID,DEV=0"));
        assert!(alsa_card_is_listed(cards, "plughw:CARD=CAMERA,DEV=0"));
        // An id that is a prefix of another id does not match the other,
        // and an id that is not there at all is not listed.
        assert!(!alsa_card_is_listed(cards, "plughw:CARD=HID2,DEV=0"));
        assert!(!alsa_card_is_listed(cards, "plughw:CARD=CAMERA2,DEV=0"));
        assert!(!alsa_card_is_listed(cards, "plughw:CARD=Gone,DEV=0"));
        // A name without a device number names its card all the same.
        assert!(alsa_card_is_listed(cards, "sysdefault:CARD=HID"));
        assert!(!alsa_card_is_listed(cards, "sysdefault:CARD=Gone"));
        assert!(!alsa_card_is_listed(cards, "hw:3"));

        // A name that is not in ALSA form cannot be checked: maybe there.
        assert!(alsa_card_is_listed(cards, "UVC Capture"));

        // An empty file: no card is listed, so an ALSA name is not there;
        // a non-ALSA name still counts as maybe there.
        assert!(!alsa_card_is_listed("", "plughw:0,0"));
        assert!(!alsa_card_is_listed("", "plughw:CARD=HID,DEV=0"));
        assert!(alsa_card_is_listed("", "UVC Capture"));
    }

    // ============================================================
    // The start search on plain data (task A5, row N3):
    // find_start_device runs on lists — no cpal host, no sound device.
    // ============================================================

    /// A fake card lookup for the start-search tests: card 0 is "HID",
    /// card 1 is "UVC", card 3 is "Other"; every other number is unknown.
    fn start_test_card_name_for_index(idx: i32) -> Option<String> {
        match idx {
            0 => Some("HID".to_string()),
            1 => Some("UVC".to_string()),
            3 => Some("Other".to_string()),
            _ => None,
        }
    }

    /// One device of the start-search lists: an ALSA id with a readable
    /// description and description name.
    fn start_device(id: &str, description: &str, description_name: &str) -> StartDeviceInfo {
        StartDeviceInfo {
            id: id.to_string(),
            description: Some(description.to_string()),
            description_name: Some(description_name.to_string()),
        }
    }

    /// A device whose description cannot be read.
    fn unreadable_start_device(id: &str) -> StartDeviceInfo {
        StartDeviceInfo {
            id: id.to_string(),
            description: None,
            description_name: None,
        }
    }

    #[test]
    fn a_detected_name_finds_its_own_card_by_the_looser_search() {
        // The card's own device and a microphone on another card. The
        // detected name is the card's ALSA id; its card id occurs in the
        // card's own description, so the looser search (pass 2) finds
        // the card's device — the microphone is on another card.
        let devices = [
            start_device(
                "plughw:CARD=HID,DEV=0",
                "USB Audio (HID)",
                "USB Audio (HID)",
            ),
            start_device(
                "plughw:CARD=UVC,DEV=0",
                "USB PnP Sound Device (UVC)",
                "USB PnP Sound Device (UVC)",
            ),
        ];

        let found = find_start_device(
            &devices,
            "plughw:CARD=HID,DEV=0",
            false,
            start_test_card_name_for_index,
        );
        assert_eq!(found, Some(0));
    }

    #[test]
    fn a_detected_name_does_not_take_another_card_that_mentions_the_id() {
        // The case from the field: the detected card's id text ("Device")
        // also occurs in ANOTHER card's description — the microphone
        // called "USB PnP Sound Device". For a detected name only
        // devices of the same card count, so the looser search must not
        // take the microphone.
        let devices = [
            start_device(
                "plughw:CARD=Sound,DEV=0",
                "USB PnP Sound Device",
                "USB PnP Sound Device",
            ),
            start_device(
                "plughw:CARD=Device,DEV=0",
                "USB Capture (Device)",
                "USB Capture (Device)",
            ),
        ];

        let found = find_start_device(
            &devices,
            "plughw:CARD=Device,DEV=0",
            false,
            start_test_card_name_for_index,
        );
        // The microphone (index 0) is not taken; the card's own device
        // is found.
        assert_eq!(found, Some(1));
    }

    #[test]
    fn a_detected_card_whose_id_is_not_in_its_description_is_found_by_the_exact_search() {
        // The card's description does not mention its ALSA id, so the
        // looser search finds nothing; the exact search matches the id.
        let devices = [start_device(
            "plughw:CARD=HID,DEV=0",
            "USB Audio Interface",
            "USB Audio Interface",
        )];

        let found = find_start_device(
            &devices,
            "plughw:CARD=HID,DEV=0",
            false,
            start_test_card_name_for_index,
        );
        assert_eq!(found, Some(0));
    }

    #[test]
    fn a_hand_set_name_only_the_looser_search_finds_is_found() {
        // A name set by hand is searched exactly as today: the looser
        // search runs unchanged for it (no same-card gate), even though
        // the exact search would not match.
        let devices = [
            start_device(
                "plughw:CARD=HID,DEV=0",
                "USB Audio (HID)",
                "USB Audio (HID)",
            ),
            start_device(
                "plughw:CARD=UVC,DEV=0",
                "USB PnP Sound Device (UVC)",
                "USB PnP Sound Device (UVC)",
            ),
        ];

        let found = find_start_device(&devices, "HID", true, start_test_card_name_for_index);
        assert_eq!(found, Some(0));

        // The numbered form of a hand-set name: pass 2 finds the card by
        // its number, as today.
        let found = find_start_device(
            &devices,
            "plughw:0,0",
            true,
            start_test_card_name_for_index,
        );
        assert_eq!(found, Some(0));
    }

    #[test]
    fn a_hand_set_name_may_name_a_microphone() {
        // The user may name any device on purpose — a microphone is not
        // blocked for a hand-set name.
        let devices = [
            start_device(
                "plughw:CARD=HID,DEV=0",
                "USB Audio (HID)",
                "USB Audio (HID)",
            ),
            start_device(
                "plughw:CARD=UVC,DEV=0",
                "USB PnP Sound Device",
                "USB PnP Sound Device",
            ),
        ];

        let found = find_start_device(
            &devices,
            "plughw:CARD=UVC,DEV=0",
            true,
            start_test_card_name_for_index,
        );
        assert_eq!(found, Some(1));

        // And by its description text, as today.
        let found = find_start_device(
            &devices,
            "USB PnP Sound Device",
            true,
            start_test_card_name_for_index,
        );
        assert_eq!(found, Some(1));
    }

    #[test]
    fn a_hand_set_name_that_is_nowhere_gives_none() {
        let devices = [
            start_device(
                "plughw:CARD=HID,DEV=0",
                "USB Audio (HID)",
                "USB Audio (HID)",
            ),
            start_device(
                "plughw:CARD=UVC,DEV=0",
                "USB PnP Sound Device",
                "USB PnP Sound Device",
            ),
        ];

        let found = find_start_device(
            &devices,
            "plughw:CARD=Gone,DEV=0",
            true,
            start_test_card_name_for_index,
        );
        assert_eq!(found, None);
    }

    #[test]
    fn an_empty_or_blank_wanted_name_finds_nothing() {
        // Today `contains("")` would match the first device; the start
        // search must not.
        let devices = [start_device(
            "plughw:CARD=HID,DEV=0",
            "USB Audio (HID)",
            "USB Audio (HID)",
        )];

        for wanted in ["", "   "] {
            let found = find_start_device(
                &devices,
                wanted,
                true,
                start_test_card_name_for_index,
            );
            assert_eq!(found, None, "blank wanted name {:?} must find nothing", wanted);
        }
    }

    #[test]
    fn a_device_whose_description_cannot_be_read_is_skipped_by_the_looser_search()
    {
        // The first device has no readable description: the looser
        // search skips it. The second device is found by the looser
        // search.
        let devices = [
            unreadable_start_device("plughw:CARD=HID,DEV=0"),
            start_device(
                "plughw:CARD=UVC,DEV=0",
                "USB Audio (UVC)",
                "USB Audio (UVC)",
            ),
        ];

        let found = find_start_device(
            &devices,
            "plughw:CARD=UVC,DEV=0",
            false,
            start_test_card_name_for_index,
        );
        assert_eq!(found, Some(1));

        // An unreadable device can still match by id in the exact
        // search: the wanted name is its id.
        let found = find_start_device(
            &devices,
            "plughw:CARD=HID,DEV=0",
            false,
            start_test_card_name_for_index,
        );
        assert_eq!(found, Some(0));
    }

    #[test]
    fn select_input_device_without_a_name_is_an_error() {
        // No name, and a blank name: the card stays silent — an error,
        // never the default input. The error comes before any device
        // enumeration, so this test never lists a device (it may build
        // the host, but nothing is searched or opened).
        let host = cpal::default_host();

        let capture = AudioCaptureStream::new("card-a".to_string(), None, 48000, 100);
        // `.err()` and not `expect_err`: cpal::Device is not Debug.
        let err = capture
            .select_input_device(&host)
            .err()
            .expect("no name must be an error");
        assert!(matches!(err, AudioError::NoCaptureDevice(_)));

        let blank = AudioCaptureStream::new(
            "card-b".to_string(),
            Some("   ".to_string()),
            48000,
            100,
        );
        let err = blank
            .select_input_device(&host)
            .err()
            .expect("a blank name must be an error");
        assert!(matches!(err, AudioError::NoCaptureDevice(_)));
    }

    #[test]
    fn the_not_found_sentence_names_the_card_and_the_setting() {
        // The one warning a card gets at start: plain words, the card's
        // name, and how to set the name by hand.
        let warning = card_sound_not_found_warning(
            "card-a",
            &AudioError::NoCaptureDevice("Device 'x' not found".to_string()),
        )
        .expect("NoCaptureDevice must give the warning");
        assert!(warning.contains("card-a"), "the sentence must name the card");
        assert!(
            warning.contains("stays silent"),
            "the sentence must say the card stays silent"
        );
        assert!(
            warning.contains("audio_input_device"),
            "the sentence must name the audio_input_device setting"
        );
        assert!(
            warning.contains("Input device"),
            "the sentence must name the Input device setting"
        );
        // The error's own text goes in brackets at the end, so a device
        // that is there but busy does not look like a missing one.
        assert!(
            warning.ends_with("[Device 'x' not found]"),
            "the sentence must end with the error's own text, got: {warning}"
        );

        // Other errors keep the caller's own line: no shared warning.
        assert!(card_sound_not_found_warning(
            "card-a",
            &AudioError::NoPlaybackDevice
        )
        .is_none());
    }

    // Task C6 (row F6): the player's callback body, with a known ring
    // and no device — the wiring that the callback converts is checked
    // here; real playback is on the real-device list under step 1.

    #[test]
    fn play_block_i16_48k_stereo_is_the_ring_unchanged() {
        let stream = AudioPlaybackStream::new(None);
        // A known ramp, well inside the i16 range: 8 stereo frames.
        let known: Vec<i16> = (0..16i32).map(|i| (i * 512 - 4096) as i16).collect();
        {
            let ring = stream.shared.ring_buffer.read().unwrap_or_else(|p| p.into_inner());
            ring.write(&known);
        }
        let mut converter = FromPlayer::new(PLAYER_CHANNELS, PLAYER_RATE).expect("limits");
        // Pre-filled: the fill must overwrite every sample.
        let mut output = vec![7i16; 32];
        play_block(&mut converter, &stream.shared.ring_buffer, &mut output);
        // 48 kHz stereo i16 plays the ring bit for bit (row F6), and
        // the silence behind it is the ring's own.
        assert_eq!(&output[..16], &known[..]);
        assert!(output[16..].iter().all(|&s| s == 0));
    }

    #[test]
    fn play_block_f32_six_channels_maps_left_right_then_silence() {
        let stream = AudioPlaybackStream::new(None);
        {
            let ring = stream.shared.ring_buffer.read().unwrap_or_else(|p| p.into_inner());
            ring.write(&[16384, -16384, 8192, -8192]);
        }
        let mut converter = FromPlayer::new(6, PLAYER_RATE).expect("limits");
        let mut output = vec![f32::NAN; 12];
        play_block(&mut converter, &stream.shared.ring_buffer, &mut output);
        // Left, right, then the equilibrium (f32 silence is 0).
        assert_eq!(&output[..2], &[0.5, -0.5]);
        assert!(output[2..6].iter().all(|&s| s == 0.0));
        assert_eq!(&output[6..8], &[0.25, -0.25]);
        assert!(output[8..12].iter().all(|&s| s == 0.0));
    }

    #[test]
    fn play_block_empty_ring_gives_silence() {
        let ring: RwLock<Arc<RingBuffer>> = RwLock::new(Arc::new(RingBuffer::new(64)));
        let mut converter = FromPlayer::new(PLAYER_CHANNELS, PLAYER_RATE).expect("limits");
        // u8 silence is its equilibrium, 128 — not 0.
        let mut out_u8 = vec![9u8; 8];
        play_block(&mut converter, &ring, &mut out_u8);
        assert!(out_u8.iter().all(|&s| s == 128));
        // f32 silence is 0.
        let mut out_f32 = vec![9.0f32; 8];
        play_block(&mut converter, &ring, &mut out_f32);
        assert!(out_f32.iter().all(|&s| s == 0.0));
    }

    #[test]
    fn play_block_after_ring_swap_48k_is_exactly_the_new_ring() {
        let stream = AudioPlaybackStream::new(None);
        let mut converter = FromPlayer::new(PLAYER_CHANNELS, PLAYER_RATE).expect("limits");
        {
            let ring = stream.shared.ring_buffer.read().unwrap_or_else(|p| p.into_inner());
            ring.write(&[100, 200, 300, 400]);
        }
        let mut output = vec![0i16; 16];
        play_block(&mut converter, &stream.shared.ring_buffer, &mut output);
        assert_eq!(&output[..4], &[100, 200, 300, 400]);
        assert!(output[4..].iter().all(|&s| s == 0));

        // Swap under the running converter: the next block holds only
        // the new ring's sound — equal rates pass through without any
        // history, so it is exact.
        let new_ring = Arc::new(RingBuffer::new(64));
        new_ring.write(&[-100, -200, -300, -400, 500, 600]);
        stream.set_ring_buffer(new_ring);
        let mut output = vec![9i16; 16];
        play_block(&mut converter, &stream.shared.ring_buffer, &mut output);
        assert_eq!(&output[..6], &[-100, -200, -300, -400, 500, 600]);
        assert!(output[6..].iter().all(|&s| s == 0));
    }

    #[test]
    fn play_block_after_ring_swap_44100_holds_only_the_new_ring_after_the_history() {
        let stream = AudioPlaybackStream::new(None);
        let mut converter = FromPlayer::new(PLAYER_CHANNELS, 44_100).expect("limits");
        // The old ring: a loud constant that must not survive the swap.
        {
            let ring = stream.shared.ring_buffer.read().unwrap_or_else(|p| p.into_inner());
            let old: Vec<i16> = [30000i16, -30000].into_iter().cycle().take(16).collect();
            ring.write(&old);
        }
        let mut output = vec![0i16; 1024];
        play_block(&mut converter, &stream.shared.ring_buffer, &mut output);

        // The new ring: a quieter constant, long enough to feed the run.
        let new_ring = Arc::new(RingBuffer::new(200_000));
        let new_samples: Vec<i16> =
            [10000i16, -10000].into_iter().cycle().take(160_000).collect();
        new_ring.write(&new_samples);
        stream.set_ring_buffer(new_ring);

        // Run far past the filter's history (a few hundred frames at
        // most): the last block holds only the new ring's constant.
        // The filter's rounding leaves at most one i16 step.
        let mut block = vec![0i16; 1024];
        for _ in 0..128 {
            play_block(&mut converter, &stream.shared.ring_buffer, &mut block);
        }
        assert!(
            block
                .as_chunks::<2>()
                .0
                .iter()
                .all(|frame| (frame[0] - 10000).abs() <= 1 && (frame[1] + 10000).abs() <= 1),
            "the last block must hold only the new ring's sound"
        );
    }

    // Task C7 (row F9): the capture callback body, with a known ring
    // and no device — whatever the device gives, the ring gets 48 kHz
    // stereo.

    /// Pushes one second of the device stream — `rate` frames of
    /// `channels` channels each — in blocks that do not divide the
    /// second, and hands back everything the ring got. The ring is made
    /// big enough that nothing overflows. `make_sample` builds the
    /// interleaved stream's frame number `n`, channel `channel`.
    fn capture_second<S>(
        converter: &mut ToPlayer,
        rate: u32,
        channels: usize,
        make_sample: impl Fn(usize, usize) -> S,
    ) -> Vec<i16>
    where
        S: cpal::SizedSample,
        f32: cpal::FromSample<S>,
    {
        let ring = RingBuffer::new(100_000);
        let total = (rate as usize) * channels;
        let mut sent = 0;
        let mut index = 0;
        while sent < total {
            let take = 256.min(total - sent);
            let block: Vec<S> = (0..take)
                .map(|k| make_sample((index + k) / channels, (index + k) % channels))
                .collect();
            capture_block(converter, &ring, &block);
            index += take;
            sent += take;
        }
        let mut out = marked_output(100_000);
        let read = ring.read(&mut out);
        out.truncate(read);
        out
    }

    /// One second of mono 44.1 kHz i16 comes out as about 48000 frames
    /// — the exact count is what the filter's settling leaves — left
    /// equals right, and the 1 kHz tone keeps its pitch.
    #[test]
    fn capture_block_mono_44k16_lands_48k_stereo_at_the_same_pitch() {
        let mut converter = ToPlayer::new(
            SoundFormat::new(SampleKind::I16, 1, 44_100).expect("the device format is valid"),
        );
        let amplitude: f32 = 29_000.0;
        let out = capture_second(&mut converter, 44_100, 1, |n, _| {
            let phase = 2.0 * std::f32::consts::PI * 1000.0 * n as f32 / 44_100.0;
            (phase.sin() * amplitude) as i16
        });

        let frames = out.len() / 2;
        assert!(
            (48_000 - 64..=48_000).contains(&frames),
            "one second in gives about 48000 frames out, got {frames}"
        );
        // Mono lands on both sides: every frame holds the same value.
        assert!(
            out.as_chunks::<2>()
                .0
                .iter()
                .all(|frame| frame[0] == frame[1]),
            "mono must land on both sides"
        );
        // The 1 kHz tone keeps its pitch: past the filter's settling,
        // every frame follows the ideal 48 kHz sine, and the sign
        // changes keep the 1 kHz spacing.
        let left: Vec<i16> = out.as_chunks::<2>().0.iter().map(|f| f[0]).collect();
        for (n, &value) in left.iter().enumerate() {
            if n < 64 {
                continue; // the filter settles over its width
            }
            let expected =
                (2.0 * std::f32::consts::PI * 1000.0 * n as f32 / 48_000.0).sin() * amplitude;
            assert!(
                (value as f32 - expected).abs() <= 0.02 * amplitude,
                "frame {n}: got {value}, expected about {expected:.0}"
            );
        }
        // A sample that lands exactly on zero belongs to no side: the
        // zeros go, and every true crossing then shows as one sign
        // change between its neighbours.
        let non_zero: Vec<i16> = left.iter().copied().filter(|&value| value != 0).collect();
        let crossings = non_zero
            .windows(2)
            .filter(|pair| (pair[0] as i32) * (pair[1] as i32) < 0)
            .count();
        // 1 kHz over about a second: about 2000 sign changes.
        assert!(
            (1_900..=2_100).contains(&crossings),
            "the 1 kHz tone must keep its pitch, got {crossings} crossings"
        );
    }

    /// At the player's own rate the device's samples land bit for bit,
    /// also when a block ends in the middle of a frame: the half frame
    /// waits for the next block, and the extremes survive.
    #[test]
    fn capture_block_stereo_48k16_lands_bit_for_bit_across_split_blocks() {
        let mut converter = ToPlayer::new(
            SoundFormat::new(SampleKind::I16, 2, 48_000).expect("the device format is valid"),
        );
        let ring = RingBuffer::new(1_024);

        // The first block ends in the middle of a frame.
        capture_block(&mut converter, &ring, &[1_000i16, 2_000, 3_000]);
        capture_block(&mut converter, &ring, &[4_000i16, 5_000, 6_000, 7_000]);
        capture_block(&mut converter, &ring, &[i16::MIN, i16::MAX]);
        // The last frame completes here.
        capture_block(&mut converter, &ring, &[0i16]);

        let mut out = marked_output(16);
        let read = ring.read(&mut out);
        assert_eq!(read, 10, "ten samples in, ten samples out");
        assert_eq!(
            &out[..10],
            &[1_000i16, 2_000, 3_000, 4_000, 5_000, 6_000, 7_000, i16::MIN, i16::MAX, 0]
        );
        // The ring's own silence fills the rest of the output, not the
        // marker: a short read never leaves old bytes behind.
        assert!(out[10..].iter().all(|&s| s == 0));
    }

    /// A device with more channels than the ring keeps the first two
    /// and drops the rest — the markers never reach the ring.
    #[test]
    fn capture_block_f32_six_channels_takes_the_first_two() {
        let mut converter = ToPlayer::new(
            SoundFormat::new(SampleKind::F32, 6, 44_100).expect("the device format is valid"),
        );
        let out = capture_second(&mut converter, 44_100, 6, |n, channel| match channel {
            0 => (2.0 * std::f32::consts::PI * 440.0 * n as f32 / 44_100.0).sin(),
            1 => (2.0 * std::f32::consts::PI * 880.0 * n as f32 / 44_100.0).sin(),
            _ => 0.5,
        });

        let frames = out.len() / 2;
        assert!(
            (48_000 - 64..=48_000).contains(&frames),
            "one second in gives about 48000 frames out, got {frames}"
        );
        // Left follows the 440 Hz channel, right the 880 Hz one, both
        // past the filter's settling; the markers stay out.
        // The ring only ever holds whole stereo frames, so the chunks
        // are whole and the conversion cannot fail.
        let chunks: Vec<[i16; 2]> = out.as_chunks::<2>().0.into();
        for (n, frame) in chunks.iter().enumerate().skip(64) {
            let left = (2.0 * std::f32::consts::PI * 440.0 * n as f32 / 48_000.0).sin() * 32768.0;
            let right =
                (2.0 * std::f32::consts::PI * 880.0 * n as f32 / 48_000.0).sin() * 32768.0;
            assert!(
                (frame[0] as f32 - left).abs() <= 700.0,
                "frame {n} left: got {}, expected about {left:.0}",
                frame[0]
            );
            assert!(
                (frame[1] as f32 - right).abs() <= 700.0,
                "frame {n} right: got {}, expected about {right:.0}",
                frame[1]
            );
        }
    }

    /// Row F9: the ring holds the player's 48 kHz stereo whatever the
    /// configured rate is, so its size comes from the player and the
    /// latency, not from the device's rate.
    #[test]
    fn a_configured_rate_gives_the_ring_the_players_size() {
        let at_44k = AudioCaptureStream::new("card-a".to_string(), None, 44_100, 20);
        let at_48k = AudioCaptureStream::new("card-b".to_string(), None, 48_000, 20);
        assert_eq!(at_44k.ring_buffer.capacity, at_48k.ring_buffer.capacity);
        // Twice the latency, as always: 48 kHz stereo is 96 samples per
        // ms, so 20 ms gives 96 * 20 * 2.
        assert_eq!(at_48k.ring_buffer.capacity, 96 * 20 * 2);
    }

    // Task C7 (rows F10, F11): the one macro that names every PCM
    // format must give, for every format choose_format can choose, a
    // type whose FORMAT is the format itself; DSD has no arm and goes
    // to the last one.
    #[test]
    fn pcm_sample_format_list_covers_every_choosable_format() {
        let mut listed: Vec<cpal::SampleFormat> = Vec::new();
        let mut reached_last_arm = 0;
        for format in [
            cpal::SampleFormat::I8,
            cpal::SampleFormat::I16,
            cpal::SampleFormat::I24,
            cpal::SampleFormat::I32,
            cpal::SampleFormat::I64,
            cpal::SampleFormat::U8,
            cpal::SampleFormat::U16,
            cpal::SampleFormat::U24,
            cpal::SampleFormat::U32,
            cpal::SampleFormat::U64,
            cpal::SampleFormat::F32,
            cpal::SampleFormat::F64,
            cpal::SampleFormat::DsdU8,
            cpal::SampleFormat::DsdU16,
            cpal::SampleFormat::DsdU32,
        ] {
            // The arm for `format` carries a type whose FORMAT is the
            // format itself; DSD has no arm and lands in the last one.
            with_pcm_type!(
                format,
                S => {
                    listed.push(format);
                    assert_eq!(<S as cpal::SizedSample>::FORMAT, format);
                },
                other => {
                    reached_last_arm += 1;
                    assert!(other.is_dsd(), "{other} must be DSD");
                }
            );

            // A device offering only this format gets a chosen offer:
            // the build path has an arm for it.
            let offers = [Offer {
                channels: PLAYER_CHANNELS,
                min_rate: PLAYER_RATE,
                max_rate: PLAYER_RATE,
                sample: format,
            }];
            let chosen = choose_format(&offers, PLAYER_RATE);
            if format.is_dsd() {
                assert!(chosen.is_none(), "a DSD-only device must be unusable");
            } else {
                let chosen = chosen.expect("a PCM offer must be choosable");
                assert_eq!(offers[chosen.index].sample, format);
            }
        }
        assert_eq!(listed.len(), 12, "the macro has one arm per PCM type");
        assert_eq!(reached_last_arm, 3, "only DSD reaches the last arm");
    }
}
