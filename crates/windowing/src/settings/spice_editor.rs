//! SPICE editor for the settings panel (story 10, task 3b): host, port,
//! TLS port, CA file and login kind above the shared password section
//! ([`crate::password_editor`]).
//!
//! The rules are pure functions ([`set_port_enabled`], [`set_tls_enabled`],
//! [`ca_file_from_text`], [`storage_offered`], [`encryption_text`]) so a
//! test can check them without egui.

use std::path::PathBuf;
use std::time::Duration;

use egui::Color32;
use pouncelot_config::{ConfigDevice, SecretStoreKind, SpiceConfig, SpiceIncusConfig, SpiceLoginKind};

use crate::ca_check::{CaCheck, CaChecker};
use crate::overlay::OVERLAY_TEXT_DIM;
use crate::password_editor::{render_password_section, PasswordEditor};

/// The plain SPICE port the add chooser and a fresh
/// [`SpiceConfig`](pouncelot_config::SpiceConfig) offer.
pub const DEFAULT_SPICE_PORT: u16 = 5900;

/// The TLS SPICE port the editor's TLS checkbox offers.
pub const DEFAULT_SPICE_TLS_PORT: u16 = 5901;

const ACCENT: Color32 = Color32::from_rgb(0, 210, 220);
const ERROR_COLOR: Color32 = Color32::from_rgb(240, 80, 80);

/// F7: with a TLS port set the connection is encrypted or it fails.
const ENCRYPTED_TEXT: &str = "Encrypted (TLS)";
const INCUS_TEXT: &str = "Connects through the Incus server. Remove this source and add it again to choose another VM.";

/// The unencrypted-connection warning, as VNC's (F5).
const UNENCRYPTED_WARNING: &str = "Not encrypted. Use this source only on a trusted network, a VPN, or an SSH tunnel.";

fn login_label(kind: SpiceLoginKind) -> &'static str {
    match kind {
        SpiceLoginKind::None => "No password",
        SpiceLoginKind::Password => "Password",
    }
}

/// F5: switch the plain port on (offering [`DEFAULT_SPICE_PORT`]) or off.
/// The last enabled port cannot be switched off — a source without a port
/// fails validation, so the call does nothing (the editor draws the
/// checkbox disabled then).
pub fn set_port_enabled(cfg: &mut SpiceConfig, enabled: bool) {
    if enabled {
        if cfg.port.is_none() {
            cfg.port = Some(DEFAULT_SPICE_PORT);
        }
        return;
    }
    if cfg.port.is_some() && cfg.tls_port.is_none() {
        return;
    }
    cfg.port = None;
}

/// F5: switch the TLS port on (offering [`DEFAULT_SPICE_TLS_PORT`]) or off.
/// Like [`set_port_enabled`], the last enabled port cannot be switched off;
/// switching TLS off also clears the CA file, so the editor never makes a
/// config that cannot be saved ("ca_file needs a tls_port").
pub fn set_tls_enabled(cfg: &mut SpiceConfig, enabled: bool) {
    if enabled {
        if cfg.tls_port.is_none() {
            cfg.tls_port = Some(DEFAULT_SPICE_TLS_PORT);
        }
        return;
    }
    if cfg.tls_port.is_some() && cfg.port.is_none() {
        return;
    }
    cfg.tls_port = None;
    cfg.ca_file = None;
}

/// F5: the CA file text field's write-back. Only blank text means "no CA
/// file"; the text itself is never trimmed — a space must be typeable.
pub fn ca_file_from_text(text: &str) -> Option<PathBuf> {
    if text.is_empty() {
        None
    } else {
        Some(PathBuf::from(text))
    }
}

/// Whether the source offers password storage: only the `password` login
/// (INV-3 — a SPICE password never lives in config.yaml).
pub fn storage_offered(dev: &ConfigDevice) -> bool {
    matches!(dev.spice.as_ref().map(|s| s.login), Some(SpiceLoginKind::Password))
}

/// F5/F7: the editor's encryption line — "Encrypted (TLS)" when a TLS port
/// is set, the unencrypted warning otherwise.
pub fn encryption_text(cfg: &SpiceConfig) -> &'static str {
    if cfg.tls_port.is_some() {
        ENCRYPTED_TEXT
    } else {
        UNENCRYPTED_WARNING
    }
}

/// The page of a source reached through an Incus server: what it shows,
/// read only. The connection itself comes from the Incus config.
fn render_incus_page(ui: &mut egui::Ui, s: f32, incus: &SpiceIncusConfig) {
    egui::Grid::new("spice-editor-incus")
        .num_columns(2)
        .spacing([12.0 * s, 6.0 * s])
        .show(ui, |ui| {
            for (label, value) in [
                ("Server", &incus.remote),
                ("Project", &incus.project),
                ("VM", &incus.instance),
            ] {
                ui.label(egui::RichText::new(label).size(20.0 * s));
                ui.label(egui::RichText::new(value).size(20.0 * s));
                ui.end_row();
            }
        });
    for (text, gap) in [(INCUS_TEXT, 6.0), (ENCRYPTED_TEXT, 10.0)] {
        ui.add_space(gap * s);
        ui.label(egui::RichText::new(text).size(16.0 * s).color(OVERLAY_TEXT_DIM));
    }
}

/// Render the SPICE editor for source `index`. Returns true when the user
/// changed the config (host, ports, CA file, login, the store choice, or a
/// first-time id assignment). `ca` is the panel's CA file checker (task 3c):
/// it is asked about the shown CA file every frame and the file itself is
/// checked on a worker thread (INV-1).
pub fn render_spice_editor(
    ui: &mut egui::Ui,
    s: f32,
    index: usize,
    dev: &mut ConfigDevice,
    store: &mut SecretStoreKind,
    editor: &mut PasswordEditor,
    ca: &mut CaChecker,
) -> bool {
    let mut changed = false;
    editor.sync_for(index);
    if let Some(incus) = dev.spice.as_ref().and_then(|spice| spice.incus.as_ref()) {
        crate::settings_sections::apply_form_style(ui, s);
        render_incus_page(ui, s, incus);
        return false;
    }
    // S6: ask about the CA file the editor shows; the checker starts a
    // worker only when the path changed (never on the event loop itself).
    ca.want(index, dev.spice.as_ref().and_then(|spice| spice.ca_file.as_deref()));
    if editor.is_busy() || ca.is_busy() {
        // Results arrive on a channel; repaint so they show without input.
        ui.ctx().request_repaint_after(Duration::from_millis(200));
    }
    if matches!(ca.state(), CaCheck::Bad(_)) {
        ui.ctx().request_repaint_after(crate::ca_check::RECHECK_AFTER);
    }
    crate::settings_sections::apply_form_style(ui, s);

    {
        // The config edits. Scoped so the `dev` borrow ends before the
        // password section needs `dev` again.
        let Some(spice) = dev.spice.as_mut() else {
            return false;
        };
        egui::Grid::new("spice-editor-host")
            .num_columns(2)
            .spacing([12.0 * s, 6.0 * s])
            .show(ui, |ui| {
                ui.label(egui::RichText::new("Host").size(20.0 * s));
                if ui
                    .add(
                        crate::egui_look::text_field(
                            egui::TextEdit::singleline(&mut spice.host)
                                .id(egui::Id::unique("spice-editor-host-field"))
                                .hint_text("hostname or IP address")
                                .desired_width(380.0 * s),
                        ),
                    )
                    .changed()
                {
                    changed = true;
                }
                ui.end_row();
                crate::settings_sections::host_problem_row(ui, s, &spice.host, "spice-editor-host-field");

                // Port and TLS port: a checkbox each, the DragValue only
                // while the port is on. The checkbox is disabled when
                // switching it off would leave no port at all (F5).
                ui.label(egui::RichText::new("Port").size(20.0 * s));
                ui.push_id("spice-editor-port-check", |ui| ui.horizontal(|ui| {
                    let mut on = spice.port.is_some();
                    let enabled = spice.port.is_none() || spice.tls_port.is_some();
                    if ui.add_enabled(enabled, egui::Checkbox::without_text(&mut on)).changed() {
                        set_port_enabled(spice, on);
                        changed = true;
                    }
                    if let Some(mut port) = spice.port {
                        if ui
                            .add(egui::DragValue::new(&mut port).range(1..=65535).speed(1.0))
                            .changed()
                        {
                            spice.port = Some(port);
                            changed = true;
                        }
                    }
                }));
                ui.end_row();

                ui.label(egui::RichText::new("TLS port").size(20.0 * s));
                ui.push_id("spice-editor-tls-check", |ui| ui.horizontal(|ui| {
                    let mut on = spice.tls_port.is_some();
                    let enabled = spice.tls_port.is_none() || spice.port.is_some();
                    if ui.add_enabled(enabled, egui::Checkbox::without_text(&mut on)).changed() {
                        set_tls_enabled(spice, on);
                        changed = true;
                    }
                    if let Some(mut tls_port) = spice.tls_port {
                        if ui
                            .add(egui::DragValue::new(&mut tls_port).range(1..=65535).speed(1.0))
                            .changed()
                        {
                            spice.tls_port = Some(tls_port);
                            changed = true;
                        }
                    }
                }));
                ui.end_row();

                // The CA file only matters with a TLS port (F5).
                if spice.tls_port.is_some() {
                    ui.label(egui::RichText::new("CA file").size(20.0 * s));
                    let mut ca_text = spice
                        .ca_file
                        .as_ref()
                        .map(|path| path.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    if ui
                        .add(
                            crate::egui_look::text_field(
                                egui::TextEdit::singleline(&mut ca_text)
                                    .id(egui::Id::unique("spice-editor-ca-field"))
                                    .hint_text("/path/to/ca.pem (only for a private CA)")
                                    .desired_width(380.0 * s),
                            ),
                        )
                        .changed()
                    {
                        spice.ca_file = ca_file_from_text(&ca_text);
                        changed = true;
                    }
                    ui.end_row();

                    // S6: the worker's verdict, in a row of its own under the field.
                    let verdict = match ca.state() {
                        CaCheck::Checking => Some(("Checking the file…".to_string(), OVERLAY_TEXT_DIM)),
                        CaCheck::Bad(reason) => Some((format!("CA file: {reason}"), ERROR_COLOR)),
                        CaCheck::Unchecked | CaCheck::Ok => None,
                    };
                    if let Some((text, color)) = verdict {
                        ui.label("");
                        ui.label(egui::RichText::new(text).size(16.0 * s).color(color));
                        ui.end_row();
                    }
                }

                ui.label(egui::RichText::new("Login").size(20.0 * s));
                crate::settings_sections::combo_box("spice-editor-login-combo", s)
                    .selected_text(login_label(spice.login))
                    .show_ui(ui, |ui| {
                        for kind in [SpiceLoginKind::None, SpiceLoginKind::Password] {
                            if ui
                                .selectable_value(&mut spice.login, kind, login_label(kind))
                                .changed()
                            {
                                changed = true;
                            }
                        }
                    });
                ui.end_row();
            });
    }

    let offered = storage_offered(dev);
    changed |= render_password_section(ui, s, dev, store, editor, offered);

    // The encryption line (F5/F7): dim when a TLS port is set, the
    // unencrypted warning in ACCENT otherwise, as VNC's warning.
    ui.add_space(10.0 * s);
    if let Some(spice) = dev.spice.as_ref() {
        let encrypted = spice.tls_port.is_some();
        ui.label(
            egui::RichText::new(encryption_text(spice))
                .size(16.0 * s)
                .color(if encrypted { OVERLAY_TEXT_DIM } else { ACCENT }),
        );
    }
    changed
}

// ============================================================
// Tests
// ============================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn spice_config() -> SpiceConfig {
        SpiceConfig {
            host: "farm.local".to_string(),
            port: Some(DEFAULT_SPICE_PORT),
            ..Default::default()
        }
    }

    fn spice_device(cfg: SpiceConfig) -> ConfigDevice {
        let mut device = ConfigDevice::with_defaults("Farm", "");
        device.spice = Some(cfg);
        device
    }

    // --- F5: the two port switches --------------------------------------

    #[test]
    fn the_port_switches_keep_at_least_one_port_on() {
        let mut cfg = spice_config();
        // A fresh config starts with the plain port on.
        assert_eq!(cfg.port, Some(DEFAULT_SPICE_PORT));

        // Switching TLS on offers the standard TLS port; with both on,
        // either may go off...
        set_tls_enabled(&mut cfg, true);
        assert_eq!(cfg.tls_port, Some(DEFAULT_SPICE_TLS_PORT));
        set_port_enabled(&mut cfg, false);
        assert_eq!(cfg.port, None);
        assert_eq!(cfg.tls_port, Some(DEFAULT_SPICE_TLS_PORT));

        // ...but the last enabled port cannot: the call does nothing.
        set_tls_enabled(&mut cfg, false);
        assert_eq!(cfg.tls_port, Some(DEFAULT_SPICE_TLS_PORT));
        set_port_enabled(&mut cfg, true);
        assert_eq!(cfg.port, Some(DEFAULT_SPICE_PORT));

        // Switching TLS off clears the CA file with it.
        cfg.ca_file = Some(PathBuf::from("/etc/spice/ca.pem"));
        set_tls_enabled(&mut cfg, false);
        assert_eq!(cfg.tls_port, None);
        assert_eq!(cfg.ca_file, None);

        // Switching on when already on changes nothing.
        set_tls_enabled(&mut cfg, true);
        set_tls_enabled(&mut cfg, true);
        assert_eq!(cfg.tls_port, Some(DEFAULT_SPICE_TLS_PORT));
    }

    // --- the text / state functions -------------------------------------

    #[test]
    fn ca_file_text_round_trips_without_trimming() {
        // Only blank text means "no CA file"...
        assert_eq!(ca_file_from_text(""), None);
        // ...and the text itself is never trimmed — a space must be
        // typeable.
        assert_eq!(ca_file_from_text(" "), Some(PathBuf::from(" ")));
        assert_eq!(
            ca_file_from_text("  /my certs/ca.pem  "),
            Some(PathBuf::from("  /my certs/ca.pem  "))
        );
    }

    #[test]
    fn storage_is_offered_only_for_the_password_login() {
        let mut dev = spice_device(spice_config());
        dev.spice.as_mut().expect("spice").login = SpiceLoginKind::None;
        assert!(!storage_offered(&dev));
        dev.spice.as_mut().expect("spice").login = SpiceLoginKind::Password;
        assert!(storage_offered(&dev));
        dev.spice = None;
        assert!(!storage_offered(&dev));
    }

    #[test]
    fn the_encryption_line_names_the_state() {
        let mut cfg = spice_config();
        assert_eq!(encryption_text(&cfg), UNENCRYPTED_WARNING);
        // The warning names the escalations, as VNC's does (E09-REQ-10).
        assert!(UNENCRYPTED_WARNING.contains("trusted network"));
        assert!(UNENCRYPTED_WARNING.contains("VPN"));
        assert!(UNENCRYPTED_WARNING.contains("SSH tunnel"));
        cfg.tls_port = Some(DEFAULT_SPICE_TLS_PORT);
        assert_eq!(encryption_text(&cfg), ENCRYPTED_TEXT);
    }

    // --- headless renders ------------------------------------------------

    /// Renders the editor headlessly and collects every text shape (the
    /// vnc_editor test's collector, local to this file).
    fn rendered_texts(dev: &mut ConfigDevice) -> Vec<String> {
        let ctx = crate::egui_look::new_context();
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::Vec2::new(1280.0, 900.0),
            )),
            time: Some(0.0),
            ..Default::default()
        };
        let mut editor = PasswordEditor::default();
        let mut ca = CaChecker::default();
        let mut store = SecretStoreKind::default();
        let output = crate::egui_look::run_frame(&ctx, raw, move |ui| {
            ui.vertical(|ui| {
                let _ = render_spice_editor(ui, 1.0, 0, dev, &mut store, &mut editor, &mut ca);
            });
        });
        let mut texts = Vec::new();
        for clipped in &output.shapes {
            collect_text_shapes(&clipped.shape, &mut texts);
        }
        texts
    }

    /// Walks the shape tree collecting text galleys.
    fn collect_text_shapes(shape: &egui::epaint::Shape, out: &mut Vec<String>) {
        match shape {
            egui::epaint::Shape::Text(t) => out.push(t.galley.text().to_string()),
            egui::epaint::Shape::Vec(shapes) => {
                for s in shapes {
                    collect_text_shapes(s, out);
                }
            }
            _ => {}
        }
    }

    #[test]
    fn the_incus_page_names_the_vm_and_changes_nothing() {
        let mut dev = crate::source_editor::new_incus_source("lab", "web", "build-vm", &[])
            .expect("source");
        assert!(!storage_offered(&dev));
        let before = dev.clone();
        let texts = rendered_texts(&mut dev);
        assert_eq!(dev, before);
        for shown in ["Server", "lab", "Project", "web", "VM", "build-vm", INCUS_TEXT, ENCRYPTED_TEXT] {
            assert!(texts.iter().any(|t| t == shown), "{shown}: {texts:?}");
        }
        for hidden in ["Host", "Port", "TLS port", "CA file", "Login", UNENCRYPTED_WARNING] {
            assert!(!texts.iter().any(|t| t.contains(hidden) && t != INCUS_TEXT), "{hidden}: {texts:?}");
        }
    }

    #[test]
    fn the_ca_field_shows_only_with_tls_and_the_warning_only_without() {
        // Rows: (row name, config, texts that must show, texts that must
        // not). The plain editor warns about the unencrypted connection
        // and hides the TLS-only CA field; the TLS editor says it is
        // encrypted and shows the CA field and its hint.
        let mut tls_cfg = spice_config();
        tls_cfg.tls_port = Some(DEFAULT_SPICE_TLS_PORT);
        let rows: [(&str, SpiceConfig, &[&str], &[&str]); 2] = [
            (
                "plain",
                spice_config(),
                &[UNENCRYPTED_WARNING],
                &[ENCRYPTED_TEXT, "CA file", "/path/to/ca.pem"],
            ),
            (
                "tls",
                tls_cfg,
                &[ENCRYPTED_TEXT, "CA file", "/path/to/ca.pem (only for a private CA)"],
                &[UNENCRYPTED_WARNING],
            ),
        ];
        for (name, cfg, shown, hidden) in rows {
            let mut dev = spice_device(cfg);
            let texts = rendered_texts(&mut dev);
            for want in shown {
                assert!(texts.iter().any(|t| t.contains(want)), "{name}: '{want}' must show: {texts:?}");
            }
            for unwanted in hidden {
                assert!(!texts.iter().any(|t| t.contains(unwanted)), "{name}: '{unwanted}' must not show: {texts:?}");
            }
        }
    }
}