//! The capture loop against a scripted source: when it opens, waits, parks
//! and switches, and what it tells the window. The rows are those of the
//! plan of story 11.1. The real drivers have their own tests.

use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use core_pipeline::buffer_pool::{FramePool, DEFAULT_POOL_CAPACITY};
use core_pipeline::{CaptureError, RgbaOutcome, VideoCaptureProvider};
use pouncelot_types::PoolBuffer;
use device_manager::{AppConfig, ConfigDevice};
use pouncelot_config::{GameStreamConfig, VncConfig};
use windowing::live_apply::CaptureCommand;
use windowing::NetworkFeedStatus::{
    self, Connecting, LoginRefused, NotPaired, PasswordNeeded, Reconnecting, ScreenBusy, Streaming,
    VmStopped,
};

use crate::capture_loop::Sent;
use crate::driver_feed::DriverFeedAction::{self, Park, Retry};
use crate::source_driver::{AppList, News, OpenContext, Session, SessionEnd, SourceDriver};
use crate::test_support::TestLoop;

/// The app menu's source and one without a menu.
const GAME: &str = "game";
const DESK: &str = "desk";

#[derive(Clone, Copy, PartialEq)]
enum Video {
    Nothing,
    Pictures,
    Ended,
    /// That many errors, then pictures.
    Broken(usize),
}

/// What the scripted sources do next, and what was asked of them.
struct Script {
    /// Results of the next openings; when empty, they succeed.
    opens: VecDeque<DriverFeedAction>,
    video: Video,
    /// Whether a picture proves the session.
    settles: bool,
    /// Whether waiting without a picture does.
    idle_settles: bool,
    idle_status: Option<NetworkFeedStatus>,
    end: (bool, Option<NetworkFeedStatus>),
    calls: Vec<String>,
    /// Pictures read so far.
    pictures: usize,
}

static SCRIPT: Mutex<Script> = Mutex::new(Script {
    opens: VecDeque::new(),
    video: Video::Nothing,
    settles: false,
    idle_settles: false,
    idle_status: None,
    end: (false, None),
    calls: Vec::new(),
    pictures: 0,
});

fn script() -> MutexGuard<'static, Script> {
    SCRIPT.lock().unwrap_or_else(|e| e.into_inner())
}

struct Fake {
    name: String,
}

impl Fake {
    fn call(&self, what: &str) {
        script().calls.push(format!("{} {what}", self.name));
    }
}

struct FakeVideo;

impl VideoCaptureProvider for FakeVideo {
    fn next_frame(&mut self) -> Result<Option<PoolBuffer>, CaptureError> {
        Ok(None)
    }

    fn next_frame_rgba(&mut self) -> RgbaOutcome {
        {
            // One lock only: script() guards a Mutex, and locking it
            // twice at the same time deadlocks.
            let mut script = script();
            if let Video::Broken(left) = script.video {
                if left > 0 {
                    script.video = Video::Broken(left - 1);
                    return RgbaOutcome::Failed("scripted".to_string());
                }
                script.pictures += 1;
                return RgbaOutcome::Frame(1, 1, vec![255; 4]);
            }
        }
        if script().video == Video::Pictures {
            script().pictures += 1;
            return RgbaOutcome::Frame(1, 1, vec![255; 4]);
        }
        std::thread::sleep(Duration::from_millis(2));
        RgbaOutcome::NoFrame
    }

    fn is_end_of_stream(&self) -> bool {
        script().video == Video::Ended
    }

    fn waits_for_frames(&self) -> bool {
        true
    }
}

impl SourceDriver for Fake {
    fn open(&mut self, ctx: &OpenContext<'_>) -> Result<Session, DriverFeedAction> {
        self.call(&format!("open {}", ctx.app.unwrap_or("-")));
        let mut script = script();
        if let Some(refusal) = script.opens.pop_front() {
            return Err(refusal);
        }
        if script.video == Video::Ended {
            script.video = Video::Nothing;
        }
        let game = self.name == GAME;
        Ok(Session {
            video: Box::new(FakeVideo),
            pool: FramePool::new(DEFAULT_POOL_CAPACITY),
            live_on_open: game,
            apps: game.then(|| AppList { apps: Vec::new(), current: "Desktop".to_string() }),
        })
    }

    fn on_frame(&mut self, _now: Instant) -> News {
        News { settled: script().settles, status: None }
    }

    fn on_idle(&mut self, _now: Instant) -> News {
        let mut script = script();
        News { settled: script.idle_settles, status: script.idle_status.take() }
    }

    fn ended(&mut self, _now: Instant) -> SessionEnd {
        self.call("ended");
        let (parks, status) = script().end.clone();
        SessionEnd { parks, status, reason: "scripted".to_string() }
    }

    fn password_saved(&mut self) {
        self.call("password");
    }

    fn stop(&mut self) {
        self.call("stop");
    }

    fn cancel_app(&mut self) {
        self.call("cancel");
    }

    fn retries_after_settings_change(&self) -> bool {
        self.name == GAME
    }
}

fn fake_for(device: &ConfigDevice) -> Option<Box<dyn SourceDriver>> {
    if device.caps().local_device {
        return None;
    }
    let fake = Fake { name: device.name.clone() };
    fake.call("new");
    Some(Box::new(fake))
}

fn game() -> ConfigDevice {
    let mut device = ConfigDevice::with_defaults(GAME, "");
    device.gamestream = Some(GameStreamConfig::default());
    device
}

fn desk() -> ConfigDevice {
    let mut device = ConfigDevice::with_defaults(DESK, "");
    device.id = Some("desk-id".to_string());
    device.vnc = Some(VncConfig::default());
    device
}

/// Starts the loop on the first of `devices`; `prepare` sets the script.
fn start(devices: Vec<ConfigDevice>, prepare: impl FnOnce(&mut Script)) -> TestLoop {
    start_config(AppConfig { devices, ..Default::default() }, prepare)
}

fn start_config(config: AppConfig, prepare: impl FnOnce(&mut Script)) -> TestLoop {
    std::env::remove_var("POUNCELOT_MOCK");
    {
        let mut script = script();
        *script = Script {
            opens: VecDeque::new(),
            video: Video::Nothing,
            settles: false,
            idle_settles: false,
            idle_status: None,
            end: (false, None),
            calls: Vec::new(),
            pictures: 0,
        };
        prepare(&mut script);
    }
    TestLoop::start_with(config, 0, fake_for)
}

fn wait(what: &str, running: &TestLoop, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(12);
    while !done() {
        assert!(
            Instant::now() < deadline,
            "never happened: {what}\ncalls: {:?}\nstatuses: {:?}",
            script().calls,
            running.statuses()
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn calls(what: &str) -> usize {
    script().calls.iter().filter(|call| *call == what).count()
}

fn wait_calls(running: &TestLoop, what: &str, count: usize) {
    wait(&format!("{count} times '{what}'"), running, || calls(what) >= count);
}

/// The statuses without the countdown's repeats.
fn shown(running: &TestLoop) -> Vec<NetworkFeedStatus> {
    let mut statuses: Vec<NetworkFeedStatus> = running.statuses().into_iter().flatten().collect();
    statuses.dedup();
    statuses
}

fn wait_shown(running: &TestLoop, wanted: &[NetworkFeedStatus]) {
    wait(&format!("{wanted:?}"), running, || shown(running).len() >= wanted.len());
    assert_eq!(shown(running), wanted);
}

/// Long enough for the loop to do something it must not do.
fn settle() {
    std::thread::sleep(Duration::from_millis(150));
}

/// Whether the app menu could be opened, each time it was filled.
fn apps(running: &TestLoop) -> Vec<bool> {
    let active = |sent| match sent {
        Sent::Apps(active) => Some(active),
        _ => None,
    };
    running.sent().into_iter().filter_map(active).collect()
}

fn retrying(attempt: u32, retry_in_secs: u64) -> NetworkFeedStatus {
    Reconnecting { attempt, retry_in_secs }
}

fn not_paired() -> NetworkFeedStatus {
    NotPaired { host: "pc".to_string() }
}

fn switch(running: &TestLoop, feed: usize) {
    running.commands.send(CaptureCommand::Switch { feed, seq: 1 }).expect("the loop runs");
}

fn apply(running: &TestLoop, devices: Vec<ConfigDevice>) {
    let command = CaptureCommand::ApplySources { epoch: 1, devices, active: Some(0) };
    running.commands.send(command).expect("the loop runs");
}

fn save_password(running: &TestLoop) {
    let command = CaptureCommand::RetrySource { id: "desk-id".into(), name: DESK.into() };
    running.commands.send(command).expect("the loop runs");
}

/// Rows A and D: a stream that runs on opening is shown at once, starts the
/// waits over, and its end goes straight to the countdown.
#[test]
fn a_running_stream_shows_at_once_and_its_end_only_counts_down() {
    let running = start(vec![game()], |script| script.opens.push_back(Retry(VmStopped)));
    let first = [Connecting, VmStopped, retrying(1, 1), Streaming];
    wait_shown(&running, &first);
    script().video = Video::Ended;
    wait_shown(&running, &[&first[..], &[retrying(1, 1), Streaming]].concat());
    assert_eq!(calls("game new"), 1);
    // No menu until the source opened, and it stays over the end.
    assert_eq!(apps(&running), [false, true, true]);
    running.stop();
}

/// Row D: nothing but pairing helps an unpaired host.
#[test]
fn an_unpaired_host_is_not_tried_again_until_settings_change() {
    let running = start(vec![game()], |script| script.opens.push_back(Park(not_paired())));
    wait_shown(&running, &[Connecting, not_paired()]);
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(calls("game open -"), 1);
    apply(&running, vec![game()]);
    wait_shown(&running, &[Connecting, not_paired(), retrying(1, 1), Streaming]);
    running.stop();
}

/// Row B: the first picture is the proof, and it is reported once.
#[test]
fn a_connecting_source_streams_with_its_first_picture() {
    let running = start(vec![desk()], |_| {});
    wait_shown(&running, &[Connecting]);
    settle();
    assert_eq!(shown(&running), [Connecting]);
    script().video = Video::Pictures;
    wait("pictures", &running, || running.frames.try_iter().count() > 0);
    settle();
    assert_eq!(running.statuses(), [Some(Connecting), Some(Streaming)]);
    running.stop();
}

/// Row B: a source says what it waits for.
#[test]
fn a_status_of_an_idle_session_is_shown() {
    let running = start(vec![desk()], |script| script.idle_status = Some(VmStopped));
    wait_shown(&running, &[Connecting, VmStopped]);
    running.stop();
}

/// Row C: only a session that proved itself starts the waits over.
#[test]
fn the_waits_grow_until_a_session_settles() {
    let running = start(vec![desk()], |script| {
        script.end = (false, Some(VmStopped));
        script.video = Video::Pictures;
    });
    wait("pictures", &running, || shown(&running).contains(&Streaming));
    script().video = Video::Ended;
    wait_calls(&running, "desk open -", 2);
    script().video = Video::Ended;
    wait("a second attempt", &running, || shown(&running).contains(&retrying(2, 2)));
    wait_calls(&running, "desk open -", 3);
    {
        let mut script = script();
        script.settles = true;
        script.video = Video::Pictures;
    }
    let before = shown(&running).len();
    wait("pictures", &running, || shown(&running)[before..].contains(&Streaming));
    settle();
    let before = shown(&running).len();
    script().video = Video::Ended;
    wait("a countdown", &running, || shown(&running).len() >= before + 2);
    assert_eq!(shown(&running)[before..before + 2], [VmStopped, retrying(1, 1)]);
    running.stop();
}

/// Row C: so does one that proved itself without a picture.
#[test]
fn a_session_can_settle_on_a_still_screen() {
    let running = start(vec![desk()], |script| script.opens.push_back(Retry(VmStopped)));
    wait_calls(&running, "desk open -", 2);
    script().idle_settles = true;
    settle();
    script().video = Video::Ended;
    wait_calls(&running, "desk open -", 3);
    let waits = shown(&running).into_iter().filter(|status| matches!(status, Reconnecting { .. }));
    assert_eq!(waits.collect::<Vec<_>>(), [retrying(1, 1)], "the second wait starts over");
    running.stop();
}

/// Rows E and F: the end is shown, the same driver goes on counting, and
/// choosing the source again makes a new one.
#[test]
fn a_driver_lives_until_the_source_is_chosen_again() {
    let running = start(vec![desk()], |script| script.end = (false, Some(VmStopped)));
    wait_calls(&running, "desk open -", 1);
    script().video = Video::Ended;
    wait_calls(&running, "desk open -", 2);
    assert_eq!(shown(&running), [Connecting, VmStopped, retrying(1, 1)]);
    assert_eq!(calls("desk new"), 1);

    {
        let mut script = script();
        script.end = (true, Some(ScreenBusy));
        script.video = Video::Ended;
    }
    wait("the park", &running, || shown(&running).contains(&ScreenBusy));
    // A parked source stays parked over a settings change that is not its own.
    apply(&running, vec![desk()]);
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!((calls("desk open -"), calls("desk new")), (2, 1));

    switch(&running, 0);
    wait_calls(&running, "desk open -", 3);
    assert_eq!(calls("desk new"), 2);
    // Choosing a running source again leaves it alone.
    switch(&running, 0);
    settle();
    assert_eq!(calls("desk open -"), 3);
    running.stop();
}

/// Row F: an edited source starts over.
#[test]
fn an_edit_makes_a_new_driver() {
    let running = start(vec![desk()], |_| {});
    wait_calls(&running, "desk open -", 1);
    let mut edited = desk();
    if let Some(vnc) = &mut edited.vnc {
        vnc.port += 1;
    }
    apply(&running, vec![edited]);
    wait_calls(&running, "desk open -", 2);
    assert_eq!(calls("desk new"), 2);
    running.stop();
}

/// Row G.
#[test]
fn a_saved_password_wakes_a_parked_source_and_leaves_a_running_one() {
    let running = start(vec![desk()], |script| script.opens.push_back(Park(PasswordNeeded)));
    wait_shown(&running, &[Connecting, PasswordNeeded]);
    settle();
    assert_eq!(calls("desk open -"), 1);
    save_password(&running);
    wait_calls(&running, "desk open -", 2);
    assert_eq!(calls("desk new"), 2, "a new start");
    settle();
    save_password(&running);
    wait_calls(&running, "desk password", 1);
    settle();
    assert_eq!(calls("desk open -"), 2);
    running.stop();
}

/// Row G: a password for another source, and a source without one.
#[test]
fn a_password_only_wakes_its_own_source() {
    for source in [desk(), game()] {
        let running = start(vec![source.clone()], |script| {
            script.opens.push_back(Park(PasswordNeeded));
        });
        wait_shown(&running, &[Connecting, PasswordNeeded]);
        let name = if source.name == DESK { "other" } else { GAME };
        let command = CaptureCommand::RetrySource { id: "other-id".into(), name: name.into() };
        running.commands.send(command).expect("the loop runs");
        settle();
        assert_eq!(calls(&format!("{} open -", source.name)), 1);
        running.stop();
    }
}

/// Row G: the retries do not wait out their countdown.
#[test]
fn a_saved_password_cuts_the_countdown_short() {
    let running = start(vec![desk()], |script| {
        script.opens.extend(vec![Retry(VmStopped); 4]);
    });
    wait("a long wait", &running, || shown(&running).contains(&retrying(4, 8)));
    save_password(&running);
    wait("a new start", &running, || calls("desk new") == 2);
    wait_calls(&running, "desk open -", 5);
    let statuses = shown(&running);
    assert!(!statuses.contains(&retrying(4, 1)), "{statuses:?}");
    assert_eq!(statuses.last(), Some(&retrying(1, 1)));
    running.stop();
}

/// Row H: the running app is quit first; a pick that keeps failing gives way
/// to the configured app.
#[test]
fn a_picked_app_replaces_the_running_one_and_gives_up_after_three_tries() {
    let running = start(vec![game()], |_| {});
    wait_calls(&running, "game open -", 1);
    script().opens.extend(vec![Retry(VmStopped); 4]);
    running.app_picks.send("Chess".to_string()).expect("the loop runs");
    wait_calls(&running, "game open -", 2);
    let expected = [
        "game new",
        "game open -",
        "game cancel",
        "game open Chess",
        "game open Chess",
        "game open Chess",
        "game open Chess",
        "game open -",
    ];
    assert_eq!(script().calls, expected);
    wait("the stream", &running, || shown(&running).last() == Some(&Streaming));
    // The menu stayed all the time, so that another app could be picked.
    assert_eq!(apps(&running), [true, true]);
    running.stop();
}

/// Row H: a pick does not wait for the retries, and wakes a parked source.
#[test]
fn an_app_can_be_picked_while_the_source_is_away() {
    let running = start(vec![game()], |script| script.opens.push_back(Park(not_paired())));
    wait_shown(&running, &[Connecting, not_paired()]);
    running.app_picks.send("Chess".to_string()).expect("the loop runs");
    wait_calls(&running, "game open Chess", 1);

    {
        let mut script = script();
        script.opens.extend(vec![Retry(VmStopped); 2]);
        script.video = Video::Ended;
    }
    wait("the long wait", &running, || shown(&running).contains(&retrying(3, 4)));
    running.app_picks.send("Go".to_string()).expect("the loop runs");
    wait_calls(&running, "game open Go", 1);
    // The countdown was not waited out.
    assert!(!shown(&running).contains(&retrying(3, 1)));
    running.stop();
}

/// Row I.
#[test]
fn an_app_pick_does_not_stop_the_retries_of_a_source_without_apps() {
    let running = start(vec![desk()], |script| script.opens.push_back(Retry(VmStopped)));
    wait_shown(&running, &[Connecting, VmStopped, retrying(1, 1)]);
    running.app_picks.send("Chess".to_string()).expect("the loop runs");
    wait_calls(&running, "desk open -", 2);
    assert_eq!(calls("desk cancel"), 0);
    assert_eq!(shown(&running), [Connecting, VmStopped, retrying(1, 1)]);
    running.stop();
}

/// Row J: a card another copy holds. While the source runs it is left alone,
/// and while it is away its retries go on.
// Linux only: elsewhere the lock would land in the real settings folder.
#[cfg(target_os = "linux")]
#[test]
fn a_switch_that_fails_leaves_the_source_as_it_was() {
    let path = format!("/dev/v4l/by-id/usb-loop-test-{}", std::process::id());
    let _held = device_manager::claims::try_claim(&path).expect("hold the test claim");
    let card = ConfigDevice::with_defaults("card", &path);
    let running = start(vec![game(), card], |script| script.video = Video::Pictures);
    wait_shown(&running, &[Connecting, Streaming]);
    switch(&running, 1);
    settle();
    running.frames.try_iter().for_each(drop);
    wait("pictures", &running, || running.frames.try_iter().count() > 0);
    assert_eq!(running.statuses(), [Some(Connecting), Some(Streaming)]);
    assert_eq!(calls("game stop"), 0);
    let sent = running.sent();
    let reason = "card is in use in another Pouncelot window".to_string();
    assert!(sent.contains(&Sent::Problem(Some(reason))), "{sent:?}");
    assert!(sent.contains(&Sent::Rejected(0)), "{sent:?}");

    {
        let mut script = script();
        script.opens.push_back(Retry(VmStopped));
        script.video = Video::Ended;
    }
    wait("the second wait", &running, || shown(&running).contains(&retrying(2, 2)));
    switch(&running, 1);
    wait_calls(&running, "game open -", 3);
    running.stop();
}

/// Row K: two GameStream sessions cannot run side by side.
#[test]
fn the_running_source_is_stopped_before_the_next_one_opens() {
    let running = start(vec![game(), desk()], |_| {});
    wait_calls(&running, "game open -", 1);
    switch(&running, 1);
    wait_calls(&running, "desk open -", 1);
    let expected = ["game new", "game open -", "desk new", "game stop", "desk open -"];
    assert_eq!(script().calls, expected);
    running.stop();
}

/// Row E: a login that was refused waits for the user, and so does one that
/// is refused on a later try.
#[test]
fn a_refusal_while_retrying_parks() {
    let running = start(vec![desk()], |script| {
        script.opens.extend([Retry(VmStopped), Park(LoginRefused)]);
    });
    wait_shown(&running, &[Connecting, VmStopped, retrying(1, 1), LoginRefused]);
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(calls("desk open -"), 2);
    running.stop();
}

/// Ten errors in a row are survived, and a picture starts the count over.
#[test]
fn ten_errors_in_a_row_are_survived_and_a_picture_starts_the_count_over() {
    let running = start(vec![desk()], |script| script.video = Video::Broken(10));
    wait("the first picture", &running, || running.frames.try_iter().count() > 0);
    {
        let mut script = script();
        script.video = Video::Broken(10);
    }
    wait("the second run of errors", &running, || script().video == Video::Broken(0));
    running.frames.try_iter().count();
    wait("a new frame", &running, || running.frames.try_iter().count() > 0);
    assert!(!running.thread.is_finished());
    assert_eq!(calls("desk open -"), 1);
    running.stop();
}

/// The eleventh error in a row ends the thread, and no frame ever came.
#[test]
fn the_eleventh_error_in_a_row_ends_the_thread() {
    let running = start(vec![desk()], |script| script.video = Video::Broken(11));
    wait("the thread to end", &running, || running.thread.is_finished());
    assert_eq!(running.frames.try_iter().count(), 0);
    assert_eq!(calls("desk open -"), 1);
    running.stop();
}

/// The frame-rate limit is that of the source on screen: it changes with a
/// switch and with a rate that is applied while the source runs.
#[test]
fn the_limit_follows_the_active_source() {
    let mut config = AppConfig { devices: vec![desk(), game()], ..Default::default() };
    config.pipeline.fps = 5;
    let running = start_config(config, |script| script.video = Video::Pictures);
    let time_for = |count: usize| {
        let (began, before) = (Instant::now(), script().pictures);
        wait("pictures", &running, || script().pictures >= before + count);
        began.elapsed()
    };
    // VNC follows the general limit: three more pictures take 0.6 s.
    time_for(1);
    assert!(time_for(3) > Duration::from_millis(400));

    // GameStream asks for 60 itself. At 5 per second 20 would take 4 s.
    switch(&running, 1);
    wait_calls(&running, "game open -", 1);
    assert!(time_for(20) < Duration::from_secs(2));

    // Its rate is lowered while it runs: the general limit holds again.
    let mut slow = game();
    slow.gamestream.as_mut().expect("a GameStream source").fps = 1;
    apply(&running, vec![slow]);
    wait_calls(&running, "game open -", 2);
    time_for(1);
    assert!(time_for(3) > Duration::from_millis(400));
    running.stop();
}

// ---------------------------------------------------------------------
// The frame-rate limit, with made-up times instead of waiting
// ---------------------------------------------------------------------

/// What reading a list of pictures came to. All times are in ms.
struct Paced {
    /// When each picture was finished.
    done: Vec<f64>,
    /// How long the loop waited after each.
    waits: Vec<f64>,
    /// How many pictures were queued after each.
    queued: Vec<usize>,
}

impl Paced {
    /// Pictures per second from picture `from` to the last.
    fn rate(&self, from: usize) -> f64 {
        let last = self.done.len() - 1;
        (last - from) as f64 * 1000.0 / (self.done[last] - self.done[from])
    }
}

/// A pause without a picture is nothing to make up for: the limit starts anew
/// instead of letting the next pictures through in a burst.
#[test]
fn after_errors_or_a_pause_no_time_is_made_up() {
    let pauses: [(&str, fn()); 2] = [
        ("three errors", || script().video = Video::Broken(3)),
        ("no picture", || {
            script().video = Video::Nothing;
            std::thread::sleep(Duration::from_millis(400));
            script().video = Video::Pictures;
        }),
    ];
    for (name, pause) in pauses {
        let mut config = AppConfig { devices: vec![desk()], ..Default::default() };
        config.pipeline.fps = 20;
        let running = start_config(config, |script| script.video = Video::Pictures);
        wait("a picture", &running, || script().pictures > 0);
        pause();
        let before = script().pictures;
        wait("the next picture", &running, || script().pictures > before);
        let began = Instant::now();
        wait("six more", &running, || script().pictures > before + 6);
        // About 250 ms; with 250 ms made up, about 50 ms.
        assert!(began.elapsed() > Duration::from_millis(150), "{name}: {:?}", began.elapsed());
        running.stop();
    }
}

/// The higher of `pipeline.fps` and the source's own rate, if it has one.
#[test]
fn a_higher_rate_of_the_source_lifts_the_limit() {
    let stream = |fps| {
        let mut device = game();
        device.gamestream = Some(GameStreamConfig { fps, ..Default::default() });
        device
    };
    let card = |target_fps| ConfigDevice { target_fps, ..ConfigDevice::with_defaults("card", "/dev/null") };
    let rows = [
        ("no source", 60, None, 60),
        ("stream, higher", 60, Some(stream(120)), 120),
        ("stream, lower", 60, Some(stream(30)), 60),
        ("card, higher", 30, Some(card(Some(60))), 60),
        ("card, lower", 60, Some(card(Some(30))), 60),
        ("card, not set", 30, Some(card(None)), 30),
        // Sources saved before December 2026 carry a 60 that nobody chose.
        ("VNC", 30, Some(ConfigDevice { target_fps: Some(60), ..desk() }), 30),
        ("SPICE", 30, Some(ConfigDevice { spice: Some(Default::default()), ..card(Some(60)) }), 30),
        ("RDP", 30, Some(ConfigDevice { rdp: Some(Default::default()), ..card(Some(60)) }), 30),
    ];
    for (name, pipeline_fps, source, expected) in rows {
        assert_eq!(crate::capture_loop::frame_rate_limit(pipeline_fps, source.as_ref()), expected, "{name}");
    }
}

const LIMIT_60: Duration = Duration::from_nanos(16_666_667);

/// Read pictures that arrive at the given times, like the capture loop does:
/// wait for the picture, work `work(n)` ms on it, then wait as `pace` says,
/// `oversleep` ms too long each time.
fn read_paced(arrivals: &[f64], work: impl Fn(usize) -> f64, oversleep: f64) -> Paced {
    let mut due = None;
    let start = Instant::now();
    let mut now = 0.0f64;
    let mut out = Paced { done: Vec::new(), waits: Vec::new(), queued: Vec::new() };
    for (n, arrival) in arrivals.iter().enumerate() {
        now = now.max(*arrival) + work(n);
        let wait = pace_step(&mut due, start, now);
        out.done.push(now);
        if wait > 0.0 {
            now += wait + oversleep;
        }
        out.waits.push(wait);
        out.queued.push(arrivals[n + 1..].iter().take_while(|a| **a <= now).count());
    }
    out
}

/// Pictures that are all there from the start.
fn all_ready(count: usize) -> Vec<f64> {
    vec![0.0; count]
}

#[test]
fn a_fast_source_is_held_at_the_limit() {
    let paced = read_paced(&all_ready(600), |_| 5.0, 0.0);
    let rate = paced.rate(0);
    assert!((59.9..62.0).contains(&rate), "{rate}");
}

#[test]
fn the_limit_comes_back_after_one_slow_frame() {
    let paced = read_paced(&all_ready(600), |n| if n == 10 { 40.0 } else { 5.0 }, 0.0);
    let rate = paced.rate(30);
    assert!((59.9..62.0).contains(&rate), "{rate}");
}

#[test]
fn only_250_ms_of_a_very_long_frame_are_made_up() {
    let paced = read_paced(&all_ready(600), |n| if n == 10 { 2000.0 } else { 5.0 }, 0.0);
    // 250 ms at 11 ms saved per picture are 22 or 23 pictures.
    let without_wait = paced.waits[10..].iter().take_while(|w| **w == 0.0).count();
    assert!((15..=25).contains(&without_wait), "{without_wait}");
    let rate = paced.rate(40);
    assert!((59.9..62.0).contains(&rate), "{rate}");
}

#[test]
fn a_source_on_time_never_waits() {
    // Up to 1 ms early or late, starting with the worst pair.
    let jitter = [1.0, -1.0, 0.0, 0.7, -0.4, 1.0, 1.0, -1.0, -1.0, 0.2];
    let arrivals: Vec<f64> = (0..3000).map(|n| 20.0 + n as f64 * 1000.0 / 60.0 + jitter[n % 10]).collect();
    let paced = read_paced(&arrivals, |_| 3.0, 0.0);
    assert_eq!(paced.waits.iter().position(|w| *w > 0.0), None);
}

#[test]
fn sleeping_too_long_does_not_lower_the_rate() {
    let paced = read_paced(&all_ready(600), |_| 5.0, 0.2);
    let rate = paced.rate(0);
    assert!((59.9..62.0).contains(&rate), "{rate}");
}

/// GameStream keeps 8 pictures; one more and the picture breaks.
#[test]
fn a_source_slightly_above_the_limit_never_fills_its_queue() {
    let mut arrivals: Vec<f64> = (0..20_000).map(|n| 20.0 + n as f64 * 1000.0 / 60.02).collect();
    // One early picture, and a hiccup of 100 ms while reading another.
    arrivals[50] -= 6.0;
    let paced = read_paced(&arrivals, |n| if n == 5000 { 100.0 } else { 3.0 }, 0.1);
    let most = paced.queued.iter().max().copied();
    assert!(most <= Some(8), "{most:?}");
    assert!(paced.queued[5100..].iter().all(|q| *q == 0), "the queue stays filled");
}

/// One call of the real calculation, in ms since `start`.
fn pace_step(due: &mut Option<Instant>, start: Instant, now: f64) -> f64 {
    let now = start + Duration::from_secs_f64(now / 1000.0);
    let (wait, next) = crate::capture_loop::pace(*due, now, crate::capture_loop::pacing_interval(LIMIT_60));
    *due = Some(next);
    wait.as_secs_f64() * 1000.0
}
