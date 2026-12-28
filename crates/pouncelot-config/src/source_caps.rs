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
}
