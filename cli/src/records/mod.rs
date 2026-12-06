//! One [`Record`](crate::schema::Record) a command: what the parser does not know of it. A file an app; the
//! tests in `tests.rs` hold every record to a command of the parser and every command to a record.

mod auth;
mod calendar;
mod contacts;
mod drive;
mod findmy;
mod mail;
mod notes;
mod photos;
mod reminders;
mod top;

use crate::schema::App;

/// Every app's records, in the order of `icloud --help`.
pub static APPS: &[App] = &[
    auth::APP,
    mail::APP,
    calendar::APP,
    contacts::APP,
    notes::APP,
    reminders::APP,
    drive::APP,
    photos::APP,
    findmy::APP,
    top::APP,
];
