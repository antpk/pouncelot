//! Start-up step: the logger, which never writes a console secret.

/// True for a line below Info from a library that writes secrets there:
/// tungstenite (task 1d-3) and the RDP login. Targets below a library count
/// with "::".
fn quiet(target: &str, level: log::Level) -> bool {
    let tungstenite = target == "tungstenite"
        || target == "tokio_tungstenite"
        || target.starts_with("tungstenite::")
        || target.starts_with("tokio_tungstenite::");
    (tungstenite || rdp_client::is_login_target(target))
        && matches!(level, log::Level::Debug | log::Level::Trace)
}

/// A logger that drops the records `quiet` flags, so a secret
/// never reaches the log whatever RUST_LOG says (task 1d-3).
struct QuietLogger {
    inner: env_logger::Logger,
}

impl log::Log for QuietLogger {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        !quiet(metadata.target(), metadata.level()) && self.inner.enabled(metadata)
    }

    fn log(&self, record: &log::Record) {
        if !quiet(record.target(), record.level()) {
            self.inner.log(record);
        }
    }

    fn flush(&self) {
        self.inner.flush();
    }
}

/// Install the logger. On Windows and macOS this first decides where the
/// output goes, so call it before anything is printed.
pub(crate) fn start() {
    // Initialize logging, dropping the records that carry a console
    // secret whatever RUST_LOG says (task 1d-3).
    #[cfg(not(any(windows, target_os = "macos")))]
    let inner = env_logger::Builder::from_default_env().build();
    // Without a terminal the log is a file, and there it says more than
    // errors unless RUST_LOG asks for something else.
    #[cfg(any(windows, target_os = "macos"))]
    let inner = if crate::app_start::prepare(&std::env::args().collect::<Vec<_>>()) {
        env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).build()
    } else {
        env_logger::Builder::from_default_env().build()
    };
    // The level is what RUST_LOG asks for, so skipped lines cost nothing.
    let level = inner.filter();
    if log::set_boxed_logger(Box::new(QuietLogger { inner })).is_ok() {
        log::set_max_level(level);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_quiet_drops_tungstenite_below_info() {
        // (target, level, quiet?) as a table; everything below a
        // tungstenite target counts with "::".
        let rows = [
            ("tungstenite", log::Level::Trace, true),
            ("tungstenite", log::Level::Debug, true),
            ("tungstenite", log::Level::Info, false),
            ("tungstenite", log::Level::Warn, false),
            ("tungstenite", log::Level::Error, false),
            ("tokio_tungstenite", log::Level::Trace, true),
            ("tungstenite::handshake::client", log::Level::Trace, true),
            ("tokio_tungstenite::client_async", log::Level::Debug, true),
            ("tungstenite_other", log::Level::Trace, false),
            ("tokio_tungstenite_x", log::Level::Trace, false),
            ("sspi::credssp", log::Level::Trace, true),
            ("sspi::credssp", log::Level::Info, false),
            ("other", log::Level::Trace, false),
        ];
        for (target, level, expected) in rows {
            assert_eq!(quiet(target, level), expected, "for {target} at {level}");
        }
    }
}
