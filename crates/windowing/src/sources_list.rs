//! Pure list-model logic for the settings panel's Sources section (epic 8,
//! story "Sources list"): reorder, duplicate, remove + undo, enable toggle,
//! rename (with the audio-settings migration) and the numbers / tags the rows
//! show. Everything here works on the config's `devices` vector so it can be
//! unit-tested without a window.

use device_manager::{remap_active_feed, rename_audio_key};
use pouncelot_config::{AppConfig, ConfigDevice, SourceKind};

/// A source taken out of the list, kept so the removal can be undone.
#[derive(Debug, Clone)]
pub struct RemovedSource {
    pub index: usize,
    pub device: ConfigDevice,
}

/// What kind of feed a source is, shown as a tag on its row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceTag {
    /// Local V4L2 capture card (`by_id`).
    Card,
    /// Network GameStream host (`gamestream`).
    Remote,
    /// Network VNC host (`vnc`).
    Vnc,
    /// Network SPICE host (`spice`).
    Spice,
    /// A Windows machine (`rdp`).
    Rdp,
    /// The screen of a VM on an Incus server (`spice.incus`).
    Incus,
}

impl SourceTag {
    pub fn label(self) -> &'static str {
        match self {
            SourceTag::Card => "Card",
            SourceTag::Remote => "Remote",
            SourceTag::Vnc => "VNC",
            SourceTag::Spice => "SPICE",
            SourceTag::Rdp => "RDP",
            SourceTag::Incus => "Incus",
        }
    }
}

pub fn tag(device: &ConfigDevice) -> SourceTag {
    match device.kind() {
        SourceKind::GameStream(_) => SourceTag::Remote,
        SourceKind::Capture => SourceTag::Card,
        SourceKind::Vnc(_) => SourceTag::Vnc,
        SourceKind::Spice(spice) if spice.incus.is_some() => SourceTag::Incus,
        SourceKind::Spice(_) => SourceTag::Spice,
        SourceKind::Rdp(_) => SourceTag::Rdp,
    }
}

/// Why a rename was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenameError {
    Empty,
    /// Another source already has that name.
    Duplicate,
    OutOfRange,
}

impl std::fmt::Display for RenameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RenameError::Empty => write!(f, "name must not be empty"),
            RenameError::Duplicate => write!(f, "another source already has this name"),
            RenameError::OutOfRange => write!(f, "no such source"),
        }
    }
}

/// 1-based number of `index` among the enabled sources (the F2 / number-key
/// order), or `None` for a disabled or missing source.
pub fn enabled_number(devices: &[ConfigDevice], index: usize) -> Option<usize> {
    let device = devices.get(index)?;
    if !device.enabled {
        return None;
    }
    Some(devices[..index].iter().filter(|d| d.enabled).count() + 1)
}

/// Names of the enabled sources in config order (the runtime feed order).
pub fn enabled_names(devices: &[ConfigDevice]) -> Vec<String> {
    devices.iter().filter(|d| d.enabled).map(|d| d.name.clone()).collect()
}

fn name_taken(devices: &[ConfigDevice], name: &str, except: Option<usize>) -> bool {
    devices
        .iter()
        .enumerate()
        .any(|(i, d)| Some(i) != except && d.name == name)
}

/// First of `base`, `base 2`, `base 3`, ... that no source uses.
pub fn unique_name(devices: &[ConfigDevice], base: &str) -> String {
    if !name_taken(devices, base, None) {
        return base.to_string();
    }
    (2u32..)
        .map(|n| format!("{base} {n}"))
        .find(|candidate| !name_taken(devices, candidate, None))
        .unwrap_or_else(|| base.to_string())
}

/// Name for a duplicate of `name`: `Name (copy)`, then `Name (copy 2)`, ...
pub fn copy_name(devices: &[ConfigDevice], name: &str) -> String {
    let first = format!("{name} (copy)");
    if !name_taken(devices, &first, None) {
        return first;
    }
    (2u32..)
        .map(|n| format!("{name} (copy {n})"))
        .find(|candidate| !name_taken(devices, candidate, None))
        .unwrap_or(first)
}

/// Swap `index` with its predecessor. Returns the new index.
pub fn move_up(devices: &mut [ConfigDevice], index: usize) -> Option<usize> {
    if index == 0 || index >= devices.len() {
        return None;
    }
    devices.swap(index, index - 1);
    Some(index - 1)
}

/// Swap `index` with its successor. Returns the new index.
pub fn move_down(devices: &mut [ConfigDevice], index: usize) -> Option<usize> {
    if index + 1 >= devices.len() {
        return None;
    }
    devices.swap(index, index + 1);
    Some(index + 1)
}

/// Insert a copy of `index` right after it, named uniquely. Returns the
/// copy's index. The copy gets a fresh password-store id when it first
/// saves one (`ensure_id`): keeping the original's id would make both
/// sources share one password (review D).
pub fn duplicate(devices: &mut Vec<ConfigDevice>, index: usize) -> Option<usize> {
    let mut copy = devices.get(index)?.clone();
    copy.name = copy_name(devices, &copy.name);
    copy.id = None;
    devices.insert(index + 1, copy);
    Some(index + 1)
}

/// Take `index` out of the list; the result feeds [`undo_remove`].
pub fn remove(devices: &mut Vec<ConfigDevice>, index: usize) -> Option<RemovedSource> {
    if index >= devices.len() {
        return None;
    }
    Some(RemovedSource { index, device: devices.remove(index) })
}

/// Put a removed source back where it was (clamped to the list length). If its
/// name was taken in the meantime it gets a unique one. Returns its index.
pub fn undo_remove(devices: &mut Vec<ConfigDevice>, removed: RemovedSource) -> usize {
    let RemovedSource { index, mut device } = removed;
    if name_taken(devices, &device.name, None) {
        device.name = unique_name(devices, &device.name);
    }
    let at = index.min(devices.len());
    devices.insert(at, device);
    at
}

/// Flip the enabled flag. Returns the new value.
pub fn toggle_enabled(devices: &mut [ConfigDevice], index: usize) -> Option<bool> {
    let device = devices.get_mut(index)?;
    device.enabled = !device.enabled;
    Some(device.enabled)
}

/// Rename source `index`, moving its `audio.per_device` entry along. Returns
/// whether the name changed. An empty or duplicate name is refused and
/// nothing is touched.
pub fn rename(cfg: &mut AppConfig, index: usize, new_name: &str) -> Result<bool, RenameError> {
    let old = cfg.devices.get(index).ok_or(RenameError::OutOfRange)?.name.clone();
    if new_name.trim().is_empty() {
        return Err(RenameError::Empty);
    }
    if old == new_name {
        return Ok(false);
    }
    if name_taken(&cfg.devices, new_name, Some(index)) {
        return Err(RenameError::Duplicate);
    }
    cfg.devices[index].name = new_name.to_string();
    rename_audio_key(cfg, &old, new_name);
    Ok(true)
}

/// Index to select after removing `removed` from a list that now has `len`
/// entries: the source that took its place, else the new last one.
pub fn selection_after_remove(len: usize, removed: usize) -> usize {
    removed.min(len.saturating_sub(1))
}

/// `state.yaml` index to write after a save, so a restart returns to the same
/// source. `Some` only when the enabled sources' order or set changed and the
/// active one still exists (a rename counts as removal).
pub fn state_remap(old: &[String], new: &[String], active: Option<usize>) -> Option<usize> {
    if old == new {
        return None;
    }
    remap_active_feed(old, new, active)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(name: &str, by_id: &str) -> ConfigDevice {
        ConfigDevice::with_defaults(name, by_id)
    }

    fn names(devices: &[ConfigDevice]) -> Vec<&str> {
        devices.iter().map(|d| d.name.as_str()).collect()
    }

    fn abc() -> Vec<ConfigDevice> {
        vec![dev("A", "/a"), dev("B", "/b"), dev("C", "/c")]
    }

    #[test]
    fn numbers_skip_disabled_sources() {
        let mut d = abc();
        d[1].enabled = false;
        assert_eq!(enabled_number(&d, 0), Some(1));
        assert_eq!(enabled_number(&d, 1), None);
        assert_eq!(enabled_number(&d, 2), Some(2));
        assert_eq!(enabled_number(&d, 9), None);
        assert_eq!(enabled_names(&d), vec!["A".to_string(), "C".to_string()]);
    }

    #[test]
    fn tag_follows_the_device_and_its_label() {
        // Rows: (row name, device, expected tag, expected label). A
        // capture card has a by-id; a remote has a gamestream block;
        // SPICE connects directly or through an Incus VM.
        let card = dev("A", "/a");
        let mut remote = dev("A", "/a");
        remote.by_id.clear();
        remote.gamestream = Some(pouncelot_config::GameStreamConfig::default());
        let mut spice_dev = dev("A", "");
        spice_dev.spice = Some(pouncelot_config::SpiceConfig::default());
        let mut incus_dev = dev("A", "");
        incus_dev.spice = Some(pouncelot_config::SpiceConfig {
            incus: Some(pouncelot_config::SpiceIncusConfig {
                remote: "lab".to_string(),
                project: "default".to_string(),
                instance: "vm1".to_string(),
            }),
            ..Default::default()
        });
        for (name, d, expected, label) in [
            ("card", &card, SourceTag::Card, "Card"),
            ("remote", &remote, SourceTag::Remote, "Remote"),
            ("spice", &spice_dev, SourceTag::Spice, "SPICE"),
            ("incus", &incus_dev, SourceTag::Incus, "Incus"),
        ] {
            assert_eq!(tag(d), expected, "{name}: tag");
            assert_eq!(expected.label(), label, "{name}: label");
        }
    }

    #[test]
    fn move_up_and_down_swap_and_stop_at_edges() {
        let mut d = abc();
        assert_eq!(move_up(&mut d, 0), None);
        assert_eq!(move_up(&mut d, 2), Some(1));
        assert_eq!(names(&d), ["A", "C", "B"]);
        assert_eq!(move_down(&mut d, 1), Some(2));
        assert_eq!(names(&d), ["A", "B", "C"]);
        assert_eq!(move_down(&mut d, 2), None);
        assert_eq!(move_down(&mut d, 7), None);
        assert_eq!(move_up(&mut d, 7), None);
    }

    #[test]
    fn duplicate_inserts_after_with_unique_names() {
        let mut d = abc();
        assert_eq!(duplicate(&mut d, 0), Some(1));
        assert_eq!(names(&d), ["A", "A (copy)", "B", "C"]);
        assert_eq!(duplicate(&mut d, 0), Some(1));
        assert_eq!(names(&d), ["A", "A (copy 2)", "A (copy)", "B", "C"]);
        assert_eq!(duplicate(&mut d, 9), None);
        // The copy keeps the settings of the original.
        assert_eq!(d[1].by_id, "/a");
    }

    // Review D: a duplicated source must not share the original's
    // password-store id, or both would read and write one password.
    #[test]
    fn duplicate_clears_the_password_store_id() {
        let mut d = abc();
        d[0].id = Some("shared-id".to_string());
        assert_eq!(duplicate(&mut d, 0), Some(1));
        assert_eq!(d[0].id.as_deref(), Some("shared-id"));
        assert_eq!(
            d[1].id, None,
            "the copy must get its own id when it first saves a password"
        );
    }

    #[test]
    fn remove_then_undo_restores_position_and_content() {
        let mut d = abc();
        d[1].enabled = false;
        let removed = remove(&mut d, 1).expect("removed");
        assert_eq!(names(&d), ["A", "C"]);
        assert_eq!(selection_after_remove(d.len(), 1), 1);
        assert_eq!(undo_remove(&mut d, removed), 1);
        assert_eq!(names(&d), ["A", "B", "C"]);
        assert!(!d[1].enabled);
        assert!(remove(&mut d, 5).is_none());
    }

    #[test]
    fn undo_clamps_index_and_avoids_name_collision() {
        let mut d = abc();
        let removed = remove(&mut d, 2).expect("removed");
        d.clear();
        d.push(dev("C", "/other"));
        let at = undo_remove(&mut d, removed);
        assert_eq!(at, 1);
        assert_eq!(names(&d), ["C", "C 2"]);
    }

    #[test]
    fn selection_after_removing_last_moves_up() {
        assert_eq!(selection_after_remove(2, 2), 1);
        assert_eq!(selection_after_remove(0, 0), 0);
        assert_eq!(selection_after_remove(3, 0), 0);
    }

    #[test]
    fn toggle_flips_enabled() {
        let mut d = abc();
        assert_eq!(toggle_enabled(&mut d, 0), Some(false));
        assert_eq!(toggle_enabled(&mut d, 0), Some(true));
        assert_eq!(toggle_enabled(&mut d, 4), None);
    }

    #[test]
    fn rename_migrates_audio_per_device_key() {
        let mut cfg = AppConfig::default();
        cfg.devices = abc();
        cfg.audio
            .per_device
            .insert("B".to_string(), Default::default());
        assert_eq!(rename(&mut cfg, 1, "Bee"), Ok(true));
        assert_eq!(cfg.devices[1].name, "Bee");
        assert!(cfg.audio.per_device.contains_key("Bee"));
        assert!(!cfg.audio.per_device.contains_key("B"));
    }

    #[test]
    fn rename_refuses_empty_duplicate_and_out_of_range() {
        let mut cfg = AppConfig::default();
        cfg.devices = abc();
        cfg.audio
            .per_device
            .insert("B".to_string(), Default::default());
        assert_eq!(rename(&mut cfg, 1, "  "), Err(RenameError::Empty));
        assert_eq!(rename(&mut cfg, 1, "A"), Err(RenameError::Duplicate));
        assert_eq!(rename(&mut cfg, 9, "Z"), Err(RenameError::OutOfRange));
        assert_eq!(rename(&mut cfg, 1, "B"), Ok(false));
        assert_eq!(cfg.devices[1].name, "B");
        assert!(cfg.audio.per_device.contains_key("B"));
    }

    #[test]
    fn state_remap_follows_reorder_and_skips_when_unchanged() {
        let old: Vec<String> = ["A", "B", "C"].iter().map(|s| s.to_string()).collect();
        let reordered: Vec<String> = ["C", "A", "B"].iter().map(|s| s.to_string()).collect();
        assert_eq!(state_remap(&old, &old, Some(1)), None);
        assert_eq!(state_remap(&old, &reordered, Some(1)), Some(2));
        assert_eq!(state_remap(&old, &reordered, None), None);
        let without_b: Vec<String> = ["A", "C"].iter().map(|s| s.to_string()).collect();
        assert_eq!(state_remap(&old, &without_b, Some(1)), None);
        assert_eq!(state_remap(&old, &without_b, Some(2)), Some(1));
    }
}
