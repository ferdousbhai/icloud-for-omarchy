use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use icloud_session::{Error, Response, Result, Session};
use serde_json::Value;

/// HTTP with the iCloud session, over `icloud-session`. Connects to
/// `icloud-sessiond` lazily, so a missing sign-in surfaces as
/// `SignInRequired` on first use, and drops the connection on
/// `SignInRequired` or a daemon failure so that the next call reconnects
/// and a later sign-in is picked up without restarting. In icloud-session's
/// mock mode the same transport talks to an app's fake server.
pub struct SessionTransport {
    session: Mutex<Option<Session>>,
    epoch: Arc<AtomicU64>,
}

impl Default for SessionTransport {
    fn default() -> Self {
        Self {
            session: Mutex::new(None),
            epoch: Arc::new(AtomicU64::new(0)),
        }
    }
}

/// A single-account session snapshot pinned to one [`SessionTransport`] epoch.
/// Unlike [`SessionTransport::with`], a pinned session never silently reconnects
/// to a replacement account after [`SessionTransport::reset`].
#[derive(Clone)]
pub struct PinnedSession {
    session: Session,
    epoch: u64,
    transport_epoch: Arc<AtomicU64>,
}

impl PinnedSession {
    /// True while the parent transport has not been reset since this pin was taken.
    pub fn is_current(&self) -> bool {
        self.transport_epoch.load(Ordering::SeqCst) == self.epoch
    }

    /// The bound session handle, or `None` once the parent transport was reset.
    pub fn session(&self) -> Option<&Session> {
        self.is_current().then_some(&self.session)
    }

    /// The Apple account DSID bound to this session.
    pub fn dsid(&self) -> &str {
        self.session.dsid()
    }
}

impl SessionTransport {
    /// Runs `f` with the session, connecting first if there is none.
    /// The mutex is held only while cloning or clearing the `Session` handle,
    /// so concurrent callers share its connection pool without serializing I/O.
    pub fn with<T>(&self, f: impl FnOnce(&Session) -> Result<T>) -> Result<T> {
        let session = {
            let mut guard = self.session.lock().unwrap_or_else(|p| p.into_inner());
            if guard.is_none() {
                *guard = Some(Session::connect()?);
            }
            guard.as_ref().expect("just connected").clone()
        };
        let result = f(&session);
        if let Err(Error::SignInRequired | Error::KeyringUnavailable(_) | Error::Service(_) | Error::Daemon { .. }) =
            &result
        {
            let mut guard = self.session.lock().unwrap_or_else(|p| p.into_inner());
            if guard.as_ref().is_some_and(|cur| cur.same_session(&session)) {
                *guard = None;
            }
        }
        result
    }

    /// Connects if needed and returns a handle pinned to that single `Session`
    /// and current reset epoch. Any subsequent [`SessionTransport::reset`]
    /// invalidates the returned handle instead of swapping it to a new account.
    pub fn pin(&self) -> Result<PinnedSession> {
        let mut guard = self.session.lock().unwrap_or_else(|p| p.into_inner());
        if guard.is_none() {
            *guard = Some(Session::connect()?);
        }
        let session = guard.as_ref().expect("just connected").clone();
        let epoch = self.epoch.load(Ordering::SeqCst);
        Ok(PinnedSession {
            session,
            epoch,
            transport_epoch: Arc::clone(&self.epoch),
        })
    }

    /// Drops the connection and advances the reset epoch, invalidating any
    /// in-flight [`PinnedSession`] bound to the prior account.
    pub fn reset(&self) {
        let mut guard = self.session.lock().unwrap_or_else(|p| p.into_inner());
        *guard = None;
        self.epoch.fetch_add(1, Ordering::SeqCst);
    }

    /// Base URL of a `webservices` entry (`ckdatabasews`, `contacts`,
    /// `findme`); `None` when iCloud does not offer it for this account.
    pub fn service_url(&self, key: &str) -> Result<Option<String>> {
        let ws = self.with(|s| s.webservices())?;
        Ok(ws.url(key).map(str::to_owned))
    }

    pub fn get_json(&self, url: &str) -> Result<Value> {
        json(url, &self.with(|s| s.get(url))?)
    }

    pub fn post_json(&self, url: &str, body: &Value) -> Result<Value> {
        json(url, &self.with(|s| s.post_json(url, body))?)
    }
}

/// A 200 that isn't JSON is the service misbehaving, not the network.
fn json(url: &str, response: &Response) -> Result<Value> {
    serde_json::from_slice(&response.body).map_err(|e| {
        let endpoint = url.split('?').next().unwrap_or(url);
        Error::BadResponse(format!(
            "iCloud answered {endpoint} with something that isn't JSON: {e}"
        ))
    })
}
