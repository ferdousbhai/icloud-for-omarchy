//! iCloud Reminders for Omarchy. This library is the core ([`cloudkit`],
//! [`model`], [`topotext`], [`due`], [`store`], [`service`], [`notify`], [`folder`],
//! [`files`]: the reminders once they left iCloud, [`bar`]: what the timer
//! leaves for the bar widget)
//! and the command line ([`cli`]), with no GTK anywhere; the window is the
//! `icloud-reminders-app` binary (`src/bin/app/`), behind the `ui` feature.

pub mod bar;
pub mod cli;
pub mod cloudkit;
pub mod due;
pub mod files;
pub mod folder;
pub mod model;
pub mod notify;
pub mod service;
pub mod store;
pub mod topotext;
pub mod watch;
