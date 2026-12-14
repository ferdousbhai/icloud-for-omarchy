//! What the iCloud apps share (Notes and its sync engine, Photos, Find My,
//! Reminders, Mail, Calendar, Contacts, Drive, the sign-in daemon and the
//! `icloud` command): the helpers each of them used to carry a copy of.
//! Internal: it builds no binary and ships in no package of its own.
//!
//! - [`bar`]: the small status file a background process leaves for the
//!   bar widget.
//! - [`cli`]: the command lines' small helpers on top of
//!   `icloud_session::output` (confirm, the app's sign-in hint, warnings,
//!   name folding) and the launcher that turns `icloud <app> open` into
//!   `icloud-<app>-app`.
//! - [`leave`]: leaving iCloud for Omacloud, app by app: Omacloud's
//!   readiness, the left record, the folder's marker.
//! - [`page`]: `--limit`, `--page-token` and `--all`, the same on every
//!   `list` and `search`.
//! - [`push`]: iCloud's push channel, which a watch sleeps on.
//! - [`sources`]: the items a command showed, said where `GHOST_SOURCES`
//!   names a file, for Ghost's cards.
//! - [`store`]: an app's data directory, its `flock`, and JSON files
//!   replaced whole.
//! - [`SessionTransport`]: one lazily connected `icloud_session::Session`.
//! - [`testing`] (feature `testing`): what the apps' CLI tests share, and [`fake_push`] a stand-in for the push
//!   channel.
//!
//! No GTK here, not even behind a feature: the command lines link this
//! crate and must not load the toolkit (`cli/tests/links.rs` and each app's
//! `cli/tests/<app>.rs` check),
//! and a debug build shares generic code between the modules of one crate.
//! What the windows share (the sign-in banner, `background`, the `*-app`
//! binaries' main) is the sibling crate `icloud-app-ui` (`ui/`), which only
//! the `*-app` binaries use. What every iCloud tool shares, GTK app or not,
//! belongs in `icloud-session`; what only one app needs stays in that app.

pub mod bar;
pub mod cli;
#[cfg(feature = "testing")]
pub mod fake_push;
pub mod leave;
pub mod page;
pub mod push;
pub mod sources;
pub mod store;
#[cfg(feature = "testing")]
pub mod testing;
mod transport;

pub use transport::{PinnedSession, SessionTransport};
