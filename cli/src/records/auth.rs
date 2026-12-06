//! `icloud auth`: the Apple sign-in icloud-sessiond holds (`sessiond/src/cli.rs`).

use crate::schema::Effect::{Delete, Read, Write};
use crate::schema::{App, Record};

/// The daemon's codes: every `auth` command talks to it, signed in or not.
const DAEMON: &[&str] = &["session_service", "keyring_unavailable", "error"];

pub const APP: App = App {
    name: "auth",
    base: DAEMON,
    records: &[
        Record::new("auth.status", Read)
            .local()
            .data("status = {signed_in, apple_id, full_name, dsid, expires_at (Unix seconds, or null), signing_in, find_my_authorized, find_my_password_stored, sign_out_reason}; signed out, the same data and exit 1"),
        Record::new("auth.sign-in", Write)
            .local()
            .native()
            .data("status, once the window closed (with --no-wait, at once); --dry-run: {dry_run: true, status}")
            .errors(&["sign_in_not_completed", "find_my_auth_not_completed", "sign_in_required"]),
        Record::new("auth.sign-out", Write)
            .local()
            .native()
            .data("status, signed out; --dry-run: {dry_run: true, status}"),
        Record::new("auth.validate", Read)
            .data("{dsid, apple_id, webservices: {name: url}}; --ids-only the webservices' names"),
        Record::new("auth.password.add", Write)
            .native()
            .data("status, with find_my_password_stored; --dry-run: {dry_run: true, status}")
            .errors(&["password_rejected"]),
        Record::new("auth.password.delete", Delete)
            .local()
            .native()
            .data("status, with find_my_password_stored false; --dry-run: {dry_run: true, status}")
            .errors(&["cancelled"]),
    ],
};

/// `icloud skill` and `icloud leave`, which are the sign-in daemon's too.
pub const TOP: &[Record] = &[
    Record::new("skill.show", Read)
        .local()
        .data("the skill's Markdown itself, in every output mode (no envelope)"),
    Record::new("skill.install", Write)
        .local()
        .native()
        .data("{paths, notices}; --ids-only the paths; --dry-run: {dry_run: true, paths, notices}")
        .errors(&["skill_unmanaged", "io", "error"]),
    Record::new("skill.remove", Write)
        .local()
        .native()
        .data("{paths, notices}; --ids-only the paths; --dry-run: {dry_run: true, paths, notices}")
        .errors(&["skill_unmanaged", "io", "error"]),
    Record::new("leave", Write)
        .local()
        .native()
        .data("{left: [{app, result}], skipped: [{app, why}], failed: {app, code, message} or null}; --dry-run: {apps: [{app, name, folder, state: ready|left|not_used|not_installed|omacloud, code?, message?, hint?}]}")
        .errors(&["not_found", "cancelled", "omacloud_missing", "omacloud_not_set_up", "omacloud_folder_off", "omacloud_<code>", "error"]),
];
