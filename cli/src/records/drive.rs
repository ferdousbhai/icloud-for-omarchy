//! `icloud drive`: the sync of ~/iCloud Drive (`drive/src/cli.rs`).

use crate::schema::Effect::{Read, Write};
use crate::schema::{App, Record};

const ITEM: &str = "[{path, name, kind (\"file\", \"folder\"), size (bytes) | null, modified (RFC 3339) | null, downloaded, local_path | null, reason?}]: path is the item's id, below the folder";

pub const APP: App = App {
    name: "drive",
    base: &["left_icloud", "folder_missing", "io", "error"],
    records: &[
        Record::new("drive.status", Read)
            .local()
            .data("{sync (\"on\", \"off\"), starts_at_login, signed_in, folder, files, folders, last_sync, ...}; once left: {sync: \"off\", left: {at, folder}, folder}; signed out, the same and exit 1"),
        Record::new("drive.sync", Write)
            .native()
            .data("what the sync did (or with --dry-run would do), and what it left out; a sync that left items for later exits 1")
            .errors(&["too_many_deletions", "other_account", "other_folder", "other_top", "busy", "drive_unavailable"]),
        Record::new("drive.start", Write).local().data("{sync: \"on\", ...}"),
        Record::new("drive.stop", Write).local().data("{sync: \"off\", ...}"),
        Record::new("drive.leave", Write)
            .data("{folder, left_at, already, omacloud_synced, ...}")
            .errors(&["omacloud_missing", "omacloud_not_set_up", "omacloud_folder_off", "cancelled"]),
        Record::new("drive.list", Read)
            .local()
            .data(ITEM)
            .meta("{next_page_token?}")
            .errors(&["not_found", "too_many_items"]),
        Record::new("drive.search", Read)
            .local()
            .data("[item], as drive.list gives them")
            .meta("{next_page_token?}")
            .errors(&["not_found", "too_many_items"]),
        Record::new("drive.show", Read)
            .local()
            .data("the item, as in drive.list")
            .errors(&["not_found"]),
        Record::new("drive.open", Read)
            .data("{path, local_path, opened: true}: a file only in iCloud is downloaded first, that one file")
            .errors(&["not_found", "not_downloaded"]),
        Record::new("drive.run", Write).data("nothing: syncs every half minute until stopped (the service)"),
    ],
};
