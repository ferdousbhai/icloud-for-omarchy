//! Text for a terminal. (From Cloud Calendar v0.5.0 `crates/cloud-calendar/src/render.rs`.)

use jiff::tz::TimeZone;
use jiff::{SignedDuration, civil};

use crate::types::{Calendar, Event, EventDetail, Range, Time};

pub fn calendars(list: &[Calendar]) -> String {
    if list.is_empty() {
        return "No calendars.".into();
    }
    let mut out = String::new();
    for c in list {
        out.push_str(&format!(
            "{}{}  {}\n",
            c.name,
            if c.writable { "" } else { " (read-only)" },
            c.id
        ));
    }
    out
}

fn clock(t: &Time) -> String {
    match t {
        Time::At(t) => t.to_zoned_datetime(TimeZone::system()).strftime("%H:%M").to_string(),
        Time::Date(_) => String::new(),
    }
}

/// Events grouped by local day; an event spanning days shows on each.
pub fn agenda(events: &[Event], range: &Range) -> String {
    if events.is_empty() {
        return "No events.".into();
    }
    let local = TimeZone::system();
    let first = range.start.to_zoned_datetime(local.clone()).date();
    let last = (range.end - SignedDuration::from_secs(1))
        .to_zoned_datetime(local)
        .date();
    let mut out = String::new();
    let mut day = first;
    while day <= last {
        let day_range = Range::day(day);
        let todays: Vec<&Event> = events.iter().filter(|e| day_range.overlaps(&e.start, &e.end)).collect();
        if !todays.is_empty() {
            out.push_str(&format!("{}\n", day.strftime("%a %-d %b")));
            for e in todays {
                let when = if e.all_day {
                    "all day".to_string()
                } else {
                    format!("{}–{}", clock(&e.start), clock(&e.end))
                };
                let mut line = format!("  {when:<11} {}", e.title);
                if e.recurring {
                    line.push_str(" ↻");
                }
                line.push_str(&format!("  · {}", e.calendar));
                if let Some(l) = &e.location {
                    line.push_str(&format!(" · {l}"));
                }
                out.push_str(&format!("{line}\n    {}\n", e.id));
            }
        }
        let Ok(next) = day.tomorrow() else { break };
        day = next;
    }
    if out.is_empty() { "No events.".into() } else { out }
}

/// A day with its year, as a search's results and one event's times name it: `Wed 14 Oct 2026`.
fn date(day: civil::Date) -> String {
    day.strftime("%a %-d %b %Y").to_string()
}

/// When an event is, whole: its day or days, and its clock times unless it is all-day. An all-day event's last day
/// is the one before its end.
fn when(e: &Event) -> String {
    let first = e.start.local_date();
    if e.all_day {
        let last = e.end.local_date().yesterday().unwrap_or(first).max(first);
        return if last > first {
            format!("{} – {}, all day", date(first), date(last))
        } else {
            format!("{}, all day", date(first))
        };
    }
    let last = e.end.local_date();
    if last > first {
        format!("{} {} – {} {}", date(first), clock(&e.start), date(last), clock(&e.end))
    } else {
        format!("{} {}–{}", date(first), clock(&e.start), clock(&e.end))
    }
}

/// A search's results, in the order found: an event a line, its ID under it.
pub fn found(events: &[Event]) -> String {
    let mut out = String::new();
    for e in events {
        let mut line = format!("{}  {}", when(e), e.title);
        if e.recurring {
            line.push_str(" ↻");
        }
        line.push_str(&format!("  · {}", e.calendar));
        if let Some(l) = &e.location {
            line.push_str(&format!(" · {l}"));
        }
        out.push_str(&format!("{line}\n    {}\n", e.id));
    }
    out
}

/// How long before an event an alarm goes off, in the largest unit that says it whole.
fn lead(minutes: i64) -> String {
    let (n, after) = (minutes.abs(), minutes < 0);
    let amount = match n {
        0 => return "when it starts".into(),
        n if n % 10_080 == 0 => format!("{} weeks", n / 10_080),
        n if n % 1_440 == 0 => format!("{} days", n / 1_440),
        n if n % 60 == 0 => format!("{} hours", n / 60),
        n => format!("{n} minutes"),
    };
    // "1 weeks" is no English.
    let amount = match amount.strip_prefix("1 ") {
        Some(unit) => format!("1 {}", unit.trim_end_matches('s')),
        None => amount,
    };
    format!("{amount} {}", if after { "after" } else { "before" })
}

/// One event in full, a field a line; what it lacks is left out.
pub fn event(d: &EventDetail) -> String {
    let e = &d.event;
    let mut out = format!("{}\n", e.title);
    // A field's name, or nothing before a second attendee or alarm.
    let mut field = |name: &str, value: &str| {
        let name = if name.is_empty() {
            String::new()
        } else {
            format!("{name}:")
        };
        out.push_str(format!("  {name:<10} {value}").trim_end());
        out.push('\n');
    };
    field("Calendar", &e.calendar);
    field("When", &when(e));
    match (&d.repeat, e.recurring) {
        (Some(rule), _) => field("Repeats", rule),
        (None, true) => field("Repeats", "yes"),
        (None, false) => {}
    }
    if let Some(l) = &e.location {
        field("Location", l);
    }
    for (i, a) in d.attendees.iter().enumerate() {
        let who = match (&a.name, &a.email) {
            (Some(name), Some(email)) => format!("{name} <{email}>"),
            (Some(one), None) | (None, Some(one)) => one.clone(),
            (None, None) => "(unnamed)".into(),
        };
        let role = if a.organizer { ", organizer" } else { "" };
        field(
            if i == 0 { "Attendees" } else { "" },
            &format!("{who}: {}{role}", a.answer),
        );
    }
    for (i, a) in d.alarms.iter().enumerate() {
        let how = a.how.as_ref().map(|how| format!(" ({how})")).unwrap_or_default();
        field(
            if i == 0 { "Alarms" } else { "" },
            &format!("{}{how}", lead(a.minutes_before)),
        );
    }
    if let Some(link) = &d.link {
        field("Link", link);
    }
    if let Some(notes) = &e.notes {
        field("Notes", "");
        for line in notes.lines() {
            out.push_str(&format!("    {line}\n"));
        }
    }
    out.push_str(&format!("  {:<10} {}\n", "ID:", e.id));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_alarm_says_how_long_before_in_its_largest_whole_unit() {
        for (minutes, said) in [
            (0, "when it starts"),
            (1, "1 minute before"),
            (30, "30 minutes before"),
            (60, "1 hour before"),
            (90, "90 minutes before"),
            (1_440, "1 day before"),
            (2_880, "2 days before"),
            (10_080, "1 week before"),
            (-15, "15 minutes after"),
        ] {
            assert_eq!(lead(minutes), said);
        }
    }
}
