//! Windows wakes sleeping programs only every 15.6 ms unless they ask for
//! more, which would cap a 60 fps source at about 32. Held while a session
//! runs; other systems need nothing.

pub(crate) struct TimerPrecision(());

#[cfg(windows)]
#[link(name = "winmm")]
extern "system" {
    fn timeBeginPeriod(milliseconds: u32) -> u32;
    fn timeEndPeriod(milliseconds: u32) -> u32;
}

impl TimerPrecision {
    /// Asks for 1 ms until the value is dropped. Windows counts the requests,
    /// so several sessions can hold one each. A refusal only costs frames.
    pub(crate) fn start() -> Self {
        // SAFETY: takes a plain number and is matched by the call in `drop`.
        #[cfg(windows)]
        if unsafe { timeBeginPeriod(1) } != 0 {
            log::debug!("Windows refused 1 ms timers; frame rates may be lower");
        }
        Self(())
    }
}

impl Drop for TimerPrecision {
    fn drop(&mut self) {
        // SAFETY: ends the request made in `start`; after a refused request
        // the call reports an error and changes nothing.
        #[cfg(windows)]
        unsafe {
            timeEndPeriod(1);
        }
    }
}
