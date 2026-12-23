//! End-to-end tests of an Incus source (story "pick an Incus VM", task 6):
//! the real capture path against the fake Incus server, whose data
//! websocket is joined to the SPICE Unix socket of a throwaway local QEMU
//! running the test guest of `spice_client`. The guest prints its input on
//! a serial line. All `#[ignore]`d; dropping a `Guest` kills its QEMU.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use core_pipeline::{CaptureOutcome, VideoCapture};
use remote_input::{InputRegistry, InputSlot, RemoteInput};
use tempfile::TempDir;
use windowing::NetworkFeedStatus;

use crate::driver_feed::{DriverErrorHandle, DriverFeedAction};
use crate::incus_start::fake_incus::{DataMode, FakeIncus};
use crate::incus_start::{console_requests, vm};
use crate::spice_start::tests::{spice_config, wait_end_of_stream};

const POLL: Duration = Duration::from_millis(20);
/// The wait between coming online and the first key press: the modifier
/// releases at the start fill QEMU's short keyboard queue.
const KEYBOARD_SETTLE: Duration = Duration::from_millis(500);
/// PC set 1 codes; the guest prints the same numbers for these keys.
const KEY_A: u32 = 0x1e;
const KEY_S: u32 = 0x1f;

/// A local QEMU with the test guest and SPICE on a Unix socket.
struct Guest {
    child: Child,
    serial: PathBuf,
    _dir: TempDir,
}

impl Drop for Guest {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Guest {
    /// Boots the guest serving SPICE at `socket` and waits for its READY.
    fn start(socket: &Path) -> Guest {
        let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("../spice_client/tests/guest/out");
        let dir = TempDir::new().expect("temp dir for the guest");
        let serial = dir.path().join("serial.log");
        let qemu_log = dir.path().join("qemu.log");
        let log = std::fs::File::create(&qemu_log).expect("create the QEMU output file");
        let child = Command::new("qemu-system-x86_64")
            .args(["-enable-kvm", "-machine", "vmport=off", "-cpu", "host", "-m", "256"])
            .args(["-display", "none", "-nodefaults", "-vga", "qxl"])
            .arg("-kernel")
            .arg(out.join("vmlinuz"))
            .arg("-initrd")
            .arg(out.join("initrd"))
            .args(["-append", "console=ttyS0 quiet loglevel=3"])
            .arg("-serial")
            .arg(format!("file:{}", serial.display()))
            .arg("-spice")
            .arg(format!(
                "unix=on,addr={},disable-ticketing=on,streaming-video=off,\
                 jpeg-wan-compression=never,zlib-glz-wan-compression=never",
                socket.display()
            ))
            .arg("-qmp")
            .arg(format!(
                "unix:{},server=on,wait=off",
                dir.path().join("qmp.sock").display()
            ))
            .stdout(Stdio::from(log.try_clone().expect("clone the QEMU log")))
            .stderr(Stdio::from(log))
            .spawn()
            .expect("start qemu-system-x86_64");
        // Built before the wait: its Drop kills QEMU when the wait fails.
        let mut guest = Guest {
            child,
            serial,
            _dir: dir,
        };
        let deadline = Instant::now() + Duration::from_secs(20);
        while !guest.lines().iter().any(|line| line.starts_with("READY")) {
            if let Some(status) = guest.child.try_wait().expect("check QEMU") {
                let output = std::fs::read_to_string(&qemu_log).unwrap_or_default();
                panic!("QEMU ended early with {status}:\n{output}");
            }
            assert!(Instant::now() < deadline, "the guest never printed READY");
            std::thread::sleep(POLL);
        }
        guest
    }

    fn lines(&self) -> Vec<String> {
        let log = std::fs::read(&self.serial).unwrap_or_default();
        String::from_utf8_lossy(&log)
            .lines()
            .map(|line| line.trim().to_string())
            .collect()
    }

    fn wait_line(&self, wanted: &str) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !self.lines().iter().any(|line| line == wanted) {
            assert!(
                Instant::now() < deadline,
                "no serial line \"{wanted}\": {:?}",
                self.lines()
            );
            std::thread::sleep(POLL);
        }
    }
}

/// The fake server with one running VM, the QEMU behind its console and a
/// config with that VM as a source with KVM on.
struct Rig {
    fake: FakeIncus,
    guest: Option<Guest>,
    socket_dir: TempDir,
    config: device_manager::AppConfig,
    registry: InputRegistry,
}

/// A started feed, as the capture thread holds it.
struct Feed {
    capture: VideoCapture,
    handle: DriverErrorHandle,
    slot: Arc<InputSlot>,
    gen: u64,
}

impl Rig {
    fn new() -> Rig {
        let fake = FakeIncus::start();
        let socket_dir = TempDir::new().expect("temp dir for the SPICE socket");
        let socket = socket_dir.path().join("spice.sock");
        let guest = Guest::start(&socket);
        fake.set_vms(vec![vm("vm1", 103)]);
        fake.set_data(DataMode::Unix(socket));
        let config = spice_config(
            "    spice:\n      incus:\n        remote: fake\n        instance: vm1\n    kvm:\n      enabled: true",
        );
        Rig {
            fake,
            guest: Some(guest),
            socket_dir,
            config,
            registry: InputRegistry::new(),
        }
    }

    fn guest(&self) -> &Guest {
        self.guest.as_ref().expect("the guest runs")
    }

    /// Starts the feed through `create_capture_for_feed_in`.
    fn start(&self) -> Feed {
        let proxy = Arc::new(Mutex::new(None));
        let (status_tx, _status_rx) = crossbeam::channel::unbounded();
        let mut network_feed = None;
        let mut driver_error = None;
        let mut park_reconnect = false;
        let mut session_live = false;
        let started = crate::create_capture_for_feed_in(
            Some(self.fake.dir.path().to_path_buf()),
            &self.config,
            0,
            &mut network_feed,
            &self.registry,
            &mut driver_error,
            &status_tx,
            &proxy,
            &HashMap::new(),
            &mut park_reconnect,
            &mut session_live,
            #[cfg(feature = "telemetry")]
            Arc::new(Mutex::new(core_pipeline::telemetry::LatencyLogger::new())),
        )
        .expect("the feed switch itself must succeed");
        let key = self.config.devices[0]
            .input_slot_key()
            .expect("an Incus source has a slot key");
        let slot = self.registry.slot_for(&key);
        let gen = slot.current_gen();
        Feed {
            capture: started.capture,
            handle: driver_error.expect("an Incus source stores its handle"),
            slot,
            gen,
        }
    }
}

impl Feed {
    /// Waits until a picture arrived, the waiting status is gone and the
    /// input slot takes messages.
    fn wait_live(&mut self, within: Duration) {
        let deadline = Instant::now() + within;
        let (mut pictured, mut online) = (false, false);
        while !(pictured && online && self.handle.waiting_status().is_none()) {
            match core_pipeline::capture_and_split_planes(&mut self.capture) {
                Ok(CaptureOutcome::Frame(_, _, pixels, _)) => {
                    pictured |= pixels.iter().any(|p| *p != pixels[0]);
                }
                Ok(CaptureOutcome::NoFrameYet) => {}
                Ok(CaptureOutcome::EndOfStream) => {
                    panic!("the session ended: {:?}", self.handle.last_error_text())
                }
                Err(e) => panic!("capture failed: {e}"),
            }
            online = online || self.slot.try_send(self.gen, RemoteInput::ReleaseKeys).is_ok();
            assert!(
                Instant::now() < deadline,
                "not live within {within:?}: picture {pictured}, input online {online}, \
                 waiting {:?}",
                self.handle.waiting_status()
            );
            std::thread::sleep(POLL);
        }
        std::thread::sleep(KEYBOARD_SETTLE);
    }

    fn key(&self, code: u32, down: bool) {
        self.slot
            .try_send(self.gen, RemoteInput::Key { code, down })
            .expect("the slot is online");
    }

    /// Waits for the end of the stream; the action must be a retry.
    fn wait_retry(&mut self, what: &str) {
        wait_end_of_stream(&mut self.capture, what);
        let action = self.handle.session_end_action();
        assert!(matches!(action, DriverFeedAction::Retry(_)), "{what}: {action:?}");
    }
}

#[test]
#[ignore = "needs QEMU and the test guest"]
fn n1_picture_and_keys_of_an_incus_vm() {
    let rig = Rig::new();
    let mut feed = rig.start();
    feed.wait_live(Duration::from_secs(20));
    feed.key(KEY_A, true);
    feed.key(KEY_A, false);
    rig.guest().wait_line("KEY 30 1");
    rig.guest().wait_line("KEY 30 0");
}

#[test]
#[ignore = "needs QEMU and the test guest"]
fn n2_a_vm_restart_is_waited_out_without_a_stuck_key() {
    let mut rig = Rig::new();
    let mut feed = rig.start();
    feed.wait_live(Duration::from_secs(20));
    feed.key(KEY_A, true);
    rig.guest().wait_line("KEY 30 1");

    rig.guest = None;
    rig.fake.close_control();
    rig.fake.set_vms(vec![vm("vm1", 102)]);
    feed.wait_retry("the VM stopped");
    drop(feed);

    let mut feed = rig.start();
    let deadline = Instant::now() + Duration::from_secs(10);
    while feed.handle.waiting_status() != Some(NetworkFeedStatus::VmStopped) {
        assert!(matches!(
            core_pipeline::capture_and_split_planes(&mut feed.capture),
            Ok(CaptureOutcome::NoFrameYet)
        ));
        assert!(Instant::now() < deadline, "never shown as stopped");
        std::thread::sleep(POLL);
    }

    rig.guest = Some(Guest::start(&rig.socket_dir.path().join("spice.sock")));
    rig.fake.set_vms(vec![vm("vm1", 103)]);
    feed.wait_live(Duration::from_secs(15));
    feed.key(KEY_S, true);
    feed.key(KEY_S, false);
    rig.guest().wait_line("KEY 31 1");
    rig.guest().wait_line("KEY 31 0");
    let lines = rig.guest().lines();
    let last = lines.iter().rev().find(|line| line.starts_with("KEY 30 "));
    assert_ne!(last.map(String::as_str), Some("KEY 30 1"), "a stuck key: {lines:?}");
}

#[test]
#[ignore = "needs QEMU and the test guest"]
fn n3_a_lost_control_websocket_is_retried() {
    let rig = Rig::new();
    let mut feed = rig.start();
    feed.wait_live(Duration::from_secs(20));

    rig.fake.close_control();
    let closed = Instant::now();
    feed.wait_retry("the control websocket closed");
    let ended = closed.elapsed();
    assert!(ended < Duration::from_secs(2), "the end took {ended:?}");
    drop(feed);

    rig.start().wait_live(Duration::from_secs(10));
    assert!(console_requests(&rig.fake) >= 2);
}
