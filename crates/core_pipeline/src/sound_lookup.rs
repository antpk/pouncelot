//! Finds the sound card that lives on the same USB device as a video node.
//!
//! A capture card's video node (`/dev/videoN`, often reached through a
//! `/dev/v4l/by-id/` link) and its sound card are two devices of the same
//! USB product. sysfs knows exactly which: the video node's `device` symlink
//! and the sound card's `device` symlink share a parent folder — the USB
//! device folder. Comparing folders is exact, unlike matching parts of ALSA
//! names, which could pick a webcam's microphone or a second card of the
//! same model.

use std::path::{Path, PathBuf};

/// What [`usb_sound_card`] found for a video node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UsbSound {
    /// The video node is not on USB (for example a PCI capture card), so
    /// there is no USB sound card to look for.
    NotOnUsb,
    /// The node is on USB, but its sound card has not appeared in sysfs yet
    /// — or the card itself is away. The caller retries later.
    NoSoundCardYet,
    /// The ALSA device name of the sound card on the same USB device, in
    /// the form `plughw:CARD=<id>,DEV=0`.
    Name(String),
}

/// Find the sound card on the same USB device as the video node at
/// `video_path`.
///
/// `sys_class` is the sysfs class root (normally `/sys/class`); it is a
/// parameter so tests can point the lookup at a fake sysfs in a temporary
/// folder. `video_path` is the V4L2 device path; it may be a
/// `/dev/v4l/by-id/` symlink.
pub fn usb_sound_card(sys_class: &Path, video_path: &Path) -> UsbSound {
    // The node may be a /dev/v4l/by-id/ link; resolve it to the real node.
    // A path that cannot be resolved means the card is away — we cannot know
    // that it is not USB, so the caller tries again later.
    let node = match video_path.canonicalize() {
        Ok(node) => node,
        Err(_) => return UsbSound::NoSoundCardYet,
    };
    let node_name = match node.file_name().and_then(|name| name.to_str()) {
        Some(name) => name,
        None => return UsbSound::NotOnUsb,
    };
    if !is_video_node_name(node_name) {
        log::debug!("sound lookup: {} is not a video node", node.display());
        return UsbSound::NotOnUsb;
    }

    // <sys_class>/video4linux/videoN/device is the USB interface folder of
    // the node (for example .../usb1/1-4/1-4:1.0). If it cannot be resolved
    // the video4linux entry is not in sysfs — the card is away.
    let device_link = sys_class.join("video4linux").join(node_name).join("device");
    let interface = match device_link.canonicalize() {
        Ok(interface) => interface,
        Err(_) => return UsbSound::NoSoundCardYet,
    };
    let Some(video_device) = usb_device_folder(&interface) else {
        log::debug!("sound lookup: {} is not on USB", node.display());
        return UsbSound::NotOnUsb;
    };

    // Walk the sound cards in ascending number order, so the answer never
    // depends on directory order.
    for number in sound_card_numbers(sys_class) {
        let card_dir = sys_class.join("sound").join(format!("card{number}"));
        let Ok(card_device) = card_dir.join("device").canonicalize() else {
            continue;
        };
        // The sound card's device link points at its USB interface folder;
        // its parent is the USB device folder, which must be the video
        // node's own.
        if card_device.parent() != Some(video_device.as_path()) {
            continue;
        }
        let Some(id) = sound_card_id(&card_dir) else {
            continue;
        };
        let name = format!("plughw:CARD={id},DEV=0");
        log::debug!("sound lookup: {} sound is {name}", node.display());
        return UsbSound::Name(name);
    }
    UsbSound::NoSoundCardYet
}

/// The file name of a V4L2 video node: `video` followed by digits.
fn is_video_node_name(name: &str) -> bool {
    let rest = match name.strip_prefix("video") {
        Some(rest) => rest,
        None => return false,
    };
    !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit())
}

/// The USB device folder of `interface` (the folder an interface folder sits
/// in), when the folder really belongs to a USB device.
///
/// A folder counts as USB when the interface name holds a `:` — USB
/// interface folders are named like `1-4:1.0` — and its parent holds an
/// `idVendor` file, which every USB device folder has. PCI device folder
/// names hold `:` too (`0000:01:00.0`), so the `idVendor` check is what
/// tells the two apart.
fn usb_device_folder(interface: &Path) -> Option<PathBuf> {
    let name = interface.file_name()?.to_str()?;
    if !name.contains(':') {
        return None;
    }
    let device = interface.parent()?;
    if !device.join("idVendor").exists() {
        return None;
    }
    Some(device.to_path_buf())
}

/// The numbers of the `cardN` entries of `<sys_class>/sound`, in ascending
/// order, so the answer never depends on directory order.
fn sound_card_numbers(sys_class: &Path) -> Vec<u32> {
    let mut numbers = Vec::new();
    let Ok(entries) = std::fs::read_dir(sys_class.join("sound")) else {
        return numbers;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Some(digits) = name.strip_prefix("card") else { continue };
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        // A card number far above any real one cannot be compared safely.
        if let Ok(number) = digits.parse::<u32>() {
            numbers.push(number);
        }
    }
    numbers.sort_unstable();
    numbers.dedup();
    numbers
}

/// The trimmed `id` file content of a sound card folder, when it has one.
fn sound_card_id(card_dir: &Path) -> Option<String> {
    let id = std::fs::read_to_string(card_dir.join("id")).ok()?;
    let id = id.trim();
    if id.is_empty() {
        return None;
    }
    Some(id.to_string())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::symlink;
    use tempfile::TempDir;

    /// A fake sysfs in a temporary folder, shaped like the kernel's:
    /// `sys/` stands in for `/sys/class`, `devices/` for the folder tree
    /// `/sys/class` links into, `dev/` for the V4L2 device nodes. Symlinks
    /// are real ones, so `canonicalize` behaves as it does on a real system.
    struct Fake {
        _dir: TempDir,
        root: PathBuf,
    }

    impl Fake {
        fn new() -> Self {
            let dir = TempDir::new().expect("a temp folder");
            let root = dir.path().to_path_buf();
            fs::create_dir_all(root.join("sys/video4linux")).unwrap();
            fs::create_dir_all(root.join("sys/sound")).unwrap();
            fs::create_dir_all(root.join("dev")).unwrap();
            fs::create_dir_all(root.join("devices")).unwrap();
            Self { _dir: dir, root }
        }

        fn sys_class(&self) -> PathBuf {
            self.root.join("sys")
        }

        fn path(&self, rel: &str) -> PathBuf {
            self.root.join(rel)
        }

        /// The video node as a plain file, plus a by-id style symlink to it.
        fn video_node(&self) -> (PathBuf, PathBuf) {
            let node = self.path("dev/video2");
            fs::write(&node, b"").unwrap();
            fs::create_dir_all(self.path("dev/by-id")).unwrap();
            let link = self.path("dev/by-id/usb-capture-card");
            symlink("../video2", &link).unwrap();
            (node, link)
        }

        /// A folder under `devices/` that looks like a USB device folder:
        /// it holds `idVendor`, so the lookup counts it as USB.
        fn usb_device(&self, rel: &str) -> PathBuf {
            let dir = self.path(&format!("devices/{rel}"));
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("idVendor"), "1234\n").unwrap();
            dir
        }

        /// An interface folder inside `devices/<rel>`, named like a USB
        /// interface (`1-4:1.0`).
        fn usb_interface(&self, rel: &str, name: &str) -> PathBuf {
            let dir = self.path(&format!("devices/{rel}/{name}"));
            fs::create_dir_all(&dir).unwrap();
            dir
        }

        /// A plain folder with a `:` in its name and no `idVendor` — the
        /// shape of a PCI device folder.
        fn pci_folder(&self, rel: &str) -> PathBuf {
            let dir = self.path(&format!("devices/{rel}"));
            fs::create_dir_all(&dir).unwrap();
            dir
        }

        /// The `video4linux/videoN` entry whose `device` link points at
        /// `interface`, with a relative symlink like the kernel's.
        fn video_entry(&self, node: &str, interface: &Path) {
            let dir = self.path(&format!("sys/video4linux/{node}"));
            fs::create_dir_all(&dir).unwrap();
            symlink(relative_to(interface, &dir), dir.join("device")).unwrap();
        }

        /// A `sound/cardN` entry whose `device` link points at `interface`
        /// and whose `id` file holds `id`.
        fn sound_card(&self, n: u32, interface: &Path, id: &str) {
            let dir = self.path(&format!("sys/sound/card{n}"));
            fs::create_dir_all(&dir).unwrap();
            symlink(relative_to(interface, &dir), dir.join("device")).unwrap();
            fs::write(dir.join("id"), format!("{id}\n")).unwrap();
        }
    }

    /// A relative path from `from` to `target`, for realistic sysfs symlinks.
    fn relative_to(target: &Path, from: &Path) -> PathBuf {
        let t: Vec<_> = target.components().collect();
        let f: Vec<_> = from.components().collect();
        let common = t.iter().zip(f.iter()).take_while(|(a, b)| a == b).count();
        let mut out = PathBuf::new();
        for _ in common..f.len() {
            out.push("..");
        }
        for part in &t[common..] {
            out.push(part.as_os_str());
        }
        out
    }

    /// Row N6: the video node's device folder is a PCI folder. Its name
    /// holds a `:` like a USB interface folder, but it has no `idVendor`,
    /// so the node is not on USB and the search goes on with the detected
    /// name.
    #[test]
    fn a_pci_video_node_is_not_on_usb() {
        let fake = Fake::new();
        let (node, _link) = fake.video_node();
        let pci = fake.pci_folder("pci0000:00/0000:01:00.0");
        fake.video_entry("video2", &pci);
        assert_eq!(usb_sound_card(&fake.sys_class(), &node), UsbSound::NotOnUsb);
    }

    /// A node whose file name is not `video` plus digits is not a V4L2
    /// video node — even when a full USB setup sits behind it in sysfs.
    #[test]
    fn a_node_that_is_not_a_video_node_is_not_on_usb() {
        let fake = Fake::new();
        let node = fake.path("dev/videox");
        fs::write(&node, b"").unwrap();
        fake.usb_device("usb1/1-4");
        let iface = fake.usb_interface("usb1/1-4", "1-4:1.0");
        fake.video_entry("videox", &iface);
        assert_eq!(usb_sound_card(&fake.sys_class(), &node), UsbSound::NotOnUsb);
    }

    /// Row N7: the node is on USB, but no matching `sound/cardM` has
    /// appeared yet — the caller retries.
    #[test]
    fn on_usb_without_a_sound_card_yet() {
        let fake = Fake::new();
        let (node, _link) = fake.video_node();
        fake.usb_device("usb1/1-4");
        let iface = fake.usb_interface("usb1/1-4", "1-4:1.0");
        fake.video_entry("video2", &iface);
        assert_eq!(usb_sound_card(&fake.sys_class(), &node), UsbSound::NoSoundCardYet);
    }

    /// Row N14: the sound card sits on another interface of the same USB
    /// device (`1-4:1.2`); the lookup still matches it, and gives the same
    /// answer whether the node is reached directly or through a by-id style
    /// symlink.
    #[test]
    fn the_sound_card_on_another_interface_of_the_same_device_matches() {
        let fake = Fake::new();
        let (node, by_id) = fake.video_node();
        fake.usb_device("usb1/1-4");
        let video_iface = fake.usb_interface("usb1/1-4", "1-4:1.0");
        let sound_iface = fake.usb_interface("usb1/1-4", "1-4:1.2");
        fake.video_entry("video2", &video_iface);
        fake.sound_card(0, &sound_iface, "CaptureCard");
        let expected = UsbSound::Name("plughw:CARD=CaptureCard,DEV=0".to_string());
        assert_eq!(usb_sound_card(&fake.sys_class(), &node), expected);
        assert_eq!(usb_sound_card(&fake.sys_class(), &by_id), expected);
    }

    /// Row N14: a sound card on another USB device does not match.
    #[test]
    fn a_sound_card_on_another_usb_device_does_not_match() {
        let fake = Fake::new();
        let (node, _link) = fake.video_node();
        fake.usb_device("usb1/1-4");
        let video_iface = fake.usb_interface("usb1/1-4", "1-4:1.0");
        fake.video_entry("video2", &video_iface);
        fake.usb_device("usb1/1-5");
        let other_iface = fake.usb_interface("usb1/1-5", "1-5:1.0");
        fake.sound_card(0, &other_iface, "OtherCard");
        assert_eq!(usb_sound_card(&fake.sys_class(), &node), UsbSound::NoSoundCardYet);
    }

    /// The same, with the tricky case: the other device's folder `1-4.1`
    /// starts with the video's device folder `1-4`. Only a full folder
    /// comparison tells the two apart.
    #[test]
    fn a_device_whose_name_prefixes_another_does_not_match() {
        let fake = Fake::new();
        let (node, _link) = fake.video_node();
        fake.usb_device("usb1/1-4");
        let video_iface = fake.usb_interface("usb1/1-4", "1-4:1.0");
        fake.video_entry("video2", &video_iface);
        fake.usb_device("usb1/1-4.1");
        let other_iface = fake.usb_interface("usb1/1-4.1", "1-4.1:1.0");
        fake.sound_card(0, &other_iface, "NeighborCard");
        assert_eq!(usb_sound_card(&fake.sys_class(), &node), UsbSound::NoSoundCardYet);
    }

    /// Two cards of the same model on two ports: the one on the video's own
    /// device is chosen. The two units' ids differ here — as they do when a
    /// card's id carries its serial — so the test can see which card was
    /// matched; with identical ids every match would give the same name.
    #[test]
    fn two_cards_of_the_same_model_the_right_one_is_chosen() {
        let fake = Fake::new();
        let (node, _link) = fake.video_node();
        fake.usb_device("usb1/1-4");
        let video_iface = fake.usb_interface("usb1/1-4", "1-4:1.0");
        fake.video_entry("video2", &video_iface);
        let own_iface = fake.usb_interface("usb1/1-4", "1-4:1.2");
        let other_iface = fake.usb_interface("usb1/1-5", "1-5:1.0");
        fake.usb_device("usb1/1-5");
        fake.sound_card(0, &other_iface, "CaptureCard2");
        fake.sound_card(1, &own_iface, "CaptureCard1");
        assert_eq!(
            usb_sound_card(&fake.sys_class(), &node),
            UsbSound::Name("plughw:CARD=CaptureCard1,DEV=0".to_string())
        );
    }

    /// `card10` and `card2` both on the device: the cards are walked in
    /// ascending number order, so `card2` wins — not `card10`, which a
    /// plain directory or string order would pick first.
    #[test]
    fn card2_wins_over_card10_on_the_same_device() {
        let fake = Fake::new();
        let (node, _link) = fake.video_node();
        fake.usb_device("usb1/1-4");
        let video_iface = fake.usb_interface("usb1/1-4", "1-4:1.0");
        fake.video_entry("video2", &video_iface);
        let iface = fake.usb_interface("usb1/1-4", "1-4:1.2");
        fake.sound_card(10, &iface, "TenCard");
        fake.sound_card(2, &iface, "TwoCard");
        assert_eq!(
            usb_sound_card(&fake.sys_class(), &node),
            UsbSound::Name("plughw:CARD=TwoCard,DEV=0".to_string())
        );
    }

    /// A card whose `id` file is empty (or missing) is skipped: the next
    /// matching card with a real id wins.
    #[test]
    fn a_card_with_an_empty_id_is_skipped() {
        let fake = Fake::new();
        let (node, _link) = fake.video_node();
        fake.usb_device("usb1/1-4");
        let video_iface = fake.usb_interface("usb1/1-4", "1-4:1.0");
        fake.video_entry("video2", &video_iface);
        let iface = fake.usb_interface("usb1/1-4", "1-4:1.2");
        // card0's id is only whitespace: skipped. card1 has a real id.
        fake.sound_card(0, &iface, "   ");
        fake.sound_card(1, &iface, "RealCard");
        assert_eq!(
            usb_sound_card(&fake.sys_class(), &node),
            UsbSound::Name("plughw:CARD=RealCard,DEV=0".to_string())
        );
    }

    /// The video node is away (its path does not exist): the answer is
    /// "not yet", never "not on USB" — the caller tries again later.
    #[test]
    fn a_missing_video_node_is_no_sound_card_yet() {
        let fake = Fake::new();
        let missing = fake.path("dev/video9");
        assert_eq!(usb_sound_card(&fake.sys_class(), &missing), UsbSound::NoSoundCardYet);
    }

    /// The video node exists, but its `video4linux` entry is not in sysfs
    /// (the card is away): same answer — "not yet".
    #[test]
    fn a_video_node_without_a_sysfs_entry_is_no_sound_card_yet() {
        let fake = Fake::new();
        let (node, _link) = fake.video_node();
        // No sys/video4linux/video2 entry at all.
        assert_eq!(usb_sound_card(&fake.sys_class(), &node), UsbSound::NoSoundCardYet);
    }
}
