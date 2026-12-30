//! T12b task B — change one source's `auto_control` value in `config.yaml`
//! *without rewriting the file*, so comments, key order, unknown keys and
//! every other setting stay byte for byte.
//!
//! [`set_auto_control`] edits the YAML text directly: it replaces the one
//! `auto_control` line of the target device, or inserts one, and then parses
//! old and new text back into [`AppConfig`] — the old one with the intended
//! change applied must equal the new one, or nothing is written. Flow style,
//! anchors and anything else unusual therefore fails safely instead of
//! corrupting the file.
//!
//! [`lock_config`] is the sibling `<name>.lock` file lock every writer takes
//! first (the settings panel save path holds it across its conflict check and
//! write, see `windowing::config_save::run_save`).

use std::fs::{File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

use log::debug;
use pouncelot_config::AppConfig;

use crate::config::{fingerprint, write_verified, ConfigFingerprint, SaveError};

/// A blocking exclusive lock on the config's sibling `<name>.lock` file.
///
/// The lock is an advisory `flock` held by the inner [`File`]; dropping the
/// guard closes the file and releases it. The lock file itself is never
/// written to.
pub struct ConfigLock {
    // Never read: the guard exists so the file (and with it the flock) stays
    // open until the guard drops.
    #[allow(dead_code)]
    file: File,
}

/// The lock file for a config path: `<name>.lock` next to `<name>`.
fn lock_path_for(path: &Path) -> PathBuf {
    let mut name = path
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_else(|| std::ffi::OsString::from("config"));
    name.push(".lock");
    path.with_file_name(name)
}

/// Take the blocking exclusive lock for `path`: `flock(LOCK_EX)` on the
/// sibling `<name>.lock` file, created when missing. Blocks until the lock
/// is held; released when the returned guard drops.
pub fn lock_config(path: &Path) -> io::Result<ConfigLock> {
    let lock = lock_path_for(path);
    let file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(&lock)?;
    file.lock()?;
    debug!("config lock held: {}", lock.display());
    Ok(ConfigLock { file })
}

/// The fingerprints [`set_auto_control`] observed before and after the edit.
/// They are equal when nothing had to be written (the value was already set).
#[derive(Debug, Clone, PartialEq)]
pub struct AutoControlSaved {
    pub before: ConfigFingerprint,
    pub after: ConfigFingerprint,
}

/// Set one source's `auto_control` flag in the config at `path`, editing the
/// YAML text in place under [`lock_config`].
///
/// Comments, key order, unknown keys and every other setting survive byte
/// for byte: only the target device's `auto_control` line is replaced — or one
/// line inserted when the key is absent and the flag goes on. The edited text
/// is verified against the parsed original before anything is written; when
/// the source already holds the wanted value (or the key is absent while
/// turning off) nothing is written at all.
pub fn set_auto_control(
    path: &Path,
    source_name: &str,
    on: bool,
) -> Result<AutoControlSaved, SaveError> {
    let _lock = lock_config(path)
        .map_err(|e| SaveError::Io(format!("lock {}: {e}", lock_path_for(path).display())))?;
    let before = fingerprint(path);
    let text = std::fs::read_to_string(path)
        .map_err(|e| SaveError::Io(format!("read {} failed: {e}", path.display())))?;

    let edited = edit_auto_control(&text, source_name, on)?;
    if edited == text {
        // Already in the wanted state: write nothing. But a value written in
        // a form the editor does not find (a quoted key, say) must not be
        // reported as saved.
        verify_edit(&text, &edited, source_name, on)?;
        return Ok(AutoControlSaved {
            before: before.clone(),
            after: before,
        });
    }
    verify_edit(&text, &edited, source_name, on)?;
    write_verified(path, &edited)?;
    let after = fingerprint(path);
    debug!("auto_control({source_name}) = {on} written to {}", path.display());
    Ok(AutoControlSaved { before, after })
}

/// Parse both texts and require that the only difference is the target
/// device's `auto_control` flag.
fn verify_edit(old: &str, new: &str, source_name: &str, on: bool) -> Result<(), SaveError> {
    let old_cfg: AppConfig = serde_yaml_ng::from_str(old)
        .map_err(|e| unable(format!("the original config does not parse: {e}")))?;
    let new_cfg: AppConfig = serde_yaml_ng::from_str(new)
        .map_err(|e| unable(format!("the edited config does not parse: {e}")))?;
    let mut expected = old_cfg;
    match expected.devices.iter_mut().find(|d| d.name == source_name) {
        Some(device) => device.auto_control = on,
        None => return Err(unable(format!("no source named {source_name:?}"))),
    }
    if expected != new_cfg {
        return Err(unable(
            "the edit changes more than the one source's auto_control flag",
        ));
    }
    Ok(())
}

fn unable(message: impl Into<String>) -> SaveError {
    SaveError::Io(format!("cannot change this file safely: {}", message.into()))
}

/// The edited YAML text: the target device's `auto_control` line replaced,
/// or one inserted at the device's key indentation. The original text back
/// when there is nothing to do (the flag already holds the wanted value, or
/// the key is absent while turning off).
fn edit_auto_control(text: &str, source_name: &str, on: bool) -> Result<String, SaveError> {
    // The device index comes from the parsed config: exactly one source must
    // carry the name.
    let cfg: AppConfig = serde_yaml_ng::from_str(text)
        .map_err(|e| unable(format!("the config does not parse: {e}")))?;
    let matches: Vec<usize> = cfg
        .devices
        .iter()
        .enumerate()
        .filter(|(_, device)| device.name == source_name)
        .map(|(index, _)| index)
        .collect();
    if matches.len() != 1 {
        return Err(unable(format!(
            "expected exactly one source named {source_name:?}, found {}",
            matches.len()
        )));
    }
    let index = matches[0];

    // Keep the file's line ending and trailing newline.
    let crlf = text.contains("\r\n");
    let ends_with_newline = text.ends_with('\n');
    let mut lines: Vec<String> = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        let (line, next) = match rest.find('\n') {
            Some(i) => (&rest[..i], &rest[i + 1..]),
            None => (rest, ""),
        };
        let mut line = line.to_string();
        if line.ends_with('\r') {
            line.pop();
        }
        lines.push(line);
        rest = next;
    }

    // The top-level `devices:` line (column 0).
    let devices_idx = lines
        .iter()
        .position(|line| line.starts_with("devices:"))
        .ok_or_else(|| unable("no top-level `devices:` block found"))?;
    let after_colon = &lines[devices_idx]["devices:".len()..];
    let after_trimmed = after_colon.trim_start();
    if !after_trimmed.is_empty() && !after_trimmed.starts_with('#') {
        return Err(unable(
            "the `devices:` value is not a plain block list (flow style cannot be edited safely)",
        ));
    }

    // Split the block into items by the `- ` at the list's indentation.
    let mut list_indent: Option<usize> = None;
    let mut item_starts: Vec<usize> = Vec::new();
    let mut block_end = lines.len();
    for (i, line) in lines.iter().enumerate().skip(devices_idx + 1) {
        let trimmed = line.trim_start();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indent = line.len() - trimmed.len();
        match list_indent {
            None => {
                if starts_item(trimmed) {
                    list_indent = Some(indent);
                    item_starts.push(i);
                } else {
                    return Err(unable("the `devices:` block holds no `- ` items"));
                }
            }
            Some(li) => {
                if indent < li || (indent == li && !starts_item(trimmed)) {
                    block_end = i;
                    break;
                }
                if indent == li && starts_item(trimmed) {
                    item_starts.push(i);
                }
            }
        }
    }
    if list_indent.is_none() {
        return Err(unable("the `devices:` block is empty"));
    }
    if item_starts.len() != cfg.devices.len() {
        return Err(unable(format!(
            "found {} `- ` items but the config parses to {} devices",
            item_starts.len(),
            cfg.devices.len()
        )));
    }

    // The target item's line range.
    let start = item_starts[index];
    let end = item_starts.get(index + 1).copied().unwrap_or(block_end);
    let key_indent = item_key_indent(&lines, start, end)
        .ok_or_else(|| unable("the target item holds no keys"))?;

    let want = if on { "true" } else { "false" };

    // An existing `auto_control` at exactly the key indentation — including
    // on the `- ` line itself — is replaced in place, keeping the comment.
    for (offset, line) in lines[start..end].iter().enumerate() {
        let i = start + offset;
        let trimmed = line.trim_start();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indent = line.len() - trimmed.len();
        let key_col = if i == start {
            match item_key_col(line, indent) {
                Some(col) => col,
                None => continue,
            }
        } else {
            indent
        };
        if key_col != key_indent {
            continue;
        }
        if line[key_col..].starts_with("auto_control:") {
            let replaced = replace_auto_control_value(line, key_col, want);
            let mut edited = lines.clone();
            edited[i] = replaced;
            return Ok(rejoin(&edited, crlf, ends_with_newline));
        }
    }

    if !on {
        // Turning off a key that is not there: nothing to do.
        return Ok(text.to_string());
    }

    // Insert `auto_control: true` at the key indentation, after the item's
    // last non-blank, non-comment line.
    let mut insert_at = start + 1;
    for (offset, line) in lines[(start + 1)..end].iter().enumerate() {
        let trimmed = line.trim();
        if !trimmed.is_empty() && !trimmed.starts_with('#') {
            insert_at = start + 2 + offset;
        }
    }
    let mut edited = lines.clone();
    edited.insert(
        insert_at,
        format!("{}auto_control: {want}", " ".repeat(key_indent)),
    );
    Ok(rejoin(&edited, crlf, ends_with_newline))
}

/// Whether a trimmed line starts a `- ` list item.
fn starts_item(trimmed: &str) -> bool {
    trimmed == "-" || trimmed.starts_with("- ")
}

/// The column of the first key on the item's `- ` line, when the key sits
/// there. `None` for a bare `-` or `- # comment` line, whose keys follow.
fn item_key_col(line: &str, indent: usize) -> Option<usize> {
    let trimmed = line.trim_start();
    let after = trimmed.strip_prefix("- ")?;
    let after_trimmed = after.trim_start();
    if after_trimmed.is_empty() || after_trimmed.starts_with('#') {
        return None;
    }
    Some(indent + 2 + (after.len() - after_trimmed.len()))
}

/// The column of the item's first key: on the `- ` line when the key sits
/// there, otherwise the indentation of the item's first content line.
fn item_key_indent(lines: &[String], start: usize, end: usize) -> Option<usize> {
    for (offset, line) in lines[start..end].iter().enumerate() {
        let trimmed = line.trim_start();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indent = line.len() - trimmed.len();
        if offset == 0 {
            if let Some(col) = item_key_col(line, indent) {
                return Some(col);
            }
            // A bare `-` line: the keys follow on later lines.
            continue;
        }
        return Some(indent);
    }
    None
}

/// Replace only the value after `auto_control:` on `line`, keeping any
/// trailing comment. `key_col` is the column where the key starts.
fn replace_auto_control_value(line: &str, key_col: usize, want: &str) -> String {
    let rest = &line[key_col + "auto_control:".len()..];
    // The comment: the first `#` that starts the value area or follows
    // whitespace (a `#` glued to a value is part of the value in YAML).
    let comment_idx = rest.char_indices().find(|(i, c)| {
        *c == '#' && (*i == 0 || rest[..*i].ends_with(char::is_whitespace))
    });
    let (value_part, comment_part) = match comment_idx {
        Some((i, _)) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    // Keep the whitespace that separated value and comment.
    let value_trimmed = value_part.trim_end();
    let ws = &value_part[value_trimmed.len()..];
    let lead = &rest[..rest.len() - rest.trim_start().len()];
    format!(
        "{}auto_control:{}{}{}{}{}",
        &line[..key_col],
        lead,
        want,
        ws,
        comment_part,
        ""
    )
}

/// Join the lines back into text with the file's line ending.
fn rejoin(lines: &[String], crlf: bool, ends_with_newline: bool) -> String {
    let eol = if crlf { "\r\n" } else { "\n" };
    let mut out = lines.join(eol);
    if ends_with_newline && !lines.is_empty() {
        out.push_str(eol);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::load_config;
    use std::path::PathBuf;

    fn write(dir: &Path, name: &str, text: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, text).expect("write config");
        path
    }

    fn read(path: &Path) -> String {
        std::fs::read_to_string(path).expect("read config")
    }

    /// A config with comments, an unknown device-level key, three sources and
    /// a top-level section after `devices:`.
    const THREE_SOURCES: &str = "\
# Pouncelot config — edited by hand, keep me
devices:
  # capture card, do not reorder
  - name: \"Camel\"
    by_id: \"/dev/v4l/by-id/usb-camel\"
    mystery_future_key: 42 # unknown key, must survive
  - name: \"Box\"
    by_id: \"/dev/v4l/by-id/usb-box\"
  - name: \"Third\"
    by_id: \"/dev/v4l/by-id/usb-third\"
window:
  width: 1280
";

    #[test]
    fn inserts_auto_control_and_preserves_comments_unknown_keys_and_order() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let path = write(dir.path(), "config.yaml", THREE_SOURCES);

        let saved = set_auto_control(&path, "Box", true).expect("set auto_control");
        assert_ne!(saved.before, saved.after, "fingerprint must change");

        let expected = THREE_SOURCES.replace(
            "  - name: \"Box\"\n    by_id: \"/dev/v4l/by-id/usb-box\"\n",
            "  - name: \"Box\"\n    by_id: \"/dev/v4l/by-id/usb-box\"\n    auto_control: true\n",
        );
        assert_eq!(read(&path), expected, "whole file must match byte for byte");

        let cfg = load_config(path.to_str().expect("utf8")).expect("load");
        assert!(cfg.devices[1].auto_control);
    }

    #[test]
    fn turning_off_a_value_written_another_way_fails_instead_of_doing_nothing() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        for line in ["\"auto_control\": true", "auto_control : true"] {
            let text = format!("devices:\n  - name: \"A\"\n    by_id: \"/dev/v4l/by-id/a\"\n    {line}\n");
            let path = write(dir.path(), "config.yaml", &text);
            assert!(set_auto_control(&path, "A", false).is_err(), "{line}");
            assert_eq!(read(&path), text, "the file is left alone");
        }
    }

    #[test]
    fn handles_the_key_on_the_dash_line_and_a_bare_dash() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let path = write(
            dir.path(),
            "config.yaml",
            "devices:\n  - auto_control: false # keep\n    name: \"A\"\n    by_id: \"/dev/v4l/by-id/a\"\n",
        );
        set_auto_control(&path, "A", true).expect("dash line");
        assert!(read(&path).contains("  - auto_control: true # keep\n"));

        let path = write(
            dir.path(),
            "config.yaml",
            "devices:\n  -\n    name: \"A\"\n    by_id: \"/dev/v4l/by-id/a\"\n",
        );
        set_auto_control(&path, "A", true).expect("bare dash");
        assert!(read(&path).ends_with("\n    auto_control: true\n"));
    }

    #[test]
    fn replaces_existing_value_keeping_trailing_comment() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let path = write(
            dir.path(),
            "config.yaml",
            "devices:\n  - name: \"A\"\n    by_id: \"/dev/v4l/by-id/a\"\n    auto_control: false # keep this comment\n",
        );

        set_auto_control(&path, "A", true).expect("false -> true");
        assert_eq!(
            read(&path),
            "devices:\n  - name: \"A\"\n    by_id: \"/dev/v4l/by-id/a\"\n    auto_control: true # keep this comment\n",
            "only the value may change; the comment stays"
        );

        set_auto_control(&path, "A", false).expect("true -> false");
        assert_eq!(
            read(&path),
            "devices:\n  - name: \"A\"\n    by_id: \"/dev/v4l/by-id/a\"\n    auto_control: false # keep this comment\n",
            "true -> false must also keep the comment"
        );
    }

    #[test]
    fn insertion_lands_at_device_level_after_nested_kvm_block() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let path = write(
            dir.path(),
            "config.yaml",
            "devices:\n  - name: \"A\"\n    by_id: \"/dev/v4l/by-id/a\"\n    kvm:\n      serial_port: \"/dev/ttyUSB0\"\n",
        );

        set_auto_control(&path, "A", true).expect("set");
        assert_eq!(
            read(&path),
            "devices:\n  - name: \"A\"\n    by_id: \"/dev/v4l/by-id/a\"\n    kvm:\n      serial_port: \"/dev/ttyUSB0\"\n    auto_control: true\n",
            "the inserted line must sit at the device's key indentation, after the kvm block"
        );
    }

    #[test]
    fn preserves_crlf_line_endings() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let path = write(
            dir.path(),
            "config.yaml",
            "devices:\r\n  - name: \"A\"\r\n    by_id: \"/dev/v4l/by-id/a\"\r\n",
        );

        set_auto_control(&path, "A", true).expect("set");
        assert_eq!(
            read(&path),
            "devices:\r\n  - name: \"A\"\r\n    by_id: \"/dev/v4l/by-id/a\"\r\n    auto_control: true\r\n",
            "CRLF endings must be kept, including the inserted line"
        );
    }

    #[test]
    fn preserves_missing_trailing_newline() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let path = write(
            dir.path(),
            "config.yaml",
            "devices:\n  - name: \"A\"\n    by_id: \"/dev/v4l/by-id/a\"",
        );

        set_auto_control(&path, "A", true).expect("set");
        assert_eq!(
            read(&path),
            "devices:\n  - name: \"A\"\n    by_id: \"/dev/v4l/by-id/a\"\n    auto_control: true",
            "a file without a trailing newline must not gain one"
        );
    }

    #[test]
    fn items_at_indentation_zero_work() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let path = write(
            dir.path(),
            "config.yaml",
            "devices:\n- name: \"A\"\n  by_id: \"/dev/v4l/by-id/a\"\n- name: \"B\"\n  by_id: \"/dev/v4l/by-id/b\"\n",
        );

        set_auto_control(&path, "B", true).expect("set");
        assert_eq!(
            read(&path),
            "devices:\n- name: \"A\"\n  by_id: \"/dev/v4l/by-id/a\"\n- name: \"B\"\n  by_id: \"/dev/v4l/by-id/b\"\n  auto_control: true\n",
            "items at column 0: the key indentation is column 2"
        );
    }

    #[test]
    fn turning_off_an_absent_key_writes_nothing() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let path = write(dir.path(), "config.yaml", THREE_SOURCES);

        let saved = set_auto_control(&path, "Box", false).expect("off when absent is a no-op");
        assert_eq!(saved.before, saved.after, "nothing written: fingerprint unchanged");
        assert_eq!(read(&path), THREE_SOURCES);
    }

    #[test]
    fn flow_style_fails_and_leaves_the_file_unchanged() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let text = "devices: [{name: \"A\", by_id: \"/dev/v4l/by-id/a\", auto_control: false}]\n";
        let path = write(dir.path(), "config.yaml", text);

        let err = set_auto_control(&path, "A", true).expect_err("flow style must fail safely");
        assert!(matches!(err, SaveError::Io(_)), "got {err:?}");
        assert_eq!(read(&path), text, "the file must be untouched");
    }

    #[test]
    fn unknown_name_fails_and_leaves_the_file_unchanged() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let path = write(dir.path(), "config.yaml", THREE_SOURCES);

        let err = set_auto_control(&path, "Nope", true).expect_err("unknown name must fail");
        assert!(matches!(err, SaveError::Io(_)), "got {err:?}");
        assert_eq!(read(&path), THREE_SOURCES);
    }

    #[test]
    fn unwritable_location_returns_an_error() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        // A missing parent directory: even the lock file cannot be created.
        let path = dir.path().join("nope").join("config.yaml");

        let err = set_auto_control(&path, "A", true).expect_err("unwritable must fail");
        assert!(matches!(err, SaveError::Io(_)), "got {err:?}");
    }

    #[test]
    fn lock_config_blocks_a_second_locker_until_dropped() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let path = dir.path().join("config.yaml");

        // The lock file is created when missing.
        let held = lock_config(&path).expect("first lock");
        assert!(
            dir.path().join("config.yaml.lock").exists(),
            "sibling <name>.lock must be created"
        );

        // While held, a second file description cannot take the lock.
        let lock_file =
            std::fs::File::open(dir.path().join("config.yaml.lock")).expect("open lock file");
        assert!(
            matches!(lock_file.try_lock(), Err(std::fs::TryLockError::WouldBlock)),
            "the lock must be held while `held` is alive"
        );

        // A blocking second locker waits until the first is dropped. Channels
        // only — no sleeps, no timing assumptions.
        let (tx, rx) = std::sync::mpsc::channel();
        let path2 = path.clone();
        let locker = std::thread::spawn(move || {
            let second = lock_config(&path2).expect("second lock after release");
            tx.send(()).expect("signal acquired");
            drop(second);
        });
        // The spawned locker cannot have acquired while `held` is alive.
        assert!(
            rx.try_recv().is_err(),
            "must still be blocked while the first lock is held"
        );
        drop(held);
        rx.recv().expect("second locker must acquire once released");
        locker.join().expect("locker thread");

        // Released on drop: a fresh file description can lock again.
        let again =
            std::fs::File::open(dir.path().join("config.yaml.lock")).expect("open lock file");
        assert!(again.try_lock().is_ok(), "the lock must be released when the guard drops");
    }
}