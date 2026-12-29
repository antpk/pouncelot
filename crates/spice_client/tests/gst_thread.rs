//! The spice-glib thread takes the microphone elements out of GStreamer's
//! registry before any session can start (`gst_block`, plan T10 row G1).
//!
//! A test program of its own: in a fresh process only that block
//! initialises GStreamer, so this fails when the thread stops calling it,
//! also where no audio plugin is installed.

use std::ffi::c_int;

#[link(name = "gstreamer-1.0")]
extern "C" {
    fn gst_is_initialized() -> c_int;
}

#[test]
fn starting_the_spice_thread_runs_the_gstreamer_block() {
    // SAFETY: takes no argument and may be called before `gst_init`.
    assert_eq!(unsafe { gst_is_initialized() }, 0, "a fresh process");
    spice_client::glib_thread::run(|| {}).expect("the spice-glib thread starts");
    // SAFETY: as above.
    assert_ne!(unsafe { gst_is_initialized() }, 0, "the block ran first");
}
