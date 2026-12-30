//! Pictures of the settings pages that need the panel's private state, for a
//! comparison before and after an update of the drawing libraries. The other
//! pages are drawn by `tests/overlay_gpu_render.rs`.
//!
//! Every picture must come out the same twice: nothing here may depend on the
//! time, on this computer's devices or on the network.

use std::sync::Arc;
use std::time::{Duration, Instant};

use super::tests::{config_abc, incus_tab, opened_abc, select_app};
use super::*;
use crate::draw_support::{click, gpu, snapshot, Shot};
use crate::password_editor::{PasswordBackend, PasswordEditor, PasswordState};
use crate::source_editor as new;
use device_manager::SecretError;
use pouncelot_config::{ConfigDevice, SecretStoreKind};

type Gpu = (wgpu::Device, wgpu::Queue);

/// Draws the panel, once the lists it reads in the background are there.
fn picture_with(gpu: &Gpu, name: &str, shot: &Shot, panel: &mut SettingsPanel) {
    wait(|| {
        panel.picker.poll();
        !panel.picker.loading
    });
    snapshot(gpu, &format!("settings-{name}"), shot, &mut |ctx| {
        panel.render(ctx);
    });
}

fn picture(gpu: &Gpu, name: &str, panel: &mut SettingsPanel) {
    picture_with(gpu, name, &Shot::default(), panel);
}

fn wait(mut done: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(Instant::now() < end, "no answer in 5 seconds");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn open_with(device: Option<ConfigDevice>) -> SettingsPanel {
    let mut config = AppConfig::default();
    config.devices = vec![device.expect("a source")];
    let mut panel = SettingsPanel::default();
    panel.open(&config, Section::Sources);
    panel
}

fn vnc() -> SettingsPanel {
    let mut device = new::new_vnc_source("office.example", 5900, &[]).expect("a source");
    if let Some(vnc) = device.vnc.as_mut() {
        vnc.login = pouncelot_config::VncLoginKind::Password;
    }
    open_with(Some(device))
}

/// Turns the wheel over the source's page in the first passes.
fn scroll_down(pass: usize) -> Vec<egui::Event> {
    if pass > 5 {
        return Vec::new();
    }
    vec![
        egui::Event::PointerMoved(Pos2::new(1400.0, 600.0)),
        egui::Event::MouseWheel {
            source: egui::MouseWheelSource::Unknown,
            unit: egui::MouseWheelUnit::Line,
            delta: Vec2::new(0.0, -20.0),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
        },
    ]
}

#[test]
fn sections_and_prompts() {
    let Some(gpu) = gpu() else { return };
    let mut panel = opened_abc();
    panel.select_section(Section::Audio);
    picture(&gpu, "audio", &mut panel);

    let edited = || {
        let mut panel = opened_abc();
        panel.working_mut().devices[1].enabled = false;
        panel.mark_edited();
        panel
    };
    let mut panel = edited();
    panel.request_close();
    picture(&gpu, "confirm-close", &mut panel);
    let mut panel = edited();
    panel.on_save_conflict();
    picture(&gpu, "conflict", &mut panel);
    let mut panel = edited();
    panel.on_external_change(&config_abc());
    picture(&gpu, "external-change", &mut panel);
    let mut panel = edited();
    panel.set_saving();
    picture(&gpu, "saving", &mut panel);
    let mut panel = edited();
    let _ = panel.on_save_result(Err("the disk is full".to_string()), ApplyReport::default());
    picture(&gpu, "save-failed", &mut panel);

    let mut panel = opened_abc();
    panel.apply_sources_action(SourcesAction::AskRemove);
    picture(&gpu, "remove-confirm", &mut panel);
    panel.apply_sources_action(SourcesAction::ConfirmRemove);
    picture(&gpu, "removed", &mut panel);

    let mut panel = opened_abc();
    panel.working_mut().devices[0].name.clear();
    panel.mark_edited();
    picture(&gpu, "name-error", &mut panel);
}

#[test]
fn add_chooser() {
    let Some(gpu) = gpu() else { return };
    for tab in AddChooserTab::ALL {
        let mut panel = opened_abc();
        if tab == AddChooserTab::Incus {
            incus_tab(&mut panel);
            panel.apply_add_chooser_action(select_app());
        } else {
            panel.apply_sources_action(SourcesAction::Add);
            panel.apply_add_chooser_action(AddChooserAction::SelectTab(tab));
        }
        if let Some(chooser) = panel.sources.adding.as_mut() {
            chooser.host = "game.example".to_string();
            chooser.vnc_host = "192..168.1.20".to_string();
            chooser.rdp_host = "office.example".to_string();
        }
        picture(&gpu, &format!("add-{tab:?}").to_lowercase(), &mut panel);
    }
}

#[test]
fn source_editors() {
    let Some(gpu) = gpu() else { return };
    let down = Shot { passes: 40, step: 0.05, events: &scroll_down, ..Default::default() };
    let host = "office.example";
    picture(&gpu, "vnc", &mut vnc());
    let mut mac = new::new_vnc_source(host, 5900, &[]).expect("a source");
    if let Some(vnc) = mac.vnc.as_mut() {
        vnc.login = pouncelot_config::VncLoginKind::Apple;
    }
    picture(&gpu, "vnc-apple", &mut open_with(Some(mac)));

    let mut spice = new::new_spice_source(host, 5900, &[]).expect("a source");
    picture(&gpu, "spice", &mut open_with(Some(spice.clone())));
    if let Some(spice) = spice.spice.as_mut() {
        spice.ca_file = Some("/no/such/folder/ca.pem".into());
    }
    let mut panel = open_with(Some(spice));
    let path = std::path::Path::new("/no/such/folder/ca.pem");
    panel.ca.want(0, Some(path));
    wait(|| {
        panel.ca.poll();
        !panel.ca.is_busy()
    });
    picture(&gpu, "spice-ca", &mut panel);

    picture(&gpu, "incus", &mut open_with(new::new_incus_source("lab", "web", "build-vm", &[])));

    let mut rdp = new::new_rdp_source(host, 3389, &[]).expect("a source");
    picture(&gpu, "rdp", &mut open_with(Some(rdp.clone())));
    let certificate = format!("sha256:{}", "ab".repeat(32));
    let answers: [(&str, Result<String, String>); 2] = [
        ("shown", Ok(certificate.clone())),
        ("failed", Err("the machine does not answer".to_string())),
    ];
    for (name, answer) in answers {
        let mut panel = open_with(Some(rdp.clone()));
        panel.certificate.ask_with(0, host, 3389, move |_, _| answer);
        wait(|| {
            panel.certificate.sync(0, host, 3389);
            *panel.certificate.state() != crate::certificate_check::CertificateState::Asking
        });
        picture(&gpu, &format!("rdp-certificate-{name}"), &mut panel);
    }
    if let Some(rdp) = rdp.rdp.as_mut() {
        rdp.certificate = Some(certificate);
    }
    let mut panel = open_with(Some(rdp));
    picture(&gpu, "rdp-trusted", &mut panel);
    picture_with(&gpu, "rdp-scrolled", &down, &mut panel);

    // The capture card's page, down to the keyboard and mouse block.
    let mut config = config_abc();
    config.devices[0].kvm = Some(pouncelot_config::KvmConfig {
        enabled: true,
        serial_port: Some("/dev/ttyUSB0".to_string()),
        ..Default::default()
    });
    let mut panel = SettingsPanel::default();
    panel.open(&config, Section::Sources);
    picture_with(&gpu, "card-scrolled", &down, &mut panel);
}

/// Task H: the auto-control switch on a source page - off, on, and in a
/// narrow window. The KVM block sits at the end of the page, below the fold,
/// so every shot scrolls down to it.
#[test]
fn auto_control_switch() {
    let Some(gpu) = gpu() else { return };
    let down = Shot { passes: 40, step: 0.05, events: &scroll_down, ..Default::default() };

    let mut device = new::new_vnc_source("office.example", 5900, &[]).expect("a source");
    let mut panel = open_with(Some(device.clone()));
    picture_with(&gpu, "auto-control-off", &down, &mut panel);

    device.auto_control = true;
    let mut panel = open_with(Some(device.clone()));
    picture_with(&gpu, "auto-control-on", &down, &mut panel);

    let narrow = Shot { size: [768, 1024], passes: 40, step: 0.05, events: &scroll_down, ..Default::default() };
    let mut panel = open_with(Some(device));
    picture_with(&gpu, "auto-control-narrow", &narrow, &mut panel);
}

/// The Advanced page with the program version set: the version is the last
/// row of the grid, drawn wide and in a narrow window.
#[test]
fn advanced_version() {
    let Some(gpu) = gpu() else { return };
    let mut panel = opened_abc();
    panel.select_section(Section::Advanced);
    panel.set_config_path(Some(std::path::PathBuf::from("/tmp/pouncelot/config.yaml")));
    panel.set_version("0.0.0-test".to_string());
    picture(&gpu, "advanced-version", &mut panel);
    let narrow = Shot { size: [768, 1024], ..Default::default() };
    picture_with(&gpu, "advanced-version-narrow", &narrow, &mut panel);
}

/// Answers a save with what it was told, or never.
#[derive(Debug)]
struct Answer(fn() -> Result<(), SecretError>);

impl PasswordBackend for Answer {
    fn save(&self, _: SecretStoreKind, _: &str, _: &device_manager::Password) -> Result<(), SecretError> {
        self.0()
    }

    fn remove(&self, _: SecretStoreKind, _: &str) -> Result<(), SecretError> {
        Ok(())
    }
}

#[test]
fn password_states() {
    let Some(gpu) = gpu() else { return };
    let never = || loop {
        std::thread::park();
    };
    let answers: [(&str, fn() -> Result<(), SecretError>); 4] = [
        ("saving", never),
        ("saved", || Ok(())),
        ("failed", || Err(SecretError::ReadFile { path: "/no/file".into(), source: std::io::ErrorKind::NotFound.into() })),
        ("keyring-trouble", || Err(SecretError::KeyringLocked)),
    ];
    for (name, answer) in answers {
        let mut panel = vnc();
        panel.password = PasswordEditor::with_backend(Arc::new(Answer(answer)));
        panel.password.sync_for(0);
        panel.password.type_password("secret");
        panel.password.start_save(SecretStoreKind::Keyring, "id");
        if name != "saving" {
            wait(|| {
                panel.password.poll();
                *panel.password.state() != PasswordState::Saving
            });
        }
        picture(&gpu, &format!("password-{name}"), &mut panel);
    }
}

/// What the mouse and keyboard change: a button under the pointer, a field
/// with the cursor in it, and marked text.
#[test]
fn hover_focus_and_selection() {
    let Some(gpu) = gpu() else { return };
    let shot = |events| Shot { passes: 12, step: 0.2, events, ..Default::default() };
    let hover = |pass| match pass {
        2 => vec![egui::Event::PointerMoved(Pos2::new(640.0, 872.0))],
        _ => Vec::new(),
    };
    picture_with(&gpu, "hover", &shot(&hover), &mut opened_abc());

    let name = Pos2::new(1300.0, 265.0);
    let focus = |pass| click(name, pass);
    picture_with(&gpu, "focus", &shot(&focus), &mut opened_abc());
    let select = |pass| match pass {
        6 => vec![egui::Event::Text("Capture card".to_string())],
        8 => vec![egui::Event::Key {
            key: egui::Key::A,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::COMMAND,
        }],
        _ => click(name, pass),
    };
    picture_with(&gpu, "selection", &shot(&select), &mut opened_abc());
}

/// Other screens: 4K, a small window, and monitors with a scale factor.
#[test]
fn sizes_and_scales() {
    let Some(gpu) = gpu() else { return };
    for (name, size, scale) in [
        ("4k", [3840, 2160], 1.0),
        ("4k-scale-2", [3840, 2160], 2.0),
        ("scale-1.5", [1920, 1080], 1.5),
        ("scale-1.25", [2560, 1440], 1.25),
        ("small", [832, 640], 1.0),
    ] {
        let shot = Shot { size, scale, ..Default::default() };
        picture_with(&gpu, name, &shot, &mut vnc());
    }
}

/// The welcome screen with the Incus kind chosen: it needs a fake list, so it
/// is drawn here and not in `tests/`.
#[test]
fn welcome_incus() {
    use crate::incus_picker::{fake_listing, fake_listing_no_vms, fake_listing_unreachable, IncusPicker};
    use crate::welcome::{WelcomeRemoteKind, WelcomeScreen};
    let Some(gpu) = gpu() else { return };
    let small = Shot { size: [832, 512], scale: 1.5, ..Shot::default() };
    let pages = [
        ("filled", IncusPicker::with_lister(Arc::new(fake_listing)), Shot::default()),
        ("added", IncusPicker::with_lister(Arc::new(fake_listing)), Shot::default()),
        ("empty", IncusPicker::with_lister(Arc::new(fake_listing_no_vms)), Shot::default()),
        ("error", IncusPicker::with_lister(Arc::new(fake_listing_unreachable)), Shot::default()),
        ("small", IncusPicker::with_lister(Arc::new(fake_listing)), small),
    ];
    for (name, picker, shot) in pages {
        let mut screen = WelcomeScreen::default();
        screen.incus_picker = picker;
        screen.open();
        // This computer's capture cards stay out of the picture.
        screen.refresh_without_cards();
        screen.set_remote_kind(WelcomeRemoteKind::Incus);
        wait(|| {
            screen.poll();
            !screen.incus_picker.is_loading()
        });
        if name == "added" {
            assert!(screen.add_incus_vm("lab", "default", "app"));
        }
        snapshot(&gpu, &format!("welcome-incus-{name}"), &shot, &mut |ctx| {
            screen.render(ctx);
        });
    }
}
