//! Keeps the login out of the log (INV-3).
//!
//! The login library writes the password, as a list of bytes, at trace level
//! and the login messages at debug level. A log can only be filtered by
//! whoever owns the logger, so the level of the whole process goes down to
//! info while a login runs.

use std::sync::{Mutex, PoisonError};

use log::LevelFilter;

struct Logins {
    running: usize,
    /// The level before the first of them.
    before: LevelFilter,
}

static LOGINS: Mutex<Logins> = Mutex::new(Logins { running: 0, before: LevelFilter::Off });

/// No debug or trace lines while one of these exists.
pub(crate) struct QuietLogin(());

impl QuietLogin {
    pub(crate) fn start() -> Self {
        let mut logins = LOGINS.lock().unwrap_or_else(PoisonError::into_inner);
        if logins.running == 0 {
            logins.before = log::max_level();
            if logins.before > LevelFilter::Info {
                log::info!("no debug log lines during the RDP login; they would show the password");
                log::set_max_level(LevelFilter::Info);
            }
        }
        logins.running += 1;
        Self(())
    }
}

impl Drop for QuietLogin {
    fn drop(&mut self) {
        let mut logins = LOGINS.lock().unwrap_or_else(PoisonError::into_inner);
        logins.running -= 1;
        if logins.running == 0 && logins.before > LevelFilter::Info {
            log::set_max_level(logins.before);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_level_comes_back_after_the_last_login() {
        log::set_max_level(LevelFilter::Trace);
        let first = QuietLogin::start();
        let second = QuietLogin::start();
        assert_eq!(log::max_level(), LevelFilter::Info);
        drop(first);
        assert_eq!(log::max_level(), LevelFilter::Info);
        drop(second);
        assert_eq!(log::max_level(), LevelFilter::Trace);

        log::set_max_level(LevelFilter::Warn);
        let login = QuietLogin::start();
        assert_eq!(log::max_level(), LevelFilter::Warn);
        drop(login);
        assert_eq!(log::max_level(), LevelFilter::Warn);
        log::set_max_level(LevelFilter::Off);
    }
}
