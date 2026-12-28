//! Where an app keeps its files, and how: one directory under
//! `XDG_DATA_HOME`, a `flock` around every read-modify-write (the window,
//! the command line and a timer may run at once), and JSON files replaced
//! whole (a temp file, then rename). A file that does not parse is an error
//! naming it, never silently reset.

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde::de::DeserializeOwned;

/// `$XDG_DATA_HOME/<app>` (`~/.local/share/<app>`; a relative
/// `XDG_DATA_HOME` is ignored, as the XDG spec says); `None` without either.
pub fn data_dir(app: &str) -> Option<PathBuf> {
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))?;
    Some(data.join(app))
}

/// Held while it lives; dropping it unlocks.
pub struct Lock(#[allow(dead_code)] File);

/// Takes the exclusive `flock` on `<dir>/<name>`, making `dir` (mode `0700`) if needed;
/// waits while another process holds it.
pub fn lock(dir: &Path, name: &str) -> io::Result<Lock> {
    DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    let f = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(dir.join(name))?;
    f.lock()?;
    Ok(Lock(f))
}

/// Ensures `dir` exists as a real owner-only directory (`0700`), refusing symlinks.
pub fn ensure_private_dir(dir: &Path) -> io::Result<()> {
    match fs::symlink_metadata(dir) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(io::Error::other(format!("{} is a symlink", dir.display())));
        }
        Ok(meta) if !meta.is_dir() => {
            return Err(io::Error::other(format!("{} is not a directory", dir.display())));
        }
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
        }
        Err(e) => return Err(e),
    }
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
}

/// Writes `bytes` atomically with mode `0600` if `path` is missing, a symlink, not mode `0600`,
/// or differs in content. Returns `Ok(true)` if written, `Ok(false)` if unchanged.
pub fn write_private_if_changed(path: &Path, bytes: &[u8]) -> io::Result<bool> {
    if let Ok(meta) = fs::symlink_metadata(path)
        && meta.file_type().is_file()
        && (meta.permissions().mode() & 0o777) == 0o600
        && fs::read(path).ok().as_deref() == Some(bytes)
    {
        return Ok(false);
    }
    write_atomic(path, bytes)?;
    Ok(true)
}

/// The error for a file of the app's that does not read as what it wrote.
pub fn damaged(path: &Path, e: impl std::fmt::Display) -> io::Error {
    io::Error::other(format!("{} is damaged ({e}); delete it to start over", path.display()))
}

/// `None` when the file does not exist.
pub fn read_json<T: DeserializeOwned>(path: &Path) -> io::Result<Option<T>> {
    let bytes = match fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    serde_json::from_slice(&bytes).map(Some).map_err(|e| damaged(path, e))
}

/// [`read_json`] for a file with a top-level `version`: `None` too when
/// another version of the app wrote it.
pub fn read_json_version<T: DeserializeOwned>(path: &Path, version: u32) -> io::Result<Option<T>> {
    let bytes = match fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    if !has_leading_version(&bytes, version) {
        let found = serde_json::from_slice::<VersionProbe>(&bytes)
            .map_err(|e| damaged(path, e))?
            .0;
        if found != Some(u64::from(version)) {
            return Ok(None);
        }
    }
    serde_json::from_slice(&bytes).map(Some).map_err(|e| damaged(path, e))
}

/// Fast path for files written by [`write_json`] where `"version"` is the first
/// field: avoids scanning the whole file twice before deserializing `T`.
fn has_leading_version(bytes: &[u8], version: u32) -> bool {
    let Some(rest) = bytes.strip_prefix(b"{\"version\":") else {
        return false;
    };
    let digits = rest.iter().take_while(|b| b.is_ascii_digit()).count();
    if digits == 0 || !matches!(rest.get(digits), Some(b',' | b'}')) {
        return false;
    }
    std::str::from_utf8(&rest[..digits])
        .ok()
        .and_then(|s| s.parse::<u32>().ok())
        == Some(version)
}

/// Reads only a top-level `"version"` u64 without allocating a `serde_json::Value` tree,
/// while still validating the full JSON syntax.
struct VersionProbe(Option<u64>);

impl<'de> serde::Deserialize<'de> for VersionProbe {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct TopVisitor;
        impl<'de> serde::de::Visitor<'de> for TopVisitor {
            type Value = VersionProbe;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("any JSON value")
            }
            fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
                Ok(VersionProbe(None))
            }
            fn visit_i64<E>(self, _: i64) -> Result<Self::Value, E> {
                Ok(VersionProbe(None))
            }
            fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> {
                Ok(VersionProbe(None))
            }
            fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
                Ok(VersionProbe(None))
            }
            fn visit_str<E>(self, _: &str) -> Result<Self::Value, E> {
                Ok(VersionProbe(None))
            }
            fn visit_unit<E>(self) -> Result<Self::Value, E> {
                Ok(VersionProbe(None))
            }
            fn visit_none<E>(self) -> Result<Self::Value, E> {
                Ok(VersionProbe(None))
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
                Ok(VersionProbe(None))
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut found = None;
                while let Some(KeyIsVersion(is_version)) = map.next_key::<KeyIsVersion>()? {
                    if is_version {
                        found = map.next_value::<MaybeU64>()?.0;
                    } else {
                        map.next_value::<serde::de::IgnoredAny>()?;
                    }
                }
                Ok(VersionProbe(found))
            }
        }
        d.deserialize_any(TopVisitor)
    }
}

struct KeyIsVersion(bool);

impl<'de> serde::Deserialize<'de> for KeyIsVersion {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct KeyVisitor;
        impl serde::de::Visitor<'_> for KeyVisitor {
            type Value = KeyIsVersion;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a map key")
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(KeyIsVersion(v == "version"))
            }
        }
        d.deserialize_str(KeyVisitor)
    }
}

struct MaybeU64(Option<u64>);

impl<'de> serde::Deserialize<'de> for MaybeU64 {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct ValueVisitor;
        impl<'de> serde::de::Visitor<'de> for ValueVisitor {
            type Value = MaybeU64;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("any JSON value")
            }
            fn visit_u64<E>(self, v: u64) -> Result<Self::Value, E> {
                Ok(MaybeU64(Some(v)))
            }
            fn visit_i64<E>(self, v: i64) -> Result<Self::Value, E> {
                Ok(MaybeU64(u64::try_from(v).ok()))
            }
            fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
                Ok(MaybeU64(None))
            }
            fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
                Ok(MaybeU64(None))
            }
            fn visit_str<E>(self, _: &str) -> Result<Self::Value, E> {
                Ok(MaybeU64(None))
            }
            fn visit_unit<E>(self) -> Result<Self::Value, E> {
                Ok(MaybeU64(None))
            }
            fn visit_none<E>(self) -> Result<Self::Value, E> {
                Ok(MaybeU64(None))
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
                Ok(MaybeU64(None))
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                while map
                    .next_entry::<serde::de::IgnoredAny, serde::de::IgnoredAny>()?
                    .is_some()
                {}
                Ok(MaybeU64(None))
            }
        }
        d.deserialize_any(ValueVisitor)
    }
}

pub fn write_json<T: Serialize>(path: &Path, v: &T) -> io::Result<()> {
    write_atomic(path, &serde_json::to_vec(v).expect("serializable"))
}

/// Replaces `path` with `bytes`: a new 0600 file beside it, synced, then renamed.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let dir = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => {
            DirBuilder::new().recursive(true).mode(0o700).create(p)?;
            p
        }
        Some(_) => Path::new("."),
        None => return Err(io::Error::new(io::ErrorKind::InvalidInput, "path has no parent")),
    };
    let tmp = dir.join(format!(".tmp-{}", icloud_session::uuid::Uuid::new_v4().simple()));
    let mut f = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
    let res = (|| {
        f.write_all(bytes)?;
        f.sync_all()?;
        fs::rename(&tmp, path)
    })();
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res
}

/// Renames `from` to `to` unless something is already at `to`: `Ok(false)` when `to` exists
/// (and nothing was moved). Uses `renameat2(RENAME_NOREPLACE)`, falling back cleanly where
/// the filesystem does not support it.
pub fn rename_no_replace(from: &Path, to: &Path) -> io::Result<bool> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let c_from = CString::new(from.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains NUL"))?;
    let c_to = CString::new(to.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains NUL"))?;
    // SAFETY: `c_from` and `c_to` are valid NUL-terminated path strings; `SYS_renameat2` avoids
    // raising the glibc symbol ceiling on older rings.
    let rc = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            c_from.as_ptr(),
            libc::AT_FDCWD,
            c_to.as_ptr(),
            libc::RENAME_NOREPLACE as libc::c_uint,
        )
    };
    if rc == 0 {
        return Ok(true);
    }
    let err = io::Error::last_os_error();
    match err.raw_os_error() {
        Some(libc::EEXIST) => Ok(false),
        Some(libc::EINVAL | libc::ENOSYS | libc::EOPNOTSUPP) => {
            if fs::symlink_metadata(to).is_ok() {
                return Ok(false);
            }
            if !fs::symlink_metadata(from)?.is_dir() {
                match fs::hard_link(from, to) {
                    Ok(()) => {
                        fs::remove_file(from)?;
                        return Ok(true);
                    }
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Ok(false),
                    Err(_) => {}
                }
            }
            fs::rename(from, to)?;
            Ok(true)
        }
        _ => Err(err),
    }
}

/// Whether two files hold the same bytes, streamed a block at a time (safe if either changes size).
pub fn same_bytes(a: &Path, b: &Path) -> io::Result<bool> {
    let (mut a, mut b) = (File::open(a)?, File::open(b)?);
    let (mut x, mut y) = (vec![0; 64 * 1024], vec![0; 64 * 1024]);
    loop {
        let n = a.read(&mut x)?;
        if n == 0 {
            return Ok(b.read(&mut y[..1])? == 0);
        }
        match b.read_exact(&mut y[..n]) {
            Ok(()) if x[..n] == y[..n] => {}
            Ok(()) => return Ok(false),
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(false),
            Err(e) => return Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_files_round_trip_and_a_damaged_one_is_named() {
        let dir = icloud_session::temp::tempdir().unwrap();
        let path = dir.path().join("sub").join("cache.json");
        assert_eq!(read_json::<Vec<u32>>(&path).unwrap(), None);
        write_json(&path, &serde_json::json!({ "version": 2, "n": [1, 2] })).unwrap();
        let v: serde_json::Value = read_json_version(&path, 2).unwrap().unwrap();
        assert_eq!(v["n"][1], 2);
        assert_eq!(read_json_version::<serde_json::Value>(&path, 3).unwrap(), None);
        // Only the file is left: no temp file beside it.
        assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);

        fs::write(&path, b"{").unwrap();
        let e = read_json::<serde_json::Value>(&path).unwrap_err().to_string();
        assert!(
            e.starts_with(&format!("{} is damaged (", path.display())) && e.ends_with("delete it to start over"),
            "{e}"
        );
    }

    #[test]
    fn the_lock_makes_its_directory() {
        let dir = icloud_session::temp::tempdir().unwrap();
        let data = dir.path().join("data");
        let _lock = lock(&data, "lock").unwrap();
        assert!(data.join("lock").is_file());
        assert_eq!(fs::metadata(&data).unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(
            fs::metadata(data.join("lock")).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[test]
    fn private_dir_and_file_helpers_refuse_and_replace_symlinks() {
        let dir = icloud_session::temp::tempdir().unwrap();
        let target_dir = dir.path().join("real");
        fs::create_dir(&target_dir).unwrap();
        let dir_link = dir.path().join("dir-link");
        std::os::unix::fs::symlink(&target_dir, &dir_link).unwrap();
        assert!(ensure_private_dir(&dir_link).is_err());

        let private_dir = dir.path().join("mirror");
        ensure_private_dir(&private_dir).unwrap();
        assert_eq!(fs::metadata(&private_dir).unwrap().permissions().mode() & 0o777, 0o700);

        let target_file = dir.path().join("outside.md");
        write_atomic(&target_file, b"same").unwrap();
        let link_file = private_dir.join("note.md");
        std::os::unix::fs::symlink(&target_file, &link_file).unwrap();
        // Even with identical contents and 0600 target, a symlink is replaced by a real 0600 file.
        assert!(write_private_if_changed(&link_file, b"same").unwrap());
        let meta = fs::symlink_metadata(&link_file).unwrap();
        assert!(meta.file_type().is_file());
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
        // Second identical write is skipped.
        assert!(!write_private_if_changed(&link_file, b"same").unwrap());
    }

    #[test]
    fn read_json_version_handles_edge_cases_identically() {
        #[derive(Debug, PartialEq, serde::Deserialize)]
        struct Sample {
            version: u32,
            items: Vec<u32>,
        }
        let dir = icloud_session::temp::tempdir().unwrap();
        let path = dir.path().join("v.json");
        // Leading-version fast path + trailing corruption must still report damaged.
        fs::write(&path, br#"{"version":2,"items":[1,2"#).unwrap();
        assert!(read_json_version::<Sample>(&path, 2).is_err());

        // Non-object JSON and non-u64 version fields return None.
        for raw in [
            "[]",
            "123",
            "\"hi\"",
            "null",
            "true",
            r#"{"items":[1]}"#,
            r#"{"version":"2","items":[1]}"#,
            r#"{"version":-1,"items":[1]}"#,
            r#"{"version":2.0,"items":[1]}"#,
        ] {
            fs::write(&path, raw).unwrap();
            assert_eq!(read_json_version::<Sample>(&path, 2).unwrap(), None, "{raw}");
        }

        // Pretty-printed JSON (version not at byte 0) falls back to VersionProbe and parses.
        fs::write(&path, "{\n  \"items\": [3, 4],\n  \"version\": 2\n}\n").unwrap();
        assert_eq!(
            read_json_version::<Sample>(&path, 2).unwrap(),
            Some(Sample {
                version: 2,
                items: vec![3, 4]
            })
        );
        // Damaged JSON with a mismatched version still reports damaged.
        fs::write(&path, br#"{"version":1,"items":[1,"#).unwrap();
        assert!(read_json_version::<Sample>(&path, 2).is_err());
    }
}
