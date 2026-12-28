//! The settings of an RDP source: address, account, desktop size and the
//! machine's certificate, above the shared password section
//! ([`crate::password_editor`]).

use std::time::Duration;

use egui::{Color32, RichText};
use pouncelot_config::{ConfigDevice, RdpConfig, SecretStoreKind};

use crate::certificate_check::{CertificateCheck, CertificateState};
use crate::overlay::OVERLAY_TEXT_DIM;
use crate::password_editor::{render_password_section, PasswordEditor};

/// The port Windows listens on.
pub const DEFAULT_RDP_PORT: u16 = 3389;

const ACCENT: Color32 = Color32::from_rgb(0, 210, 220);
const ERROR_COLOR: Color32 = Color32::from_rgb(240, 80, 80);

const UNCHECKED_TEXT: &str =
    "Not checked yet. Pouncelot does not log in before you trust the machine's certificate.";
const TRUST_TEXT: &str = "Trust it only if you are sure this is your machine, for example on your own network.";
const CHANGED_TEXT: &str =
    "The machine shows a different certificate than the one you trusted. Trust it only if you know why.";
const LOCK_TEXT: &str =
    "While you are connected, the machine's own screen is locked.";
const SAME_TEXT: &str = "The machine shows the certificate you trust.";

/// The line under the certificate, its colour, and the fingerprint the Trust
/// button would accept.
fn certificate_line(trusted: Option<&str>, state: &CertificateState) -> (String, Color32, Option<String>) {
    let same = |shown: &str| trusted.is_some_and(|trusted| trusted.trim().eq_ignore_ascii_case(shown));
    match (state, trusted) {
        (CertificateState::Unasked, None) => (UNCHECKED_TEXT.to_string(), ACCENT, None),
        (CertificateState::Unasked, Some(_)) => ("Trusted.".to_string(), OVERLAY_TEXT_DIM, None),
        (CertificateState::Asking, _) => ("Asking the machine…".to_string(), OVERLAY_TEXT_DIM, None),
        (CertificateState::Failed(reason), _) => (reason.clone(), ERROR_COLOR, None),
        (CertificateState::Shown(shown), _) if same(shown) => (SAME_TEXT.to_string(), OVERLAY_TEXT_DIM, None),
        (CertificateState::Shown(shown), None) => (TRUST_TEXT.to_string(), ACCENT, Some(shown.clone())),
        (CertificateState::Shown(shown), Some(_)) => (CHANGED_TEXT.to_string(), ERROR_COLOR, Some(shown.clone())),
    }
}

/// A SHA-256 fingerprint in two lines of 32 digits, so that it fits.
fn two_lines(fingerprint: &str) -> String {
    let digits = fingerprint.strip_prefix("sha256:").unwrap_or(fingerprint);
    match digits.split_at_checked(32) {
        Some((first, second)) if !second.is_empty() => format!("{first}\n{second}"),
        _ => digits.to_string(),
    }
}

/// Render the RDP editor for source `index`. Returns true when the user
/// changed the config. KVM is rendered by the caller.
#[allow(clippy::too_many_arguments)]
pub fn render_rdp_editor(
    ui: &mut egui::Ui,
    s: f32,
    index: usize,
    dev: &mut ConfigDevice,
    store: &mut SecretStoreKind,
    editor: &mut PasswordEditor,
    check: &mut CertificateCheck,
) -> bool {
    editor.sync_for(index);
    let Some(rdp) = dev.rdp.as_mut() else {
        return false;
    };
    if editor.is_busy() || *check.state() == CertificateState::Asking {
        // Results arrive on a channel; repaint so they show without input.
        ui.ctx().request_repaint_after(Duration::from_millis(200));
    }
    crate::settings_sections::apply_form_style(ui, s);
    let before = (rdp.host.clone(), rdp.port);
    let mut changed = render_connection(ui, s, rdp);
    forget_other_machine(rdp, &before);
    check.sync(index, &rdp.host, rdp.port);
    changed |= render_certificate(ui, s, index, rdp, check);
    changed |= render_password_section(ui, s, dev, store, editor, true);
    ui.add_space(6.0 * s);
    ui.label(RichText::new(LOCK_TEXT).size(16.0 * s).color(OVERLAY_TEXT_DIM));
    changed
}

/// Trust belongs to one machine: after a change of the address, the
/// certificate of the machine there has to be checked again.
fn forget_other_machine(rdp: &mut RdpConfig, before: &(String, u16)) {
    if (rdp.host.trim(), rdp.port) != (before.0.trim(), before.1) {
        rdp.certificate = None;
    }
}

fn render_connection(ui: &mut egui::Ui, s: f32, rdp: &mut RdpConfig) -> bool {
    let mut changed = false;
    let label = |ui: &mut egui::Ui, text: &str| ui.label(RichText::new(text).size(20.0 * s));
    let text_field = |ui: &mut egui::Ui, id: &str, value: &mut String, hint: &str| {
        let field = egui::TextEdit::singleline(value)
            .id(egui::Id::unique(id))
            .hint_text(hint)
            .desired_width(380.0 * s);
        ui.add(crate::egui_look::text_field(field)).changed()
    };
    egui::Grid::new("rdp-editor-host").num_columns(2).spacing([12.0 * s, 6.0 * s]).show(ui, |ui| {
        label(ui, "Host");
        changed |= text_field(ui, "rdp-editor-host-field", &mut rdp.host, "hostname or IP address");
        ui.end_row();
        crate::settings_sections::host_problem_row(ui, s, &rdp.host, "rdp-editor-host-field");
        label(ui, "Port");
        changed |= ui.add(egui::DragValue::new(&mut rdp.port).range(1..=65535).speed(1.0)).changed();
        ui.end_row();
        label(ui, "User");
        changed |= text_field(ui, "rdp-editor-user-field", &mut rdp.user, "Windows account name");
        ui.end_row();
        label(ui, "Domain");
        let mut domain = rdp.domain.clone().unwrap_or_default();
        if text_field(ui, "rdp-editor-domain-field", &mut domain, "only in company networks") {
            rdp.domain = Some(domain).filter(|domain| !domain.is_empty());
            changed = true;
        }
        ui.end_row();
        label(ui, "Desktop size");
        ui.horizontal(|ui| {
            let mut side = |ui: &mut egui::Ui, value: &mut u32| {
                changed |= ui.add(egui::DragValue::new(value).range(200..=8192).speed(8.0)).changed();
            };
            side(ui, &mut rdp.resolution.width);
            ui.label("×");
            side(ui, &mut rdp.resolution.height);
        });
        ui.end_row();
    });
    changed
}

fn render_certificate(
    ui: &mut egui::Ui,
    s: f32,
    index: usize,
    rdp: &mut RdpConfig,
    check: &mut CertificateCheck,
) -> bool {
    ui.add_space(10.0 * s);
    ui.label(RichText::new("Certificate").size(20.0 * s));
    let (line, color, offered) = certificate_line(rdp.certificate.as_deref(), check.state());
    if let Some(shown) = offered.as_deref().or(rdp.certificate.as_deref()) {
        ui.label(RichText::new(two_lines(shown)).size(16.0 * s).monospace());
    }
    ui.label(RichText::new(line).size(16.0 * s).color(color));
    let mut changed = false;
    ui.horizontal(|ui| {
        let button = |text: &str| egui::Button::new(RichText::new(text).size(18.0 * s));
        if let Some(shown) = offered {
            if ui.add(button("Trust this certificate")).clicked() {
                rdp.certificate = Some(shown);
                changed = true;
            }
        }
        let can_ask = crate::settings_sections::usable_host(&rdp.host)
            && *check.state() != CertificateState::Asking;
        if ui.add_enabled(can_ask, button("Check certificate")).clicked() {
            check.ask(index, &rdp.host, rdp.port);
        }
    });
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_certificate_that_is_not_trusted_yet_can_be_trusted() {
        let shown = |text: &str| CertificateState::Shown(text.to_string());
        let rows = [
            (None, CertificateState::Unasked, UNCHECKED_TEXT, None),
            (Some("sha256:aa"), CertificateState::Unasked, "Trusted.", None),
            (None, shown("sha256:aa"), TRUST_TEXT, Some("sha256:aa")),
            (Some("SHA256:AA"), shown("sha256:aa"), SAME_TEXT, None),
            (Some("sha256:aa"), shown("sha256:bb"), CHANGED_TEXT, Some("sha256:bb")),
            (Some("sha256:aa"), CertificateState::Failed("no route".to_string()), "no route", None),
        ];
        for (row, (trusted, state, line, offered)) in rows.into_iter().enumerate() {
            let (text, _, accepts) = certificate_line(trusted, &state);
            assert!(text == line, "row {row}: the text");
            assert!(accepts.as_deref() == offered, "row {row}: what can be trusted");
        }
    }

    #[test]
    fn trust_does_not_move_to_another_address() {
        let trusted = RdpConfig {
            host: "pc".to_string(),
            certificate: Some("sha256:aa".to_string()),
            ..Default::default()
        };
        let port = DEFAULT_RDP_PORT;
        for (host, before_port, kept) in [("pc", port, true), ("pc ", port, true), ("other", port, false), ("pc", 1, false)] {
            let mut rdp = trusted.clone();
            forget_other_machine(&mut rdp, &(host.to_string(), before_port));
            assert_eq!(rdp.certificate.is_some(), kept, "{host}:{before_port}");
        }
    }

    #[test]
    fn the_fingerprint_fits_in_two_lines() {
        let digits = "0123456789abcdef".repeat(4);
        let lines = two_lines(&format!("sha256:{digits}"));
        assert_eq!(lines.lines().map(str::len).collect::<Vec<_>>(), [32, 32]);
        assert_eq!(lines.replace('\n', ""), digits);
        assert_eq!(two_lines("short"), "short");
    }
}
