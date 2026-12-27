use super::FrameRateCounter;
use crate::overlay::Overlay;
use std::time::{Duration, Instant};

// FrameRateCounter::new(start) + add(n) + tick(at): the window only reports
// once a full second has passed since the last tick.
#[test]
fn frame_rate_counter_table() {
    let start = Instant::now();
    // (name, pictures added per window, ticks as (offset ms, expected rate))
    let rows: &[(&str, u32, &[(u64, Option<u32>)])] = &[
        // Nothing before a full second.
        ("60 pictures in one second", 60, &[(0, None), (999, None), (1000, Some(60))]),
        // The pictures are kept for the window that does close.
        ("10 pictures, nothing before the full second", 10, &[(500, None), (999, None), (1000, Some(10))]),
        // Zero pictures is a normal result.
        ("zero pictures", 0, &[(1000, Some(0))]),
    ];
    for (name, added, ticks) in rows {
        let mut counter = FrameRateCounter::new(start);
        counter.add(*added);
        for (offset_ms, expected) in *ticks {
            let at = start + Duration::from_millis(*offset_ms);
            assert_eq!(counter.tick(at), *expected, "{name}: tick at {offset_ms} ms");
        }
    }
}

#[test]
fn the_next_second_starts_from_zero() {
    let start = Instant::now();
    let mut counter = FrameRateCounter::new(start);
    counter.add(30);
    assert_eq!(counter.tick(start + Duration::from_secs(1)), Some(30));
    counter.add(10);
    assert_eq!(counter.tick(start + Duration::from_millis(1500)), None);
    assert_eq!(counter.tick(start + Duration::from_secs(2)), Some(10));
}

#[test]
fn a_longer_window_averages_out() {
    let start = Instant::now();
    let mut counter = FrameRateCounter::new(start);
    counter.add(90);
    assert_eq!(counter.tick(start + Duration::from_millis(1500)), Some(60));
}

#[test]
fn replaced_frames_count_toward_the_shown_rate() {
    let mut overlay = Overlay::default();
    let now = Instant::now();
    overlay.set_show_frame_rate(true, now);
    overlay.record_frames(40);
    overlay.add_replaced_frames(20);
    overlay.tick_frame_rate(now + Duration::from_secs(1));
    assert_eq!(overlay.telemetry_text(), "60 fps");
}

// Ticking the same rate twice does not bump the state generation.
#[test]
fn repeated_rates_do_not_bump_the_generation() {
    // (name, pictures recorded per window)
    let rows: &[(&str, usize)] = &[("30 twice", 30), ("0 twice", 0)];
    for (name, frames) in rows {
        let mut overlay = Overlay::default();
        let now = Instant::now();
        overlay.set_show_frame_rate(true, now);
        overlay.record_frames(*frames);
        overlay.tick_frame_rate(now + Duration::from_secs(1)); // the first window
        let gen = overlay.state_generation();
        overlay.record_frames(*frames);
        overlay.tick_frame_rate(now + Duration::from_secs(2));
        assert_eq!(overlay.state_generation(), gen, "{name}: no bump");
    }
}

#[test]
fn restart_shows_a_dash_and_drops_the_counted_pictures() {
    let mut overlay = Overlay::default();
    let now = Instant::now();
    overlay.set_show_frame_rate(true, now);
    overlay.record_frames(50);
    overlay.restart_frame_rate(now + Duration::from_millis(500));
    assert_eq!(overlay.telemetry_text(), "– fps");
    // The 50 pictures counted before the restart must not leak into the
    // next window: a tick one second after the restart shows 0.
    overlay.tick_frame_rate(now + Duration::from_millis(1500));
    assert_eq!(overlay.telemetry_text(), "0 fps");
}

#[test]
fn when_off_nothing_moves_the_generation() {
    let mut overlay = Overlay::default();
    let now = Instant::now();
    let gen = overlay.state_generation();
    overlay.record_frames(40);
    overlay.add_replaced_frames(10);
    overlay.tick_frame_rate(now + Duration::from_secs(1));
    overlay.restart_frame_rate(now + Duration::from_secs(1));
    overlay.set_show_frame_rate(false, now); // already off — no-op
    assert_eq!(overlay.state_generation(), gen);
}

/// After a restart the dash must go again, also when the new source runs at
/// the rate shown before; and the strip is only redrawn when the generation
/// moves.
#[test]
fn the_same_rate_after_a_restart_is_shown_and_redrawn() {
    let mut overlay = Overlay::default();
    let now = Instant::now();
    let second = |n: u64| now + Duration::from_secs(n);
    overlay.set_show_frame_rate(true, now);
    let mut generation = overlay.state_generation();
    let mut step = |overlay: &mut Overlay, text: &str| {
        assert_eq!(overlay.telemetry_text(), text);
        assert_ne!(overlay.state_generation(), generation, "{text}: a redraw");
        generation = overlay.state_generation();
    };
    overlay.record_frames(30);
    overlay.tick_frame_rate(second(1));
    step(&mut overlay, "30 fps");
    overlay.restart_frame_rate(second(1));
    step(&mut overlay, "– fps");
    overlay.record_frames(30);
    overlay.tick_frame_rate(second(2));
    step(&mut overlay, "30 fps");
}
