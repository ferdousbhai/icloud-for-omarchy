//! What a call can fail with: whatever icloud-session failed with, or a card
//! iCloud refused. The command line turns each into the shared contract's
//! code (`cli`). From Cloud Contacts 0.5.5's `error.rs`.

#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Anything icloud-session failed with: signed out, offline, an HTTP
    /// status, the daemon or the keyring out of reach, an answer that is not
    /// JSON. Kept whole, so the command line reports it as every iCloud
    /// tool does.
    #[error(transparent)]
    Session(#[from] icloud_session::Error),
    /// iCloud answered 200 but refused the card (412: changed elsewhere).
    #[error("iCloud refused the change ({code}): {message}")]
    Refused { code: i64, message: String },
    #[error("{0}")]
    Other(String),
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    /// The card changed on another device since its `etag` was read.
    pub fn is_conflict(&self) -> bool {
        matches!(self, Error::Refused { code: 412, .. })
    }

    /// iCloud no longer accepts the tokens the request carried.
    pub fn is_stale_token(&self) -> bool {
        matches!(self, Error::Session(icloud_session::Error::Http { status: 420, .. }))
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Other(e.to_string())
    }
}
