//! Where the cats and the status messages land (plan `plan-cats-in-the-app.md`).

use super::*;
use egui::{FullOutput, Shape};

const WINDOW: [f32; 2] = [1280.0, 720.0];

/// One drawn frame: its shapes, the textures it uploads and when egui wants
/// the next one.
struct Frame {
    shapes: Vec<egui::epaint::ClippedShape>,
    uploaded: Vec<egui::TextureId>,
    repaint_delay: Duration,
}

fn frame(ctx: &egui::Context, overlay: &Overlay, size: [f32; 2]) -> Frame {
    let raw = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(size[0], size[1]))),
        ..Default::default()
    };
    // Not `run_frame`: it drops the texture uploads these tests look at.
    let mut output: FullOutput = ctx.run_ui(raw, |ui| {
        overlay.render(ui.ctx());
    });
    let uploaded = output.textures_delta.set.iter().map(|(id, _)| *id).collect();
    output.textures_delta.clear();
    Frame {
        repaint_delay: output.viewport_output[&egui::ViewportId::ROOT].repaint_delay,
        shapes: output.shapes,
        uploaded,
    }
}

/// The cats and texts one frame draws.
#[derive(Default)]
struct Drawn {
    cats: Vec<(Cat, Rect)>,
    texts: Vec<(String, Rect)>,
}

fn collect(shape: &Shape, ids: &[(Cat, egui::TextureId)], drawn: &mut Drawn) {
    match shape {
        Shape::Vec(shapes) => shapes.iter().for_each(|s| collect(s, ids, drawn)),
        Shape::Text(text) => {
            let rect = text.galley.rect.translate(text.pos.to_vec2());
            drawn.texts.push((text.galley.text().to_string(), rect));
        }
        other => {
            let id = other.texture_id();
            if let Some((cat, _)) = ids.iter().find(|(_, cat_id)| *cat_id == id) {
                drawn.cats.push((*cat, other.visual_bounding_rect()));
            }
        }
    }
}

fn draw_at(overlay: &mut Overlay, size: [f32; 2]) -> Drawn {
    overlay.backdate_network_animations(Duration::from_secs(5));
    let ctx = crate::egui_look::new_context();
    let ids: Vec<_> = [Cat::Link, Cat::Emma]
        .into_iter()
        .map(|cat| (cat, cat.texture(&ctx).expect("the picture loads").id()))
        .collect();
    let mut drawn = Drawn::default();
    for clipped in &frame(&ctx, overlay, size).shapes {
        collect(&clipped.shape, &ids, &mut drawn);
    }
    drawn
}

fn draw(overlay: &mut Overlay) -> Drawn {
    draw_at(overlay, WINDOW)
}

fn overlay_with(status: NetworkFeedStatus) -> Overlay {
    let mut overlay = Overlay::default();
    overlay.set_network_status(Some(status));
    overlay
}

/// The one message with `text`, and the one cat, which the message must hold:
/// whether it is the box in the middle or the pill in the corner.
#[track_caller]
fn placed(overlay: &mut Overlay, text: &str) -> (Cat, bool) {
    let drawn = draw(overlay);
    let messages: Vec<_> = drawn.texts.iter().filter(|(t, _)| t == text).collect();
    assert_eq!(messages.len(), 1, "{text} is shown once: {:?}", drawn.texts);
    assert_eq!(drawn.cats.len(), 1, "one cat beside {text}");
    let (message, (cat, cat_rect)) = (messages[0].1, drawn.cats[0]);
    let boxed = message.max.y < WINDOW[1] - 80.0;
    if boxed {
        assert!((cat_rect.center().x - WINDOW[0] / 2.0).abs() < 2.0, "the box is centred");
        assert!(cat_rect.max.y <= message.min.y, "the cat is above the text in the box");
        assert!(cat_rect.width() > 60.0, "the box has the bigger cat: {cat_rect:?}");
    } else {
        assert!(cat_rect.max.x < message.min.x, "the cat is left of the text in the pill");
        assert!(cat_rect.width() < 60.0, "the pill has the small cat: {cat_rect:?}");
    }
    (cat, boxed)
}

#[test]
fn connecting_and_errors_are_a_box_until_there_is_a_picture() {
    let failed = NetworkFeedStatus::HostUnreachable;
    let failed_text = failed.display();
    let connecting = NetworkFeedStatus::Connecting.display();
    let reconnecting = NetworkFeedStatus::Reconnecting { attempt: 1, retry_in_secs: 2 };

    // Failed, then connecting again, with no picture yet: the box both times.
    let mut overlay = overlay_with(NetworkFeedStatus::Connecting);
    assert_eq!(placed(&mut overlay, &connecting), (Cat::Link, true));
    overlay.set_network_status(Some(failed.clone()));
    assert_eq!(placed(&mut overlay, &failed_text), (Cat::Emma, true));
    overlay.set_network_status(Some(NetworkFeedStatus::Connecting));
    assert_eq!(placed(&mut overlay, &connecting), (Cat::Link, true));

    // The first picture: the stream is live and nothing is left.
    overlay.set_network_status(Some(NetworkFeedStatus::Streaming));
    overlay.set_picture_shown(true);
    let drawn = draw(&mut overlay);
    assert!(drawn.cats.is_empty(), "no cat over a live picture");
    assert!(!drawn.texts.iter().any(|(t, _)| *t == connecting));

    // The last picture stays behind: the pill, through retry and failure.
    overlay.set_network_status(Some(reconnecting.clone()));
    assert_eq!(placed(&mut overlay, &reconnecting.display()), (Cat::Link, false));
    overlay.set_network_status(Some(failed));
    assert_eq!(placed(&mut overlay, &failed_text), (Cat::Emma, false));
    overlay.set_network_status(Some(NetworkFeedStatus::Connecting));
    assert_eq!(placed(&mut overlay, &connecting), (Cat::Link, false));
}

#[test]
fn every_status_with_a_cat_gets_the_box() {
    let message = |tone| NetworkFeedStatus::Message { text: "The machine is locked".to_string(), tone, request: None };
    let waiting = [
        NetworkFeedStatus::Connecting,
        NetworkFeedStatus::Reconnecting { attempt: 1, retry_in_secs: 1 },
        NetworkFeedStatus::VmStopped,
        NetworkFeedStatus::VmPaused,
        NetworkFeedStatus::ConsoleInUse,
        NetworkFeedStatus::NoPicture,
        message(StatusTone::Waiting),
    ];
    let failed = [
        NetworkFeedStatus::HostUnreachable,
        NetworkFeedStatus::StreamFailed { reason: "the host said no".to_string() },
        NetworkFeedStatus::ScreenBusy,
        NetworkFeedStatus::ConsoleKeepsClosing,
        NetworkFeedStatus::VmNotFound,
        NetworkFeedStatus::IncusRefused,
        message(StatusTone::Failed),
    ];
    for (statuses, expected) in [(waiting, Cat::Link), (failed, Cat::Emma)] {
        for status in statuses {
            let drawn = draw(&mut overlay_with(status.clone()));
            let cats: Vec<Cat> = drawn.cats.iter().map(|(cat, _)| *cat).collect();
            assert_eq!(cats, [expected], "{status:?}");
            assert!(drawn.cats[0].1.width() > 60.0, "{status:?} is boxed");
        }
    }
}

#[test]
fn pages_that_ask_for_something_keep_their_pill_and_get_no_cat() {
    let asking = [
        NetworkFeedStatus::NotPaired { host: "game.example".to_string() },
        NetworkFeedStatus::PasswordNeeded,
        NetworkFeedStatus::LoginRefused,
        NetworkFeedStatus::PasswordLoginUnavailable { apple: false },
        NetworkFeedStatus::CertificateNotTrusted,
        NetworkFeedStatus::EncryptionRequired,
        NetworkFeedStatus::Message { text: "Sign in".to_string(), tone: StatusTone::NeedsUser, request: None },
        NetworkFeedStatus::Message {
            text: "Locked".to_string(),
            tone: StatusTone::Waiting,
            request: Some("Unlock it".to_string()),
        },
        NetworkFeedStatus::Message {
            text: "The certificate has changed".to_string(),
            tone: StatusTone::Failed,
            request: Some("Check it".to_string()),
        },
    ];
    for status in asking {
        let text = status.display();
        let drawn = draw(&mut overlay_with(status.clone()));
        assert!(drawn.cats.is_empty(), "{status:?}");
        let pill = drawn.texts.iter().find(|(t, _)| *t == text).expect("the pill text");
        assert!(pill.1.max.y > WINDOW[1] - 80.0, "{status:?} stays in the corner");
    }
}

#[test]
fn an_open_panel_keeps_the_status_in_the_corner() {
    let mut overlay = overlay_with(NetworkFeedStatus::Connecting);
    overlay.set_modal_open(true);
    assert_eq!(placed(&mut overlay, "Connecting…"), (Cat::Link, false));
}

#[test]
fn a_small_window_leaves_the_cat_out_and_keeps_the_text() {
    let mut overlay = overlay_with(NetworkFeedStatus::HostUnreachable);
    for size in [[640.0, 200.0], [100.0, 720.0]] {
        let drawn = draw_at(&mut overlay, size);
        assert!(drawn.cats.is_empty(), "{size:?}");
        assert!(drawn.texts.iter().any(|(t, _)| t == "Host unreachable"), "{size:?}");
    }
    overlay.set_picture_shown(true);
    let drawn = draw_at(&mut overlay, [100.0, 720.0]);
    assert!(drawn.cats.is_empty(), "the narrow pill has no cat");
    assert!(drawn.texts.iter().any(|(t, _)| t == "Host unreachable"));
}

#[test]
fn the_cat_stays_off_a_source_that_still_plays() {
    let mut overlay = Overlay::default();
    overlay.set_capture_problem(Some("Cam Link 4K is busy".to_string()));
    assert_eq!(draw(&mut overlay).cats.len(), 1, "no picture: the cat");
    overlay.set_picture_shown(true);
    assert!(draw(&mut overlay).cats.is_empty(), "the source before still plays");
    overlay.set_picture_stopped(true);
    let drawn = draw(&mut overlay);
    assert_eq!(drawn.cats.len(), 1, "a frozen picture: the cat inside the box");
    assert!(drawn.cats[0].1.width() < 60.0, "and small");
}

/// T12e: a page with a cat asks for no further draw and uploads nothing again.
#[test]
fn a_page_with_a_cat_settles() {
    for picture in [false, true] {
        let mut overlay = overlay_with(NetworkFeedStatus::HostUnreachable);
        overlay.set_picture_shown(picture);
        overlay.backdate_network_animations(Duration::from_secs(5));
        let ctx = crate::egui_look::new_context();
        for _ in 0..2 {
            frame(&ctx, &overlay, WINDOW);
        }
        let output = frame(&ctx, &overlay, WINDOW);
        assert!(!overlay.needs_repaint(), "picture {picture}");
        assert!(output.uploaded.is_empty(), "picture {picture}");
        assert_eq!(output.repaint_delay, Duration::MAX, "picture {picture}");
    }
}

/// A surface change makes a new egui context, which needs the picture again.
#[test]
fn a_new_context_gets_the_picture_again() {
    let mut overlay = overlay_with(NetworkFeedStatus::HostUnreachable);
    overlay.backdate_network_animations(Duration::from_secs(5));
    for _ in 0..2 {
        let ctx = crate::egui_look::new_context();
        let output = frame(&ctx, &overlay, WINDOW);
        let id = Cat::Emma.texture(&ctx).expect("loaded").id();
        assert!(output.uploaded.contains(&id), "the cat is uploaded");
    }
}

/// Anything else that owns the middle keeps the status in the corner.
#[test]
fn another_owner_of_the_middle_keeps_the_status_in_the_corner() {
    let take: [(&str, fn(&mut Overlay)); 5] = [
        ("countdown", |o| {
            o.set_hold_progress(Some(HoldProgress {
                action: HoldAction::Quit,
                started: Instant::now() - Duration::from_secs(5),
                hold: Duration::from_secs(60),
            }))
        }),
        ("notice", |o| o.show_notice("Screenshot saved")),
        ("no sources", |o| o.set_no_sources(true)),
        ("capture problem", |o| o.set_capture_problem(Some("Busy".to_string()))),
        ("error panel", |o| o.set_error_state(ErrorState::Disconnected)),
    ];
    for (name, set) in take {
        let mut overlay = overlay_with(NetworkFeedStatus::HostUnreachable);
        set(&mut overlay);
        let drawn = draw(&mut overlay);
        let message = drawn.texts.iter().find(|(t, _)| t == "Host unreachable").expect(name);
        assert!(message.1.max.y > WINDOW[1] - 80.0, "{name}: {:?}", message.1);
    }
}

#[test]
fn the_feed_flash_has_the_middle_to_itself() {
    let mut overlay = overlay_with(NetworkFeedStatus::HostUnreachable);
    overlay.flash_feed_id(2);
    let drawn = draw(&mut overlay);
    assert!(drawn.cats.is_empty());
    assert!(!drawn.texts.iter().any(|(t, _)| t == "Host unreachable"), "neither box nor pill");
}

#[test]
fn the_error_panel_has_its_cat_big_or_small() {
    for (state, expected) in [(ErrorState::Disconnected, Cat::Emma), (ErrorState::Reconnecting, Cat::Link)] {
        for (picture, side) in [(false, CAT_BIG), (true, CAT_SMALL)] {
            let mut overlay = Overlay::default();
            overlay.set_error_state(state);
            overlay.set_picture_shown(picture);
            let drawn = draw(&mut overlay);
            assert_eq!(drawn.cats.len(), 1, "{state:?}");
            assert_eq!(drawn.cats[0].0, expected, "{state:?}");
            let scale = ui_scale(Rect::from_min_size(Pos2::ZERO, Vec2::new(WINDOW[0], WINDOW[1])));
            assert!((drawn.cats[0].1.width() - side * scale).abs() < 1.0, "{state:?} picture {picture}");
        }
    }
}

#[test]
fn the_box_grows_with_the_ui_scale() {
    for (size, scale) in [([1920.0, 1080.0], 1.0), ([3840.0, 2160.0], 2.0)] {
        let drawn = draw_at(&mut overlay_with(NetworkFeedStatus::Connecting), size);
        assert_eq!(drawn.cats.len(), 1);
        assert!((drawn.cats[0].1.width() - CAT_BIG * scale).abs() < 1.0, "scale {scale}");
    }
}

/// The spinner stays between the cat and the text in the corner, and the
/// keyboard pill leaves no gap for a corner pill that is not there.
#[test]
fn the_spinner_and_the_keyboard_pill_keep_their_places() {
    let ctx = crate::egui_look::new_context();
    let id = Cat::Link.texture(&ctx).expect("loads").id();
    let mut overlay = overlay_with(NetworkFeedStatus::Connecting);
    overlay.set_picture_shown(true);
    overlay.backdate_network_animations(Duration::from_secs(5));
    let mut drawn = Drawn::default();
    let mut circles = Vec::new();
    for clipped in frame(&ctx, &overlay, WINDOW).shapes {
        if let Shape::Circle(circle) = &clipped.shape {
            circles.push(circle.center);
        }
        collect(&clipped.shape, &[(Cat::Link, id)], &mut drawn);
    }
    let text = drawn.texts.iter().find(|(t, _)| t == "Connecting…").expect("pill").1;
    assert_eq!(circles.len(), SPINNER_DOTS);
    assert!(circles.iter().all(|c| c.x > drawn.cats[0].1.max.x && c.x < text.min.x), "{circles:?}");

    let keyboard_y = |status: Option<NetworkFeedStatus>| {
        let mut overlay = Overlay::default();
        overlay.set_kvm_connection_status("Disconnected".to_string());
        overlay.set_network_status(status);
        let drawn = draw(&mut overlay);
        drawn.texts.iter().find(|(t, _)| t == "Disconnected").expect("keyboard pill").1.min.y
    };
    assert_eq!(keyboard_y(Some(NetworkFeedStatus::HostUnreachable)), keyboard_y(None));
}
