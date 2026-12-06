//! Desktop notifications for events about to start, through Omarchy's own `omarchy-notification-send` (its look,
//! its glyph; a click opens the event in the Calendar window). `icloud calendar background`, run every minute by the
//! icloud-calendar package's user timer whether the window is open or not, sends what is due.
//! (From Cloud Calendar v0.5.0 `crates/cloud-calendar-api/src/notify.rs`, its iCloud half, without the bar.)
//!
//! The next day's timed events are kept in `notify.json` under `~/.local/share/icloud-calendar` and read again from
//! iCloud every [`REFRESH`], so the timer does not ask iCloud every minute; what was sent is remembered there so
//! nothing is sent twice, and forgotten a day after the event started. An event notifies [`LEAD`] minutes before it
//! starts, once; one already started never does, so a computer that slept through the moment says nothing late. All-day
//! events are not notified. The alarms an event has in iCloud are not read here (`icloud calendar show` lists them):
//! every timed event of every calendar notifies at the same lead.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::types::{Event, Range};
use crate::watch::{self, Upcoming};

/// The app's one name: its data directory, and the package that runs the timer.
pub const APP: &str = "icloud-calendar";
/// How long before an event starts it notifies, in minutes.
pub const LEAD: u32 = watch::DEFAULT_LEAD;
/// How long the day of events kept is trusted.
pub const REFRESH: chrono::Duration = chrono::Duration::minutes(10);
/// How far ahead events are read.
const LOOKAHEAD: chrono::Duration = chrono::Duration::hours(24);
/// How long a sent notification is remembered after its event started.
const FORGET: chrono::Duration = chrono::Duration::hours(24);
const GLYPH: &str = "󰃭";
const APP_NAME: &str = "Calendar";

/// An event kept for notifying: what [`Upcoming`] holds, as written to `notify.json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Kept {
    pub id: String,
    pub title: String,
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
    pub calendar: String,
}

impl From<Upcoming> for Kept {
    fn from(u: Upcoming) -> Self {
        Self {
            id: u.id,
            title: u.title,
            start: u.start,
            end: u.end,
            location: u.location,
            calendar: u.calendar,
        }
    }
}

impl From<&Kept> for Upcoming {
    fn from(k: &Kept) -> Self {
        Self {
            id: k.id.clone(),
            title: k.title.clone(),
            start: k.start,
            end: k.end,
            location: k.location.clone(),
            calendar: k.calendar.clone(),
        }
    }
}

/// What `notify.json` holds.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct State {
    /// When the events were last read from iCloud.
    #[serde(default)]
    pub fetched_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub upcoming: Vec<Kept>,
    /// Sent notifications by [`key`], with the event's start.
    #[serde(default)]
    pub sent: BTreeMap<String, DateTime<Utc>>,
}

/// One notification: an event and the lead it fires at, under its key.
#[derive(Debug, Clone, PartialEq)]
pub struct Due {
    pub event: Kept,
    pub key: String,
}

/// The key a notification is remembered by: the event, its start and the lead, so a moved event notifies again.
pub fn key(e: &Kept, lead: u32) -> String {
    format!("{}|{}|{lead}", e.id, e.start.timestamp())
}

/// Whether the kept events are too old to trust at `now`.
pub fn stale(state: &State, now: DateTime<Utc>) -> bool {
    state.fetched_at.is_none_or(|t| now - t >= REFRESH || t > now)
}

/// The window read from iCloud at `now`.
pub fn window(now: DateTime<Utc>) -> Range {
    Range {
        start: now - chrono::Duration::minutes(1),
        end: now + LOOKAHEAD,
    }
}

/// Takes a fresh read of `events` into `state` at `now`.
pub fn refreshed(state: &mut State, events: &[Event], now: DateTime<Utc>) {
    state.upcoming = watch::upcoming(events).into_iter().map(Kept::from).collect();
    state.fetched_at = Some(now);
}

/// What is due at `now`, soonest first: each event that has not started, whose lead has been reached, and that was
/// not sent at this start before.
pub fn due(state: &State, lead: u32, now: DateTime<Utc>) -> Vec<Due> {
    let mut out: Vec<Due> = state
        .upcoming
        .iter()
        .filter(|e| e.start > now && e.start - chrono::Duration::minutes(i64::from(lead)) <= now)
        .map(|e| Due {
            event: e.clone(),
            key: key(e, lead),
        })
        .filter(|d| !state.sent.contains_key(&d.key))
        .collect();
    out.sort_by(|a, b| (a.event.start, &a.event.title).cmp(&(b.event.start, &b.event.title)));
    out
}

/// Forgets what is long over: events that started, and sent keys a day after their event started.
pub fn tidy(state: &mut State, now: DateTime<Utc>) {
    state.upcoming.retain(|e| e.start > now);
    state.sent.retain(|_, start| *start + FORGET > now);
}

/// `notify.json` in `dir`.
pub fn state_path(dir: &Path) -> PathBuf {
    dir.join("notify.json")
}

/// The app's data directory (`$XDG_DATA_HOME/icloud-calendar`).
pub fn data_dir() -> Option<PathBuf> {
    icloud_app::store::data_dir(APP)
}

/// The state kept in `dir`: none yet is an empty one.
pub fn load(dir: &Path) -> std::io::Result<State> {
    Ok(icloud_app::store::read_json(&state_path(dir))?.unwrap_or_default())
}

pub fn save(dir: &Path, state: &State) -> std::io::Result<()> {
    icloud_app::store::write_json(&state_path(dir), state)
}

/// Shows one notification with Omarchy's `omarchy-notification-send`, found on `PATH` (the omarchy package installs
/// it in /usr/bin, and the systemd user manager that runs the timer has Omarchy's `PATH`); clicking it runs
/// `icloud calendar open <id>`, which shows the event in the window. The ID is one argument, never read by a shell.
pub fn send(e: &Kept, now: DateTime<Utc>) -> Result<(), String> {
    let body = watch::body(&Upcoming::from(e), now);
    let status = Command::new("omarchy-notification-send")
        .args(["--app-name", APP_NAME, "-g", GLYPH, "-u", "normal"])
        .args([positional(&e.title), positional(&body)])
        .args(["--exec", "icloud", "calendar", "open", &e.id])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .status()
        .map_err(|err| format!("cannot run omarchy-notification-send (is Omarchy installed?): {err}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("omarchy-notification-send failed ({status})"))
    }
}

/// Text the notifier reads as a value, never an option: a title such as `-u` gets an invisible word joiner (U+2060)
/// in front.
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
    use chrono::TimeZone;

    fn at(h: u32, m: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 10, 9, h, m, 0).unwrap()
    }

    fn kept(id: &str, h: u32, m: u32) -> Kept {
        Kept {
            id: id.into(),
            title: id.into(),
            start: at(h, m),
            end: at(h, m) + chrono::Duration::hours(1),
            location: None,
            calendar: "Home".into(),
        }
    }

    #[test]
    fn an_event_notifies_once_at_its_lead_and_never_once_started() {
        let mut state = State {
            fetched_at: Some(at(9, 0)),
            upcoming: vec![kept("home/a", 10, 0), kept("home/b", 12, 0)],
            ..State::default()
        };
        assert!(due(&state, 10, at(9, 49)).is_empty());
        let now = due(&state, 10, at(9, 50));
        assert_eq!(now.len(), 1);
        assert_eq!(now[0].event.id, "home/a");
        state.sent.insert(now[0].key.clone(), now[0].event.start);
        assert!(due(&state, 10, at(9, 55)).is_empty(), "once");
        // Slept through it: an event that started says nothing.
        let fresh = State {
            upcoming: vec![kept("home/a", 10, 0)],
            ..State::default()
        };
        assert!(due(&fresh, 10, at(10, 0)).is_empty());
    }

    #[test]
    fn a_moved_event_notifies_again_and_old_keys_are_forgotten() {
        let mut state = State {
            upcoming: vec![kept("home/a", 10, 0)],
            ..State::default()
        };
        let first = due(&state, 10, at(9, 52));
        state.sent.insert(first[0].key.clone(), first[0].event.start);
        state.upcoming = vec![kept("home/a", 11, 0)];
        assert_eq!(due(&state, 10, at(10, 51)).len(), 1);
        tidy(&mut state, at(10, 1) + FORGET);
        assert!(state.sent.is_empty());
        assert!(state.upcoming.is_empty());
    }

    #[test]
    fn the_kept_events_are_read_again_after_ten_minutes() {
        let mut state = State::default();
        assert!(stale(&state, at(9, 0)));
        refreshed(&mut state, &[], at(9, 0));
        assert!(!stale(&state, at(9, 9)));
        assert!(stale(&state, at(9, 10)));
        assert!(stale(&state, at(8, 0)), "a clock set back");
    }

    #[test]
    fn a_title_like_an_option_stays_a_title() {
        assert_eq!(positional("-u"), "\u{2060}-u");
        assert_eq!(positional("Lunch -2"), "Lunch -2");
    }
}
