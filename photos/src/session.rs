//! The only code that talks to the `icloud-session` client, the client of
//! `icloud-sessiond` (the D-Bus user service that owns the Apple sign-in).
//! In that crate's mock mode (`ICLOUD_SESSION_MOCK=1`) there is no D-Bus:
//! every request goes to `ICLOUD_SESSION_MOCK_URL`, served by `cargo run
//! --example fake_cloudkit`, which plays the account (and can sign it out).

use std::path::Path;
use std::sync::Arc;

use serde_json::Value;

use crate::transport::{Error, Result, SignInState, Transport};

enum Client {
    Live(icloud_app::SessionTransport),
    Mock(icloud_session::Session),
}

/// The real transport: every call goes through `icloud_session::Session`.
pub struct SessionTransport {
    client: Client,
}

impl SessionTransport {
    /// Asks icloud-sessiond (D-Bus activated) for the session;
    /// `SignInRequired` when signed out. Reconnects lazily after
    /// `SignInRequired`, daemon restarts, or [`Transport::reset`].
    pub fn connect() -> Result<Self> {
        let transport = icloud_app::SessionTransport::default();
        transport.with(|_| Ok(()))?;
        Ok(Self {
            client: Client::Live(transport),
        })
    }

    /// A mock session sending everything to `base_url` (the fake server).
    pub fn mock(base_url: &str) -> Self {
        Self {
            client: Client::Mock(icloud_session::Session::mock(base_url)),
        }
    }

    fn with<T>(&self, f: impl FnOnce(&icloud_session::Session) -> icloud_session::Result<T>) -> Result<T> {
        match &self.client {
            Client::Live(t) => Ok(t.with(f)?),
            Client::Mock(s) => Ok(f(s)?),
        }
    }
}

/// The transport the app and the command line use.
pub fn connect() -> Result<Arc<dyn Transport>> {
    Ok(Arc::new(SessionTransport::connect()?))
}

/// icloud-session's mock mode is on.
pub fn is_mock() -> bool {
    icloud_session::mock_url().is_some()
}

impl Transport for SessionTransport {
    fn service_url(&self, key: &str) -> Result<String> {
        let ws = self.with(|s| s.webservices())?;
        ws.url(key)
            .map(str::to_owned)
            .ok_or_else(|| Error::NotOffered(key.to_owned()))
    }

    fn post_json(&self, url: &str, body: &Value) -> Result<Value> {
        Ok(self.with(|s| s.post_json(url, body))?.json()?)
    }

    fn post_file(&self, url: &str, content_type: &str, path: &Path) -> Result<Value> {
        Ok(self.with(|s| s.post_file(url, content_type, path))?.json()?)
    }

    fn download(&self, url: &str, dest: &Path) -> Result<u64> {
        self.with(|s| s.download(url, dest))
    }

    fn download_cache(&self, url: &str, dest: &Path) -> Result<u64> {
        self.with(|s| s.download_cache(url, dest))
    }

    fn account_dsid(&self) -> Result<Option<String>> {
        let dsid = self.with(|s| Ok(s.dsid().to_owned()))?;
        Ok((!dsid.is_empty()).then_some(dsid))
    }

    fn reset(&self) {
        if let Client::Live(t) = &self.client {
            t.reset();
        }
    }

    fn bind_sync(&self) -> Result<Option<Box<dyn Transport>>> {
        match &self.client {
            Client::Live(t) => Ok(Some(Box::new(PinnedTransport { pinned: t.pin()? }))),
            Client::Mock(_) => Ok(None),
        }
    }
}

/// Transport bound to one [`icloud_app::PinnedSession`]: fails with
/// [`Error::AccountChanged`] if the parent transport is reset mid-sync instead
/// of reconnecting to a replacement Apple account.
struct PinnedTransport {
    pinned: icloud_app::PinnedSession,
}

impl PinnedTransport {
    fn with<T>(&self, f: impl FnOnce(&icloud_session::Session) -> icloud_session::Result<T>) -> Result<T> {
        let session = self.pinned.session().ok_or(Error::AccountChanged)?;
        let out = f(session)?;
        if !self.pinned.is_current() {
            return Err(Error::AccountChanged);
        }
        Ok(out)
    }
}

impl Transport for PinnedTransport {
    fn service_url(&self, key: &str) -> Result<String> {
        let ws = self.with(|s| s.webservices())?;
        ws.url(key)
            .map(str::to_owned)
            .ok_or_else(|| Error::NotOffered(key.to_owned()))
    }

    fn post_json(&self, url: &str, body: &Value) -> Result<Value> {
        Ok(self.with(|s| s.post_json(url, body))?.json()?)
    }

    fn post_file(&self, url: &str, content_type: &str, path: &Path) -> Result<Value> {
        Ok(self.with(|s| s.post_file(url, content_type, path))?.json()?)
    }

    fn download(&self, url: &str, dest: &Path) -> Result<u64> {
        self.with(|s| s.download(url, dest))
    }

    fn download_cache(&self, url: &str, dest: &Path) -> Result<u64> {
        self.with(|s| s.download_cache(url, dest))
    }

    fn account_dsid(&self) -> Result<Option<String>> {
        self.check_current()?;
        let dsid = self.pinned.dsid();
        Ok((!dsid.is_empty()).then(|| dsid.to_owned()))
    }

    fn check_current(&self) -> Result<()> {
        if self.pinned.is_current() {
            Ok(())
        } else {
            Err(Error::AccountChanged)
        }
    }
}

/// The daemon's current `SignedIn` / `SigningIn` properties (one D-Bus
/// round trip, no request to Apple). In mock mode the fake server is asked,
/// since it is what plays the signed-out account.
pub fn sign_in_state() -> Result<SignInState> {
    if is_mock() {
        let t = SessionTransport::connect()?;
        let url = format!(
            "{}{}/zones/list",
            t.service_url("ckdatabasews")?,
            crate::cloudkit::DB_PATH
        );
        return match t.post_json(&url, &Value::Object(Default::default())) {
            Ok(_) => Ok(mock_state(true)),
            Err(e) if e.is_sign_in() => Ok(mock_state(false)),
            Err(e) => Err(e),
        };
    }
    Ok(state(icloud_session::status()?))
}

/// The daemon's status as the banner's inputs.
fn state(s: icloud_session::Status) -> SignInState {
    SignInState {
        signed_in: s.signed_in,
        signing_in: s.signing_in,
        sign_out_reason: s.sign_out_reason,
        dsid: s.dsid,
    }
}

/// The fake server's account: signed in or out, nothing in between.
fn mock_state(signed_in: bool) -> SignInState {
    SignInState {
        signed_in,
        signing_in: false,
        sign_out_reason: None,
        dsid: signed_in.then(|| icloud_session::MOCK_DSID.to_owned()),
    }
}

/// Asks the daemon to open its sign-in window and returns at once; the
/// outcome arrives through [`watch_sign_in`]. In mock mode the fake server
/// is signed back in and `notify` hears so straight away. Call it off the
/// main loop.
pub fn start_sign_in(notify: &dyn Fn(SignInState)) -> Result<()> {
    icloud_session::sign_in()?;
    if is_mock() {
        notify(mock_state(true));
    }
    Ok(())
}

/// An update from [`watch_sign_in`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignInEvent {
    /// Authoritative sign-in state reported by `icloud-sessiond`.
    State(SignInState),
    /// Authoritative session status became unavailable (failed daemon refresh
    /// or closed bus); callers must stop treating any prior account as confirmed.
    Unavailable,
}

/// Reports the sign-in state on a long-lived background thread: once on
/// connecting to icloud-sessiond (and on every reconnect), after every change,
/// and with [`SignInEvent::Unavailable`] whenever authoritative status is lost.
/// In mock mode reports the fake server's initial sign-in state once.
pub fn watch_sign_in(notify: Box<dyn Fn(SignInEvent) + Send>) {
    std::thread::Builder::new()
        .name("sign-in watch".into())
        .spawn(move || {
            if is_mock() {
                match sign_in_state() {
                    Ok(s) => notify(SignInEvent::State(s)),
                    Err(_) => notify(SignInEvent::Unavailable),
                }
                return;
            }
            icloud_session::watch_forever_events(|event| {
                match event {
                    icloud_session::WatchEvent::Status(s) => notify(SignInEvent::State(state(s))),
                    icloud_session::WatchEvent::Unavailable => notify(SignInEvent::Unavailable),
                }
                true
            })
        })
        .expect("spawn the sign-in watch thread");
}
