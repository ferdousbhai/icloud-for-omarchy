//! `icloud open` and `icloud schema`, and (from `auth.rs`) `icloud skill` and `icloud leave`.

use crate::schema::Effect::Read;
use crate::schema::{App, Record};

pub const APP: App = App {
    name: "",
    base: &[],
    records: &[
        super::auth::TOP[0],
        super::auth::TOP[1],
        super::auth::TOP[2],
        super::auth::TOP[3],
        Record::new("open", Read)
            .local()
            .data("what `icloud <app> open <id>` prints: {id, url?, path?, opened: true}")
            .errors(&["not_found", "error"]),
        Record::new("bar", Read)
            .local()
            .data("{drive: {sync, left, files, last_sync, problem} | null, photos: {assets, last_sync_unix, left} | null, recent_photos: [{id, thumb_path}], notes: {cloned, left_icloud, sync_tool, notes, conflicts, last_sync, problem}, recent_notes: [{path, title, modified_ms}], findmy: [{id, name, battery_percent, charging, online, as_of_unix}]}"),
        Record::new("schema", Read)
            .local()
            .data("{program, version, global_options: [argument], conventions, commands: [command]}; with PATH one command, or [command] of those below it: command = {path, command, description, effect: read|write|delete|send, needs_sign_in, arguments: [{name, kind: positional|flag|option, type, required, multiple, description, flag?, short?, value_name?, default?, values?, inherited?}], output: {data, meta?}, errors: [code], dry_run?: native|echo, hidden?}")
            .errors(&["not_found"]),
    ],
};
