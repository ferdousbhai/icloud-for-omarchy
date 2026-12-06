//! iCloud Contacts for Omarchy, from the command line: the web service
//! ([`api`]), the card and its changes ([`model`]), the fetch and the writes
//! ([`service`]), the cache ([`store`]), vCard export ([`vcard`]) and the
//! command line ([`cli`]). There is no window. Ported from the iCloud half
//! of Cloud Contacts 0.5.5.

pub mod api;
pub mod cli;
pub mod error;
pub mod model;
pub mod service;
pub mod store;
pub mod vcard;
