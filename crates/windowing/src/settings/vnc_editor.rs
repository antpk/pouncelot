//! VNC editor for the settings panel (story 9.2, task 4): host, port, login
//! kind and user, above the shared password section
//! ([`crate::password_editor`]).
//!
//! This module never touches the CH9329 / `input_forwarder` code.

use std::time::Duration;

use egui::Color32;
use pouncelot_config::{ConfigDevice, SecretStoreKind, VncLoginKind};

use crate::password_editor::{render_password_section, PasswordEditor};

/// The port the add chooser and a fresh [`VncConfig`](pouncelot_config::VncConfig) start with.
pub const DEFAULT_VNC_PORT: u16 = 5900;

const ACCENT: Color32 = Color32::from_rgb(0, 210, 220);

/// The login-kind choices of the editor, in combo-box order.
fn login_kinds() -> [VncLoginKind; 3] {
    [VncLoginKind::None, VncLoginKind::Password, VncLoginKind::Apple]
}

fn login_label(kind: VncLoginKind) -> &'static str {
    match kind {
        VncLoginKind::None => "No password",
        VncLoginKind::Password => "Password",
        VncLoginKind::Apple => "Apple Screen Sharing",
    }
}

/// The unencrypted-connection warning of the VNC editor (E09-REQ-10).
/// Pure so a test can assert what the editor warns about.
fn unencrypted_warning() -> &'static str {
    "VNC connections are not encrypted. Use this source only on a trusted network, a VPN, or an SSH tunnel."
}

/// Render the VNC editor for source `index`. Returns true when the user
/// changed the config (host, port, login, user, the store choice, or a
/// first-time id assignment). KVM is rendered by the caller
/// (`source_editor::render_kvm_block`).
pub fn render_vnc_editor(
    ui: &mut egui::Ui,
    s: f32,
    index: usize,
    dev: &mut ConfigDevice,
    store: &mut SecretStoreKind,
    editor: &mut PasswordEditor,
) -> bool {
    let mut changed = false;
    editor.sync_for(index);
    if editor.is_busy() {
        // Results arrive on a channel; repaint so they show without input.
        ui.ctx().request_repaint_after(Duration::from_millis(200));
    }
    crate::settings_sections::apply_form_style(ui, s);

    {
        // Host, port, login kind and user — the config edits. Scoped so the
        // `dev` borrow ends before the password section needs `dev` again.
        let Some(vnc) = dev.vnc.as_mut() else {
            return false;
        };
        egui::Grid::new("vnc-editor-host")
            .num_columns(2)
            .spacing([12.0 * s, 6.0 * s])
            .show(ui, |ui| {
                ui.label(egui::RichText::new("Host").size(20.0 * s));
                if ui
                    .add(
                        crate::egui_look::text_field(
                            egui::TextEdit::singleline(&mut vnc.host)
                                .id(egui::Id::unique("vnc-editor-host-field"))
                                .hint_text("hostname or IP address")
                                .desired_width(380.0 * s),
                        ),
                    )
                    .changed()
                {
                    changed = true;
                }
                ui.end_row();
                crate::settings_sections::host_problem_row(ui, s, &vnc.host, "vnc-editor-host-field");
                ui.label(egui::RichText::new("Port").size(20.0 * s));
                if ui
                    // Story 9.2 review J: the range starts at 1 — port 0 is
                    // not a valid endpoint (VncConfig::validate rejects it).
                    .add(egui::DragValue::new(&mut vnc.port).range(1..=65535).speed(1.0))
                    .changed()
                {
                    changed = true;
                }
                ui.end_row();
                ui.label(egui::RichText::new("Login").size(20.0 * s));
                crate::settings_sections::combo_box("vnc-editor-login-combo", s)
                    .selected_text(login_label(vnc.login))
                    .show_ui(ui, |ui| {
                        for kind in login_kinds() {
                            if ui
                                .selectable_value(&mut vnc.login, kind, login_label(kind))
                                .changed()
                            {
                                changed = true;
                            }
                        }
                    });
                ui.end_row();
                if vnc.login == VncLoginKind::Apple {
                    ui.label(egui::RichText::new("User").size(20.0 * s));
                    if ui
                        .add(
                            crate::egui_look::text_field(
                                egui::TextEdit::singleline(&mut vnc.user)
                                    .id(egui::Id::unique("vnc-editor-user-field"))
                                    .hint_text("macOS account name")
                                    .desired_width(380.0 * s),
                            ),
                        )
                        .changed()
                    {
                        changed = true;
                    }
                    ui.end_row();
                }
            });
    }

    let offered = password_storage_offered(dev);
    changed |= render_password_section(ui, s, dev, store, editor, offered);

    // The unencrypted-connection warning is always on screen while the
    // editor is open (E09-REQ-10).
    ui.add_space(10.0 * s);
    ui.label(
        egui::RichText::new(unencrypted_warning())
            .size(16.0 * s)
            .color(ACCENT),
    );
    changed
}

/// Story 9.2 review K: whether a source offers password storage at all. A
/// source that does not use a password (login `none`) cannot store one —
/// the field and Save are disabled for it. Remove stays available when an
/// id exists (a password saved earlier under another login should still be
/// removable), so the caller gates Remove separately.
fn password_storage_offered(dev: &ConfigDevice) -> bool {
    !matches!(dev.vnc.as_ref().map(|v| v.login), Some(VncLoginKind::None))
}

// ============================================================
// Tests
// ============================================================

#[cfg(test)]
mod tests {
    use super::*;
    use pouncelot_config::VncConfig;

    fn vnc_device(host: &str) -> ConfigDevice {
        let mut device = ConfigDevice::with_defaults("Mac", "");
        device.vnc = Some(VncConfig {
            host: host.to_string(),
            ..Default::default()
        });
        device
    }

    #[test]
    fn the_unencrypted_warning_names_the_escalations() {
        // E09-REQ-10: not encrypted; trusted network, VPN or SSH tunnel.
        let warning = unencrypted_warning();
        assert!(warning.contains("not encrypted"));
        assert!(warning.contains("trusted network"));
        assert!(warning.contains("VPN"));
        assert!(warning.contains("SSH tunnel"));
    }

    #[test]
    fn login_none_offers_no_password_storage() {
        // Story 9.2 review K: the field and Save are disabled for a source
        // that does not use a password; the other logins offer it.
        let mut dev = vnc_device("mac.local");
        dev.vnc.as_mut().expect("vnc").login = VncLoginKind::None;
        assert!(!password_storage_offered(&dev));
        dev.vnc.as_mut().expect("vnc").login = VncLoginKind::Password;
        assert!(password_storage_offered(&dev));
        dev.vnc.as_mut().expect("vnc").login = VncLoginKind::Apple;
        assert!(password_storage_offered(&dev));
    }

    // --- R3: the greyed-out field must say why ---------------------------

    /// Renders the password section headlessly and collects every text shape.
    fn rendered_password_texts(dev: &mut ConfigDevice) -> Vec<String> {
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
        let mut store = SecretStoreKind::default();
        let output = crate::egui_look::run_frame(&ctx, raw, move |ui| {
            ui.vertical(|ui| {
                let offered = password_storage_offered(dev);
                render_password_section(ui, 1.0, dev, &mut store, &mut editor, offered);
            });
        });
        let mut texts = Vec::new();
        for clipped in &output.shapes {
            collect_text_shapes(&clipped.shape, &mut texts);
        }
        texts
    }

    /// Walks the shape tree collecting text galleys (the overlay test's
    /// `collect_shape`, local to this file).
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
    fn the_greyed_password_field_explains_why() {
        // R3: with login "No password" the field and Save are disabled and
        // gave no reason — the section says "Choose a login above to use a
        // password" under the field.
        let mut dev = vnc_device("mac.local");
        dev.vnc.as_mut().expect("vnc").login = VncLoginKind::None;
        let texts = rendered_password_texts(&mut dev);
        assert!(
            texts
                .iter()
                .any(|t| t.contains("Choose a login above to use a password")),
            "the greyed-out field must say why: {texts:?}"
        );

        dev.vnc.as_mut().expect("vnc").login = VncLoginKind::Password;
        let texts = rendered_password_texts(&mut dev);
        assert!(
            !texts
                .iter()
                .any(|t| t.contains("Choose a login above to use a password")),
            "the line is only for the login-less source: {texts:?}"
        );
    }

    #[test]
    fn login_labels_cover_every_kind() {
        assert_eq!(login_label(VncLoginKind::None), "No password");
        assert_eq!(login_label(VncLoginKind::Password), "Password");
        assert_eq!(login_label(VncLoginKind::Apple), "Apple Screen Sharing");
    }
}