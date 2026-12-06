//! One [`Record`](crate::schema::Record) a command: what the parser does not know of it. A file an app; the
//! tests in `tests.rs` hold every record to a command of the parser and every command to a record.

mod calendar;
mod contacts;
mod mail;
mod top;

use crate::schema::App;

/// Every app's records, in the order of `icloud --help`.
pub static APPS: &[App] = &[mail::APP, calendar::APP, contacts::APP, top::APP];
