//! The welcome screen with the Incus kind chosen, drawn and clicked. Every
//! list is a fake: the real Incus client settings are never read.

use super::*;
use crate::incus_picker::{
    fake_listing, fake_listing_damaged, fake_listing_no_servers, fake_listing_no_vms,
    fake_listing_unreachable,
};
use crate::settings_sections::MIN_TEXT_SIZE;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

const ROW: &str = "app on lab · stopped";

/// A screen and its egui context, in a window of a given size.
struct Page {
    ctx: egui::Context,
    screen: WelcomeScreen,
    size: Vec2,
}

impl Page {
    fn new(picker: IncusPicker, size: Vec2) -> Self {
        let mut screen = WelcomeScreen::default();
        screen.incus_picker = picker;
        screen.open();
        // The cards this computer has do not belong in the test.
        screen.refresh_without_cards();
        Self { ctx: crate::egui_look::new_context(), screen, size }
    }

    /// Incus chosen and the fake list arrived.
    fn listed(picker: IncusPicker) -> Self {
        let mut page = Self::new(picker, Vec2::new(1920.0, 1080.0));
        page.choose_incus();
        page
    }

    fn choose_incus(&mut self) {
        self.screen.set_remote_kind(WelcomeRemoteKind::Incus);
        let end = Instant::now() + Duration::from_secs(5);
        while self.screen.incus_picker.is_loading() {
            self.screen.poll();
            assert!(Instant::now() < end, "the fake list never arrived");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn frame(&mut self, events: Vec<egui::Event>) -> Vec<(String, egui::Rect, f32)> {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, self.size)),
            events,
            ..Default::default()
        };
        let screen = &mut self.screen;
        let output = crate::egui_look::run_frame(&self.ctx, input, |ui| {
            screen.render(ui.ctx());
        });
        let mut texts = Vec::new();
        for clipped in &output.shapes {
            collect(&clipped.shape, clipped.clip_rect, &mut texts);
        }
        texts
    }

    /// The texts on the page once it has settled.
    fn texts(&mut self) -> Vec<(String, egui::Rect, f32)> {
        self.frame(Vec::new());
        self.frame(Vec::new());
        self.frame(Vec::new())
    }

    fn find(&mut self, text: &str) -> Option<egui::Rect> {
        self.texts().into_iter().find(|(t, _, _)| t == text).map(|(_, rect, _)| rect)
    }

    fn click(&mut self, text: &str) {
        let pos = self.find(text).unwrap_or_else(|| panic!("no {text:?}")).center();
        self.click_at(pos);
    }

    fn click_at(&mut self, pos: egui::Pos2) {
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        self.frame(vec![egui::Event::PointerMoved(pos)]);
        self.frame(vec![button(true)]);
        self.frame(vec![button(false)]);
    }
}

/// Every painted text, with the part of it that is visible.
fn collect(shape: &egui::Shape, clip: egui::Rect, out: &mut Vec<(String, egui::Rect, f32)>) {
    match shape {
        egui::Shape::Text(t) if !t.galley.text().is_empty() => {
            let visible = t.visual_bounding_rect().intersect(clip);
            if visible.is_positive() {
                let size = t
                    .galley
                    .job
                    .sections
                    .iter()
                    .map(|s| s.format.font_id.size)
                    .fold(f32::MAX, f32::min);
                out.push((t.galley.text().to_string(), visible, size));
            }
        }
        egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| collect(s, clip, out)),
        _ => {}
    }
}

fn check(page: &mut Page, state: &str, must_show: &[&str]) {
    let texts = page.texts();
    for wanted in must_show {
        assert!(
            texts.iter().any(|(t, _, _)| t.contains(wanted)),
            "{state}: no {wanted:?} in {texts:?}"
        );
    }
    for (text, _, size) in &texts {
        assert!(*size >= MIN_TEXT_SIZE, "{state}: too small ({size}): {text}");
    }
    // An Incus VM has no address to type, and the rest of the page stays.
    assert!(!texts.iter().any(|(t, _, _)| t == "host or IP"), "{state}: {texts:?}");
    for wanted in ["Remote machines", "Capture cards", "Save and start", "Skip for now"] {
        assert!(texts.iter().any(|(t, _, _)| t == wanted), "{state}: no {wanted:?}");
    }
}

#[test]
fn the_list_and_its_words_in_every_state() {
    let listed = |picker| Page::listed(picker);
    let picker = IncusPicker::with_lister;
    check(&mut listed(picker(Arc::new(fake_listing))), "filled", &[ROW, "Refresh", "Add"]);
    check(
        &mut listed(picker(Arc::new(fake_listing_no_servers))),
        "no servers",
        &["No Incus servers are set up on this machine."],
    );
    check(&mut listed(picker(Arc::new(fake_listing_no_vms))), "no VMs", &["lab: no virtual machines"]);
    check(
        &mut listed(picker(Arc::new(fake_listing_unreachable))),
        "unreachable",
        &["lab: the server cannot be reached"],
    );
    check(
        &mut listed(picker(Arc::new(fake_listing_damaged))),
        "damaged",
        &["the Incus config file is not valid Incus config"],
    );
}

#[test]
fn a_list_on_its_way_does_not_hold_up_the_page() {
    let (release, gate) = mpsc::channel::<()>();
    let gate = Mutex::new(gate);
    let picker = IncusPicker::with_lister(Arc::new(move || {
        let _ = gate.lock().map(|gate| gate.recv_timeout(Duration::from_secs(10)));
        fake_listing()
    }));
    let mut page = Page::new(picker, Vec2::new(1920.0, 1080.0));
    page.screen.set_remote_kind(WelcomeRemoteKind::Incus);
    check(&mut page, "loading", &["Asking the Incus servers…"]);
    let _ = release.send(());
}

#[test]
fn a_kind_with_an_address_keeps_its_boxes() {
    let mut page = Page::new(IncusPicker::with_lister(Arc::new(fake_listing)), Vec2::new(1920.0, 1080.0));
    assert!(page.find("host or IP").is_some());
    assert!(page.find(ROW).is_none());
    assert!(!page.screen.incus_picker.is_loading(), "nothing is asked before Incus is chosen");
}

#[test]
fn a_vm_is_picked_added_and_removed_with_the_mouse() {
    let mut page = Page::listed(IncusPicker::with_lister(Arc::new(fake_listing)));
    page.click("Add");
    assert!(page.screen.remotes.is_empty(), "nothing is highlighted yet");
    page.click(ROW);
    page.click("Add");
    assert_eq!(page.screen.remotes.len(), 1);
    assert!(page.find("Incus VM app on lab").is_some());
    assert!(page.find("app on lab · stopped · Already added").is_some());
    page.click("Add");
    assert_eq!(page.screen.remotes.len(), 1, "no second copy");
    page.click("Remove");
    assert!(page.screen.remotes.is_empty());
    assert!(page.find(ROW).is_some());
}

/// 800 x 500 pixels on a monitor at 150 %.
#[test]
fn a_small_window_keeps_the_buttons_and_scrolls_to_the_list() {
    let mut page = Page::new(IncusPicker::with_lister(Arc::new(fake_listing)), Vec2::new(533.0, 333.0));
    page.choose_incus();
    let window = egui::Rect::from_min_size(egui::Pos2::ZERO, page.size);
    for button in ["Save and start", "Skip for now"] {
        let rect = page.find(button).unwrap_or_else(|| panic!("no {button:?}"));
        assert!(window.contains_rect(rect), "{button}: {rect:?}");
    }
    assert!(page.find(ROW).is_none(), "the list starts below the fold");
    for _ in 0..20 {
        page.frame(vec![
            egui::Event::PointerMoved(window.center()),
            egui::Event::MouseWheel {
                source: egui::MouseWheelSource::Unknown,
                unit: egui::MouseWheelUnit::Point,
                delta: Vec2::new(0.0, -100.0),
                phase: egui::TouchPhase::Move,
                modifiers: egui::Modifiers::NONE,
            },
        ]);
    }
    assert!(page.find(ROW).is_some(), "{:?}", page.texts());
}

#[test]
fn refresh_asks_the_servers_again() {
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&calls);
    let mut page = Page::listed(IncusPicker::with_lister(Arc::new(move || {
        counted.fetch_add(1, Ordering::SeqCst);
        fake_listing()
    })));
    // The first "Refresh" on the page belongs to the capture cards.
    let pos = page
        .texts()
        .into_iter()
        .filter(|(t, _, _)| t == "Refresh")
        .map(|(_, rect, _)| rect.center())
        .max_by(|a, b| a.y.total_cmp(&b.y))
        .expect("the list's Refresh");
    page.click_at(pos);
    let end = Instant::now() + Duration::from_secs(5);
    while calls.load(Ordering::SeqCst) < 2 {
        assert!(Instant::now() < end, "Refresh did not ask again");
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn a_list_that_arrives_after_closing_is_dropped() {
    let (release, gate) = mpsc::channel::<()>();
    let (done, finished) = mpsc::channel::<()>();
    let gate = Mutex::new((gate, done));
    let picker = IncusPicker::with_lister(Arc::new(move || {
        if let Ok(gate) = gate.lock() {
            let _ = gate.0.recv_timeout(Duration::from_secs(10));
            let _ = gate.1.send(());
        }
        fake_listing()
    }));
    let mut page = Page::new(picker, Vec2::new(1920.0, 1080.0));
    page.screen.set_remote_kind(WelcomeRemoteKind::Incus);
    page.screen.close();
    release.send(()).expect("release");
    finished.recv_timeout(Duration::from_secs(5)).expect("the worker");
    // The reply is sent just after the lister returns.
    std::thread::sleep(Duration::from_millis(50));
    assert!(!page.screen.poll());
    assert!(page.screen.incus_picker.rows().is_empty());
    assert!(!page.screen.incus_picker.is_loading());
}

#[test]
fn the_row_of_a_vm_names_a_project_that_is_not_the_default() {
    let remote = WelcomeRemote {
        kind: WelcomeRemoteKind::Incus,
        host: "app".to_string(),
        port: 0,
        incus: Some(pouncelot_config::SpiceIncusConfig {
            remote: "lab".to_string(),
            project: "staging".to_string(),
            instance: "app".to_string(),
        }),
    };
    assert_eq!(remote_row_text(&remote), "Incus VM app (staging) on lab");
}
