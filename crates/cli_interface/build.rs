//! Gives the Windows program its icon. Does nothing for other systems.

use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../../assets/pouncelot.ico");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("cargo sets OUT_DIR"));
    let script = out.join("pouncelot.rc");
    let object = out.join("pouncelot-icon.o");
    let icon = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"))
        .join("../../assets/pouncelot.ico");
    let icon = icon.display().to_string().replace('\\', "/");
    std::fs::write(&script, format!("1 ICON \"{icon}\"\n")).expect("write the icon script");
    let done = Command::new("llvm-windres")
        .args(["--target=x86_64-w64-mingw32", "-O", "coff"])
        .arg(&script)
        .arg(&object)
        .status()
        .expect("llvm-windres (part of LLVM) is needed for the Windows icon");
    assert!(done.success(), "llvm-windres failed");
    println!("cargo:rustc-link-arg-bins={}", object.display());
}
