//! Calendars and events as the commands hand them out.
//! (From Cloud Calendar v0.5.0 `crates/cloud-calendar-api/src/types.rs`; `soonest_first` from its `unified.rs`,
//! `moved_span` and `changed_span` from its `provider.rs`.)
//!
//! Times: a timed event starts and ends at instants (`Time::At`, UTC inside, shown in local time);
//! an all-day event spans dates (`Time::Date`) with an exclusive end, as iCalendar has it: a
//! one-day event on the 9th runs from the 9th to the 10th.

use jiff::tz::TimeZone;
use jiff::{Span, Timestamp, ToSpan, civil};
use serde::{Serialize, Serializer};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Time {
    At(Timestamp),
    Date(civil::Date),
}

impl Time {
    /// The instant it stands for: a date is its local midnight.
    pub fn instant(&self) -> Timestamp {
        match self {
            Time::At(t) => *t,
            Time::Date(d) => local_midnight(*d),
        }
    }

    /// The local calendar date it falls on.
    pub fn local_date(&self) -> civil::Date {
        match self {
            Time::At(t) => t.to_zoned_datetime(TimeZone::system()).date(),
            Time::Date(d) => *d,
        }
    }

    pub fn is_date(&self) -> bool {
        matches!(self, Time::Date(_))
    }
}

/// A date's first instant in the local time zone (the earliest one, across a DST change; the
/// post-gap local instant if midnight itself falls in a DST spring-forward gap). The last instant
/// there is for one past it (the last day of the year 9999).
pub fn local_midnight(d: civil::Date) -> Timestamp {
    let tz = TimeZone::system();
    let midnight = d.to_datetime(civil::Time::midnight());
    tz.to_ambiguous_timestamp(midnight)
        .compatible()
        .unwrap_or_else(|_| TimeZone::UTC.to_timestamp(midnight).unwrap_or(Timestamp::MAX))
}

impl std::fmt::Display for Time {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Time::At(t) => write!(
                f,
                "{}",
                t.to_zoned_datetime(TimeZone::system()).strftime("%Y-%m-%dT%H:%M:%S%:z")
            ),
            Time::Date(d) => write!(f, "{}", d.strftime("%Y-%m-%d")),
        }
    }
}

impl Serialize for Time {
    fn serialize<S: Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_string())
    }
}

/// A window of time to read events in, `[start, end)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Range {
    pub start: Timestamp,
    pub end: Timestamp,
}

impl Range {
    /// Local days `from` through `from + days - 1`, or an error past the dates a calendar holds.
    pub fn days(from: civil::Date, days: u32) -> crate::Result<Self> {
        let to = Span::new()
            .try_days(days.max(1))
            .and_then(|span| from.checked_add(span))
            .map_err(|_| crate::Error::usage(format!("{days} days from {from} is out of range")))?;
        Ok(Self {
            start: local_midnight(from),
            end: local_midnight(to),
        })
    }

    /// One local day, for sorting events into the days of a window already read. It can't fail:
    /// on the last date there is, the day ends where it starts.
    pub fn day(d: civil::Date) -> Self {
        let next = d.tomorrow().unwrap_or(civil::Date::MAX);
        Self {
            start: local_midnight(d),
            end: local_midnight(next),
        }
    }

    /// Whether an event from `start` to `end` overlaps the window.
    pub fn overlaps(&self, start: &Time, end: &Time) -> bool {
        let (s, e) = (start.instant(), end.instant());
        s < self.end && (e > self.start || (e == s && s >= self.start))
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Calendar {
    /// Its `pGuid`.
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// You can add events to it.
    pub writable: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Event {
    /// `<pGuid>/<guid>`; an occurrence of a repeating event ends in `~<when it starts>`.
    pub id: String,
    pub calendar_id: String,
    pub calendar: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    pub title: String,
    pub start: Time,
    pub end: Time,
    pub all_day: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    /// One occurrence of a repeating event, which is only read here.
    pub recurring: bool,
}

impl Event {
    /// Start order, all-day events first on their day.
    pub fn sort_key(&self) -> (Timestamp, bool, String) {
        (self.start.instant(), !self.all_day, self.title.to_lowercase())
    }

    /// Whether each of `words` is somewhere in the title, the location or the notes, whatever the case of either.
    /// No words match every event.
    pub fn has_words<S: AsRef<str>>(&self, words: &[S]) -> bool {
        if words.is_empty() {
            return true;
        }
        // Fast path: when all event fields fit in a stack buffer and are ASCII,
        // lowercase once on the stack (zero heap alloc) and use std's SIMD `str::contains`.
        let loc = self.location.as_deref().unwrap_or("");
        let notes = self.notes.as_deref().unwrap_or("");
        let total = self.title.len() + loc.len() + notes.len() + 2;
        if total <= 512
            && self.title.is_ascii()
            && loc.is_ascii()
            && notes.is_ascii()
            && words.iter().all(|w| w.as_ref().is_ascii())
        {
            let mut buf = [0u8; 512];
            let mut n = 0usize;
            for (i, part) in [
                Some(self.title.as_str()),
                self.location.as_deref(),
                self.notes.as_deref(),
            ]
            .into_iter()
            .flatten()
            .enumerate()
            {
                if i > 0 {
                    buf[n] = b'\n';
                    n += 1;
                }
                let bytes = part.as_bytes();
                buf[n..n + bytes.len()].copy_from_slice(bytes);
                n += bytes.len();
            }
            buf[..n].make_ascii_lowercase();
            let hay = std::str::from_utf8(&buf[..n]).expect("ascii");
            let mut wbuf = [0u8; 64];
            return words.iter().all(|word| {
                let w = word.as_ref();
                if w.len() <= wbuf.len() {
                    let wb = w.as_bytes();
                    let slot = &mut wbuf[..wb.len()];
                    slot.copy_from_slice(wb);
                    slot.make_ascii_lowercase();
                    hay.contains(std::str::from_utf8(slot).expect("ascii"))
                } else {
                    hay.contains(&w.to_ascii_lowercase())
                }
            });
        }
        let text = [Some(&self.title), self.location.as_ref(), self.notes.as_ref()]
            .into_iter()
            .flatten()
            .map(|part| part.to_lowercase())
            .collect::<Vec<_>>()
            .join("\n");
        words.iter().all(|word| text.contains(&word.as_ref().to_lowercase()))
    }
}

/// Someone an event was sent to, and what they answered.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Attendee {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    /// `accepted`, `declined`, `tentative` or `pending` (no answer yet); else iCloud's own word, lower-case.
    pub answer: String,
    /// The one who sent the invitation.
    pub organizer: bool,
}

/// An answer to an invitation in the words iCloud's are mapped to (see `Attendee::answer`).
pub fn answer(raw: &str) -> String {
    let word = raw.trim().to_lowercase().replace(['-', '_'], "");
    match word.as_str() {
        "" | "needsaction" | "pending" | "invited" | "unanswered" | "unknown" => "pending".into(),
        "maybe" | "tentative" => "tentative".into(),
        "yes" | "accepted" => "accepted".into(),
        "no" | "declined" => "declined".into(),
        _ => raw.trim().to_lowercase(),
    }
}

/// A reminder set on an event.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Alarm {
    /// Minutes before the event starts (negative: after it has).
    pub minutes_before: i64,
    /// How it reaches you, in iCloud's own word for it (`message`), where it says.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub how: Option<String>,
}

/// One event in full: what a listing says of it, and what only a read of the event itself does.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct EventDetail {
    #[serde(flatten)]
    pub event: Event,
    /// How it repeats, in iCloud's own words (`Repeats every 2 weeks`), or else as an iCalendar rule
    /// (`FREQ=WEEKLY;INTERVAL=2`). None for an event that doesn't repeat, and for a repeating one whose rule wasn't
    /// given.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repeat: Option<String>,
    pub attendees: Vec<Attendee>,
    pub alarms: Vec<Alarm>,
    /// The address kept on the event (its URL field).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
}

/// A new event. Dates for both ends make it all-day.
#[derive(Debug, Clone, PartialEq)]
pub struct NewEvent {
    pub calendar_id: String,
    pub title: String,
    pub start: Time,
    pub end: Time,
    pub location: Option<String>,
    pub notes: Option<String>,
}

/// A change to an event: only what is `Some` changes; an empty location or notes clears it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct EventChange {
    pub title: Option<String>,
    pub start: Option<Time>,
    pub end: Option<Time>,
    pub location: Option<String>,
    pub notes: Option<String>,
}

impl EventChange {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    pub fn moves(&self) -> bool {
        self.start.is_some() || self.end.is_some()
    }
}

/// Checks an event's ends: both dates or both instants, and the end after the start.
pub fn check_span(start: &Time, end: &Time) -> crate::Result<()> {
    if start.is_date() != end.is_date() {
        return Err(crate::Error::usage(
            "an event's start and end must both be dates (all-day) or both be times",
        ));
    }
    if end <= start {
        return Err(crate::Error::usage(format!(
            "the end ({end}) must come after the start ({start})"
        )));
    }
    Ok(())
}

/// An event's span moved to start at `start`, its length kept: an occurrence's own times from its series'. A start
/// of the other kind (a date for a timed event) moves nothing.
pub fn moved_span(span: (Time, Time), start: Time) -> (Time, Time) {
    match (span.0, span.1, start) {
        (Time::At(a), Time::At(b), Time::At(n)) => match n.checked_add(b.duration_since(a)) {
            Ok(end) => (Time::At(n), Time::At(end)),
            Err(_) => span,
        },
        (Time::Date(a), Time::Date(b), Time::Date(n)) => match n.checked_add((b - a).get_days().days()) {
            Ok(end) => (Time::Date(n), Time::Date(end)),
            Err(_) => span,
        },
        _ => span,
    }
}

/// Checks a change's new ends against the event's current ones.
pub fn changed_span(change: &EventChange, start: Time, end: Time) -> crate::Result<(Time, Time)> {
    let (s, e) = (change.start.unwrap_or(start), change.end.unwrap_or(end));
    // A new start alone keeps the event's length.
    let e = if change.start.is_some() && change.end.is_none() && s.is_date() == start.is_date() {
        let out = || crate::Error::usage("the new end is out of range");
        match (start, end, s) {
            (Time::At(a), Time::At(b), Time::At(n)) => Time::At(n.checked_add(b.duration_since(a)).map_err(|_| out())?),
            (Time::Date(a), Time::Date(b), Time::Date(n)) => {
                Time::Date(n.checked_add((b - a).get_days().days()).map_err(|_| out())?)
            }
            _ => e,
        }
    } else {
        e
    };
    check_span(&s, &e)?;
    Ok((s, e))
}

/// What is not over at `now` in start order, then what is, the latest first: the order of a search's results.
pub fn soonest_first(events: &mut [Event], now: Timestamp) {
    events.sort_by_cached_key(|e| {
        let ahead = e.end.instant() > now;
        let (start, timed, title) = e.sort_key();
        let at = start.as_millisecond();
        (!ahead, if ahead { at } else { -at }, timed, title)
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(title: &str, day: u32, location: Option<&str>, notes: Option<&str>) -> Event {
        let at = |h| Time::At(crate::time::utc(2026, 10, day as i8, h, 0));
        Event {
            id: format!("home/{title}"),
            calendar_id: "home".into(),
            calendar: "Home".into(),
            color: None,
            title: title.into(),
            start: at(9),
            end: at(10),
            all_day: false,
            location: location.map(Into::into),
            notes: notes.map(Into::into),
            recurring: false,
        }
    }

    #[test]
    fn a_search_shows_what_is_ahead_soonest_first_and_then_the_past_latest_first() {
        let mut events = vec![
            event("long ago", 1, None, None),
            event("next week", 20, None, None),
            event("yesterday", 13, None, None),
            event("under way", 14, None, None),
            event("tomorrow", 15, None, None),
        ];
        soonest_first(&mut events, crate::time::utc(2026, 10, 14, 9, 30));
        let order: Vec<&str> = events.iter().map(|e| e.title.as_str()).collect();
        assert_eq!(order, ["under way", "tomorrow", "next week", "yesterday", "long ago"]);
    }

    #[test]
    fn every_word_must_be_in_the_title_the_location_or_the_notes() {
        let dentist = event("Dentist", 14, Some("12 Harbour St"), Some("Bring the CARD"));
        assert!(dentist.has_words(&["dentist"]));
        assert!(dentist.has_words(&["DENT", "harbour", "card"]));
        assert!(!dentist.has_words(&["dentist", "lisbon"]));
        // Not its calendar or its ID.
        assert!(!dentist.has_words(&["home"]));
        assert!(dentist.has_words::<&str>(&[]));
        assert!(event("Café Réunion", 14, None, None).has_words(&["café", "RÉUNION"]));
    }

    #[test]
    fn a_new_start_keeps_the_length_and_an_occurrence_keeps_its_series_length() {
        let at = |h| Time::At(crate::time::utc(2026, 10, 9, h, 0));
        let change = EventChange {
            start: Some(at(14)),
            ..Default::default()
        };
        assert_eq!(changed_span(&change, at(9), at(10)).unwrap(), (at(14), at(15)));
        let bad = EventChange {
            end: Some(at(8)),
            ..Default::default()
        };
        assert!(changed_span(&bad, at(9), at(10)).is_err());
        // A series' span, moved to the occurrence: the length stays, and a start of the other kind moves nothing.
        let hour = |h| Time::At(crate::time::utc(2026, 10, 2, h, 0));
        let day = Time::Date(civil::date(2026, 10, 9));
        assert_eq!(moved_span((hour(9), hour(10)), at(9)), (at(9), at(10)));
        assert_eq!(moved_span((hour(9), hour(10)), day), (hour(9), hour(10)));
    }
}
