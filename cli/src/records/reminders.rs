//! `icloud reminders`: Apple Reminders (`reminders/src/cli.rs`).

use crate::schema::Effect::{Delete, Read, Write};
use crate::schema::{App, Record};

const WRITTEN: &str = "{id, title, list, done, changed, warning?}";

pub const APP: App = App {
    name: "reminders",
    base: &["left_icloud", "error"],
    records: &[
        Record::new("reminders.status", Read)
            .local()
            .data("{lists, reminders (open), completed, synced_at (Unix ms) | null, left_icloud, folder}; --count the open reminders"),
        Record::new("reminders.open", Read)
            .local()
            .data("nothing: the Reminders window opens (at the reminder), in this command's place")
            .errors(&["not_found"]),
        Record::new("reminders.list", Read)
            .local()
            .data("[{id, title, list, due (\"2026-10-10\" or \"2026-10-10 17:30\") | null, due_at (Unix ms) | null, all_day, priority (\"high\", \"medium\", \"low\") | null, flagged, tags: [name], notes, subtasks: [{id, title, done}], parent (id) | null, done}]")
            .meta("{next_page_token?}")
            .errors(&["not_found"]),
        Record::new("reminders.search", Read)
            .local()
            .data("[reminder], as reminders.list gives them")
            .meta("{next_page_token?}")
            .errors(&["not_found"]),
        Record::new("reminders.show", Read)
            .local()
            .data("the reminder, as in reminders.list")
            .errors(&["not_found"]),
        Record::new("reminders.add", Write)
            .data(WRITTEN)
            .errors(&["not_found", "ambiguous", "read_only"]),
        Record::new("reminders.edit", Write)
            .data(WRITTEN)
            .errors(&["not_found", "read_only"]),
        Record::new("reminders.delete", Delete)
            .data("{id, title, list, deleted: true, warning?}")
            .errors(&["not_found", "read_only", "cancelled"]),
        Record::new("reminders.sync", Write)
            .data("{lists, shared_lists, reminders, changed, full, warning?, folder: {added, edited, deleted, written, restored: [{list, file, kept}], warnings, lists_created, lists_renamed: [{from, to}], lists_deleted: [{list, file, reminders}], lists_kept: [{list, file, why}]} | null}; a folder problem exits 1 with the data"),
        Record::new("reminders.background", Write)
            .data("{synced, sync_error, notified: [{id, title}], folder | null, warning?}; once left: {synced: false, notified: [{list, title}], left: true, pinned}"),
        Record::new("reminders.leave", Write)
            .data("{folder, left_at, already, omacloud_synced, lost: {completed_long_ago, alerts, priority, flagged, lists_with_colour, shared_lists, groups} | null}")
            .errors(&["omacloud_missing", "omacloud_not_set_up", "omacloud_folder_off", "folder_unsettled", "cancelled"]),
        Record::new("reminders.watch", Read)
            .local()
            .data("JSON lines, no envelope: {source: \"reminders\", id, at (Unix ms), from (the list), title, text, all_day}; when a tracked open reminder is deleted or completed, {source: \"reminders\", change: \"deleted\", id, at}"),
        Record::new("reminders.lists.list", Read)
            .local()
            .data("[{id, name, color | null, shared, shared_with_you, reminders (open)}]")
            .meta("{next_page_token?}"),
        Record::new("reminders.lists.add", Write)
            .data("{id, name, warning?}")
            .errors(&["exists"]),
        Record::new("reminders.lists.edit", Write)
            .data("{id, name, from, warning?}")
            .errors(&["not_found", "ambiguous", "read_only"]),
        Record::new("reminders.lists.delete", Delete)
            .data("{id, name, reminders (deleted), warning?}")
            .errors(&["not_found", "ambiguous", "read_only", "cancelled"]),
    ],
};
