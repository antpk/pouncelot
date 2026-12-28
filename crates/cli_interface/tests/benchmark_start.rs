//! Runs the real binary to check that `--benchmark` sets up FFmpeg's device
//! support itself: main calls `run_early_commands` before `init_ffmpeg`, and
//! the benchmark branch exits, so without its own set-up a real-card benchmark
//! would run with no V4L2 device formats registered. `--list-devices` must not
//! gain that side effect. Linux only: the V4L2 registration is Linux-specific.
#![cfg(target_os = "linux")]

use std::error::Error;
use std::process::{Command, Output};

use tempfile::TempDir;

/// Runs `pouncelot <args>` with its home, config and runtime folders in `home`.
fn pouncelot(home: &TempDir, args: &[&str]) -> std::io::Result<Output> {
    let home = home.path();
    let mut command = Command::new(env!("CARGO_BIN_EXE_pouncelot"));
    command.args(args).env_clear();
    // The build image finds the SPICE library through this variable.
    if let Some(path) = std::env::var_os("LD_LIBRARY_PATH") {
        command.env("LD_LIBRARY_PATH", path);
    }
    command
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join("xdg"))
        .env("XDG_RUNTIME_DIR", home)
        .env("POUNCELOT_MOCK", "1")
        .env("RUST_LOG", "info")
        .output()
}

#[test]
#[cfg(feature = "benchmark")]
fn benchmark_sets_up_ffmpeg_first() -> Result<(), Box<dyn Error>> {
    let home = TempDir::new()?;
    let output = pouncelot(&home, &["--benchmark", "--duration", "0.1"])?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    // The exit code depends on how fast the machine is; only the log matters.
    assert!(
        stderr.contains("V4L2 device support registered"),
        "expected the benchmark branch to register FFmpeg device support; stderr:\n{stderr}"
    );
    Ok(())
}

#[test]
fn listing_devices_does_not_set_up_ffmpeg() -> Result<(), Box<dyn Error>> {
    let home = TempDir::new()?;
    let output = pouncelot(&home, &["--list-devices"])?;
    assert!(output.status.success(), "--list-devices should succeed");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !stderr.contains("V4L2 device support registered"),
        "--list-devices must not trigger FFmpeg set-up; stderr:\n{stderr}"
    );
    Ok(())
}
