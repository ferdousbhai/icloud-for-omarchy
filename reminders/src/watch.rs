//! `icloud reminders watch`: one JSON object a line for each open reminder
//! as it falls due, for a program that wants to be told (an agent's inbox)
//! rather than ask. It is the moment the timer shows a notification, said
//! to a pipe instead of the desktop.
//!
//! It reads the cache the timer keeps in step with iCloud, or the files
//! once the reminders left iCloud, and sleeps until the next due time.
//! When iCloud's push says the reminders changed it syncs the cache, as
//! the timer would at its next run (reading iCloud, writing nothing
//! there). It shows nothing and remembers nothing on disk, so the timer's
//! record of what it notified stays the timer's alone.

use std::path::Path;

use jiff::ZonedDateTime;
use jiff::tz::TimeZone;
use serde::Serialize;

use crate::files;
use crate::notify;
use crate::store::Cache;

/// One open reminder with a due time, from the cache or from a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Waiting {
    /// What tells it from the others: the record's id, or the file's list and title.
    pub key: String,
    pub list: String,
    pub title: String,
    /// The due instant, Unix ms.
    pub at: i64,
    pub all_day: bool,
    /// When it was last changed, where that is known.
    pub modified_ms: Option<i64>,
}

/// One line. `source`, `id`, `at`, `from` and `text` are the fields every
/// app's `watch` gives (`at` in Unix milliseconds: when it fell due).
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Line {
    pub source: &'static str,
    /// The reminder and its due time: moved to another time, it is said again.
    pub id: String,
    pub at: i64,
    /// The list it is in.
    pub from: String,
    pub title: String,
    /// "Bread · due 17:30", or "Bread · due today" for one with no time.
    pub text: String,
    pub all_day: bool,
}

/// One deleted or completed reminder line.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Deleted {
    pub source: &'static str,
    pub change: &'static str,
    /// Matches [`Line::id`] (`<key>|<due_ms>`).
    pub id: String,
    pub at: i64,
}

/// Reminders previously open in `prev` that are no longer open in `curr` (deleted or completed).
pub fn removed(prev: &[Waiting], curr: &[Waiting], now_ms: i64) -> Vec<Deleted> {
    let present: std::collections::HashSet<(&str, i64)> = curr.iter().map(|w| (w.key.as_str(), w.at)).collect();
    let mut out: Vec<Deleted> = prev
        .iter()
        .filter(|w| !present.contains(&(w.key.as_str(), w.at)))
        .map(|w| Deleted {
            source: "reminders",
            change: "deleted",
            id: format!("{}|{}", w.key, w.at),
            at: now_ms,
        })
        .collect();
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out.dedup_by(|a, b| a.id == b.id);
    out
}

/// The open reminders with a due time in the cache.
pub fn from_cache(cache: &Cache, local: &TimeZone) -> Vec<Waiting> {
    cache
        .reminders
        .values()
        .filter(|r| !r.completed)
        .filter_map(|r| {
            let due = r.due.as_ref()?;
            Some(Waiting {
                key: r.id.clone(),
                list: cache.list(&r.list_id).map(|l| l.name.clone()).unwrap_or_default(),
                title: r.title.clone(),
                at: due.instant(local).as_millisecond(),
                all_day: due.all_day,
                modified_ms: r.modified_ms,
            })
        })
        .collect()
}

/// The open reminders with a due time in the folder's files.
pub fn from_files(dir: &Path, now: &ZonedDateTime) -> std::io::Result<Vec<Waiting>> {
    Ok(files::open_due(dir, now)?
        .into_iter()
        .map(|r| Waiting {
            key: format!("{}/{}", r.list, r.title),
            list: r.list,
            title: r.title,
            at: r.at,
            all_day: r.due.all_day,
            modified_ms: None,
        })
        .collect())
}

/// The lines for what fell due after `after_ms` and no later than
/// `now_ms`, oldest first. One made or moved into the past (changed at or
/// after its due time) is not news, as it is not for the notifier.
pub fn lines(waiting: &[Waiting], after_ms: i64, now_ms: i64, local: &TimeZone) -> Vec<Line> {
    let mut out: Vec<Line> = waiting
        .iter()
        .filter(|w| w.at > after_ms && w.at <= now_ms && w.modified_ms.is_none_or(|m| m < w.at))
        .map(|w| {
            let when = if w.all_day {
                "today".to_owned()
            } else {
                jiff::Timestamp::from_millisecond(w.at)
                    .map(|t| t.to_zoned_datetime(local.clone()).time().strftime("%H:%M").to_string())
                    .unwrap_or_default()
            };
            Line {
                source: "reminders",
                id: format!("{}|{}", w.key, w.at),
                at: w.at,
                from: w.list.clone(),
                title: w.title.clone(),
                text: format!("{} · due {when}", w.title),
                all_day: w.all_day,
            }
        })
        .collect();
    out.sort_by(|a, b| (a.at, &a.id).cmp(&(b.at, &b.id)));
    out.dedup_by(|a, b| a.id == b.id);
    out
}

/// The next due time after `now_ms`: when to look next.
pub fn next_due(waiting: &[Waiting], now_ms: i64) -> Option<i64> {
    waiting.iter().map(|w| w.at).filter(|at| *at > now_ms).min()
}

/// Where the first look starts: `since`, no further back than the
/// notifier's catch-up, and never ahead of now; now when none is given.
pub fn start(since_ms: Option<i64>, now_ms: i64) -> i64 {
    since_ms.map_or(now_ms, |since| since.clamp(now_ms - notify::CATCH_UP_MS, now_ms))
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: i64 = 1_760_004_000_000; // 2025-10-09T10:00:00Z
    const MIN: i64 = 60_000;

    fn waiting(title: &str, at: i64) -> Waiting {
        Waiting {
            key: format!("Reminder/{title}"),
            list: "Groceries".into(),
            title: title.into(),
            at,
            all_day: false,
            modified_ms: Some(at - 10 * MIN),
        }
    }

    fn titles(lines: &[Line]) -> Vec<&str> {
        lines.iter().map(|l| l.title.as_str()).collect()
    }

    #[test]
    fn a_reminder_is_said_once_as_it_falls_due() {
        let utc = TimeZone::UTC;
        let all = vec![waiting("Bread", T), waiting("Later", T + 30 * MIN)];
        assert!(lines(&all, T - 2 * MIN, T - MIN, &utc).is_empty());
        let said = lines(&all, T - MIN, T, &utc);
        assert_eq!(said.len(), 1);
        let line = &said[0];
        assert_eq!(
            (
                line.source,
                line.id.as_str(),
                line.at,
                line.from.as_str(),
                line.text.as_str()
            ),
            (
                "reminders",
                format!("Reminder/Bread|{T}").as_str(),
                T,
                "Groceries",
                "Bread · due 10:00"
            )
        );
        // The next look starts after this one.
        assert!(lines(&all, T, T + MIN, &utc).is_empty());
    }

    #[test]
    fn a_late_reader_catches_up_and_back_dated_ones_are_not_news() {
        let utc = TimeZone::UTC;
        let mut backdated = waiting("Backdated", T - 20 * MIN);
        backdated.modified_ms = Some(T - 5 * MIN);
        let mut day = waiting("Taxes", T - 40 * MIN);
        day.all_day = true;
        // A file's reminder: nothing says when it was changed.
        let mut filed = waiting("Filed", T - 10 * MIN);
        filed.modified_ms = None;
        let all = vec![
            waiting("Bread", T - 30 * MIN),
            backdated,
            day,
            filed,
            waiting("Later", T + MIN),
        ];
        let said = lines(&all, T - 60 * MIN, T, &utc);
        assert_eq!(titles(&said), ["Taxes", "Bread", "Filed"]);
        assert_eq!(said[0].text, "Taxes · due today");
        // `--since` reaches no further back than the notifier catches up, and never ahead.
        assert_eq!(start(None, T), T);
        assert_eq!(start(Some(T - MIN), T), T - MIN);
        assert_eq!(start(Some(0), T), T - notify::CATCH_UP_MS);
        assert_eq!(start(Some(T + MIN), T), T);
    }

    #[test]
    fn a_line_is_one_json_object() {
        let line = &lines(&[waiting("Bread", T)], T - MIN, T, &TimeZone::UTC)[0];
        let v = serde_json::to_value(line).unwrap();
        for field in ["source", "id", "at", "from", "title", "text", "all_day"] {
            assert!(!v[field].is_null(), "{field} in {v}");
        }
        assert!(!serde_json::to_string(line).unwrap().contains('\n'));
    }

    #[test]
    fn removed_reports_deleted_or_completed_reminders() {
        let prev = vec![waiting("Bread", T), waiting("Milk", T + 10 * MIN)];
        let curr = vec![waiting("Milk", T + 10 * MIN)];
        let gone = removed(&prev, &curr, T + 5 * MIN);
        assert_eq!(
            gone,
            vec![Deleted {
                source: "reminders",
                change: "deleted",
                id: format!("Reminder/Bread|{T}"),
                at: T + 5 * MIN,
            }]
        );
        let v = serde_json::to_value(&gone[0]).unwrap();
        assert_eq!(v["change"], "deleted");
        assert_eq!(v["source"], "reminders");
    }
}
