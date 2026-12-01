//! What the timer leaves for the bar widget each minute
//! (`icloud_app::bar`, `$XDG_RUNTIME_DIR/icloud/reminders.json`): how many
//! open reminders are due by the end of today, the overdue ones among them
//! as in Reminders' own Today list, and the titles of the first few. Titles
//! only, each cut to one short line: never a note, a list or a time.

use jiff::Zoned;
use serde_json::{Map, Value};

/// The titles the file names at most; the rest are only counted.
pub const TITLES: usize = 5;

/// The file's fields, from every open reminder with a due date as (its
/// title, the moment it is due in Unix ms): `{due, titles}`, soonest first.
pub fn line<'a>(open: impl IntoIterator<Item = (&'a str, i64)>, now: &Zoned) -> Map<String, Value> {
    // Up to the next local midnight; without one (the calendar's last day), up to now.
    let end = now
        .date()
        .tomorrow()
        .ok()
        .and_then(|d| d.at(0, 0, 0, 0).to_zoned(now.time_zone().clone()).ok())
        .map_or(now.timestamp().as_millisecond(), |z| z.timestamp().as_millisecond());
    let mut due: Vec<(i64, &str)> = open
        .into_iter()
        .filter(|(_, at)| *at < end)
        .map(|(t, at)| (at, t))
        .collect();
    due.sort_unstable();
    let titles: Vec<Value> = due
        .iter()
        .map(|(_, title)| icloud_app::bar::line(title))
        .filter(|title| !title.is_empty())
        .take(TITLES)
        .map(Value::from)
        .collect();
    let mut fields = Map::new();
    fields.insert("due".into(), due.len().into());
    fields.insert("titles".into(), titles.into());
    fields
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;
    use jiff::tz::TimeZone;
    use serde_json::json;

    #[test]
    fn today_and_overdue_count_and_the_first_five_are_named() {
        let zone = TimeZone::get("America/Edmonton").unwrap();
        let at = |d: i8, h: i8| {
            date(2026, 10, d)
                .at(h, 0, 0, 0)
                .to_zoned(zone.clone())
                .unwrap()
                .timestamp()
                .as_millisecond()
        };
        let now = date(2026, 10, 9).at(14, 0, 0, 0).to_zoned(zone.clone()).unwrap();
        let long = "x".repeat(300);
        let open = vec![
            ("Tomorrow's", at(10, 0)),
            ("Water the\nplants", at(9, 23)),
            ("Call Dana", at(9, 9)),
            ("Overdue since Monday", at(5, 9)),
            (long.as_str(), at(9, 10)),
            ("", at(9, 11)),
            ("<b>Bold</b>", at(9, 12)),
            ("Sixth", at(9, 22)),
        ];
        let line = Value::Object(line(open, &now));
        assert_eq!(line["due"], 7);
        assert_eq!(
            line["titles"],
            json!([
                "Overdue since Monday",
                "Call Dana",
                "x".repeat(80),
                "<b>Bold</b>",
                "Sixth"
            ])
        );
        assert_eq!(
            Value::Object(super::line(Vec::new(), &now)),
            json!({"due": 0, "titles": []})
        );
    }
}
