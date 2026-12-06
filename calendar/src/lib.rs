//! iCloud Calendar for Omarchy, from the command line: icloud.com's calendar web service through the shared
//! sign-in ([`icloud`]), the calendars and events it hands out ([`types`], [`ids`]), dates as people type them
//! ([`time`]), events reaching a lead time as JSON lines ([`watch`]), text for a terminal ([`render`]) and the
//! command line itself ([`cli`]). There is no window, no account to link and nothing kept on this computer.

pub mod cli;
pub mod error;
pub mod icloud;
pub mod ids;
pub mod render;
pub mod time;
pub mod types;
pub mod watch;

pub use error::{Error, Result};
pub use types::*;
