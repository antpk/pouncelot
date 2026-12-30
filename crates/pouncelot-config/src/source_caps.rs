use crate::{ConfigDevice, SourceKind};

/// What a source can do. The rest of the app asks this instead of which kind a source is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourceCaps {
    /// A device on this computer: it is claimed, can be unplugged, has its own
    /// sound and colour settings, and is not reconnected over a network.
    pub local_device: bool,
    /// The host offers a list of apps to choose from.
    pub app_list: bool,
    /// Its password is kept in the secret store under the source's id.
    pub saved_password: bool,
    /// The session settles its input when it opens, so turning keyboard and
    /// mouse on or off needs a new session.
    pub reopen_on_kvm_switch: bool,
    /// The frame rate set for the source itself; `None` when it has none or
    /// a capture card's is not set. Higher than `pipeline.fps`, it lifts the
    /// frame-rate limit.
    pub own_frame_rate: Option<u32>,
    pub input: InputRoute,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputRoute {
    Serial,
    GameStream,
    Slot(InputDialect),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputDialect {
    Keysyms,
    Scancodes,
}

impl ConfigDevice {
    /// Whether this source could take control today, judged from the config
    /// alone: KVM must be enabled, and a capture card ([`InputRoute::Serial`])
    /// also needs a non-empty serial port. Mirrors `build_target` in
    /// `windowing/src/input/kvm_manager.rs` — network sources forward input
    /// over their registry slot or GameStream and ignore `kvm.serial_port`.
    /// Whether control can actually start at run time is still decided by the
    /// window's `can_control()`.
    pub fn can_take_control(&self) -> bool {
        let Some(kvm) = self.kvm.as_ref() else {
            return false;
        };
        if !kvm.enabled {
            return false;
        }
        match self.caps().input {
            InputRoute::Serial => kvm
                .serial_port
                .as_ref()
                .is_some_and(|p| !p.is_empty()),
            InputRoute::GameStream | InputRoute::Slot(_) => true,
        }
    }

    pub fn caps(&self) -> SourceCaps {
        match self.kind() {
            SourceKind::Capture => SourceCaps {
                local_device: true,
                app_list: false,
                saved_password: false,
                reopen_on_kvm_switch: false,
                own_frame_rate: self.target_fps,
                input: InputRoute::Serial,
            },
            SourceKind::GameStream(stream) => SourceCaps {
                local_device: false,
                app_list: true,
                saved_password: false,
                reopen_on_kvm_switch: false,
                own_frame_rate: Some(stream.fps),
                input: InputRoute::GameStream,
            },
            SourceKind::Vnc(_) => SourceCaps {
                local_device: false,
                app_list: false,
                saved_password: true,
                reopen_on_kvm_switch: false,
                own_frame_rate: None,
                input: InputRoute::Slot(InputDialect::Keysyms),
            },
            SourceKind::Spice(_) => SourceCaps {
                local_device: false,
                app_list: false,
                saved_password: true,
                reopen_on_kvm_switch: true,
                own_frame_rate: None,
                input: InputRoute::Slot(InputDialect::Scancodes),
            },
            // Takes input at any time, so nothing to reopen.
            SourceKind::Rdp(_) => SourceCaps {
                local_device: false,
                app_list: false,
                saved_password: true,
                reopen_on_kvm_switch: false,
                own_frame_rate: None,
                input: InputRoute::Slot(InputDialect::Scancodes),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{GameStreamConfig, SpiceConfig, VncConfig};

    #[test]
    fn caps_table() {
        // Capture card
        let card = ConfigDevice {
            name: "card".to_string(),
            id: None,
            enabled: true,
            auto_control: false,
            by_id: "/dev/v4l/by-id/test".to_string(),
            video_node: None,
            yuv_color_range: Default::default(),
            yuv_color_matrix: Default::default(),
            brightness_offset: None,
            contrast: None,
            preferred_format: None,
            target_resolution: None,
            target_fps: None,
            audio_enabled: None,
            audio_input_device: None,
            controls: None,
            kvm: None,
            gamestream: None,
            vnc: None,
            spice: None,
            rdp: None,
            unknown: Default::default(),
        };
        let caps = card.caps();
        assert!(caps.local_device);
        assert!(!caps.app_list);
        assert!(!caps.saved_password);
        assert!(!caps.reopen_on_kvm_switch);
        assert_eq!(caps.input, InputRoute::Serial);

        // GameStream
        let gamestream = ConfigDevice {
            gamestream: Some(GameStreamConfig {
                host: "localhost".to_string(),
                port: 47989,
                app: "Desktop".to_string(),
                apps: vec![],
                resolution: crate::TargetResolution {
                    width: 1920,
                    height: 1080,
                },
                fps: 60,
                bitrate_kbps: 8000,
                codec: Default::default(),
            }),
            ..card.clone()
        };
        let caps = gamestream.caps();
        assert!(!caps.local_device);
        assert!(caps.app_list);
        assert!(!caps.saved_password);
        assert!(!caps.reopen_on_kvm_switch);
        assert_eq!(caps.input, InputRoute::GameStream);

        // VNC
        let vnc = ConfigDevice {
            vnc: Some(VncConfig {
                host: "localhost".to_string(),
                port: 5900,
                login: Default::default(),
                user: String::new(),
            }),
            ..card.clone()
        };
        let caps = vnc.caps();
        assert!(!caps.local_device);
        assert!(!caps.app_list);
        assert!(caps.saved_password);
        assert!(!caps.reopen_on_kvm_switch);
        assert_eq!(caps.input, InputRoute::Slot(InputDialect::Keysyms));

        // SPICE
        let spice = ConfigDevice {
            spice: Some(SpiceConfig {
                host: "localhost".to_string(),
                port: Some(5900),
                tls_port: None,
                ca_file: None,
                login: Default::default(),
                incus: None,
            }),
            ..card.clone()
        };
        let caps = spice.caps();
        assert!(!caps.local_device);
        assert!(!caps.app_list);
        assert!(caps.saved_password);
        assert!(caps.reopen_on_kvm_switch);
        assert_eq!(caps.input, InputRoute::Slot(InputDialect::Scancodes));

        // SPICE over Incus
        let spice_incus = ConfigDevice {
            spice: Some(SpiceConfig {
                host: "localhost".to_string(),
                port: Some(5900),
                tls_port: None,
                ca_file: None,
                login: Default::default(),
                incus: Some(crate::SpiceIncusConfig {
                    remote: "local".to_string(),
                    project: "default".to_string(),
                    instance: "vm1".to_string(),
                }),
            }),
            ..card.clone()
        };
        let caps = spice_incus.caps();
        assert!(!caps.local_device);
        assert!(!caps.app_list);
        assert!(caps.saved_password);
        assert!(caps.reopen_on_kvm_switch);
        assert_eq!(caps.input, InputRoute::Slot(InputDialect::Scancodes));

        let rdp = ConfigDevice { rdp: Some(crate::RdpConfig::default()), ..card.clone() };
        let caps = rdp.caps();
        assert!(!caps.local_device);
        assert!(!caps.app_list);
        assert!(caps.saved_password);
        assert!(!caps.reopen_on_kvm_switch);
        assert_eq!(caps.input, InputRoute::Slot(InputDialect::Scancodes));
    }

    // T12b task A: can_take_control mirrors build_target in
    // windowing/src/input/kvm_manager.rs — KVM must be enabled, and a
    // capture card (InputRoute::Serial) also needs a non-empty serial port.
    fn kvm(enabled: bool, serial_port: Option<&str>) -> crate::KvmConfig {
        crate::KvmConfig {
            enabled,
            serial_port: serial_port.map(str::to_string),
            ..crate::KvmConfig::default()
        }
    }

    #[test]
    fn can_take_control_table() {
        let card = || ConfigDevice::with_defaults("card", "/dev/v4l/by-id/test");
        let gamestream = || {
            let mut d = card();
            d.gamestream = Some(crate::GameStreamConfig { host: "h".into(), ..Default::default() });
            d
        };
        let vnc = || {
            let mut d = card();
            d.vnc = Some(crate::VncConfig { host: "h".into(), port: 5900, ..Default::default() });
            d
        };
        let spice = || {
            let mut d = card();
            d.spice = Some(crate::SpiceConfig { host: "h".into(), ..Default::default() });
            d
        };
        let rdp = || {
            let mut d = card();
            d.rdp = Some(crate::RdpConfig::default());
            d
        };

        // No KVM block at all: never controllable.
        for d in [card(), gamestream(), vnc(), spice(), rdp()] {
            assert!(!d.can_take_control(), "{}", d.name);
        }

        // KVM present but disabled: never controllable.
        for d in [card(), gamestream(), vnc(), spice(), rdp()] {
            let mut d = d;
            d.kvm = Some(kvm(false, None));
            assert!(!d.can_take_control(), "{}", d.name);
        }

        // Capture card: enabled KVM still needs a non-empty serial port.
        let mut d = card();
        d.kvm = Some(kvm(true, None));
        assert!(!d.can_take_control());
        let mut d = card();
        d.kvm = Some(kvm(true, Some("")));
        assert!(!d.can_take_control());
        let mut d = card();
        d.kvm = Some(kvm(true, Some("/dev/ttyUSB0")));
        assert!(d.can_take_control());

        // Network sources: enabled KVM is enough; a serial port is ignored.
        for d in [gamestream(), vnc(), spice(), rdp()] {
            let mut d = d;
            d.kvm = Some(kvm(true, None));
            assert!(d.can_take_control(), "{}", d.name);
            let mut d = d;
            d.kvm = Some(kvm(true, Some("/dev/ttyUSB0")));
            assert!(d.can_take_control(), "{}", d.name);
        }
    }
}
