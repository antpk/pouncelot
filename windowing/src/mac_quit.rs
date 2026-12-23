//! The Mac's own Quit: Command+Q, the menu and the Dock.
//!
//! macOS ends the process inside that call, so nothing after the event loop
//! would run: a stream would not be closed, and keys held on the source would
//! stay down. winit has no setting for this, so its application delegate gets
//! one more method here, which starts Pouncelot's normal shutdown instead.

use std::ffi::c_char;

use log::{info, warn};
use objc2::runtime::{AnyClass, AnyObject, Imp, Sel};
use objc2::{class, ffi, msg_send, sel};

use crate::window::WindowCommand;

/// Answers of `applicationShouldTerminate:`.
const CANCEL: usize = 0;
const NOW: usize = 1;
/// `kAEQuitReason`: in the quit event when the user logs out or the Mac stops.
const QUIT_REASON: u32 = u32::from_be_bytes(*b"why?");

/// Whether macOS asks because the user logs out or the Mac stops.
fn mac_is_stopping() -> bool {
    // SAFETY: documented methods with these types, on objects that exist.
    unsafe {
        let manager: *mut AnyObject =
            msg_send![class!(NSAppleEventManager), sharedAppleEventManager];
        let event: *mut AnyObject = msg_send![manager, currentAppleEvent];
        // Command+Q and the menu send no such event; the Dock and a logout do.
        if event.is_null() {
            return false;
        }
        let reason: *mut AnyObject = msg_send![event, attributeDescriptorForKeyword: QUIT_REASON];
        !reason.is_null()
    }
}

extern "C-unwind" fn should_terminate(_: *mut AnyObject, _: Sel, _: *mut AnyObject) -> usize {
    // Refusing would stop the logout, so then macOS may end us at once.
    if mac_is_stopping() {
        return NOW;
    }
    let proxy = crate::SIGNAL_PROXY.lock().unwrap_or_else(|e| e.into_inner());
    match proxy.as_ref().map(|proxy| proxy.send_event(WindowCommand::Shutdown)) {
        Some(Ok(())) => {
            info!("Quit asked for by macOS: shutting down");
            CANCEL
        }
        _ => NOW,
    }
}

/// Call once, on the main thread, after the event loop was made.
pub(crate) fn install() {
    // SAFETY: the method's type is that of `should_terminate`, and the class
    // of a living object is never freed. The delegate is set again because
    // NSApplication looks up its methods when it is set.
    let added = unsafe {
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        let delegate: *mut AnyObject = msg_send![app, delegate];
        if delegate.is_null() {
            false
        } else {
            let class = ffi::object_getClass(delegate) as *mut AnyClass;
            let method: extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject) -> usize =
                should_terminate;
            let added = ffi::class_addMethod(
                class,
                sel!(applicationShouldTerminate:),
                std::mem::transmute::<_, Imp>(method),
                c"Q@:@".as_ptr() as *const c_char,
            )
            .as_bool();
            let _: () = msg_send![app, setDelegate: delegate];
            added
        }
    };
    if !added {
        warn!("Quit from the Mac's menu or Dock ends Pouncelot without a clean shutdown");
    }
}
