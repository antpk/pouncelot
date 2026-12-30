//! Pictures of the overlay's and the welcome screen's rarer states, for a
//! comparison before and after an update of the drawing libraries. See
//! `overlay_gpu_render.rs` for the common ones. Every picture must come out
//! the same twice.

use std::collections::HashSet;
use std::time::Duration;

use pouncelot_config::Edge;
use windowing::network_status::StatusTone;
use windowing::overlay::ErrorState;
use windowing::welcome::{WelcomeRemote, WelcomeRemoteKind, WelcomeScreen};
use windowing::{NetworkFeedStatus as Status, Overlay, ActionProblem, VmAction};

#[path = "support/draw.rs"]
mod support;
use support::{gpu, snapshot, Shot};

const SMALL: [u32; 2] = [1280, 720];

fn overlay() -> Overlay {
    let mut overlay = Overlay::default();
    overlay.set_feed("Office", Some("VNC"));
    overlay.set_settings_key_hint("F12");
    overlay
}

#[test]
fn overlay_states() {
    let Some(gpu) = gpu() else { return };
    let states: [(&str, fn(&mut Overlay)); 9] = [
        ("error-disconnected", |o| o.set_error_state(ErrorState::Disconnected)),
        ("error-reconnecting", |o| o.set_error_state(ErrorState::Reconnecting)),
        ("instability", |o| o.set_instability(true)),
        ("notice", |o| o.show_notice("Screenshot saved")),
        ("no-sources", |o| o.set_no_sources(true)),
        ("quit-hint", |o| o.show_quit_hint("Q")),
        ("picture-stopped", |o| o.set_picture_stopped(true)),
        ("bar-pinned", |o| o.set_bar_pinned(true)),
        ("osd", |o| {
            o.update_osd_info("Office", 1920, 1080, false);
            o.show_osd();
        }),
    ];
    for (name, set) in states {
        let mut overlay = overlay();
        set(&mut overlay);
        let edges = HashSet::new();
        picture(&gpu, name, &overlay, &edges);
    }
    let edges = HashSet::from([Edge::Left, Edge::Top]);
    picture(&gpu, "active-edges", &overlay(), &edges);
}

fn picture(gpu: &(wgpu::Device, wgpu::Queue), name: &str, overlay: &Overlay, edges: &HashSet<Edge>) {
    let shot = Shot { size: SMALL, ..Default::default() };
    let whole = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(SMALL[0] as f32, SMALL[1] as f32));
    snapshot(gpu, name, &shot, &mut |ctx| {
        let _ = overlay.render(ctx);
        overlay.render_active_edges(ctx, whole, edges);
    });
}

#[test]
fn network_states() {
    let Some(gpu) = gpu() else { return };
    let message = |tone, request: Option<&str>| Status::Message {
        text: "The machine is locked".to_string(),
        tone,
        request: request.map(str::to_string),
    };
    let states = [
        ("not-paired", Status::NotPaired { host: "game.example".to_string() }),
        ("unreachable", Status::HostUnreachable),
        ("login-refused", Status::LoginRefused),
        ("no-password-login", Status::PasswordLoginUnavailable { apple: false }),
        ("apple-login", Status::PasswordLoginUnavailable { apple: true }),
        ("certificate", Status::CertificateNotTrusted),
        ("encryption", Status::EncryptionRequired),
        ("screen-busy", Status::ScreenBusy),
        ("no-picture", Status::NoPicture),
        ("vm-stopped", Status::VmStopped),
        ("vm-paused", Status::VmPaused),
        ("console-in-use", Status::ConsoleInUse),
        ("console-closing", Status::ConsoleKeepsClosing),
        ("vm-not-found", Status::VmNotFound),
        ("incus-refused", Status::IncusRefused),
        ("message-failed", message(StatusTone::Failed, None)),
        ("message-request", message(StatusTone::NeedsUser, Some("Unlock the machine, then press F2"))),
    ];
    for (name, status) in states {
        let mut overlay = overlay();
        overlay.set_network_status(Some(status));
        // Past the fading in.
        overlay.backdate_network_animations(Duration::from_secs(10));
        picture(&gpu, &format!("status-{name}"), &overlay, &HashSet::new());
    }
}

/// Pages with a cat (plan `plan-cats-in-the-app.md`): the box and the pill
/// for a waiting and a failed state, the error overlay, and the
/// capture-problem panel — each wide and narrow.
#[test]
fn cat_pages() {
    let Some(gpu) = gpu() else { return };
    let states: [(&str, fn(&mut Overlay)); 6] = [
        ("connecting", |o| o.set_network_status(Some(Status::Connecting))),
        ("hostunreachable", |o| o.set_network_status(Some(Status::HostUnreachable))),
        // With the last picture behind, the message stays in the corner.
        ("connecting-over-picture", |o| {
            o.set_picture_shown(true);
            o.set_network_status(Some(Status::Connecting));
        }),
        ("hostunreachable-over-picture", |o| {
            o.set_picture_shown(true);
            o.set_network_status(Some(Status::HostUnreachable));
        }),
        ("error-disconnected", |o| o.set_error_state(ErrorState::Disconnected)),
        ("capture-problem", |o| {
            o.set_capture_problem(Some(
                "Cam Link 4K is not connected - plug it in, then choose it again".to_string(),
            ));
        }),
    ];
    for (name, set) in states {
        for (size, suffix) in [([1280u32, 720], "wide"), ([640, 720], "narrow")] {
            let mut overlay = overlay();
            set(&mut overlay);
            // Past the pill's fading in (a no-op for the last two states).
            overlay.backdate_network_animations(Duration::from_secs(10));
            let shot = Shot { size, ..Default::default() };
            let whole =
                egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(size[0] as f32, size[1] as f32));
            snapshot(&gpu, &format!("cat-{name}-{suffix}"), &shot, &mut |ctx| {
                let _ = overlay.render(ctx);
                overlay.render_active_edges(ctx, whole, &HashSet::new());
            });
        }
    }
}

/// The "Start VM" and "Resume VM" buttons: in the middle box and beside the corner pill, in
/// wide, narrow and small windows and at UI scale 2. Where it is offered it
/// must be drawn inside the window.
#[test]
fn vm_button_pages() {
    let Some(gpu) = gpu() else { return };
    let offered = |action, problem| Status::VmActionable { vm: "r/default/vm".to_string(), action, problem };
    let failed = ActionProblem::Failed(
        r#"Failed to start device "gpu": Required GPU device not found on this server"#.to_string(),
    );
    let states = [(VmAction::Start, "start", "stopped"), (VmAction::Resume, "resume", "paused")]
        .into_iter()
        .flat_map(|(action, word, down)| {
            let states = [
                (down, offered(action, None), true),
                (if word == "start" { "starting" } else { "resuming" }, Status::VmActing(action), false),
                ("failed", offered(action, Some(failed.clone())), true),
                ("server-gone", offered(action, Some(ActionProblem::ServerGone)), true),
                // As long as a reason gets (the client cuts it at 120 characters).
                ("long-reason", offered(action, Some(ActionProblem::Failed("no room left ".repeat(9)))), true),
                ("not-allowed", offered(action, Some(ActionProblem::NotAllowed)), false),
                ("not-found", offered(action, Some(ActionProblem::NotFound)), false),
                ("timed-out", offered(action, Some(ActionProblem::TimedOut)), true),
            ];
            states.map(|(name, status, button)| (format!("{word}-{name}"), status, button))
        });
    let sizes = [
        ([1280u32, 720], 1.0f32, "wide"),
        ([640, 720], 1.0, "narrow"),
        ([640, 384], 1.0, "small"),
        ([1280, 768], 2.0, "scale2"),
    ];
    for (name, status, button) in states {
        for (size, scale, suffix) in sizes {
            for picture_shown in [false, true] {
                let mut overlay = overlay();
                overlay.set_picture_shown(picture_shown);
                overlay.set_network_status(Some(status.clone()));
                overlay.backdate_network_animations(Duration::from_secs(10));
                let shot = Shot { size, scale, ..Default::default() };
                let mut hit = None;
                let place = if picture_shown { "corner" } else { "box" };
                snapshot(&gpu, &format!("{name}-{place}-{suffix}"), &shot, &mut |ctx| {
                    hit = overlay.render(ctx).vm_button;
                });
                assert_eq!(hit.is_some(), button, "{name} {place} {suffix}");
                if let Some(hit) = hit {
                    let window = egui::vec2(size[0] as f32 / scale, size[1] as f32 / scale);
                    let window = egui::Rect::from_min_size(egui::Pos2::ZERO, window);
                    assert!(window.contains_rect(hit), "{name} {place} {suffix}: {hit:?}");
                }
            }
        }
    }
}

#[test]
fn welcome_states() {
    let Some(gpu) = gpu() else { return };
    let remote = |kind, port| WelcomeRemote { kind, host: "office.example".to_string(), port, incus: None };
    let states: [(&str, Option<WelcomeRemote>, bool); 4] = [
        ("empty", None, false),
        ("spice", Some(remote(WelcomeRemoteKind::Spice, 5900)), false),
        ("rdp", Some(remote(WelcomeRemoteKind::Rdp, 3389)), false),
        ("saving", Some(remote(WelcomeRemoteKind::Vnc, 5900)), true),
    ];
    for (name, remote, saving) in states {
        let mut welcome = WelcomeScreen::default();
        welcome.open();
        // The search for capture cards ends with this computer's own cards.
        while welcome.is_loading() {
            welcome.poll();
            std::thread::sleep(Duration::from_millis(2));
        }
        welcome.rows.clear();
        if let Some(remote) = remote {
            welcome.set_remote_kind(remote.kind);
            welcome.remotes = vec![remote];
        }
        if saving {
            welcome.set_saving();
        }
        snapshot(&gpu, &format!("welcome-{name}"), &Shot::default(), &mut |ctx| {
            let _ = welcome.render(ctx);
        });
    }
}
