//! `icloud notes`: Apple Notes as the Markdown files of a vault (`notes/src/command.rs`, `notes/src/cli.rs`).

use crate::schema::Effect::{Delete, Read, Write};
use crate::schema::{App, Record};

const RUNS: &str = "{ok, runs: [{command, ok, exit_code, result}], log, refused?, uncommitted?, error?}: refused ([{file, resolution, reason}]) is what was committed and iCloud cannot take as it is, uncommitted ([{kind, file, previousFile?}]) what changed here and no one committed, so it was not sent; result is icloud-notes-sync's data for that part (commit, only when it failed; push; pull), or {error: {code, message, ...}}; a sync that ran but failed prints this with error and exits 1";

pub const APP: App = App {
    name: "notes",
    // The vault and its lock, for every command that reads or changes it.
    base: &["not_found", "ambiguous", "not_cloned", "vault_busy", "vault_lock", "error"],
    records: &[
        Record::new("notes.status", Read)
            .local()
            .data("{vault, cloned, title_mode, sync_tool, sign_in_known, signed_in, apple_id, sign_in_days_left, lock: {held_by, app_open}, notes, folders, flagged: {FLAG: [path]}, last_sync, problem: {code, message} | null, uncommitted: [{kind, file, previousFile?}] | null, unsent: [...] | null}: uncommitted is what `commit` would take, unsent what is committed and not in iCloud yet; signed out, the same and exit 1; --count the number of notes"),
        Record::new("notes.list", Read)
            .local()
            .data("[{path, folder, file, title, snippet, modified, modified_ms, id, flags}]: path is the note's id; --ids-only the paths")
            .meta("{next_page_token?}"),
        Record::new("notes.search", Read)
            .local()
            .data("[{path, folder, file, title, snippet}]")
            .meta("{next_page_token?}"),
        Record::new("notes.show", Read)
            .local()
            .data("{path, folder, file, title, id, modified, modified_ms, flags, read_only, body, text? (--raw), attachments: [{name, path, image}], conflicts: [{local: [line], remote: [line], before, after}], conflicts_unreadable, has_synced_copy}"),
        Record::new("notes.add", Write)
            .local()
            .data("{action: \"new\", path, folder, file, title, problems?, sync?}: problems is what Apple Notes cannot hold of it, as check lists it")
            .errors(&["exists", "guardrail"]),
        Record::new("notes.edit", Write)
            .local()
            .data("text: {action: \"write\", path, changed, problems?, sync?} (problems as check lists them); --title: {action: \"rename\", path, from, title, sync?}; --folder: {action: \"move\", path, from, sync?}; --toggle: {action: \"toggle\", path, line, text, sync?}")
            .errors(&["exists", "read_only", "guardrail", "not_a_list_item", "cancelled"]),
        Record::new("notes.delete", Delete)
            .local()
            .data("{action: \"delete\", path, sync?}")
            .errors(&["cancelled"]),
        Record::new("notes.open", Read)
            .local()
            .data("nothing: the Notes window opens (at the note), in this command's place"),
        Record::new("notes.export", Read)
            .local()
            .data("{action: \"export-pdf\", path, pdf}: the PDF is written next to the note"),
        Record::new("notes.check", Read)
            .data("{checked, problems: [{file, line, text, problem, instead}], notices}: checked is how many changes were read; line counts from 1 as show prints the note (null: the note as a whole), text is that line, instead what to write there; exits 1 when there is a problem; --ids-only the notes with one, --count the problems")
            .errors(&["sync_tool_missing", "left_icloud"]),
        Record::new("notes.commit", Write)
            .native()
            .data("{message, committed: [{kind, file, previousFile?}], refused: [{file, resolution, reason}], uncommitted: [{kind, file, previousFile?}], notices, sync?}: refused is what iCloud cannot take as it is (exit 1), uncommitted what was left out; no sync when nothing waited for one, or when the Notes window (or another sync) has the notes and sends it; --ids-only and --count what was committed")
            .errors(&["sync_tool_missing", "left_icloud", "too_many_deletions"]),
        Record::new("notes.sync", Write)
            .native()
            .data(RUNS)
            .errors(&["sync_failed", "sync_tool_missing", "left_icloud"]),
        Record::new("notes.clone", Write)
            .data(RUNS)
            .errors(&["already_cloned", "sync_failed", "sync_tool_missing", "left_icloud", "account_mismatch"]),
        Record::new("notes.history", Read)
            .data("icloud-notes-sync's {mode, epochs: [{id, timestamp, changed, carriedOver}]}, or with --records {mode: \"records\", records: [...]}; --ids-only the epoch (or record) ids")
            .errors(&["sync_tool_missing", "left_icloud"]),
        Record::new("notes.diff", Read)
            .data("icloud-notes-sync's diff of the two versions; exits 0 whether or not they differ")
            .errors(&["sync_tool_missing", "left_icloud"]),
        Record::new("notes.revert", Delete)
            .data("icloud-notes-sync's restore result")
            .errors(&["sync_tool_missing", "left_icloud", "cancelled"]),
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
        Record::new("notes.folder.list", Read)
            .local()
            .data("[{folder, name, notes, default}]: the vault root is \"\" (All Notes), the notes outside any folder \".\" (Notes, the default folder); --ids-only and --count leave out the root")
            .meta("{next_page_token?}"),
        Record::new("notes.folder.add", Write)
            .local()
            .data("{action: \"new-folder\", folder, sync?}")
            .errors(&["exists", "default_folder"]),
        Record::new("notes.folder.edit", Write)
            .local()
            .data("{action: \"rename-folder\", folder, from, sync?}")
            .errors(&["exists", "default_folder"]),
        Record::new("notes.folder.delete", Delete)
            .local()
            .data("{action: \"delete-folder\", folder, sync?}")
            .errors(&["cancelled", "default_folder"]),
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
