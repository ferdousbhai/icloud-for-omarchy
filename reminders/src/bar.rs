//! What the timer leaves for the bar widget each minute
//! (`icloud_app::bar`, `$XDG_RUNTIME_DIR/icloud/reminders.json`): how many
//! open reminders are due by the end of today, the overdue ones among them
//! as in Reminders' own Today list, the first few of them by title, each
//! with the id `icloud reminders open` and `edit --done|--undone` take, and how
//! many reminders are open at all. Of a reminder only its id and its title,
//! cut to one short line: never a note, a list or a time. `done` and
//! `undone` leave the same line at once, so the card does not wait a minute
//! to agree with what it was just told.

use jiff::ZonedDateTime;
use serde_json::{Map, Value};

/// The reminders the file names at most; the rest are only counted.
pub const TITLES: usize = 5;

/// An open reminder with a due date: its id where it has one the commands
/// take (a reminder of the cache; a file's line, once the reminders left
/// iCloud, has none), its title, and the moment it is due in Unix ms.
pub type Due<'a> = (Option<&'a str>, &'a str, i64);

/// The file's fields, from every open reminder with a due date and the
/// count of all open ones, where that is known: `{due, titles, items:
/// [{id?, title}], open?}`, the items soonest first. `titles` are the
/// items' titles alone, as the file named them before it had `items`: a
/// field of the file is added, never renamed.
pub fn line<'a>(
    dated: impl IntoIterator<Item = Due<'a>>,
    open: Option<usize>,
    now: &ZonedDateTime,
) -> Map<String, Value> {
    // Up to the next local midnight; without one (the calendar's last day), up to now.
    let end = now
        .date()
        .tomorrow()
        .ok()
        .and_then(|d| d.at(0, 0, 0, 0).to_zoned_datetime(now.time_zone().clone()).ok())
        .map_or(now.timestamp().as_millisecond(), |z| z.timestamp().as_millisecond());
    let mut due: Vec<(i64, &str, Option<&str>)> = dated
        .into_iter()
        .filter(|(_, _, at)| *at < end)
        .map(|(id, title, at)| (at, title, id))
        .collect();
    due.sort_unstable();
    let items: Vec<Value> = due
        .iter()
        .map(|(_, title, id)| (icloud_app::bar::line(title), id))
        .filter(|(title, _)| !title.is_empty())
        .take(TITLES)
        .map(|(title, id)| {
            let mut item = Map::new();
            // Only an id written as the commands take one: anything else is left out, and the title opens the app.
            if let Some(id) = id.filter(|id| crate::shown::valid_id(id)) {
                item.insert("id".into(), (*id).into());
            }
            item.insert("title".into(), title.into());
            Value::Object(item)
        })
        .collect();
    let mut fields = Map::new();
    fields.insert("due".into(), due.len().into());
    fields.insert(
        "titles".into(),
        items
            .iter()
            .map(|item| item["title"].clone())
            .collect::<Vec<_>>()
            .into(),
    );
    fields.insert("items".into(), items.into());
    if let Some(open) = open {
        fields.insert("open".into(), open.into());
    }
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
                .to_zoned_datetime(zone.clone())
                .unwrap()
                .timestamp()
                .as_millisecond()
        };
        let now = date(2026, 10, 9)
            .at(14, 0, 0, 0)
            .to_zoned_datetime(zone.clone())
            .unwrap();
        let long = "x".repeat(300);
        let open = vec![
            (Some("REM-1"), "Tomorrow's", at(10, 0)),
            (Some("REM-2"), "Water the\nplants", at(9, 23)),
            (Some("REM-3"), "Call Dana", at(9, 9)),
            (None, "Overdue since Monday", at(5, 9)),
            (Some("REM-5"), long.as_str(), at(9, 10)),
            (Some("REM-6"), "", at(9, 11)),
            // An id no command would take is left out: its title opens the app.
            (Some("List/Bold; rm -rf"), "<b>Bold</b>", at(9, 12)),
            (Some("REM-8"), "Sixth", at(9, 22)),
        ];
        let line = Value::Object(line(open, Some(11), &now));
        assert_eq!(line["due"], 7);
        assert_eq!(line["open"], 11);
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
            line["items"],
            json!([
                {"title": "Overdue since Monday"},
                {"id": "REM-3", "title": "Call Dana"},
                {"id": "REM-5", "title": "x".repeat(80)},
                {"title": "<b>Bold</b>"},
                {"id": "REM-8", "title": "Sixth"}
            ])
        );
        assert_eq!(
            Value::Object(super::line(Vec::new(), None, &now)),
            json!({"due": 0, "titles": [], "items": []})
        );
    }
}
