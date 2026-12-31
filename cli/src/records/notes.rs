//! `icloud notes`: Apple Notes as the Markdown files of a vault (`notes/src/command.rs`, `notes/src/cli.rs`).

use crate::schema::Effect::{Delete, Read, Write};
use crate::schema::{App, Record};

const RUNS: &str = "{ok, runs: [{command, ok, exit_code, result}], log, refused?, uncommitted?, error?}: refused ([{file, resolution, reason}]) is what was committed and iCloud cannot take as it is, uncommitted ([{kind, file, previousFile?}]) what changed here and no one committed in Git yet, so it was not sent; result is icloud-notes-sync's data for that part (push; pull), or {error: {code, message, ...}}; a sync that ran but failed prints this with error and exits 1";

pub const APP: App = App {
    name: "notes",
    // The vault and its lock, for every command that reads or changes it.
    base: &["not_found", "ambiguous", "not_cloned", "vault_busy", "vault_lock", "error"],
    records: &[
        Record::new("notes.status", Read)
            .local()
            .data("{vault, cloned, title_mode, sync_tool, sign_in_known, signed_in, apple_id, sign_in_days_left, lock: {held_by, app_open}, notes, folders, flagged: {FLAG: [path]}, last_sync, problem: {code, message} | null, uncommitted: [{kind, file, previousFile?}] | null, unsent: [...] | null}: signed out, the same and exit 1; --count the number of notes"),
        Record::new("notes.open", Read)
            .local()
            .data("nothing: the Notes window opens (at the note), in this command's place"),
        Record::new("notes.export", Read)
            .local()
            .data("{action: \"export-pdf\", path, pdf}: the PDF is written next to the note"),
        Record::new("notes.check", Read)
            .data("{checked, problems: [{file, line, text, problem, instead}], notices}: checked is how many changes were read; line counts from 1 (null: the note as a whole), text is that line, instead what to write there; exits 1 when there is a problem; --ids-only the notes with one, --count the problems")
            .errors(&["sync_tool_missing", "left_icloud"]),
        Record::new("notes.sync", Write)
            .native()
            .data(RUNS)
            .errors(&["sync_failed", "sync_tool_missing", "left_icloud"]),
        Record::new("notes.clone", Write)
            .data(RUNS)
            .errors(&["already_cloned", "sync_failed", "sync_tool_missing", "left_icloud", "account_mismatch"]),
        Record::new("notes.resolve", Write)
            .local()
            .data("{action: \"resolve\", path, choices, sync?}")
            .errors(&["no_conflicts", "conflicts_unreadable", "choices_mismatch", "read_only"]),
        Record::new("notes.recover", Write)
            .local()
            .data("{action: \"recover\", path, how, backup, message, sync?}")
            .errors(&["no_conflicts", "read_only"]),
        Record::new("notes.leave", Write)
            .data("icloud-notes-sync's {folder, left_at, kept_state, omacloud_synced, already}")
            .errors(&["omacloud_missing", "omacloud_not_set_up", "omacloud_folder_off", "left_icloud", "cancelled"]),
        Record::new("notes.attachment.add", Write)
            .local()
            .data("{action: \"attach\", path, file, link, sync?}")
            .errors(&["read_only"]),
        Record::new("notes.attachment.delete", Delete)
            .local()
            .data("{action: \"detach\", path, file, sync?}")
            .errors(&["read_only", "cancelled"]),
        Record::new("notes.background", Write)
            .data("a line of text when it synced or skipped; nothing when nothing was due"),
    ],
};
