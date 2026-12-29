//! Pairs of connected local TCP sockets for Windows, for the Incus bridge.
//!
//! Each pair is two sockets that call each other on 127.0.0.1; neither one
//! ever listens, so there is no port for another program to reach into.
//! Both are bound exclusively (`SO_EXCLUSIVEADDRUSE`) on all addresses: if a
//! port were bound on one address only, another program could bind the same
//! port on another address and connect to us as if it were our second socket.
//! The random numbers exchanged after the connect find a wrong partner; they
//! would not stop a program that passes them on, but with the exclusive bind
//! and no listener such a program cannot get between the two ends.

use socket2::{Domain, SockAddr, Socket, Type};
use std::io::{Error, ErrorKind, Read, Result, Write};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream};
use std::os::windows::io::AsRawSocket;
use std::time::{Duration, Instant};
use windows_sys::Win32::Networking::WinSock as ws;

/// One ready pair: both ends are blocking, with no read timeout and
/// TCP_NODELAY, and have checked that they are each other's.
pub(crate) struct SocketPair {
    pub ours: TcpStream,
    pub theirs: TcpStream,
}

/// Makes `count` pairs within `limit` for all of them together. A pair that
/// fails is dropped and made again, with a 5 ms sleep between tries, until
/// the deadline; then the last error is returned and every pair made so far
/// is dropped.
pub(crate) fn make_pairs(count: usize, limit: Duration) -> Result<Vec<SocketPair>> {
    if count == 0 {
        return Ok(Vec::new());
    }
    let deadline = Instant::now() + limit;
    let mut pairs: Vec<SocketPair> = Vec::new();
    let last_err = loop {
        match make_one(deadline) {
            Ok(pair) => {
                pairs.push(pair);
                if pairs.len() == count {
                    return Ok(pairs);
                }
            }
            Err(e) => {
                if Instant::now() >= deadline {
                    break e;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    };
    // Every pair made so far is dropped here, with `pairs`.
    Err(last_err)
}

/// One try: bind both ends, let them call each other, check them.
fn make_one(deadline: Instant) -> Result<SocketPair> {
    let a = bind_exclusive()?;
    let b = bind_exclusive()?;
    call_each_other(&a, &b, deadline)?;
    // The check gets 300 ms or the time left, whichever is shorter.
    let limit = deadline
        .saturating_duration_since(Instant::now())
        .min(Duration::from_millis(300));
    let ours: TcpStream = a.into();
    let theirs: TcpStream = b.into();
    check(ours, theirs, limit)
}

/// A dual-stack IPv6 stream socket, bound exclusively to a free port on all
/// addresses. It never listens.
fn bind_exclusive() -> Result<Socket> {
    let s = Socket::new(Domain::IPV6, Type::STREAM, None)?;
    s.set_only_v6(false)?;
    set_exclusive_use(&s)?;
    s.bind(&SockAddr::from(SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0))))?;
    Ok(s)
}

/// Sets SO_EXCLUSIVEADDRUSE, so nobody else can bind this port on any
/// address. Without it the pair is not made: the error is returned.
fn set_exclusive_use(s: &Socket) -> Result<()> {
    let one: i32 = 1;
    // SAFETY: `s` is a socket this call owns and it stays open for the whole
    // call; `one` is a valid i32 that stays alive for the whole call.
    let rc = unsafe {
        ws::setsockopt(
            s.as_raw_socket() as _,
            ws::SOL_SOCKET,
            ws::SO_EXCLUSIVEADDRUSE,
            &one as *const i32 as *const _,
            std::mem::size_of::<i32>() as i32,
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(Error::last_os_error())
    }
}

/// Both sockets call each other's port on 127.0.0.1 (TCP simultaneous open).
/// WouldBlock is normal; the waits below finish the connects.
fn call_each_other(a: &Socket, b: &Socket, deadline: Instant) -> Result<()> {
    let at = |s: &Socket| -> Result<SockAddr> {
        let port = s
            .local_addr()?
            .as_socket()
            .ok_or(Error::from(ErrorKind::Other))?
            .port();
        Ok(SocketAddr::from((Ipv4Addr::LOCALHOST.to_ipv6_mapped(), port)).into())
    };
    let (aa, ba) = (at(a)?, at(b)?);
    a.set_nonblocking(true)?;
    b.set_nonblocking(true)?;
    for (s, to) in [(a, &ba), (b, &aa)] {
        match s.connect(to) {
            Ok(()) => {}
            // The connect is still running; wait_writable below waits for it.
            Err(e) if e.kind() == ErrorKind::WouldBlock => {}
            Err(e) => return Err(e),
        }
    }
    wait_writable(a, deadline)?;
    wait_writable(b, deadline)?;
    Ok(())
}

/// Waits until a connect is done: writable means connected; an error or a
/// hang-up is an error. Each wait is at most the time left and at most
/// 700 ms.
fn wait_writable(s: &Socket, deadline: Instant) -> Result<()> {
    let left = deadline.saturating_duration_since(Instant::now());
    let ms = left.as_millis().min(700);
    if ms == 0 {
        return Err(ErrorKind::TimedOut.into());
    }
    poll_writable(s, ms as i32)?;
    // A connect that ended badly shows up as a socket error.
    if let Some(e) = s.take_error()? {
        return Err(e);
    }
    Ok(())
}

/// One WSAPoll wait for the writable event.
fn poll_writable(s: &Socket, ms: i32) -> Result<()> {
    let mut entry = ws::WSAPOLLFD {
        fd: s.as_raw_socket() as _,
        events: ws::POLLWRNORM,
        revents: 0,
    };
    // SAFETY: `entry` lives for the whole call; WSAPoll only reads `fd` and
    // `events` from it and writes `revents`; `ms` is a positive timeout.
    let rc = unsafe { ws::WSAPoll(&mut entry, 1, ms) };
    if rc < 0 {
        return Err(Error::last_os_error());
    }
    if rc == 0 {
        return Err(ErrorKind::TimedOut.into());
    }
    if entry.revents & (ws::POLLERR | ws::POLLHUP) != 0 {
        return Err(s.take_error()?.unwrap_or_else(|| ErrorKind::ConnectionReset.into()));
    }
    Ok(())
}

/// Checks that the two ends are really each other: the addresses first,
/// before anything is sent, then random numbers each way. `limit` covers the
/// whole check.
fn check(a: TcpStream, b: TcpStream, limit: Duration) -> Result<SocketPair> {
    let expect = |s: &TcpStream, other: &TcpStream| -> Result<()> {
        let want = SocketAddr::from((
            Ipv4Addr::LOCALHOST.to_ipv6_mapped(),
            other.local_addr()?.port(),
        ));
        if s.peer_addr()? == want {
            Ok(())
        } else {
            Err(ErrorKind::PermissionDenied.into())
        }
    };
    expect(&a, &b)?;
    expect(&b, &a)?;
    let (mut a, mut b) = (a, b);
    exchange_numbers(&mut a, &mut b, limit)?;
    // Done: still in blocking mode; no timeouts, TCP_NODELAY on both.
    for s in [&a, &b] {
        s.set_read_timeout(None)?;
        s.set_write_timeout(None)?;
        s.set_nodelay(true)?;
    }
    Ok(SocketPair { ours: a, theirs: b })
}

/// Sends 16 new random bytes each way and compares them at the other end; a
/// difference means a wrong partner. `limit` covers the whole exchange.
fn exchange_numbers(a: &mut TcpStream, b: &mut TcpStream, limit: Duration) -> Result<()> {
    use ring::rand::{SecureRandom, SystemRandom};
    let start = Instant::now();
    // They come from `call_each_other` in non-blocking mode; the read
    // timeouts below only work on blocking sockets.
    a.set_nonblocking(false)?;
    b.set_nonblocking(false)?;
    let mut numbers = [[0u8; 16]; 2];
    let [there, back] = &mut numbers;
    for number in [&mut *there, &mut *back] {
        SystemRandom::new()
            .fill(number)
            .map_err(|_| Error::other("random source failed"))?;
    }
    let left = || limit.saturating_sub(start.elapsed());
    write_number(a, there, left)?;
    if read_number(b, left)? != *there {
        return Err(ErrorKind::PermissionDenied.into());
    }
    write_number(b, back, left)?;
    if read_number(a, left)? != *back {
        return Err(ErrorKind::PermissionDenied.into());
    }
    Ok(())
}

/// Sends one number. 16 bytes fit in the send buffer of a new connection, so
/// this does not wait; the limit is there for a system that behaves oddly.
fn write_number(s: &mut TcpStream, number: &[u8], left: impl Fn() -> Duration) -> Result<()> {
    let left = left();
    if left.is_zero() {
        return Err(ErrorKind::TimedOut.into());
    }
    s.set_write_timeout(Some(left))?;
    s.write_all(number)
}

/// Reads one number. Every single read waits at most the time that is left,
/// so a partner that is silent or sends one byte at a time cannot stretch it.
fn read_number(s: &mut TcpStream, left: impl Fn() -> Duration) -> Result<[u8; 16]> {
    let mut number = [0u8; 16];
    let mut rest = &mut number[..];
    while !rest.is_empty() {
        let left = left();
        if left.is_zero() {
            return Err(ErrorKind::TimedOut.into());
        }
        s.set_read_timeout(Some(left))?;
        match s.read(rest) {
            Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
            Ok(size) => rest = &mut rest[size..],
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(number)
}

#[cfg(test)]
#[path = "socket_pair_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "socket_pair_attack_tests.rs"]
mod attack_tests;
