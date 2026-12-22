//! iCloud Mail for Omarchy, from the command line: no window. The iCloud Mail half of cloudmail v0.9.0
//! (`crates/cloudmail-api/src/lib.rs` and `crates/cloudmail/src/main.rs`), one module a source file.
//!
//! - [`service`]: iCloud Mail's web services, with the session icloud-sessiond holds.
//! - [`types`], [`address`], [`text`], [`attach`], [`search`]: what it reads and writes.
//! - [`open`]: the IDs `icloud mail open` takes.
//! - [`cli`]: the command line, with its commands in [`mail`], [`drafts`] and [`watch`],
//!   their text in [`render`], and what they say to an agent's harness in [`sources`].

pub mod address;
pub mod attach;
pub mod cli;
pub mod drafts;
pub mod error;
pub mod mail;
pub mod mirror;
pub mod open;
pub mod render;
pub mod search;
pub mod service;
pub mod sources;
pub mod text;
pub mod types;
pub mod watch;
