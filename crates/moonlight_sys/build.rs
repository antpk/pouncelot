//! Build script for `moonlight_sys`.
//!
//! 1. Verifies the moonlight-common-c submodule is checked out (clear error
//!    otherwise — R8-5).
//! 2. Builds moonlight-common-c and its enet fork statically with CMake
//!    (OpenSSL backend; `USE_MBEDTLS` stays OFF — there is no
//!    `OPENSSL_BACKEND` option upstream).
//! 3. Emits `rustc-link-lib` directives for the static libs plus their
//!    transitive system deps (cmake's PRIVATE linking does not propagate to
//!    the final Rust link).
//! 4. Generates raw FFI bindings from `src/Limelight.h` with bindgen.

use std::env;
use std::path::{Path, PathBuf};

fn main() {
    let manifest_dir =
        PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR is set by cargo"));
    let common_c_dir = manifest_dir.join("moonlight-common-c");
    let cmake_lists = common_c_dir.join("CMakeLists.txt");
    let header = common_c_dir.join("src").join("Limelight.h");

    // R8-5: an uninitialized (empty) submodule must fail with an actionable
    // message instead of a cryptic cmake error.
    let nested_ok = common_c_dir.join("enet").join("CMakeLists.txt").is_file()
        && common_c_dir.join("nanors").join("rs.h").is_file();
    if !cmake_lists.is_file() || !header.is_file() || !nested_ok {
        panic!(
            "moonlight_sys: the moonlight-common-c submodule at {} is missing or \
             not initialized.\nRun `git submodule update --init --recursive` \
             (or `make submodules`) and build again.",
            common_c_dir.display()
        );
    }

    // Re-run when the CMake inputs or the bound header change. C sources are
    // picked up by cmake's own incremental build, but this script only reruns
    // on the triggers below (see README).
    println!("cargo:rerun-if-changed={}", cmake_lists.display());
    println!("cargo:rerun-if-changed={}", common_c_dir.join("enet").join("CMakeLists.txt").display());
    println!("cargo:rerun-if-changed={}", header.display());
    println!("cargo:rerun-if-changed={}", manifest_dir.join("build.rs").display());

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR is set by cargo"));

    // --- Static C library build ------------------------------------------
    // BUILD_SHARED_LIBS=OFF yields libmoonlight-common-c.a; enet is always
    // built STATIC by its own CMakeLists and comes along as a dependency of
    // the moonlight-common-c target.
    let dst = cmake::Config::new(&common_c_dir)
        .define("BUILD_SHARED_LIBS", "OFF")
        .define("USE_MBEDTLS", "OFF")
        .define("CMAKE_BUILD_TYPE", "Release")
        .build_target("moonlight-common-c")
        .build();

    // The cmake crate builds into <OUT_DIR>/build; libmoonlight-common-c.a
    // lands in that directory's root, while enet's own project() call puts
    // libenet.a in the enet/ subdirectory.
    let lib_dir = dst.join("build");
    println!("cargo:rustc-link-search=native={}", lib_dir.display());
    println!("cargo:rustc-link-search=native={}", lib_dir.join("enet").display());
    println!("cargo:rustc-link-lib=static=moonlight-common-c");
    println!("cargo:rustc-link-lib=static=enet");

    // Transitive system deps of the vendored libs, probed explicitly because
    // cmake's PRIVATE linking does not reach the final Rust link.
    probe_and_link("openssl");
    probe_and_link("expat");

    // enet and moonlight-common-c use sockets, timers, threads and maths; link
    // the system libraries that have them so the final binary resolves them.
    let system_libs: &[&str] = match env::var("CARGO_CFG_TARGET_OS").as_deref() {
        Ok("windows") => &["ws2_32", "winmm"],
        _ => &["pthread", "m"],
    };
    for lib in system_libs {
        println!("cargo:rustc-link-lib={lib}");
    }
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        link_apple_compiler_runtime();
    }

    generate_bindings(&header, &out_dir);
}

/// nanors asks which vector instructions the processor has. On a Mac the
/// answer comes from clang's own runtime library, which Rust leaves out.
fn link_apple_compiler_runtime() {
    let output = std::process::Command::new("clang")
        .arg("-print-resource-dir")
        .output()
        .expect("clang, from Apple's command line tools, could not be run");
    let folder = String::from_utf8_lossy(&output.stdout);
    println!("cargo:rustc-link-search=native={}/lib/darwin", folder.trim());
    println!("cargo:rustc-link-lib=static=clang_rt.osx");
}

/// Probe a system library with pkg-config and emit its link directives.
fn probe_and_link(name: &str) {
    match pkg_config::Config::new().probe(name) {
        // pkg-config emits the cargo:rustc-link-* directives itself.
        Ok(_) => {}
        Err(err) => panic!(
            "moonlight_sys: could not locate system library `{name}` via pkg-config: {err}.\n\
             Install its development package (openssl and libexpat) and build again."
        ),
    }
}

/// Types referenced by the allowlisted `Li*` signatures and callback structs.
/// bindgen does not pull these in automatically, so they are allowlisted
/// explicitly (story plan, Design Notes).
const TYPE_ALLOWLIST: &str = concat!(
    r"^(STREAM_CONFIGURATION|LENTRY|DECODE_UNIT|DECODER_RENDERER_CALLBACKS|",
    r"OPUS_MULTISTREAM_CONFIGURATION|AUDIO_RENDERER_CALLBACKS|",
    r"CONNECTION_LISTENER_CALLBACKS|SERVER_INFORMATION|RTP_AUDIO_STATS|",
    r"RTP_VIDEO_STATS|SS_HDR_METADATA|CLIENT_KEYPAIR|CLIENT_KEYPAIR_CONFIG|",
    r"PAIRING_CONTEXT|PAIRING_CONFIG|HTTP_REQUEST_DATA|VIDEO_FRAME_HANDLE|",
    r"LiLogMessage|",
    r"DecoderRenderer(Setup|Start|Stop|Cleanup|SubmitDecodeUnit)|",
    r"AudioRenderer(Init|Start|Stop|Cleanup|DecodeAndPlaySample)|",
    r"ConnListener(StageStarting|StageComplete|StageFailed|ConnectionStarted|",
    r"ConnectionTerminated|Rumble|ConnectionStatusUpdate|SetHdrMode|",
    r"RumbleTriggers|SetMotionEventState|SetAdaptiveTriggers|SetControllerLED))$",
);

/// Generate raw bindings from the public moonlight-common-c header.
fn generate_bindings(header: &Path, out_dir: &Path) {
    let header_arg = header
        .to_str()
        .expect("Limelight.h path is not valid UTF-8")
        .to_string();

    let bindings = bindgen::Builder::default()
        .header(header_arg)
        .clang_arg("-x")
        .clang_arg("c")
        .clang_arg("-std=c11")
        // Public API surface: functions and constants.
        .allowlist_function(r"Li.*")
        .allowlist_var(r"LI_.*")
        .allowlist_var(r"DR_.*")
        .allowlist_var(r"CAPABILITY_.*")
        .allowlist_var(r"VIDEO_FORMAT_.*")
        .allowlist_var(r"AUDIO_CONFIGURATION.*")
        // Input event constants (LiSendKeyboardEvent / LiSendMouseButtonEvent
        // parameters and flags) — used by gamestream_client::input.
        .allowlist_var(r"KEY_ACTION_.*")
        .allowlist_var(r"MODIFIER_.*")
        .allowlist_var(r"BUTTON_.*")
        .allowlist_var(r"SS_KBE_FLAG_NON_NORMALIZED")
        // Structs/typedefs those signatures reference.
        .allowlist_type(TYPE_ALLOWLIST)
        .generate()
        .expect("bindgen failed to generate bindings for Limelight.h");

    let out_path = out_dir.join("bindings.rs");
    bindings
        .write_to_file(&out_path)
        .expect("could not write generated bindings to OUT_DIR");
}