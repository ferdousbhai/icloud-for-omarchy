//! What an app's background process leaves for the bar widget (the Omarchy
//! shell plugin in `plugin/`): one small JSON file of its own,
//! `$XDG_RUNTIME_DIR/icloud/<name>.json`, replaced whole each time, which the
//! widget watches instead of running anything. The folder is the owner's
//! alone (0700) and the file too (0600); both go with the session.
//!
//! A file holds counts, flags, times and at most a few short one-line
//! strings ([`line`]), never a secret: see the README's "Bar widget" for
//! each file's shape. Writing one is never worth failing for: a session
//! without a runtime directory (a package build, a test) simply has none.

use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

/// The longest string a file holds, in characters.
pub const LINE_CHARS: usize = 80;

/// `$XDG_RUNTIME_DIR/icloud`; `None` without an absolute runtime directory.
pub fn dir() -> Option<PathBuf> {
    std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .map(|p| p.join("icloud"))
}

/// `text` as one line of at most [`LINE_CHARS`] characters: control
/// characters (a line break among them) become spaces, runs of spaces one.
pub fn line(text: &str) -> String {
    let mut out = String::with_capacity(text.len().min(LINE_CHARS));
    let mut chars = 0;
    let mut need_space = false;
    for c in text.chars() {
        if c.is_control() || c.is_whitespace() {
            need_space = chars > 0;
            continue;
        }
        if need_space {
            if chars + 1 >= LINE_CHARS {
                break;
            }
            out.push(' ');
            chars += 1;
            need_space = false;
        }
        if chars >= LINE_CHARS {
            break;
        }
        out.push(c);
        chars += 1;
    }
    out
}

/// Replaces `<name>.json` in the session's runtime directory with `fields`
/// and `at`, the time now in Unix seconds. Does nothing without a runtime
/// directory.
pub fn write(name: &str, fields: Map<String, Value>) -> io::Result<()> {
    match dir() {
        Some(dir) => write_in(&dir, name, fields),
        None => Ok(()),
    }
}

/// Like [`write`], but skips rewriting `<name>.json` when the existing file's
/// fields (ignoring `at`) already match `fields` and its `at` is younger than
/// `refresh_after_secs` (or always skips when `None`). Returns `true` if the
/// file was written.
pub fn write_if_changed(name: &str, fields: Map<String, Value>, refresh_after_secs: Option<u64>) -> io::Result<bool> {
    match dir() {
        Some(dir) => write_in_if_changed(&dir, name, fields, refresh_after_secs),
        None => Ok(false),
    }
}

/// [`write_if_changed`] into `dir`.
pub fn write_in_if_changed(
    dir: &Path,
    name: &str,
    fields: Map<String, Value>,
    refresh_after_secs: Option<u64>,
) -> io::Result<bool> {
    let now = icloud_session::time::now_secs();
    if let Ok(bytes) = fs::read(dir.join(format!("{name}.json")))
        && let Ok(Value::Object(mut existing)) = serde_json::from_slice::<Value>(&bytes)
    {
        let existing_at = existing.remove("at").and_then(|v| v.as_u64());
        if existing == fields {
            let fresh =
                refresh_after_secs.is_none_or(|max_age| existing_at.is_some_and(|at| now >= at && now - at < max_age));
            if fresh {
                return Ok(false);
            }
        }
    }
    write_in(dir, name, fields)?;
    Ok(true)
}

/// [`write`] into `dir`.
pub fn write_in(dir: &Path, name: &str, mut fields: Map<String, Value>) -> io::Result<()> {
    fields.insert("at".into(), icloud_session::time::now_secs().into());
    DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    // A folder that was there already is made the owner's alone as well.
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    let tmp = dir.join(format!(
        ".{name}-{}.part",
        icloud_session::uuid::Uuid::new_v4().simple()
    ));
    let written = (|| {
        let mut f = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
        f.write_all(Value::Object(fields).to_string().as_bytes())?;
        fs::rename(&tmp, dir.join(format!("{name}.json")))
    })();
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_line_is_one_short_line() {
        assert_eq!(
            line("  Call\tDana\r\n about  the\u{1b}[2J keys "),
            "Call Dana about the [2J keys"
        );
        assert_eq!(line(&"é".repeat(300)).chars().count(), LINE_CHARS);
        assert_eq!(line("\n"), "");
    }

    #[test]
    fn the_file_is_replaced_whole_and_is_the_owners_alone() {
        let tmp = icloud_session::temp::tempdir().unwrap();
        let dir = tmp.path().join("run/icloud");
        let fields = |n: u64| json!({ "due": n }).as_object().unwrap().clone();
        write_in(&dir, "reminders", fields(1)).unwrap();
        write_in(&dir, "reminders", fields(2)).unwrap();
        let read: Value = serde_json::from_slice(&fs::read(dir.join("reminders.json")).unwrap()).unwrap();
        assert_eq!(read["due"], 2);
        assert!(read["at"].as_u64().unwrap() > 1_700_000_000);
        // Only the file is left: no part beside it.
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(&dir), mode(&dir.join("reminders.json"))), (0o700, 0o600));
    }

    #[test]
    fn write_if_changed_skips_identical_fresh_and_rewrites_on_change_or_age() {
        let tmp = icloud_session::temp::tempdir().unwrap();
        let dir = tmp.path().join("run/icloud");
        let path = dir.join("reminders.json");
        let fields = |n: u64| json!({ "due": n, "titles": ["Milk"] }).as_object().unwrap().clone();

        assert!(write_in_if_changed(&dir, "reminders", fields(1), Some(180)).unwrap());
        let first_text = fs::read_to_string(&path).unwrap();

        // Identical content within refresh window is skipped without rewriting.
        assert!(!write_in_if_changed(&dir, "reminders", fields(1), Some(180)).unwrap());
        assert_eq!(fs::read_to_string(&path).unwrap(), first_text);

        // Changed content rewrites immediately.
        assert!(write_in_if_changed(&dir, "reminders", fields(2), Some(180)).unwrap());
        let after_change: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(after_change["due"], 2);

        // Stale `at` (older than refresh_after_secs) refreshes heartbeat even with identical content.
        let stale = json!({
            "due": 2,
            "titles": ["Milk"],
            "at": icloud_session::time::now_secs().saturating_sub(200),
        });
        fs::write(&path, stale.to_string()).unwrap();
        assert!(write_in_if_changed(&dir, "reminders", fields(2), Some(180)).unwrap());
        let refreshed: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert!(refreshed["at"].as_u64().unwrap() > stale["at"].as_u64().unwrap());
    }
}
