//! Due dates. A reminder's `DueDate` is a CloudKit timestamp read one of
//! two ways, as EventKit does:
//!
//! - with a `TimeZone` (an IANA name), it is the moment it is due, in UTC:
//!   09:00 in New York in December is `…T14:00:00Z`, and an iPhone shows
//!   that moment in its own zone;
//! - without one, the time floats: the wall clock is stored as though it
//!   were UTC (09:00 is `…T09:00:00Z`) and shown at 09:00 wherever it is.
//!
//! `AllDay` makes it a date, stored as the date's midnight in the floating
//! encoding.
//!
//! The anchored reading is what a live account holds: reminders made on an
//! iPhone in New York with "in 30 minutes" and an evening time are stored
//! 4 hours (summer) or 5 hours (winter) after the wall clock they show, and
//! ones written as wall clocks show that much earlier on the phone.
//!
//! UNVERIFIED AGAINST APPLE here: that an all-day `DueDate` is the date's
//! midnight in that UTC encoding.

use jiff::civil::{Date, DateTime, Time};
use jiff::tz::TimeZone;
use jiff::{Timestamp, ZonedDateTime};

/// When an all-day reminder notifies, in local time (Reminders' own
/// default for all-day alerts is 09:00).
pub const ALL_DAY_HOUR: i8 = 9;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Due {
    /// `DueDate` as stored, in ms: the moment it is due when `time_zone`
    /// names a zone, else the wall clock read as UTC. (Named `wall_ms` in
    /// the cache, which holds the stored value whichever it is.)
    #[serde(rename = "wall_ms")]
    pub ms: i64,
    pub all_day: bool,
    /// `TimeZone`: the zone it was set in; `None` floats (local).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_zone: Option<String>,
}

impl Due {
    /// A due date as a record holds it. Refuses a time zone this machine's
    /// time zone database does not know and a date out of range, so every
    /// `Due` there is converts without failing.
    pub fn read(ms: i64, all_day: bool, time_zone: Option<String>) -> Result<Due, String> {
        if let Some(name) = &time_zone {
            TimeZone::get(name).map_err(|e| format!("unknown time zone \"{name}\": {e}"))?;
        }
        let wall = Timestamp::from_millisecond(ms)
            .map_err(|e| format!("due date {ms} out of range: {e}"))?
            .to_zoned_datetime(TimeZone::UTC)
            .datetime();
        // Leaves room for any zone's offset at either end of jiff's range.
        if !(1..=9998).contains(&wall.year()) {
            return Err(format!("due date {wall} out of range"));
        }
        Ok(Due { ms, all_day, time_zone })
    }

    /// The zone an anchored timed reminder was set in; `None` when it
    /// floats or is all-day, whose `DueDate` is a wall clock.
    fn anchor(&self) -> Option<TimeZone> {
        let name = self.time_zone.as_ref().filter(|_| !self.all_day)?;
        Some(TimeZone::get(name).expect("checked by Due::read"))
    }

    fn stored(&self) -> Timestamp {
        Timestamp::from_millisecond(self.ms).expect("checked by Due::read")
    }

    /// The wall clock it was set at: in its `TimeZone` when anchored.
    pub fn wall(&self) -> DateTime {
        let zone = self.anchor().unwrap_or(TimeZone::UTC);
        self.stored().to_zoned_datetime(zone).datetime()
    }

    pub fn date(&self) -> Date {
        self.wall().date()
    }

    /// The moment it is due (an all-day one at [`ALL_DAY_HOUR`] local),
    /// which is when it notifies: as stored when anchored, the wall clock
    /// read in `local` when it floats.
    pub fn instant(&self, local: &TimeZone) -> Timestamp {
        if self.anchor().is_some() {
            return self.stored();
        }
        let wall = if self.all_day {
            self.date().at(ALL_DAY_HOUR, 0, 0, 0)
        } else {
            self.wall()
        };
        wall.to_zoned_datetime(local.clone())
            .expect("checked by Due::read")
            .timestamp()
    }

    /// A date, or a date and time in `local` ("2026-10-10 09:00"): how the
    /// command line and the window show it.
    pub fn display(&self, local: &TimeZone) -> String {
        if self.all_day {
            return self.date().to_string();
        }
        let z = self.instant(local).to_zoned_datetime(local.clone());
        format!("{} {}", z.date(), z.time().strftime("%H:%M"))
    }

    /// A timed reminder at `wall` in `zone`: anchored to it, as the moment
    /// that is, when it has an IANA name; floating otherwise. Held to the
    /// same range as [`Due::read`], so whatever is written reads back.
    pub fn at(wall: DateTime, zone: &TimeZone) -> Result<Due, String> {
        match zone.iana_name() {
            Some(name) => {
                let ms = wall
                    .to_zoned_datetime(zone.clone())
                    .map(|z| z.timestamp().as_millisecond())
                    .map_err(|e| format!("due date {wall} out of range: {e}"))?;
                Due::read(ms, false, Some(name.to_owned()))
            }
            None => Due::read(wall_as_utc(wall)?, false, None),
        }
    }

    pub fn on(date: Date) -> Result<Due, String> {
        Due::read(wall_as_utc(date.at(0, 0, 0, 0))?, true, None)
    }
}

fn wall_as_utc(wall: DateTime) -> Result<i64, String> {
    wall.to_zoned_datetime(TimeZone::UTC)
        .map(|z| z.timestamp().as_millisecond())
        .map_err(|e| format!("due date {wall} out of range: {e}"))
}

/// Parses a due date (what follows 📅 in a folder file, or the window's due
/// box): `2026-10-10`, `2026-10-10 17:30` (or `T17:30`),
/// `today`, `tomorrow`, either followed by a time, a bare `17:30` (today),
/// or `+30m`, `+2h`, `+3d` from `now`. A date alone is all-day.
pub fn parse_when(s: &str, now: &ZonedDateTime) -> Result<Due, String> {
    let bad = || {
        format!(
            "wants a due date like 2026-10-10, \"2026-10-10 17:30\", today, \"tomorrow 9:00\", 17:30 or +2h, not \"{s}\""
        )
    };
    let s = s.trim();
    let zone = now.time_zone();
    if let Some(rel) = s.strip_prefix('+') {
        let (num, unit) = rel.split_at(rel.find(|c: char| !c.is_ascii_digit()).ok_or_else(bad)?);
        let n: i64 = num.parse().map_err(|_| bad())?;
        let span = jiff::Span::new();
        let span = match unit {
            "m" | "min" => span.try_minutes(n),
            "h" => span.try_hours(n),
            "d" => span.try_days(n),
            _ => return Err(bad()),
        }
        .map_err(|_| bad())?;
        let at = now.checked_add(span).map_err(|_| bad())?;
        let wall = at.datetime().round(jiff::Unit::Minute).map_err(|_| bad())?;
        return Due::at(wall, zone);
    }
    // "2026-10-10T17:30" is two words.
    let iso = s
        .split_once('T')
        .filter(|(date, _)| date.parse::<Date>().is_ok())
        .map(|(date, time)| format!("{date} {time}"));
    let mut words = iso.as_deref().unwrap_or(s).split_whitespace();
    let first = words.next().ok_or_else(bad)?;
    let (date, time) = match first.to_ascii_lowercase().as_str() {
        "today" => (now.date(), words.next()),
        "tomorrow" => (now.date().tomorrow().map_err(|_| bad())?, words.next()),
        w if w.contains(':') => (now.date(), Some(first)),
        _ => (first.parse::<Date>().map_err(|_| bad())?, words.next()),
    };
    if words.next().is_some() {
        return Err(bad());
    }
    match time {
        None => Due::on(date),
        Some(t) => Due::at(date.to_datetime(parse_time(t).ok_or_else(bad)?), zone),
    }
}

/// `9:00`, `17:30`.
fn parse_time(s: &str) -> Option<Time> {
    let (h, m) = s.split_once(':')?;
    if h.is_empty() || h.len() > 2 || m.len() != 2 {
        return None;
    }
    Time::new(h.parse().ok()?, m.parse().ok()?, 0, 0).ok()
}

/// The machine's zone: `TZ`, else `/etc/localtime`, else UTC, as for every
/// other program (localtime(5): no `/etc/localtime` is UTC; Omarchy leaves
/// it out until a zone is picked).
pub fn local_zone() -> Result<TimeZone, String> {
    let unset = std::env::var_os("TZ").is_none()
        && std::fs::symlink_metadata("/etc/localtime").is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound);
    if unset {
        return Ok(TimeZone::UTC);
    }
    TimeZone::try_system().map_err(|e| format!("cannot tell this machine's time zone (set TZ or /etc/localtime): {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn helsinki() -> TimeZone {
        TimeZone::get("Europe/Helsinki").unwrap()
    }

    fn now() -> ZonedDateTime {
        // Friday 2026-10-09 14:20 in Helsinki (UTC+3).
        "2026-10-09T14:20:00+03:00[Europe/Helsinki]".parse().unwrap()
    }

    #[test]
    fn out_of_range_is_an_error_not_a_panic() {
        for s in [
            "+8000000d",
            "+99999999999999999h",
            "9999-12-31",
            "9999-12-31 23:59",
            "0000-01-01",
        ] {
            assert!(parse_when(s, &now()).is_err(), "{s}");
        }
        assert!(parse_when("9998-12-31", &now()).is_ok());
    }

    #[test]
    fn an_anchored_time_is_stored_as_the_moment_it_is_due() {
        let due = parse_when("2026-10-10 09:00", &now()).unwrap();
        assert_eq!(due.ms, 1_791_612_000_000); // 2026-10-10T06:00:00Z, 09:00 in Helsinki
        assert!(!due.all_day);
        assert_eq!(due.time_zone.as_deref(), Some("Europe/Helsinki"));
        assert_eq!(due.instant(&helsinki()).to_string(), "2026-10-10T06:00:00Z");
        assert_eq!(due.display(&helsinki()), "2026-10-10 09:00");
        assert_eq!(due.wall().to_string(), "2026-10-10T09:00:00");
    }

    #[test]
    fn a_reminder_made_on_an_iphone_reads_at_the_time_it_shows_there() {
        // A live record: made in New York at 13:51 on 2026-07-26 with "in 30
        // minutes" (EDT, UTC-4), its DueDate is 18:21 UTC.
        let due = Due::read(1_785_090_060_000, false, Some("America/New_York".into())).unwrap();
        let new_york = TimeZone::get("America/New_York").unwrap();
        assert_eq!(due.display(&new_york), "2026-07-26 14:21");
        assert_eq!(due.wall().to_string(), "2026-07-26T14:21:00");
        // The same moment, wherever it is shown.
        assert_eq!(due.display(&helsinki()), "2026-07-26 21:21");
        // ...and written back as it was read.
        assert_eq!(Due::at(due.wall(), &new_york), Ok(due));
    }

    #[test]
    fn a_floating_time_is_the_wall_clock_wherever_it_is_shown() {
        let floating = Due {
            ms: 1_791_622_800_000, // 2026-10-10T09:00:00Z
            all_day: false,
            time_zone: None,
        };
        assert_eq!(floating.display(&helsinki()), "2026-10-10 09:00");
        assert_eq!(floating.display(&TimeZone::UTC), "2026-10-10 09:00");
        assert_eq!(floating.instant(&helsinki()).to_string(), "2026-10-10T06:00:00Z");
        // A zone with no IANA name to anchor to writes a floating time.
        let fixed = TimeZone::fixed(jiff::tz::offset(3));
        assert_eq!(Due::at(floating.wall(), &fixed), Ok(floating));
    }

    #[test]
    fn the_cache_keeps_its_field_name() {
        let due = Due::read(1_791_622_800_000, false, None).unwrap();
        let json = serde_json::to_string(&due).unwrap();
        assert_eq!(json, r#"{"wall_ms":1791622800000,"all_day":false}"#);
        assert_eq!(serde_json::from_str::<Due>(&json).unwrap(), due);
    }

    #[test]
    fn all_day_is_a_date_that_notifies_in_the_morning() {
        let due = parse_when("2026-10-12", &now()).unwrap();
        assert!(due.all_day);
        assert_eq!(due.time_zone, None);
        assert_eq!(due.ms, 1_791_763_200_000); // 2026-10-12T00:00:00Z
        assert_eq!(due.display(&helsinki()), "2026-10-12");
        assert_eq!(due.instant(&helsinki()).to_string(), "2026-10-12T06:00:00Z");
    }

    #[test]
    fn words_times_and_offsets() {
        let n = now();
        let show = |s: &str| parse_when(s, &n).unwrap().display(&helsinki());
        assert_eq!(show("today"), "2026-10-09");
        assert_eq!(show("tomorrow"), "2026-10-10");
        assert_eq!(show("Tomorrow 9:00"), "2026-10-10 09:00");
        assert_eq!(show("17:30"), "2026-10-09 17:30");
        assert_eq!(show("2026-10-10T17:30"), "2026-10-10 17:30");
        assert_eq!(show("+30m"), "2026-10-09 14:50");
        assert_eq!(show("+2h"), "2026-10-09 16:20");
        assert_eq!(show("+3d"), "2026-10-12 14:20");
        for bad in [
            "",
            "soon",
            "2026-13-01",
            "25:00",
            "9",
            "today 9",
            "+2y",
            "+h",
            "today 9:00 x",
        ] {
            assert!(parse_when(bad, &n).is_err(), "{bad}");
        }
    }

    #[test]
    fn across_a_dst_change_the_wall_clock_holds() {
        // Helsinki leaves summer time on 2026-10-25: 09:00 stays 09:00.
        let due = parse_when("2026-10-26 09:00", &now()).unwrap();
        assert_eq!(due.instant(&helsinki()).to_string(), "2026-10-26T07:00:00Z");
    }
}
