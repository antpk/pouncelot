//! Reading the Incus client's `config.yml` (plan rows N1-N3).

use std::ffi::OsString;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use serde::Deserialize;

/// Why a remote cannot be used. The texts never name a server; the
/// caller does that.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    /// The address is a local socket, which Pouncelot cannot reach.
    LocalSocket,
    /// The server signs in through a browser (OIDC).
    Oidc,
    /// The address cannot be read as an HTTPS URL with a host.
    BadAddress,
    /// Some other way of signing in that is not supported.
    SignIn,
}

impl fmt::Display for Reason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self {
            Reason::LocalSocket => "uses a local socket, which is not supported",
            Reason::Oidc => "signs in through a browser (OIDC), which is not supported",
            Reason::BadAddress => "has an address that cannot be read",
            Reason::SignIn => "uses a way of signing in that is not supported",
        };
        f.write_str(text)
    }
}

/// Whether a remote can be used as a Pouncelot source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Access {
    /// Usable over the network at this address.
    Usable { url: url::Url },
    /// Not usable, with the reason the picker shows.
    Unusable(Reason),
}

/// One server from the Incus config.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Remote {
    pub name: String,
    pub project: String,
    pub access: Access,
}

/// What went wrong while reading the config file. Neither variant
/// carries the file's text.
#[derive(Debug, thiserror::Error)]
pub enum FilesError {
    #[error("the Incus config file could not be read")]
    Read(io::ErrorKind),
    #[error("the Incus config file is not valid Incus config")]
    Damaged,
}

/// The Incus config folder: a non-empty `INCUS_CONF` is used as it is,
/// else `<app_data>/incus`, or the older `<home>/.config/incus` when only
/// that one holds a `config.yml`; `None` when nothing is set. The caller
/// passes the environment in. Certificates and keys are read from the
/// same folder.
pub fn config_dir(
    incus_conf: Option<OsString>,
    app_data: Option<PathBuf>,
    home: Option<PathBuf>,
) -> Option<PathBuf> {
    if let Some(conf) = incus_conf.filter(|conf| !conf.is_empty()) {
        return Some(PathBuf::from(conf));
    }
    let new = app_data.map(|app_data| app_data.join("incus"));
    let old = home.map(|home| home.join(".config").join("incus"));
    let set_up = |dir: &Option<PathBuf>| {
        dir.as_ref().is_some_and(|dir| dir.join("config.yml").is_file())
    };
    if set_up(&old) && !set_up(&new) {
        return old;
    }
    new.or(old)
}

/// The config folder from the real environment (`INCUS_CONF`, `HOME`,
/// `APPDATA`).
/// Windows does not set `HOME`; the profile folder takes its place. Since
/// version 7.0.1 the Incus client uses `%AppData%\incus` there and
/// `~/Library/Application Support/incus` on macOS, and moves an older
/// folder to it.
pub fn default_config_dir() -> Option<PathBuf> {
    let home = if cfg!(windows) {
        std::env::home_dir()
    } else {
        std::env::var_os("HOME").map(PathBuf::from)
    };
    let app_data = if cfg!(windows) {
        std::env::var_os("APPDATA")
            .filter(|dir| !dir.is_empty())
            .map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        home.as_ref().map(|home| home.join("Library/Application Support"))
    } else {
        None
    };
    config_dir(std::env::var_os("INCUS_CONF"), app_data, home)
}

/// Reads `dir/config.yml` and returns its remotes sorted by name. A
/// missing folder or file gives an empty list (plan row N2); a file
/// that cannot be read or is not valid gives an error.
pub fn read_remotes(dir: &Path) -> Result<Vec<Remote>, FilesError> {
    let path = dir.join("config.yml");
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        // No file means no Incus servers are set up on this machine.
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            log::debug!("no Incus config file under {}", dir.display());
            return Ok(Vec::new());
        }
        Err(err) => return Err(FilesError::Read(err.kind())),
    };
    // The parse error is dropped on purpose: it can quote the file.
    let file: ConfigFile = serde_yaml_ng::from_str(&text).map_err(|_| FilesError::Damaged)?;
    let mut remotes = Vec::new();
    for (name, raw) in file.remotes {
        // Public image servers are not user servers (plan row N1).
        if raw.public == Some(true) {
            continue;
        }
        // Only plain Incus servers; simplestreams and the like are not.
        match raw.protocol.as_deref() {
            None | Some("") | Some("incus") => {}
            _ => continue,
        }
        let access = match (raw.addr.as_deref(), raw.auth_type.as_deref()) {
            (Some(addr), _) if addr.starts_with("unix:") => Access::Unusable(Reason::LocalSocket),
            (_, Some("oidc")) => Access::Unusable(Reason::Oidc),
            (_, Some(auth)) if !auth.is_empty() && auth != "tls" => {
                Access::Unusable(Reason::SignIn)
            }
            _ => network_access(raw.addr.as_deref(), raw.last_working_address.as_deref()),
        };
        let project = match raw.project.as_deref() {
            Some(project) if !project.is_empty() => project.to_string(),
            _ => "default".to_string(),
        };
        remotes.push(Remote {
            name,
            project,
            access,
        });
    }
    Ok(remotes)
}

/// Picks one address from `addr` — which may hold several separated by
/// commas — and parses it as an HTTPS URL. `last_working` wins when it
/// is one of the addresses, else the first one. The URL is kept as the
/// `url` crate gives it: IPv6 in brackets works, and a missing port
/// means 443, as the incus command does.
fn network_access(addr: Option<&str>, last_working: Option<&str>) -> Access {
    let Some(addr) = addr else {
        return Access::Unusable(Reason::BadAddress);
    };
    let addresses: Vec<&str> = addr
        .split(',')
        .map(str::trim)
        .filter(|address| !address.is_empty())
        .collect();
    let chosen = last_working
        .and_then(|last| addresses.contains(&last).then_some(last))
        .or_else(|| addresses.first().copied());
    let Some(chosen) = chosen else {
        return Access::Unusable(Reason::BadAddress);
    };
    match url::Url::parse(chosen) {
        // A user name, password or fragment has no place here and would
        // otherwise show up wherever the address does.
        Ok(url)
            if url.scheme() == "https"
                && url.host().is_some()
                && url.username().is_empty()
                && url.password().is_none()
                && url.fragment().is_none() =>
        {
            Access::Usable { url }
        }
        _ => Access::Unusable(Reason::BadAddress),
    }
}

/// The parts of `config.yml` this crate reads; unknown fields are
/// ignored.
#[derive(Deserialize)]
struct ConfigFile {
    /// Sorted by name because a `BTreeMap` iterates in key order.
    #[serde(default)]
    remotes: std::collections::BTreeMap<String, RawRemote>,
}

#[derive(Deserialize)]
struct RawRemote {
    #[serde(default)]
    addr: Option<String>,
    #[serde(default)]
    project: Option<String>,
    #[serde(default)]
    protocol: Option<String>,
    #[serde(default)]
    public: Option<bool>,
    #[serde(default)]
    auth_type: Option<String>,
    #[serde(default)]
    last_working_address: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usable(url: &str) -> Access {
        Access::Usable {
            url: url::Url::parse(url).expect("test address parses"),
        }
    }

    #[test]
    fn config_dir_table() {
        let home = Path::new("/home/someone");
        let cases: &[
            (
                Option<OsString>,
                Option<PathBuf>,
                Option<&str>,
            )
        ] = &[
            // INCUS_CONF set: used as it is, home does not matter.
            (
                Some(OsString::from("/etc/incus-alt")),
                Some(home.to_path_buf()),
                Some("/etc/incus-alt"),
            ),
            (
                Some(OsString::from("/etc/incus-alt")),
                None,
                Some("/etc/incus-alt"),
            ),
            // INCUS_CONF empty: falls back to the home folder.
            (Some(OsString::from("")), Some(home.to_path_buf()), Some("/home/someone/.config/incus")),
            // INCUS_CONF unset: the home folder decides.
            (None, Some(home.to_path_buf()), Some("/home/someone/.config/incus")),
            // Neither set: no folder at all.
            (None, None, None),
        ];
        for (incus_conf, home, expected) in cases {
            let got = config_dir(incus_conf.clone(), None, home.clone());
            match expected {
                Some(path) => assert_eq!(got, Some(PathBuf::from(path))),
                None => assert_eq!(got, None),
            }
        }
    }

    /// A new Incus client keeps its files under the app data; the older
    /// folder counts only while it alone holds a setup.
    #[test]
    fn the_new_folder_wins_unless_only_the_old_one_is_set_up() {
        let app_data = tempfile::tempdir().expect("temp dir");
        let home = tempfile::tempdir().expect("temp dir");
        let new = app_data.path().join("incus");
        let old = home.path().join(".config").join("incus");
        let find = |conf: Option<&str>| {
            config_dir(
                conf.map(OsString::from),
                Some(app_data.path().to_path_buf()),
                Some(home.path().to_path_buf()),
            )
        };
        assert_eq!(find(None).as_ref(), Some(&new), "nothing is set up");
        std::fs::create_dir_all(&old).expect("the old folder");
        std::fs::write(old.join("config.yml"), "").expect("the old setup");
        assert_eq!(find(None).as_ref(), Some(&old), "only the old one is set up");
        std::fs::create_dir(&new).expect("the new folder");
        assert_eq!(find(None).as_ref(), Some(&old), "the new one is empty");
        std::fs::write(new.join("config.yml"), "").expect("the new setup");
        assert_eq!(find(None).as_ref(), Some(&new), "both are set up");
        assert_eq!(find(Some("/etc/incus-alt")), Some(PathBuf::from("/etc/incus-alt")));
    }

    /// Every system looks where its Incus client keeps the files. Reads
    /// only the environment and whether a `config.yml` exists.
    #[test]
    fn the_real_folder_is_the_one_of_this_system() {
        if std::env::var_os("INCUS_CONF").is_some() {
            return;
        }
        let Some(dir) = default_config_dir() else {
            return;
        };
        let old = Path::new(".config").join("incus");
        let new = if cfg!(windows) {
            let app_data = std::env::var_os("APPDATA").map(PathBuf::from);
            app_data.unwrap_or_default().join("incus")
        } else if cfg!(target_os = "macos") {
            Path::new("Library/Application Support").join("incus")
        } else {
            old.clone()
        };
        assert!(dir.ends_with(&new) || (dir.ends_with(&old) && dir.join("config.yml").is_file()));
    }

    const ONE_CONFIG: &str = "\
remotes:
  web:
    addr: https://incus.example.com:8443
    auth_type: tls
    project: team-a
  images:
    addr: https://images.example.com
    protocol: simplestreams
    public: true
  local:
    addr: unix://
    auth_type: tls
  browser:
    addr: https://browser.example.com
    auth_type: oidc
  plain:
    addr: https://plain.example.com
  six:
    addr: https://[fd00::1]:8443
  moved:
    addr: https://old.example.com, https://new.example.com
    last_working_address: https://new.example.com
    auth_type: tls
  quiet:
    addr: https://quiet.example.com
    auth_type: ''
  broken:
    addr: nonsense
  login:
    addr: https://user:secret@login.example.com
";

    #[test]
    fn reads_one_config_file() {
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::write(dir.path().join("config.yml"), ONE_CONFIG).expect("write config");
        let remotes = read_remotes(dir.path()).expect("read remotes");
        let names: Vec<&str> = remotes.iter().map(|r| r.name.as_str()).collect();
        // Sorted by name; the public simplestreams server is left out.
        assert_eq!(names, ["broken", "browser", "local", "login", "moved", "plain", "quiet", "six", "web"]);
        let by_name = |name: &str| remotes.iter().find(|r| r.name == name).expect("remote present");
        assert_eq!(by_name("web").project, "team-a");
        assert_eq!(by_name("web").access, usable("https://incus.example.com:8443"));
        assert_eq!(by_name("local").access, Access::Unusable(Reason::LocalSocket));
        assert_eq!(by_name("browser").access, Access::Unusable(Reason::Oidc));
        assert_eq!(by_name("plain").project, "default");
        assert_eq!(by_name("plain").access, usable("https://plain.example.com"));
        // IPv6 in brackets keeps its port.
        assert_eq!(by_name("six").access, usable("https://[fd00::1]:8443"));
        // last_working_address wins over the first address.
        assert_eq!(by_name("moved").access, usable("https://new.example.com"));
        // An empty auth_type goes on like tls.
        assert_eq!(by_name("quiet").access, usable("https://quiet.example.com"));
        // A missing port means 443, as the incus command does.
        match &by_name("plain").access {
            Access::Usable { url } => assert_eq!(url.port_or_known_default(), Some(443)),
            _ => panic!("plain should be usable"),
        }
        assert_eq!(by_name("broken").access, Access::Unusable(Reason::BadAddress));
        assert_eq!(by_name("login").access, Access::Unusable(Reason::BadAddress));
    }

    #[test]
    fn missing_folder_gives_no_remotes() {
        let dir = tempfile::tempdir().expect("temp dir");
        let remotes = read_remotes(&dir.path().join("no-such-folder")).expect("empty result");
        assert!(remotes.is_empty());
    }

    #[test]
    fn damaged_yaml_is_an_error_without_the_text() {
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::write(dir.path().join("config.yml"), "remotes: [oops").expect("write config");
        let err = read_remotes(dir.path()).expect_err("damaged file");
        assert!(matches!(err, FilesError::Damaged));
        assert!(!err.to_string().contains("oops"));
    }

    #[test]
    fn reason_texts_are_fixed() {
        assert_eq!(
            Reason::LocalSocket.to_string(),
            "uses a local socket, which is not supported"
        );
        assert_eq!(
            Reason::Oidc.to_string(),
            "signs in through a browser (OIDC), which is not supported"
        );
        assert_eq!(
            Reason::BadAddress.to_string(),
            "has an address that cannot be read"
        );
        assert_eq!(
            Reason::SignIn.to_string(),
            "uses a way of signing in that is not supported"
        );
    }
}