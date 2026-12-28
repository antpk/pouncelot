//! Frame-rate counter for the "Show frame rate" display.

use std::time::Instant;

/// Counts the new pictures of the active source for the "Show frame rate"
/// display. `now` is passed in so that it can be tested without sleeping.
pub(crate) struct FrameRateCounter {
    window_start: Instant,
    frames: u32,
}

impl FrameRateCounter {
    pub(crate) fn new(now: Instant) -> Self {
        Self {
            window_start: now,
            frames: 0,
        }
    }

    pub(crate) fn add(&mut self, frames: u32) {
        self.frames = self.frames.saturating_add(frames);
    }

    /// The rate of the window that just closed, or `None` until a full
    /// second has passed since the window opened. Resets for the next
    /// window. 0 is a normal result.
    pub(crate) fn tick(&mut self, now: Instant) -> Option<u32> {
        let elapsed = now.saturating_duration_since(self.window_start);
        let secs = elapsed.as_secs_f64();
        if secs < 1.0 {
            return None;
        }
        let rate = (self.frames as f64 / secs).round() as u32;
        self.frames = 0;
        self.window_start = now;
        Some(rate)
    }
}

#[cfg(test)]
#[path = "frame_rate_tests.rs"]
mod tests;
