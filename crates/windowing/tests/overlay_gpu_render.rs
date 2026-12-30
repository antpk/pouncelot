//! GPU render check for the egui overlay: paints the real `Overlay` and its
//! drop-down lists through egui-wgpu into an offscreen texture and verifies
//! text pixels appear.
//!
//! Skips (passes) when no wgpu adapter is available. Set
//! `OVERLAY_SNAPSHOT_DIR=/path/to/dir` to also write `top-bar.png`,
//! `feeds-list.png` and `apps-list.png` (1920x1080) for visual review, and
//! `OVERLAY_SNAPSHOT_PNG=/path/out.png` for the small combined overlay check.

use std::collections::HashSet;
use std::time::Duration;
use windowing::feed_menu::{self, Availability, FeedInfo, FeedKind, ListKind, ListMenu, ListSection};
use windowing::{AppMenuItem, AppMenuState, NetworkFeedStatus, Overlay};

#[path = "support/draw.rs"]
mod support;
use support::{gpu, write_png, Shot, BG};

const W: u32 = 1280;
const H: u32 = 720;

/// Renders `overlay` on a solid background and returns tightly packed RGBA rows.
fn render(device: &wgpu::Device, queue: &wgpu::Queue, overlay: &Overlay) -> Vec<u8> {
    render_scene(device, queue, overlay, None, W, H)
}

/// Renders `overlay`, plus the given open list if any, at `w`×`h`. `w` must
/// keep rows 256-byte aligned for the texture readback.
fn render_scene(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    overlay: &Overlay,
    list: Option<(ListKind, &[ListSection])>,
    w: u32,
    h: u32,
) -> Vec<u8> {
    render_scene_with(device, queue, overlay, list, w, h, &mut |_| {})
}

/// Like [`render_scene`], with `extra` run inside every egui pass (for the
/// settings panel). An `extra` that draws Areas gets three passes.
fn render_scene_with(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    overlay: &Overlay,
    list: Option<(ListKind, &[ListSection])>,
    w: u32,
    h: u32,
    extra: &mut dyn FnMut(&egui::Context),
) -> Vec<u8> {
    render_scene_clicking(device, queue, overlay, list, w, h, None, extra)
}

/// [`render_scene_with`], with a left click at `click` once the layout is
/// known; the picture is the one after it.
#[allow(clippy::too_many_arguments)]
fn render_scene_clicking(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    overlay: &Overlay,
    list: Option<(ListKind, &[ListSection])>,
    w: u32,
    h: u32,
    click: Option<egui::Pos2>,
    extra: &mut dyn FnMut(&egui::Context),
) -> Vec<u8> {
    let screen_rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(w as f32, h as f32));
    let mut menu = ListMenu::default();
    if let Some((kind, sections)) = list {
        menu.open(kind, sections);
    }
    let clicking = |pass| click.map(|pos| support::click(pos, pass)).unwrap_or_default();
    let shot = Shot {
        size: [w, h],
        passes: if click.is_some() { 8 } else { 3 },
        step: if click.is_some() { 0.2 } else { 1.0 },
        events: &clicking,
        ..Default::default()
    };
    support::draw(device, queue, &shot, &mut |ctx| {
        let _ = overlay.render(ctx);
        overlay.render_active_edges(ctx, screen_rect, &HashSet::new());
        if let Some((_, sections)) = list {
            menu.render(ctx, sections);
        }
        extra(ctx);
    })
}

/// Count near-white pixels (glyph fill) inside a rectangle of a `W`×`H` render.
fn bright_pixels(data: &[u8], x0: u32, y0: u32, x1: u32, y1: u32) -> usize {
    let mut n = 0;
    for y in y0..y1.min(H) {
        for x in x0..x1.min(W) {
            let i = ((y * W + x) * 4) as usize;
            if data[i] > 180 && data[i + 1] > 180 && data[i + 2] > 180 {
                n += 1;
            }
        }
    }
    n
}

#[test]
fn overlay_text_reaches_pixels() {
    let Some((device, queue)) = gpu() else {
        eprintln!("no wgpu adapter — skipping overlay GPU render test");
        return;
    };
    let mut overlay = Overlay::default();
    overlay.update_osd_info("Elgato Cam Link 4K", 1920, 1080, false);
    overlay.set_kvm_connection_status("Connected".to_string());
    overlay.show_osd();
    overlay.show_toggle_indicator(true);
    overlay.flash_feed_id(1);

    let data = render(&device, &queue, &overlay);

    if let Ok(path) = std::env::var("OVERLAY_SNAPSHOT_PNG") {
        write_png(std::path::Path::new(&path), &data, W, H);
    }

    // Top bar (48 px at 720p) must contain glyph pixels, not just a dark strip.
    let bar = bright_pixels(&data, 0, 0, W / 3, 48);
    // Feed flash ("Feed N") in the centre.
    let centre = bright_pixels(&data, W / 2 - 200, H / 2 - 80, W / 2 + 200, H / 2 + 80);
    // Toggle indicator pill top-centre.
    let top = bright_pixels(&data, W / 2 - 200, 48, W / 2 + 200, 120);
    assert!(bar > 50, "top bar has no visible text pixels ({bar})");
    assert!(centre > 50, "feed flash has no visible text pixels ({centre})");
    assert!(top > 30, "KVM toggle pill has no visible text pixels ({top})");
}

/// Story 5.1: the network status pill renders for every state. The pill text
/// is coloured (not near-white), so instead of glyph counting we verify each
/// state changes the bottom-left region relative to the `None` baseline —
/// any visible change proves the pill was painted.
#[test]
fn network_status_pill_reaches_pixels() {
    let Some((device, queue)) = gpu() else {
        eprintln!("no wgpu adapter — skipping network status GPU render test");
        return;
    };

    // Bottom-left region where the status pill is drawn.
    let bottom_left = |data: &[u8]| -> Vec<u8> {
        let y0 = (H - 80) * W * 4;
        data[y0 as usize..].to_vec()
    };

    let base_overlay = Overlay::default();
    let base = bottom_left(&render(&device, &queue, &base_overlay));

    let states = [
        NetworkFeedStatus::Connecting,
        NetworkFeedStatus::NotPaired { host: "10.0.0.9".to_string() },
        NetworkFeedStatus::HostUnreachable,
        NetworkFeedStatus::Reconnecting { attempt: 2, retry_in_secs: 2 },
    ];
    for status in states {
        let mut overlay = Overlay::default();
        overlay.set_network_status(Some(status.clone()));
        // The pill fades and slides in over 200 ms; render the settled
        // entrance so the pixel diff is not measured mid-animation.
        overlay.backdate_network_animations(Duration::from_secs(1));
        let data = render(&device, &queue, &overlay);
        let now = bottom_left(&data);
        assert_ne!(now, base, "network status {status:?} produced no visible change");
    }
}

/// Story 5.5: the top bar, the feeds list and the apps list at 1080p. Writes
/// the three PNGs for visual review when `OVERLAY_SNAPSHOT_DIR` is set.
#[test]
fn top_bar_and_lists_reach_pixels() {
    let Some((device, queue)) = gpu() else {
        eprintln!("no wgpu adapter — skipping top bar GPU render test");
        return;
    };
    const W2: u32 = 1920;
    const H2: u32 = 1080;

    let mut overlay = Overlay::default();
    overlay.set_feed("my-server", Some("HEVC"));
    overlay.update_osd_info("my-server", 1920, 1080, true);
    overlay.set_app_info(true, Some("Steam Big Picture"));
    overlay.set_kvm_connection_status("Connected".to_string());
    overlay.set_bar_pinned(true);

    let card = |name: &str| FeedInfo { name: name.to_string(), kind: FeedKind::Capture };
    let feeds = [
        card("Proxmox"),
        card("TrueNAS"),
        card("Mac mini"),
        card("Spare card"),
        FeedInfo {
            name: "my-server".to_string(),
            kind: FeedKind::Network { address: Some(("unused".to_string(), 47989)), codec: None },
        },
    ];
    let status = [
        Availability::Up,
        Availability::Up,
        Availability::Up,
        Availability::Down,
        Availability::Unknown,
    ];
    // Ticket 10: "Spare card" is held by another Pouncelot copy — the row
    // shows the grey dot and the "in another window" suffix.
    let claimed = [false, false, false, true, false];
    let feed_rows = feed_menu::feed_sections(&feeds, &status, &claimed, 4, Some(Availability::Up));

    let mut apps = AppMenuState::default();
    let items = ["Desktop", "Steam Big Picture", "Heroic Games Launcher", "RetroArch"]
        .iter()
        .enumerate()
        .map(|(i, title)| AppMenuItem { app_id: i as u32, title: title.to_string() })
        .collect();
    apps.set_list(true, items, Some("Steam Big Picture".to_string()));
    let app_rows = feed_menu::app_sections(&apps);

    let bar = render_scene(&device, &queue, &overlay, None, W2, H2);
    let feeds_open = render_scene(&device, &queue, &overlay, Some((ListKind::Feeds, &feed_rows)), W2, H2);
    let apps_open = render_scene(&device, &queue, &overlay, Some((ListKind::Apps, &app_rows)), W2, H2);

    if let Ok(dir) = std::env::var("OVERLAY_SNAPSHOT_DIR") {
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).expect("create snapshot dir");
        write_png(&dir.join("top-bar.png"), &bar, W2, H2);
        write_png(&dir.join("feeds-list.png"), &feeds_open, W2, H2);
        write_png(&dir.join("apps-list.png"), &apps_open, W2, H2);
    }

    let bright = |data: &[u8], x0: u32, y0: u32, x1: u32, y1: u32| {
        let mut n = 0;
        for y in y0..y1 {
            for x in x0..x1 {
                let i = ((y * W2 + x) * 4) as usize;
                if data[i] > 180 && data[i + 1] > 180 && data[i + 2] > 180 {
                    n += 1;
                }
            }
        }
        n
    };
    assert!(bright(&bar, 0, 0, 500, 64) > 100, "feed name is not drawn in the bar");
    assert!(bright(&bar, W2 - 300, 0, W2, 64) > 50, "apps button is not drawn in the bar");
    assert_eq!(bright(&bar, 0, 80, W2, 500), 0, "nothing is drawn under the bar with no list open");
    assert!(bright(&feeds_open, 0, 80, 580, 500) > 200, "feeds list is not drawn under the left end");
    assert_eq!(bright(&feeds_open, 700, 80, W2, 500), 0, "feeds list must stay at the left end");
    // Ticket 11: the "open in new window" button is drawn at the right edge
    // of eligible source rows. Row 0 (Proxmox, not active, not claimed) has
    // one at x 518..554; the active row (my-server, row 4) must not. The
    // feeds panel's title row pushes row 0 down to y 152..200.
    assert!(
        bright(&feeds_open, 518, 152, 554, 200) > 10,
        "new-window button is not drawn on the first feed row"
    );
    // Row 4 (active my-server, under the Network header) spans y 392..440:
    // its button zone stays empty.
    assert_eq!(
        bright(&feeds_open, 518, 392, 554, 440),
        0,
        "the active feed row must not offer a new window"
    );
    assert!(bright(&apps_open, W2 - 500, 80, W2, 400) > 200, "apps list is not drawn under the right end");
    assert_eq!(bright(&apps_open, 0, 80, 1300, 400), 0, "apps list must stay at the right end");
}

/// Task E: the auto-control toggle button in the sources list. Writes
/// `auto-control-off.png`, `auto-control-on.png` and
/// `auto-control-narrow.png` for visual review when `OVERLAY_SNAPSHOT_DIR`
/// is set. The "on" state is a filled accent block, so it shows up as cyan
/// pixels where the "off" state (an outline) has none.
#[test]
fn auto_control_button_reaches_pixels() {
    let Some((device, queue)) = gpu() else {
        eprintln!("no wgpu adapter — skipping auto-control button GPU render test");
        return;
    };
    const W2: u32 = 1920;
    const H2: u32 = 1080;
    // The narrow window: 448 keeps the texture readback 256-byte aligned
    // and the panel at its minimum readable width.
    const WN: u32 = 448;

    let mut overlay = Overlay::default();
    overlay.set_bar_pinned(true);

    let card = |name: &str| FeedInfo { name: name.to_string(), kind: FeedKind::Capture };
    let long_name = "A capture card with an extremely long name that keeps going and going";
    let feeds = [card(long_name), card("Short card"), card("Third card")];
    let feeds2 = [card("First card"), card("Second card with a very long name too"), card("Third card")];
    let status = [Availability::Up, Availability::Up, Availability::Up];

    // The button column of a row: the rightmost 36x36 box at the row's
    // right edge (row 0 spans y 152..200; rows are 48 tall with 2 gaps).
    let row_y = |row: usize| (152 + row as u32 * 50, 200 + row as u32 * 50);
    // Panel content x 20..560 at 1080p: the toggle owns x 518..554.
    let btn_x = (518, 554);
    // Feed 3 (row 2) is the active one: the selection stroke (the same
    // cyan as the "on" fill) lands on row 2 only, so the assertions below
    // use rows 0 and 1. Row 2 also shows that the toggle keeps its column
    // on a row without the new-window button.
    let cyan = |data: &[u8], w: u32, x0: u32, y0: u32, x1: u32, y1: u32| {
        let mut n = 0;
        for y in y0..y1 {
            for x in x0..x1 {
                let i = ((y * w + x) * 4) as usize;
                if data[i + 1] > 150 && data[i + 2] > 150 && data[i] < 100 {
                    n += 1;
                }
            }
        }
        n
    };

    // Off everywhere: the outline button draws glyph strokes but no cyan.
    let mut off_rows = feed_menu::feed_sections(&feeds, &status, &[], 2, None);
    for section in &mut off_rows {
        for row in &mut section.rows {
            row.auto_control = Some(false);
        }
    }
    let off = render_scene(&device, &queue, &overlay, Some((ListKind::Feeds, &off_rows)), W2, H2);

    // Mixed: the first row on, the middle one off.
    let mut on_rows = feed_menu::feed_sections(&feeds, &status, &[], 2, None);
    for section in &mut on_rows {
        for row in &mut section.rows {
            row.auto_control = Some(false);
        }
    }
    on_rows[0].rows[0].auto_control = Some(true);
    let on = render_scene(&device, &queue, &overlay, Some((ListKind::Feeds, &on_rows)), W2, H2);

    // Narrow window with the very long name on the active row: the label
    // must be clipped before the buttons, the on/off states must still
    // tell apart. The active row carries the selection stroke, so the
    // narrow assertions below use rows 0 and 2 only (row 1 is the active
    // one, its stroke would read as "on").
    let mut narrow_rows = feed_menu::feed_sections(&feeds2, &status, &[], 1, None);
    for section in &mut narrow_rows {
        for row in &mut section.rows {
            row.auto_control = Some(false);
        }
    }
    narrow_rows[0].rows[0].auto_control = Some(true);
    let narrow = render_scene(&device, &queue, &overlay, Some((ListKind::Feeds, &narrow_rows)), WN, H2);

    if let Ok(dir) = std::env::var("OVERLAY_SNAPSHOT_DIR") {
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).expect("create snapshot dir");
        write_png(&dir.join("auto-control-off.png"), &off, W2, H2);
        write_png(&dir.join("auto-control-on.png"), &on, W2, H2);
        write_png(&dir.join("auto-control-narrow.png"), &narrow, WN, H2);
    }

    // The off state never fills the button column with the accent (rows
    // 0 and 1; row 2 carries the selection stroke, see above).
    for row in 0..2 {
        let (y0, y1) = row_y(row);
        assert_eq!(
            cyan(&off, W2, btn_x.0, y0, btn_x.1, y1),
            0,
            "the off button must not be filled with the accent (row {row})"
        );
    }
    // The on state fills its button column; the off row keeps none.
    let (y0, y1) = row_y(0);
    assert!(
        cyan(&on, W2, btn_x.0, y0, btn_x.1, y1) > 50,
        "the on button is not filled with the accent"
    );
    let (y0, y1) = row_y(1);
    assert_eq!(cyan(&on, W2, btn_x.0, y0, btn_x.1, y1), 0, "the off row must stay unfilled");
    // The narrow panel keeps the list at the left end and still draws the
    // on state; its button column sits at the narrow row's right edge.
    // Narrow panel: content x 20..(WN-20); the toggle owns the last 42.
    let narrow_btn = (WN - 62, WN - 26);
    let (y0, y1) = row_y(0);
    assert!(
        cyan(&narrow, WN, narrow_btn.0 as u32, y0, narrow_btn.1 as u32, y1) > 50,
        "the narrow window must draw the on button"
    );
    assert_eq!(
        cyan(&narrow, WN, narrow_btn.0 as u32, row_y(2).0, narrow_btn.1 as u32, row_y(2).1),
        0,
        "the narrow off row must stay unfilled"
    );
    // Nothing of the list is drawn past its narrow right edge.
    let bright = |data: &[u8], x0: u32, y0: u32, x1: u32, y1: u32| {
        let mut n = 0;
        for y in y0..y1 {
            for x in x0..x1 {
                let i = ((y * WN + x) * 4) as usize;
                if data[i] > 180 && data[i + 1] > 180 && data[i + 2] > 180 {
                    n += 1;
                }
            }
        }
        n
    };
    assert_eq!(bright(&narrow, 436, 80, WN, 500), 0, "the narrow list must stay within its panel");
}

/// While a network feed is not live (switching apps, connecting,
/// reconnecting) the whole picture is dimmed under the status pill. Writes
/// `not-live.png` (dim + spinner settled) and `connecting.png` (Connecting
/// with the activity spinner visible) when `OVERLAY_SNAPSHOT_DIR` is set.
#[test]
fn not_live_network_feed_dims_the_picture() {
    let Some((device, queue)) = gpu() else {
        eprintln!("no wgpu adapter — skipping not-live dim GPU render test");
        return;
    };
    const W2: u32 = 1920;
    const H2: u32 = 1080;
    let centre = |data: &[u8]| {
        let i = (((H2 / 2) * W2 + W2 / 2) * 4) as usize;
        [data[i], data[i + 1], data[i + 2]]
    };

    let mut live = Overlay::default();
    live.set_network_status(Some(NetworkFeedStatus::Streaming));
    let live_px = centre(&render_scene(&device, &queue, &live, None, W2, H2));

    let mut switching = Overlay::default();
    switching.set_picture_shown(true); // the last picture stays behind the pill
    switching.set_network_status(Some(NetworkFeedStatus::Connecting));
    // The dim fades in over 250 ms; render the settled fade so the centre
    // pixel is measured at full dim (and the spinner has completed its
    // entrance) instead of the first, nearly transparent frame.
    switching.backdate_network_animations(Duration::from_secs(1));
    let data = render_scene(&device, &queue, &switching, None, W2, H2);
    let dim_px = centre(&data);
    if let Ok(dir) = std::env::var("OVERLAY_SNAPSHOT_DIR") {
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).expect("create snapshot dir");
        write_png(&dir.join("not-live.png"), &data, W2, H2);
        write_png(&dir.join("connecting.png"), &data, W2, H2);
    }

    assert_eq!(live_px, [BG[0], BG[1], BG[2]], "a live stream must not be dimmed");
    assert!(
        dim_px.iter().zip(live_px.iter()).all(|(d, l)| d < l),
        "Connecting must dim the picture: live {live_px:?}, not live {dim_px:?}"
    );
}

/// T5e: when a capture card is lost the last picture stays on screen but is
/// dimmed until the next picture arrives. Writes `lost-card.png` when
/// `OVERLAY_SNAPSHOT_DIR` is set.
#[test]
fn lost_capture_card_dims_the_picture() {
    let Some((device, queue)) = gpu() else {
        eprintln!("no wgpu adapter — skipping lost-card dim GPU render test");
        return;
    };
    const W2: u32 = 1920;
    const H2: u32 = 1080;
    // A pixel near the top-left corner: clear of the centred capture-problem
    // panel, so it shows the dim over the bare picture.
    let edge = |data: &[u8]| {
        let i = ((100 * W2 + 100) * 4) as usize;
        [data[i], data[i + 1], data[i + 2]]
    };

    let live = Overlay::default();
    let live_px = edge(&render_scene(&device, &queue, &live, None, W2, H2));

    let mut stopped = Overlay::default();
    stopped.set_picture_shown(true); // the card's last picture, frozen
    stopped.set_picture_stopped(true);
    stopped.set_capture_problem(Some("Cam Link 4K is not connected — plug it in, then choose it again".to_string()));
    let data = render_scene(&device, &queue, &stopped, None, W2, H2);
    let dim_px = edge(&data);
    if let Ok(dir) = std::env::var("OVERLAY_SNAPSHOT_DIR") {
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).expect("create snapshot dir");
        write_png(&dir.join("lost-card.png"), &data, W2, H2);
    }

    assert_eq!(live_px, [BG[0], BG[1], BG[2]], "a live picture must not be dimmed");
    assert!(
        dim_px.iter().zip(live_px.iter()).all(|(d, l)| d < l),
        "a lost card must dim the picture: live {live_px:?}, stopped {dim_px:?}"
    );
}

/// Epic 8, story 1: the open settings panel (Display section, with a text
/// field and a checkbox) is drawn centered over the video, and the video
/// stays visible around it. Writes `settings-panel.png` when
/// `OVERLAY_SNAPSHOT_DIR` is set.
#[test]
fn settings_panel_reaches_pixels() {
    let Some((device, queue)) = gpu() else {
        eprintln!("no wgpu adapter — skipping settings panel GPU render test");
        return;
    };
    const W2: u32 = 1920;
    const H2: u32 = 1080;

    let mut overlay = Overlay::default();
    overlay.set_feed("my-server", Some("HEVC"));
    overlay.update_osd_info("my-server", 1920, 1080, true);
    overlay.set_bar_pinned(true);

    let mut config = pouncelot_config::AppConfig::default();
    config.window.screenshot_directory = Some("/home/user/shots".to_string());
    let mut panel = windowing::settings_panel::SettingsPanel::default();
    panel.open(&config, windowing::settings_panel::Section::Display);

    let data = render_scene_with(&device, &queue, &overlay, None, W2, H2, &mut |ctx| {
        let _ = panel.render(ctx);
    });

    if let Ok(dir) = std::env::var("OVERLAY_SNAPSHOT_DIR") {
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).expect("create snapshot dir");
        write_png(&dir.join("settings-panel.png"), &data, W2, H2);
    }

    let px = |x: u32, y: u32| {
        let i = ((y * W2 + x) * 4) as usize;
        [data[i], data[i + 1], data[i + 2]]
    };
    // Panel centre: near-black (video 40,60,90 under ~92% black, then dimmed).
    let centre = px(W2 / 2 + 300, H2 / 2 + 150);
    assert!(centre.iter().all(|&c| c < 25), "panel body should be near black: {centre:?}");
    // Far corner (below the bar): only the dimmed video background.
    let corner = px(20, H2 - 20);
    assert!(corner[2] > 40, "video must stay visible around the panel: {corner:?}");
    // The panel's text and the cyan selection are drawn.
    let mut bright = 0;
    let mut cyan = 0;
    for y in 200..880 {
        for x in 400..1520 {
            let i = ((y * W2 + x) * 4) as usize;
            if data[i] > 180 && data[i + 1] > 180 && data[i + 2] > 180 {
                bright += 1;
            }
            if data[i] < 40 && data[i + 1] > 150 && data[i + 2] > 160 {
                cyan += 1;
            }
        }
    }
    assert!(bright > 300, "panel text is not drawn ({bright})");
    assert!(cyan > 100, "cyan selection outline is not drawn ({cyan})");
}

/// Task 1 (A1): with the settings panel open over a not-live feed, the
/// not-live dim must land under the panel, not on top of it: the panel's
/// text stays as bright as with no status at all. On the old layering the
/// dim covered the panel and its text pixels dropped below the bright
/// threshold, so the two counts differed.
#[test]
fn panel_text_is_not_dimmed_by_a_not_live_status() {
    let Some((device, queue)) = gpu() else {
        eprintln!("no wgpu adapter — skipping dim-under-panel GPU render test");
        return;
    };
    const W2: u32 = 1920;
    const H2: u32 = 1080;

    let base_overlay = || {
        let mut overlay = Overlay::default();
        overlay.set_feed("my-server", Some("HEVC"));
        overlay.update_osd_info("my-server", 1920, 1080, true);
        overlay.set_bar_pinned(true);
        overlay
    };

    let clean_overlay = base_overlay();
    let mut dim_overlay = base_overlay();
    dim_overlay.set_network_status(Some(NetworkFeedStatus::Connecting));
    // Settle the dim fade so it is measured at full strength.
    dim_overlay.backdate_network_animations(Duration::from_secs(1));

    let config = pouncelot_config::AppConfig::default();
    let mut clean_panel = windowing::settings_panel::SettingsPanel::default();
    let mut dim_panel = windowing::settings_panel::SettingsPanel::default();
    clean_panel.open(&config, windowing::settings_panel::Section::Display);
    dim_panel.open(&config, windowing::settings_panel::Section::Display);

    let clean = render_scene_with(&device, &queue, &clean_overlay, None, W2, H2, &mut |ctx| {
        let _ = clean_panel.render(ctx);
    });
    let dimmed = render_scene_with(&device, &queue, &dim_overlay, None, W2, H2, &mut |ctx| {
        let _ = dim_panel.render(ctx);
    });

    // The compared rectangle must contain the panel's text. Counted with
    // this render's own stride: the shared `bright_pixels` helper is
    // hard-wired to the 1280x720 frame.
    let count_bright = |data: &[u8]| -> usize {
        let mut n = 0usize;
        for y in 200..880 {
            for x in 400..1520 {
                let i = ((y * W2 + x) * 4) as usize;
                if data[i] > 180 && data[i + 1] > 180 && data[i + 2] > 180 {
                    n += 1;
                }
            }
        }
        n
    };
    let bright_clean = count_bright(&clean);
    let bright_dimmed = count_bright(&dimmed);
    assert!(
        bright_clean > 300,
        "panel text is not drawn ({bright_clean})"
    );
    // ... and the dim must not change its brightness: the dim paints under
    // the panel, so the counts stay equal. The panel fill is slightly
    // see-through (A1: the background under it may differ by a few levels),
    // so a handful of anti-aliased text-edge pixels straddle the threshold
    // differently; the counts must still match closely. On the old layering
    // the dim covered the panel and the dimmed render lost essentially all
    // of its bright text pixels, far beyond any tolerance.
    let tolerance = (bright_clean / 50).max(16); // ~2% of the text pixels
    assert!(
        bright_clean.abs_diff(bright_dimmed) <= tolerance,
        "the not-live dim changed the panel's brightness: {bright_clean} vs {bright_dimmed}"
    );
}

/// Live apply (ticket 8): the settings panel footer after a save that applied
/// everything ("Applied", no Restart button) and after one that left a
/// restart pending ("Saved · Restart needed for: ..." plus the Restart now
/// button). Writes `settings-footer-applied.png` and
/// `settings-footer-restart.png` when `OVERLAY_SNAPSHOT_DIR` is set.
#[test]
fn settings_footer_states_reach_pixels() {
    let Some((device, queue)) = gpu() else {
        eprintln!("no wgpu adapter — skipping settings footer GPU render test");
        return;
    };
    const W2: u32 = 1920;
    const H2: u32 = 1080;

    let mut overlay = Overlay::default();
    overlay.set_feed("my-server", Some("HEVC"));
    overlay.update_osd_info("my-server", 1920, 1080, true);
    overlay.set_bar_pinned(true);

    let render = |report: windowing::live_apply::ApplyReport| {
        let mut config = pouncelot_config::AppConfig::default();
        config.devices = vec![pouncelot_config::ConfigDevice::with_defaults("Console", "/dev/v4l/by-id/usb-cam-a")];
        let mut panel = windowing::settings_panel::SettingsPanel::default();
        panel.open(&config, windowing::settings_panel::Section::Display);
        panel.working_mut().input.cursor_dot = false;
        panel.mark_edited();
        panel.set_saving();
        panel.on_save_result(Ok(()), report);
        render_scene_with(&device, &queue, &overlay, None, W2, H2, &mut |ctx| {
            let _ = panel.render(ctx);
        })
    };
    let applied = render(windowing::live_apply::ApplyReport {
        applied: vec!["cursor dot".to_string()],
        restart: Vec::new(),
    });
    let restart = render(windowing::live_apply::ApplyReport {
        applied: vec!["hotkeys".to_string()],
        restart: ["window settings", "sources changed", "KVM port of \"Console\"", "pipeline", "audio"]
            .map(String::from)
            .to_vec(),
    });

    if let Ok(dir) = std::env::var("OVERLAY_SNAPSHOT_DIR") {
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).expect("create snapshot dir");
        write_png(&dir.join("settings-footer-applied.png"), &applied, W2, H2);
        write_png(&dir.join("settings-footer-restart.png"), &restart, W2, H2);
    }

    // The filled accent "Restart now" button only exists in the second render.
    let accent = |data: &[u8]| {
        let mut n = 0;
        for y in 200..900u32 {
            for x in 400..1520u32 {
                let i = ((y * W2 + x) * 4) as usize;
                if data[i] < 40 && data[i + 1] > 150 && data[i + 2] > 160 {
                    n += 1;
                }
            }
        }
        n
    };
    assert!(
        accent(&restart) > accent(&applied) + 1500,
        "Restart now button missing: applied={} restart={}",
        accent(&applied),
        accent(&restart)
    );
}

/// The settings panel on the Sources section: a few sources, one disabled,
/// one remote, one present, one with a validation problem. Writes
/// `settings-sources.png` when `OVERLAY_SNAPSHOT_DIR` is set.
#[test]
fn settings_sources_section_reaches_pixels() {
    let Some((device, queue)) = gpu() else {
        eprintln!("no wgpu adapter — skipping settings sources GPU render test");
        return;
    };
    const W2: u32 = 1920;
    const H2: u32 = 1080;

    let mut overlay = Overlay::default();
    overlay.set_feed("Console", Some("HEVC"));
    overlay.update_osd_info("Console", 1920, 1080, true);
    overlay.set_bar_pinned(true);

    let mut config = pouncelot_config::AppConfig::default();
    let mut console = pouncelot_config::ConfigDevice::with_defaults("Console", "/dev/v4l/by-id/usb-cam-a");
    console.enabled = true;
    let mut pc = pouncelot_config::ConfigDevice::with_defaults("Gaming PC (Sunshine)", "");
    pc.gamestream = Some(pouncelot_config::GameStreamConfig::default());
    let mut old = pouncelot_config::ConfigDevice::with_defaults("Old capture card", "/dev/v4l/by-id/usb-cam-b");
    old.enabled = false;
    let laptop = pouncelot_config::ConfigDevice::with_defaults("Laptop HDMI input with a very long name", "/dev/v4l/by-id/usb-cam-c");
    config.devices = vec![console, pc, old, laptop];

    let mut panel = windowing::settings_panel::SettingsPanel::default();
    panel.open(&config, windowing::settings_panel::Section::Sources);
    panel.set_presence(vec![
        ("Console".to_string(), true),
        ("Gaming PC (Sunshine)".to_string(), false),
        ("Laptop HDMI input with a very long name".to_string(), true),
    ]);
    panel.select_source(1);

    let data = render_scene_with(&device, &queue, &overlay, None, W2, H2, &mut |ctx| {
        let _ = panel.render(ctx);
    });

    let dir = std::env::var("OVERLAY_SNAPSHOT_DIR").unwrap_or_else(|_| "/tmp/claude-1000/png".to_string());
    let dir = std::path::PathBuf::from(dir);
    std::fs::create_dir_all(&dir).expect("create snapshot dir");
    write_png(&dir.join("settings-sources.png"), &data, W2, H2);

    // The green presence dots and the cyan selection outline are drawn.
    let mut green = 0;
    let mut cyan = 0;
    for y in 200..880 {
        for x in 400..1520 {
            let i = ((y * W2 + x) * 4) as usize;
            let (r, g, b) = (data[i] as i32, data[i + 1] as i32, data[i + 2] as i32);
            if g > 150 && r < 110 && b < 150 && g - r > 70 {
                green += 1;
            }
            if r < 40 && g > 150 && b > 160 {
                cyan += 1;
            }
        }
    }
    assert!(green > 40, "presence dots are not drawn ({green})");
    assert!(cyan > 100, "selection outline is not drawn ({cyan})");
}

/// The card editor of a capture source with KVM on: the detail pane must
/// reach pixels, and the KVM section's read-only overview must render.
/// Writes `settings-card-editor.png` and `settings-kvm.png` when
/// `OVERLAY_SNAPSHOT_DIR` is set (default `/tmp/claude-1000/png`).
#[test]
fn settings_card_editor_reaches_pixels() {
    let Some((device, queue)) = gpu() else {
        eprintln!("no wgpu adapter — skipping card editor GPU render test");
        return;
    };
    const W2: u32 = 1920;
    const H2: u32 = 1080;

    let mut overlay = Overlay::default();
    overlay.set_feed("Console", Some("HEVC"));
    overlay.update_osd_info("Console", 1920, 1080, true);
    overlay.set_bar_pinned(true);

    let mut config = pouncelot_config::AppConfig::default();
    let mut capture = pouncelot_config::ConfigDevice::with_defaults("Console", "/dev/v4l/by-id/usb-cam-a");
    capture.kvm = Some(pouncelot_config::KvmConfig {
        enabled: true,
        serial_port: Some("/dev/serial/by-id/usb-1a86_USB_Serial-if00-port0".into()),
        ..Default::default()
    });
    let mut remote = pouncelot_config::ConfigDevice::with_defaults("Gaming PC (Sunshine)", "");
    remote.gamestream = Some(pouncelot_config::GameStreamConfig {
        host: "living-room".to_string(),
        ..Default::default()
    });
    config.devices = vec![capture, remote];

    let dir = std::env::var("OVERLAY_SNAPSHOT_DIR").unwrap_or_else(|_| "/tmp/claude-1000/png".to_string());
    let dir = std::path::PathBuf::from(dir);
    std::fs::create_dir_all(&dir).expect("create snapshot dir");

    // The selected capture source shows its card editor + KVM block.
    let mut panel = windowing::settings_panel::SettingsPanel::default();
    panel.open(&config, windowing::settings_panel::Section::Sources);
    panel.select_source(0);
    let data = render_scene_with(&device, &queue, &overlay, None, W2, H2, &mut |ctx| {
        let _ = panel.render(ctx);
    });
    write_png(&dir.join("settings-card-editor.png"), &data, W2, H2);

    // Bright text pixels in the detail area: the card editor's labels, field
    // values and KVM block (the region right of the source list).
    let mut bright = 0;
    for y in 200..950 {
        for x in 400..1520 {
            let i = ((y * W2 + x) * 4) as usize;
            if data[i] > 180 && data[i + 1] > 180 && data[i + 2] > 180 {
                bright += 1;
            }
        }
    }
    assert!(bright > 300, "card editor text is not drawn ({bright})");

    // The KVM section: the read-only overview table.
    let mut kvm_panel = windowing::settings_panel::SettingsPanel::default();
    kvm_panel.open(&config, windowing::settings_panel::Section::Kvm);
    let kvm_data = render_scene_with(&device, &queue, &overlay, None, W2, H2, &mut |ctx| {
        let _ = kvm_panel.render(ctx);
    });
    write_png(&dir.join("settings-kvm.png"), &kvm_data, W2, H2);

    // From the page's left edge: off Linux the table is only its two narrow
    // columns.
    let mut bright = 0;
    for y in 200..880 {
        for x in 560..1520 {
            let i = ((y * W2 + x) * 4) as usize;
            if kvm_data[i] > 180 && kvm_data[i + 1] > 180 && kvm_data[i + 2] > 180 {
                bright += 1;
            }
        }
    }
    assert!(bright > 300, "KVM overview text is not drawn ({bright})");
}

/// A scriptable GameStream backend for the Remote PC editor snapshots: no
/// network, `pair` blocks until the test drops `hold`.
#[derive(Debug)]
struct SnapshotBackend {
    probe: gamestream_client::HostProbe,
    hold: std::sync::Mutex<Option<std::sync::mpsc::Receiver<()>>>,
}

impl windowing::remote_editor::RemoteBackend for SnapshotBackend {
    fn probe(&self, _host: &str, _port: u16) -> gamestream_client::HostProbe {
        self.probe.clone()
    }
    fn generate_pin(&self) -> Result<String, String> {
        Ok("4821".to_string())
    }
    fn already_paired(&self, _host: &str, _port: u16) -> bool {
        false
    }
    fn pair(
        &self,
        _host: &str,
        _port: u16,
        _pin: &str,
        progress: &mut dyn FnMut(&str),
    ) -> Result<gamestream_client::PairOutcome, String> {
        progress("Waiting for the PIN to be entered on the host");
        let hold = self.hold.lock().ok().and_then(|mut h| h.take());
        if let Some(rx) = hold {
            let _ = rx.recv();
        }
        Err("pairing was abandoned".to_string())
    }
    fn unpair(&self, _host: &str) -> Result<bool, String> {
        Ok(true)
    }
}

/// Count pixels in the detail area that are bright (text) and cyan (accent).
fn detail_pixels(data: &[u8], w: u32) -> (usize, usize) {
    let (mut bright, mut cyan) = (0, 0);
    for y in 200..950 {
        for x in 400..1520 {
            let i = ((y * w + x) * 4) as usize;
            let (r, g, b) = (data[i], data[i + 1], data[i + 2]);
            if r > 180 && g > 180 && b > 180 {
                bright += 1;
            }
            if r < 60 && g > 150 && b > 160 {
                cyan += 1;
            }
        }
    }
    (bright, cyan)
}

/// The Remote PC editor of a GameStream source: paired with the host's app
/// list (dropdown + F3 checklist), the PIN screen while pairing, and the
/// offline free-text fallback. Writes `settings-remote-paired.png`,
/// `settings-remote-pin.png` and `settings-remote-offline.png` when
/// `OVERLAY_SNAPSHOT_DIR` is set (default `/tmp/claude-1000/png`).
#[test]
fn settings_remote_editor_reaches_pixels() {
    use windowing::remote_editor::{PairState, StatusPill};
    let Some((device, queue)) = gpu() else {
        eprintln!("no wgpu adapter — skipping remote editor GPU render test");
        return;
    };
    const W2: u32 = 1920;
    const H2: u32 = 1080;

    let mut overlay = Overlay::default();
    overlay.set_feed("Gaming PC", Some("HEVC"));
    overlay.update_osd_info("Gaming PC", 1920, 1080, true);
    overlay.set_bar_pinned(true);

    let mut config = pouncelot_config::AppConfig::default();
    let capture = pouncelot_config::ConfigDevice::with_defaults("Console", "/dev/v4l/by-id/usb-cam-a");
    let mut remote = pouncelot_config::ConfigDevice::with_defaults("Gaming PC (Sunshine)", "");
    remote.gamestream = Some(pouncelot_config::GameStreamConfig {
        host: "living-room".to_string(),
        app: "Steam Big Picture".to_string(),
        apps: vec!["Steam Big Picture".to_string(), "Desktop".to_string()],
        ..Default::default()
    });
    remote.kvm = Some(pouncelot_config::KvmConfig { enabled: true, ..Default::default() });
    config.devices = vec![capture, remote];

    let dir = std::env::var("OVERLAY_SNAPSHOT_DIR").unwrap_or_else(|_| "/tmp/claude-1000/png".to_string());
    let dir = std::path::PathBuf::from(dir);
    std::fs::create_dir_all(&dir).expect("create snapshot dir");

    let panel_for = |probe: gamestream_client::HostProbe| {
        let (release, hold) = std::sync::mpsc::channel::<()>();
        let mut panel = windowing::settings_panel::SettingsPanel::default();
        panel.set_remote_backend(std::sync::Arc::new(SnapshotBackend {
            probe,
            hold: std::sync::Mutex::new(Some(hold)),
        }));
        panel.open(&config, windowing::settings_panel::Section::Sources);
        panel.select_source(1);
        // The first frame binds the editor to the source and starts the check.
        let _ = render_scene_with(&device, &queue, &overlay, None, W2, H2, &mut |ctx| {
            let _ = panel.render(ctx);
        });
        (panel, release)
    };
    let settle = |panel: &mut windowing::settings_panel::SettingsPanel, done: &dyn Fn(&windowing::remote_editor::RemoteEditor) -> bool| {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            panel.remote_mut().poll();
            if done(panel.remote_mut()) {
                return;
            }
            assert!(std::time::Instant::now() < deadline, "worker did not report in time");
            std::thread::sleep(Duration::from_millis(5));
        }
    };

    // Paired, with the host's app list.
    let apps = ["Desktop", "Steam Big Picture", "Playnite", "RetroArch"];
    let (mut panel, _release) = panel_for(gamestream_client::HostProbe {
        status: gamestream_client::HostStatus::Paired,
        apps: apps.iter().map(|a| a.to_string()).collect(),
    });
    settle(&mut panel, &|e| *e.status() == StatusPill::Paired);
    let data = render_scene_with(&device, &queue, &overlay, None, W2, H2, &mut |ctx| {
        let _ = panel.render(ctx);
    });
    write_png(&dir.join("settings-remote-paired.png"), &data, W2, H2);
    let (bright, _) = detail_pixels(&data, W2);
    assert!(bright > 300, "remote editor text is not drawn ({bright})");

    // The PIN screen while pairing is in flight.
    let (mut panel, release) = panel_for(gamestream_client::HostProbe {
        status: gamestream_client::HostStatus::NotPaired,
        apps: Vec::new(),
    });
    settle(&mut panel, &|e| *e.status() == StatusPill::NotPaired);
    panel.remote_mut().start_pair("living-room", 47989);
    settle(&mut panel, &|e| {
        matches!(e.pair_state(), PairState::AwaitingPin { progress: Some(_), .. })
    });
    let data = render_scene_with(&device, &queue, &overlay, None, W2, H2, &mut |ctx| {
        let _ = panel.render(ctx);
    });
    write_png(&dir.join("settings-remote-pin.png"), &data, W2, H2);
    let (bright, cyan) = detail_pixels(&data, W2);
    assert!(bright > 300, "pairing text is not drawn ({bright})");
    assert!(cyan > 500, "the large PIN is not drawn ({cyan})");
    drop(release);

    // Offline: free-text fallback.
    let (mut panel, _release) = panel_for(gamestream_client::HostProbe {
        status: gamestream_client::HostStatus::Unreachable("connection refused (os error 111)".to_string()),
        apps: Vec::new(),
    });
    settle(&mut panel, &|e| matches!(e.status(), StatusPill::Unreachable(_)));
    let data = render_scene_with(&device, &queue, &overlay, None, W2, H2, &mut |ctx| {
        let _ = panel.render(ctx);
    });
    write_png(&dir.join("settings-remote-offline.png"), &data, W2, H2);
    let (bright, _) = detail_pixels(&data, W2);
    assert!(bright > 300, "offline remote editor text is not drawn ({bright})");
}

/// Render the settings panel on `section` and return the pixels; writes
/// `<name>.png` when `OVERLAY_SNAPSHOT_DIR` is set.
fn settings_section_snapshot(
    config: &pouncelot_config::AppConfig,
    section: windowing::settings_panel::Section,
    arm: Option<windowing::settings_sections::Binding>,
    name: &str,
) -> Option<Vec<u8>> {
    let (device, queue) = gpu()?;
    const W2: u32 = 1920;
    const H2: u32 = 1080;
    let mut overlay = Overlay::default();
    overlay.set_feed("my-server", Some("HEVC"));
    overlay.update_osd_info("my-server", 1920, 1080, true);
    overlay.set_bar_pinned(true);
    let mut panel = windowing::settings_panel::SettingsPanel::default();
    panel.open(config, section);
    if let Some(binding) = arm {
        panel.arm_capture(binding);
    }
    let data = render_scene_with(&device, &queue, &overlay, None, W2, H2, &mut |ctx| {
        let _ = panel.render(ctx);
    });
    if let Ok(dir) = std::env::var("OVERLAY_SNAPSHOT_DIR") {
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).expect("create snapshot dir");
        write_png(&dir.join(name), &data, W2, H2);
    }
    // Panel text must be drawn on a near-black body (content column).
    let mut bright = 0;
    for y in 160..880 {
        for x in 550..1640 {
            let i = ((y * W2 + x) * 4) as usize;
            if data[i] > 180 && data[i + 1] > 180 && data[i + 2] > 180 {
                bright += 1;
            }
        }
    }
    assert!(bright > 300, "{name}: section text is not drawn ({bright})");
    // An empty spot inside the panel, right of the footer buttons.
    let i = (((H2 / 2 + 370) * W2 + W2 / 2 + 600) * 4) as usize;
    assert!(data[i] < 40 && data[i + 1] < 40, "{name}: panel body should be dark");
    Some(data)
}

/// Input & hotkeys with one capture field waiting. Writes `settings-input.png`.
#[test]
fn settings_input_section_reaches_pixels() {
    let mut config = pouncelot_config::AppConfig::default();
    config.input.settings_key = "F2".to_string(); // shows the conflict error
    let Some(data) = settings_section_snapshot(
        &config,
        windowing::settings_panel::Section::InputHotkeys,
        Some(windowing::settings_sections::Binding::AppMenu),
        "settings-input.png",
    ) else {
        eprintln!("no wgpu adapter — skipping settings input GPU render test");
        return;
    };
    // The waiting field has a cyan outline and the conflict is red.
    let (mut cyan, mut red) = (0, 0);
    for y in 200..880 {
        for x in 700..1520 {
            let i = ((y * 1920 + x) * 4) as usize;
            if data[i] < 40 && data[i + 1] > 150 && data[i + 2] > 160 {
                cyan += 1;
            }
            if data[i] > 200 && data[i + 1] < 120 && data[i + 2] < 120 {
                red += 1;
            }
        }
    }
    assert!(cyan > 50, "capture field outline missing ({cyan})");
    assert!(red > 20, "conflict error missing ({red})");
}

/// The opened "Start / stop control" list. Writes `settings-list-open.png`.
/// Its rows must be as large as the form: egui draws an opened list with its
/// own small default style unless told otherwise.
#[test]
fn settings_open_list_uses_the_form_text_size() {
    let Some((device, queue)) = gpu() else {
        eprintln!("no wgpu adapter — skipping open list GPU render test");
        return;
    };
    let config = pouncelot_config::AppConfig::default();
    let mut panel = windowing::settings_panel::SettingsPanel::default();
    panel.open(&config, windowing::settings_panel::Section::InputHotkeys);
    let overlay = Overlay::default();
    let data = render_scene_clicking(&device, &queue, &overlay, None, 1920, 1080, Some(egui::pos2(925.0, 504.0)), &mut |ctx| {
        let _ = panel.render(ctx);
    });
    if let Ok(dir) = std::env::var("OVERLAY_SNAPSHOT_DIR") {
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).expect("create snapshot dir");
        write_png(&dir.join("settings-list-open.png"), &data, 1920, 1080);
    }
    // The chosen row is blue; with egui's own style it is about 18 px high.
    let row = (520..700)
        .filter(|y| {
            let i = ((y * 1920 + 1092) * 4) as usize;
            data[i] < 40 && data[i + 1] > 60 && data[i + 2] > 100
        })
        .count();
    assert!((28..=40).contains(&row), "opened list row is {row} px high");
}

/// Advanced section. Writes `settings-advanced.png`.
#[test]
fn settings_advanced_section_reaches_pixels() {
    let config = pouncelot_config::AppConfig::default();
    if settings_section_snapshot(
        &config,
        windowing::settings_panel::Section::Advanced,
        None,
        "settings-advanced.png",
    )
    .is_none()
    {
        eprintln!("no wgpu adapter — skipping settings advanced GPU render test");
    }

}

/// First-run welcome screen with two detected cards (one unplugged) and one
/// remote PC. Writes `welcome.png` when `OVERLAY_SNAPSHOT_DIR` is set.
#[test]
fn welcome_screen_reaches_pixels() {
    let Some((device, queue)) = gpu() else {
        eprintln!("no wgpu adapter — skipping welcome screen GPU render test");
        return;
    };
    const W2: u32 = 1920;
    const H2: u32 = 1080;

    let overlay = Overlay::default();
    let mut welcome = windowing::welcome::WelcomeScreen::default();
    welcome.open();
    welcome.rows = vec![
        windowing::welcome::WelcomeRow {
            by_id: "/dev/v4l/by-id/usb-MACROSILICON_USB3.0_Video-video-index0".to_string(),
            display_name: "MACROSILICON USB3.0 Video".to_string(),
            connected: true,
            ticked: true,
            name: "MACROSILICON USB3.0 Video".to_string(),
        },
        windowing::welcome::WelcomeRow {
            by_id: "/dev/v4l/by-id/usb-Elgato_Cam_Link_4K-video-index0".to_string(),
            display_name: "Elgato Cam Link 4K".to_string(),
            connected: false,
            ticked: false,
            name: "Elgato Cam Link 4K".to_string(),
        },
    ];
    welcome.remotes = vec![windowing::welcome::WelcomeRemote { kind: windowing::welcome::WelcomeRemoteKind::GameStream, host: "192.168.1.20".to_string(), port: 47989, incus: None }];

    let data = render_scene_with(&device, &queue, &overlay, None, W2, H2, &mut |ctx| {
        let _ = welcome.render(ctx);
    });

    if let Ok(dir) = std::env::var("OVERLAY_SNAPSHOT_DIR") {
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).expect("create snapshot dir");
        write_png(&dir.join("welcome.png"), &data, W2, H2);
    }

    let mut bright = 0;
    for y in 240..840 {
        for x in 520..1400 {
            let i = ((y * W2 + x) * 4) as usize;
            if data[i] > 180 && data[i + 1] > 180 && data[i + 2] > 180 {
                bright += 1;
            }
        }
    }
    assert!(bright > 300, "welcome text is not drawn ({bright})");

    // The app icon's teal (0D9488) must reach the screen: it sits at the
    // top-left of the panel, inside the region scanned above.
    let mut teal = 0;
    for y in 240..840 {
        for x in 520..1400 {
            let i = ((y * W2 + x) * 4) as usize;
            if (data[i] as i32 - 13).abs() <= 12
                && (data[i + 1] as i32 - 148).abs() <= 12
                && (data[i + 2] as i32 - 136).abs() <= 12
            {
                teal += 1;
            }
        }
    }
    assert!(teal > 300, "welcome icon is not drawn ({teal})");
}

/// Acceptance / plan A1: the settings panel over a settled failed feed. The
/// failed feed dims the picture, but the panel and its text must stay bright
/// (the dim lands under the panel, not on it). Writes
/// `settings-over-failed.png` when `OVERLAY_SNAPSHOT_DIR` is set.
#[test]
fn settings_panel_over_a_failed_feed() {
    let Some((device, queue)) = gpu() else {
        eprintln!("no wgpu adapter — skipping failed-feed panel GPU render test");
        return;
    };
    const W2: u32 = 1920;
    const H2: u32 = 1080;

    let mut overlay = Overlay::default();
    overlay.set_feed("Gaming PC (VNC)", Some("HEVC"));
    overlay.update_osd_info("Gaming PC (VNC)", 1920, 1080, true);
    overlay.set_bar_pinned(true);
    overlay.set_modal_open(true); // as the window says while the panel is up
    overlay.set_network_status(Some(NetworkFeedStatus::StreamFailed {
        reason: "the host's screen size is not supported".to_string(),
    }));
    // Settle the dim fade so the picture is measured at full strength.
    overlay.backdate_network_animations(Duration::from_secs(1));

    let mut config = pouncelot_config::AppConfig::default();
    let mut pc = pouncelot_config::ConfigDevice::with_defaults("Gaming PC (VNC)", "");
    pc.vnc = Some(pouncelot_config::VncConfig::default());
    config.devices = vec![pc];
    let mut panel = windowing::settings_panel::SettingsPanel::default();
    panel.open(&config, windowing::settings_panel::Section::Sources);
    panel.select_source(0);

    let data = render_scene_with(&device, &queue, &overlay, None, W2, H2, &mut |ctx| {
        let _ = panel.render(ctx);
    });

    if let Ok(dir) = std::env::var("OVERLAY_SNAPSHOT_DIR") {
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).expect("create snapshot dir");
        write_png(&dir.join("settings-over-failed.png"), &data, W2, H2);
    }

    // The panel is drawn above the dim: its text stays bright (plan A1).
    let mut bright = 0;
    for y in 200..880 {
        for x in 400..1520 {
            let i = ((y * W2 + x) * 4) as usize;
            if data[i] > 180 && data[i + 1] > 180 && data[i + 2] > 180 {
                bright += 1;
            }
        }
    }
    assert!(bright > 300, "panel text is not drawn over the failed feed ({bright})");
}

/// Plan E1/E2: the centred password request while a feed waits for a
/// password. Writes `password-needed.png` when `OVERLAY_SNAPSHOT_DIR` is set.
#[test]
fn password_request_is_centred() {
    let Some((device, queue)) = gpu() else {
        eprintln!("no wgpu adapter — skipping password request GPU render test");
        return;
    };
    const W2: u32 = 1920;
    const H2: u32 = 1080;

    let mut overlay = Overlay::default();
    overlay.set_feed("Gaming PC (VNC)", Some("HEVC"));
    overlay.update_osd_info("Gaming PC (VNC)", 1920, 1080, true);
    overlay.set_bar_pinned(true);
    overlay.set_network_status(Some(NetworkFeedStatus::PasswordNeeded));
    overlay.backdate_network_animations(Duration::from_secs(1));

    let data = render_scene(&device, &queue, &overlay, None, W2, H2);

    if let Ok(dir) = std::env::var("OVERLAY_SNAPSHOT_DIR") {
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).expect("create snapshot dir");
        write_png(&dir.join("password-needed.png"), &data, W2, H2);
    }

    // The centred request's text reaches pixels around the screen centre.
    let mut bright = 0;
    for y in 480..600 {
        for x in 500..1420 {
            let i = ((y * W2 + x) * 4) as usize;
            if data[i] > 180 && data[i + 1] > 180 && data[i + 2] > 180 {
                bright += 1;
            }
        }
    }
    assert!(bright > 100, "the centred password request is not drawn ({bright})");
}

/// Plan C1-C3: the welcome page with VNC chosen in the add-remote row and one
/// VNC remote added. Writes `welcome-vnc.png` when `OVERLAY_SNAPSHOT_DIR` is
/// set.
#[test]
fn welcome_page_with_vnc() {
    let Some((device, queue)) = gpu() else {
        eprintln!("no wgpu adapter — skipping welcome VNC GPU render test");
        return;
    };
    const W2: u32 = 1920;
    const H2: u32 = 1080;

    let overlay = Overlay::default();
    let mut welcome = windowing::welcome::WelcomeScreen::default();
    welcome.open();
    welcome.rows = vec![windowing::welcome::WelcomeRow {
        by_id: "/dev/v4l/by-id/usb-MACROSILICON_USB3.0_Video-video-index0".to_string(),
        display_name: "MACROSILICON USB3.0 Video".to_string(),
        connected: true,
        ticked: true,
        name: "MACROSILICON USB3.0 Video".to_string(),
    }];
    welcome.set_remote_kind(windowing::welcome::WelcomeRemoteKind::Vnc);
    welcome.remotes = vec![windowing::welcome::WelcomeRemote {
        kind: windowing::welcome::WelcomeRemoteKind::Vnc,
        host: "192.168.1.50".to_string(),
        port: 5900,
        incus: None,
    }];

    let data = render_scene_with(&device, &queue, &overlay, None, W2, H2, &mut |ctx| {
        let _ = welcome.render(ctx);
    });

    if let Ok(dir) = std::env::var("OVERLAY_SNAPSHOT_DIR") {
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).expect("create snapshot dir");
        write_png(&dir.join("welcome-vnc.png"), &data, W2, H2);
    }

    let mut bright = 0;
    for y in 240..840 {
        for x in 520..1400 {
            let i = ((y * W2 + x) * 4) as usize;
            if data[i] > 180 && data[i + 1] > 180 && data[i + 2] > 180 {
                bright += 1;
            }
        }
    }
    assert!(bright > 300, "welcome VNC text is not drawn ({bright})");
}

/// The bar's buttons in a wide and a narrow window (832:
/// the texture readback needs a multiple of 64). Writes `bar-1920.png` and
/// `bar-832.png` when `OVERLAY_SNAPSHOT_DIR` is set.
#[test]
fn bar_buttons_reach_pixels() {
    let Some((device, queue)) = gpu() else {
        eprintln!("no wgpu adapter — skipping bar buttons GPU render test");
        return;
    };
    for (w, h) in [(1920, 1080), (832, 600)] {
        let mut overlay = Overlay::default();
        overlay.set_feed("my-server", Some("HEVC"));
        overlay.update_osd_info("my-server", 1920, 1080, true);
        overlay.set_app_info(true, Some("Steam Big Picture"));
        overlay.set_kvm_connection_status("Connected".to_string());
        overlay.set_control(true, pouncelot_config::KvmGesture::HoldRightCtrl, 1.0);
        overlay.set_bar_pinned(true);
        overlay.show_toggle_indicator(true);
        std::thread::sleep(Duration::from_millis(60)); // past the notice's fade-in
        let data = render_scene(&device, &queue, &overlay, None, w, h);
        if let Ok(dir) = std::env::var("OVERLAY_SNAPSHOT_DIR") {
            let dir = std::path::PathBuf::from(dir);
            std::fs::create_dir_all(&dir).expect("create snapshot dir");
            write_png(&dir.join(format!("bar-{w}.png")), &data, w, h);
        }
        // "Quit" is at the very right end.
        let mut bright = 0;
        for y in 0..45 {
            for x in w - 70..w {
                let i = ((y * w + x) * 4) as usize;
                if data[i] > 180 && data[i + 1] > 180 && data[i + 2] > 180 {
                    bright += 1;
                }
            }
        }
        assert!(bright > 30, "{w}: Quit is not drawn ({bright})");
    }
}

/// The bottom-right notice after switching source, with the pulse dot below
/// it. Writes `source-notice.png` when `OVERLAY_SNAPSHOT_DIR` is set.
#[test]
fn source_notice_reaches_pixels() {
    let Some((device, queue)) = gpu() else {
        eprintln!("no wgpu adapter — skipping source notice GPU render test");
        return;
    };
    let mut overlay = Overlay::default();
    overlay.set_control(true, pouncelot_config::KvmGesture::HoldRightCtrl, 1.0);
    overlay.show_pulse(windowing::overlay::FeedbackColor::Green);
    overlay.show_source_notice();
    overlay.update_source_notice(false, std::time::Instant::now());
    let data = render(&device, &queue, &overlay);
    if let Ok(dir) = std::env::var("OVERLAY_SNAPSHOT_DIR") {
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).expect("create snapshot dir");
        write_png(&dir.join("source-notice.png"), &data, W, H);
    }
    assert!(bright_pixels(&data, W / 2, H - 100, W, H - 30) > 100, "notice text is not drawn");
    assert_eq!(bright_pixels(&data, 0, 0, W / 2, H), 0, "only in the corner");
}

/// The frame-rate strip with the network and KVM pills stacked above it,
/// bottom-left. Writes `frame-rate.png` when `OVERLAY_SNAPSHOT_DIR` is set.
#[test]
fn frame_rate_reaches_pixels() {
    let Some((device, queue)) = gpu() else {
        eprintln!("no wgpu adapter — skipping frame rate GPU render test");
        return;
    };
    let scene = |show_frame_rate: bool| {
        let mut overlay = Overlay::default();
        let now = std::time::Instant::now();
        if show_frame_rate {
            overlay.set_show_frame_rate(true, now);
            overlay.record_frames(60);
            overlay.tick_frame_rate(now + Duration::from_secs(1));
        }
        overlay.set_network_status(Some(NetworkFeedStatus::Reconnecting { attempt: 2, retry_in_secs: 2 }));
        overlay.backdate_network_animations(Duration::from_secs(1));
        overlay.set_kvm_connection_status("Disconnected".to_string());
        overlay
    };
    let data = render(&device, &queue, &scene(true));
    if let Ok(dir) = std::env::var("OVERLAY_SNAPSHOT_DIR") {
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).expect("create snapshot dir");
        write_png(&dir.join("frame-rate.png"), &data, W, H);
    }
    let without = render(&device, &queue, &scene(false));
    // Bottom-left region holding the strip and both pills; the frame-rate
    // strip must be visible, not just the pills shifting up.
    let bottom_left = |data: &[u8]| -> Vec<u8> {
        let y0 = (H - 200) * W * 4;
        data[y0 as usize..].to_vec()
    };
    assert_ne!(
        bottom_left(&data),
        bottom_left(&without),
        "the frame-rate strip produced no visible change"
    );
}

/// The countdown of a hold, the hint after a tap and the control notices.
/// Writes one PNG each when `OVERLAY_SNAPSHOT_DIR` is set.
#[test]
fn holds_and_control_notices_reach_pixels() {
    use windowing::overlay::{HoldAction, HoldProgress};
    let Some((device, queue)) = gpu() else {
        eprintln!("no wgpu adapter — skipping hold countdown GPU render test");
        return;
    };
    let hold = |action| {
        let hold = Duration::from_millis(1500);
        let started = std::time::Instant::now().checked_sub(Duration::from_millis(800)).expect("uptime");
        move |o: &mut Overlay| o.set_hold_progress(Some(HoldProgress { action, started, hold }))
    };
    let middle = (W / 2 - 300, H / 2 - 80, W / 2 + 300, H / 2 + 80);
    let top = (W / 2 - 400, 48, W / 2 + 400, 110);
    let scenes: [(&str, Box<dyn Fn(&mut Overlay)>, (u32, u32, u32, u32)); 8] = [
        ("hold-quit", Box::new(hold(HoldAction::Quit)), middle),
        ("hold-start-control", Box::new(hold(HoldAction::StartControl)), middle),
        ("hold-stop-control", Box::new(hold(HoldAction::StopControl)), middle),
        ("hold-quit-no-sources", Box::new(move |o| {
            o.set_no_sources(true);
            hold(HoldAction::Quit)(o);
        }), middle),
        ("tap-hint", Box::new(|o| o.show_quit_hint("Esc")), middle),
        ("control-on", Box::new(|o| o.show_toggle_indicator(true)), top),
        ("control-off", Box::new(|o| o.show_toggle_indicator(false)), top),
        ("control-lost", Box::new(|o| o.show_control_lost("Mac mini")), top),
    ];
    for (name, set_up, (x0, y0, x1, y1)) in scenes {
        let mut overlay = Overlay::default();
        overlay.set_feed("Mac mini", None);
        overlay.update_osd_info("Mac mini", 1920, 1080, true);
        overlay.set_control(true, pouncelot_config::KvmGesture::HoldRightCtrl, 1.0);
        overlay.set_bar_pinned(true);
        set_up(&mut overlay);
        std::thread::sleep(Duration::from_millis(60)); // past the notices' fade-in
        let data = render(&device, &queue, &overlay);
        if let Ok(dir) = std::env::var("OVERLAY_SNAPSHOT_DIR") {
            let dir = std::path::PathBuf::from(dir);
            std::fs::create_dir_all(&dir).expect("create snapshot dir");
            write_png(&dir.join(format!("{name}.png")), &data, W, H);
        }
        let bright = bright_pixels(&data, x0, y0, x1, y1);
        assert!(bright > 100, "{name} is not drawn ({bright})");
    }
}
