//! What a call to iCloud Mail can fail with. From cloud-mail v0.9.0 `crates/cloudmail-api/src/error.rs`.

/// A failure of [`crate::service::Mail`]. The command line turns each into the
/// contract's error (`cli::failure`).
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The sign-in, the network or icloud-sessiond: as every iCloud tool reports them.
    #[error(transparent)]
    Session(#[from] icloud_session::Error),
    /// The thread, message, draft or attachment is not there (HTTP 404, or an ID nothing has).
    #[error("{0}")]
    NotFound(String),
    /// What was asked cannot be done as asked: an ID of the wrong kind, an address that is not
    /// one of the account's, a move iCloud Mail has no call for.
    #[error("{0}")]
    Usage(String),
    /// iCloud answered with something this version does not read.
    #[error("{0}")]
    Unexpected(String),
    /// iCloud refused the request: any other HTTP status, with its `errorCode` when it gave one.
    #[error("{message}")]
    Refused { status: u16, message: String },
    /// The account cannot do it at all: no Mail web service, no address to send from.
    #[error("{0}")]
    Unavailable(String),
}

impl Error {
    pub fn is_not_found(&self) -> bool {
        matches!(self, Error::NotFound(_))
    }
}

pub type Result<T> = std::result::Result<T, Error>;
