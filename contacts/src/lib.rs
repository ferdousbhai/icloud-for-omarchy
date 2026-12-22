//! iCloud Contacts for Omarchy: the web service ([`api`]), the card and its
//! changes ([`model`]), the fetch and the writes ([`service`]), the cache
//! ([`store`]), vCard export ([`vcard`]), the window's add and edit dialog
//! as typed ([`draft`]) and the command line ([`cli`]). The window is the
//! `icloud-contacts-app` binary (`src/bin/app/`), on this library. Ported
//! from the iCloud half of Cloud Contacts 0.5.5.

pub mod api;
pub mod cli;
pub mod draft;
pub mod error;
pub mod mirror;
pub mod model;
pub mod service;
pub mod store;
pub mod vcard;
