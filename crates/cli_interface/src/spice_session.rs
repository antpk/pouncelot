//! The SPICE session timeline: when a session settles, when to say "no
//! picture", and when quick losses park the source (story 10, task 2a).
//!
//! A pure state machine for the capture thread's SPICE wiring (task 2b):
//! no I/O, no threads, no clock of its own — every method takes `now:
//! Instant` from the caller, so the rules of rows S8, S11 and S13 are
//! testable with made-up times. The caller keeps one [`SpiceSession`]
//! per source and feeds it the session's events; [`SpiceSession::ended`]
//! clears everything but the quick-loss count, so there is no separate
//! "started" method — the next session begins on its first event.

use std::time::{Duration, Instant};

use crate::driver_feed::{is_lost_connection_retry, DriverFeedAction};
use windowing::NetworkFeedStatus;

/// A session counts as live after this long with a picture (S8): the
/// caller resets its backoff then, not at the first picture (VNC keeps
/// its own rule).
const SETTLED_AFTER: Duration = Duration::from_secs(10);
/// Connected this long with no frame at all (S13): say NoPicture once.
const NO_PICTURE_AFTER: Duration = Duration::from_secs(10);
/// Quick losses that park the source (S11): a SPICE server drops its
/// first client when a second connects, so retrying for ever would make
/// two viewers fight.
const MAX_QUICK_LOSSES: u32 = 3;

/// What the capture thread learned from a session event: nothing, the
/// session settled ([`SessionNews::Settled`] — reset the backoff, S8),
/// or the machine shows no picture although we are connected
/// ([`SessionNews::NoPicture`], S13 — the session is kept).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionNews {
    Nothing,
    Settled,
    NoPicture,
}

/// One SPICE session's timeline, from its first event to its end (and
/// on to the next session: [`SpiceSession::ended`] clears everything
/// but the quick-loss count).
#[derive(Debug, Default)]
pub struct SpiceSession {
    /// When the first [`SpiceSession::idle`] call with `connected ==
    /// true` happened (S13).
    connected: Option<Instant>,
    /// When the first frame arrived (S8, S11, S13).
    first_frame: Option<Instant>,
    /// Whether the session settled: SETTLED_AFTER of live session.
    settled: bool,
    /// Whether NoPicture was reported this session (S13): once only.
    no_picture_said: bool,
    /// Quick losses since the last settle, park or reselect (S11).
    quick_losses: u32,
}

impl SpiceSession {
    /// How long ago this session's first picture came; `None` without one.
    pub fn since_first_picture(&self, now: Instant) -> Option<Duration> {
        self.first_frame.map(|first| now.saturating_duration_since(first))
    }

    /// A frame arrived at `now` (S8). Notes the first frame; returns
    /// [`SessionNews::Settled`] exactly once per session, on the first
    /// frame that comes SETTLED_AFTER or more after the first one — the
    /// caller resets its backoff on that news, not at the first
    /// picture. Settling also clears the quick-loss count.
    pub fn frame(&mut self, now: Instant) -> SessionNews {
        self.first_frame.get_or_insert(now);
        if !self.settled {
            if let Some(first) = self.first_frame {
                if now.saturating_duration_since(first) >= SETTLED_AFTER {
                    self.settled = true;
                    self.quick_losses = 0;
                    return SessionNews::Settled;
                }
            }
        }
        SessionNews::Nothing
    }

    /// No frame came; call it periodically while the session runs.
    /// Notes the time of the first call with `connected == true`
    /// (S13). Returns [`SessionNews::NoPicture`] exactly once per
    /// session, when the session has been connected for
    /// NO_PICTURE_AFTER without any frame — the session is kept. It
    /// also settles a session as [`SpiceSession::frame`] does when the
    /// last picture was shown and the screen is simply still.
    pub fn idle(&mut self, now: Instant, connected: bool) -> SessionNews {
        if connected {
            self.connected.get_or_insert(now);
        }
        // The last picture was shown and the screen is simply still:
        // settle as frame() would (S8).
        if !self.settled {
            if let Some(first) = self.first_frame {
                if now.saturating_duration_since(first) >= SETTLED_AFTER {
                    self.settled = true;
                    self.quick_losses = 0;
                    return SessionNews::Settled;
                }
            }
        }
        // Connected, never a frame, long enough (S13): say it once.
        if !self.no_picture_said && self.first_frame.is_none() {
            if let Some(connected_at) = self.connected {
                if now.saturating_duration_since(connected_at) >= NO_PICTURE_AFTER {
                    self.no_picture_said = true;
                    return SessionNews::NoPicture;
                }
            }
        }
        SessionNews::Nothing
    }

    /// The session ended with `action` at `now` (S11, S8). A quick loss
    /// — a Retry of a lost connection of a session that had a first
    /// frame less than SETTLED_AFTER ago and never settled — counts
    /// toward [`MAX_QUICK_LOSSES`]; at the limit the action becomes
    /// [`NetworkFeedStatus::ScreenBusy`]'s park. A settled session, a
    /// loss after SETTLED_AFTER, or a Park clears the count; a host
    /// unreachable, a protocol error or a loss before a first frame
    /// leaves it, because a server that restarts must not hide the
    /// pattern. In every case everything but the count is cleared, so
    /// the next session starts fresh.
    pub fn ended(&mut self, now: Instant, action: DriverFeedAction) -> DriverFeedAction {
        let quick_loss = is_lost_connection_retry(&action)
            && !self.settled
            && self.first_frame.is_some_and(|first| {
                now.saturating_duration_since(first) < SETTLED_AFTER
            });
        let loss_after_settle_window = is_lost_connection_retry(&action)
            && self.first_frame.is_some_and(|first| {
                now.saturating_duration_since(first) >= SETTLED_AFTER
            });

        let parks = action.parks();
        let mut result = action;
        if quick_loss {
            self.quick_losses += 1;
            if self.quick_losses >= MAX_QUICK_LOSSES {
                // Two viewers would fight: park (S11), count from 0.
                self.quick_losses = 0;
                result = DriverFeedAction::Park(NetworkFeedStatus::ScreenBusy);
            }
        } else if self.settled || parks || loss_after_settle_window {
            // The pattern is over — the count resets.
            self.quick_losses = 0;
        }

        // The next session starts fresh: everything but the count.
        self.connected = None;
        self.first_frame = None;
        self.settled = false;
        self.no_picture_said = false;
        result
    }

    /// The user chose this source again, or another one (S14): every
    /// counter and timestamp goes back to default.
    pub fn reselected(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> Instant {
        Instant::now()
    }

    /// A Retry of a lost connection, the action [`SpiceSession::ended`]
    /// counts (S11).
    fn lost() -> DriverFeedAction {
        DriverFeedAction::Retry(NetworkFeedStatus::StreamFailed {
            reason: crate::driver_feed::REASON_CONNECTION_LOST.to_string(),
        })
    }

    // ---- settling (S8) ----

    #[test]
    fn the_first_pictures_age_is_kept() {
        let mut session = SpiceSession::default();
        let start = base();
        assert_eq!(session.since_first_picture(start), None);
        session.frame(start);
        session.frame(start + Duration::from_secs(2));
        let age = session.since_first_picture(start + Duration::from_secs(3));
        assert_eq!(age, Some(Duration::from_secs(3)));
    }

    #[test]
    fn settles_once_with_frames() {
        // The session settles SETTLED_AFTER after the first frame — the
        // backoff resets then, not at the first picture.
        let t0 = base();
        let mut session = SpiceSession::default();
        assert_eq!(session.frame(t0), SessionNews::Nothing, "the first picture is not the settle");
        assert_eq!(session.frame(t0 + Duration::from_secs(5)), SessionNews::Nothing);
        assert_eq!(session.frame(t0 + Duration::from_secs(9)), SessionNews::Nothing, "not before 10 s");
        assert_eq!(session.frame(t0 + Duration::from_secs(10)), SessionNews::Settled, "exactly at 10 s");
        assert_eq!(session.frame(t0 + Duration::from_secs(11)), SessionNews::Nothing, "settles once");
        assert_eq!(session.frame(t0 + Duration::from_secs(30)), SessionNews::Nothing);
    }

    #[test]
    fn settles_once_on_a_still_screen() {
        // The last picture was shown and the screen is simply still:
        // idle settles the session as frame() would (S8).
        let t0 = base();
        let mut session = SpiceSession::default();
        session.frame(t0);
        assert_eq!(session.idle(t0 + Duration::from_secs(5), true), SessionNews::Nothing);
        assert_eq!(session.idle(t0 + Duration::from_secs(10), true), SessionNews::Settled);
        assert_eq!(session.idle(t0 + Duration::from_secs(11), true), SessionNews::Nothing, "settles once");
    }

    #[test]
    fn no_news_before_ten_seconds() {
        // Neither NoPicture nor the settle fires before their 10 s.
        let t0 = base();
        let mut session = SpiceSession::default();
        assert_eq!(session.idle(t0, true), SessionNews::Nothing);
        assert_eq!(session.idle(t0 + Duration::from_secs(9), true), SessionNews::Nothing, "not yet");

        let mut session = SpiceSession::default();
        assert_eq!(session.frame(t0), SessionNews::Nothing);
        assert_eq!(session.frame(t0 + Duration::from_secs(9)), SessionNews::Nothing, "not yet");
    }

    // ---- no picture (S13) ----

    #[test]
    fn no_picture_once_and_only_without_a_frame() {
        // Connected 10 s with no frame: say it once, keep the session.
        // The clock starts at the first call with connected == true.
        let t0 = base();
        let mut session = SpiceSession::default();
        assert_eq!(session.idle(t0, true), SessionNews::Nothing, "the clock starts here");
        assert_eq!(session.idle(t0 + Duration::from_secs(9), true), SessionNews::Nothing, "not yet");
        assert_eq!(session.idle(t0 + Duration::from_secs(10), true), SessionNews::NoPicture);
        assert_eq!(session.idle(t0 + Duration::from_secs(20), true), SessionNews::Nothing, "once per session");

        // Never connected: nothing to report.
        let mut session = SpiceSession::default();
        assert_eq!(session.idle(t0 + Duration::from_secs(30), false), SessionNews::Nothing);
        assert_eq!(session.idle(t0 + Duration::from_secs(40), false), SessionNews::Nothing);

        // A frame arrived: the machine shows a picture — no NoPicture,
        // however long the session runs connected.
        let mut session = SpiceSession::default();
        session.frame(t0);
        assert_ne!(session.idle(t0 + Duration::from_secs(5), true), SessionNews::NoPicture);
        assert_ne!(session.idle(t0 + Duration::from_secs(15), true), SessionNews::NoPicture);
    }

    // ---- quick losses (S11) ----

    #[test]
    fn three_quick_losses_park_and_the_count_starts_again() {
        // A session that loses its connection within SETTLED_AFTER of
        // its first frame, three times in a row, parks; the fourth
        // loss counts from 0 again.
        let t0 = base();
        let mut session = SpiceSession::default();
        for _ in 0..2 {
            session.frame(t0);
            assert_eq!(session.ended(t0 + Duration::from_secs(2), lost()), lost(), "a quick loss retries");
        }
        session.frame(t0);
        assert_eq!(
            session.ended(t0 + Duration::from_secs(2), lost()),
            DriverFeedAction::Park(NetworkFeedStatus::ScreenBusy),
            "the third quick loss parks"
        );
        session.frame(t0);
        assert_eq!(session.ended(t0 + Duration::from_secs(2), lost()), lost(), "the count starts from 0");
    }

    #[test]
    fn a_settled_session_between_losses_resets_the_count() {
        let t0 = base();
        let mut session = SpiceSession::default();
        session.frame(t0);
        session.ended(t0 + Duration::from_secs(2), lost()); // quick loss 1
        // A session that settles in between: its end resets the count.
        session.frame(t0);
        assert_eq!(session.frame(t0 + Duration::from_secs(10)), SessionNews::Settled);
        assert_eq!(session.ended(t0 + Duration::from_secs(12), lost()), lost(), "the action is unchanged");
        // Now three quick losses park again — the count was 0.
        session.frame(t0);
        session.ended(t0 + Duration::from_secs(2), lost());
        session.frame(t0);
        session.ended(t0 + Duration::from_secs(2), lost());
        session.frame(t0);
        assert_eq!(
            session.ended(t0 + Duration::from_secs(2), lost()),
            DriverFeedAction::Park(NetworkFeedStatus::ScreenBusy)
        );
    }

    #[test]
    fn a_host_unreachable_between_losses_does_not_reset_the_count() {
        // A server that restarts must not hide the pattern: a host
        // unreachable in between leaves the count.
        let t0 = base();
        let unreachable = DriverFeedAction::Retry(NetworkFeedStatus::HostUnreachable);
        let mut session = SpiceSession::default();
        session.frame(t0);
        session.ended(t0 + Duration::from_secs(2), lost()); // quick loss 1
        assert_eq!(session.ended(t0 + Duration::from_secs(3), unreachable.clone()), unreachable, "unchanged");
        session.frame(t0);
        session.ended(t0 + Duration::from_secs(2), lost()); // quick loss 2
        session.frame(t0);
        assert_eq!(
            session.ended(t0 + Duration::from_secs(2), lost()),
            DriverFeedAction::Park(NetworkFeedStatus::ScreenBusy),
            "the third quick loss parks even with a host unreachable between"
        );
    }

    #[test]
    fn a_slow_loss_and_a_park_clear_the_count() {
        // A loss SETTLED_AFTER or more after the first frame is not a
        // quick loss; a Park clears the count.
        let t0 = base();
        let mut session = SpiceSession::default();
        session.frame(t0);
        session.ended(t0 + Duration::from_secs(2), lost()); // quick loss 1
        session.frame(t0);
        assert_eq!(session.ended(t0 + Duration::from_secs(15), lost()), lost(), "a slow loss retries, unchanged");
        for loss in 1..=2 {
            session.frame(t0);
            assert_eq!(
                session.ended(t0 + Duration::from_secs(2), lost()), lost(),
                "the slow loss cleared the count: this is quick loss {loss} again"
            );
        }
        session.ended(t0 + Duration::from_secs(1), DriverFeedAction::Park(NetworkFeedStatus::LoginRefused));
        session.frame(t0);
        assert_eq!(
            session.ended(t0 + Duration::from_secs(2), lost()), lost(),
            "the Park cleared the count: this is quick loss 1 again"
        );
    }

    #[test]
    fn a_loss_before_a_first_frame_leaves_the_count() {
        // A server that never showed a picture must not hide the
        // pattern either: the count stays.
        let t0 = base();
        let mut session = SpiceSession::default();
        session.frame(t0);
        session.ended(t0 + Duration::from_secs(2), lost()); // quick loss 1
        // No frame this time: a loss before a first frame.
        assert_eq!(session.ended(t0 + Duration::from_secs(1), lost()), lost(), "unchanged");
        session.frame(t0);
        session.ended(t0 + Duration::from_secs(2), lost()); // quick loss 2
        session.frame(t0);
        assert_eq!(
            session.ended(t0 + Duration::from_secs(2), lost()),
            DriverFeedAction::Park(NetworkFeedStatus::ScreenBusy),
            "the count survived the frameless loss"
        );
    }

    // ---- reselect (S14) ----

    #[test]
    fn reselected_resets_everything() {
        let t0 = base();
        let mut session = SpiceSession::default();
        session.frame(t0);
        session.ended(t0 + Duration::from_secs(2), lost()); // quick loss 1
        session.ended(t0 + Duration::from_secs(3), lost()); // quick loss 2
        session.reselected();
        // After a reselect the count starts from 0: three quick losses
        // park again, not one.
        session.frame(t0);
        session.ended(t0 + Duration::from_secs(2), lost());
        session.frame(t0);
        assert_eq!(session.ended(t0 + Duration::from_secs(2), lost()), lost(), "count 2, no park");
        session.frame(t0);
        assert_eq!(
            session.ended(t0 + Duration::from_secs(2), lost()),
            DriverFeedAction::Park(NetworkFeedStatus::ScreenBusy),
            "count 3 parks"
        );
    }
}