//! Reads the Incus client's configuration so Pouncelot can offer its
//! remotes in the source picker, and lists the virtual machines of one
//! server (epic-spice-sources, stories 1a and 1c).
//!
//! The Incus client keeps one YAML file, `config.yml`, in its config
//! folder (`~/.config/incus` by default, or the folder `INCUS_CONF`
//! points at). Each entry under `remotes:` is one server. [`files`]
//! turns those entries into [`files::Remote`] values and marks the ones
//! that cannot be used, with a reason the picker can show; [`tls`]
//! builds the TLS settings for one remote; [`api`] lists the virtual
//! machines of a remote over its API.
//!
//! The reasons in [`files`] and the errors in [`api`] never carry a
//! server name, an address, file contents or a server's answer; the
//! caller names the server in any message that mentions it.
//! [`bridge`] carries one console's websockets over a private local
//! socket for the SPICE driver.

pub mod api;
pub mod bridge;
pub mod files;
pub mod tls;

// The exclusive socket pairs for the Windows bridge (T13 task B1a). Nothing
// uses it yet; the bridge takes it in task B3.
#[cfg(windows)]
#[allow(dead_code)]
mod socket_pair;
