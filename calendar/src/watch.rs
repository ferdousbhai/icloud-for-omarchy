//! `icloud calendar watch`: one JSON object a line for each timed event as it reaches a lead time (ten minutes
//! before it starts, unless told otherwise), for a program that wants to know what is coming up as it comes up (an
//! agent's inbox) rather than ask. It needs no timer: it stays running.
//!
//! It keeps the next day's events in memory and sleeps until the next lead is reached, to the second. The events
//! are read again when iCloud's push says the calendar changed, and besides every 15 minutes (every `--interval`
//! while there is no push: `icloud_app::push`). It writes nothing, on this computer or to iCloud. All-day events
//! are not said.
//! (From Cloud Calendar v0.5.0 `crates/cloud-calendar-api/src/watch.rs`, with the `Upcoming`, `upcoming` and `body`
//! it used of `notify.rs`.)

use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};
use serde::Serialize;

use crate::error::{Error, Result};
use crate::types::{Event, Range, Time};
pub use icloud_app::push::Wake;

/// How far ahead events are read, at least: a day.
const LOOKAHEAD: SignedDuration = SignedDuration::from_hours(24);
/// As far back as `--since` reaches: nothing older is still coming up.
const REACH: SignedDuration = SignedDuration::from_hours(24);
/// The longest lead, in minutes: a week.
pub const LONGEST_LEAD: u32 = 10_080;
/// The lead when none is given, in minutes.
pub const DEFAULT_LEAD: u32 = 10;

/// A timed event that is coming up.
#[derive(Debug, Clone, PartialEq)]
pub struct Upcoming {
    pub id: String,
    pub title: String,
    pub start: Timestamp,
    pub end: Timestamp,
    pub location: Option<String>,
    pub calendar: String,
}

/// The timed events among `events`.
pub fn upcoming(events: &[Event]) -> Vec<Upcoming> {
    events
        .iter()
        .filter_map(|e| match (e.start, e.end) {
            (Time::At(start), Time::At(end)) => Some(Upcoming {
                id: e.id.clone(),
                title: e.title.clone(),
                start,
                end,
                location: e.location.clone(),
                calendar: e.calendar.clone(),
            }),
            _ => None,
        })
        .collect()
}

/// What is said of an event after its title: "in 10 min · 14:00–15:00 · Room 2 · Work", its clock times local.
pub fn body(e: &Upcoming, now: Timestamp) -> String {
    let secs = e.start.duration_since(now).as_secs();
    let mins = secs.max(0).div_euclid(60) + i64::from(secs % 60 > 0);
    let when = if mins <= 1 {
        "starting now".to_string()
    } else {
        format!("in {mins} min")
    };
    let local = TimeZone::system();
    let (s, t) = (e.start.to_zoned_datetime(local.clone()), e.end.to_zoned_datetime(local));
    let mut parts = vec![when, format!("{}–{}", s.strftime("%H:%M"), t.strftime("%H:%M"))];
    if let Some(l) = &e.location {
        parts.push(l.clone());
    }
    if !e.calendar.is_empty() {
        parts.push(e.calendar.clone());
    }
    parts.join(" · ")
}

/// One line: an event that starts in `minutes_before` minutes. `source`, `id`, `at`, `from` and
/// `text` are the fields every app's `watch` gives (`at` in Unix milliseconds); the rest is the
/// calendar's own.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Line {
    pub source: &'static str,
    /// The event, its start and the lead: one line is one id, so a reader can drop a repeat.
    pub id: String,
    /// When the lead was reached.
    pub at: i64,
    /// The calendar the event is in.
    pub from: String,
    pub title: String,
    /// The title and what `body` says: "Dentist · in 10 min · 14:00–15:00 · Main St · Work".
    pub text: String,
    /// The event's ID, as `event show` and `open` take it.
    pub event: String,
    #[serde(with = "crate::time::stamp")]
    pub start: Timestamp,
    #[serde(with = "crate::time::stamp")]
    pub end: Timestamp,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
    pub minutes_before: u32,
}

/// One deleted or cancelled upcoming calendar event line.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Deleted {
    pub source: &'static str,
    pub change: &'static str,
    pub id: String,
    /// The event's ID, matching [`Line::event`].
    pub event: String,
    pub at: i64,
}

/// One JSON line emitted by [`follow`]: an upcoming lead alert or a deleted upcoming event.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(untagged)]
pub enum WatchLine {
    Lead(Line),
    Deleted(Deleted),
}

/// Upcoming events previously in `prev` (still in the future at `now`) whose ID disappeared from `curr`.
pub fn removed(prev: &[Upcoming], curr: &[Upcoming], now: Timestamp) -> Vec<Deleted> {
    let present: std::collections::HashSet<&str> = curr.iter().map(|u| u.id.as_str()).collect();
    let mut seen = std::collections::HashSet::new();
    let at = now.as_millisecond();
    let mut out: Vec<Deleted> = prev
        .iter()
        .filter(|u| u.start > now && !present.contains(u.id.as_str()) && seen.insert(u.id.as_str()))
        .map(|u| Deleted {
            source: "calendar",
            change: "deleted",
            id: u.id.clone(),
            event: u.id.clone(),
            at,
        })
        .collect();
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

/// The lines for every lead reached after `after` and no later than `until`, oldest first. A watch asks up to now:
/// it sleeps until the next lead ([`next_lead`]), so each is said as it is reached. An event that has started at
/// `now` is not said, however late the reader is: it is no longer coming up; but a lead of 0, reached as the event
/// starts, is said in the minute that follows ("starting now").
pub fn lines(upcoming: &[Upcoming], leads: &[u32], after: Timestamp, now: Timestamp, until: Timestamp) -> Vec<Line> {
    let mut out = Vec::new();
    for e in upcoming.iter().filter(|e| e.start + SignedDuration::from_mins(1) > now) {
        for minutes in leads {
            let reached = e.start - SignedDuration::from_mins(i64::from(*minutes));
            let coming = e.start > now || *minutes == 0;
            if coming && reached > after && reached <= until {
                out.push(Line {
                    source: "calendar",
                    id: format!("{}|{}|{minutes}", e.id, e.start.as_second()),
                    at: reached.as_millisecond(),
                    from: e.calendar.clone(),
                    title: e.title.clone(),
                    text: format!("{} · {}", e.title, body(e, now)),
                    event: e.id.clone(),
                    start: e.start,
                    end: e.end,
                    location: e.location.clone(),
                    minutes_before: *minutes,
                });
            }
        }
    }
    out.sort_by(|a, b| (a.at, &a.id).cmp(&(b.at, &b.id)));
    out
}

/// The next time a lead is reached after `now`, among the events that have not started.
pub fn next_lead(upcoming: &[Upcoming], leads: &[u32], now: Timestamp) -> Option<Timestamp> {
    upcoming
        .iter()
        .filter(|e| e.start > now)
        .flat_map(|e| {
            leads
                .iter()
                .map(move |m| e.start - SignedDuration::from_mins(i64::from(*m)))
        })
        .filter(|reached| *reached > now)
        .min()
}

/// How far ahead `read` is asked for events: a day, or past the longest lead by more than the longest wait between
/// two reads.
fn lookahead(leads: &[u32]) -> SignedDuration {
    let longest = leads.iter().copied().max().unwrap_or(0).min(LONGEST_LEAD);
    LOOKAHEAD.max(SignedDuration::from_mins(i64::from(longest)) + SignedDuration::from_hours(2))
}

/// Follow the calendar until `say` returns false (its reader is gone) or `max_polls` wakes have been taken: say each
/// lead as it is reached. The first look starts from `since`, no further back than a day, or from now.
///
/// `wait` sleeps until the time it is handed (the next lead), or until it has reason to wake sooner, and says why
/// it woke: on [`Wake::Changed`] and [`Wake::Look`] the events are read again, on [`Wake::Due`] they are not.
/// `now` is the clock. `read` gives the events of a window. Its first failure ends the watch with that error; a
/// later one keeps what is in memory, is handed to `trouble` (once for a run of failures) and is tried again at the
/// next wake.
#[allow(clippy::too_many_arguments)]
pub fn follow(
    mut read: impl FnMut(&Range) -> Result<Vec<Event>>,
    leads: &[u32],
    since: Option<Timestamp>,
    max_polls: Option<u64>,
    mut wait: impl FnMut(Option<Timestamp>) -> Wake,
    mut now: impl FnMut() -> Timestamp,
    mut say: impl FnMut(&WatchLine) -> bool,
    mut trouble: impl FnMut(&Error),
) -> Result<()> {
    let mut cached: Vec<Upcoming> = Vec::new();
    let (mut ever_read, mut failing, mut stale) = (false, false, true);
    let started = now();
    let mut after = since.map_or(started, |since| since.clamp(started - REACH, started));
    let mut polls = 0u64;
    loop {
        let t = now();
        if stale || failing {
            let soon = Range {
                start: t - SignedDuration::from_mins(1),
                end: t + lookahead(leads),
            };
            match read(&soon) {
                Ok(events) => {
                    let next_cached = upcoming(&events);
                    if ever_read {
                        for gone in removed(&cached, &next_cached, t) {
                            if !say(&WatchLine::Deleted(gone)) {
                                return Ok(());
                            }
                        }
                    }
                    cached = next_cached;
                    (ever_read, failing) = (true, false);
                }
                Err(e) if !ever_read => return Err(e),
                // What was read before is kept; the next wake reads again.
                Err(e) => {
                    if !failing {
                        trouble(&e);
                    }
                    failing = true;
                }
            }
        }
        for line in lines(&cached, leads, after, t, t) {
            if !say(&WatchLine::Lead(line)) {
                return Ok(());
            }
        }
        after = t;
        cached.retain(|u| u.start + SignedDuration::from_mins(1) > t);
        polls += 1;
        if max_polls.is_some_and(|max| polls >= max) {
            return Ok(());
        }
        stale = wait(next_lead(&cached, leads, t)) != Wake::Due;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time::utc;

    fn ev(id: &str, h: i8, m: i8) -> Upcoming {
        let start = utc(2026, 10, 9, h, m);
        Upcoming {
            id: id.into(),
            title: "Dentist".into(),
            start,
            end: start + SignedDuration::from_hours(1),
            location: Some("Main St".into()),
            calendar: "Work".into(),
        }
    }

    fn at(h: i8, m: i8) -> Timestamp {
        utc(2026, 10, 9, h, m)
    }

    #[test]
    fn a_lead_is_said_once_as_it_is_reached() {
        let list = vec![ev("work/a", 14, 0), ev("work/b", 15, 0)];
        // Not yet reached.
        assert!(lines(&list, &[10], at(13, 48), at(13, 49), at(13, 49)).is_empty());
        let said = lines(&list, &[10], at(13, 49), at(13, 50), at(13, 50));
        assert_eq!(said.len(), 1);
        let line = &said[0];
        assert_eq!(
            (
                line.source,
                line.id.as_str(),
                line.at,
                line.from.as_str(),
                line.minutes_before
            ),
            (
                "calendar",
                format!("work/a|{}|10", at(14, 0).as_second()).as_str(),
                at(13, 50).as_millisecond(),
                "Work",
                10
            )
        );
        assert!(
            line.text.starts_with("Dentist · in 10 min · ") && line.text.ends_with(" · Main St · Work"),
            "{}",
            line.text
        );
        // The next look starts after this one: nothing twice.
        assert!(lines(&list, &[10], at(13, 50), at(13, 51), at(13, 51)).is_empty());
    }

    #[test]
    fn a_late_reader_is_told_what_is_still_coming_up_and_nothing_that_started() {
        let list = vec![ev("work/a", 14, 0), ev("work/b", 15, 0)];
        // Away since 13:00, back at 14:52: a's leads were reached and a has started; b's 30 was reached, its 5 not yet.
        let said = lines(&list, &[30, 5], at(13, 0), at(14, 52), at(14, 52));
        let which: Vec<(&str, u32)> = said.iter().map(|l| (l.event.as_str(), l.minutes_before)).collect();
        assert_eq!(which, vec![("work/b", 30)]);
        // Two leads reached in one look: both said, in the order they were reached.
        let both = lines(&list, &[30, 5], at(13, 0), at(13, 56), at(13, 56));
        let which: Vec<u32> = both.iter().map(|l| l.minutes_before).collect();
        assert_eq!(which, vec![30, 5]);
    }

    #[test]
    fn a_lead_of_nothing_is_said_as_the_event_starts_and_not_later() {
        let list = vec![ev("work/a", 14, 0)];
        let at_start = lines(&list, &[0], at(13, 59), at(14, 0), at(14, 0));
        assert_eq!(at_start.len(), 1);
        assert!(
            at_start[0].text.starts_with("Dentist · starting now"),
            "{}",
            at_start[0].text
        );
        assert!(lines(&list, &[0], at(13, 0), at(14, 2), at(14, 2)).is_empty());
    }

    #[test]
    fn each_lead_is_said_at_the_moment_it_is_reached_and_a_push_reads_the_events_again() {
        use std::cell::{Cell, RefCell};
        // A fake clock that `wait` moves to the time it is handed: a watch that sleeps until each lead.
        let clock = Cell::new(at(13, 0));
        let events = RefCell::new(vec![event("Standup", at(14, 0))]);
        let (reads, said, waits) = (Cell::new(0), RefCell::new(Vec::new()), RefCell::new(Vec::new()));
        let wakes = Cell::new(0);
        follow(
            |_| {
                reads.set(reads.get() + 1);
                Ok(events.borrow().clone())
            },
            &[30, 10],
            None,
            Some(5),
            |next| {
                waits.borrow_mut().push(next);
                wakes.set(wakes.get() + 1);
                match wakes.get() {
                    // At 13:20 a push: the calendar changed (a second event at 14:15).
                    1 => {
                        clock.set(at(13, 20));
                        events.borrow_mut().push(event("Review", at(14, 15)));
                        Wake::Changed
                    }
                    _ => {
                        clock.set(next.expect("a lead to wait for"));
                        Wake::Due
                    }
                }
            },
            || clock.get(),
            |item| {
                if let WatchLine::Lead(line) = item {
                    said.borrow_mut()
                        .push((line.title.clone(), line.minutes_before, line.at, clock.get()));
                }
                true
            },
            |_| panic!("no read failed"),
        )
        .unwrap();
        let said = said.into_inner();
        // Each line said at the moment its lead was reached, and its `at` that moment.
        for (_, _, at_ms, when) in &said {
            assert_eq!(*at_ms, when.as_millisecond());
        }
        let which: Vec<(&str, u32)> = said.iter().map(|(t, m, _, _)| (t.as_str(), *m)).collect();
        assert_eq!(which, [("Standup", 30), ("Review", 30), ("Standup", 10)]);
        assert_eq!(said[0].3, at(13, 30));
        // Read at the start and after the push, not at the leads.
        assert_eq!(reads.get(), 2);
        assert_eq!(waits.borrow()[0], Some(at(13, 30)));
    }

    #[test]
    fn a_line_is_one_json_object_with_the_fields_every_watch_gives() {
        let line = &lines(&[ev("work/a", 14, 0)], &[10], at(13, 49), at(13, 50), at(13, 50))[0];
        let v = serde_json::to_value(line).unwrap();
        for field in [
            "source",
            "id",
            "at",
            "from",
            "text",
            "title",
            "event",
            "start",
            "end",
            "minutes_before",
        ] {
            assert!(!v[field].is_null(), "{field} in {v}");
        }
        assert_eq!(v["start"], "2026-10-09T14:00:00Z");
        assert!(!serde_json::to_string(line).unwrap().contains('\n'));
    }

    fn event(title: &str, start: Timestamp) -> Event {
        Event {
            id: format!("work/{title}"),
            calendar_id: "work".into(),
            calendar: "Work".into(),
            color: None,
            title: title.into(),
            start: Time::At(start),
            end: Time::At(start + SignedDuration::from_hours(1)),
            all_day: false,
            location: None,
            notes: None,
            recurring: false,
        }
    }

    #[test]
    fn the_first_read_that_fails_ends_the_watch_and_all_day_events_are_not_said() {
        let none = follow(
            |_| Err(Error::Other("no".into())),
            &[10],
            None,
            Some(3),
            |_| Wake::Look,
            Timestamp::now,
            |_| true,
            |_| panic!("the first failure is the watch's own"),
        );
        assert!(matches!(none, Err(Error::Other(_))));

        // Starting in five minutes, its ten-minute lead was reached five minutes ago: said to a reader that was
        // away for an hour, and not to one that starts now.
        let soon = Timestamp::now() + SignedDuration::from_mins(5);
        let soon_day = soon.to_zoned_datetime(TimeZone::UTC).date();
        let mut all_day = event("All day", soon);
        (all_day.start, all_day.end, all_day.all_day) =
            (Time::Date(soon_day), Time::Date(soon_day.tomorrow().unwrap()), true);
        let hour_ago = Timestamp::now() - SignedDuration::from_hours(1);
        for (since, expected) in [(Some(hour_ago), vec!["work/Soon".to_string()]), (None, vec![])] {
            let (mut reads, mut said) = (0, Vec::new());
            follow(
                |range| {
                    reads += 1;
                    assert!(range.end.duration_since(range.start) >= LOOKAHEAD);
                    Ok(vec![event("Soon", soon), all_day.clone()])
                },
                &[10],
                since,
                Some(2),
                |_| Wake::Due,
                Timestamp::now,
                |item| {
                    if let WatchLine::Lead(line) = item {
                        said.push(line.event.clone());
                    }
                    true
                },
                |_| panic!("no read failed"),
            )
            .unwrap();
            assert_eq!(reads, 1, "what was read is kept until a push or a look");
            assert_eq!(said, expected, "said once, however many looks");
        }
        // A lead longer than a day is read far enough ahead for.
        assert!(lookahead(&[10]) == LOOKAHEAD && lookahead(&[2880]) > SignedDuration::from_hours(49));
    }

    #[test]
    fn follow_emits_deleted_when_an_upcoming_event_disappears_on_push() {
        use std::cell::{Cell, RefCell};
        let clock = Cell::new(at(13, 0));
        let events = RefCell::new(vec![event("Standup", at(14, 0)), event("Lunch", at(15, 0))]);
        let said = RefCell::new(Vec::new());
        let wakes = Cell::new(0);
        follow(
            |_| Ok(events.borrow().clone()),
            &[10],
            None,
            Some(2),
            |_| {
                wakes.set(wakes.get() + 1);
                clock.set(at(13, 15));
                events.borrow_mut().retain(|e| e.title != "Standup");
                Wake::Changed
            },
            || clock.get(),
            |line| {
                said.borrow_mut().push(line.clone());
                true
            },
            |_| panic!("no read failed"),
        )
        .unwrap();
        let said = said.into_inner();
        assert_eq!(
            said,
            vec![WatchLine::Deleted(Deleted {
                source: "calendar",
                change: "deleted",
                id: "work/Standup".into(),
                event: "work/Standup".into(),
                at: at(13, 15).as_millisecond(),
            })]
        );
        let v = serde_json::to_value(&said[0]).unwrap();
        assert_eq!(v["change"], "deleted");
        assert_eq!(v["event"], "work/Standup");
    }
}
