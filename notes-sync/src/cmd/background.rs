//! `background`: what the Notes app runs every minute, from its systemd timer
//! while the window is closed and from the window while it is open. It
//! decides whether to sync, from the vault alone and the last sync's record,
//! and then syncs (`sync`) or does nothing.
//!
//! - It syncs when the last sync is `every` old (15 minutes by default; the
//!   window asks for a minute while it is in front), or there was none:
//!   the pull cadence, and what retries a failure.
//! - It syncs sooner to send what was committed after the last sync started
//!   (`vault::commits`). A commit that sync left behind (iCloud refused it,
//!   or it failed) is not sent again every minute: it waits for the next due
//!   sync, or a new commit.
//! - What changed here and was not committed is nobody's business but the
//!   user's: it neither goes nor makes a sync due.
//!
//! Each sync (`sync` or this) is recorded, when it started and whether it
//! worked, in `background.json` beside the vault's state. A sync that is
//! due but finds nobody signed in to icloud-session (or icloud-session out
//! of reach) skips, and is recorded as a failed one, so it is asked again
//! only when the next sync is due.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::vault::commits::Committed;
use crate::vault::state::state_dir;

/// The default `every`: the pull cadence while nothing asks for more.
pub const DEFAULT_EVERY_SECS: u64 = 15 * 60;
/// The record's file name, in the vault's state directory.
pub const RECORD_FILE_NAME: &str = "background.json";

/// Why the last sync failed, when it did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LastProblem {
    pub code: String,
    pub message: String,
}

/// The last sync: when it started (ms since the epoch), whether it worked,
/// when the last successful sync started, and what failed when it did not.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LastRun {
    pub last_run_ms: i64,
    pub last_ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_ok_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<LastProblem>,
}

/// What a run decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    /// The last sync is `every` old, or there was none: sync.
    Due,
    /// A commit made since the last sync started: sync.
    Changes,
    /// Nothing to do.
    Idle,
}

impl Step {
    pub fn syncs(self) -> bool {
        matches!(self, Step::Due | Step::Changes)
    }
}

/// The decision at `now_ms`, from the last sync and what waits to be sent
/// (see the module docs).
pub fn decide(now_ms: i64, last: Option<LastRun>, committed: &Committed, every_ms: i64) -> Step {
    let Some(last) = last else {
        return Step::Due;
    };
    // A last run in the future is a clock set back: due, not put off for good.
    if now_ms - last.last_run_ms >= every_ms || now_ms < last.last_run_ms {
        return Step::Due;
    }
    if !committed.changes.is_empty() && committed.at > last.last_run_ms {
        Step::Changes
    } else {
        Step::Idle
    }
}

fn record_path(target_dir: &Path) -> PathBuf {
    state_dir(target_dir).join(RECORD_FILE_NAME)
}

/// The last sync's record; `None` when there is none (or it is unreadable,
/// which makes a sync due).
pub fn last_run(target_dir: &Path) -> Option<LastRun> {
    let bytes = std::fs::read(record_path(target_dir)).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// Records a sync that started at `started_ms`. Preserves the last
/// successful sync timestamp across failures, and clears any stored problem
/// once a sync succeeds. Best effort: without a record the next run finds a
/// sync due.
pub fn record_run(target_dir: &Path, started_ms: i64, ok: bool, problem: Option<LastProblem>) {
    let previous = last_run(target_dir);
    let last_ok_ms = if ok {
        Some(started_ms)
    } else {
        previous
            .as_ref()
            .and_then(|p| p.last_ok_ms.or_else(|| p.last_ok.then_some(p.last_run_ms)))
    };
    let record = LastRun {
        last_run_ms: started_ms,
        last_ok: ok,
        last_ok_ms,
        problem: if ok { None } else { problem },
    };
    if let Ok(bytes) = serde_json::to_vec(&record) {
        let _ = crate::vault::local::write_atomic(&record_path(target_dir), &bytes, false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000_000;
    const MIN: i64 = 60 * 1000;
    const EVERY: i64 = 15 * MIN;

    /// Something committed `ago`, and not sent.
    fn committed(ago: i64) -> Committed {
        Committed {
            at: NOW - ago,
            changes: [("a".to_owned(), Default::default())].into_iter().collect(),
        }
    }

    fn last(ago: i64, ok: bool) -> Option<LastRun> {
        Some(LastRun {
            last_run_ms: NOW - ago,
            last_ok: ok,
            last_ok_ms: ok.then_some(NOW - ago),
            problem: None,
        })
    }

    fn step(last: Option<LastRun>, committed: &Committed) -> Step {
        decide(NOW, last, committed, EVERY)
    }

    #[test]
    fn never_run_is_due() {
        assert_eq!(step(None, &Committed::default()), Step::Due);
    }

    #[test]
    fn a_last_sync_every_old_is_due_failed_or_not() {
        let nothing = Committed::default();
        assert_eq!(step(last(EVERY, true), &nothing), Step::Due);
        assert_eq!(step(last(20 * MIN, false), &nothing), Step::Due);
        assert_eq!(step(last(EVERY - 1, true), &nothing), Step::Idle);
        // The window in front asks for a minute.
        assert_eq!(decide(NOW, last(MIN, true), &nothing, MIN), Step::Due);
        assert_eq!(decide(NOW, last(MIN - 1, true), &nothing, MIN), Step::Idle);
    }

    #[test]
    fn a_commit_since_the_last_sync_is_sent_at_once() {
        assert_eq!(step(last(2 * MIN, true), &committed(1)), Step::Changes);
        assert_eq!(step(last(2 * MIN, false), &committed(MIN)), Step::Changes);
    }

    #[test]
    fn a_commit_the_last_sync_left_waits_for_the_next_due_one() {
        assert_eq!(step(last(2 * MIN, false), &committed(3 * MIN)), Step::Idle);
        assert_eq!(step(last(EVERY, false), &committed(30 * MIN)), Step::Due);
    }

    #[test]
    fn a_clock_set_back_does_not_put_a_sync_off_for_good() {
        assert_eq!(step(last(-5 * MIN, true), &Committed::default()), Step::Due);
    }

    #[test]
    fn the_record_round_trips_beside_the_state() {
        let dir = icloud_session::temp::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".icloud-notes")).unwrap();
        assert_eq!(last_run(dir.path()), None);
        record_run(dir.path(), NOW - MIN, true, None);
        assert_eq!(last_run(dir.path()), last(MIN, true));
        assert!(dir.path().join(".icloud-notes/background.json").exists());

        // A later failure preserves last_ok_ms and stores the problem.
        let problem = LastProblem {
            code: "push_rejected".into(),
            message: "Tasks/: server rejected the delete".into(),
        };
        record_run(dir.path(), NOW, false, Some(problem.clone()));
        assert_eq!(
            last_run(dir.path()),
            Some(LastRun {
                last_run_ms: NOW,
                last_ok: false,
                last_ok_ms: Some(NOW - MIN),
                problem: Some(problem),
            })
        );

        // Recovery updates last_ok_ms and clears the problem.
        record_run(dir.path(), NOW + MIN, true, None);
        assert_eq!(
            last_run(dir.path()),
            Some(LastRun {
                last_run_ms: NOW + MIN,
                last_ok: true,
                last_ok_ms: Some(NOW + MIN),
                problem: None,
            })
        );

        // An older record without lastOkMs/problem still deserializes and its
        // ok timestamp is carried over on a subsequent failure.
        std::fs::write(
            dir.path().join(".icloud-notes/background.json"),
            format!(r#"{{"lastRunMs":{},"lastOk":true}}"#, NOW - 2 * MIN),
        )
        .unwrap();
        record_run(dir.path(), NOW, false, None);
        assert_eq!(last_run(dir.path()).unwrap().last_ok_ms, Some(NOW - 2 * MIN));
    }
}
