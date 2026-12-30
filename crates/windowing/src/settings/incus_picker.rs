//! The list behind the Incus VM picker (rows N2, N4, N5, F3, F4), without
//! any drawing.
//!
//! Model: [`crate::ca_check`]. The Incus files are read and the servers are
//! asked on a worker thread (no I/O on the winit event loop);
//! [`IncusPicker::poll`] drains the replies once per frame and drops those
//! of a closed or older request.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;

use incus_client::api::{ApiError, Vm, VmState};
use incus_client::files::{Access, FilesError, Remote};
use pouncelot_config::ConfigDevice;

/// What [`incus_client::api::list_all`] gives.
type Remotes = Vec<(Remote, Option<Result<Vec<Vm>, ApiError>>)>;
type Listing = Result<Remotes, FilesError>;

type Lister = Arc<dyn Fn() -> Listing + Send + Sync>;

/// What an empty list says, with the folder that was looked in.
fn no_servers(folder: Option<&Path>) -> String {
    let text = "No Incus servers are set up on this machine.";
    match folder {
        Some(folder) => format!("{text} Looked in {}", folder.display()),
        None => text.to_string(),
    }
}

/// One line of the picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickerRow {
    Vm {
        remote: String,
        project: String,
        instance: String,
        state: VmState,
        /// Index of the source that already shows this VM.
        added_as: Option<usize>,
    },
    /// Why a server shows no virtual machines.
    Note { text: String },
}

/// The text of one row.
pub fn vm_label(row: &PickerRow) -> String {
    vm_label_with(row, &|index| format!("Already source {}", index + 1))
}

/// The text of one row, with the caller's wording for the suffix of a VM
/// that is already a source. `added` receives the 0-based source index.
pub fn vm_label_with(row: &PickerRow, added: &dyn Fn(usize) -> String) -> String {
    match row {
        PickerRow::Note { text } => text.clone(),
        PickerRow::Vm {
            remote,
            project,
            instance,
            state,
            added_as,
        } => {
            let mut label = instance.clone();
            if project != "default" {
                label.push_str(&format!(" ({project})"));
            }
            label.push_str(&format!(" on {remote}"));
            match state {
                VmState::Stopped => label.push_str(" · stopped"),
                VmState::Paused => label.push_str(" · paused"),
                VmState::Running | VmState::Other => {}
            }
            if let Some(index) = added_as {
                label.push_str(&format!(" · {}", added(*index)));
            }
            label
        }
    }
}

/// The rows for a listing: remotes by name, under each its VMs or one note.
fn rows_of(mut listing: Remotes) -> Vec<PickerRow> {
    listing.sort_by(|a, b| a.0.name.cmp(&b.0.name));
    let mut rows = Vec::new();
    for (remote, answer) in listing {
        let name = remote.name;
        let note = |text: String| PickerRow::Note {
            text: format!("{name}: {text}"),
        };
        match (remote.access, answer) {
            (Access::Unusable(reason), _) => rows.push(note(reason.to_string())),
            (_, Some(Err(error))) => rows.push(note(error.to_string())),
            (_, Some(Ok(mut vms))) if !vms.is_empty() => {
                vms.sort_by(|a, b| (&a.name, &a.project).cmp(&(&b.name, &b.project)));
                rows.extend(vms.into_iter().map(|vm| PickerRow::Vm {
                    remote: name.clone(),
                    project: vm.project,
                    instance: vm.name,
                    state: vm.state,
                    added_as: None,
                }));
            }
            _ => rows.push(note("no virtual machines".to_string())),
        }
    }
    rows
}

/// The picker's list and its one worker.
pub struct IncusPicker {
    rows: Vec<PickerRow>,
    loading: bool,
    message: Option<String>,
    /// Number of the newest request; older replies are dropped.
    request: u64,
    tx: Sender<(u64, Listing, Option<PathBuf>)>,
    rx: Receiver<(u64, Listing, Option<PathBuf>)>,
    lister: Lister,
}

impl std::fmt::Debug for IncusPicker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IncusPicker")
            .field("rows", &self.rows.len())
            .field("loading", &self.loading)
            .finish_non_exhaustive()
    }
}

impl Default for IncusPicker {
    fn default() -> Self {
        Self::with_lister(Arc::new(|| {
            match incus_client::files::default_config_dir() {
                Some(dir) => incus_client::api::list_all(&dir),
                // No home folder: nothing is set up.
                None => Ok(Vec::new()),
            }
        }))
    }
}

impl IncusPicker {
    pub(crate) fn with_lister(lister: Lister) -> Self {
        let (tx, rx) = channel();
        Self {
            rows: Vec::new(),
            loading: false,
            message: None,
            request: 0,
            tx,
            rx,
            lister,
        }
    }

    pub fn rows(&self) -> &[PickerRow] {
        &self.rows
    }

    /// True while a list is being fetched.
    pub fn is_loading(&self) -> bool {
        self.loading
    }

    /// What to say instead of a list.
    pub fn message(&self) -> Option<&str> {
        self.message.as_deref()
    }

    /// Fetch a new list; does nothing while one is being fetched.
    pub fn refresh(&mut self) {
        if self.loading {
            return;
        }
        self.request += 1;
        self.loading = true;
        let request = self.request;
        let tx = self.tx.clone();
        let lister = Arc::clone(&self.lister);
        let spawned = std::thread::Builder::new()
            .name("incus-list".to_string())
            .spawn(move || {
                let listing = lister();
                // Looks at the disk, so it belongs on this thread.
                let folder = incus_client::files::default_config_dir();
                let _ = tx.send((request, listing, folder));
            });
        if let Err(error) = spawned {
            log::warn!("the Incus list worker could not start: {error}");
            self.loading = false;
            self.message = Some("The Incus servers could not be listed.".to_string());
        }
    }

    /// Take the worker's replies. Non-blocking; true when the list changed.
    pub fn poll(&mut self, devices: &[ConfigDevice]) -> bool {
        let mut arrived = false;
        while let Ok((request, listing, folder)) = self.rx.try_recv() {
            if request != self.request {
                continue;
            }
            arrived = true;
            self.loading = false;
            match listing {
                Ok(listing) => {
                    self.message = listing
                        .is_empty()
                        .then(|| no_servers(folder.as_deref()));
                    self.rows = rows_of(listing);
                }
                Err(error) => {
                    self.message = Some(error.to_string());
                    self.rows.clear();
                }
            }
        }
        if arrived {
            self.mark_added(devices);
        }
        arrived
    }

    /// Recompute which VMs are already sources.
    pub fn mark_added(&mut self, devices: &[ConfigDevice]) {
        for row in &mut self.rows {
            let PickerRow::Vm {
                remote,
                project,
                instance,
                added_as,
                ..
            } = row
            else {
                continue;
            };
            *added_as = devices.iter().position(|device| {
                device
                    .spice
                    .as_ref()
                    .and_then(|spice| spice.incus.as_ref())
                    .is_some_and(|incus| {
                        incus.remote == *remote
                            && incus.project == *project
                            && incus.instance == *instance
                    })
            });
        }
    }

    /// Forget the list; a reply still on its way is dropped.
    pub fn close(&mut self) {
        self.request += 1;
        self.loading = false;
        self.message = None;
        self.rows.clear();
    }
}

/// A fake list for tests: one VM `app` (stopped) on the server `lab`.
///
/// The fake lives here so the `incus_client` types it builds stay in this
/// allowlisted file; the welcome screen's tests hand it to
/// [`IncusPicker::with_lister`] without naming `incus_client` themselves.
#[cfg(test)]
pub(crate) fn fake_listing() -> Listing {
    let url = "https://example.invalid:8443".parse().expect("url");
    Ok(vec![(
        Remote {
            name: "lab".to_string(),
            project: "default".to_string(),
            access: Access::Usable { url },
        },
        Some(Ok(vec![Vm {
            name: "app".to_string(),
            project: "default".to_string(),
            state: VmState::Stopped,
        }])),
    )])
}

/// A fake list without any server: nothing is set up.
#[cfg(test)]
pub(crate) fn fake_listing_no_servers() -> Listing {
    Ok(Vec::new())
}

/// A fake list: the server `lab` answers, but has no virtual machines.
#[cfg(test)]
pub(crate) fn fake_listing_no_vms() -> Listing {
    let mut listing = fake_listing()?;
    for (_, answer) in &mut listing {
        *answer = Some(Ok(Vec::new()));
    }
    Ok(listing)
}

/// A fake list: the server `lab` cannot be reached.
#[cfg(test)]
pub(crate) fn fake_listing_unreachable() -> Listing {
    let mut listing = fake_listing()?;
    for (_, answer) in &mut listing {
        *answer = Some(Err(ApiError::Unreachable));
    }
    Ok(listing)
}

/// A fake list: the Incus config file is damaged.
#[cfg(test)]
pub(crate) fn fake_listing_damaged() -> Listing {
    Err(FilesError::Damaged)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source_editor::new_incus_source;
    use incus_client::files::Reason;
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    fn remote(name: &str, access: Access) -> Remote {
        Remote {
            name: name.to_string(),
            project: "default".to_string(),
            access,
        }
    }

    fn usable(name: &str) -> Remote {
        let url = "https://example.invalid:8443".parse().expect("url");
        remote(name, Access::Usable { url })
    }

    fn vm(name: &str, project: &str, state: VmState) -> Vm {
        Vm {
            name: name.to_string(),
            project: project.to_string(),
            state,
        }
    }

    fn one_vm(name: &str) -> Listing {
        Ok(vec![(
            usable("lab"),
            Some(Ok(vec![vm(name, "default", VmState::Running)])),
        )])
    }

    fn wait(picker: &mut IncusPicker, devices: &[ConfigDevice]) {
        let end = Instant::now() + Duration::from_secs(5);
        while !picker.poll(devices) {
            assert!(Instant::now() < end, "no reply");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn listed(listing: fn() -> Listing, devices: &[ConfigDevice]) -> IncusPicker {
        let mut picker = IncusPicker::with_lister(Arc::new(listing));
        picker.refresh();
        wait(&mut picker, devices);
        picker
    }

    fn labels(picker: &IncusPicker) -> Vec<String> {
        picker.rows().iter().map(vm_label).collect()
    }

    #[test]
    fn rows_and_labels_by_remote_then_vm() {
        let picker = listed(
            || {
                Ok(vec![
                    (usable("two"), Some(Err(ApiError::Unreachable))),
                    (
                        usable("one"),
                        Some(Ok(vec![
                            vm("web", "lab", VmState::Paused),
                            vm("db", "default", VmState::Stopped),
                            vm("app", "default", VmState::Running),
                        ])),
                    ),
                    (remote("sock", Access::Unusable(Reason::LocalSocket)), None),
                    (usable("empty"), Some(Ok(Vec::new()))),
                ])
            },
            &[],
        );
        assert_eq!(
            labels(&picker),
            [
                "empty: no virtual machines",
                "app on one",
                "db on one · stopped",
                "web (lab) on one · paused",
                "sock: uses a local socket, which is not supported",
                "two: the server cannot be reached",
            ]
        );
        assert_eq!(picker.message(), None);
        assert!(!picker.is_loading());
    }

    #[test]
    fn no_servers_and_a_damaged_file_give_a_message() {
        let picker = listed(|| Ok(Vec::new()), &[]);
        assert!(picker.rows().is_empty());
        let message = picker.message().expect("a message");
        assert!(message.starts_with("No Incus servers are set up on this machine."));
        assert_eq!(
            no_servers(Some(Path::new("/home/someone/.config/incus"))),
            "No Incus servers are set up on this machine. Looked in /home/someone/.config/incus"
        );
        let picker = listed(|| Err(FilesError::Damaged), &[]);
        assert_eq!(
            picker.message(),
            Some("the Incus config file is not valid Incus config")
        );
    }

    #[test]
    fn late_replies_are_dropped() {
        // Each call of the lister waits for the listing the test sends.
        let (release, gate) = channel::<Listing>();
        let gate = Mutex::new(gate);
        let calls = Arc::new(Mutex::new(0));
        let counted = Arc::clone(&calls);
        let (done, finished) = channel();
        let done = Mutex::new(done);
        let mut picker = IncusPicker::with_lister(Arc::new(move || {
            let gate = gate.lock().expect("gate");
            let listing = gate.recv().unwrap_or(Ok(Vec::new()));
            *counted.lock().expect("count") += 1;
            let _ = done.lock().expect("done").send(());
            listing
        }));
        let finish = |listing: Listing| {
            release.send(listing).expect("release");
            finished
                .recv_timeout(Duration::from_secs(5))
                .expect("worker");
            // The reply is sent just after the lister returns.
            std::thread::sleep(Duration::from_millis(50));
        };

        picker.refresh();
        picker.refresh(); // starts nothing while loading
        picker.close();
        finish(one_vm("closed"));
        assert!(!picker.poll(&[]));
        assert!(picker.rows().is_empty());
        assert_eq!(*calls.lock().expect("count"), 1);

        picker.refresh();
        picker.close();
        picker.refresh();
        // Either worker may take either listing; only one reply is applied.
        finish(one_vm("a"));
        finish(one_vm("b"));
        wait(&mut picker, &[]);
        assert_eq!(picker.rows().len(), 1);
        assert!(!picker.poll(&[]));
    }

    #[test]
    fn a_reply_older_than_the_newest_request_is_dropped() {
        let mut picker = IncusPicker::with_lister(Arc::new(|| Ok(Vec::new())));
        picker.request = 2;
        picker.loading = true;
        picker.tx.send((1, one_vm("old"), None)).expect("send");
        assert!(!picker.poll(&[]));
        assert!(picker.is_loading() && picker.rows().is_empty());
        picker.tx.send((2, one_vm("new"), None)).expect("send");
        assert!(picker.poll(&[]));
        assert_eq!(labels(&picker), ["new on lab"]);
    }

    #[test]
    fn a_configured_vm_says_which_source_it_is() {
        let other = new_incus_source("lab", "other", "app", &[]).expect("source");
        let same = new_incus_source("lab", "default", "app", &[]).expect("source");
        let devices = [other, same];
        let mut picker = listed(|| one_vm("app"), &devices);
        assert_eq!(labels(&picker), ["app on lab · Already source 2"]);
        picker.mark_added(&devices[..1]);
        assert_eq!(labels(&picker), ["app on lab"]);
    }

    #[test]
    fn new_incus_source_is_valid_and_has_an_id() {
        assert!(new_incus_source("", "default", "vm1", &[]).is_none());
        assert!(new_incus_source("lab", "default", " ", &[]).is_none());
        let device =
            new_incus_source("lab", "default", "vm1", &["vm1".to_string()]).expect("source");
        assert_eq!(device.name, "vm1 (2)");
        assert!(device.id.is_some());
        let config = pouncelot_config::AppConfig {
            devices: vec![device],
            ..Default::default()
        };
        let errors: Vec<String> = config.validate_all().into_iter().map(|e| e.path).collect();
        assert!(
            !errors.iter().any(|p| p.starts_with("devices[0]")),
            "{errors:?}"
        );
    }
}
