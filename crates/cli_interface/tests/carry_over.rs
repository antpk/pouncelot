//! Runs the real binary against temporary folders to check *when* settings are
//! carried over from Project X: before the config folder is created and before
//! `pair` loads the client identity. The copy itself is tested in
//! `device_manager`. Linux only: Project X never ran elsewhere, and other
//! systems ignore these variables, so the test would reach the real settings.
#![cfg(target_os = "linux")]

use std::error::Error;
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use gamestream_client::ClientIdentity;
use tempfile::TempDir;

/// Runs `pouncelot <args>` with its home, config and runtime folders in `home`.
fn pouncelot(home: &Path, args: &[&str]) -> std::io::Result<Output> {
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
        .output()
}

#[test]
fn pair_uses_the_identity_from_project_x() -> Result<(), Box<dyn Error>> {
    let home = TempDir::new()?;
    let old = home.path().join("xdg/project-x/gamestream");
    let id = ClientIdentity::load_or_create(&old)?.unique_id().to_owned();

    // Nothing listens on port 1, so pairing itself fails.
    let out = pouncelot(home.path(), &["pair", "127.0.0.1:1"])?;
    assert_eq!(out.status.code(), Some(1));

    let new = home.path().join("xdg/pouncelot/gamestream");
    for file in ["client.key", "client.crt", "uniqueid"] {
        assert_eq!(fs::read(new.join(file))?, fs::read(old.join(file))?, "{file}");
    }
    assert_eq!(ClientIdentity::load_or_create(&new)?.unique_id(), id);
    Ok(())
}

#[test]
fn startup_copies_the_config_before_creating_the_folder() -> Result<(), Box<dyn Error>> {
    let home = TempDir::new()?;
    // config.yaml ignores $XDG_CONFIG_HOME, so this covers both base folders.
    let old = home.path().join(".config/project-x");
    fs::create_dir_all(&old)?;
    fs::write(old.join("config.yaml"), "devices: []\n")?;
    ClientIdentity::load_or_create(home.path().join("xdg/project-x/gamestream"))?;

    // Refuses to overwrite an existing config, which is now the copied one.
    let out = pouncelot(home.path(), &["--generate-config"])?;
    assert_eq!(out.status.code(), Some(1));

    let new = home.path().join(".config/pouncelot/config.yaml");
    assert_eq!(fs::read_to_string(new)?, "devices: []\n");
    assert!(home.path().join("xdg/pouncelot/gamestream/client.key").is_file());
    Ok(())
}

#[test]
fn failed_copy_stops_the_app_before_it_creates_anything() -> Result<(), Box<dyn Error>> {
    let home = TempDir::new()?;
    let old = home.path().join("xdg/project-x/gamestream");
    fs::create_dir_all(&old)?;
    // Cannot be copied, not even by root.
    std::os::unix::fs::symlink("/nonexistent/pouncelot-test", old.join("client.key"))?;

    for args in [&["pair", "127.0.0.1:1"][..], &["--generate-config"][..]] {
        let out = pouncelot(home.path(), args)?;
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{stderr}");
        assert!(stderr.contains("could not copy your Project X settings"), "{stderr}");
        assert!(!home.path().join("xdg/pouncelot").exists());
        assert!(!home.path().join(".config").exists());
    }
    Ok(())
}
