//! Connects a SPICE playback channel's signals to [`PlaybackSound`]
//! (task A2 of `_bmad-output/plan-t10-spice-sound.md`, rows F1/F2).
//!
//! This is the crate's sound boundary into unsafe code, kept in this one
//! small file on purpose. Everything runs on the one `spice-glib` thread
//! (INV-1), so the [`PlaybackSound`] is a plain `Rc<RefCell<..>>` and every
//! callback uses `try_borrow_mut()`: a failed borrow logs one debug line
//! and returns, because a panic inside a C callback would abort the app
//! (release builds use `panic = "abort"`).
//!
//! Why unsafe is needed here:
//!
//! - `playback-data` has no generated safe binding (spice-gtk's GIR marks
//!   its pointer argument "Unimplemented"), so the trampoline is hand
//!   written and connected with [`glib::signal::connect_raw`], the same
//!   `g_signal_connect_data` pattern the generated file uses for
//!   `playback-start`. The C signature in spice-gtk 0.43
//!   `channel-playback.c` is signal type `VOID__POINTER_INT`:
//!   `void (*)(SpicePlaybackChannel *channel, gpointer data, gint size,
//!   gpointer user_data)`.
//! - The `volume` property is a pointer to `nchannels()` u16 values, read
//!   through [`glib::types::Pointer`] and copied immediately by
//!   [`copy_volume`]; the copy never outlives the callback.

use std::cell::RefCell;
use std::rc::Rc;

use glib::object::{ObjectExt as _, ObjectType as _};
use spice_client_glib::PlaybackChannel;

use crate::playback_sound::PlaybackSound;

/// The state the `playback-data` trampoline holds: the sound to feed.
/// Boxed and owned by the signal connection; GLib frees it through the
/// destroy notify when the channel is finalized or the handler is
/// disconnected.
struct DataState {
    sound: Rc<RefCell<PlaybackSound>>,
}

/// Connect a playback channel's signals to `sound`: `playback-start`,
/// `playback-data`, `playback-stop`, `notify::volume` and `notify::mute`,
/// and read the current volume and mute once. Task A3 calls this.
// Dead until task A3 wires the session up.
#[allow(dead_code)]
pub(crate) fn connect_playback(
    channel: &PlaybackChannel,
    sound: Rc<RefCell<PlaybackSound>>,
) {
    // `playback-start(format, channels, rate)`: the generated safe
    // binding exists and takes plain i32s.
    let start_sound = Rc::clone(&sound);
    channel.connect_playback_start(move |_, format, channels, rate| {
        match start_sound.try_borrow_mut() {
            Ok(mut sound) => sound.start(format, channels, rate),
            Err(_) => log::debug!(
                "spice playback start dropped: the sound is borrowed elsewhere"
            ),
        }
    });
    // `playback-stop`.
    let stop_sound = Rc::clone(&sound);
    channel.connect_playback_stop(move |_| {
        match stop_sound.try_borrow_mut() {
            Ok(mut sound) => sound.stop(),
            Err(_) => log::debug!(
                "spice playback stop dropped: the sound is borrowed elsewhere"
            ),
        }
    });
    // `playback-data(pointer, size)`: no generated binding (the GIR
    // leaves the pointer out), so connect the hand-written trampoline.
    //
    // SAFETY: `connect_raw` is `g_signal_connect_data` with a destroy
    // notify that drops the boxed [`DataState`] when the channel is
    // finalized or the handler disconnected, so the state lives exactly
    // as long as the connection. The trampoline only reads `data` for
    // `size` bytes while the signal is being emitted and copies them
    // into the sound; the slice never outlives the callback.
    let state = Box::new(DataState {
        sound: Rc::clone(&sound),
    });
    unsafe {
        glib::signal::connect_raw(
            channel.as_ptr() as *mut glib::gobject_ffi::GObject,
            c"playback-data".as_ptr(),
            Some(std::mem::transmute::<*const (), unsafe extern "C" fn()>(
                playback_data_trampoline as *const (),
            )),
            Box::into_raw(state),
        );
    }
    // `notify::volume`: the property is a pointer to `nchannels()` u16
    // values owned by the channel; copy them now, inside the callback.
    let volume_sound = Rc::clone(&sound);
    channel.connect_notify_local(Some("volume"), move |channel, _| {
        let count = channel.nchannels();
        let ptr: glib::types::Pointer = channel.property("volume");
        let volume = unsafe { copy_volume(ptr as *const u16, count) };
        match volume_sound.try_borrow_mut() {
            Ok(mut sound) => sound.set_volume(&volume),
            Err(_) => log::debug!(
                "spice playback volume dropped: the sound is borrowed elsewhere"
            ),
        }
    });
    // `notify::mute`.
    let mute_sound = Rc::clone(&sound);
    channel.connect_notify_local(Some("mute"), move |channel, _| {
        let mute = channel.is_muted();
        match mute_sound.try_borrow_mut() {
            Ok(mut sound) => sound.set_mute(mute),
            Err(_) => log::debug!(
                "spice playback mute dropped: the sound is borrowed elsewhere"
            ),
        }
    });
    // Read the current state once at connect time. Safe on a fresh
    // channel: the volume pointer is NULL until the server sends one,
    // and [`copy_volume`] and `set_volume` both ignore that.
    let count = channel.nchannels();
    let ptr: glib::types::Pointer = channel.property("volume");
    let volume = unsafe { copy_volume(ptr as *const u16, count) };
    if let Ok(mut sound) = sound.try_borrow_mut() {
        sound.set_volume(&volume);
        sound.set_mute(channel.is_muted());
    }
}

/// The `playback-data` trampoline: hand the bytes to the sound.
///
/// # Safety
///
/// This is a C callback: it must not panic and must only touch valid
/// memory. `data` is valid for `size` bytes for the duration of the
/// signal emission (the library owns the buffer); `user_data` points at
/// the boxed [`DataState`] that [`connect_playback`] handed to
/// `g_signal_connect_data`, whose destroy notify frees it when the
/// channel is finalized or the handler disconnected. Null or
/// non-positive `size` is ignored, and a failed borrow logs and returns,
/// so nothing here can panic.
unsafe extern "C" fn playback_data_trampoline(
    _channel: *mut spice_client_glib::ffi::SpicePlaybackChannel,
    data: glib::ffi::gpointer,
    size: std::ffi::c_int,
    user_data: glib::ffi::gpointer,
) {
    if data.is_null() || size <= 0 {
        return;
    }
    // SAFETY: `user_data` is the boxed state owned by this connection
    // (see the function's safety notes); it lives for the emission.
    let state: &DataState = unsafe { &*(user_data as *const DataState) };
    // SAFETY: `data` points at `size` readable bytes for the duration
    // of the emission; `PlaybackSound::data` copies them, so the slice
    // does not outlive this call.
    let bytes: &[u8] =
        unsafe { std::slice::from_raw_parts(data as *const u8, size as usize) };
    match state.sound.try_borrow_mut() {
        Ok(mut sound) => sound.data(bytes),
        Err(_) => log::debug!(
            "spice playback data dropped: the sound is borrowed elsewhere"
        ),
    }
}

/// Copy `count` u16 values from a raw pointer the channel owns.
///
/// # Safety
///
/// `ptr` must be null or point at `count` readable u16 values. Null or
/// `count == 0` gives an empty vector; `count` is capped at 255 so a
/// corrupt value cannot ask for an unbounded copy.
unsafe fn copy_volume(ptr: *const u16, count: u32) -> Vec<u16> {
    if ptr.is_null() || count == 0 {
        return Vec::new();
    }
    let count = count.min(255);
    // SAFETY: per the contract above, `ptr` is readable for `count`
    // u16 values; `to_vec` copies, so nothing borrows the channel.
    unsafe { std::slice::from_raw_parts(ptr, count as usize).to_vec() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::playback_sound::{SoundEvent, SoundSink};
    use std::sync::{Arc, Mutex, mpsc};
    use std::time::Duration;

    /// What one recording sink saw, in order.
    #[derive(Debug, Clone, PartialEq, Eq)]
    enum Seen {
        Start { channels: u32, rate: u32 },
        Data(Vec<u8>),
        Stop,
    }

    /// A recording sink handle; the sink itself is a closure sharing the
    /// same log (the same shape as the `playback_sound` tests).
    struct Recorder {
        log: Arc<Mutex<Vec<Seen>>>,
    }

    impl Recorder {
        fn new() -> Self {
            Self {
                log: Arc::new(Mutex::new(Vec::new())),
            }
        }

        fn events(&self) -> Vec<Seen> {
            self.log.lock().unwrap().clone()
        }
    }

    fn sink_from(recorder: &Recorder) -> SoundSink {
        let log = Arc::clone(&recorder.log);
        Box::new(move |event: SoundEvent<'_>| {
            let seen = match event {
                SoundEvent::Start { channels, rate } => Seen::Start { channels, rate },
                SoundEvent::Data(bytes) => Seen::Data(bytes.to_vec()),
                SoundEvent::Stop => Seen::Stop,
            };
            log.lock().unwrap().push(seen);
        })
    }

    /// Run `check` on the spice-glib thread and wait for its answer, the
    /// same way the `session.rs` tests do.
    fn on_thread<T: Send + 'static>(check: impl FnOnce() -> T + Send + 'static) -> T {
        let (tx, rx) = mpsc::channel();
        crate::glib_thread::run(move || {
            let _ = tx.send(check());
        })
        .expect("the thread runs");
        rx.recv_timeout(Duration::from_secs(10))
            .expect("the thread answered in time")
    }

    /// F1: `playback-data` with a null pointer, size 0 or size -1 —
    /// nothing reaches the sink and nothing crashes.
    #[test]
    fn f1_playback_data_with_bad_pointers_is_ignored() {
        on_thread(|| {
            let recorder = Recorder::new();
            let sound = Rc::new(RefCell::new(PlaybackSound::new(sink_from(&recorder))));
            let channel = glib::Object::new::<PlaybackChannel>();
            connect_playback(&channel, sound);
            // A started channel, so only the bad pointers can be the
            // reason nothing arrives.
            channel.emit_by_name::<()>("playback-start", &[&1i32, &2i32, &48_000i32]);
            let null: glib::types::Pointer = std::ptr::null_mut();
            channel.emit_by_name::<()>("playback-data", &[&null, &0i32]);
            channel.emit_by_name::<()>("playback-data", &[&null, &(-1i32)]);
            channel.emit_by_name::<()>("playback-data", &[&null, &8i32]);
            // Only the start reached the sink.
            assert_eq!(recorder.events(), vec![Seen::Start { channels: 2, rate: 48_000 }]);
            channel.emit_by_name::<()>("playback-stop", &[]);
            assert_eq!(
                recorder.events(),
                vec![Seen::Start { channels: 2, rate: 48_000 }, Seen::Stop]
            );
        });
    }

    /// F2: emitted start, data from a real byte array, stop — Start,
    /// exactly those bytes, Stop reach the sink; `notify::volume` and
    /// `notify::mute` do not crash and leave the sound unchanged.
    #[test]
    fn f2_emitted_signals_reach_the_sink() {
        on_thread(|| {
            let recorder = Recorder::new();
            let sound = Rc::new(RefCell::new(PlaybackSound::new(sink_from(&recorder))));
            let channel = glib::Object::new::<PlaybackChannel>();
            connect_playback(&channel, Rc::clone(&sound));
            channel.emit_by_name::<()>("playback-start", &[&1i32, &2i32, &48_000i32]);
            let bytes: Vec<u8> = vec![0x00, 0x40, 0xFF, 0x3F, 0x01, 0x00, 0xFE, 0xBF];
            let ptr = bytes.as_ptr() as glib::types::Pointer;
            channel.emit_by_name::<()>("playback-data", &[&ptr, &(bytes.len() as i32)]);
            channel.emit_by_name::<()>("playback-stop", &[]);
            assert_eq!(
                recorder.events(),
                vec![
                    Seen::Start { channels: 2, rate: 48_000 },
                    Seen::Data(bytes.clone()),
                    Seen::Stop,
                ]
            );
            // The notifies on a fresh channel: no crash, no change. The
            // volume pointer is NULL (the server sent none), so the
            // volume stays unknown and the mute stays false.
            channel.notify("volume");
            channel.notify("mute");
            assert_eq!(
                recorder.events(),
                vec![
                    Seen::Start { channels: 2, rate: 48_000 },
                    Seen::Data(bytes),
                    Seen::Stop,
                ],
                "the notifies changed the sound"
            );
        });
    }

    /// `copy_volume`: null pointer, count 0, and a real array of two
    /// values.
    #[test]
    fn copy_volume_copies_what_is_there() {
        let values: [u16; 2] = [1000, 65535];
        assert!(unsafe { copy_volume(std::ptr::null(), 2) }.is_empty());
        assert!(unsafe { copy_volume(values.as_ptr(), 0) }.is_empty());
        assert_eq!(unsafe { copy_volume(values.as_ptr(), 2) }, vec![1000, 65535]);
    }
}