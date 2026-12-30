//! The capture loop against a scripted source: when it opens, waits, parks
//! and switches, and what it tells the window. The rows are those of the
//! plan of story 11.1. The real drivers have their own tests.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use core_pipeline::buffer_pool::{FramePool, DEFAULT_POOL_CAPACITY};
#[cfg(feature = "audio")]
use core_pipeline::sound_convert::{PLAYER_RATE, SampleKind, SoundFormat};
#[cfg(feature = "audio")]
use core_pipeline::sound_feed::SoundFeed;
use core_pipeline::{CaptureError, RgbaOutcome, VideoCaptureProvider};
use pouncelot_types::PoolBuffer;
use device_manager::{AppConfig, ConfigDevice};
use pouncelot_config::{GameStreamConfig, VncConfig};
use windowing::live_apply::CaptureCommand;
use windowing::VmAction;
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

/// What one read of a scripted capture card gives.
#[derive(Clone, Copy, PartialEq)]
enum Read {
    Error,
    NoPicture,
    Picture,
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
    /// The next end asks for the next session at once.
    end_at_once: bool,
    calls: Vec<String>,
    /// Pictures read so far.
    pictures: usize,
    /// Opening a card fails with the error "scripted".
    card_fails: bool,
    /// That many more card opens fail with the error "scripted", then
    /// they succeed again.
    card_fails_times: usize,
    /// While such an open fails, remove this path: the card goes away
    /// mid-try. `None` leaves the path where it is.
    card_unplugs_on_fail: Option<String>,
    /// The path to replug while the last of `card_fails_times` fails.
    card_replugs_on_last_fail: Option<String>,
    /// What the card gives on its next reads; looked at before `video`.
    reads: VecDeque<Read>,
    /// Ready sound per source name, which `Fake::audio` hands out (feature
    /// `audio`; rows W4 and W7 of plan T9). A Vec, because `new` is a
    /// const fn and a HashMap cannot be built in a const fn.
    #[cfg(feature = "audio")]
    sounds: Vec<(String, Arc<core_pipeline::sound_feed::SoundFeed>)>,
}

impl Script {
    const fn new() -> Self {
        Self {
            opens: VecDeque::new(),
            video: Video::Nothing,
            settles: false,
            idle_settles: false,
            idle_status: None,
            end: (false, None),
            end_at_once: false,
            calls: Vec::new(),
            pictures: 0,
            card_fails: false,
            card_fails_times: 0,
            card_unplugs_on_fail: None,
            card_replugs_on_last_fail: None,
            reads: VecDeque::new(),
            #[cfg(feature = "audio")]
            sounds: Vec::new(),
        }
    }
}

/// Gives `name` the ready sound `feed`, replacing what it had (feature
/// `audio`); `Fake::audio` hands it out from the turn on.
#[cfg(feature = "audio")]
fn give_sound(name: &str, feed: Arc<SoundFeed>) {
    let mut script = script();
    match script.sounds.iter_mut().find(|(n, _)| n == name) {
        Some(slot) => slot.1 = feed,
        None => script.sounds.push((name.to_string(), feed)),
    }
}

static SCRIPT: Mutex<Script> = Mutex::new(Script::new());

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
            if let Some(read) = script.reads.pop_front() {
                return match read {
                    Read::Error => RgbaOutcome::Failed("scripted".to_string()),
                    Read::NoPicture => RgbaOutcome::NoFrame,
                    Read::Picture => {
                        script.pictures += 1;
                        RgbaOutcome::Frame(1, 1, vec![255; 4])
                    }
                };
            }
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
        let mut script = script();
        let (parks, status) = script.end.clone();
        let at_once = std::mem::take(&mut script.end_at_once);
        SessionEnd { parks, status, reason: "scripted".to_string(), at_once }
    }

    fn password_saved(&mut self) {
        self.call("password");
    }

    fn change_vm(&mut self, vm: &str, action: VmAction) {
        self.call(&format!("change {action:?} {vm}"));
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

    /// Hands out the scripted ready sound for this source (rows W4, W7):
    /// the loop sees the same feed every turn, as a source that converted
    /// its sound already would. The hand-out doubles as the loop-turn
    /// counter the sound tests wait on — the loop is one thread, so the
    /// second hand-out after a change proves the turn that ran the change
    /// is over.
    #[cfg(feature = "audio")]
    fn audio(&self) -> Option<crate::network_feed::StreamAudio<'_>> {
        let feed = script().sounds.iter().find(|(n, _)| n == &self.name).map(|(_, f)| Arc::clone(f))?;
        self.call("audio");
        Some(crate::network_feed::StreamAudio {
            name: &self.name,
            sound: crate::network_feed::StreamSound::Ready(feed),
        })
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
        *script = Script::new();
        prepare(&mut script);
    }
    #[cfg(target_os = "linux")]
    {
        TestLoop::start_with_card(config, 0, fake_for, cards::open_fake_card)
    }
    #[cfg(not(target_os = "linux"))]
    {
        TestLoop::start_with(config, 0, fake_for)
    }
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

/// All the capture-problem lines the window was sent, in order; `None` takes
/// the line away.
fn problems(running: &TestLoop) -> Vec<Option<String>> {
    let problem = |sent| match sent {
        Sent::Problem(problem) => Some(problem),
        _ => None,
    };
    running.sent().into_iter().filter_map(problem).collect()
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

/// An end that asks for it (a VM found paused) opens the next session with no
/// countdown; only its status is shown. A later end counts down as before.
#[test]
fn an_end_at_once_opens_again_without_a_countdown() {
    let counts_down = |status: &NetworkFeedStatus| matches!(status, Reconnecting { .. });
    let running = start(vec![desk()], |script| {
        script.end = (false, Some(VmStopped));
        script.end_at_once = true;
    });
    wait_calls(&running, "desk open -", 1);
    script().video = Video::Ended;
    wait_calls(&running, "desk open -", 2);
    let seen = shown(&running);
    assert!(seen.contains(&VmStopped) && !seen.iter().any(counts_down), "{seen:?}");
    script().video = Video::Ended;
    wait_calls(&running, "desk open -", 3);
    assert!(shown(&running).iter().any(counts_down));
    running.stop();
}

/// The session opened at once cannot open at all: its reason shows and
/// nothing more is tried.
#[test]
fn a_failed_open_at_once_is_shown_and_parks() {
    let running = start(vec![desk()], |script| {
        script.end = (false, Some(VmStopped));
        script.end_at_once = true;
    });
    wait_calls(&running, "desk open -", 1);
    {
        let mut script = script();
        script.opens.push_back(Park(LoginRefused));
        script.video = Video::Ended;
    }
    wait_calls(&running, "desk open -", 2);
    wait("the reason", &running, || shown(&running).contains(&LoginRefused));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(calls("desk open -"), 2);
    running.stop();
}

/// A "Start VM" or "Resume VM" click goes to the running source, once, and after a switch
/// to the new one, which decides by the VM's name.
#[test]
fn a_vm_click_goes_once_to_the_current_source() {
    let running = start(vec![desk(), game()], |_| {});
    wait_shown(&running, &[Connecting]);
    settle();
    let ask = |vm: &str, action: VmAction| {
        let command = CaptureCommand::ChangeVm { vm: vm.to_string(), action };
        running.commands.send(command).expect("the loop runs");
    };
    assert!(script().calls.iter().all(|call| !call.contains(" change ")));
    ask("r/p/vm", VmAction::Start);
    wait_calls(&running, "desk change Start r/p/vm", 1);
    // Sent right behind the switch: the two keep their order.
    switch(&running, 1);
    ask("r/p/late", VmAction::Resume);
    wait_calls(&running, "game change Resume r/p/late", 1);
    settle();
    assert_eq!(script().calls.iter().filter(|call| call.contains(" change ")).count(), 2);
    running.stop();
}

/// Rows A and D: a stream that runs on opening is shown at once, starts the
/// waits over, and its end goes straight to the countdown.
#[test]
fn a_running_stream_shows_at_once_and_its_end_only_counts_down() {
    let running = start(vec![game()], |script| script.opens.push_back(Retry(VmStopped)));
    let first = [Connecting, VmStopped, retrying(1, 1), Connecting, Streaming];
    wait_shown(&running, &first);
    script().video = Video::Ended;
    wait_shown(&running, &[&first[..], &[retrying(1, 1), Connecting, Streaming]].concat());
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
    wait_shown(&running, &[Connecting, not_paired(), retrying(1, 1), Connecting, Streaming]);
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
    // Both waits start over at the first attempt: the settled session reset
    // the backoff. The countdown now ends in "Connecting…", so the two waits
    // are no longer collapsed into one by dedup (plan T12b item 6.7).
    assert_eq!(waits.collect::<Vec<_>>(), [retrying(1, 1), retrying(1, 1)], "the second wait starts over");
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
    assert_eq!(shown(&running), [Connecting, VmStopped, retrying(1, 1), Connecting]);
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
    // The retries restart after the password save; "Connecting…" is the last
    // thing shown while the new attempt runs (plan T12b item 6.7).
    assert_eq!(statuses.last(), Some(&Connecting));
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
    wait_shown(&running, &[Connecting, VmStopped, retrying(1, 1), Connecting]);
    running.app_picks.send("Chess".to_string()).expect("the loop runs");
    wait_calls(&running, "desk open -", 2);
    assert_eq!(calls("desk cancel"), 0);
    assert_eq!(shown(&running), [Connecting, VmStopped, retrying(1, 1), Connecting]);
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
    wait_shown(&running, &[Connecting, VmStopped, retrying(1, 1), Connecting, LoginRefused]);
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(calls("desk open -"), 2);
    // The parked message is the last thing shown — "Connecting…" does not
    // hide it (plan T12b item 6.7).
    assert_eq!(shown(&running).last(), Some(&LoginRefused));
    running.stop();
}

/// Item 6.7: the countdown ends in "Connecting…" while the attempt runs, and
/// stays until the attempt's result replaces it.
#[test]
fn reconnect_shows_connecting_while_the_attempt_runs() {
    // A source that does not stream at once: after the countdown, "Connecting…"
    // is on screen for the whole attempt and after it — until the first
    // picture proves the session.
    let running = start(vec![desk()], |script| script.opens.push_back(Retry(VmStopped)));
    wait_shown(&running, &[Connecting, VmStopped, retrying(1, 1), Connecting]);
    settle();
    assert_eq!(shown(&running), [Connecting, VmStopped, retrying(1, 1), Connecting]);
    script().video = Video::Pictures;
    wait("pictures", &running, || running.frames.try_iter().count() > 0);
    wait("streaming", &running, || shown(&running).contains(&Streaming));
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

/// Row H: a network source whose session fails 11 times is like one whose
/// stream ended — the driver decides, then the usual retries follow. The
/// thread lives on and opens the source again by itself; no capture
/// problem text is ever sent.
#[test]
fn eleven_errors_in_a_row_end_the_session_of_a_network_source() {
    let running = start(vec![desk()], |script| {
        script.end = (false, Some(VmStopped));
        script.video = Video::Broken(11);
    });
    wait_calls(&running, "desk ended", 1);
    assert!(!running.thread.is_finished(), "the thread lives on");
    assert_eq!(calls("desk ended"), 1, "the driver decides once");
    // The reopened source's first picture is the proof, so it shows too.
    wait_shown(&running, &[Connecting, VmStopped, retrying(1, 1), Connecting, Streaming]);
    wait("it opens again by itself", &running, || calls("desk open -") >= 2);
    assert!(
        problems(&running).iter().all(|problem| problem.is_none()),
        "no capture problem text: {:?}",
        problems(&running)
    );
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
    // VNC follows the general limit: three more pictures take up to 0.6 s.
    // The bound is well under that on purpose: when this thread is late, the
    // first of the three can come at once, which leaves two gaps (0.4 s).
    // At 60 a second they would take 0.05 s, so the limits stay apart.
    time_for(1);
    assert!(time_for(3) > Duration::from_millis(250));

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
    // 250 ms: see above.
    assert!(time_for(3) > Duration::from_millis(250));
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

// ---------------------------------------------------------------------
// Plan T9 (rows W4, W7): ready sound through the loop
// ---------------------------------------------------------------------
//
// The player is the pipeline's test playback (feature `test-support` of
// core_pipeline), which is never started, so no sound device is touched.
// The test is the source: it starts a `SoundFeed` and writes into it, and
// reads back what the player would play. Registration is watched through
// the "audio" hand-outs `Fake::audio` records — the loop is one thread,
// so the second hand-out after a change proves the turn that ran the
// change is over; never a sleep.

/// The loop's audio pipeline (feature `audio`).
#[cfg(feature = "audio")]
fn pipeline(running: &TestLoop) -> std::sync::MutexGuard<'_, core_pipeline::audio::AudioPipeline> {
    running.audio.lock().expect("the audio pipeline is not poisoned")
}

/// 16-bit 48 kHz stereo, the format the tests write into their feeds.
#[cfg(feature = "audio")]
fn feed_format() -> SoundFormat {
    SoundFormat::new(SampleKind::I16, 2, PLAYER_RATE).expect("a valid format")
}

/// Little-endian bytes of `samples`, as a source writes them into a feed.
#[cfg(feature = "audio")]
fn le_bytes(samples: &[i16]) -> Vec<u8> {
    samples.iter().flat_map(|s| s.to_le_bytes()).collect()
}

/// Distinct samples for one feed; the seed keeps two feeds' sound apart.
#[cfg(feature = "audio")]
fn samples(seed: i16) -> Vec<i16> {
    (0..480).map(|i| (i as i32 * 37 + i32::from(seed)) as i16).collect()
}

/// What the player would play now; silence when it has none.
#[cfg(feature = "audio")]
fn heard(running: &TestLoop, len: usize) -> Vec<i16> {
    let mut out = vec![0i16; len];
    pipeline(running).read_test_playback(&mut out);
    out
}

/// Waits until the feed handed out now is registered: the hand-out that
/// follows the change proves the registering turn is over (feature
/// `audio`; the loop is one thread).
#[cfg(feature = "audio")]
fn wait_registered(running: &TestLoop) {
    let handouts = calls("game audio");
    wait("the feed to be registered", running, || calls("game audio") >= handouts + 2);
}

/// Rows W4, W7: a source hands a ready feed through the loop; the player
/// reads exactly the samples the test (the source) wrote, bit for bit.
#[cfg(feature = "audio")]
#[test]
fn a_ready_feed_is_played_by_the_player() {
    let feed = Arc::new(SoundFeed::new());
    let running = start(vec![game()], |script| script.video = Video::Pictures);
    wait_calls(&running, "game open -", 1);
    // The player before any sound exists: registering the feed puts its
    // ring into the player, and a real switch empties the ring (row W6),
    // so the test writes only once the registration ran.
    pipeline(&running).add_test_playback();
    give_sound(GAME, Arc::clone(&feed));
    wait_registered(&running);

    // The test is the source: start the feed and write 16-bit 48 kHz
    // stereo; the player must give exactly these samples back.
    let want = samples(11);
    feed.start(feed_format());
    feed.write(&le_bytes(&want));
    wait("the player to read the feed's sound", &running, || heard(&running, want.len()) == want);
    running.stop();
}

/// Rows W4, W7: switching to another source gives silence, what is
/// written into the old feed afterwards is not heard (it was stopped),
/// and switching back with a NEW feed plays only the new one's sound.
#[cfg(feature = "audio")]
#[test]
fn switching_away_gives_silence_and_a_new_feed_plays_only_itself() {
    let first = Arc::new(SoundFeed::new());
    let running = start(vec![game(), desk()], |script| script.video = Video::Pictures);
    wait_calls(&running, "game open -", 1);
    pipeline(&running).add_test_playback();
    give_sound(GAME, Arc::clone(&first));
    wait_registered(&running);

    let want = samples(11);
    first.start(feed_format());
    first.write(&le_bytes(&want));
    wait("the player to read the game's sound", &running, || heard(&running, want.len()) == want);

    // Switch to the desk source: the player goes silent, and the old feed
    // is stopped — a write into it is ignored, so nothing is heard.
    switch(&running, 1);
    wait_calls(&running, "desk open -", 1);
    // Enough turns for the game session's cleanup, which runs within the
    // switch or the turn right after it.
    let before = script().pictures;
    wait("the switch to settle", &running, || script().pictures >= before + 3);
    assert!(heard(&running, want.len()).iter().all(|&s| s == 0), "the player gives silence");
    first.write(&le_bytes(&want));
    assert_eq!(first.ring_buffer().available(), 0, "the old feed must be stopped");
    assert!(heard(&running, want.len()).iter().all(|&s| s == 0), "the old feed's sound is not heard");

    // Switch back with a NEW feed: only the new one's sound plays.
    let second = Arc::new(SoundFeed::new());
    give_sound(GAME, Arc::clone(&second));
    switch(&running, 0);
    wait_calls(&running, "game open -", 2);
    wait_registered(&running);
    let want2 = samples(29);
    second.start(feed_format());
    second.write(&le_bytes(&want2));
    wait("the player to read the new feed's sound", &running, || heard(&running, want2.len()) == want2);
    first.write(&le_bytes(&want));
    assert!(heard(&running, want2.len()).iter().all(|&s| s == 0), "only the new feed plays");
    running.stop();
}

/// Rows W4, W7: the same source gets a new feed while it runs (a
/// reconnect): the player follows the new feed, and the old one is
/// silent — a write into it is ignored.
#[cfg(feature = "audio")]
#[test]
fn a_reconnect_with_a_new_feed_is_followed_by_the_player() {
    let first = Arc::new(SoundFeed::new());
    let running = start(vec![game()], |script| script.video = Video::Pictures);
    wait_calls(&running, "game open -", 1);
    pipeline(&running).add_test_playback();
    give_sound(GAME, Arc::clone(&first));
    wait_registered(&running);

    let want = samples(11);
    first.start(feed_format());
    first.write(&le_bytes(&want));
    wait("the player to read the first feed's sound", &running, || heard(&running, want.len()) == want);

    // The source reconnects: a new feed for the same name.
    let second = Arc::new(SoundFeed::new());
    give_sound(GAME, Arc::clone(&second));
    wait_registered(&running);

    // The old feed is stopped: a write into it is ignored.
    first.write(&le_bytes(&want));
    assert_eq!(first.ring_buffer().available(), 0, "the old feed must be stopped");

    let want2 = samples(29);
    second.start(feed_format());
    second.write(&le_bytes(&want2));
    wait("the player to read the new feed's sound", &running, || heard(&running, want2.len()) == want2);
    running.stop();
}

/// Row W4: an unchanged feed is not registered again — its unread sound
/// survives many turns of the loop (the player never started, so nothing
/// reads it); registering it again would empty the ring (row W6) and lose
/// the sound.
#[cfg(feature = "audio")]
#[test]
fn an_unchanged_feed_is_not_registered_again() {
    let feed = Arc::new(SoundFeed::new());
    let running = start(vec![game()], |script| script.video = Video::Pictures);
    wait_calls(&running, "game open -", 1);
    pipeline(&running).add_test_playback();
    give_sound(GAME, Arc::clone(&feed));
    wait_registered(&running);

    // Unread sound: the test is the only writer, the player never runs.
    let want = samples(11);
    feed.start(feed_format());
    feed.write(&le_bytes(&want));

    // Many turns of the loop with the same feed handed out every time.
    let before = script().pictures;
    wait("many turns to pass", &running, || script().pictures >= before + 50);

    assert_eq!(heard(&running, want.len()), want, "the unread sound must survive the turns");
    running.stop();
}

/// Rows W4, W7: the source ends — its sound goes with the session, as a
/// real session's channel would — and the player is silent; the feed was
/// stopped, so a write into it is ignored.
#[cfg(feature = "audio")]
#[test]
fn ending_the_source_gives_silence() {
    let feed = Arc::new(SoundFeed::new());
    let running = start(vec![game()], |script| script.video = Video::Pictures);
    wait_calls(&running, "game open -", 1);
    pipeline(&running).add_test_playback();
    give_sound(GAME, Arc::clone(&feed));
    wait_registered(&running);

    let want = samples(11);
    feed.start(feed_format());
    feed.write(&le_bytes(&want));
    wait("the player to read the feed's sound", &running, || heard(&running, want.len()) == want);

    // The session ends and the sound goes with it.
    {
        let mut script = script();
        script.video = Video::Ended;
        script.end = (true, Some(VmStopped));
        script.sounds.clear();
    }
    wait_calls(&running, "game ended", 1);
    // The cleanup runs on a turn after the end — the driver still runs,
    // but has no sound any more — and the loop keeps turning while parked.
    wait(
        "the session to be cleaned up",
        &running,
        || pipeline(&running).active_device_name().map(str::to_string) != Some(GAME.to_string()),
    );
    assert!(heard(&running, want.len()).iter().all(|&s| s == 0), "the player gives silence");
    feed.write(&le_bytes(&want));
    assert_eq!(feed.ring_buffer().available(), 0, "the feed must be stopped");
    assert!(heard(&running, want.len()).iter().all(|&s| s == 0), "a write into the stopped feed is not heard");
    running.stop();
}

/// Rows W4, W7: the last source is removed — the loop goes idle, the
/// sound is unregistered and stopped, and the player is silent.
#[cfg(feature = "audio")]
#[test]
fn removing_the_last_source_gives_silence() {
    let feed = Arc::new(SoundFeed::new());
    let running = start(vec![game()], |script| script.video = Video::Pictures);
    wait_calls(&running, "game open -", 1);
    pipeline(&running).add_test_playback();
    give_sound(GAME, Arc::clone(&feed));
    wait_registered(&running);

    let want = samples(11);
    feed.start(feed_format());
    feed.write(&le_bytes(&want));
    wait("the player to read the feed's sound", &running, || heard(&running, want.len()) == want);

    // The window removes the last source: the loop goes idle.
    apply(&running, vec![]);
    wait(
        "the idle state",
        &running,
        || pipeline(&running).active_device_name().map(str::to_string) != Some(GAME.to_string()),
    );
    assert!(heard(&running, want.len()).iter().all(|&s| s == 0), "the player gives silence");
    feed.write(&le_bytes(&want));
    assert_eq!(feed.ring_buffer().available(), 0, "the feed must be stopped");
    running.stop();
}

// ---------------------------------------------------------------------
// The scripted capture card (plan T5e): lost, back, chosen again
// ---------------------------------------------------------------------

/// Linux only, for the same reason as
/// `a_switch_that_fails_leaves_the_source_as_it_was`: elsewhere the claim
/// would land in the real settings folder.
#[cfg(target_os = "linux")]
mod cards {
    use core_pipeline::capture_types::{TargetSpec as V4l2TargetSpec, V4l2Controls};
    use core_pipeline::{VideoCapture, VideoCaptureProvider};

    use super::*;

    /// The message for a card whose device path is gone: plugged in, it
    /// comes back by itself (plan T8c).
    const NOT_CONNECTED: &str = "card is not connected — plug it in and it comes back by itself";
    /// The message for a card whose path is still there but that stopped:
    /// only a new plug-in or a new choice brings it back.
    const STOPPED_WORKING: &str = "card stopped working — plug it in again, or choose it again";
    /// The message for a card that cannot be opened for another reason.
    const CANT_OPEN: &str = "Can't open card: scripted";
    /// The message for a card that keeps disconnecting: too many automatic
    /// returns within the window — a loose cable. Only a choice by hand
    /// brings it back (plan T8c, row L).
    const KEEPS_DISCONNECTING: &str =
        "card keeps disconnecting — check its cable, then choose it again";

    /// A capture card whose device path really exists: a file in a temp
    /// folder. `unplug` renames it away — the old file, and its node, stays
    /// alive until this goes out of scope — and `plug` writes a new file,
    /// so a plug-in is always a new node, even while the old one is still
    /// in use (devtmpfs never reuses inode numbers; a rename keeps this
    /// test as strict).
    struct CardPath {
        dir: tempfile::TempDir,
        /// The name the next `unplug` renames the card to; every unplug
        /// takes a fresh one, so no two unplugged files share a name.
        next_gone: std::cell::Cell<usize>,
        path: String,
    }

    impl CardPath {
        fn new() -> Self {
            let dir = tempfile::TempDir::new().expect("a temp folder for the card path");
            let path = dir.path().join("card");
            std::fs::write(&path, b"").expect("the card path can be written");
            Self {
                dir,
                next_gone: std::cell::Cell::new(0),
                path: path.to_string_lossy().into_owned(),
            }
        }

        /// The card the tests choose: named "card", its by-id path is this file.
        fn device(&self) -> ConfigDevice {
            ConfigDevice::with_defaults("card", &self.path)
        }

        /// The card is unplugged: its path is gone. The old file is renamed
        /// away and kept until this goes out of scope, so its node cannot
        /// come back.
        fn unplug(&self) {
            let n = self.next_gone.get();
            self.next_gone.set(n + 1);
            let gone = self.dir.path().join(format!("gone-{n}"));
            std::fs::rename(&self.path, &gone).expect("the card path is there");
        }

        /// The card is plugged back in: its path exists again, as a new
        /// node.
        fn plug(&self) {
            std::fs::write(&self.path, b"").expect("the card path can be written");
        }

        /// Unplugged and plugged in again before anything looks: the path
        /// holds a new node while the old one is still alive.
        fn replug(&self) {
            self.unplug();
            self.plug();
        }
    }

    /// The scripted card: its reads are the script's, and when it closes the
    /// window learns whether the capture closed before its lock.
    struct FakeCard {
        inner: FakeVideo,
        path: String,
    }

    impl VideoCaptureProvider for FakeCard {
        fn next_frame(&mut self) -> Result<Option<PoolBuffer>, CaptureError> {
            self.inner.next_frame()
        }

        fn next_frame_rgba(&mut self) -> RgbaOutcome {
            self.inner.next_frame_rgba()
        }

        fn is_end_of_stream(&self) -> bool {
            self.inner.is_end_of_stream()
        }

        fn waits_for_frames(&self) -> bool {
            self.inner.waits_for_frames()
        }
    }

    impl Drop for FakeCard {
        fn drop(&mut self) {
            // The capture must close before its lock is freed: when the claim
            // is still held here, the card closed first.
            let held = device_manager::claims::try_claim(&self.path).is_err();
            script().calls.push(format!(
                "card closed, {}",
                if held { "lock held" } else { "lock free" }
            ));
        }
    }

    /// Opens the scripted card: records the call, and gives either the error
    /// or a capture around a [`FakeCard`].
    pub(crate) fn open_fake_card(
        path: &str,
        _target: V4l2TargetSpec,
        _controls: V4l2Controls,
    ) -> Result<VideoCapture, String> {
        script().calls.push("card open".to_string());
        let mut script = script();
        if script.card_fails {
            return Err("scripted".to_string());
        }
        if script.card_fails_times > 0 {
            script.card_fails_times -= 1;
            // The card may go away while the try fails: the path is removed
            // with the open, as a loose cable would.
            if let Some(path) = &script.card_unplugs_on_fail {
                let _ = std::fs::remove_file(path);
            }
            // Or it is replugged during the last failing try: a new node,
            // while the old one is kept so that it cannot be reused.
            if script.card_fails_times == 0 {
                if let Some(path) = script.card_replugs_on_last_fail.take() {
                    let _ = std::fs::rename(&path, format!("{path}-old"));
                    let _ = std::fs::write(&path, b"");
                }
            }
            return Err("scripted".to_string());
        }
        if script.video == Video::Ended {
            script.video = Video::Nothing;
        }
        Ok(VideoCapture::new_with_provider(
            Box::new(FakeCard { inner: FakeVideo, path: path.to_string() }),
            FramePool::new(DEFAULT_POOL_CAPACITY),
            60,
        ))
    }

    /// Starts the loop on the first of `devices` with a card-return setup
    /// the test drives: `delay` before each try, and the test plays the
    /// monitor by calling `check()` on the watch it gets back. Built like
    /// [`start`].
    fn start_returning(
        devices: Vec<ConfigDevice>,
        delay: Duration,
        setup: impl FnOnce(&mut Script),
    ) -> (TestLoop, device_manager::CardWatch) {
        std::env::remove_var("POUNCELOT_MOCK");
        let watch = device_manager::CardWatch::default();
        {
            let mut script = script();
            *script = Script::new();
            setup(&mut script);
        }
        let config = AppConfig { devices, ..Default::default() };
        let running = TestLoop::start_with_return(
            config,
            0,
            fake_for,
            open_fake_card,
            crate::capture_loop::CardReturn {
                watch: watch.clone(),
                delay,
            },
        );
        (running, watch)
    }

    /// The number of times `what` was sent as a capture problem.
    fn problem_count(running: &TestLoop, what: &str) -> usize {
        problems(running)
            .iter()
            .filter(|problem| problem.as_deref() == Some(what))
            .count()
    }

    /// Waits until `what` was sent as a capture problem, then checks that it
    /// was sent exactly once and nothing else since.
    fn wait_problem(running: &TestLoop, what: &str) {
        wait(&format!("the message '{what}'"), running, || {
            problem_count(running, what) >= 1
        });
        assert_eq!(
            problem_count(running, what),
            1,
            "exactly one '{what}': {:?}",
            problems(running)
        );
        assert!(
            problems(running).last() == Some(&Some(what.to_string())),
            "the message is the last problem: {:?}",
            problems(running)
        );
    }

    /// Waits for the message and for the card to close, which comes last.
    fn wait_lost(running: &TestLoop, what: &str) {
        wait_problem(running, what);
        wait_calls(running, "card closed, lock held", 1);
        // The lock is freed right after the capture.
        settle();
    }

    /// One loss-and-return cycle of the loose-cable tests: the card is
    /// unplugged until it stops giving pictures, the loss message shows and
    /// the path is watched, then it is plugged in and comes back by itself.
    fn lose_and_return(running: &TestLoop, path: &CardPath, watch: &device_manager::CardWatch) {
        let lost = problem_count(running, NOT_CONNECTED);
        let closed = calls("card closed, lock held");
        path.unplug();
        script().video = Video::Broken(11);
        wait("the loss message", running, || problem_count(running, NOT_CONNECTED) > lost);
        wait("the card to close", running, || calls("card closed, lock held") > closed);
        settle();
        wait("the path to be watched", running, || watch.is_watching());
        path.plug();
        script().video = Video::Pictures;
        let before = script().pictures;
        wait(
            "the card to come back by itself",
            running,
            || {
                watch.check();
                script().pictures > before
            },
        );
    }

    /// The loose cable brought the card back three times within the window
    /// and the fourth loss is the limit (plan T8c, row L): the "keeps
    /// disconnecting" message shows, the card closes, and nothing is watched
    /// any more.
    fn reach_the_limit(running: &TestLoop, path: &CardPath, watch: &device_manager::CardWatch) {
        for _ in 0..3 {
            lose_and_return(running, path, watch);
        }
        let closed = calls("card closed, lock held");
        path.unplug();
        script().video = Video::Broken(11);
        wait_problem(running, KEEPS_DISCONNECTING);
        wait("the card to close", running, || calls("card closed, lock held") > closed);
        settle();
        assert!(!watch.is_watching(), "a card past its limit is not watched");
    }

    /// Row A: a card that stops giving pictures is closed with its lock
    /// still held, says what to do, and the thread lives on. The path is
    /// gone, so the message is "not connected".
    #[test]
    fn a_lost_card_with_its_path_gone_says_it_is_not_connected() {
        let path = CardPath::new();
        let running = start(vec![path.device()], |script| script.video = Video::Pictures);
        wait("pictures", &running, || script().pictures > 0);
        path.unplug();
        {
            let mut script = script();
            script.video = Video::Broken(11);
        }
        wait_lost(&running, NOT_CONNECTED);
        assert!(!running.thread.is_finished(), "the thread lives on");
        assert!(running.sent().contains(&Sent::Stopped), "{:?}", running.sent());
        assert_eq!(running.statuses().last(), Some(&None), "{:?}", running.statuses());
        assert_eq!(apps(&running).last(), Some(&false), "{:?}", apps(&running));
        assert_eq!(calls("card closed, lock held"), 1, "{:?}", script().calls);
        assert_eq!(calls("card closed, lock free"), 0, "{:?}", script().calls);
        assert!(
            device_manager::claims::try_claim(&path.path).is_ok(),
            "the lock is freed after the card closed"
        );
        let sent = running.sent().len();
        let calls = script().calls.len();
        let pictures = script().pictures;
        settle();
        assert_eq!(running.sent().len(), sent, "nothing more is sent");
        assert_eq!(script().calls.len(), calls, "nothing more happens");
        assert_eq!(script().pictures, pictures, "the card is not read again");
        running.stop();
    }

    /// Row A: the same with the path still there — the message says the
    /// cable, not the plug.
    #[test]
    fn a_lost_card_with_its_path_there_says_it_stopped_working() {
        let path = CardPath::new();
        let running = start(vec![path.device()], |script| script.video = Video::Pictures);
        wait("pictures", &running, || script().pictures > 0);
        {
            let mut script = script();
            script.video = Video::Broken(11);
        }
        wait_lost(&running, STOPPED_WORKING);
        assert!(!running.thread.is_finished(), "the thread lives on");
        assert!(running.sent().contains(&Sent::Stopped), "{:?}", running.sent());
        assert_eq!(calls("card closed, lock held"), 1, "{:?}", script().calls);
        running.stop();
    }

    /// Row B: ten errors and then a picture are survived, and no message is
    /// shown; the card is not opened again.
    #[test]
    fn ten_errors_then_a_picture_show_nothing() {
        let path = CardPath::new();
        let running = start(vec![path.device()], |script| script.video = Video::Broken(10));
        wait("the first picture", &running, || script().pictures > 0);
        assert!(
            problems(&running).iter().all(|problem| problem.is_none()),
            "{:?}",
            problems(&running)
        );
        assert_eq!(calls("card open"), 1, "{:?}", script().calls);
        running.stop();
    }

    /// Row C: errors that are not in a row — a "no picture yet" between them
    /// — do not end the card, and it is not reopened.
    #[test]
    fn errors_not_in_a_row_do_not_end_the_card() {
        let path = CardPath::new();
        let running = start(vec![path.device()], |_| {});
        {
            let mut script = script();
            script.reads = std::iter::repeat(Read::Error)
                .take(10)
                .chain(std::iter::once(Read::NoPicture))
                .chain(std::iter::repeat(Read::Error).take(10))
                .chain(std::iter::once(Read::Picture))
                .collect();
        }
        wait("the picture", &running, || script().pictures > 0);
        assert!(
            problems(&running).iter().all(|problem| problem.is_none()),
            "{:?}",
            problems(&running)
        );
        assert_eq!(calls("card open"), 1, "{:?}", script().calls);
        running.stop();
    }

    /// Row D: while the card is lost, another source can be chosen: it
    /// opens, streams, and the message goes.
    #[test]
    fn another_source_can_be_chosen_while_the_card_is_lost() {
        let path = CardPath::new();
        let running = start(vec![path.device(), game()], |script| script.video = Video::Pictures);
        wait("pictures", &running, || script().pictures > 0);
        {
            let mut script = script();
            script.video = Video::Broken(11);
        }
        wait_problem(&running, STOPPED_WORKING);
        switch(&running, 1);
        wait_calls(&running, "game open -", 1);
        wait("Streaming", &running, || running.statuses().last() == Some(&Some(Streaming)));
        assert_eq!(problems(&running).last(), Some(&None), "{:?}", problems(&running));
        running.stop();
    }

    /// Row E: a lost card that is plugged back in can be chosen again: it
    /// opens, gives pictures, and the message goes.
    #[test]
    fn a_lost_card_can_be_chosen_again_when_it_is_back() {
        let path = CardPath::new();
        let running = start(vec![path.device()], |script| script.video = Video::Pictures);
        wait("pictures", &running, || script().pictures > 0);
        path.unplug();
        {
            let mut script = script();
            script.video = Video::Broken(11);
        }
        wait_problem(&running, NOT_CONNECTED);
        path.plug();
        let before = script().pictures;
        switch(&running, 0);
        wait_calls(&running, "card open", 2);
        wait("new pictures", &running, || script().pictures > before);
        assert_eq!(problems(&running).last(), Some(&None), "{:?}", problems(&running));
        running.stop();
    }

    /// V1: a card that gives pictures has a sound the loop stops when the
    /// card is lost. The capture is a do-nothing test capture (feature
    /// `test-support` of core_pipeline) registered under the card's name:
    /// after the loss its stream must be gone. No sound device is touched.
    #[cfg(feature = "audio")]
    #[test]
    fn a_lost_card_stops_the_cards_sound() {
        let path = CardPath::new();
        let running = start(vec![path.device()], |script| script.video = Video::Pictures);
        wait("pictures", &running, || script().pictures > 0);
        let audio = || running.audio.lock().expect("the audio pipeline is not poisoned");
        audio().add_test_capture("card", true);
        assert!(audio().has_capture_stream("card"), "the test capture is there");
        path.unplug();
        {
            let mut script = script();
            script.video = Video::Broken(11);
        }
        wait_lost(&running, NOT_CONNECTED);
        wait(
            "the card's sound to stop",
            &running,
            || !audio().has_capture_stream("card"),
        );
        running.stop();
    }

    /// V1: a card chosen again restarts its sound. A dead test stream is
    /// registered where the lost card's sound was: the restart closes it
    /// before it looks for a device, and stops there because the capture has
    /// no input device name — silence, never the default input. No sound
    /// device is touched.
    #[cfg(feature = "audio")]
    #[test]
    fn a_lost_card_chosen_again_restarts_its_sound() {
        let path = CardPath::new();
        let running = start(vec![path.device()], |script| script.video = Video::Pictures);
        wait("pictures", &running, || script().pictures > 0);
        path.unplug();
        {
            let mut script = script();
            script.video = Video::Broken(11);
        }
        // wait_lost: the loop has finished with the lost card, so the dead
        // stream registered now is only touched by the next choice.
        wait_lost(&running, NOT_CONNECTED);
        let audio = || running.audio.lock().expect("the audio pipeline is not poisoned");
        audio().add_test_capture("card", false);
        assert!(audio().has_capture_stream("card"), "the dead stream is there");
        path.plug();
        switch(&running, 0);
        wait(
            "the restart to close the dead stream",
            &running,
            || !audio().has_capture_stream("card"),
        );
        running.stop();
    }

    /// Row F: a lost card chosen again while it is still away fails to open:
    /// the message comes again and the thread stays idle; once it is back
    /// and the open works, the next choice gives pictures.
    #[test]
    fn a_lost_card_chosen_again_while_away_fails_and_later_works() {
        let path = CardPath::new();
        let running = start(vec![path.device()], |script| script.video = Video::Pictures);
        wait("pictures", &running, || script().pictures > 0);
        path.unplug();
        {
            let mut script = script();
            script.video = Video::Broken(11);
            script.card_fails = true;
        }
        wait_problem(&running, NOT_CONNECTED);
        switch(&running, 0);
        wait("the message again", &running, || problem_count(&running, NOT_CONNECTED) >= 2);
        assert!(
            device_manager::claims::try_claim(&path.path).is_ok(),
            "the lock is freed after the failed open"
        );
        assert!(!running.thread.is_finished(), "the thread lives on");
        {
            let mut script = script();
            script.card_fails = false;
            script.video = Video::Pictures;
        }
        path.plug();
        let before = script().pictures;
        switch(&running, 0);
        wait("pictures", &running, || script().pictures > before);
        assert_eq!(problems(&running).last(), Some(&None), "{:?}", problems(&running));
        running.stop();
    }

    /// Row G: a card whose stream ends goes like a lost card — message,
    /// thread lives, the picture is marked as stopped.
    #[test]
    fn a_card_whose_stream_ends_is_like_a_lost_card() {
        let path = CardPath::new();
        let running = start(vec![path.device()], |script| script.video = Video::Pictures);
        wait("pictures", &running, || script().pictures > 0);
        path.unplug();
        script().video = Video::Ended;
        wait_lost(&running, NOT_CONNECTED);
        assert!(!running.thread.is_finished(), "the thread lives on");
        assert!(running.sent().contains(&Sent::Stopped), "{:?}", running.sent());
        assert_eq!(calls("card closed, lock held"), 1, "{:?}", script().calls);
        running.stop();
    }

    /// Row I: a rejected switch shows its line briefly; when the card is
    /// lost within those three seconds, the lost message is still the last
    /// problem 3.5 s later.
    #[test]
    fn the_lost_message_survives_a_brief_rejection_line() {
        let path = CardPath::new();
        let other = CardPath::new();
        let _held = device_manager::claims::try_claim(&other.path).expect("hold the other claim");
        let mut other_device = other.device();
        other_device.name = "other".to_string();
        let running = start(vec![path.device(), other_device], |script| {
            script.video = Video::Pictures
        });
        wait("pictures", &running, || script().pictures > 0);
        switch(&running, 1);
        wait(
            "the rejection",
            &running,
            || problems(&running).iter().any(|problem| problem.as_deref() == Some("other is in use in another Pouncelot window")),
        );
        {
            let mut script = script();
            script.video = Video::Broken(11);
        }
        wait_problem(&running, STOPPED_WORKING);
        std::thread::sleep(Duration::from_millis(3500));
        assert_eq!(
            problems(&running).last(),
            Some(&Some(STOPPED_WORKING.to_string())),
            "the lost message is still the last problem: {:?}",
            problems(&running)
        );
        running.stop();
    }

    /// Row K: a card whose path does not exist at start-up says it is not
    /// connected and stays idle; once it is plugged in and chosen, pictures
    /// arrive.
    #[test]
    fn a_card_missing_at_start_says_it_is_not_connected() {
        let path = CardPath::new();
        path.unplug();
        let running = start(vec![path.device()], |script| script.card_fails = true);
        wait_problem(&running, NOT_CONNECTED);
        assert!(!running.thread.is_finished(), "the thread lives on");
        {
            let mut script = script();
            script.card_fails = false;
            script.video = Video::Pictures;
        }
        path.plug();
        let before = script().pictures;
        switch(&running, 0);
        wait("pictures", &running, || script().pictures > before);
        assert_eq!(problems(&running).last(), Some(&None), "{:?}", problems(&running));
        running.stop();
    }

    /// Row K: a card whose path exists but cannot be opened says why.
    #[test]
    fn a_card_that_cannot_be_opened_says_why() {
        let path = CardPath::new();
        let running = start(vec![path.device()], |script| script.card_fails = true);
        wait("the message", &running, || {
            problems(&running).iter().any(|problem| problem.as_deref() == Some(CANT_OPEN))
        });
        assert!(!running.thread.is_finished(), "the thread lives on");
        running.stop();
    }

    /// Plan T8c, row A: a lost card comes back by itself once it is plugged
    /// in: the monitor pass that sees the new node opens it again, the
    /// pictures run and the message goes — and no command was sent.
    #[test]
    fn a_lost_card_comes_back_when_plugged_in() {
        let path = CardPath::new();
        let (running, watch) = start_returning(vec![path.device()], Duration::ZERO, |script| {
            script.video = Video::Pictures;
        });
        wait("pictures", &running, || script().pictures > 0);
        path.unplug();
        script().video = Video::Broken(11);
        wait_lost(&running, NOT_CONNECTED);
        wait("the path to be watched", &running, || watch.is_watching());
        path.plug();
        script().video = Video::Pictures;
        let before = script().pictures;
        wait(
            "the card to come back by itself",
            &running,
            || {
                watch.check();
                script().pictures > before
            },
        );
        assert_eq!(problems(&running).last(), Some(&None), "{:?}", problems(&running));
        running.stop();
    }

    /// Plan T8c, row B: the path is replaced before the loss is noticed —
    /// the monitor may have seen nothing — and the card still comes back:
    /// the node at the path is not the one the card was opened on.
    #[test]
    fn a_card_replaced_before_the_loss_is_noticed_comes_back() {
        let path = CardPath::new();
        let (running, watch) = start_returning(vec![path.device()], Duration::ZERO, |script| {
            script.video = Video::Pictures;
        });
        wait("pictures", &running, || script().pictures > 0);
        // Unplugged and plugged in while the card still runs: the path
        // holds a new node, the old one alive in `gone`.
        path.replug();
        script().video = Video::Broken(11);
        wait_lost(&running, STOPPED_WORKING);
        wait("the path to be watched", &running, || watch.is_watching());
        script().video = Video::Pictures;
        let before = script().pictures;
        wait(
            "the card to come back",
            &running,
            || {
                watch.check();
                script().pictures > before
            },
        );
        assert_eq!(problems(&running).last(), Some(&None), "{:?}", problems(&running));
        running.stop();
    }

    /// Plan T8c, row C: the card stops working but its node stays: many
    /// monitor passes and a settle later it is still not opened again, and
    /// the message says the card itself stopped.
    #[test]
    fn a_card_that_stops_on_its_same_node_stays_lost() {
        let path = CardPath::new();
        let (running, watch) = start_returning(vec![path.device()], Duration::ZERO, |script| {
            script.video = Video::Pictures;
        });
        wait("pictures", &running, || script().pictures > 0);
        script().video = Video::Broken(11);
        wait_lost(&running, STOPPED_WORKING);
        wait("the path to be watched", &running, || watch.is_watching());
        for _ in 0..5 {
            watch.check();
        }
        settle();
        assert_eq!(calls("card open"), 1, "{:?}", script().calls);
        assert_eq!(problems(&running).last(), Some(&Some(STOPPED_WORKING.to_string())));
        running.stop();
    }

    /// Plan T8c, row D: as row C, then the card is unplugged and plugged
    /// in: the new node brings it back.
    #[test]
    fn a_stopped_card_comes_back_after_a_replug() {
        let path = CardPath::new();
        let (running, watch) = start_returning(vec![path.device()], Duration::ZERO, |script| {
            script.video = Video::Pictures;
        });
        wait("pictures", &running, || script().pictures > 0);
        script().video = Video::Broken(11);
        wait_lost(&running, STOPPED_WORKING);
        wait("the path to be watched", &running, || watch.is_watching());
        for _ in 0..5 {
            watch.check();
        }
        assert_eq!(calls("card open"), 1, "{:?}", script().calls);
        path.replug();
        script().video = Video::Pictures;
        let before = script().pictures;
        wait(
            "the card to come back",
            &running,
            || {
                watch.check();
                script().pictures > before
            },
        );
        assert_eq!(problems(&running).last(), Some(&None), "{:?}", problems(&running));
        running.stop();
    }

    /// Plan T8c, row E: the card is missing at start-up: the loop says it
    /// is not connected, and once it is plugged in the watch brings it back
    /// without a command.
    #[test]
    fn a_card_missing_at_start_comes_back_when_plugged_in() {
        let path = CardPath::new();
        path.unplug();
        let (running, watch) = start_returning(vec![path.device()], Duration::ZERO, |script| {
            script.card_fails = true;
        });
        wait_problem(&running, NOT_CONNECTED);
        wait("the path to be watched", &running, || watch.is_watching());
        {
            let mut script = script();
            script.card_fails = false;
            script.video = Video::Pictures;
        }
        path.plug();
        let before = script().pictures;
        wait(
            "the card to come back",
            &running,
            || {
                watch.check();
                script().pictures > before
            },
        );
        assert_eq!(problems(&running).last(), Some(&None), "{:?}", problems(&running));
        running.stop();
    }

    /// Plan T8c, row F: another source is chosen while the card is away;
    /// the card is plugged in later: nothing opens it, and the watch is
    /// gone.
    #[test]
    fn a_card_plugged_in_while_another_source_runs_is_not_opened() {
        let path = CardPath::new();
        let (running, watch) = start_returning(
            vec![path.device(), game()],
            Duration::ZERO,
            |script| script.video = Video::Pictures,
        );
        wait("pictures", &running, || script().pictures > 0);
        path.unplug();
        script().video = Video::Broken(11);
        wait_lost(&running, NOT_CONNECTED);
        wait("the path to be watched", &running, || watch.is_watching());
        switch(&running, 1);
        wait_calls(&running, "game open -", 1);
        wait("Streaming", &running, || running.statuses().last() == Some(&Some(Streaming)));
        path.plug();
        let opens = calls("card open");
        wait("the watch to be gone", &running, || !watch.is_watching());
        for _ in 0..5 {
            watch.check();
        }
        settle();
        assert_eq!(calls("card open"), opens, "the card is not opened again");
        running.stop();
    }

    /// Plan T8c, row G, with a long delay: the card is lost and plugged in
    /// while a return waits out its delay — it is not opened; then another
    /// source is chosen: the command wins, and the card is never opened.
    #[test]
    fn a_return_waits_its_delay_and_a_new_source_wins() {
        let path = CardPath::new();
        let (running, watch) = start_returning(
            vec![path.device(), game()],
            Duration::from_secs(3600),
            |script| script.video = Video::Pictures,
        );
        wait("pictures", &running, || script().pictures > 0);
        path.unplug();
        script().video = Video::Broken(11);
        wait_lost(&running, NOT_CONNECTED);
        wait("the path to be watched", &running, || watch.is_watching());
        path.plug();
        script().video = Video::Pictures;
        let opens = calls("card open");
        // The return waits out its long delay before its first try.
        watch.check();
        settle();
        assert_eq!(calls("card open"), opens, "the return waits before it tries");
        switch(&running, 1);
        wait_calls(&running, "game open -", 1);
        settle();
        assert_eq!(calls("card open"), opens, "the card is never opened");
        assert!(!watch.is_watching(), "the command dropped the return");
        running.stop();
    }

    /// Plan T8c, row H: the node is there but the first opens fail: the
    /// card comes back on the third try, and between the loss and the
    /// return the only problem line is the one from the loss.
    #[test]
    fn a_card_comes_back_on_the_third_try_with_the_message_unchanged() {
        let path = CardPath::new();
        let (running, watch) = start_returning(vec![path.device()], Duration::ZERO, |script| {
            script.video = Video::Pictures;
        });
        wait("pictures", &running, || script().pictures > 0);
        path.unplug();
        script().video = Video::Broken(11);
        wait_lost(&running, NOT_CONNECTED);
        wait("the path to be watched", &running, || watch.is_watching());
        path.plug();
        {
            let mut script = script();
            script.card_fails_times = 2;
            script.video = Video::Pictures;
        }
        let before = script().pictures;
        wait(
            "the card to come back on the third try",
            &running,
            || {
                watch.check();
                script().pictures > before
            },
        );
        assert_eq!(calls("card open"), 4, "three tries and the start: {:?}", script().calls);
        // Between the loss and the return the message does not change: the
        // only problem line is the loss one, and the return takes it away.
        let probs = problems(&running);
        assert!(
            probs
                .iter()
                .all(|line| line.as_deref() == Some(NOT_CONNECTED) || line.is_none()),
            "only the loss message until the return: {probs:?}"
        );
        assert_eq!(probs.last(), Some(&None), "{:?}", probs);
        running.stop();
    }

    /// Plan T8c, row I: all tries fail while the node stays: one "can't
    /// open" message, and a new plug-in tries again.
    #[test]
    fn a_card_whose_tries_all_fail_waits_for_a_new_plug_in() {
        let path = CardPath::new();
        let (running, watch) = start_returning(vec![path.device()], Duration::ZERO, |script| {
            script.video = Video::Pictures;
        });
        wait("pictures", &running, || script().pictures > 0);
        path.unplug();
        script().video = Video::Broken(11);
        wait_lost(&running, NOT_CONNECTED);
        wait("the path to be watched", &running, || watch.is_watching());
        path.plug();
        {
            let mut script = script();
            script.card_fails = true;
        }
        wait(
            "the three tries and the message",
            &running,
            || {
                watch.check();
                calls("card open") >= 4 && problem_count(&running, CANT_OPEN) >= 1
            },
        );
        assert_eq!(calls("card open"), 4, "three tries and the start: {:?}", script().calls);
        assert_eq!(problem_count(&running, CANT_OPEN), 1, "{:?}", problems(&running));
        // A new plug-in is a new node: it tries again.
        path.replug();
        wait(
            "the next three tries",
            &running,
            || {
                watch.check();
                calls("card open") >= 7
            },
        );
        assert_eq!(calls("card open"), 7, "three more tries: {:?}", script().calls);
        running.stop();
    }

    /// Plan T8c, row J: the node goes away again during the tries: no new
    /// message, the watch stays, and the next plug-in brings the card
    /// back.
    #[test]
    fn a_card_that_goes_away_mid_try_waits_for_the_next_plug_in() {
        let path = CardPath::new();
        let (running, watch) = start_returning(vec![path.device()], Duration::ZERO, |script| {
            script.video = Video::Pictures;
        });
        wait("pictures", &running, || script().pictures > 0);
        path.unplug();
        script().video = Video::Broken(11);
        wait_lost(&running, NOT_CONNECTED);
        wait("the path to be watched", &running, || watch.is_watching());
        path.plug();
        {
            let mut script = script();
            script.card_fails_times = 1;
            script.card_unplugs_on_fail = Some(path.path.clone());
            script.video = Video::Pictures;
        }
        wait(
            "the failed try",
            &running,
            || {
                watch.check();
                calls("card open") >= 2
            },
        );
        settle();
        assert_eq!(problem_count(&running, NOT_CONNECTED), 1, "no new message: {:?}", problems(&running));
        assert!(watch.is_watching(), "the watch stays for the next plug-in");
        path.plug();
        script().video = Video::Pictures;
        let before = script().pictures;
        wait(
            "the card to come back",
            &running,
            || {
                watch.check();
                script().pictures > before
            },
        );
        assert_eq!(problems(&running).last(), Some(&None), "{:?}", problems(&running));
        running.stop();
    }

    /// Plan T8c, row K: another copy holds the card: the "in use" message,
    /// no open call at all, and the watch is gone — trying again is
    /// pointless.
    #[test]
    fn a_card_held_by_another_copy_is_not_tried_again() {
        let path = CardPath::new();
        let (running, watch) = start_returning(vec![path.device()], Duration::ZERO, |script| {
            script.video = Video::Pictures;
        });
        wait("pictures", &running, || script().pictures > 0);
        path.unplug();
        script().video = Video::Broken(11);
        wait_lost(&running, NOT_CONNECTED);
        wait("the path to be watched", &running, || watch.is_watching());
        let held = device_manager::claims::try_claim(&path.path).expect("hold the test claim");
        path.plug();
        let opens = calls("card open");
        wait(
            "the in-use message",
            &running,
            || {
                watch.check();
                problem_count(&running, "card is in use in another Pouncelot window") >= 1
            },
        );
        settle();
        assert_eq!(calls("card open"), opens, "the card was not opened: {:?}", script().calls);
        assert!(!watch.is_watching(), "no more tries");
        drop(held);
        running.stop();
    }

    /// Plan T8c, row N: an apply with an empty list while the card is away
    /// stops the watch; a later plug-in opens nothing.
    #[test]
    fn an_empty_apply_while_the_card_is_away_stops_the_watch() {
        let path = CardPath::new();
        let (running, watch) = start_returning(vec![path.device()], Duration::ZERO, |script| {
            script.video = Video::Pictures;
        });
        wait("pictures", &running, || script().pictures > 0);
        path.unplug();
        script().video = Video::Broken(11);
        wait_lost(&running, NOT_CONNECTED);
        wait("the path to be watched", &running, || watch.is_watching());
        apply(&running, vec![]);
        wait("the watch to be gone", &running, || !watch.is_watching());
        path.plug();
        script().video = Video::Pictures;
        let opens = calls("card open");
        for _ in 0..5 {
            watch.check();
        }
        settle();
        assert_eq!(calls("card open"), opens, "the card is not opened");
        running.stop();
    }

    /// Plan T8c, row O: a switch to a missing card while the first source
    /// runs fine is rejected — the old source goes on and nothing is
    /// watched.
    #[test]
    fn a_failed_switch_to_a_missing_card_watches_nothing() {
        let path = CardPath::new();
        let missing = CardPath::new();
        missing.unplug();
        let mut missing_device = missing.device();
        missing_device.name = "other".to_string();
        let (running, watch) = start_returning(
            vec![path.device(), missing_device],
            Duration::ZERO,
            |script| script.video = Video::Pictures,
        );
        wait("pictures", &running, || script().pictures > 0);
        // The scripted card opens any path; a real one cannot open a
        // missing one.
        script().card_fails = true;
        switch(&running, 1);
        wait(
            "the rejection",
            &running,
            || {
                problems(&running).iter().any(|problem| {
                    problem.as_deref() == Some("other is not connected — plug it in, then choose it again")
                })
            },
        );
        assert!(!watch.is_watching(), "nothing is watched");
        running.stop();
    }

    /// Plan T8c, row A with sound: a card that comes back by plug and
    /// check restarts its sound like a new choice does — the dead test
    /// capture stream registered where its sound was is closed. No sound
    /// device is touched.
    #[cfg(feature = "audio")]
    #[test]
    fn a_returning_card_restarts_its_sound() {
        let path = CardPath::new();
        let (running, watch) = start_returning(vec![path.device()], Duration::ZERO, |script| {
            script.video = Video::Pictures;
        });
        wait("pictures", &running, || script().pictures > 0);
        path.unplug();
        {
            let mut script = script();
            script.video = Video::Broken(11);
        }
        // wait_lost: the loop has finished with the lost card, so the dead
        // stream registered now is only touched by the next open.
        wait_lost(&running, NOT_CONNECTED);
        wait("the path to be watched", &running, || watch.is_watching());
        let audio = || running.audio.lock().expect("the audio pipeline is not poisoned");
        audio().add_test_capture("card", false);
        assert!(audio().has_capture_stream("card"), "the dead stream is there");
        path.plug();
        script().video = Video::Pictures;
        let before = script().pictures;
        wait(
            "the card to come back",
            &running,
            || {
                watch.check();
                script().pictures > before
            },
        );
        wait(
            "the restart to close the dead stream",
            &running,
            || !audio().has_capture_stream("card"),
        );
        running.stop();
    }

    /// Plan T8c, row L: a card with a loose cable — three automatic returns
    /// worked within the window, and the fourth loss is the limit. The card
    /// stays lost with its "keeps disconnecting" message, and nothing is
    /// watched: only a choice by hand brings it back.
    #[test]
    fn a_card_that_keeps_disconnecting_is_left_lost() {
        let path = CardPath::new();
        let (running, watch) = start_returning(vec![path.device()], Duration::ZERO, |script| {
            script.video = Video::Pictures;
        });
        wait("pictures", &running, || script().pictures > 0);
        reach_the_limit(&running, &path, &watch);
        assert_eq!(problem_count(&running, KEEPS_DISCONNECTING), 1, "{:?}", problems(&running));
        assert_eq!(
            problems(&running).last(),
            Some(&Some(KEEPS_DISCONNECTING.to_string())),
            "{:?}",
            problems(&running)
        );
        // Plugged in, it still stays lost: nothing watches the path any more.
        path.plug();
        script().video = Video::Pictures;
        let opens = calls("card open");
        for _ in 0..5 {
            watch.check();
        }
        settle();
        assert_eq!(calls("card open"), opens, "the card is not opened again: {:?}", script().calls);
        assert!(!watch.is_watching(), "the path stays unwatched");
        assert!(!running.thread.is_finished(), "the thread lives on");
        running.stop();
    }

    /// Plan T8c, row M: after the limit (row L), the user chooses the card
    /// by hand with it plugged in: the counting starts again — when the card
    /// is lost again it says "comes back by itself", and its path is watched.
    #[test]
    fn a_card_chosen_by_hand_after_the_limit_comes_back_again() {
        let path = CardPath::new();
        let (running, watch) = start_returning(vec![path.device()], Duration::ZERO, |script| {
            script.video = Video::Pictures;
        });
        wait("pictures", &running, || script().pictures > 0);
        reach_the_limit(&running, &path, &watch);
        // The choice by hand: the card is plugged in, and the switch opens it.
        path.plug();
        script().video = Video::Pictures;
        switch(&running, 0);
        let before = script().pictures;
        wait("the card to run again", &running, || script().pictures > before);
        // Lost again: the usual message, and the path is watched again.
        let lost = problem_count(&running, NOT_CONNECTED);
        let closed = calls("card closed, lock held");
        path.unplug();
        script().video = Video::Broken(11);
        wait("the loss message", &running, || problem_count(&running, NOT_CONNECTED) > lost);
        wait("the card to close", &running, || calls("card closed, lock held") > closed);
        settle();
        assert_eq!(
            problems(&running).last(),
            Some(&Some(NOT_CONNECTED.to_string())),
            "the usual message: {:?}",
            problems(&running)
        );
        wait("the path to be watched", &running, || watch.is_watching());
        running.stop();
    }

    /// The card that comes back is the one that was lost, also when it is
    /// not the source the loop started on.
    #[test]
    fn a_card_chosen_after_the_start_is_the_one_that_comes_back() {
        let path = CardPath::new();
        let (running, watch) = start_returning(vec![game(), path.device()], Duration::ZERO, |script| {
            script.video = Video::Pictures;
        });
        switch(&running, 1);
        wait("the card to open", &running, || calls("card open") == 1);
        let before = script().pictures;
        wait("pictures of the card", &running, || script().pictures > before);
        lose_and_return(&running, &path, &watch);
        assert_eq!(calls("card open"), 2, "{:?}", script().calls);
        running.stop();
    }

    /// Choosing the running card again, or a settings change that leaves it
    /// running, does not start the loose-cable counting over.
    #[test]
    fn what_leaves_the_card_running_keeps_the_count() {
        let path = CardPath::new();
        let (running, watch) = start_returning(vec![path.device()], Duration::ZERO, |script| {
            script.video = Video::Pictures;
        });
        wait("pictures", &running, || script().pictures > 0);
        for _ in 0..3 {
            lose_and_return(&running, &path, &watch);
        }
        // Both are read before the eleven read errors that lose the card.
        switch(&running, 0);
        apply(&running, vec![path.device(), game()]);
        path.unplug();
        script().video = Video::Broken(11);
        wait_problem(&running, KEEPS_DISCONNECTING);
        running.stop();
    }

    /// A card replugged while the last try is failing is a new plug-in: it
    /// gets its own tries.
    #[test]
    fn a_card_replugged_during_the_last_try_is_tried_again() {
        let path = CardPath::new();
        let (running, watch) = start_returning(vec![path.device()], Duration::ZERO, |script| {
            script.video = Video::Pictures;
        });
        wait("pictures", &running, || script().pictures > 0);
        path.unplug();
        script().video = Video::Broken(11);
        wait_lost(&running, NOT_CONNECTED);
        wait("the path to be watched", &running, || watch.is_watching());
        path.plug();
        {
            let mut script = script();
            script.video = Video::Pictures;
            script.card_fails_times = 3;
            script.card_replugs_on_last_fail = Some(path.path.clone());
        }
        let before = script().pictures;
        wait("the card to come back", &running, || {
            watch.check();
            script().pictures > before
        });
        assert_eq!(calls("card open"), 5, "the start, three tries and one more: {:?}", script().calls);
        running.stop();
    }

    // ---- Plan T9: the capture loop's sound retries (rows N8–N12) ----
    //
    // The tests drive the loop's own sound-retry setup: a recording fake
    // restart that never touches a sound device, and waits of
    // `Duration::ZERO` where the tries must run back to back. A due try
    // fires on the next loop pass, so a chain's call count is stable once
    // it ends — the tests read the count, wait for more pictures, and
    // compare; never a sleep.

    /// The sound calls a recording fake restart was given, in order: the
    /// card's name and the path it was called with.
    #[cfg(feature = "audio")]
    type SoundCalls = Arc<Mutex<Vec<(String, Option<String>)>>>;

    /// A restart that records every call and succeeds from call
    /// `succeed_from` onwards (1-based); the calls before it fail with a
    /// scripted error. It never touches the pipeline, so a loop test can
    /// never reach a sound device.
    #[cfg(feature = "audio")]
    fn recording_restart(calls: SoundCalls, succeed_from: Arc<AtomicUsize>) -> crate::capture_loop::SoundRestart {
        Box::new(move |_audio, name: &str, path: Option<&str>| {
            let count = {
                let mut calls = calls.lock().expect("the sound calls are not poisoned");
                calls.push((name.to_string(), path.map(str::to_string)));
                calls.len()
            };
            if count >= succeed_from.load(Ordering::SeqCst) {
                Ok(())
            } else {
                Err(core_pipeline::audio::AudioError::NoCaptureDevice(format!(
                    "Device '{name}' not found"
                )))
            }
        })
    }

    /// The sound calls recorded so far, in order.
    #[cfg(feature = "audio")]
    fn sound_calls(calls: &SoundCalls) -> Vec<(String, Option<String>)> {
        calls.lock().expect("the sound calls are not poisoned").clone()
    }

    /// Waits until `count` sound calls were recorded.
    #[cfg(feature = "audio")]
    fn wait_sound_calls(running: &TestLoop, calls: &SoundCalls, count: usize) {
        wait(
            &format!("{count} sound calls"),
            running,
            || sound_calls(calls).len() >= count,
        );
    }

    /// "No more calls while more pictures arrive": the count is read, then
    /// the test waits until more pictures came through the scripted card —
    /// never a sleep — and the count is compared.
    #[cfg(feature = "audio")]
    fn no_more_sound_calls(running: &TestLoop, calls: &SoundCalls) {
        let count = sound_calls(calls).len();
        let before = script().pictures;
        wait("more pictures", running, || script().pictures > before + 5);
        assert_eq!(sound_calls(calls).len(), count, "no sound call while the picture goes on");
    }

    /// Starts the loop on the first of `devices` with a sound-retry setup
    /// the test drives (plan T9): `waits` between the tries — usually
    /// `Duration::ZERO`, so a due try fires on the next loop pass — and the
    /// recording restart that succeeds from call `succeed_from` onwards.
    /// Returns the loop, the calls the restart was given, and the card
    /// watch. Built like [`start_returning`].
    #[cfg(feature = "audio")]
    fn start_retrying(
        devices: Vec<ConfigDevice>,
        waits: Vec<Duration>,
        succeed_from: usize,
        setup: impl FnOnce(&mut Script),
    ) -> (TestLoop, SoundCalls, device_manager::CardWatch) {
        start_retrying_until(devices, waits, Arc::new(AtomicUsize::new(succeed_from)), setup)
    }

    /// Like [`start_retrying`], for a test that decides later from which
    /// call on the sound is found.
    #[cfg(feature = "audio")]
    fn start_retrying_until(
        devices: Vec<ConfigDevice>,
        waits: Vec<Duration>,
        succeed_from: Arc<AtomicUsize>,
        setup: impl FnOnce(&mut Script),
    ) -> (TestLoop, SoundCalls, device_manager::CardWatch) {
        std::env::remove_var("POUNCELOT_MOCK");
        let watch = device_manager::CardWatch::default();
        let calls: SoundCalls = Arc::new(Mutex::new(Vec::new()));
        {
            let mut script = script();
            *script = Script::new();
            setup(&mut script);
        }
        let config = AppConfig { devices, ..Default::default() };
        let sound_retry = crate::capture_loop::SoundRetry {
            waits,
            restart: recording_restart(Arc::clone(&calls), succeed_from),
        };
        let running = TestLoop::start_with_sound_retry(
            config,
            0,
            fake_for,
            open_fake_card,
            crate::capture_loop::CardReturn { watch: watch.clone(), delay: Duration::ZERO },
            sound_retry,
        );
        (running, calls, watch)
    }

    /// Plan T9, row N8: the first two tries fail, the third succeeds —
    /// exactly three calls, then none while more pictures arrive. Every
    /// call carries the card's name and its path.
    #[cfg(feature = "audio")]
    #[test]
    fn a_sound_found_on_the_third_try_stops_there() {
        let path = CardPath::new();
        let (running, calls, _watch) = start_retrying(
            vec![path.device()],
            vec![Duration::ZERO; 4],
            3,
            |script| script.video = Video::Pictures,
        );
        wait_sound_calls(&running, &calls, 3);
        settle();
        let recorded = sound_calls(&calls);
        assert_eq!(recorded.len(), 3, "exactly three calls: {recorded:?}");
        for (name, call_path) in &recorded {
            assert_eq!(name, "card", "the card's name");
            assert_eq!(call_path.as_deref(), Some(path.path.as_str()), "the card's path");
        }
        no_more_sound_calls(&running, &calls);
        running.stop();
    }

    /// Plan T9, row N9: every try fails — exactly 1 + 4 calls, then none
    /// while more pictures arrive, and the picture goes on.
    #[cfg(feature = "audio")]
    #[test]
    fn a_sound_never_found_tries_once_and_four_retries() {
        let path = CardPath::new();
        let (running, calls, _watch) = start_retrying(
            vec![path.device()],
            vec![Duration::ZERO; 4],
            usize::MAX,
            |script| script.video = Video::Pictures,
        );
        wait_sound_calls(&running, &calls, 5);
        settle();
        let recorded = sound_calls(&calls);
        assert_eq!(recorded.len(), 5, "the try at the switch and four retries: {recorded:?}");
        for (name, call_path) in &recorded {
            assert_eq!(name, "card");
            assert_eq!(call_path.as_deref(), Some(path.path.as_str()));
        }
        assert!(!running.thread.is_finished(), "the thread lives on");
        no_more_sound_calls(&running, &calls);
        running.stop();
    }

    /// Plan T9, row N10: a card whose sound is not found waits a long time
    /// — an hour, so no retry of it can fall due in a test. A switch to
    /// another card whose sound is found at once ends the first card's
    /// tries: no call for it any more.
    #[cfg(feature = "audio")]
    #[test]
    fn a_switched_away_card_does_not_try_again() {
        let path = CardPath::new();
        let other_path = CardPath::new();
        let mut other = other_path.device();
        other.name = "other".to_string();
        let (running, calls, _watch) = start_retrying(
            vec![path.device(), other],
            // An hour: no retry of the first card can fall due in a test.
            vec![Duration::from_secs(3600); 4],
            // The first try fails; every call after the switch succeeds.
            2,
            |script| script.video = Video::Pictures,
        );
        wait_sound_calls(&running, &calls, 1);
        settle();
        assert_eq!(
            sound_calls(&calls).len(),
            1,
            "the hour's wait keeps the first card's tries away"
        );
        switch(&running, 1);
        wait_sound_calls(&running, &calls, 2);
        settle();
        let recorded = sound_calls(&calls);
        assert_eq!(recorded.len(), 2, "the switch replaced the old state: {recorded:?}");
        assert_eq!(recorded[0], ("card".to_string(), Some(path.path.clone())));
        assert_eq!(recorded[1], ("other".to_string(), Some(other_path.path.clone())));
        no_more_sound_calls(&running, &calls);
        running.stop();
    }

    /// Plan T9, row N10 with zero waits: the first card's tries run and
    /// give up; a switch to another card starts the new source's own chain
    /// — the calls after the switch are for the new card only.
    #[cfg(feature = "audio")]
    #[test]
    fn the_calls_after_a_switch_are_for_the_new_card_only() {
        let path = CardPath::new();
        let other_path = CardPath::new();
        let mut other = other_path.device();
        other.name = "other".to_string();
        let (running, calls, _watch) = start_retrying(
            vec![path.device(), other],
            vec![Duration::ZERO; 4],
            usize::MAX,
            |script| script.video = Video::Pictures,
        );
        // The first card's chain: the try at the switch and four retries.
        wait_sound_calls(&running, &calls, 5);
        switch(&running, 1);
        // The new source's own chain runs for the new card.
        wait_sound_calls(&running, &calls, 10);
        settle();
        let recorded = sound_calls(&calls);
        assert_eq!(recorded.len(), 10, "two chains of 1 + 4: {recorded:?}");
        for (name, call_path) in &recorded[..5] {
            assert_eq!(name, "card");
            assert_eq!(call_path.as_deref(), Some(path.path.as_str()));
        }
        for (name, call_path) in &recorded[5..] {
            assert_eq!(name, "other", "the calls after the switch are for the new card");
            assert_eq!(call_path.as_deref(), Some(other_path.path.as_str()));
        }
        no_more_sound_calls(&running, &calls);
        running.stop();
    }

    /// Plan T9, row N10b: a rejected switch does not end the running card's
    /// tries — the old source goes on, and the next due try still runs for
    /// it.
    #[cfg(feature = "audio")]
    #[test]
    fn a_rejected_switch_does_not_end_the_tries() {
        let path = CardPath::new();
        let other_path = CardPath::new();
        let mut other = other_path.device();
        other.name = "other".to_string();
        // The other card is claimed by another window: the switch is
        // rejected and the old source goes on.
        let _held = device_manager::claims::try_claim(&other_path.path).expect("hold the other claim");
        let (running, calls, _watch) = start_retrying(
            vec![path.device(), other],
            // One try soon after the rejection, the one after it never: the
            // count below cannot depend on how fast the test runs.
            vec![Duration::from_millis(300), Duration::from_secs(3600)],
            usize::MAX,
            |script| script.video = Video::Pictures,
        );
        // The first card's try at the switch fails; the first retry is due
        // 300 ms later.
        wait_sound_calls(&running, &calls, 1);
        switch(&running, 1);
        wait(
            "the rejection",
            &running,
            || {
                problems(&running).last()
                    == Some(&Some("other is in use in another Pouncelot window".to_string()))
            },
        );
        // The running card's tries go on: the next retry still runs for it.
        wait_sound_calls(&running, &calls, 2);
        settle();
        let recorded = sound_calls(&calls);
        assert_eq!(recorded.len(), 2, "the rejected switch changed nothing: {recorded:?}");
        assert_eq!(recorded[1], ("card".to_string(), Some(path.path.clone())));
        running.stop();
    }

    /// Plan T9, row N11 (plan T8c): a card is lost and comes back. The
    /// retries pending at the loss do not go on — while the card is away
    /// there are no calls — and the card that came back gets a new chain:
    /// its first try fails, the next succeeds, all through the same path.
    #[cfg(feature = "audio")]
    #[test]
    fn a_returning_card_restarts_its_sound_tries() {
        let path = CardPath::new();
        let succeed_from = Arc::new(AtomicUsize::new(usize::MAX));
        let (running, calls, watch) = start_retrying_until(
            vec![path.device()],
            vec![Duration::from_millis(300); 4],
            Arc::clone(&succeed_from),
            |script| script.video = Video::Pictures,
        );
        // The try at the switch fails; the retry is due 300 ms later.
        wait_sound_calls(&running, &calls, 1);
        // The card is lost while its retry is pending: its stream ends and
        // its path is gone.
        path.unplug();
        script().video = Video::Ended;
        wait_lost(&running, NOT_CONNECTED);
        wait("the path to be watched", &running, || watch.is_watching());
        // The pending retry did not go on: while the card is away there are
        // no calls. A slow computer may have run a retry before the loss, so
        // the calls are counted from here. The first try of the new chain
        // fails, the one after it finds the sound.
        let lost_at = sound_calls(&calls).len();
        succeed_from.store(lost_at + 2, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(sound_calls(&calls).len(), lost_at, "the pending retry ended with the run");
        // The card comes back by itself: the idle loop's return try opens
        // it, and the run that starts gives it a new chain.
        path.plug();
        script().video = Video::Pictures;
        let before = script().pictures;
        wait(
            "the card to come back",
            &running,
            || {
                watch.check();
                script().pictures > before
            },
        );
        // The first try of the new chain fails, the next succeeds.
        wait_sound_calls(&running, &calls, lost_at + 2);
        settle();
        let recorded = sound_calls(&calls);
        assert_eq!(recorded.len(), lost_at + 2, "the retry of the new chain found it: {recorded:?}");
        for (name, call_path) in &recorded {
            assert_eq!(name, "card");
            assert_eq!(call_path.as_deref(), Some(path.path.as_str()), "all through the same path");
        }
        no_more_sound_calls(&running, &calls);
        running.stop();
    }

    /// A network source never leads to a sound call: its first "try"
    /// starts silent, and the loop never searches for its sound.
    #[cfg(feature = "audio")]
    #[test]
    fn a_network_source_never_leads_to_a_sound_call() {
        let (running, calls, _watch) = start_retrying(
            vec![game()],
            vec![Duration::ZERO; 4],
            usize::MAX,
            |script| script.video = Video::Pictures,
        );
        wait_calls(&running, "game open -", 1);
        settle();
        assert!(sound_calls(&calls).is_empty(), "a network source never leads to a call: {:?}", sound_calls(&calls));
        assert!(!running.thread.is_finished(), "the thread lives on");
        running.stop();
    }
}
