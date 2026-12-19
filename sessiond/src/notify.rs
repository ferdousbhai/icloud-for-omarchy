//! Desktop notifications for an expiring or ended iCloud sign-in, through
//! Omarchy's own `omarchy-notification-send` (clicking opens the Apple sign-in
//! window via `icloud auth sign-in --no-wait`).
//!
//! What was already sent is kept in `$XDG_STATE_HOME/icloud-session/notified.json`
//! (mode 0600, no secrets: only the sign-in's `captured_at` and the highest
//! [`Stage`] notified), so daemon idle-exits and restarts never repeat a warning
//! and a new sign-in (or explicit sign-out) starts fresh.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

const APP_NAME: &str = "iCloud";
const GLYPH: &str = "󰅣";

/// How far ahead of `expires_at` the daemon warns (and tries silent renewal
/// when a password is stored): 3 days.
pub const WARN_BEFORE_SECS: u64 = 3 * 86_400;
/// The second, final warning window before `expires_at`: 1 day.
pub const FINAL_WARN_SECS: u64 = 86_400;

/// Each notification stage for one sign-in, in order: a stage at or below the
/// one already recorded for the same sign-in is not sent again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Expiring3d,
    Expiring1d,
    Ended,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Record {
    captured_at: String,
    stage: Stage,
}

/// Which pre-expiry stage `expires_at` is in at `now` (within `warn_before`),
/// if any; `None` for session-only tokens (`0`) or tokens already expired.
pub fn expiring_stage(expires_at: u64, now: u64, warn_before: u64) -> Option<(Stage, u64)> {
    if expires_at == 0 || expires_at <= now || warn_before == 0 {
        return None;
    }
    let left = expires_at - now;
    if left > warn_before {
        return None;
    }
    let final_window = FINAL_WARN_SECS.min(warn_before / 2);
    let stage = if final_window > 0 && left <= final_window {
        Stage::Expiring1d
    } else {
        Stage::Expiring3d
    };
    Some((stage, left))
}

/// Headline and body for a pre-expiry notification with `left` seconds left.
pub fn expiring_text(left: u64) -> (String, String) {
    let headline = if left <= FINAL_WARN_SECS {
        "iCloud sign-in expires today".to_string()
    } else {
        let days = left.div_ceil(86_400).max(2);
        format!("iCloud sign-in expires in {days} days")
    };
    (headline, "Sign in again to keep syncing without a pause.".to_string())
}

/// Headline and body for an unexpected sign-out (never called for `SignOut()`).
pub fn ended_text(reason: &str) -> (String, String) {
    let body = if reason.is_empty() {
        "Sign in again to resume syncing.".to_string()
    } else {
        format!("{reason}. Sign in again to resume syncing.")
    };
    ("iCloud signed out".to_string(), body)
}

/// Returns whether `(captured_at, stage)` has already been notified in `path`.
fn already_sent(path: &Path, captured_at: &str, stage: Stage) -> bool {
    let Ok(bytes) = std::fs::read(path) else {
        return false;
    };
    let Ok(record) = serde_json::from_slice::<Record>(&bytes) else {
        return false;
    };
    record.captured_at == captured_at && record.stage >= stage
}

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Records `(captured_at, stage)` in `path` atomically (mode 0600), without
/// going through [`crate::files`] so best-effort notification dedup does not
/// add crash-injection points to account transactions.
fn record(path: &Path, captured_at: &str, stage: Stage) {
    let mut bytes = serde_json::to_vec_pretty(&Record {
        captured_at: captured_at.to_string(),
        stage,
    })
    .expect("notification record serializes");
    bytes.push(b'\n');
    let write = (|| -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
        }
        let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let tmp = path.with_file_name(format!(".notified.{}.{n}.tmp", std::process::id()));
        let res = (|| {
            let mut file = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
            file.write_all(&bytes)?;
            fs::rename(&tmp, path)
        })();
        if res.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        res
    })();
    if let Err(e) = write {
        eprintln!("icloud-sessiond: writing {}: {e}", path.display());
    }
}

/// Clears `notified.json` (on a fresh sign-in or an explicit sign-out).
pub fn clear(path: &Path) {
    if let Err(e) = fs::remove_file(path)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        eprintln!("icloud-sessiond: removing {}: {e}", path.display());
    }
}

/// Sends a notification once for `(captured_at, stage)`, recording it in `path`
/// before returning so callers never repeat it. Returns whether one was sent.
pub fn send_once(path: &Path, captured_at: &str, stage: Stage, headline: &str, body: &str) -> bool {
    if already_sent(path, captured_at, stage) {
        return false;
    }
    let urgency = match stage {
        Stage::Ended => "critical",
        Stage::Expiring1d | Stage::Expiring3d => "normal",
    };
    match send(headline, body, urgency) {
        Ok(()) => {
            record(path, captured_at, stage);
            true
        }
        Err(e) => {
            // Record even if omarchy-notification-send is absent so a non-Omarchy
            // machine does not log the same error every tick.
            eprintln!("icloud-sessiond: desktop notification: {e}");
            record(path, captured_at, stage);
            false
        }
    }
}

fn send(headline: &str, body: &str, urgency: &str) -> Result<(), String> {
    let (headline, body) = (positional(headline), positional(body));
    let status = Command::new("omarchy-notification-send")
        .args(["--app-name", APP_NAME, "-g", GLYPH, "-u", urgency, &headline, &body])
        .args(["--exec", "icloud", "auth", "sign-in", "--no-wait"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| format!("cannot run omarchy-notification-send: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("omarchy-notification-send failed ({status})"))
    }
}

/// Text the notifier reads as a value, never an option.
fn positional(text: &str) -> String {
    if text.starts_with('-') {
        format!("\u{2060}{text}")
    } else {
        text.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stages_classify_three_day_and_one_day_windows() {
        let now = 1_800_000_000;
        let warn = WARN_BEFORE_SECS;
        assert_eq!(expiring_stage(0, now, warn), None);
        assert_eq!(expiring_stage(now, now, warn), None);
        assert_eq!(expiring_stage(now + warn + 1, now, warn), None);
        assert_eq!(expiring_stage(now + warn, now, warn), Some((Stage::Expiring3d, warn)));
        assert_eq!(
            expiring_stage(now + FINAL_WARN_SECS + 1, now, warn),
            Some((Stage::Expiring3d, FINAL_WARN_SECS + 1))
        );
        assert_eq!(
            expiring_stage(now + FINAL_WARN_SECS, now, warn),
            Some((Stage::Expiring1d, FINAL_WARN_SECS))
        );
        assert_eq!(expiring_stage(now + 60, now, warn), Some((Stage::Expiring1d, 60)));
    }

    #[test]
    fn recorded_stages_deduplicate_in_order_and_reset_on_new_sign_in() {
        let dir = icloud_session::temp::tempdir().unwrap();
        let path = dir.path().join("notified.json");
        assert!(!already_sent(&path, "cap-1", Stage::Expiring3d));
        record(&path, "cap-1", Stage::Expiring3d);
        assert!(already_sent(&path, "cap-1", Stage::Expiring3d));
        assert!(!already_sent(&path, "cap-1", Stage::Expiring1d));
        assert!(!already_sent(&path, "cap-2", Stage::Expiring3d));

        record(&path, "cap-1", Stage::Ended);
        assert!(already_sent(&path, "cap-1", Stage::Expiring3d));
        assert!(already_sent(&path, "cap-1", Stage::Expiring1d));
        assert!(already_sent(&path, "cap-1", Stage::Ended));

        clear(&path);
        assert!(!already_sent(&path, "cap-1", Stage::Ended));
    }

    #[test]
    fn text_formatting_and_positional_guard() {
        assert_eq!(expiring_text(2 * 86_400 + 3600).0, "iCloud sign-in expires in 3 days");
        assert_eq!(expiring_text(86_400 + 1).0, "iCloud sign-in expires in 2 days");
        assert_eq!(expiring_text(86_400).0, "iCloud sign-in expires today");
        assert_eq!(positional("-u"), "\u{2060}-u");
        assert_eq!(positional("iCloud"), "iCloud");
    }
}
