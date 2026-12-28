//! Endpoint identity: what a reachability check connects to, and the key
//! that says two sources are the same source under another name.

use crate::{ConfigDevice, GameStreamCodec, SourceKind};

impl ConfigDevice {
    /// What a reachability check connects to: the host and port of a
    /// GameStream, VNC or RDP source, or of a SPICE source — its TLS port when
    /// it has one, else its plain port, else 0. `None` for a capture card
    /// and for an Incus VM, which is reached through its Incus server and
    /// has no address of its own to check.
    pub fn address(&self) -> Option<(&str, u16)> {
        match self.kind() {
            SourceKind::GameStream(gs) => Some((&gs.host, gs.port)),
            SourceKind::Vnc(vnc) => Some((&vnc.host, vnc.port)),
            SourceKind::Rdp(rdp) => Some((&rdp.host, rdp.port)),
            SourceKind::Spice(spice) => match &spice.incus {
                Some(_) => None,
                None => Some((&spice.host, spice.endpoint_port().unwrap_or(0))),
            },
            SourceKind::Capture => None,
        }
    }

    /// The codec pinned in the settings, for the top bar. `None` when the
    /// source has no such setting or leaves the choice to the host.
    pub fn codec_label(&self) -> Option<&'static str> {
        let SourceKind::GameStream(gs) = self.kind() else {
            return None;
        };
        match gs.codec {
            GameStreamCodec::Auto => None,
            GameStreamCodec::H264 => Some("H.264"),
            GameStreamCodec::Hevc => Some("HEVC"),
            GameStreamCodec::Av1 => Some("AV1"),
        }
    }

    /// Two enabled sources with the same key are the same source under
    /// another name. The key names the endpoint, never the name: a
    /// GameStream `gamestream:{host}:{port}`, a VNC `vnc:{host}:{port}`,
    /// an RDP `rdp:{host}:{port}`,
    /// a SPICE `spice:{host}:{port:?}:{tls_port:?}` (a missing port as
    /// `None`), an Incus VM `incus:{remote}/{project}/{instance}` and a
    /// capture card `card:{by_id}`. `None` when the source has nothing to
    /// name it — an empty host or, for a card, an empty by-id. An Incus
    /// source is never `None`: its instance names it.
    pub fn endpoint_key(&self) -> Option<String> {
        match self.kind() {
            SourceKind::GameStream(gs) if !gs.host.is_empty() => {
                Some(format!("gamestream:{}:{}", gs.host, gs.port))
            }
            SourceKind::Vnc(vnc) if !vnc.host.is_empty() => {
                Some(format!("vnc:{}:{}", vnc.host, vnc.port))
            }
            SourceKind::Rdp(rdp) if !rdp.host.is_empty() => {
                Some(format!("rdp:{}:{}", rdp.host, rdp.port))
            }
            SourceKind::Spice(spice) => {
                if let Some(incus) = &spice.incus {
                    Some(format!("incus:{}/{}/{}", incus.remote, incus.project, incus.instance))
                } else if !spice.host.is_empty() {
                    Some(format!("spice:{}:{:?}:{:?}", spice.host, spice.port, spice.tls_port))
                } else {
                    None
                }
            }
            SourceKind::Capture if !self.by_id.is_empty() => Some(format!("card:{}", self.by_id)),
            // An empty host or by-id names no endpoint.
            SourceKind::Capture
            | SourceKind::GameStream(_)
            | SourceKind::Vnc(_)
            | SourceKind::Rdp(_) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{GameStreamConfig, RdpConfig, SpiceConfig, SpiceIncusConfig, VncConfig};

    fn card(by_id: &str) -> ConfigDevice {
        ConfigDevice::with_defaults("C", by_id)
    }

    fn gamestream(host: &str, port: u16) -> ConfigDevice {
        let mut d = ConfigDevice::with_defaults("G", "");
        d.gamestream = Some(GameStreamConfig { host: host.to_string(), port, ..GameStreamConfig::default() });
        d
    }

    fn vnc(host: &str, port: u16) -> ConfigDevice {
        let mut d = ConfigDevice::with_defaults("V", "");
        d.vnc = Some(VncConfig { host: host.to_string(), port, ..VncConfig::default() });
        d
    }

    fn rdp(host: &str, port: u16) -> ConfigDevice {
        let mut d = ConfigDevice::with_defaults("R", "");
        d.rdp = Some(RdpConfig { host: host.to_string(), port, ..RdpConfig::default() });
        d
    }

    fn spice(host: &str, port: Option<u16>, tls_port: Option<u16>) -> ConfigDevice {
        let mut d = ConfigDevice::with_defaults("S", "");
        d.spice = Some(SpiceConfig { host: host.to_string(), port, tls_port, ..SpiceConfig::default() });
        d
    }

    fn incus(remote: &str, project: &str, instance: &str) -> ConfigDevice {
        let mut d = ConfigDevice::with_defaults("I", "");
        d.spice = Some(SpiceConfig {
            incus: Some(SpiceIncusConfig {
                remote: remote.to_string(),
                project: project.to_string(),
                instance: instance.to_string(),
            }),
            ..SpiceConfig::default()
        });
        d
    }

    /// What a reachability check connects to, one row per kind.
    #[test]
    fn address_table() {
        let rows: Vec<(ConfigDevice, Option<(&str, u16)>)> = vec![
            (card("/dev/v4l/by-id/usb-card"), None),
            (gamestream("10.0.0.9", 47989), Some(("10.0.0.9", 47989))),
            (vnc("10.0.0.9", 5900), Some(("10.0.0.9", 5900))),
            (rdp("10.0.0.9", 3389), Some(("10.0.0.9", 3389))),
            // SPICE: the plain port when there is no TLS port...
            (spice("10.0.0.9", Some(5900), None), Some(("10.0.0.9", 5900))),
            // ...the TLS port when there is one, and neither at all is 0.
            (spice("10.0.0.9", Some(5900), Some(5901)), Some(("10.0.0.9", 5901))),
            (spice("10.0.0.9", None, None), Some(("10.0.0.9", 0))),
            // An Incus VM has no address to check.
            (incus("lab", "default", "vm"), None),
        ];
        for (device, expected) in rows {
            assert_eq!(device.address(), expected, "{}", device.name);
        }
    }

    /// The endpoint key, one row per kind plus the empty cases.
    #[test]
    fn endpoint_key_table() {
        let rows: Vec<(ConfigDevice, Option<&str>)> = vec![
            (card("/dev/v4l/by-id/usb-card"), Some("card:/dev/v4l/by-id/usb-card")),
            (card(""), None),
            (gamestream("10.0.0.9", 47989), Some("gamestream:10.0.0.9:47989")),
            (gamestream("", 47989), None),
            (vnc("10.0.0.9", 5900), Some("vnc:10.0.0.9:5900")),
            (vnc("", 5900), None),
            (rdp("10.0.0.9", 3389), Some("rdp:10.0.0.9:3389")),
            (rdp("", 3389), None),
            (spice("10.0.0.9", Some(5900), None), Some("spice:10.0.0.9:Some(5900):None")),
            (spice("10.0.0.9", None, Some(5901)), Some("spice:10.0.0.9:None:Some(5901)")),
            (spice("", Some(5900), None), None),
            // An Incus source is never keyless.
            (incus("lab", "default", "vm"), Some("incus:lab/default/vm")),
            (incus("", "", ""), Some("incus://")),
        ];
        for (device, expected) in rows {
            assert_eq!(device.endpoint_key().as_deref(), expected, "{}", device.name);
        }
    }

    /// The key says two sources are the same source under another name:
    /// equal endpoints match, and nothing else does.
    #[test]
    fn endpoint_key_separates_what_a_check_reaches() {
        // The same endpoint under another name.
        assert_eq!(gamestream("h", 1).endpoint_key(), gamestream("h", 1).endpoint_key());
        assert_eq!(card("x").endpoint_key(), card("x").endpoint_key());
        assert_eq!(vnc("h", 2).endpoint_key(), vnc("h", 2).endpoint_key());
        assert_eq!(spice("h", Some(3), None).endpoint_key(), spice("h", Some(3), None).endpoint_key());
        assert_eq!(incus("lab", "default", "vm").endpoint_key(), incus("lab", "default", "vm").endpoint_key());
        // Another port, host, field or kind: another endpoint.
        assert_ne!(gamestream("h", 1).endpoint_key(), gamestream("h", 2).endpoint_key());
        assert_ne!(gamestream("h", 1).endpoint_key(), gamestream("i", 1).endpoint_key());
        assert_ne!(card("x").endpoint_key(), card("y").endpoint_key());
        assert_ne!(vnc("h", 2).endpoint_key(), vnc("h", 3).endpoint_key());
        assert_ne!(spice("h", Some(3), None).endpoint_key(), spice("h", None, Some(3)).endpoint_key());
        assert_ne!(incus("lab", "default", "vm").endpoint_key(), incus("lab", "default", "x").endpoint_key());
        assert_ne!(gamestream("h", 2).endpoint_key(), vnc("h", 2).endpoint_key());
        assert_ne!(spice("h", Some(2), None).endpoint_key(), vnc("h", 2).endpoint_key());
        assert_ne!(incus("lab", "default", "vm").endpoint_key(), spice("lab", None, None).endpoint_key());
        // A keyless source is never the same as anything, not even itself.
        assert_eq!(card("").endpoint_key(), None);
        assert!(gamestream("", 1).endpoint_key().is_none());
        assert!(vnc("", 1).endpoint_key().is_none());
        assert!(spice("", Some(1), None).endpoint_key().is_none());
    }
}
