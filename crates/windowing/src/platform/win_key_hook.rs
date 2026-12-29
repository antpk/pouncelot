//! The Windows shell of the system-key hook. What to swallow is decided in
//! [`crate::hook_logic`]; this file only talks to Windows.
//!
//! Why there is `unsafe` here: a low-level keyboard hook (`WH_KEYBOARD_LL`)
//! is a C callback, installed by a thread that then has to run a Windows
//! message loop. There is no safe wrapper for either in the tree.
//!
//! * The hook lives on its own thread, so a busy window cannot slow the
//!   keyboard of the whole computer. Windows drops a slow hook without a word.
//! * The callback runs on that same thread, so its state is thread-local: it
//!   takes no lock, writes no log and allocates nothing. It hands keys to the
//!   window through a bounded queue and never waits.
//! * It lets go by itself: no new key is taken when the queue is full, another
//!   window is in front, or the window has not asked for keys for a second.
//! * A panic must not reach Windows: the callback catches it (and release
//!   builds abort, which removes the hook with the process).

use std::cell::RefCell;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;

use crossbeam_channel::{bounded, Receiver, Sender, TryRecvError};
use log::warn;
use windows_sys::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::SystemInformation::GetTickCount64;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetForegroundWindow, GetMessageW, KillTimer, PeekMessageW, PostThreadMessageW,
    SetTimer, SetWindowsHookExW, UnhookWindowsHookEx, HC_ACTION, HHOOK, KBDLLHOOKSTRUCT,
    LLKHF_ALTDOWN, LLKHF_EXTENDED, LLKHF_INJECTED, LLKHF_UP, MSG, PM_NOREMOVE, WH_KEYBOARD_LL,
    WM_APP, WM_QUIT, WM_TIMER, WM_USER,
};

use crate::hook_logic::{Gate, HookKey, HookLogic, KeyOrder, Record, EXTENDED, WATCHED_AT_START};
use crate::shortcut_inhibit::InhibitBackend;

const WM_ENGAGE: u32 = WM_APP + 1;
const WM_DISENGAGE: u32 = WM_APP + 2;
/// Keys the window has not collected yet. Far more than a person types in the
/// 16 ms between two collections.
const QUEUE: usize = 128;
/// Without a collection for this long the window is taken to hang, and new
/// keys stay with Windows.
const WINDOW_SILENT_MS: u64 = 1000;
/// How long the hook stays, after control ended, for the releases of keys it
/// swallowed.
const DRAIN_MS: u64 = 2000;
/// How often the thread looks whether it can remove the hook.
const DRAIN_TICK_MS: u32 = 50;

#[derive(Default)]
struct Shared {
    engaged: AtomicBool,
    /// When the window last collected the keys (`GetTickCount64`).
    collected_at: AtomicU64,
    /// A key did not fit into the queue.
    lost: AtomicBool,
}

struct HookState {
    logic: HookLogic,
    shared: Arc<Shared>,
    records: Sender<Record>,
    window: usize,
}

thread_local! {
    static STATE: RefCell<Option<HookState>> = const { RefCell::new(None) };
}

fn now_ms() -> u64 {
    // SAFETY: no arguments, no preconditions.
    unsafe { GetTickCount64() }
}

fn in_front(window: usize) -> bool {
    // SAFETY: no arguments, no preconditions.
    unsafe { GetForegroundWindow() as usize == window }
}

impl HookState {
    /// Whether to keep `info` from Windows.
    fn on_key(&mut self, info: &KBDLLHOOKSTRUCT) -> bool {
        let now = now_ms();
        let engaged = self.shared.engaged.load(Ordering::Acquire);
        let extended = if info.flags & LLKHF_EXTENDED != 0 { EXTENDED } else { 0 };
        let key = HookKey {
            vk: info.vkCode as u16,
            scan: (info.scanCode as u16) | extended,
            up: info.flags & LLKHF_UP != 0,
            injected: info.flags & LLKHF_INJECTED != 0,
            alt_down: info.flags & LLKHF_ALTDOWN != 0,
            time_ms: now,
        };
        let collected_at = self.shared.collected_at.load(Ordering::Acquire);
        let gate = Gate {
            take_new: engaged
                && !self.records.is_full()
                && now.saturating_sub(collected_at) <= WINDOW_SILENT_MS
                && in_front(self.window),
            record: engaged,
        };
        let verdict = self.logic.on_key(key, gate);
        if let Some(record) = verdict.record {
            if self.records.try_send(record).is_err() {
                self.shared.lost.store(true, Ordering::Release);
            }
        }
        verdict.swallow
    }
}

unsafe extern "system" fn hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: for HC_ACTION, `lparam` points to a KBDLLHOOKSTRUCT that
        // lives as long as this call.
        let info = unsafe { &*(lparam as *const KBDLLHOOKSTRUCT) };
        let swallow = catch_unwind(AssertUnwindSafe(|| {
            STATE.with(|cell| match cell.try_borrow_mut() {
                Ok(mut state) => state.as_mut().is_some_and(|state| state.on_key(info)),
                Err(_) => false,
            })
        }));
        if swallow.unwrap_or(false) {
            return 1;
        }
    }
    // SAFETY: the arguments are passed on as they came; the first one is
    // ignored by Windows.
    unsafe { CallNextHookEx(null_mut(), code, wparam, lparam) }
}

fn with_logic<T>(act: impl FnOnce(&mut HookLogic) -> T) -> Option<T> {
    STATE.with(|cell| cell.try_borrow_mut().ok()?.as_mut().map(|state| act(&mut state.logic)))
}

/// The watched keys Windows holds down right now: their presses are its own.
fn held_by_windows() -> impl Iterator<Item = u16> {
    WATCHED_AT_START.into_iter().filter(|&vk| {
        // SAFETY: any key code is allowed; the top bit says "down".
        unsafe { GetAsyncKeyState(i32::from(vk)) < 0 }
    })
}

/// The thread of the hook: installs and removes it on the window's word.
fn run(shared: Arc<Shared>, records: Sender<Record>, window: usize, ready: Sender<u32>) {
    // SAFETY: `MSG` is plain data, and all zeroes is a valid value.
    let mut msg: MSG = unsafe { std::mem::zeroed() };
    // SAFETY: `msg` is ours. This call creates the thread's message queue, so
    // that messages posted from now on arrive.
    unsafe { PeekMessageW(&mut msg, null_mut(), WM_USER, WM_USER, PM_NOREMOVE) };
    STATE.with(|cell| {
        let state = HookState { logic: HookLogic::default(), shared: shared.clone(), records, window };
        *cell.borrow_mut() = Some(state);
    });
    // SAFETY: no preconditions.
    if ready.send(unsafe { GetCurrentThreadId() }).is_err() {
        return;
    }
    let mut hook: HHOOK = null_mut();
    let mut timer = 0usize;
    let mut drain_until = 0u64;
    let mut warned = false;
    loop {
        // SAFETY: `msg` is ours. The hook callback runs inside this call.
        let got = unsafe { GetMessageW(&mut msg, null_mut(), 0, 0) };
        if got <= 0 {
            if got < 0 {
                warn!("The keyboard hook thread stopped; system keys stay with Windows");
            }
            break;
        }
        match msg.message {
            WM_ENGAGE => {
                if timer != 0 {
                    // SAFETY: a timer of this thread.
                    unsafe { KillTimer(null_mut(), timer) };
                    timer = 0;
                }
                let now = now_ms();
                let held: Vec<u16> = held_by_windows().collect();
                with_logic(|logic| logic.start(&held, now));
                if hook.is_null() {
                    // SAFETY: `hook_proc` has the signature of a low-level
                    // keyboard hook and stays valid for the whole program.
                    hook = unsafe {
                        SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook_proc), GetModuleHandleW(null()), 0)
                    };
                    if hook.is_null() && !std::mem::replace(&mut warned, true) {
                        warn!(
                            "Cannot install the keyboard hook ({}); system keys stay with Windows",
                            std::io::Error::last_os_error()
                        );
                    }
                }
            }
            WM_DISENGAGE => {
                drain_until = now_ms() + DRAIN_MS;
                if timer == 0 {
                    // SAFETY: a thread timer; its messages come to this loop.
                    timer = unsafe { SetTimer(null_mut(), 0, DRAIN_TICK_MS, None) };
                }
                if timer == 0 && !hook.is_null() {
                    // No timer: remove at once rather than never.
                    // SAFETY: `hook` was installed by this thread.
                    unsafe { UnhookWindowsHookEx(hook) };
                    hook = null_mut();
                    with_logic(HookLogic::clear);
                }
            }
            _ => {}
        }
        let draining = !shared.engaged.load(Ordering::Acquire) && timer != 0;
        if draining && (msg.message == WM_TIMER || msg.message == WM_DISENGAGE) {
            let holds = with_logic(|logic| logic.holds_any()).unwrap_or(false);
            if !holds || now_ms() >= drain_until {
                if !hook.is_null() {
                    // SAFETY: `hook` was installed by this thread.
                    unsafe { UnhookWindowsHookEx(hook) };
                    hook = null_mut();
                }
                with_logic(HookLogic::clear);
                // SAFETY: a timer of this thread.
                unsafe { KillTimer(null_mut(), timer) };
                timer = 0;
            }
        }
    }
    if !hook.is_null() {
        // SAFETY: `hook` was installed by this thread.
        unsafe { UnhookWindowsHookEx(hook) };
    }
}

struct HookThread {
    id: u32,
    handle: JoinHandle<()>,
}

/// The hook behind [`InhibitBackend`]. The thread starts with the first use
/// and ends with this value.
pub(crate) struct WinKeyHook {
    window: usize,
    shared: Arc<Shared>,
    records: Option<Receiver<Record>>,
    thread: Option<HookThread>,
    /// Another window was in front at the last collection.
    away: bool,
    /// The thread's end has been logged.
    reported_dead: bool,
}

impl WinKeyHook {
    /// `window` is the `HWND` of Pouncelot's window.
    pub(crate) fn new(window: usize) -> Self {
        Self {
            window,
            shared: Arc::default(),
            records: None,
            thread: None,
            away: false,
            reported_dead: false,
        }
    }

    fn start_thread(&mut self) -> Result<(), String> {
        let (records_tx, records_rx) = bounded(QUEUE);
        let (ready_tx, ready_rx) = bounded(1);
        let (shared, window) = (self.shared.clone(), self.window);
        let handle = std::thread::Builder::new()
            .name("key-hook".to_string())
            .spawn(move || run(shared, records_tx, window, ready_tx))
            .map_err(|e| format!("cannot start the keyboard hook thread: {e}"))?;
        let id = ready_rx
            .recv_timeout(std::time::Duration::from_secs(1))
            .map_err(|e| format!("the keyboard hook thread did not start: {e}"))?;
        self.records = Some(records_rx);
        self.thread = Some(HookThread { id, handle });
        self.reported_dead = false;
        Ok(())
    }

    fn post(&self, message: u32) -> bool {
        let Some(thread) = &self.thread else { return false };
        // SAFETY: posting to a thread id is safe; a gone thread gives 0.
        unsafe { PostThreadMessageW(thread.id, message, 0, 0) != 0 }
    }
}

impl InhibitBackend for WinKeyHook {
    fn acquire(&mut self) -> Result<(), String> {
        if self.thread.as_ref().is_none_or(|t| t.handle.is_finished()) {
            self.start_thread()?;
        }
        // Keys recorded in an earlier stretch of control are not news.
        if let Some(records) = &self.records {
            while records.try_recv().is_ok() {}
        }
        self.away = false;
        self.shared.lost.store(false, Ordering::Release);
        self.shared.collected_at.store(now_ms(), Ordering::Release);
        self.shared.engaged.store(true, Ordering::Release);
        if !self.post(WM_ENGAGE) {
            self.shared.engaged.store(false, Ordering::Release);
            return Err("the keyboard hook thread does not answer".to_string());
        }
        Ok(())
    }

    fn release(&mut self) -> Result<(), String> {
        self.shared.engaged.store(false, Ordering::Release);
        if !self.post(WM_DISENGAGE) {
            return Err("the keyboard hook thread does not answer".to_string());
        }
        Ok(())
    }

    fn collect(&mut self, order: &mut KeyOrder) -> bool {
        self.shared.collected_at.store(now_ms(), Ordering::Release);
        let mut died = false;
        if let Some(records) = &self.records {
            loop {
                match records.try_recv() {
                    Ok(record) => order.push(record),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        if !self.reported_dead {
                            self.reported_dead = true;
                            warn!("The keyboard hook is gone; system keys stay with Windows");
                            // A key it held for the source is never released.
                            died = true;
                        }
                        break;
                    }
                }
            }
        }
        // The lock screen and the UAC prompt take the keyboard away without a
        // release ever arriving.
        let away = !in_front(self.window);
        let newly_away = away && !self.away;
        self.away = away;
        self.shared.lost.swap(false, Ordering::AcqRel) || newly_away || died
    }
}

impl Drop for WinKeyHook {
    fn drop(&mut self) {
        self.shared.engaged.store(false, Ordering::Release);
        if self.post(WM_QUIT) {
            if let Some(thread) = self.thread.take() {
                if thread.handle.join().is_err() {
                    warn!("The keyboard hook thread panicked");
                }
            }
        }
    }
}
