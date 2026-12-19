//! Desktop notifications when Notes sync breaks or recovers, through
//! Omarchy's own `omarchy-notification-send` (clicking opens Notes via
//! `icloud notes open`).
//!
//! State is kept per vault in `$XDG_STATE_HOME/icloud-notes/notified.json`
//! (mode 0600, atomic write):
//! - A real, actionable failure (not offline/network, and not sign-in expiry
//!   which `icloud-sessiond` already notifies) sends one notification per
//!   outage — never repeating every sync cycle.
//! - Once sync succeeds again after a failure notification was sent, one
//!   recovery notification is sent and the state is cleared.
//! - When `omarchy-notification-send` is absent or cannot reach the desktop,
//!   calls fail quietly without printing to stdout or stderr.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Map, Value, json};

use crate::files::canonical_or_clean;

const APP_NAME: &str = "Notes";
const GLYPH: &str = "󰎞";
const BODY_LIMIT: usize = 160;

/// What a sync run ended with, for transition notifications.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome<'a> {
    Ok,
    Failed { code: &'a str, message: &'a str },
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct State {
    broken: BTreeMap<String, Broken>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Broken {
    code: String,
    message: String,
}

/// Whether `code` warrants a Notes desktop notification.
///
/// Sign-in errors are already notified by `icloud-sessiond`; transient
/// offline/network or unavailable session bus errors recover on their own.
pub fn is_notifiable_failure(code: &str) -> bool {
    !matches!(
        code,
        "sign_in_required" | "session_rejected" | "session_service" | "offline" | "network"
    )
}

/// `$XDG_STATE_HOME/icloud-notes/notified.json`, falling back to
/// `$HOME/.local/state/icloud-notes/notified.json`.
pub fn state_path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))?;
    Some(base.join("icloud-notes/notified.json"))
}

fn vault_key(vault: &Path) -> String {
    canonical_or_clean(vault).to_string_lossy().into_owned()
}

/// Single-line, capped body text for a failure notification.
fn concise_body(message: &str) -> String {
    let collapsed = message.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = collapsed.chars();
    let head: String = chars.by_ref().take(BODY_LIMIT).collect();
    if chars.next().is_some() {
        format!("{}…", head.trim_end())
    } else {
        head
    }
}

fn read_state(path: &Path) -> State {
    let Ok(bytes) = fs::read(path) else {
        return State::default();
    };
    let Ok(Value::Object(root)) = serde_json::from_slice::<Value>(&bytes) else {
        return State::default();
    };
    let mut broken = BTreeMap::new();
    if let Some(entries) = root.get("broken").and_then(Value::as_object) {
        for (vault, entry) in entries {
            if let Some(obj) = entry.as_object() {
                let code = obj.get("code").and_then(Value::as_str).unwrap_or_default();
                let message = obj.get("message").and_then(Value::as_str).unwrap_or_default();
                broken.insert(
                    vault.clone(),
                    Broken {
                        code: code.to_owned(),
                        message: message.to_owned(),
                    },
                );
            }
        }
    }
    State { broken }
}

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn write_state(path: &Path, state: &State) {
    if state.broken.is_empty() {
        let _ = fs::remove_file(path);
        return;
    }
    let broken: Map<String, Value> = state
        .broken
        .iter()
        .map(|(vault, b)| (vault.clone(), json!({ "code": b.code, "message": b.message })))
        .collect();
    let Ok(mut bytes) = serde_json::to_vec_pretty(&json!({ "broken": broken })) else {
        return;
    };
    bytes.push(b'\n');
    let _ = (|| -> std::io::Result<()> {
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
}

/// Reports a sync outcome for `vault`, sending a desktop notification only on
/// a transition into or out of a broken state.
///
/// When `suppress_broken` is true (e.g. the Notes window is active in front of
/// the user and already shows its failure banner), a new failure does not pop
/// a desktop toast; recovery after a previously sent toast still notifies.
pub fn report(vault: &Path, outcome: Outcome<'_>, suppress_broken: bool) {
    let Some(path) = state_path() else { return };
    report_with(&path, vault, outcome, suppress_broken, send);
}

/// Clears any recorded broken-notification state for `vault` without sending a
/// toast (used after an interactive terminal `icloud notes sync` succeeds).
pub fn clear(vault: &Path) {
    let Some(path) = state_path() else { return };
    let key = vault_key(vault);
    let mut state = read_state(&path);
    if state.broken.remove(&key).is_some() {
        write_state(&path, &state);
    }
}

fn report_with(
    path: &Path,
    vault: &Path,
    outcome: Outcome<'_>,
    suppress_broken: bool,
    mut deliver: impl FnMut(&str, &str) -> Result<(), String>,
) -> bool {
    let key = vault_key(vault);
    let mut state = read_state(path);
    match outcome {
        Outcome::Ok => {
            if state.broken.remove(&key).is_none() {
                return false;
            }
            let sent = deliver("Notes sync is working again", "").is_ok();
            write_state(path, &state);
            sent
        }
        Outcome::Failed { code, message } => {
            if suppress_broken || !is_notifiable_failure(code) || state.broken.contains_key(&key) {
                return false;
            }
            let body = concise_body(message);
            if deliver("Notes sync failed", &body).is_ok() {
                state.broken.insert(
                    key,
                    Broken {
                        code: code.to_owned(),
                        message: body,
                    },
                );
                write_state(path, &state);
                true
            } else {
                false
            }
        }
    }
}

fn send(headline: &str, body: &str) -> Result<(), String> {
    let headline = positional(headline);
    let mut cmd = Command::new("omarchy-notification-send");
    cmd.args(["--app-name", APP_NAME, "-g", GLYPH, "-u", "normal", &headline]);
    if !body.is_empty() {
        cmd.arg(positional(body));
    }
    let status = cmd
        .args(["--exec", "icloud", "notes", "open"])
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

    fn record(
        state: &Path,
        vault: &Path,
        outcome: Outcome<'_>,
        suppress_broken: bool,
        sent: &mut Vec<(String, String)>,
    ) -> bool {
        report_with(state, vault, outcome, suppress_broken, |h, b| {
            sent.push((h.to_owned(), b.to_owned()));
            Ok(())
        })
    }

    #[test]
    fn notifies_once_on_failure_and_once_on_recovery() {
        let dir = icloud_session::temp::tempdir().unwrap();
        let state = dir.path().join("notified.json");
        let vault = dir.path().join("vault");
        let mut sent = Vec::new();

        // Healthy syncs stay silent.
        assert!(!record(&state, &vault, Outcome::Ok, false, &mut sent));
        assert!(sent.is_empty());

        // Non-notifiable failures stay silent.
        for code in [
            "offline",
            "network",
            "sign_in_required",
            "session_rejected",
            "session_service",
        ] {
            let outcome = Outcome::Failed {
                code,
                message: "transient",
            };
            assert!(!record(&state, &vault, outcome, false, &mut sent));
        }
        assert!(sent.is_empty());

        // First real failure notifies once.
        let broken = Outcome::Failed {
            code: "push_rejected",
            message: "Tasks/: server rejected\nthe delete",
        };
        assert!(record(&state, &vault, broken, false, &mut sent));
        assert_eq!(
            sent,
            vec![("Notes sync failed".into(), "Tasks/: server rejected the delete".into())]
        );

        // Repeat failure (same or another code) does not spam.
        assert!(!record(&state, &vault, broken, false, &mut sent));
        assert!(!record(
            &state,
            &vault,
            Outcome::Failed {
                code: "cloudkit_request_failed",
                message: "HTTP 503",
            },
            false,
            &mut sent,
        ));
        assert_eq!(sent.len(), 1);

        // Offline tick in the middle does not clear the broken state.
        assert!(!record(
            &state,
            &vault,
            Outcome::Failed {
                code: "offline",
                message: "no network",
            },
            false,
            &mut sent,
        ));
        assert!(state.exists());

        // Recovery notifies once and removes the state file.
        assert!(record(&state, &vault, Outcome::Ok, false, &mut sent));
        assert_eq!(
            sent,
            vec![
                ("Notes sync failed".into(), "Tasks/: server rejected the delete".into()),
                ("Notes sync is working again".into(), String::new()),
            ]
        );
        assert!(!state.exists());

        // Subsequent healthy sync stays silent.
        assert!(!record(&state, &vault, Outcome::Ok, false, &mut sent));
        assert_eq!(sent.len(), 2);
    }

    #[test]
    fn suppressed_window_failure_does_not_block_later_background_notification() {
        let dir = icloud_session::temp::tempdir().unwrap();
        let state = dir.path().join("notified.json");
        let vault = dir.path().join("vault");
        let mut sent = Vec::new();
        let broken = Outcome::Failed {
            code: "push_rejected",
            message: "rejected",
        };
        // Active window shows its own banner instead of popping a toast.
        assert!(!record(&state, &vault, broken, true, &mut sent));
        assert!(sent.is_empty());
        // Later background sync still notifies once.
        assert!(record(&state, &vault, broken, false, &mut sent));
        assert_eq!(sent.len(), 1);
    }

    #[test]
    fn failed_delivery_does_not_swallow_future_notifications() {
        let dir = icloud_session::temp::tempdir().unwrap();
        let state = dir.path().join("notified.json");
        let vault = dir.path().join("vault");
        let broken = Outcome::Failed {
            code: "push_rejected",
            message: "rejected",
        };
        assert!(!report_with(&state, &vault, broken, false, |_, _| Err(
            "no daemon".into()
        )));
        assert!(!state.exists());
        assert!(report_with(&state, &vault, broken, false, |_, _| Ok(())));
        assert!(state.exists());
    }

    #[test]
    fn body_truncates_and_guards_leading_dash() {
        let long = "x".repeat(BODY_LIMIT + 20);
        let body = concise_body(&long);
        assert_eq!(body.chars().count(), BODY_LIMIT + 1);
        assert!(body.ends_with('…'));
        assert_eq!(positional("-u"), "\u{2060}-u");
        assert_eq!(positional("Notes"), "Notes");
    }
}
