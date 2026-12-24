use serde::{Deserialize, Serialize};

use crate::TargetResolution;

/// A Windows machine, or anything else with Remote Desktop, as a source.
///
/// The password is never in the config (INV-3); it is in the secret store
/// under the source's id.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RdpConfig {
    pub host: String,
    pub port: u16,
    /// The account's name; Windows wants one before it shows anything.
    pub user: String,
    /// The Windows domain of the account, for company networks.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub domain: Option<String>,
    /// The desktop to ask for. The machine may choose another size.
    pub resolution: TargetResolution,
    /// The certificate the user accepted: `sha256:` and 64 hex digits. Without
    /// it nothing is sent to the machine.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub certificate: Option<String>,
}

impl Default for RdpConfig {
    fn default() -> Self {
        Self {
            host: String::new(),
            port: 3389,
            user: String::new(),
            domain: None,
            resolution: TargetResolution { width: 1920, height: 1080 },
            certificate: None,
        }
    }
}

impl RdpConfig {
    /// All problems at once.
    pub fn validate(&self) -> Result<(), Vec<String>> {
        let mut errors = Vec::new();
        if self.host.trim().is_empty() {
            errors.push("host must not be empty".to_string());
        }
        if self.port == 0 {
            errors.push("port must be between 1 and 65535".to_string());
        }
        if self.user.trim().is_empty() {
            errors.push("user must not be empty".to_string());
        }
        // The limits of the protocol.
        let sizes = 200..=8192;
        if !sizes.contains(&self.resolution.width) || !sizes.contains(&self.resolution.height) {
            errors.push("resolution width and height must be between 200 and 8192".to_string());
        }
        if self.certificate.as_deref().is_some_and(|text| !is_fingerprint(text)) {
            errors.push("certificate must be sha256: and 64 hex digits".to_string());
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }
}

fn is_fingerprint(text: &str) -> bool {
    text.strip_prefix("sha256:")
        .is_some_and(|hex| hex.len() == 64 && hex.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid() -> RdpConfig {
        RdpConfig { host: "pc".into(), user: "me".into(), ..RdpConfig::default() }
    }

    #[test]
    fn a_short_block_gets_the_defaults_and_round_trips() {
        let short: RdpConfig = serde_yaml_ng::from_str("host: pc\nuser: me\n").expect("parse");
        assert_eq!(short, valid());
        assert_eq!(short.port, 3389);
        let full = RdpConfig {
            port: 3390,
            domain: Some("WORK".into()),
            resolution: TargetResolution { width: 2560, height: 1440 },
            certificate: Some(format!("sha256:{}", "ab".repeat(32))),
            ..valid()
        };
        for config in [short, full] {
            let written = serde_yaml_ng::to_string(&config).expect("write");
            assert_eq!(serde_yaml_ng::from_str::<RdpConfig>(&written).expect("read"), config);
        }
        // Above all, a password must not go unnoticed.
        assert!(serde_yaml_ng::from_str::<RdpConfig>("host: pc\npassword: x\n").is_err());
    }

    #[test]
    fn validation_names_every_problem() {
        let fingerprint = |hex: &str| Some(format!("sha256:{hex}"));
        let size = |width, height| TargetResolution { width, height };
        let rows = [
            (valid(), vec![]),
            (RdpConfig::default(), vec!["host", "user"]),
            (RdpConfig { host: " ".into(), port: 0, ..valid() }, vec!["host", "port"]),
            (RdpConfig { resolution: size(199, 1080), ..valid() }, vec!["resolution"]),
            (RdpConfig { resolution: size(1920, 8193), ..valid() }, vec!["resolution"]),
            (RdpConfig { certificate: fingerprint(&"0F".repeat(32)), ..valid() }, vec![]),
            (RdpConfig { certificate: fingerprint("0f"), ..valid() }, vec!["certificate"]),
            (RdpConfig { certificate: fingerprint(&"0g".repeat(32)), ..valid() }, vec!["certificate"]),
            (RdpConfig { certificate: Some("0f".repeat(32)), ..valid() }, vec!["certificate"]),
        ];
        for (config, expected) in rows {
            let errors = config.validate().err().unwrap_or_default();
            let fields: Vec<&str> = errors.iter().filter_map(|e| e.split(' ').next()).collect();
            assert_eq!(fields, expected, "{config:?}");
        }
    }
}
