//! A second program tries to get into a pair (T13, rows S2, S3 and S5).
//!
//! The test starts itself again as that program. It runs as the same user,
//! which Windows allows at least as much as another user. It never listens,
//! so that Windows Firewall has nothing to ask.

use super::*;
use std::io::{BufRead, BufReader};
use std::process::{Child, ChildStdout, Command, Stdio};

const ROLE: &str = "POUNCELOT_TEST_SECOND_PROGRAM";
const CONNECT: Duration = Duration::from_millis(500);

/// The second program, started before our sockets do anything, so that it
/// answers at once when it is told the ports.
struct Second {
    child: Child,
    out: BufReader<ChildStdout>,
}

impl Second {
    fn start() -> Self {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "socket_pair::attack_tests::second_program", "--ignored", "--nocapture"])
            .env(ROLE, "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut second = Self { out: BufReader::new(child.stdout.take().unwrap()), child };
        second.lines_until("ready");
        second
    }

    fn lines_until(&mut self, last: &str) -> Vec<String> {
        let mut lines = Vec::new();
        loop {
            let mut line = String::new();
            assert_ne!(self.out.read_line(&mut line).unwrap(), 0, "the second program ended");
            let line = line.trim().to_string();
            // The test harness writes on the same line as our first word.
            if line.ends_with(last) {
                return lines;
            }
            lines.push(line);
        }
    }

    /// What worked for the second program, knowing both ports.
    fn attack(&mut self, a: &Socket, b: &Socket) -> Vec<String> {
        writeln!(self.child.stdin.as_mut().unwrap(), "{} {}", port(a), port(b)).unwrap();
        let lines = self.lines_until("done");
        // It really tried: 2 ports, each with 3 calls and 21 binds.
        assert_eq!(lines.iter().filter(|line| line.starts_with("tried")).count(), 48);
        lines.iter().filter_map(|line| line.strip_prefix("worked ")).map(str::to_owned).collect()
    }
}

impl Drop for Second {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn port(s: &Socket) -> u16 {
    s.local_addr().unwrap().as_socket().unwrap().port()
}

fn call(from: &Socket, to: &Socket) {
    let v6 = from.local_addr().unwrap().is_ipv6();
    let ip = if v6 { Ipv4Addr::LOCALHOST.to_ipv6_mapped().into() } else { Ipv4Addr::LOCALHOST.into() };
    from.set_nonblocking(true).unwrap();
    let err = from.connect(&SocketAddr::new(ip, port(to)).into()).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::WouldBlock);
}

/// Not a test of its own: the second program.
#[test]
#[ignore = "started by the tests in this file"]
fn second_program() {
    if std::env::var_os(ROLE).is_none() {
        return;
    }
    println!("ready");
    for line in std::io::stdin().lines() {
        let line = line.unwrap();
        let ports: Vec<u16> = line.split(' ').map(|port| port.parse().unwrap()).collect();
        for (name, mine, other) in [("B", ports[1], ports[0]), ("A", ports[0], ports[1])] {
            take_port(name, mine, other);
        }
        // Calls last: they wait for an answer that should never come.
        std::thread::scope(|scope| {
            for (name, port) in [("A", ports[0]), ("B", ports[1])] {
                for ip in ["127.0.0.1", "::ffff:127.0.0.1", "::1"] {
                    scope.spawn(move || {
                        let to = SocketAddr::new(ip.parse().unwrap(), port);
                        report(format!("call {name} at {ip}"), socket(to).connect_timeout(&to.into(), CONNECT));
                    });
                }
            }
        });
        println!("done");
    }
}

fn report(what: String, result: Result<()>) {
    match result {
        Ok(()) => println!("tried {what}\nworked {what}"),
        Err(_) => println!("tried {what}"),
    }
}

fn socket(address: SocketAddr) -> Socket {
    let s = Socket::new(Domain::for_address(address), Type::STREAM, None).unwrap();
    if address.is_ipv6() {
        s.set_only_v6(false).unwrap();
    }
    s
}

/// Tries to bind the port of one end in every way, and then to call the
/// other end as if it were this one.
fn take_port(name: &str, mine: u16, other: u16) {
    let addresses = [
        "127.0.0.1", "127.0.0.2", "0.0.0.0", "::1", "::", "::ffff:127.0.0.1", "::ffff:0.0.0.0",
    ];
    for ip in addresses {
        for how in ["plain", "reuse", "exclusive"] {
            let address = SocketAddr::new(ip.parse().unwrap(), mine);
            let s = socket(address);
            match how {
                "reuse" => s.set_reuse_address(true).unwrap(),
                "exclusive" => set_exclusive_use(&s).unwrap(),
                _ => {}
            }
            let bound = s.bind(&address.into());
            let took = bound.is_ok();
            report(format!("bind {name} {ip} {how}"), bound);
            if took {
                let to = if address.is_ipv6() { "::ffff:127.0.0.1" } else { "127.0.0.1" };
                let to = SocketAddr::new(to.parse().unwrap(), other);
                if s.connect_timeout(&to.into(), CONNECT).is_ok() {
                    println!("worked as {name}");
                    // Stays connected, so that the test can look at it.
                    std::mem::forget(s);
                }
            }
        }
    }
}

/// S2 and S5: at every step of making a pair, nothing works for the second
/// program. A call would work if one of our sockets were listening.
#[test]
fn s2_nothing_works_for_a_second_program() {
    let mut second = Second::start();
    let nothing: Vec<String> = Vec::new();
    let (a, b) = (bind_exclusive().unwrap(), bind_exclusive().unwrap());
    assert_eq!(second.attack(&a, &b), nothing, "both bound");
    call(&a, &b);
    assert_eq!(second.attack(&a, &b), nothing, "one is calling");
    let (a, b) = (bind_exclusive().unwrap(), bind_exclusive().unwrap());
    call_each_other(&a, &b, Instant::now() + Duration::from_secs(2)).unwrap();
    assert_eq!(second.attack(&a, &b), nothing, "connected");
    assert!(check(a.into(), b.into(), Duration::from_millis(300)).is_ok());
}

/// The control for the test above, and S3 for real: with sockets bound to
/// 127.0.0.1 only, the second program does pose as our second socket. The
/// check refuses it.
#[test]
fn s3_a_second_program_that_poses_as_our_socket_is_refused() {
    let mut second = Second::start();
    let on_loopback = || {
        let s = Socket::new(Domain::IPV4, Type::STREAM, None).unwrap();
        set_exclusive_use(&s).unwrap();
        s.bind(&SocketAddr::from((Ipv4Addr::LOCALHOST, 0)).into()).unwrap();
        s
    };
    let (a, b) = (on_loopback(), on_loopback());
    call(&a, &b);
    let worked = second.attack(&a, &b);
    assert!(worked.contains(&"as B".to_string()), "the attack must work here: {worked:?}");
    // Our first socket believes that it is connected to our second one.
    assert_eq!(a.peer_addr().unwrap().as_socket().unwrap().port(), port(&b));
    assert!(check(a.into(), b.into(), Duration::from_millis(300)).is_err());
}
