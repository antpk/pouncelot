//! Raw FFI bindings to the vendored `moonlight-common-c` library.
//!
//! `build.rs` builds moonlight-common-c (and its `enet` fork) statically via
//! CMake and generates bindings from `src/Limelight.h`; they are exposed at
//! the crate root via `include!`. This crate is raw FFI only — the safe
//! wrappers (a `gamestream_client` crate) come in a later story.
//!
//! Linking moonlight-common-c obligates the whole workspace to GPL-3.0
//! (see the root `LICENSE` and decision D1 in the epic plan).

// bindgen output uses C naming conventions throughout.
#![allow(
    non_upper_case_globals,
    non_camel_case_types,
    non_snake_case,
    dead_code,
    improper_ctypes
)]

include!(concat!(env!("OUT_DIR"), "/bindings.rs"));