//! The built program names its version: on `--version` and in the first log line.

use std::process::Command;

fn run(flag: &str) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_pouncelot"))
        .arg(flag)
        .env("RUST_LOG", "info")
        .output()
        .expect("the program starts")
}

#[test]
fn version_flags_print_the_version_and_the_log_starts_with_it() {
    let version = env!("CARGO_PKG_VERSION");
    for flag in ["--version", "-V"] {
        let output = run(flag);
        assert!(output.status.success(), "{flag}: {output:?}");
        assert_eq!(String::from_utf8_lossy(&output.stdout), format!("pouncelot {version}\n"));
        let log = String::from_utf8_lossy(&output.stderr);
        let first = log.lines().next().expect("a log line");
        assert!(first.contains(&format!("Pouncelot {version} (")), "{first}");
        assert!(first.is_ascii(), "{first}");
    }
}
