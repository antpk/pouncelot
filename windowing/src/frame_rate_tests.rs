use super::FrameRateCounter;
use crate::overlay::Overlay;
use std::time::{Duration, Instant};

#[test]
fn sixty_pictures_in_one_second_give_sixty() {
    let start = Instant::now();
    let mut counter = FrameRateCounter::new(start);
    counter.add(60);
    assert_eq!(counter.tick(start), None, "nothing before a full second");
    assert_eq!(counter.tick(start + Duration::from_millis(999)), None);
    assert_eq!(counter.tick(start + Duration::from_secs(1)), Some(60));
}

#[test]
fn nothing_before_the_full_second() {
    let start = Instant::now();
    let mut counter = FrameRateCounter::new(start);
    counter.add(10);
    assert_eq!(counter.tick(start + Duration::from_millis(500)), None);
    assert_eq!(counter.tick(start + Duration::from_millis(999)), None);
    // The pictures are kept for the window that does close.
    assert_eq!(counter.tick(start + Duration::from_secs(1)), Some(10));
}

#[test]
fn zero_pictures_is_a_normal_result() {
    let start = Instant::now();
    let mut counter = FrameRateCounter::new(start);
    assert_eq!(counter.tick(start + Duration::from_secs(1)), Some(0));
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

#[test]
fn a_repeated_rate_does_not_bump_the_generation() {
    let mut overlay = Overlay::default();
    let now = Instant::now();
    overlay.set_show_frame_rate(true, now);
    overlay.record_frames(30);
    overlay.tick_frame_rate(now + Duration::from_secs(1));
    let gen = overlay.state_generation();
    overlay.record_frames(30);
    overlay.tick_frame_rate(now + Duration::from_secs(2));
    assert_eq!(overlay.state_generation(), gen, "same rate twice: no bump");
}

#[test]
fn a_repeated_zero_does_not_bump_either() {
    let mut overlay = Overlay::default();
    let now = Instant::now();
    overlay.set_show_frame_rate(true, now);
    overlay.tick_frame_rate(now + Duration::from_secs(1)); // shows "0 fps"
    let gen = overlay.state_generation();
    overlay.tick_frame_rate(now + Duration::from_secs(2));
    assert_eq!(overlay.state_generation(), gen, "0 twice: no bump");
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
