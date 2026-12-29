//! Takes the microphone elements out of GStreamer's registry, in memory.
//!
//! Why (found by reading the spice-gtk 0.43 source, not reproduced — the
//! parent plan `_bmad-output/plan-t10-spice-sound.md`, "What the spice-gtk
//! 0.43 source says", points 1-4): when the guest agent offers volume sync,
//! `channel-main.c` calls `spice_audio_get` whatever `enable-audio` says,
//! and that builds its own GStreamer audio; to read the system volume it
//! starts a recording pipeline from `autoaudiosrc` (`spice-gstaudio.c`).
//! Without the element `gst_parse_launch` reports an error, the pipeline
//! pointer is cleared, and every later use is guarded or a GLib
//! `g_return_if_fail` on NULL — a "critical" log line, no crash — so the
//! volume answer is simply empty and is not sent. It runs once per
//! announcement of the agent's capabilities, not in a loop.
//!
//! Why the registry is the only way: `enable-audio` is not looked at on
//! that path, neither the session nor the main channel has a property for
//! volume sync, and the capability checked is the guest agent's, not ours
//! (point 2). The registry is the one place both elements can be made
//! unfindable. The display channel already initialises GStreamer on every
//! session, and `gst_registry_remove_feature` changes memory only (point
//! 4), so this adds no registry-cache write that does not happen today;
//! the cache file is never written by us (never call `gst_update_registry`).

use std::ffi::{c_char, c_int, c_void, CStr};
use std::ptr;

// The GStreamer calls, declared here because no crate in the workspace
// wraps them and GStreamer is already linked through spice-gtk (the build
// image, the Windows library set and the Mac libraries all carry it).
// Opaque pointers as `*mut c_void`: nothing below looks inside one.
#[link(name = "gstreamer-1.0")]
extern "C" {
    fn gst_init_check(
        argc: *mut c_int,
        argv: *mut *mut *mut c_char,
        error: *mut *mut glib::ffi::GError,
    ) -> glib::ffi::gboolean;
    fn gst_registry_get() -> *mut c_void;
    fn gst_registry_lookup_feature(registry: *mut c_void, name: *const c_char) -> *mut c_void;
    fn gst_registry_remove_feature(registry: *mut c_void, feature: *mut c_void);
    fn gst_object_unref(object: *mut c_void);
}

/// The elements spice-gtk's own audio builds its recording pipeline from.
const MICROPHONE_ELEMENTS: [&CStr; 2] = [c"autoaudiosrc", c"autoaudiosink"];

/// Remove the microphone elements from GStreamer's registry, in memory.
///
/// Called once per process from the spice-glib thread, before any session
/// can start. A GStreamer that cannot start is logged there and left
/// alone; the session goes on without sound, as the plan requires.
pub(crate) fn block_spice_audio() {
    remove_elements(&MICROPHONE_ELEMENTS);
}

/// Initialise GStreamer, then remove each named element from the registry.
///
/// Returns false, after one `log::warn!` line, when GStreamer could not
/// start. A name that is not in the registry is not an error: the element
/// simply cannot be made, which is the goal.
fn remove_elements(names: &[&CStr]) -> bool {
    let mut error: *mut glib::ffi::GError = ptr::null_mut();
    // SAFETY: null argc/argv makes GStreamer use its defaults and write
    // nothing through them; `error` is a real out-parameter and stays
    // null unless GStreamer fails, in which case it owns the GError.
    let ok = unsafe { gst_init_check(ptr::null_mut(), ptr::null_mut(), &mut error) };
    if ok == glib::ffi::GFALSE {
        let text = if error.is_null() {
            "no reason given".to_string()
        } else {
            unsafe {
                // SAFETY: GStreamer set `error` to a GError it owns when
                // it failed; `message` is a valid NUL-terminated string
                // while the error lives, and the error is freed below.
                let message = if (*error).message.is_null() {
                    "no message".to_string()
                } else {
                    CStr::from_ptr((*error).message).to_string_lossy().into_owned()
                };
                glib::ffi::g_error_free(error);
                message
            }
        };
        log::warn!("GStreamer could not start, the SPICE audio elements stay: {text}");
        return false;
    }
    unsafe {
        // SAFETY: `gst_init_check` succeeded above, so GStreamer is
        // initialised and `gst_registry_get` returns the process-wide
        // singleton registry. `gst_registry_lookup_feature` returns a
        // reference we own (`transfer-ownership="full"` in Gst-1.0.gir)
        // or null when the name is absent, which is not an error;
        // `gst_registry_remove_feature` takes no reference, so the one
        // the lookup gave is unrefed here. The pointers never leave
        // this block and nothing looks inside them.
        let registry = gst_registry_get();
        for name in names {
            let feature = gst_registry_lookup_feature(registry, name.as_ptr());
            if !feature.is_null() {
                gst_registry_remove_feature(registry, feature);
                gst_object_unref(feature);
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    // The two calls the tests need to see what the registry holds.
    // Declared here, test-only: production code never makes an element,
    // and no test ever starts a pipeline or changes an element's state.
    #[link(name = "gstreamer-1.0")]
    extern "C" {
        fn gst_element_factory_find(factory: *const c_char) -> *mut c_void;
        fn gst_element_factory_make(factory: *const c_char, name: *const c_char) -> *mut c_void;
    }

    /// Is `name` in the registry? `find` lends the answer, so nothing is unrefed.
    fn findable(name: &CStr) -> bool {
        // SAFETY: `name` is a valid NUL-terminated string; the returned
        // pointer is borrowed from the registry and is only tested for null.
        unsafe { !gst_element_factory_find(name.as_ptr()).is_null() }
    }

    /// Can `name` be made? The element is unrefed at once, never started.
    fn makeable(name: &CStr) -> bool {
        unsafe {
            // SAFETY: `name` is a valid NUL-terminated string and a null
            // name is allowed; the element that comes back is owned by us
            // and is unrefed without its state ever being touched.
            let element = gst_element_factory_make(name.as_ptr(), ptr::null());
            if !element.is_null() {
                gst_object_unref(element);
            }
            !element.is_null()
        }
    }

    /// G1: a removed element cannot be found or made, the next one can.
    #[test]
    fn removing_an_element_leaves_the_rest_of_the_registry_alone() {
        // Initialise GStreamer first; the empty list removes nothing.
        assert!(remove_elements(&[]), "GStreamer starts in the test image");
        if !findable(c"queue") {
            eprintln!("skipped: this GStreamer has no `queue` element to compare with");
            return;
        }
        assert!(findable(c"fakesink"), "coreelements must hold fakesink");
        assert!(remove_elements(&[c"fakesink"]));
        assert!(
            !findable(c"fakesink"),
            "fakesink must be gone from the registry"
        );
        assert!(!makeable(c"fakesink"), "fakesink must not be makeable");
        assert!(makeable(c"queue"), "queue must survive");
    }

    /// G1: the microphone elements go; the video decoders stay where they are.
    #[test]
    fn the_microphone_elements_go_and_the_video_decoders_stay() {
        assert!(remove_elements(&[]), "GStreamer starts in the test image");
        let decoders = [c"jpegdec", c"vp8dec", c"avdec_h264", c"vp9dec"];
        let before: Vec<bool> = decoders.iter().copied().map(findable).collect();
        block_spice_audio();
        assert!(
            !findable(c"autoaudiosrc"),
            "autoaudiosrc must be gone from the registry"
        );
        assert!(
            !findable(c"autoaudiosink"),
            "autoaudiosink must be gone from the registry"
        );
        let mut stayed = 0;
        for (decoder, was) in decoders.iter().zip(before.iter()) {
            if *was {
                assert!(
                    findable(decoder),
                    "{decoder:?} was here before the call and must stay"
                );
                stayed += 1;
            }
        }
        if stayed == 0 {
            eprintln!(
                "skipped: no video decoder of the four is installed, so nothing proves the call leaves decoders alone"
            );
        }
    }

    /// G2: running the block twice does not panic.
    #[test]
    fn blocking_twice_does_not_panic() {
        block_spice_audio();
        block_spice_audio();
    }
}
