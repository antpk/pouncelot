//! Smoke tests for the `moonlight_sys` FFI layer (story acceptance R8-2/R8-3).
//!
//! These prove the static link works end to end: the vendored C library is
//! linked into the test binary and its entry points return valid memory.

use std::ffi::CStr;

use moonlight_sys::{LiFreePairingPin, LiGeneratePairingPin, LiGetLaunchUrlQueryParameters};

// R8-2: LiGetLaunchUrlQueryParameters returns a non-null, non-empty query string.
#[test]
fn launch_url_query_parameters_is_nonempty() {
    let params = unsafe { LiGetLaunchUrlQueryParameters() };
    assert!(
        !params.is_null(),
        "LiGetLaunchUrlQueryParameters returned a null pointer"
    );

    let params = unsafe { CStr::from_ptr(params) };
    let text = params
        .to_str()
        .expect("launch URL query parameters are not valid UTF-8");
    assert!(
        !text.is_empty(),
        "LiGetLaunchUrlQueryParameters returned an empty string"
    );
}

// R8-3: LiGeneratePairingPin returns a non-null, non-empty PIN and
// LiFreePairingPin frees it without crashing.
#[test]
fn pairing_pin_is_nonempty_and_frees() {
    let pin = unsafe { LiGeneratePairingPin() };
    assert!(
        !pin.is_null(),
        "LiGeneratePairingPin returned a null pointer"
    );

    let pin_str = unsafe { CStr::from_ptr(pin) };
    let text = pin_str.to_str().expect("pairing PIN is not valid UTF-8");
    assert!(
        !text.is_empty(),
        "LiGeneratePairingPin returned an empty string"
    );

    unsafe { LiFreePairingPin(pin) };
}