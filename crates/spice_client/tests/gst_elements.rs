//! The microphone elements cannot be made once the spice-glib thread runs,
//! and the video decoders still can (`gst_block`, plan T10 row G1).
//!
//! A test program of its own: it looks before anything has removed an
//! element. Elements are only made, never started, so no sound device and
//! no microphone is opened.

use std::ffi::{c_char, c_int, c_void, CStr};
use std::ptr;

#[link(name = "gstreamer-1.0")]
extern "C" {
    fn gst_init_check(
        argc: *mut c_int,
        argv: *mut *mut *mut c_char,
        error: *mut *mut c_void,
    ) -> c_int;
    fn gst_element_factory_find(name: *const c_char) -> *mut c_void;
    fn gst_element_factory_make(factory: *const c_char, name: *const c_char) -> *mut c_void;
    fn gst_object_unref(object: *mut c_void);
}

fn findable(name: &CStr) -> bool {
    // SAFETY: a NUL-terminated name; the returned reference is released.
    unsafe {
        let factory = gst_element_factory_find(name.as_ptr());
        if !factory.is_null() {
            gst_object_unref(factory);
        }
        !factory.is_null()
    }
}

fn makeable(name: &CStr) -> bool {
    // SAFETY: a NUL-terminated name, and null asks for a default element
    // name; the element is released without a change of its state.
    unsafe {
        let element = gst_element_factory_make(name.as_ptr(), ptr::null());
        if !element.is_null() {
            gst_object_unref(element);
        }
        !element.is_null()
    }
}

#[test]
fn the_microphone_elements_go_and_the_video_decoders_stay() {
    let microphone = [c"autoaudiosrc", c"autoaudiosink"];
    let decoders = [c"jpegdec", c"vp8dec", c"avdec_h264", c"vp9dec"];
    // SAFETY: null arguments ask for the defaults; no error is wanted.
    let started = unsafe { gst_init_check(ptr::null_mut(), ptr::null_mut(), ptr::null_mut()) };
    assert_ne!(started, 0, "GStreamer starts");
    for name in microphone {
        if !findable(name) {
            eprintln!("{name:?} is not installed, so its removal is not proven here");
        }
    }
    let installed: Vec<&CStr> = decoders.into_iter().filter(|name| findable(name)).collect();
    if installed.is_empty() {
        eprintln!("no video decoder is installed, so nothing proves that they stay");
    }

    spice_client::glib_thread::run(|| {}).expect("the spice-glib thread starts");

    for name in microphone {
        assert!(!findable(name), "{name:?} must be gone");
        assert!(!makeable(name), "{name:?} must not be makeable");
    }
    for name in installed {
        assert!(makeable(name), "{name:?} must still be makeable");
    }
}
