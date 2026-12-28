use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use log::{debug, error, info, warn};
use serde::{Deserialize, Serialize};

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

impl DeviceAudioConfig {
    pub fn is_enabled(&self) -> bool {
        self.audio_enabled.unwrap_or(true)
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
        let capacity = capacity.max(64);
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

    pub fn write(&self, samples: &[i16]) -> usize {
        let mut inner = self.lock_safe();
        let mut written = 0;

        for sample in samples {
            if inner.full {
                inner.read_pos = (inner.read_pos + 1) % self.capacity;
                inner.full = false;
            }

            let wp = inner.write_pos;
            inner.buffer[wp] = *sample;
            inner.write_pos = (wp + 1) % self.capacity;
            written += 1;

            if inner.write_pos == inner.read_pos {
                inner.full = true;
            }
        }

        written
    }

    pub fn read(&self, output: &mut [i16]) -> usize {
        let mut inner = self.lock_safe();
        let avail = Self::calc_avail(inner.read_pos, inner.write_pos, self.capacity, inner.full);

        if avail == 0 {
            output.iter_mut().for_each(|s| *s = 0);
            return output.len();
        }

        let n = avail.min(output.len());
        let rp = inner.read_pos;
        for i in 0..n {
            output[i] = inner.buffer[(rp + i) % self.capacity];
        }
        inner.read_pos = (rp + n) % self.capacity;
        if inner.read_pos == inner.write_pos {
            inner.full = false;
        }
        n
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

/// Helper: Find device by name (shared between capture/playback).
/// Handles ALSA device name formats like "plughw:CARD=X,DEV=0" or plain card names.
fn find_device_by_name(host: &cpal::Host, name: &str) -> Result<cpal::Device, AudioError> {
    // First try exact substring match (works for CPAL-format names like plughw:CARD=X,DEV=0)
    for device in host.input_devices().map_err(|e| {
        AudioError::NoCaptureDevice(format!("Failed to enumerate input devices: {}", e))
    })? {
        if let Ok(desc) = device.description() {
            let desc_str = desc.to_string();
            if desc_str.contains(name) || name.contains(&desc_str) {
                return Ok(device);
            }
        }
    }

    // Try parsing as ALSA device and matching by card index/name
    if let Some((card_idx, card_name)) = parse_alsa_device_name(name) {
        for device in host.input_devices().map_err(|e| {
            AudioError::NoCaptureDevice(format!("Failed to enumerate input devices: {}", e))
        })? {
            if let Ok(desc) = device.description() {
                let desc_str = desc.to_string();
                // Match by integer card index (e.g., plughw:3,0 -> match "CARD=X" where X is card 3's name)
                if card_idx >= 0 {
                    if let Some(expected_name) = get_card_name_for_index(card_idx) {
                        if desc_str.contains(&expected_name) || desc_str.contains(&card_idx.to_string()) {
                            return Ok(device);
                        }
                    }
                    // Also match the raw card number in the device name
                    if desc_str.contains(&format!("{}", card_idx)) {
                        return Ok(device);
                    }
                }
                // Match by ALSA card name (e.g., CARD=X)
                if !card_name.is_empty() && desc_str.contains(&card_name) {
                    return Ok(device);
                }
            }
        }
    }

    Err(AudioError::NoCaptureDevice(format!("Device '{}' not found", name)))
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
    BuildStreamError(cpal::BuildStreamError),
    PlayStreamError(cpal::PlayStreamError),
    StreamError(cpal::StreamError),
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

/// Minimal view of a running audio stream, so [`AudioCaptureStream::stop`]
/// can be tested with a fake stream instead of a real sound device.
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

/// Throttling error handler for one capture stream's cpal error callback.
///
/// After a device is unplugged the ALSA backend calls the error callback in
/// a tight loop. The first real error is logged once and marks the stream
/// inactive; every further error is not logged and sleeps 100 ms holding no
/// lock, so the loop neither floods the log nor burns CPU. Buffer underruns
/// are harmless: they are logged at debug level and otherwise ignored.
struct StreamErrorHandler {
    card_name: String,
    active: Arc<Mutex<bool>>,
    /// True once the first real (non-underrun) error has been handled.
    errored: AtomicBool,
}

impl StreamErrorHandler {
    fn new(card_name: String, active: Arc<Mutex<bool>>) -> Self {
        Self {
            card_name,
            active,
            errored: AtomicBool::new(false),
        }
    }

    fn on_error(&self, err: cpal::StreamError) {
        if err == cpal::StreamError::BufferUnderrun {
            debug!("[audio-capture {}] buffer underrun (harmless)", self.card_name);
            return;
        }

        if self.errored.swap(true, Ordering::SeqCst) {
            // Already reported: stay quiet and throttle the callback loop.
            std::thread::sleep(Duration::from_millis(100));
            return;
        }

        error!("[audio-capture {}] stream error: {}", self.card_name, err);
        let mut a = self.active.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        *a = false;
    }
}

/// Audio Capture Stream (Story 10.2)
pub struct AudioCaptureStream {
    card_name: String,
    input_device_name: Option<String>,
    stream: Mutex<Option<Box<dyn RunningStream>>>,
    ring_buffer: Arc<RingBuffer>,
    active: Arc<Mutex<bool>>,
    /// Configured sample rate for this capture stream.
    config_sample_rate: u32,
}

impl AudioCaptureStream {
    pub fn new(
        card_name: String,
        input_device_name: Option<String>,
        sample_rate: u32,
        channels: u16,
        latency_ms: u32,
    ) -> Self {
        let samples_per_ms = (sample_rate as f64 * channels as f64) / 1000.0;
        let capacity = (samples_per_ms * latency_ms as f64 * 2.0) as usize;

        Self {
            card_name,
            input_device_name,
            stream: Mutex::new(None),
            ring_buffer: Arc::new(RingBuffer::new(capacity)),
            active: Arc::new(Mutex::new(false)),
            config_sample_rate: sample_rate,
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
        let sample_rate = self.config_sample_rate;
        let channels = self.detect_channels(&device)?;

        let config = self.find_config(&device, sample_rate, channels)?;

        let ring_buffer = self.ring_buffer.clone();
        let card_name_1 = self.card_name.clone();
        // Share the active flag with the error callback for disconnect detection.
        let error_handler = Arc::new(StreamErrorHandler::new(
            self.card_name.clone(),
            Arc::clone(&self.active),
        ));

        let stream = device
            .build_input_stream(
                &config.into(),
                move |data: &[i16], _: &_| {
                    let _written = ring_buffer.write(data);
                    debug!(
                        "[audio-capture {}] captured {} samples",
                        card_name_1, data.len()
                    );
                },
                move |err| {
                    // catch_unwind prevents callback panics from poisoning mutexes further
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        error_handler.on_error(err);
                    }));
                },
                None,
            )
            .map_err(AudioError::BuildStreamError)?;

        stream.play().map_err(AudioError::PlayStreamError)?;

        let mut s = self.stream.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        *s = Some(Box::new(stream));
        {
            let mut a = self.active.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            *a = true;
        }

        info!(
            "[audio-capture {}] started: device={:?}, rate={}Hz, channels={}",
            self.card_name, self.input_device_name, sample_rate, channels
        );

        Ok(())
    }

    pub fn stop(&mut self) -> Result<(), AudioError> {
        // Take the stream out and release the guard at the end of this
        // statement. The pause and the drop below then hold no lock: dropping
        // a cpal stream joins its worker thread, and that thread may be
        // inside the error callback waiting for the `active` lock — holding
        // it here would deadlock. Closes the stream whether or not it is
        // still marked active (an unplugged device makes the error callback
        // clear `active` first).
        let stream = self
            .stream
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        let had_stream = stream.is_some();
        let was_active = match self.active.lock() {
            Ok(g) => *g,
            Err(_) => {
                warn!("[audio-capture {}] active mutex poisoned — treating as inactive", self.card_name);
                false
            }
        };

        if let Some(s) = stream {
            s.pause();
            drop(s);
        }

        {
            let mut a = self.active.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            *a = false;
        }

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
        if let Some(ref device_name) = self.input_device_name {
            if let Ok(device) = find_device_by_name(host, device_name) {
                return Ok(device);
            }
            warn!(
                "[audio-capture {}] specified device '{}' not found, using default",
                self.card_name, device_name
            );
        }

        host.default_input_device()
            .ok_or(AudioError::NoCaptureDevice(
                "No input device available".to_string(),
            ))
    }

    fn detect_channels(&self, device: &cpal::Device) -> Result<u16, AudioError> {
        let configs: Vec<_> = device
            .supported_input_configs()
            .map_err(|e| {
                AudioError::NoCaptureDevice(format!("Failed to get supported configs: {}", e))
            })?
            .collect();

        if let Some(c) = configs.iter().find(|c| c.channels() == 2) {
            return Ok(c.channels());
        }
        configs
            .first()
            .map(|c| c.channels())
            .ok_or(AudioError::NoCaptureDevice(
                "No supported input configurations".to_string(),
            ))
    }

    fn find_config(
        &self,
        device: &cpal::Device,
        target_sr: u32,
        target_ch: u16,
    ) -> Result<cpal::SupportedStreamConfig, AudioError> {
        let configs: Vec<_> = device
            .supported_input_configs()
            .map_err(|e| {
                AudioError::NoCaptureDevice(format!("Failed to get input configs: {}", e))
            })?
            .collect();

        for cr in &configs {
            if cr.channels() == target_ch {
                let min = cr.min_sample_rate();
                let max = cr.max_sample_rate();
                if min <= target_sr && target_sr <= max {
                    return Ok(cr.with_sample_rate(target_sr));
                }
            }
        }
        for cr in &configs {
            let min = cr.min_sample_rate();
            let max = cr.max_sample_rate();
            if min <= target_sr && target_sr <= max {
                return Ok(cr.with_sample_rate(target_sr));
            }
        }

        Err(AudioError::NoCaptureDevice(
            "No compatible input config found".to_string(),
        ))
    }
}

/// Audio Playback Stream (Story 10.2)
/// Uses a single shared ring buffer that can be swapped when the active capture device changes.
pub struct AudioPlaybackStream {
    stream: Mutex<Option<cpal::Stream>>,
    active: Arc<Mutex<bool>>,
    /// Shared ring buffer — swapped via set_ring_buffer() when active device changes.
    /// Uses RwLock so the playback callback can read without blocking (single mutex
    /// acquisition instead of two-level lock). Swaps use write lock.
    ring_buffer: Arc<RwLock<Arc<RingBuffer>>>,
    output_device_name: Option<String>,
}

impl AudioPlaybackStream {
    pub fn new(output_device_name: Option<String>) -> Self {
        // Start with an empty ring buffer (outputs silence until first capture starts)
        let empty_rb = Arc::new(RingBuffer::new(960)); // 10ms at 48kHz stereo
        Self {
            stream: Mutex::new(None),
            active: Arc::new(Mutex::new(false)),
            ring_buffer: Arc::new(RwLock::new(empty_rb)),
            output_device_name,
        }
    }

    /// Swap the ring buffer to a new capture device's buffer.
    /// Call this when the active audio source changes (e.g., feed switch).
    pub fn set_ring_buffer(&self, ring_buffer: Arc<RingBuffer>) {
        // Write lock for swapping — blocks only other writers, not readers (callbacks)
        let mut rb = self.ring_buffer.write().unwrap_or_else(|poisoned| poisoned.into_inner());
        *rb = ring_buffer;
    }

    pub fn start(&mut self) -> Result<(), AudioError> {
        let is_active = match self.active.lock() {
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
            let existing = self.stream.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            if existing.is_some() {
                warn!("[audio-playback] another thread already started — skipping");
                return Ok(());
            }
        }

        let host = cpal::default_host();
        let device = self.select_output_device(&host)?;
        let sample_rate: u32 = 48_000;
        let channels: u16 = 2;

        let config = self.find_output_config(&device, sample_rate, channels)?;

        // Clone references for closure capture
        let ring_buffer = Arc::clone(&self.ring_buffer);
        let active_err = Arc::clone(&self.active);
        let output_name = self.output_device_name.clone();

        let stream = device
            .build_output_stream(
                &config.into(),
                move |output: &mut [i16], _: &_| {
                    // catch_unwind + single RwLock read (no double-locking vs set_ring_buffer)
                    // On panic, zero-fill output to prevent stale audio artifacts
                    let ok = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        let rb = ring_buffer.read().unwrap_or_else(|poisoned| poisoned.into_inner());
                        rb.read(output);
                    }));
                    if ok.is_err() {
                        error!("[audio-playback] callback panicked — outputting silence");
                        for sample in output.iter_mut() {
                            *sample = 0;
                        }
                    }
                },
                move |err| {
                    // catch_unwind + active=false mirrors input callback protection
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        error!("[audio-playback] stream error: {}", err);
                        // Mark inactive so the pipeline knows playback has stopped
                        if let Ok(mut a) = active_err.lock() {
                            *a = false;
                        }
                    }));
                },
                None,
            )
            .map_err(AudioError::BuildStreamError)?;

        stream.play().map_err(AudioError::PlayStreamError)?;

        let mut s = self.stream.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        *s = Some(stream);
        {
            let mut a = self.active.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            *a = true;
        }

        info!("[audio-playback] started: device={:?}", output_name);
        Ok(())
    }

    pub fn stop(&mut self) -> Result<(), AudioError> {
        let mut a = self.active.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if !*a {
            return Ok(());
        }

        let stream = self.stream.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).take();
        if let Some(s) = stream {
            StreamTrait::pause(&s).ok();
            drop(s);
        }

        *a = false;
        info!("[audio-playback] stopped");
        Ok(())
    }

    pub fn is_active(&self) -> bool {
        match self.active.lock() {
            Ok(g) => *g,
            Err(_) => false, // poisoned — treat as inactive
        }
    }

    fn select_output_device(&self, host: &cpal::Host) -> Result<cpal::Device, AudioError> {
        if let Some(ref device_name) = self.output_device_name {
            if let Ok(device) = find_output_device_by_name(host, device_name) {
                return Ok(device);
            }
            warn!(
                "[audio-playback] specified device '{}' not found, using default",
                device_name
            );
        }

        host.default_output_device()
            .ok_or(AudioError::NoPlaybackDevice)
    }

    fn find_output_config(
        &self,
        device: &cpal::Device,
        target_sr: u32,
        target_ch: u16,
    ) -> Result<cpal::SupportedStreamConfig, AudioError> {
        let configs: Vec<_> = device
            .supported_output_configs()
            .map_err(|_| AudioError::NoPlaybackDevice)?
            .collect();

        for cr in &configs {
            if cr.channels() == target_ch {
                let min = cr.min_sample_rate();
                let max = cr.max_sample_rate();
                if min <= target_sr && target_sr <= max {
                    return Ok(cr.with_sample_rate(target_sr));
                }
            }
        }
        for cr in &configs {
            let min = cr.min_sample_rate();
            let max = cr.max_sample_rate();
            if min <= target_sr && target_sr <= max {
                return Ok(cr.with_sample_rate(target_sr));
            }
        }

        Err(AudioError::NoPlaybackDevice)
    }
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
    /// silently staying on the removed source.
    pub fn remove_external_source(&mut self, name: &str) {
        self.external_sources.remove(name);
        if self.active_device.as_deref() == Some(name) {
            self.active_device = None;
        }
    }

    pub fn add_capture(
        &mut self,
        device_name: &str,
        audio_input_device: Option<String>,
    ) -> Result<(), AudioError> {
        let device_audio = self.config.per_device.get(device_name);
        let enabled = device_audio
            .and_then(|d| d.audio_enabled)
            .unwrap_or(self.config.enabled);

        if !enabled {
            debug!("[audio-pipeline] audio disabled for device '{}'", device_name);
            return Ok(());
        }

        let sample_rate = device_audio
            .and_then(|d| d.sample_rate)
            .unwrap_or(self.config.sample_rate);

        let capture = AudioCaptureStream::new(
            device_name.to_string(),
            audio_input_device.or_else(|| {
                device_audio.and_then(|d| d.audio_input_device.clone())
            }),
            sample_rate,
            self.config.channels,
            self.config.capture_latency_ms,
        );

        self.captures.insert(device_name.to_string(), capture);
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
        // (no stop/start gap between captures).
        for (name, capture) in self.captures.iter_mut() {
            if let Err(e) = capture.start() {
                warn!("[audio-pipeline] failed to start capture '{}': {}", name, e);
            }
        }

        info!(
            "[audio-pipeline] started, {} capture streams active",
            self.captures.len()
        );
        Ok(())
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

        if let Some(ref mut playback) = self.playback {
            playback.set_ring_buffer(ring);
        }

        info!("[audio-pipeline] switched active audio to '{}'", device_name);
        self.active_device = Some(device_name.to_string());

        Ok(())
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
        Arc::clone(&playback.ring_buffer.read().expect("ring lock"))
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
        let capture = AudioCaptureStream::new("fake-card".to_string(), None, 48_000, 2, 20);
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
        handler.on_error(cpal::StreamError::DeviceNotAvailable);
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
                inner.on_error(cpal::StreamError::DeviceNotAvailable);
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
        handler.on_error(cpal::StreamError::DeviceNotAvailable);
        assert!(!*active.lock().expect("active lock"));

        // Second real error: no lock taken while it waits at least 100 ms.
        let start = std::time::Instant::now();
        handler.on_error(cpal::StreamError::DeviceNotAvailable);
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
        handler.on_error(cpal::StreamError::BufferUnderrun);
        assert!(start.elapsed() < Duration::from_millis(100));
        assert!(*active.lock().expect("active lock"), "underrun must not deactivate");

        // An underrun after a real error must not consume the throttle slot.
        handler.on_error(cpal::StreamError::DeviceNotAvailable);
        assert!(!*active.lock().expect("active lock"));
        let start = std::time::Instant::now();
        handler.on_error(cpal::StreamError::BufferUnderrun);
        assert!(start.elapsed() < Duration::from_millis(100));
    }

    #[test]
    fn stop_twice_is_fine() {
        let (fake, dropped, _) = FakeStream::new();
        let (mut capture, _active) = capture_with_fake_stream(Box::new(fake), true);

        capture.stop().expect("first stop");
        assert!(dropped.load(Ordering::SeqCst));
        capture.stop().expect("second stop must be a no-op");
    }
}
