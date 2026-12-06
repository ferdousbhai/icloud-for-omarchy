//! What a calendar request can fail with, each kind with the stable `code` the command line reports it under.
//! (From Cloud Calendar v0.5.0 `crates/cloud-calendar-api/src/error.rs`.)

#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The shared sign-in or the request itself failed: signed out, offline, the keyring locked, an HTTP status.
    /// Reported as every iCloud tool reports it (`sign_in_required`, `session_rejected`, `offline`, ...).
    #[error(transparent)]
    Session(#[from] icloud_session::Error),
    /// What was asked for cannot be: a date that is none, an end before its start, an ID written wrongly (`usage`).
    #[error("{0}")]
    Usage(String),
    /// No such event or calendar (`not_found`).
    #[error("{0}")]
    NotFound(String),
    /// A calendar that takes no events, or a repeating event, which is only read here (`read_only`).
    #[error("{0}")]
    ReadOnly(String),
    /// The event changed elsewhere between its read and its write (`conflict`).
    #[error("{0}")]
    Conflict(String),
    /// iCloud answered, but not in a shape this version reads (`bad_response`).
    #[error("{0}")]
    BadResponse(String),
    /// Anything else of this computer's: its time zone unknown, no random bytes for a new event's ID (`error`).
    #[error("{0}")]
    Other(String),
}

impl Error {
    pub fn usage(message: impl Into<String>) -> Self {
        Error::Usage(message.into())
    }
}

pub type Result<T> = std::result::Result<T, Error>;
