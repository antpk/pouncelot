//! Reads the Incus client's configuration so Pouncelot can offer its
//! remotes in the source picker (epic-spice-sources, story 1a).
//!
//! The Incus client keeps one YAML file, `config.yml`, in its config
//! folder (`~/.config/incus` by default, or the folder `INCUS_CONF`
//! points at). Each entry under `remotes:` is one server. This crate
//! turns those entries into [`files::Remote`] values and marks the ones
//! that cannot be used, with a reason the picker can show.
//!
//! Nothing here connects to a server; it only reads the file. The
//! caller names the server in any message that mentions it, because
//! the reasons in this crate never carry a name or file contents.

pub mod files;
pub mod tls;
