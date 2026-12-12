//! Dates and times as people type them: `2026-10-09`, `today`, `tomorrow 14:00`,
//! `2026-10-09 14:00`, `14:00`, `+3` (days from today), or full RFC 3339. Clock times are local.
//! (From Cloud Calendar v0.5.0 `crates/cloud-calendar-api/src/time.rs`.)

use jiff::tz::{AmbiguousOffset, TimeZone};
use jiff::{SignedDuration, Span, Timestamp, ToSpan, civil};

use crate::error::{Error, Result};
use crate::types::Time;

/// The longest length an event can be given (`--length`).
pub const MAX_LENGTH_DAYS: i64 = 366;

/// A wall-clock time in `zone` as an instant: the earlier one when a change of offset repeats it, none in the gap
/// one skips.
pub fn earliest(zone: &TimeZone, t: civil::DateTime) -> Option<Timestamp> {
    let ambiguous = zone.to_ambiguous_timestamp(t);
    if matches!(ambiguous.offset(), AmbiguousOffset::Gap { .. }) {
        return None;
    }
    ambiguous.earlier().ok()
}

/// A date in years 1 to 9999, the span a calendar can write, or an error naming `what`.
pub fn bounded(d: civil::Date, what: &str) -> Result<civil::Date> {
    if (1..=9999).contains(&d.year()) {
        Ok(d)
    } else {
        Err(Error::usage(format!("{what} is out of range (years 1 to 9999)")))
    }
}

/// A `YYYY-MM-DD` date.
pub fn parse_ymd(s: &str) -> Option<civil::Date> {
    civil::Date::strptime("%Y-%m-%d", s).ok()
}

/// A day: `today`, `tomorrow`, `yesterday`, `+N` / `-N` days, or `YYYY-MM-DD`, in years 1 to 9999.
pub fn parse_date(s: &str, today: civil::Date) -> Result<civil::Date> {
    let s = s.trim().to_ascii_lowercase();
    let out_of_range = || Error::usage(format!("{s} is out of range (years 1 to 9999)"));
    let shifted = |n: i64| {
        Span::new()
            .try_days(n)
            .and_then(|span| today.checked_add(span))
            .map_err(|_| out_of_range())
    };
    let date = match s.as_str() {
        "today" => Ok(today),
        "tomorrow" => shifted(1),
        "yesterday" => shifted(-1),
        _ if (s.starts_with('+') || s.starts_with('-'))
            && s[1..].chars().all(|c| c.is_ascii_digit())
            && s.len() > 1 =>
        {
            shifted(s.parse().map_err(|_| out_of_range())?)
        }
        _ => parse_ymd(&s)
            .ok_or_else(|| Error::usage(format!("\"{s}\" isn't a date (YYYY-MM-DD, today, tomorrow or +N)"))),
    }?;
    bounded(date, &s)
}

pub(crate) fn is_clock_only(s: &str) -> bool {
    parse_clock(s.trim()).is_some()
}

fn parse_clock(s: &str) -> Option<civil::Time> {
    civil::Time::strptime("%H:%M", s)
        .or_else(|_| civil::Time::strptime("%H:%M:%S", s))
        .ok()
}

/// A local wall-clock time as an instant (the earlier one when a DST change repeats it).
pub fn local_instant(d: civil::Date, t: civil::Time) -> Result<Timestamp> {
    earliest(&TimeZone::system(), d.to_datetime(t))
        .ok_or_else(|| Error::usage(format!("{d} {t} doesn't exist here (a daylight-saving gap)")))
}

/// A start or end: a date alone means all-day; a date and a clock time, or a clock time today.
pub fn parse_time(s: &str, today: civil::Date) -> Result<Time> {
    let s = s.trim();
    if let Ok(t) = s.parse::<Timestamp>() {
        bounded(t.to_zoned_datetime(TimeZone::UTC).date(), s)?;
        return Ok(Time::At(t));
    }
    if let Some(t) = parse_clock(s) {
        return local_instant(today, t).map(Time::At);
    }
    // `T` separates only after a YYYY-MM-DD date (`2026-10-10T14:00`); a space anywhere
    // (`Tomorrow 14:00`), so a word with a T in it is never split.
    let iso_t = s.len() > 10 && s.as_bytes()[10].eq_ignore_ascii_case(&b'T') && parse_ymd(&s[..10]).is_some();
    let (day, clock) = if iso_t {
        (&s[..10], Some(s[11..].trim()))
    } else {
        match s.split_once(' ') {
            Some((d, c)) => (d, Some(c.trim())),
            None => (s, None),
        }
    };
    let date = parse_date(day, today)?;
    match clock {
        None => Ok(Time::Date(date)),
        Some(c) => {
            let t = parse_clock(c).ok_or_else(|| Error::usage(format!("\"{c}\" isn't a time (HH:MM)")))?;
            local_instant(date, t).map(Time::At)
        }
    }
}

/// A length: `90m`, `1h`, `1h30m`, `2d`, at most `MAX_LENGTH_DAYS` days.
pub fn parse_length(s: &str) -> Result<SignedDuration> {
    let bad = || Error::usage(format!("\"{s}\" isn't a length (e.g. 30m, 1h, 1h30m, 2d)"));
    let too_long = || Error::usage(format!("\"{s}\" is longer than {MAX_LENGTH_DAYS} days"));
    let max = MAX_LENGTH_DAYS * 86_400;
    let (mut total, mut num) = (0i64, String::new());
    for c in s.trim().to_ascii_lowercase().chars() {
        match c {
            '0'..='9' => num.push(c),
            'd' | 'h' | 'm' => {
                let n: i64 = num
                    .parse()
                    .map_err(|_| if num.is_empty() { bad() } else { too_long() })?;
                num.clear();
                let unit = match c {
                    'd' => 86_400,
                    'h' => 3_600,
                    _ => 60,
                };
                total = n
                    .checked_mul(unit)
                    .and_then(|x| total.checked_add(x))
                    .filter(|t| *t <= max)
                    .ok_or_else(too_long)?;
            }
            _ => return Err(bad()),
        }
    }
    if !num.is_empty() || total <= 0 {
        return Err(bad());
    }
    Ok(SignedDuration::from_secs(total))
}

/// The end for a start and a length: whole days for an all-day start; years 1 to 9999.
pub fn add_length(start: &Time, len: SignedDuration) -> Result<Time> {
    let out = || Error::usage("the end is out of range (years 1 to 9999)");
    let end = match start {
        Time::At(t) => Time::At(t.checked_add(len).map_err(|_| out())?),
        Time::Date(d) => Time::Date(d.checked_add((len.as_hours() / 24).max(1).days()).map_err(|_| out())?),
    };
    bounded(end.local_date(), "the end")?;
    Ok(end)
}

/// Instants as notify.json and a watch's lines have always held them: RFC 3339 in UTC with `Z`, and a fraction of a
/// second only when there is one, in threes of digits (`.120`, `.123456`). Any RFC 3339 instant reads.
pub mod stamp {
    use jiff::Timestamp;
    use jiff::fmt::temporal::DateTimePrinter;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn text(t: &Timestamp) -> String {
        let ns = t.subsec_nanosecond().unsigned_abs();
        let digits = match ns {
            0 => 0,
            _ if ns.is_multiple_of(1_000_000) => 3,
            _ if ns.is_multiple_of(1_000) => 6,
            _ => 9,
        };
        DateTimePrinter::new().precision(Some(digits)).timestamp_to_string(t)
    }

    fn read<E: serde::de::Error>(s: &str) -> Result<Timestamp, E> {
        s.parse().map_err(E::custom)
    }

    pub fn serialize<S: Serializer>(t: &Timestamp, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&text(t))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Timestamp, D::Error> {
        read(&String::deserialize(d)?)
    }

    /// The same for an instant that may be missing (`null`).
    pub mod option {
        use super::*;

        pub fn serialize<S: Serializer>(t: &Option<Timestamp>, s: S) -> Result<S::Ok, S::Error> {
            match t {
                Some(t) => s.serialize_some(&text(t)),
                None => s.serialize_none(),
            }
        }

        pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Timestamp>, D::Error> {
            Option::<String>::deserialize(d)?.map(|s| read(&s)).transpose()
        }
    }

    /// The same for the instants of a map.
    pub mod map {
        use std::collections::BTreeMap;

        use super::*;
        use serde::ser::SerializeMap;

        pub fn serialize<S: Serializer>(m: &BTreeMap<String, Timestamp>, s: S) -> Result<S::Ok, S::Error> {
            let mut out = s.serialize_map(Some(m.len()))?;
            for (k, t) in m {
                out.serialize_entry(k, &text(t))?;
            }
            out.end()
        }

        pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<BTreeMap<String, Timestamp>, D::Error> {
            BTreeMap::<String, String>::deserialize(d)?
                .into_iter()
                .map(|(k, s)| Ok((k, read(&s)?)))
                .collect()
        }
    }
}

/// The instant at a time of a day in UTC, for tests.
#[cfg(test)]
pub fn utc(year: i16, month: i8, day: i8, hour: i8, minute: i8) -> Timestamp {
    civil::date(year, month, day)
        .at(hour, minute, 0, 0)
        .to_zoned_datetime(TimeZone::UTC)
        .unwrap()
        .timestamp()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(d: i8) -> civil::Date {
        civil::date(2026, 10, d)
    }

    #[test]
    fn dates() {
        assert_eq!(parse_date("today", day(9)).unwrap(), day(9));
        assert_eq!(parse_date("Tomorrow", day(9)).unwrap(), day(10));
        assert_eq!(parse_date("+3", day(9)).unwrap(), day(12));
        assert_eq!(parse_date("-1", day(9)).unwrap(), day(8));
        assert_eq!(parse_date("2026-10-20", day(9)).unwrap(), day(20));
        assert!(parse_date("next week", day(9)).is_err());
        assert!(parse_date("+999999999999", day(9)).is_err());
        assert!(parse_date("+99999999999999999999", day(9)).is_err());
        assert!(parse_length("100000000d").is_err());
        assert!(parse_length("1000000000000000m").is_err());
        assert_eq!(parse_length("366d").unwrap(), SignedDuration::from_hours(366 * 24));
    }

    #[test]
    fn times() {
        assert_eq!(parse_time("2026-10-12", day(9)).unwrap(), Time::Date(day(12)));
        let at = parse_time("tomorrow 14:00", day(9)).unwrap();
        assert_eq!(at.local_date(), day(10));
        assert_eq!(parse_time("2026-10-10T14:00", day(9)).unwrap(), at);
        assert_eq!(parse_time("2026-10-10 14:00", day(9)).unwrap(), at);
        assert_eq!(
            parse_time("2026-10-10T12:00:00Z", day(9)).unwrap(),
            Time::At(utc(2026, 10, 10, 12, 0))
        );
        assert_eq!(parse_time("09:30", day(9)).unwrap().local_date(), day(9));
        assert!(parse_time("2026-10-10 25:00", day(9)).is_err());
        assert_eq!(parse_time("Tomorrow", day(9)).unwrap(), Time::Date(day(10)));
        assert_eq!(parse_time("Today 14:00", day(9)).unwrap().local_date(), day(9));
        assert_eq!(parse_time("TOMORROW 14:00", day(9)).unwrap(), at);
    }
}
