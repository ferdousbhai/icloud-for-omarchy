//! The devices as Find My last told of them, kept in
//! `~/.local/share/icloud-findmy/devices.json` beside the history: written
//! after every refresh, the window's and the command line's, and read by
//! `icloud-findmy devices --cached` and `icloud-findmy open ID`, which ask
//! Apple nothing. It is what the bar widget's card shows of the devices
//! without waking any of them.
//!
//! A device is kept as `devices` prints it without `--coords`: its name,
//! model, battery, whether it was online, and when its last fix was. Never
//! where: the positions are the history's alone. Like the history the file
//! is private, the directory `0700` and the file `0600`, replaced whole.

use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::models::Device;

/// Bumped when the file changes shape; another version's reads as none.
const VERSION: u32 = 1;

const FILE: &str = "devices.json";

/// The devices of one refresh.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Seen {
    pub version: u32,
    /// When Apple answered, in Unix seconds.
    pub at: i64,
    pub devices: Vec<SeenDevice>,
}

/// One device, as [`crate::cli`] prints it without coordinates.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SeenDevice {
    pub id: String,
    pub name: String,
    pub model: String,
    /// [`crate::models::DeviceClass::as_str`].
    pub class: String,
    pub battery_percent: Option<i64>,
    pub charging: bool,
    pub online: bool,
    pub lost_mode: bool,
    pub can_play_sound: bool,
    pub can_lost_mode: bool,
    pub last_fix: Option<SeenFix>,
}

/// When a device's last fix was, and how good: not where.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SeenFix {
    pub timestamp_ms: i64,
    pub accuracy_m: f64,
    pub is_old: bool,
}

impl SeenDevice {
    fn of(d: &Device) -> SeenDevice {
        SeenDevice {
            id: d.id.clone(),
            name: d.name.clone(),
            model: d.model_name.clone(),
            class: d.class.as_str().to_owned(),
            battery_percent: d.battery.map(|b| (b * 100.0).round() as i64),
            charging: d.charging,
            online: d.online,
            lost_mode: d.lost_mode_enabled,
            can_play_sound: d.can_play_sound,
            can_lost_mode: d.can_lost_mode,
            last_fix: d.location.map(|f| SeenFix {
                timestamp_ms: f.ts_ms,
                accuracy_m: f.accuracy,
                is_old: f.is_old,
            }),
        }
    }
}

/// `devices.json` beside the history at `history` (`history.db`).
pub fn path_beside(history: &Path) -> PathBuf {
    history.with_file_name(FILE)
}

/// `~/.local/share/icloud-findmy/devices.json`; `None` without a home.
pub fn default_path() -> Option<PathBuf> {
    crate::history::default_path().map(|history| path_beside(&history))
}

/// A device's id as one argument that is no option and one line: what
/// `open` hands the window is held to this, by the command and by the
/// window again. Apple's ids are base64 of some alphabet, so the letters,
/// digits and marks any of those use.
pub fn valid_id(id: &str) -> bool {
    (1..=256).contains(&id.len())
        && !id.starts_with('-')
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=' | b'_' | b'-' | b'~' | b'.' | b':'))
}

/// Replaces the file at `path` with `devices`, heard at `now` (Unix seconds).
pub fn save(path: &Path, devices: &[Device], now: i64) -> io::Result<()> {
    static PART: AtomicU64 = AtomicU64::new(0);
    let seen = Seen {
        version: VERSION,
        at: now,
        devices: devices.iter().map(SeenDevice::of).collect(),
    };
    let dir = path
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    let tmp = dir.join(format!(
        ".{FILE}-{}-{}.part",
        std::process::id(),
        PART.fetch_add(1, Ordering::Relaxed)
    ));
    let written = (|| {
        let mut f = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
        f.write_all(&serde_json::to_vec(&seen).map_err(io::Error::other)?)?;
        fs::rename(&tmp, path)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    written
}

/// What the file at `path` holds: `None` when there is none, or one this
/// version does not read (it is written again at the next refresh).
pub fn load(path: &Path) -> io::Result<Option<Seen>> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    Ok(serde_json::from_slice::<Seen>(&bytes)
        .ok()
        .filter(|seen| seen.version == VERSION))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{DeviceClass, Fix};
    use std::os::unix::fs::PermissionsExt;

    fn device(id: &str) -> Device {
        Device {
            id: id.into(),
            name: "Test's iPhone".into(),
            model_name: "iPhone 15 Pro".into(),
            class: DeviceClass::IPhone,
            battery: Some(0.184),
            charging: true,
            online: true,
            location: Some(Fix {
                lat: 60.17,
                lon: 24.94,
                accuracy: 12.0,
                ts_ms: 1_790_762_282_000,
                is_old: false,
            }),
            can_play_sound: true,
            can_lost_mode: true,
            lost_mode_enabled: false,
        }
    }

    #[test]
    fn the_file_keeps_what_devices_prints_and_never_where() {
        let tmp = tempfile::tempdir().unwrap();
        let path = path_beside(&tmp.path().join("data/history.db"));
        assert_eq!(load(&path).unwrap(), None);
        save(&path, &[device("a1"), device("b2")], 1_790_762_300).unwrap();
        save(&path, &[device("a1")], 1_790_762_400).unwrap();
        let seen = load(&path).unwrap().unwrap();
        assert_eq!(seen.at, 1_790_762_400);
        assert_eq!(seen.devices.len(), 1);
        let d = &seen.devices[0];
        assert_eq!(
            (d.id.as_str(), d.class.as_str(), d.battery_percent),
            ("a1", "iphone", Some(18))
        );
        assert_eq!(d.last_fix.unwrap().timestamp_ms, 1_790_762_282_000);
        let text = fs::read_to_string(&path).unwrap();
        assert!(!text.contains("60.17") && !text.contains("24.94"), "{text}");
        // Private, and nothing left beside it.
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(path.parent().unwrap()), mode(&path)), (0o700, 0o600));
        assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
        // One that does not read, or of another version, is none.
        fs::write(&path, "half a li").unwrap();
        assert_eq!(load(&path).unwrap(), None);
        fs::write(&path, r#"{"version":99,"at":1,"devices":[]}"#).unwrap();
        assert_eq!(load(&path).unwrap(), None);
    }

    #[test]
    fn an_id_is_one_argument_that_is_no_option() {
        for id in ["aVBob25lMTUtZml4dHVyZS1kZXZpY2UtaWQ=", "a+b/c~d_e-f.g:h", "x"] {
            assert!(valid_id(id), "{id}");
        }
        let long = "a".repeat(257);
        for id in [
            "",
            "-x",
            "--help",
            "two words",
            "a\nb",
            "a;b",
            "$(id)",
            "a'b",
            "é",
            long.as_str(),
        ] {
            assert!(!valid_id(id), "{id}");
        }
    }
}
