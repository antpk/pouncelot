//! Start-up step: the commands that answer in the terminal and exit.

use core_pipeline::{benchmark_yuv420_to_rgb24, cli_discovery};
use device_manager::app_paths;
#[cfg(feature = "benchmark")]
use log::error;
use log::{info, warn};
use std::io::Write;
use std::path::Path;

/// Run the commands that answer in the terminal; each of them ends the
/// program. Runs before settings or devices are touched.
pub(crate) fn run_early_commands(args: &[String]) {
    // Early CLI flag check: --help / -h (before any device or window init)
    handle_help_if_requested(args);

    // Early CLI flag check: --version / -V (before any device or window init)
    handle_version_if_requested(args);

    // Early CLI subcommand: pair (before any config loading or device init)
    if args.get(1).map(String::as_str) == Some("pair") {
        crate::config_start::carry_over_settings_or_exit();
        std::process::exit(run_pair(&args[2..]));
    }

    // Early CLI flag check: --list-devices (before any config loading)
    if args.iter().any(|a| a == "--list-devices") {
        info!("Listing V4L2 devices (--list-devices flag detected)");
        let devices = cli_discovery::enumerate_v4l2_devices();
        let output = cli_discovery::format_devices_for_output(&devices);
        print!("{}", output);
        std::process::exit(0);
    }

    // Early CLI flag check: --benchmark (before any config loading)
    if args.iter().any(|a| a == "--benchmark") {
        info!("Running pipeline latency benchmark (--benchmark flag detected)");

        #[cfg(feature = "benchmark")]
        {
            // This branch always exits, so main's own set-up never runs twice.
            core_pipeline::init_ffmpeg();
            info!("V4L2 device support registered");

            let use_mock = crate::capture_loop::use_mock_capture();
            let target_fps: u32 = args
                .iter()
                .position(|a| a == "--fps")
                .and_then(|i| args.get(i + 1).and_then(|s| s.parse().ok()))
                .unwrap_or(30);
            let duration: f64 = args
                .iter()
                .position(|a| a == "--duration")
                .and_then(|i| args.get(i + 1).and_then(|s| s.parse().ok()))
                .unwrap_or(5.0);
            if target_fps == 0 {
                eprintln!("Error: --fps must be positive");
                std::process::exit(1);
            }
            if duration <= 0.0 {
                eprintln!("Error: --duration must be positive");
                std::process::exit(1);
            }

            match core_pipeline::benchmark::run_real_benchmark(duration, target_fps, use_mock) {
                Ok(result) => {
                    // Human-readable table to stdout
                    result.print_table();
                    // JSON for CI automation to stderr
                    result.print_json();

                    if !core_pipeline::validate_target(&result.stats) {
                        std::process::exit(1);
                    }

                    // Benchmark succeeded — exit before normal application startup
                    std::process::exit(0);
                }
                Err(e) => {
                    error!("Benchmark failed: {}", e);
                    eprintln!("Benchmark error: {}", e);
                    std::process::exit(1);
                }
            }
        }

        #[cfg(not(feature = "benchmark"))]
        {
            warn!("Benchmarking not enabled. Build with --features benchmark to run benchmarks.");
            eprintln!("Error: benchmark feature required for benchmarking.");
            eprintln!("Rebuild with: cargo build --features benchmark");
        }
    }
}

/// `--generate-config`: write the sample settings and exit.
pub(crate) fn generate_config_if_requested(args: &[String], config_path: &Path) {
    // --generate-config: write the commented sample config for hand editing
    // and exit. Never overwrites an existing file.
    if args.iter().any(|a| a == "--generate-config") {
        if config_path.exists() {
            eprintln!("A config already exists at {}; not overwriting it.", config_path.display());
            std::process::exit(1);
        }
        match crate::config_start::generate_sample_config(config_path) {
            Ok(()) => {
                println!("Wrote a sample config to {}", config_path.display());
                std::process::exit(0);
            }
            Err(e) => {
                eprintln!("Failed to create sample config: {}", e);
                std::process::exit(1);
            }
        }
    }
}

/// Run the conversion benchmarks when the environment asks for them.
pub(crate) fn run_startup_benchmark_if_requested() {
    // Conversion benchmarks cost ~150 CPU conversions and would delay the
    // first frame, so they only run when POUNCELOT_STARTUP_BENCHMARK=1.
    if app_paths::ENV_STARTUP_BENCHMARK.get().as_deref() == Some("1") {
        info!("POUNCELOT_STARTUP_BENCHMARK=1 set — running startup conversion benchmarks");
        run_benchmarks();
    }
}

/// Run a quick benchmark of the YUV→RGB conversion at common resolutions.
fn run_benchmarks() {
    info!("Running YUV→RGB conversion benchmarks...");

    for (label, w, h) in &[
        ("720p", 1280, 720),
        ("1080p", 1920, 1080),
        ("4K", 3840, 2160),
    ] {
        if let Some(avg_ms) = benchmark_yuv420_to_rgb24(*w, *h, 50) {
            info!("  {} conversion: {:.3} ms/frame (target: < 5ms)", label, avg_ms);
        } else {
            warn!("  {} benchmark skipped (swscale not available)", label);
        }
    }
}

/// Returns true when the command line asks for help/usage output.
fn wants_help(args: &[String]) -> bool {
    args.iter().any(|a| a == "--help" || a == "-h")
}

/// Returns true when the command line asks for the version.
fn wants_version(args: &[String]) -> bool {
    args.iter().skip(1).any(|a| a == "--version" || a == "-V")
}

/// The text `--version` prints: the program name and its version, plain
/// ASCII, built from the package version — never a fixed number.
fn version_line() -> String {
    format!("pouncelot {}", env!("CARGO_PKG_VERSION"))
}

/// Print the program version and exit. Runs before any device or window
/// initialization, like `--help`.
fn handle_version_if_requested(args: &[String]) {
    if wants_version(args) {
        // A closed pipe is not worth a panic (release builds abort on one).
        let _ = writeln!(std::io::stdout(), "{}", version_line());
        std::process::exit(0);
    }
}

/// The `--source <name|number>` value (ticket 11): the source this copy
/// should open, set by another copy's feeds list. `None` when the flag is
/// absent or has no value after it.
pub(crate) fn source_flag(args: &[String]) -> Option<String> {
    args.iter()
        .position(|a| a == "--source")
        .and_then(|i| args.get(i + 1))
        .cloned()
}

/// Task G: the `--picked` flag — this copy was opened as a pick ("open in
/// new window" from another copy's feeds list). The flag alone does
/// nothing; `choose_feed` only counts it next to a `--source` that resolved
/// to exactly that source. A restart strips it again (task G,
/// `config_save::restart_args`).
pub(crate) fn picked_flag(args: &[String]) -> bool {
    args.iter().any(|a| a == "--picked")
}

/// The text `--help` prints. `config_path` is this system's default settings
/// file, from [`app_paths`].
fn help_text(config_path: &Path) -> String {
    format!(
        "pouncelot - see and control your other computers in one window\n\
         \n\
         Usage:\n\
         \x20 pouncelot [OPTIONS]\n\
         \n\
         Options:\n\
         \x20 --list-devices        List detected capture cards and exit (Linux)\n\
         \x20 --generate-config     Write a commented sample config (if none exists) and exit\n\
         \x20 --source <name|number> Start on this source; feed switches are not\n\
         \x20                        remembered (used for windows opened from\n\
         \x20                        another window's feeds list)\n\
         \x20 --benchmark           Run a pipeline latency benchmark and exit\n\
         \x20 --fps <N>             Benchmark target frames per second (default: 30)\n\
         \x20 --duration <N>        Benchmark duration in seconds (default: 5.0)\n\
         \x20 -h, --help            Print this help and exit\n\
         \x20 -V, --version         Print the program version and exit\n\
         \n\
         Commands:\n\
         \x20 pair <host[:port]>    Pair with a Sunshine host and exit\n\
         \n\
         Settings file:\n\
         \x20 {}\n\
         \n\
         Environment:\n\
         \x20 POUNCELOT_CONFIG      Use another settings file\n\
         \x20 POUNCELOT_HOME        Folder for settings and log (Windows and macOS)\n\
         \x20 POUNCELOT_MOCK        Made-up pictures, no devices or network needed\n\
         \x20 INCUS_CONF            Folder of the Incus client settings\n\
         \x20 RUST_LOG              How much to log, for example info or debug\n\
         \n\
         More: https://github.com/antpk/pouncelot/tree/main/docs\n",
        config_path.display()
    )
}

/// Print a short usage summary and exit. Runs before any device or window
/// initialization so `--help` never touches hardware or the config file.
fn handle_help_if_requested(args: &[String]) {
    if wants_help(args) {
        print!("{}", help_text(&app_paths::default_config_path()));
        std::process::exit(0);
    }
}

/// Runs `pouncelot pair <host[:port]>`: generates a PIN, drives the
/// GameStream pairing state machine against the host, and exits non-zero
/// on failure. Runs before any config loading or device initialization.
fn run_pair(args: &[String]) -> i32 {
    let Some(target) = args.first() else {
        eprintln!("Usage: pouncelot pair <host[:port]>");
        return 1;
    };
    let (host, port) = match target.rsplit_once(':') {
        Some((host, port)) => match port.parse::<u16>() {
            Ok(port) => (host, port),
            Err(_) => {
                eprintln!("Error: invalid port in '{target}'");
                return 1;
            }
        },
        None => (target.as_str(), gamestream_client::DEFAULT_HTTP_PORT),
    };
    if host.is_empty() {
        eprintln!("Error: no host given");
        return 1;
    }

    // $XDG_CONFIG_HOME (dirs respects it) or ~/.config; the GameStream
    // identity and pinned host certificates live under pouncelot/gamestream.
    let Some(base_dir) = app_paths::gamestream_dir() else {
        eprintln!("Error: {}", app_paths::NO_CONFIG_DIR);
        return 1;
    };

    let identity = match gamestream_client::ClientIdentity::load_or_create(&base_dir) {
        Ok(identity) => identity,
        Err(e) => {
            eprintln!(
                "Error: could not load the client identity from {}: {e}",
                base_dir.display()
            );
            return 1;
        }
    };
    let client = match gamestream_client::HttpClient::new(&identity) {
        Ok(client) => client,
        Err(e) => {
            eprintln!("Error: could not build the GameStream client: {e}");
            return 1;
        }
    };

    // Check before showing a PIN, so re-running against a paired host does
    // not ask the user to enter a PIN that will never be used.
    if gamestream_client::already_paired(&identity, host, port) {
        println!("Already paired with {host}; nothing to do.");
        return 0;
    }

    let pin = match gamestream_client::generate_pin() {
        Ok(pin) => pin,
        Err(e) => {
            eprintln!("Error: could not generate a pairing PIN: {e}");
            return 1;
        }
    };
    println!("Pairing PIN: {pin}");
    println!("Enter this PIN in Sunshine's web UI: https://{host}:47990 → {pin}");

    // The host shows this name next to the client; avoid spaces, which the
    // state machine rejects (it falls back to its own default).
    let hostname = std::env::var("HOSTNAME").unwrap_or_default();
    let device_name = if hostname.is_empty() { "Pouncelot" } else { hostname.as_str() };

    match gamestream_client::pair(&client, &identity, host, port, &pin, device_name, |message| {
        println!("{message}");
    }) {
        Ok(gamestream_client::PairOutcome::Paired) => {
            println!("Paired with {host}; the host certificate was saved to {}", base_dir.display());
            0
        }
        Ok(gamestream_client::PairOutcome::AlreadyPaired) => {
            println!("Already paired with {host}; nothing to do.");
            0
        }
        Err(e) => {
            eprintln!("Error: pairing with {host} failed: {e}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_wants_help() {
        let s = |v: &str| vec![v.to_string()];
        assert!(wants_help(&s("pouncelot")) == false);
        assert!(wants_help(&["pouncelot".into(), "--help".into()]));
        assert!(wants_help(&["pouncelot".into(), "-h".into()]));
        // Flags that merely contain "help" must not trigger usage output.
        assert!(wants_help(&s("--list-devices")) == false);
        assert!(wants_help(&s("-hacked")) == false);
    }

    #[test]
    fn help_names_this_systems_settings_file() {
        let path = app_paths::default_config_path();
        assert!(help_text(&path).contains(&format!("\n  {}\n", path.display())));
    }

    #[test]
    fn test_wants_version() {
        let s = |v: &str| vec![v.to_string()];
        assert!(!wants_version(&s("pouncelot")));
        assert!(wants_version(&["pouncelot".into(), "--version".into()]));
        assert!(wants_version(&["pouncelot".into(), "-V".into()]));
        // Flags that merely contain "version" or start with "-V" must not trigger it.
        assert!(!wants_version(&["pouncelot".into(), "--versionx".into()]));
        assert!(!wants_version(&["pouncelot".into(), "-Vx".into()]));
        // The printed text is built from the package version, never a fixed number.
        assert_eq!(version_line(), format!("pouncelot {}", env!("CARGO_PKG_VERSION")));
    }

    // Ticket 11: `--source <name|number>` parsing for a spawned copy.
    #[test]
    fn test_source_flag() {
        assert_eq!(source_flag(&["pouncelot".into()]), None);
        assert_eq!(
            source_flag(&["pouncelot".into(), "--source".into(), "Cam Link".into()]).as_deref(),
            Some("Cam Link")
        );
        assert_eq!(
            source_flag(&["pouncelot".into(), "--fps".into(), "30".into(), "--source".into(), "2".into()])
                .as_deref(),
            Some("2")
        );
        // The flag with no value after it: treated as absent (falls back to
        // the remembered feed) rather than swallowing another flag.
        assert_eq!(source_flag(&["pouncelot".into(), "--source".into()]), None);
        // Empty value is still a value: resolve_source rejects it.
        assert_eq!(
            source_flag(&["pouncelot".into(), "--source".into(), "".into()]).as_deref(),
            Some("")
        );
    }

    // Task G: `--picked` parsing for a spawned copy. The flag is a plain
    // marker; whether it counts is decided by choose_feed (a resolved
    // `--source` must sit next to it).
    #[test]
    fn test_picked_flag() {
        assert!(!picked_flag(&["pouncelot".into()]));
        assert!(picked_flag(&["pouncelot".into(), "--source".into(), "cam".into(), "--picked".into()]));
        // Alone it is still seen (and choose_feed then ignores it).
        assert!(picked_flag(&["pouncelot".into(), "--picked".into()]));
        // A word that merely contains "picked" is not the flag.
        assert!(!picked_flag(&["pouncelot".into(), "--picked-up".into()]));
    }

}
