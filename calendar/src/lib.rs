//! iCloud Calendar for Omarchy: icloud.com's calendar web service through the shared sign-in ([`icloud`]), the
//! calendars and events it hands out ([`types`], [`ids`]), dates as people type them ([`time`]), events reaching a
//! lead time as JSON lines ([`watch`]) and as desktop notifications ([`notify`], whose state is the one file kept on
//! this computer), text for a terminal ([`render`]) and the command line itself ([`cli`]). No GTK is in the library:
//! the window is the `icloud-calendar-app` binary (`src/bin/app/`, feature `ui`), and there is no account to link.

pub mod cli;
pub mod error;
pub mod icloud;
pub mod ids;
pub mod mirror;
pub mod notify;
pub mod render;
pub mod time;
pub mod types;
pub mod watch;

pub use error::{Error, Result};
pub use types::*;
