//! Finds typing mistakes in a host name or IP address before anything tries
//! to connect to it.

use std::net::IpAddr;

/// What is wrong with a typed host, in words for the user. `None` when it
/// can be a host name or an IP address, and when it is empty: an empty host
/// has messages of its own. This never looks the host up.
///
/// It is a hint for the forms and not part of `validate()`: a file that
/// loaded until now keeps loading, and one odd host never blocks saving
/// other settings.
pub fn host_problem(host: &str) -> Option<&'static str> {
    let host = host.trim();
    if host.is_empty() || is_ip(host) {
        return None;
    }
    if host.contains('/') {
        return Some("Only the name or IP address, without http:// or a path.");
    }
    if host.contains(char::is_whitespace) {
        return Some("There is a space in the address.");
    }
    if host.contains(':') {
        return Some("Only the name or IP address here. The port has its own box.");
    }
    if host.contains("..") {
        return Some("There are two dots in a row.");
    }
    if host.starts_with('.') {
        return Some("The address starts with a dot.");
    }
    if host.chars().all(|c| c.is_ascii_digit() || c == '.') {
        return Some("Not a complete IP address: it needs four numbers from 0 to 255.");
    }
    if host.chars().any(|c| c.is_ascii() && !c.is_ascii_alphanumeric() && !"-_.".contains(c)) {
        return Some("There is a character that cannot be in an address.");
    }
    None
}

/// True while `host` can still become an IP address by typing on at its end,
/// so a form does not complain about every half-typed address.
pub fn is_unfinished_ip(host: &str) -> bool {
    let host = host.trim();
    if host.contains(':') {
        return host.chars().all(|c| c.is_ascii_hexdigit() || c == ':' || c == '.');
    }
    let parts: Vec<&str> = host.split('.').collect();
    let number = |part: &str| part.parse::<u8>().is_ok();
    match parts.split_last() {
        Some((last, before)) => {
            before.len() < 4 && before.iter().all(|p| number(p)) && (last.is_empty() || number(last))
        }
        None => false,
    }
}

/// An IP address, also an IPv6 one with a zone such as `fe80::1%eth0`.
fn is_ip(host: &str) -> bool {
    match host.split_once('%') {
        Some((ip, zone)) => !zone.is_empty() && matches!(ip.parse(), Ok(IpAddr::V6(_))),
        None => host.parse::<IpAddr>().is_ok(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn real_hosts_pass() {
        for host in [
            "", "  ", "192.168.1.20", " 192.168.1.20 ", "::1", "fe80::1%eth0", "pc", "my_pc", "pc.local", "pc.local.",
            "3com", "1.pool.example.org", "bücher.example",
        ] {
            assert_eq!(host_problem(host), None, "{host}");
        }
    }

    #[test]
    fn typing_mistakes_are_named() {
        for (host, part) in [
            ("192..168.1.20", "two dots"),
            ("pc..local", "two dots"),
            (".pc", "starts with a dot"),
            ("192.168.1", "four numbers"),
            ("192.168.1.256", "four numbers"),
            ("192.168.1.2.3", "four numbers"),
            ("192.168.1.20.", "four numbers"),
            ("192,168.1.20", "character"),
            ("192.168. 1.20", "space"),
            ("192.168.1.20:3389", "port"),
            ("http://pc", "http://"),
        ] {
            let problem = host_problem(host);
            assert!(problem.is_some_and(|p| p.contains(part)), "{host}: {problem:?}");
        }
    }

    #[test]
    fn only_a_half_typed_address_is_unfinished() {
        for host in ["1", "192.", "192.168.1", "192.168.1.", "fe80:", "fe80::"] {
            assert!(is_unfinished_ip(host), "{host}");
        }
        for host in ["192..", "192..168.1.20", "192.300", "1.2.3.4.", "pc..", "pc:80"] {
            assert!(!is_unfinished_ip(host), "{host}");
        }
    }
}
