//! Desktop notifications at an event's alerts, through Omarchy's own `omarchy-notification-send` (its look, its
//! glyph; a click opens the event in the Calendar window). `icloud calendar background`, run every minute by the
//! icloud-calendar package's user timer whether the window is open or not, sends what is due.
//! (From Cloud Calendar v0.5.0 `crates/cloud-calendar-api/src/notify.rs`, its iCloud half, without the bar.)
//!
//! An event notifies at each alert it has in iCloud (`/ca/eventdetail`'s alarms: so many minutes before its start,
//! or after it; an all-day event's start is its day's local midnight, so "9:00 the day before" is 15 hours before
//! it). A timed event with no alert notifies [`LEAD`] minutes before it starts; an all-day event with none never
//! does. Alerts are read once an event is among those kept, and again every [`ALERTS_REFRESH`]; a timed event whose
//! alerts could not be read yet notifies at [`LEAD`].
//!
//! The events of the next [`LOOKAHEAD`] are kept in `notify.json` under `~/.local/share/icloud-calendar` and read
//! again from iCloud every [`REFRESH`], so the timer does not ask iCloud every minute; what was sent is remembered
//! there so nothing is sent twice, and forgotten a day after it was due. An alert notifies once, from its moment
//! until the event starts (one at or after the start, for [`LATE`] after its moment): a computer that slept through
//! it says it on waking if the event is still to come, and never once it has begun. An alert set more than
//! [`LOOKAHEAD`] before its event is not notified.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp, civil};
use serde::{Deserialize, Serialize};

use crate::types::{Event, Range, Time};

/// The app's one name: its data directory, and the package that runs the timer.
pub const APP: &str = "icloud-calendar";
/// How long before a timed event with no alert it notifies, in minutes.
pub const LEAD: i64 = 10;
/// How long the events kept are trusted.
pub const REFRESH: SignedDuration = SignedDuration::from_mins(10);
/// How long an event's alerts, once read, are trusted.
pub const ALERTS_REFRESH: SignedDuration = SignedDuration::from_hours(1);
/// How far ahead events are read: the earliest alert that is notified.
pub const LOOKAHEAD: SignedDuration = SignedDuration::from_hours(7 * 24);
/// How long an alert at or after an event's start may still be shown, for a computer that was asleep.
pub const LATE: SignedDuration = SignedDuration::from_mins(5);
/// How long a sent notification is remembered after it was due.
const FORGET: SignedDuration = SignedDuration::from_hours(24);
/// How far back events are read: the latest alert after a start that is notified.
const BEHIND: SignedDuration = SignedDuration::from_hours(24);
const GLYPH: &str = "󰃭";
const APP_NAME: &str = "Calendar";

/// An event kept for notifying, as written to `notify.json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Kept {
    pub id: String,
    pub title: String,
    /// The start: an all-day event's local midnight.
    #[serde(with = "crate::time::stamp")]
    pub start: Timestamp,
    #[serde(with = "crate::time::stamp")]
    pub end: Timestamp,
    #[serde(default)]
    pub all_day: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
    pub calendar: String,
    /// The alerts, in minutes before the start (after it when negative); none until they were read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alerts: Option<Vec<i64>>,
    /// When the alerts were read.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "crate::time::stamp::option"
    )]
    pub alerts_read: Option<Timestamp>,
}

impl Kept {
    fn of(e: &Event) -> Kept {
        Kept {
            id: e.id.clone(),
            title: e.title.clone(),
            start: e.start.instant(),
            end: e.end.instant(),
            all_day: e.all_day || matches!(e.start, Time::Date(_)),
            location: e.location.clone(),
            calendar: e.calendar.clone(),
            alerts: None,
            alerts_read: None,
        }
    }

    /// The minutes before its start it notifies at: its alerts; else ten minutes for a timed event, and never for an
    /// all-day one.
    pub fn leads(&self) -> Vec<i64> {
        match &self.alerts {
            Some(alerts) if !alerts.is_empty() => alerts.clone(),
            _ if self.all_day => Vec::new(),
            _ => vec![LEAD],
        }
    }

    /// Whether its alerts are to be read (again) at `now`.
    pub fn alerts_stale(&self, now: Timestamp) -> bool {
        self.alerts_read
            .is_none_or(|t| now.duration_since(t) >= ALERTS_REFRESH || t > now)
    }

    /// The last moment one of its notifications may still be shown.
    fn last_moment(&self) -> Timestamp {
        self.leads()
            .iter()
            .map(|lead| window(self, *lead).1)
            .max()
            .unwrap_or(self.start)
    }
}

/// When an alert `lead` minutes before `e` starts is due, and until when it may be shown.
fn window(e: &Kept, lead: i64) -> (Timestamp, Timestamp) {
    let at = e.start - SignedDuration::from_mins(lead);
    (at, if at < e.start { e.start } else { at + LATE })
}

/// What `notify.json` holds.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct State {
    /// When the events were last read from iCloud.
    #[serde(default, with = "crate::time::stamp::option")]
    pub fetched_at: Option<Timestamp>,
    #[serde(default)]
    pub upcoming: Vec<Kept>,
    /// Sent notifications by [`key`], with when they were due.
    #[serde(default, with = "crate::time::stamp::map")]
    pub sent: BTreeMap<String, Timestamp>,
}

/// One notification: an event and the alert it is for, under its key.
#[derive(Debug, Clone, PartialEq)]
pub struct Due {
    pub event: Kept,
    /// Minutes before the start.
    pub lead: i64,
    pub at: Timestamp,
    pub key: String,
}

/// The key a notification is remembered by: the event, its start and the alert, so a moved event notifies again.
pub fn key(e: &Kept, lead: i64) -> String {
    format!("{}|{}|{lead}", e.id, e.start.as_second())
}

/// Whether the kept events are too old to trust at `now`.
pub fn stale(state: &State, now: Timestamp) -> bool {
    state
        .fetched_at
        .is_none_or(|t| now.duration_since(t) >= REFRESH || t > now)
}

/// The span read from iCloud at `now`: what started up to a day ago (an alert after a start), to a week ahead.
pub fn span(now: Timestamp) -> Range {
    Range {
        start: now - BEHIND,
        end: now + LOOKAHEAD,
    }
}

/// Takes a fresh read of `events` into `state` at `now`: the events whose notifications are not all over, each with
/// the alerts it had when they were last read, where it had them at the same start.
pub fn refreshed(state: &mut State, events: &[Event], now: Timestamp) {
    let before: BTreeMap<(String, Timestamp), Kept> =
        state.upcoming.drain(..).map(|k| ((k.id.clone(), k.start), k)).collect();
    state.upcoming = events
        .iter()
        .map(|e| {
            let mut kept = Kept::of(e);
            if let Some(was) = before.get(&(kept.id.clone(), kept.start)) {
                kept.alerts = was.alerts.clone();
                kept.alerts_read = was.alerts_read;
            }
            kept
        })
        .filter(|k| k.alerts.is_none() || k.last_moment() > now)
        .collect();
    state.fetched_at = Some(now);
}

/// The events whose alerts are to be read at `now`, by their place in `state.upcoming`.
pub fn alerts_to_read(state: &State, now: Timestamp) -> Vec<usize> {
    state
        .upcoming
        .iter()
        .enumerate()
        .filter(|(_, k)| k.alerts_stale(now))
        .map(|(i, _)| i)
        .collect()
}

/// What is due at `now`, the earliest first: each alert whose moment has come and that may still be shown, and that
/// was not sent for this event at this start before.
pub fn due(state: &State, now: Timestamp) -> Vec<Due> {
    let mut out: Vec<Due> = Vec::new();
    for e in &state.upcoming {
        let mut leads = e.leads();
        leads.sort_unstable();
        leads.dedup();
        for lead in leads {
            let (at, until) = window(e, lead);
            let key = key(e, lead);
            if at <= now && now < until && !state.sent.contains_key(&key) {
                out.push(Due {
                    event: e.clone(),
                    lead,
                    at,
                    key,
                });
            }
        }
    }
    out.sort_by(|a, b| (a.at, a.event.start, &a.event.title).cmp(&(b.at, b.event.start, &b.event.title)));
    out
}

/// Forgets what is over: events none of whose notifications may still be shown, and sent keys a day after they were
/// due (keeping keys whose alert window is still open so >24h alarms never fire twice).
pub fn tidy(state: &mut State, now: Timestamp) {
    state.upcoming.retain(|e| e.last_moment() > now);
    let active: std::collections::HashSet<String> = state
        .upcoming
        .iter()
        .flat_map(|e| {
            e.leads()
                .into_iter()
                .filter(move |lead| window(e, *lead).1 > now)
                .map(move |lead| key(e, lead))
        })
        .collect();
    state.sent.retain(|k, at| *at + FORGET > now || active.contains(k));
}

/// What a notification says under the title: when the event is, against `now` ("in 10 min · 14:00–15:00", "tomorrow
/// · all day"), then its place and its calendar. Clock times are local.
pub fn body(e: &Kept, now: Timestamp) -> String {
    let local = TimeZone::system();
    let (start, end) = (
        e.start.to_zoned_datetime(local.clone()),
        e.end.to_zoned_datetime(local.clone()),
    );
    let today = now.to_zoned_datetime(local).date();
    let day = |d: civil::Date| match (d - today).get_days() {
        0 => "today".to_string(),
        1 => "tomorrow".to_string(),
        -1 => "yesterday".to_string(),
        _ => d.strftime("%a %-d %b").to_string(),
    };
    let mut parts = Vec::new();
    if e.all_day {
        parts.push(day(start.date()));
        parts.push("all day".to_string());
    } else {
        let secs = e.start.duration_since(now).as_secs();
        if secs <= 60 && secs > -60 {
            parts.push("starting now".to_string());
        } else if secs < 0 {
            parts.push(format!("started {} min ago", (-secs) / 60));
        } else if secs <= 3600 {
            parts.push(format!("in {} min", (secs + 59) / 60));
        } else {
            parts.push(day(start.date()));
        }
        parts.push(format!("{}–{}", start.strftime("%H:%M"), end.strftime("%H:%M")));
    }
    if let Some(l) = &e.location {
        parts.push(l.clone());
    }
    if !e.calendar.is_empty() {
        parts.push(e.calendar.clone());
    }
    parts.join(" · ")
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
pub fn send(e: &Kept, now: Timestamp) -> Result<(), String> {
    let body = body(e, now);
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
    use crate::time::utc;

    fn at(h: i8, m: i8) -> Timestamp {
        utc(2026, 10, 9, h, m)
    }

    fn kept(id: &str, h: i8, m: i8, alerts: Option<Vec<i64>>) -> Kept {
        Kept {
            id: id.into(),
            title: id.into(),
            start: at(h, m),
            end: at(h, m) + SignedDuration::from_hours(1),
            all_day: false,
            location: None,
            calendar: "Home".into(),
            alerts,
            alerts_read: Some(at(0, 0)),
        }
    }

    fn all_day(id: &str, alerts: Option<Vec<i64>>) -> Kept {
        // The day after `at`'s: its start at midnight.
        Kept {
            start: utc(2026, 10, 10, 0, 0),
            end: utc(2026, 10, 11, 0, 0),
            all_day: true,
            ..kept(id, 0, 0, alerts)
        }
    }

    fn state(upcoming: Vec<Kept>) -> State {
        State {
            fetched_at: Some(at(9, 0)),
            upcoming,
            ..State::default()
        }
    }

    fn sent(state: &mut State, now: Timestamp) -> Vec<(String, i64)> {
        let due = due(state, now);
        for d in &due {
            state.sent.insert(d.key.clone(), d.at);
        }
        due.into_iter().map(|d| (d.event.id, d.lead)).collect()
    }

    #[test]
    fn an_event_with_no_alert_notifies_once_ten_minutes_before_and_never_once_started() {
        let mut s = state(vec![kept("home/a", 10, 0, Some(vec![])), kept("home/b", 12, 0, None)]);
        assert!(sent(&mut s, at(9, 49)).is_empty());
        assert_eq!(sent(&mut s, at(9, 50)), [("home/a".to_string(), 10)]);
        assert!(sent(&mut s, at(9, 55)).is_empty(), "once");
        // Alerts not read yet: ten minutes too.
        assert_eq!(sent(&mut s, at(11, 51)), [("home/b".to_string(), 10)]);
        // Slept through it: an event that started says nothing.
        let mut fresh = state(vec![kept("home/a", 10, 0, Some(vec![]))]);
        assert!(sent(&mut fresh, at(10, 0)).is_empty());
    }

    #[test]
    fn an_event_notifies_at_each_of_its_alerts_and_not_at_ten_minutes() {
        let mut s = state(vec![kept("home/a", 12, 0, Some(vec![60, 5, 0, -15]))]);
        assert!(sent(&mut s, at(10, 59)).is_empty());
        assert_eq!(sent(&mut s, at(11, 0)), [("home/a".to_string(), 60)]);
        assert!(
            sent(&mut s, at(11, 50)).is_empty(),
            "no ten-minute notification beside its alerts"
        );
        assert_eq!(sent(&mut s, at(11, 55)), [("home/a".to_string(), 5)]);
        assert_eq!(sent(&mut s, at(12, 0)), [("home/a".to_string(), 0)]);
        assert_eq!(sent(&mut s, at(12, 16)), [("home/a".to_string(), -15)]);
        // An alert after the start is late by more than five minutes: said no more.
        let mut late = state(vec![kept("home/a", 12, 0, Some(vec![-15]))]);
        assert!(sent(&mut late, at(12, 21)).is_empty());
        // One missed before the start is said on waking, while the event is still to come.
        let mut woke = state(vec![kept("home/a", 12, 0, Some(vec![60]))]);
        assert_eq!(sent(&mut woke, at(11, 40)), [("home/a".to_string(), 60)]);
    }

    #[test]
    fn an_all_day_event_notifies_only_at_its_own_alerts() {
        // 9:00 the day before (UTC here): 15 hours before midnight.
        let mut s = state(vec![
            all_day("home/trip", Some(vec![900])),
            all_day("home/holiday", Some(vec![])),
            all_day("home/fair", None),
        ]);
        assert!(sent(&mut s, at(8, 59)).is_empty());
        assert_eq!(sent(&mut s, at(9, 0)), [("home/trip".to_string(), 900)]);
        assert!(
            sent(&mut s, at(23, 59)).is_empty(),
            "none for an all-day event without an alert"
        );
    }

    #[test]
    fn a_moved_event_notifies_again_and_old_keys_are_forgotten() {
        let mut s = state(vec![kept("home/a", 10, 0, Some(vec![]))]);
        assert_eq!(sent(&mut s, at(9, 52)).len(), 1);
        s.upcoming = vec![kept("home/a", 11, 0, Some(vec![]))];
        assert_eq!(sent(&mut s, at(10, 51)).len(), 1);
        tidy(&mut s, at(11, 1) + FORGET);
        assert!(s.sent.is_empty());
        assert!(s.upcoming.is_empty());
    }

    #[test]
    fn an_alert_more_than_a_day_early_is_not_fired_twice() {
        let mut s = state(vec![kept("home/a", 10, 0, Some(vec![48 * 60]))]);
        let alert_at = at(10, 0) - SignedDuration::from_hours(48);
        assert_eq!(sent(&mut s, alert_at).len(), 1);
        // 30 hours later (> FORGET = 24h), still 18 hours before start: tidy must keep the sent key.
        let later = alert_at + SignedDuration::from_hours(30);
        tidy(&mut s, later);
        assert!(
            sent(&mut s, later).is_empty(),
            "48h alarm must not re-fire before event starts"
        );
        // After the event starts (window closed) and > FORGET since alert: forgotten.
        tidy(&mut s, at(10, 1));
        assert!(s.sent.is_empty());
    }

    #[test]
    fn a_fresh_read_keeps_the_alerts_read_and_drops_what_is_over() {
        let ev = |id: &str, h: i8| Event {
            id: id.into(),
            calendar_id: "home".into(),
            calendar: "Home".into(),
            color: None,
            title: id.into(),
            start: Time::At(at(h, 0)),
            end: Time::At(at(h, 0) + SignedDuration::from_hours(1)),
            all_day: false,
            location: None,
            notes: None,
            recurring: false,
        };
        let mut s = state(vec![kept("home/a", 12, 0, Some(vec![30]))]);
        refreshed(
            &mut s,
            &[ev("home/a", 12), ev("home/b", 13), ev("home/old", 8)],
            at(9, 0),
        );
        let ids: Vec<_> = s.upcoming.iter().map(|k| (k.id.as_str(), k.alerts.clone())).collect();
        // `old` has no alert read yet: kept until they are, then dropped by `tidy`.
        assert_eq!(ids, [("home/a", Some(vec![30])), ("home/b", None), ("home/old", None)]);
        assert_eq!(alerts_to_read(&s, at(0, 30)), [1, 2]);
        assert_eq!(alerts_to_read(&s, at(1, 0)), [0, 1, 2], "an hour on, read again");
        tidy(&mut s, at(9, 0));
        assert_eq!(s.upcoming.len(), 2);
    }

    #[test]
    fn the_kept_events_are_read_again_after_ten_minutes() {
        let mut s = State::default();
        assert!(stale(&s, at(9, 0)));
        refreshed(&mut s, &[], at(9, 0));
        assert!(!stale(&s, at(9, 9)));
        assert!(stale(&s, at(9, 10)));
        assert!(stale(&s, at(8, 0)), "a clock set back");
    }

    #[test]
    fn a_title_like_an_option_stays_a_title() {
        assert_eq!(positional("-u"), "\u{2060}-u");
        assert_eq!(positional("Lunch -2"), "Lunch -2");
    }

    /// notify.json is written byte for byte as it always was (a fraction of a second in threes of digits, `Z`), and a
    /// file from before reads back the same: one written with an offset, or without the fields added since.
    #[test]
    fn notify_json_keeps_its_shape() {
        let file = concat!(
            r#"{"fetched_at":"2026-10-09T09:58:12.123456789Z","upcoming":[{"id":"home/a","title":"Dentist","#,
            r#""start":"2026-10-09T10:00:00Z","end":"2026-10-09T11:00:00Z","all_day":false,"calendar":"Home","#,
            r#""alerts":[10,-5],"alerts_read":"2026-10-09T09:58:12.120Z"},{"id":"home/b","title":"Trip","#,
            r#""start":"2026-10-10T00:00:00Z","end":"2026-10-11T00:00:00Z","all_day":true,"location":"Ubud","#,
            r#""calendar":"Home","alerts_read":"2026-10-09T09:58:12.123400Z"}],"#,
            r#""sent":{"home/a|1791540000|10":"2026-10-09T09:50:00Z"}}"#
        );
        let state: State = serde_json::from_str(file).unwrap();
        assert_eq!(serde_json::to_string(&state).unwrap(), file);

        let old = r#"{"upcoming":[{"id":"home/a","title":"Dentist","start":"2026-10-09T18:00:00+08:00","end":"2026-10-09T11:00:00Z","calendar":"Home"}]}"#;
        let state: State = serde_json::from_str(old).unwrap();
        assert_eq!(state.upcoming[0].start, at(10, 0));
        assert_eq!(
            serde_json::to_string(&state).unwrap(),
            concat!(
                r#"{"fetched_at":null,"upcoming":[{"id":"home/a","title":"Dentist","start":"2026-10-09T10:00:00Z","#,
                r#""end":"2026-10-09T11:00:00Z","all_day":false,"calendar":"Home"}],"sent":{}}"#
            )
        );
    }
}
