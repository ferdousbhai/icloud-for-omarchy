//! One-way monthly Markdown mirror of iCloud Calendar (`icloud calendar sync`).
//!
//! Layout under `--dir` (default `~/Calendar/iCloud`, dirs `0700`, files `0600`):
//! - `<YYYY-MM>.md`: chronological monthly schedule with date/time, title, calendar name,
//!   location, notes, event ID, and `(recurring, read-only)` marker when repeating.
//! - `_status.json`: last sync timestamp, synced date window, and counts.

use std::collections::{BTreeMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use icloud_app::cli::other;
use icloud_app::store::{ensure_private_dir, write_private_if_changed};
use icloud_session::cli::EXIT_ERROR;
use icloud_session::output::{CliError, Response};
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Span, Timestamp, civil};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::icloud::ICloud;
use crate::time;
use crate::types::{Event, Range, Time};

/// Default days back from today when `--from` is omitted.
pub const DEFAULT_DAYS_BACK: &str = "-30";
/// Default window length: 30 days back through 180 days ahead (inclusive).
pub const DEFAULT_DAYS: u32 = 211;

#[derive(Debug, Serialize)]
struct StatusFile {
    synced_at: String,
    from: String,
    to: String,
    days: u32,
    /// How many days before the day of the sync `from` was ([`kept_window`]).
    days_back: i64,
    events: usize,
    months: Vec<String>,
    written: usize,
    removed: usize,
}

/// The window of the last sync into a mirror.
#[derive(Debug, Deserialize)]
struct Window {
    days_back: i64,
    days: u32,
}

/// Default mirror directory: `~/Calendar/iCloud` via `$HOME`.
pub fn default_dir() -> Result<PathBuf, CliError> {
    let home = std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .ok_or_else(|| other("no home directory (no $HOME)").hint("pass --dir PATH"))?;
    Ok(PathBuf::from(home).join("Calendar").join("iCloud"))
}

fn io_err(msg: impl Into<String>) -> CliError {
    CliError::new("io", EXIT_ERROR, msg)
}

fn clean_inline(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c == '\n' || c == '\r' || c == '\t' {
                ' '
            } else if c.is_control() {
                '?'
            } else {
                c
            }
        })
        .collect::<String>()
        .trim()
        .to_string()
}

fn clean_block(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_control() && c != '\n' && c != '\t' {
                '?'
            } else {
                c
            }
        })
        .collect()
}

fn clock(t: &Time) -> String {
    match t {
        Time::At(t) => t.to_zoned_datetime(TimeZone::system()).strftime("%H:%M").to_string(),
        Time::Date(_) => String::new(),
    }
}

/// Inclusive local date span `(first_day, last_day)` of an event.
fn event_local_days(e: &Event) -> (civil::Date, civil::Date) {
    let start = e.start.local_date();
    let end = if e.all_day {
        e.end.local_date().yesterday().unwrap_or(start).max(start)
    } else if e.end.instant() > e.start.instant() {
        (e.end.instant() - SignedDuration::from_secs(1))
            .to_zoned_datetime(TimeZone::system())
            .date()
            .max(start)
    } else {
        start
    };
    (start, end)
}

fn when_label(e: &Event) -> String {
    let (start_day, end_day) = event_local_days(e);
    if e.all_day {
        if end_day > start_day {
            format!("all day ({start_day} to {end_day})")
        } else {
            "all day".to_string()
        }
    } else if end_day > start_day {
        format!("{start_day} {} – {end_day} {}", clock(&e.start), clock(&e.end))
    } else {
        format!("{}–{}", clock(&e.start), clock(&e.end))
    }
}

/// Groups `events` into `(year, month) -> day -> events` within `[from, to]`.
/// Each event appears once per month it overlaps (under its first day in that month).
fn group_by_month<'a>(
    events: &'a [Event],
    from: civil::Date,
    to: civil::Date,
) -> BTreeMap<(i16, i8), BTreeMap<civil::Date, Vec<&'a Event>>> {
    let mut months: BTreeMap<(i16, i8), BTreeMap<civil::Date, Vec<&'a Event>>> = BTreeMap::new();
    for e in events {
        let (ev_start, ev_end) = event_local_days(e);
        let first = ev_start.max(from);
        let last = ev_end.min(to);
        if first > last {
            continue;
        }
        let mut cursor = first;
        loop {
            let ym = (cursor.year(), cursor.month());
            months.entry(ym).or_default().entry(cursor).or_default().push(e);
            // Advance to the 1st of the next month.
            let (ny, nm) = if cursor.month() == 12 {
                (cursor.year() + 1, 1)
            } else {
                (cursor.year(), cursor.month() + 1)
            };
            let Ok(next_month) = civil::Date::new(ny, nm, 1) else {
                break;
            };
            if next_month > last {
                break;
            }
            cursor = next_month;
        }
    }
    for days in months.values_mut() {
        for list in days.values_mut() {
            list.sort_by_cached_key(|e| e.sort_key());
        }
    }
    months
}

/// Renders one month (`YYYY-MM`) of events as read-only chronological Markdown.
pub fn render_month(year: i16, month: i8, days: &BTreeMap<civil::Date, Vec<&Event>>) -> String {
    let ym = format!("{year:04}-{month:02}");
    let mut out = String::new();
    out.push_str("---\n");
    out.push_str(&format!("month: \"{ym}\"\n"));
    out.push_str("source: icloud-calendar\n");
    out.push_str("read_only: true\n");
    out.push_str("---\n\n");
    out.push_str(&format!("# {ym}\n"));

    for (day, list) in days {
        out.push_str(&format!("\n## {}\n\n", day.strftime("%a %Y-%m-%d")));
        for e in list {
            let when = when_label(e);
            let title = clean_inline(&e.title);
            let recurring = if e.recurring { " (recurring, read-only)" } else { "" };
            let cal = clean_inline(&e.calendar);
            out.push_str(&format!("- **{when}** {title}{recurring} — *{cal}*\n"));
            if let Some(loc) = &e.location {
                let loc = clean_inline(loc);
                if !loc.is_empty() {
                    out.push_str(&format!("  - Location: {loc}\n"));
                }
            }
            if let Some(notes) = &e.notes {
                let cleaned = clean_block(notes.trim());
                if !cleaned.is_empty() {
                    let mut lines = cleaned.lines();
                    if let Some(first) = lines.next() {
                        out.push_str(&format!("  - Notes: {first}\n"));
                        for rest in lines {
                            out.push_str(&format!("    {rest}\n"));
                        }
                    }
                }
            }
            out.push_str(&format!("  - ID: `{}`\n", clean_inline(&e.id)));
        }
    }
    out
}

/// Whether `name` is a monthly mirror filename `YYYY-MM.md`.
fn is_month_file(name: &str) -> bool {
    let b = name.as_bytes();
    b.len() == 10
        && b[0..4].iter().all(u8::is_ascii_digit)
        && b[4] == b'-'
        && b[5..7].iter().all(u8::is_ascii_digit)
        && &b[7..10] == b".md"
}

fn prune_stale_months(dir: &Path, kept: &HashSet<OsString>) -> Result<usize, CliError> {
    let mut removed = 0usize;
    let entries = fs::read_dir(dir).map_err(|e| io_err(format!("cannot read {}: {e}", dir.display())))?;
    for entry in entries {
        let entry = entry.map_err(|e| io_err(format!("cannot read {}: {e}", dir.display())))?;
        let name = entry.file_name();
        let Some(s) = name.to_str() else { continue };
        if is_month_file(s)
            && !kept.contains(&name)
            && entry.file_type().is_ok_and(|ft| ft.is_file())
            && fs::remove_file(entry.path()).is_ok()
        {
            removed += 1;
        }
    }
    Ok(removed)
}

/// The `--from` and `--days` that give the window of the last sync into `dir`, moved to today; the defaults where none
/// was kept.
pub fn kept_window(dir: &Path) -> Result<(String, u32), CliError> {
    let path = dir.join("_status.json");
    let unreadable = |e: std::io::Error| io_err(format!("cannot read {}: {e}", path.display()));
    let status: Option<serde_json::Value> = icloud_app::store::read_json(&path).map_err(unreadable)?;
    match status.filter(|status| status.get("days_back").is_some()) {
        Some(status) => {
            let window: Window = serde_json::from_value(status).map_err(|e| unreadable(e.into()))?;
            Ok((format!("{:+}", -window.days_back), window.days))
        }
        None => Ok((DEFAULT_DAYS_BACK.to_string(), DEFAULT_DAYS)),
    }
}

/// `icloud calendar sync`: fetches events in `[from, from + days)` and mirrors them to `<dir>/<YYYY-MM>.md`.
pub fn sync(
    icloud: &ICloud,
    dir: Option<&Path>,
    from_str: &str,
    days: u32,
    today: civil::Date,
    max_days: u32,
    failure: impl Fn(crate::error::Error) -> CliError,
) -> Result<Response, CliError> {
    if !(1..=max_days).contains(&days) {
        return Err(icloud_app::cli::usage(format!(
            "--days must be 1 to {max_days}, not {days}"
        )));
    }
    let from = time::parse_date(from_str, today).map_err(&failure)?;
    let last_day = Span::new()
        .try_days(days - 1)
        .and_then(|s| from.checked_add(s))
        .map_err(|_| icloud_app::cli::usage(format!("{days} days from {from} is out of range")))?;
    let range = Range::days(from, days).map_err(&failure)?;

    let root = match dir {
        Some(p) => p.to_path_buf(),
        None => default_dir()?,
    };
    ensure_private_dir(&root).map_err(|e| io_err(format!("cannot create {}: {e}", root.display())))?;

    let events = icloud.events(&range).map_err(&failure)?;
    let grouped = group_by_month(&events, from, last_day);

    let mut kept = HashSet::with_capacity(grouped.len());
    let mut months = Vec::with_capacity(grouped.len());
    let mut written = 0usize;

    for ((year, month), by_day) in &grouped {
        let ym = format!("{year:04}-{month:02}");
        let filename = format!("{ym}.md");
        let path = root.join(&filename);
        let md = render_month(*year, *month, by_day);
        if write_private_if_changed(&path, md.as_bytes())
            .map_err(|e| io_err(format!("cannot write {}: {e}", path.display())))?
        {
            written += 1;
        }
        kept.insert(OsString::from(filename));
        months.push(ym);
    }

    let removed = prune_stale_months(&root, &kept)?;

    let status = StatusFile {
        synced_at: time::stamp::text(&Timestamp::now()),
        from: from.to_string(),
        to: last_day.to_string(),
        days,
        days_back: i64::from(from.until(today).map_or(0, |s| s.get_days())),
        events: events.len(),
        months: months.clone(),
        written,
        removed,
    };
    let status_path = root.join("_status.json");
    icloud_app::store::write_json(&status_path, &status)
        .map_err(|e| io_err(format!("cannot write {}: {e}", status_path.display())))?;

    let summary = format!(
        "Synced {} events across {} month(s) ({from} to {last_day}) into {}",
        events.len(),
        months.len(),
        root.display()
    );
    Ok(Response::new(
        json!({
            "dir": root,
            "from": from.to_string(),
            "to": last_day.to_string(),
            "days": days,
            "events": events.len(),
            "months": months,
            "written": written,
            "removed": removed,
        }),
        summary,
    )
    .count(events.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_event(id: &str, title: &str, start: Time, end: Time, recurring: bool) -> Event {
        Event {
            id: id.into(),
            calendar_id: "home".into(),
            calendar: "Home".into(),
            color: None,
            title: title.into(),
            start,
            end,
            all_day: start.is_date(),
            location: Some("Main St".into()),
            notes: Some("line 1\nline 2".into()),
            recurring,
        }
    }

    #[test]
    fn groups_events_by_month_including_month_boundary_spans() {
        let trip = sample_event(
            "home/trip",
            "Trip",
            Time::Date(civil::date(2026, 10, 31)),
            Time::Date(civil::date(2026, 11, 3)),
            false,
        );
        let standup = sample_event(
            "home/standup~20261013T080000Z",
            "Standup",
            Time::At(crate::time::utc(2026, 10, 13, 8, 0)),
            Time::At(crate::time::utc(2026, 10, 13, 8, 15)),
            true,
        );
        let events = vec![standup, trip];
        let grouped = group_by_month(&events, civil::date(2026, 10, 1), civil::date(2026, 11, 30));
        assert_eq!(grouped.keys().copied().collect::<Vec<_>>(), [(2026, 10), (2026, 11)]);

        let oct = render_month(2026, 10, &grouped[&(2026, 10)]);
        assert!(oct.contains("# 2026-10\n"));
        assert!(oct.contains("Standup (recurring, read-only) — *Home*"));
        assert!(oct.contains("ID: `home/standup~20261013T080000Z`"));
        assert!(oct.contains("Location: Main St"));
        assert!(oct.contains("Notes: line 1\n    line 2"));
        assert!(oct.contains("all day (2026-10-31 to 2026-11-02)"));

        let nov = render_month(2026, 11, &grouped[&(2026, 11)]);
        assert!(nov.contains("# 2026-11\n") && nov.contains("Trip — *Home*"));
    }

    #[test]
    fn recognizes_only_yyyy_mm_markdown_files() {
        assert!(is_month_file("2026-10.md"));
        assert!(!is_month_file("_status.json"));
        assert!(!is_month_file("notes.md"));
        assert!(!is_month_file("2026-10-01.md"));
    }
}
