//! Reads the certificate a Windows machine shows, for the RDP editor. The
//! connection is made on a thread of its own, never on the event loop
//! (INV-1), and goes only as far as TLS: no user name, no password.

use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum CertificateState {
    #[default]
    Unasked,
    Asking,
    /// The fingerprint the machine shows now.
    Shown(String),
    Failed(String),
}

/// One question at a time, about one address of one source.
#[derive(Debug, Default)]
pub struct CertificateCheck {
    asked: Option<(usize, String, u16)>,
    state: CertificateState,
    /// Only the newest question has one, so an old answer reaches nobody.
    answer: Option<Receiver<Result<String, String>>>,
}

impl CertificateCheck {
    /// Called every frame with what the editor shows: takes the answer, and
    /// forgets one about another source or address.
    pub fn sync(&mut self, source: usize, host: &str, port: u16) {
        let same = self
            .asked
            .as_ref()
            .is_some_and(|(asked, name, number)| (*asked, name.as_str(), *number) == (source, host, port));
        if !same {
            if self.asked.is_some() {
                *self = Self::default();
            }
            return;
        }
        let Some(answer) = &self.answer else { return };
        self.state = match answer.try_recv() {
            Ok(Ok(fingerprint)) => CertificateState::Shown(fingerprint),
            Ok(Err(reason)) => CertificateState::Failed(reason),
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => CertificateState::Failed("the check broke off".to_string()),
        };
        self.answer = None;
    }

    pub fn ask(&mut self, source: usize, host: &str, port: u16) {
        self.ask_with(source, host, port, |host, port| {
            rdp_client::fetch_certificate(host, port, TIMEOUT).map_err(|error| error.to_string())
        });
    }

    pub(crate) fn ask_with(
        &mut self,
        source: usize,
        host: &str,
        port: u16,
        fetch: impl FnOnce(&str, u16) -> Result<String, String> + Send + 'static,
    ) {
        let (tx, rx) = channel();
        let name = host.trim().to_string();
        let started = std::thread::Builder::new().name("rdp-certificate".to_string()).spawn(move || {
            // Nobody listens any more when the user has moved on.
            let _ = tx.send(fetch(&name, port));
        });
        self.asked = Some((source, host.to_string(), port));
        (self.state, self.answer) = match started {
            Ok(_) => (CertificateState::Asking, Some(rx)),
            Err(error) => (CertificateState::Failed(error.to_string()), None),
        };
    }

    pub fn state(&self) -> &CertificateState {
        &self.state
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait(check: &mut CertificateCheck, source: usize, host: &str) {
        for _ in 0..200 {
            check.sync(source, host, 3389);
            if *check.state() != CertificateState::Asking {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("no answer");
    }

    #[test]
    fn the_answer_arrives_and_stays_until_the_address_changes() {
        let mut check = CertificateCheck::default();
        check.ask_with(0, " pc ", 3389, |host, port| Ok(format!("{host}:{port}")));
        wait(&mut check, 0, " pc ");
        assert_eq!(*check.state(), CertificateState::Shown("pc:3389".to_string()));
        check.sync(0, " pc ", 3389);
        assert_eq!(*check.state(), CertificateState::Shown("pc:3389".to_string()));
        check.sync(0, "pc2", 3389);
        assert_eq!(*check.state(), CertificateState::Unasked);
    }

    #[test]
    fn an_answer_for_another_source_is_dropped() {
        let (go, wait_for_go) = channel::<()>();
        let mut check = CertificateCheck::default();
        check.ask_with(0, "pc", 3389, move |_, _| {
            let _ = wait_for_go.recv();
            Ok("old".to_string())
        });
        check.sync(1, "pc", 3389);
        check.ask_with(1, "pc", 3389, |_, _| Err("no route".to_string()));
        let _ = go.send(());
        wait(&mut check, 1, "pc");
        assert_eq!(*check.state(), CertificateState::Failed("no route".to_string()));
    }
}
