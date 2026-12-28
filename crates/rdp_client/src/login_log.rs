//! Which log lines can show the login (INV-3).

/// Whether a log target belongs to a library that sees the password. These
/// write it, as a list of bytes, at trace level and the login messages at
/// debug level. Only the owner of the logger can drop lines, so the app has
/// to leave out everything below info from these targets.
pub fn is_login_target(target: &str) -> bool {
    let library = target.split("::").next().unwrap_or(target);
    library == "sspi" || library.starts_with("picky") || library == "ironrdp_connector"
}

#[cfg(test)]
mod tests {
    use super::is_login_target;

    #[test]
    fn only_the_login_libraries_are_left_out() {
        for target in ["sspi", "sspi::credssp::ts_request", "picky_krb::x", "ironrdp_connector::credssp"] {
            assert!(is_login_target(target), "{target}");
        }
        for target in ["sspi_other", "ironrdp_session::x259", "rdp_client::driver", ""] {
            assert!(!is_login_target(target), "{target}");
        }
    }
}
