//! How calendars and events are named: a calendar by its `pGuid`, an event by `<pGuid>/<guid>`. Listings expand a
//! repeating event into its occurrences, and an occurrence's ID ends in `~<when it starts>` (`~20261009` for an
//! all-day one, `~20261009T090000Z` for a timed one), so each has an ID of its own and is known for an occurrence.
//! (From Cloud Calendar v0.5.0 `crates/cloud-calendar-api/src/provider.rs`.)

use crate::types::Time;

/// The longest an event's ID may be to be taken as one.
const LONGEST_ID: usize = 1024;

/// `(base, occurrence start)` from an ID that may end in `~<start>`.
pub fn split_occurrence(id: &str) -> (&str, Option<&str>) {
    match id.rsplit_once('~') {
        Some((base, day))
            if !base.is_empty()
                && (day.len() == 8 || day.len() == 16)
                && day.chars().all(|c| c.is_ascii_alphanumeric()) =>
        {
            (base, Some(day))
        }
        _ => (id, None),
    }
}

/// When the occurrence named by a `~<start>` suffix starts: what `occurrence_suffix` wrote, read back.
pub fn occurrence_start(day: &str) -> Option<Time> {
    if day.len() == 8 {
        return chrono::NaiveDate::parse_from_str(day, "%Y%m%d").ok().map(Time::Date);
    }
    chrono::NaiveDateTime::parse_from_str(day, "%Y%m%dT%H%M%SZ")
        .ok()
        .map(|t| Time::At(t.and_utc()))
}

/// The `~<start>` suffix for an occurrence starting at `start`.
pub fn occurrence_suffix(start: &Time) -> String {
    match start {
        Time::At(t) => format!("~{}", t.format("%Y%m%dT%H%M%SZ")),
        Time::Date(d) => format!("~{}", d.format("%Y%m%d")),
    }
}

/// Whether a guid can be a segment of a path: not blank, and not `.` or `..`, which name the path's own folders
/// however written.
fn segment(guid: &str) -> bool {
    !guid.trim().is_empty() && guid != "." && guid != ".."
}

/// `(pGuid, guid, the occurrence's start)` of an event's ID, or `None` for what is not written as one: no control
/// character in it, `LONGEST_ID` bytes at most, nothing an option begins with, and a calendar's guid and an
/// event's on either side of the first `/`. Nothing is read: an event deleted since still has an ID written so.
pub fn event_parts(id: &str) -> Option<(&str, &str, Option<&str>)> {
    if id.len() > LONGEST_ID || id.starts_with('-') || id.chars().any(char::is_control) {
        return None;
    }
    let (base, occurrence) = split_occurrence(id);
    base.split_once('/')
        .filter(|(p, g)| segment(p) && segment(g))
        .map(|(p, g)| (p, g, occurrence))
}

/// Whether `id` is written as an event's ID is (not a calendar's): what `icloud-calendar open <id>` takes.
pub fn is_event_id(id: &str) -> bool {
    event_parts(id).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{NaiveDate, TimeZone, Utc};

    #[test]
    fn occurrence_ids() {
        assert_eq!(split_occurrence("123~20261009"), ("123", Some("20261009")));
        assert_eq!(
            split_occurrence("home/a.ics~20261009T090000Z"),
            ("home/a.ics", Some("20261009T090000Z"))
        );
        assert_eq!(split_occurrence("home/ev1"), ("home/ev1", None));
        assert_eq!(split_occurrence("home/~user/a.ics"), ("home/~user/a.ics", None));
        let t = Time::At(Utc.with_ymd_and_hms(2026, 10, 9, 9, 0, 0).unwrap());
        assert_eq!(occurrence_suffix(&t), "~20261009T090000Z");
        assert_eq!(
            occurrence_suffix(&Time::Date(NaiveDate::from_ymd_opt(2026, 10, 9).unwrap())),
            "~20261009"
        );
    }

    #[test]
    fn an_occurrence_suffix_reads_back_as_its_start() {
        let at = Time::At(Utc.with_ymd_and_hms(2026, 10, 9, 9, 0, 0).unwrap());
        let day = Time::Date(NaiveDate::from_ymd_opt(2026, 10, 9).unwrap());
        for start in [at, day] {
            assert_eq!(occurrence_start(&occurrence_suffix(&start)[1..]), Some(start));
        }
        assert_eq!(occurrence_start("2026100"), None);
        assert_eq!(occurrence_start("20261009T0900"), None);
    }

    /// What `icloud-calendar open <id>` takes for an event's ID, before anything is asked of iCloud.
    #[test]
    fn event_ids_are_told_from_what_is_not_one() {
        for id in [
            "home/dentist",
            "work/1F2E3D4C-0000-4000-8000-000000000000__20261013T080000Z~20261013T080000Z",
            "home/a?b",
            "home/../../other",
            "home/dentist~20261013",
            "ho me/a b c",
        ] {
            assert!(is_event_id(id), "{id}");
        }
        assert_eq!(event_parts("home/../../other").unwrap().1, "../../other");
        assert_eq!(
            event_parts("home/dentist~20261013"),
            Some(("home", "dentist", Some("20261013")))
        );
        let long = format!("home/{}", "a".repeat(LONGEST_ID));
        for id in [
            "",
            "dentist",
            "home",
            "home/",
            "home/ ",
            "/dentist",
            "home/..",
            "home/.",
            "../dentist",
            "./dentist",
            "-home/dentist",
            "--help",
            "home/den\ntist",
            "home/den\u{1b}tist",
            long.as_str(),
        ] {
            assert!(!is_event_id(id), "{id:?}");
        }
    }
}
