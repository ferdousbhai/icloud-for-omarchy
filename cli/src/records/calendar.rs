//! `icloud calendar`: iCloud Calendar (`calendar/`).

use crate::schema::Effect::{Delete, Read, Write};
use crate::schema::{App, Record};

const EVENTS: &str = "[{id, calendar_id, calendar, color?, title, start, end, all_day, location?, notes?, recurring}]: start and end are RFC 3339 in this computer's time zone, or dates (YYYY-MM-DD, the end exclusive) for an all-day event";

pub const APP: App = App {
    name: "calendar",
    base: &["error"],
    records: &[
        Record::new("calendar.list", Read).data(EVENTS).meta("{next_page_token?}"),
        Record::new("calendar.search", Read)
            .data("events as calendar.list gives them: what is still ahead first, the soonest first, then the past, the latest first")
            .meta("{next_page_token?}")
            .errors(&["not_found"]),
        Record::new("calendar.show", Read)
            .data("the event as calendar.list gives it, and {repeat?, attendees: [{name?, email?, answer, organizer}], alarms: [{minutes_before, how?}], link?}")
            .errors(&["not_found"]),
        Record::new("calendar.add", Write).data("{id}").errors(&["not_found", "read_only"]),
        Record::new("calendar.edit", Write)
            .data("{id}")
            .errors(&["not_found", "read_only", "conflict"]),
        Record::new("calendar.delete", Delete)
            .data("{id}")
            .errors(&["not_found", "read_only", "conflict", "cancelled"]),
        Record::new("calendar.sync", Write)
            .data("{dir, from, to, days, events, months: [\"YYYY-MM\"], written, removed}; --count prints events")
            .errors(&["io"]),
        Record::new("calendar.watch", Read)
            .data("no envelope: one JSON object a line, {source: \"calendar\", id, at (Unix ms, when the lead was reached), from (the calendar), title, text, event (the event's ID), start, end (RFC 3339, UTC), location?, minutes_before}; when an upcoming event is deleted, {source: \"calendar\", change: \"deleted\", id, event, at}"),
        Record::new("calendar.open", Read)
            .local()
            .data("nothing: the Calendar window takes this process's place; where it is not installed, {id?, url, opened: true} for icloud.com's page opened instead"),
        Record::new("calendar.background", Write)
            .data("{refreshed, refresh_error: code | null, notified: [{id, title, start}]}; a read that failed keeps the events read before and still notifies from them"),
        Record::new("calendar.calendar.list", Read)
            .data("[{id, name, color?, writable}]")
            .meta("{next_page_token?}"),
    ],
};
