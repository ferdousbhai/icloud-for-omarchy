//! Client for `icloud-sessiond`, the D-Bus user service that owns one
//! signed-in iCloud web session for every app on the machine.
//!
//! The daemon holds the cookie jar, calls Apple's `/validate`, and signs in
//! through a private Chromium-family browser window. This crate asks it for the current
//! cookie header, client parameters and webservices over D-Bus, sends
//! requests straight to Apple with them, hands rotated cookies back
//! (`MergeCookiesFor`), and reports a 421/401 (`ReportSignInRequired`) so the
//! daemon can confirm before it signs every app out. Find My wants its own
//! session: the password entered again on icloud.com/find, a one-factor
//! sign-in the daemon keeps apart ([`authorize_find_my`]), or makes itself
//! from a password the user stored in the keyring (`icloud auth
//! password add`). Requests to the `findme` host carry that jar; without
//! one, or on a 450 the daemon cannot answer with a new one, they return
//! [`Error::FindMyAuthRequired`].
//!
//! ```no_run
//! # fn main() -> icloud_session::Result<()> {
//! let s = icloud_session::Session::connect()?;
//! let ws = s.webservices()?;
//! let findme = ws.url("findme").unwrap();
//! let r = s.post_json(&format!("{findme}/fmipservice/client/web/refreshClient"), &serde_json::json!({}))?;
//! # let _ = r; Ok(()) }
//! ```
//!
//! Environment:
//! - `ICLOUD_SESSION_MOCK` set to anything but empty or `0`: no D-Bus. A
//!   fake signed-in session whose webservices, and every request, go to
//!   `ICLOUD_SESSION_MOCK_URL` (default `http://127.0.0.1:8765`) keeping
//!   path and query; [`sign_in`] posts to the fake's `/mock/reauthenticate`.

pub mod cli;
pub mod output;
pub mod time;

use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::task::Poll;
use std::time::{Duration, Instant};

use futures_core::Stream;
use zbus::{Connection, OwnedVariant};

/// Well-known bus name of the daemon, on the session bus.
pub const BUS_NAME: &str = "io.github.ferdousbhai.ICloudSession";
/// Object path of the daemon's one object.
pub const OBJECT_PATH: &str = "/io/github/ferdousbhai/ICloudSession";
/// Interface name, same as the bus name.
pub const INTERFACE: &str = "io.github.ferdousbhai.ICloudSession";
/// D-Bus error name the daemon returns from `Session()` when signed out.
pub const ERROR_SIGN_IN_REQUIRED: &str = "io.github.ferdousbhai.ICloudSession.Error.SignInRequired";
/// D-Bus error name the daemon returns from `FindMySession()` when Find My
/// has not been authorized.
pub const ERROR_FIND_MY_AUTH_REQUIRED: &str = "io.github.ferdousbhai.ICloudSession.Error.FindMyAuthRequired";
/// D-Bus error name the daemon returns from `Session()` when an account is
/// signed in but the keyring holding its cookies cannot be read.
pub const ERROR_KEYRING_UNAVAILABLE: &str = "io.github.ferdousbhai.ICloudSession.Error.KeyringUnavailable";
/// D-Bus error name the daemon returns from `SetPassword()` when Apple
/// refuses the password (it arrives as [`Error::Daemon`] with this `name`).
pub const ERROR_PASSWORD_REJECTED: &str = "io.github.ferdousbhai.ICloudSession.Error.PasswordRejected";

/// `Session()`'s reply: cookie header, client params, webservices.
pub type SessionReply = (String, HashMap<String, String>, HashMap<String, String>);

/// Where mock mode sends everything unless `ICLOUD_SESSION_MOCK_URL` says otherwise.
pub const DEFAULT_MOCK_URL: &str = "http://127.0.0.1:8765";
/// The dsid of the mock session.
pub const MOCK_DSID: &str = "mock";
/// The Apple ID of the mock session.
pub const MOCK_APPLE_ID: &str = "mock@example.com";
/// The account name of the mock session.
pub const MOCK_FULL_NAME: &str = "Mock User";
/// Webservices keys the mock session reports, all pointing at the mock URL.
pub const MOCK_WEBSERVICES: &[&str] = &[
    "account",
    "calendar",
    "ckdatabasews",
    "ckdeviceservice",
    "contacts",
    "docws",
    "drivews",
    "findme",
    "iworkexportws",
    "keyvalue",
    "mcc",
    "mccgateway",
    "photos",
    "photosupload",
    "push",
    "reminders",
    "streams",
    "ubiquity",
    "uploadimagews",
];

/// How long a `Session()` answer is reused in-process. Longer than an app's
/// refresh interval (Find My's is 60 s), so a refresh doesn't ask the daemon
/// every time; any cookie rotation, and a session the server refuses, drop
/// it sooner.
pub const SESSION_CACHE_TTL: Duration = Duration::from_secs(300);

/// The most a JSON answer may hold: far above any real CloudKit, Photos or
/// Find My page, so a broken or hostile server (or a gzip bomb) cannot make
/// a caller allocate without bound.
const MAX_BODY: u64 = 64 << 20;
/// The same for [`Session::get_bytes`], whose callers read small assets (a
/// note's text) into memory; large files stream to disk with
/// [`Session::download`].
const MAX_BYTES: u64 = 32 << 20;
/// Maximum redirects followed for one request (`ureq`'s own redirect following
/// is disabled so every hop is re-checked for HTTPS and session-host scope
/// before credentials are attached).
const MAX_REDIRECTS: usize = 10;
/// Maximum retries on transient HTTP 429 / 503 backpressure.
const MAX_TRANSIENT_RETRIES: u32 = 3;
/// Initial exponential backoff before jitter when a 429 / 503 carries no `Retry-After`.
const TRANSIENT_BASE_MS: u64 = 200;
/// Longest `Retry-After` this client will wait before failing with `Error::Http`.
const MAX_RETRY_AFTER: Duration = Duration::from_secs(30);
/// Maximum redirect body bytes drained so keep-alive connections return to the pool.
const MAX_DRAIN: u64 = 16 * 1024;

const ORIGIN: &str = "https://www.icloud.com";
const REFERER: &str = "https://www.icloud.com/";
const ORIGIN_CN: &str = "https://www.icloud.com.cn";
const REFERER_CN: &str = "https://www.icloud.com.cn/";

/// Everything a call can fail with. New variants may be added in a minor
/// release: match with a wildcard arm.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// Signed out, or Apple answered 421/401 and the daemon confirmed it.
    /// Apps show a sign-in banner that calls [`sign_in`]. Also returned by a
    /// [`Session`] whose account is no longer the daemon's (signed in as
    /// someone else since): connect again.
    #[error("sign in to iCloud required")]
    SignInRequired,
    /// Find My has no session of its own yet, or answered HTTP 450: it
    /// wants the Apple ID password entered again. Apps show a banner that
    /// calls [`authorize_find_my`] (not [`sign_in`]).
    #[error("Find My needs the Apple ID password")]
    FindMyAuthRequired,
    /// Any other non-2xx answer, including a 421/401 that persists after a
    /// retry although the daemon's own `/validate` still succeeds.
    #[error("HTTP {status}: {body}")]
    Http { status: u16, body: String },
    #[error("network: {0}")]
    Network(String),
    /// The service answered, but with a body this version cannot read
    /// (e.g. an HTML maintenance page instead of JSON). Not offline.
    #[error("unexpected response: {0}")]
    BadResponse(String),
    /// The host's name did not resolve, or nothing answered the connect
    /// (refused, or no answer within 10 s): most likely no network. Every
    /// other request would fail the same way, so a sync can skip its run
    /// rather than try each one.
    #[error("offline: {0}")]
    Offline(String),
    /// The daemon has an account, but the keyring, which holds its
    /// cookies, would not give them (no Secret Service, locked, prompt
    /// dismissed). Not a sign-in: unlock the keyring and try again.
    #[error("the keyring holding the iCloud session cannot be read: {0}")]
    KeyringUnavailable(String),
    /// `icloud-sessiond` could not be reached: no session bus, nothing owns
    /// (or can start) its name, no reply, a broken connection. A service
    /// unavailable; trying again later may work.
    #[error("icloud-sessiond: {0}")]
    Service(String),
    /// `icloud-sessiond` was reached and answered with a D-Bus error this
    /// crate has no variant for: a failure on the daemon's side (e.g.
    /// `…Error.Failed`), or [`ERROR_PASSWORD_REJECTED`]. `name` is the D-Bus
    /// error name, `message` its text (may be empty).
    #[error("icloud-sessiond: {}", daemon_detail(.name, .message))]
    Daemon { name: String, message: String },
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, Error>;

impl From<zbus::Error> for Error {
    fn from(e: zbus::Error) -> Error {
        match &e {
            zbus::Error::MethodError(name, _, _) if name.as_str() == ERROR_SIGN_IN_REQUIRED => Error::SignInRequired,
            zbus::Error::MethodError(name, _, _) if name.as_str() == ERROR_FIND_MY_AUTH_REQUIRED => {
                Error::FindMyAuthRequired
            }
            zbus::Error::MethodError(name, msg, _) if name.as_str() == ERROR_KEYRING_UNAVAILABLE => {
                Error::KeyringUnavailable(msg.clone().unwrap_or_default())
            }
            zbus::Error::MethodError(name, msg, _) if !is_unreachable_error_name(name.as_str()) => Error::Daemon {
                name: name.to_string(),
                message: msg.clone().unwrap_or_default(),
            },
            zbus::Error::FDO(fdo) if !is_unreachable_error_name(zbus::DBusError::name(&**fdo).as_str()) => {
                Error::Daemon {
                    name: zbus::DBusError::name(&**fdo).to_string(),
                    message: zbus::DBusError::description(&**fdo).unwrap_or_default().to_string(),
                }
            }
            // An unreachable daemon's error names, and every other zbus
            // error (no bus, I/O, a broken connection, an unreadable reply).
            _ => Error::Service(e.to_string()),
        }
    }
}

/// The daemon has no such method: it is older than the method.
fn is_unknown_method(e: &zbus::Error) -> bool {
    const UNKNOWN_METHOD: &str = "org.freedesktop.DBus.Error.UnknownMethod";
    match e {
        zbus::Error::MethodError(name, _, _) => name.as_str() == UNKNOWN_METHOD,
        zbus::Error::FDO(fdo) => matches!(**fdo, zbus::fdo::Error::UnknownMethod(_)),
        _ => false,
    }
}

fn daemon_detail<'a>(name: &'a str, message: &'a str) -> &'a str {
    if message.is_empty() { name } else { message }
}

/// The bus's own errors for a daemon it cannot reach or start, or a
/// connection that broke: not anything the daemon said.
fn is_unreachable_error_name(name: &str) -> bool {
    let Some(short) = name.strip_prefix("org.freedesktop.DBus.Error.") else {
        return false;
    };
    short.starts_with("Spawn.")
        || matches!(
            short,
            "ServiceUnknown"
                | "NameHasNoOwner"
                | "NoReply"
                | "TimedOut"
                | "Timeout"
                | "NoServer"
                | "NoNetwork"
                | "Disconnected"
                | "IOError"
                | "BadAddress"
                | "AuthFailed"
                | "AddressInUse"
                | "LimitsExceeded"
                | "NoMemory"
        )
}

impl From<zbus::fdo::Error> for Error {
    fn from(e: zbus::fdo::Error) -> Error {
        Error::from(zbus::Error::from(e))
    }
}

/// The `webservices` map from `/validate`, e.g. `ckdatabasews`, `findme`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Webservices {
    pub urls: HashMap<String, String>,
}

impl Webservices {
    pub fn url(&self, key: &str) -> Option<&str> {
        self.urls.get(key).map(String::as_str)
    }
}

#[derive(Debug, Clone)]
pub struct Response {
    pub status: u16,
    pub body: Vec<u8>,
}

impl Response {
    pub fn json<T: serde::de::DeserializeOwned>(&self) -> Result<T> {
        serde_json::from_slice(&self.body).map_err(|e| Error::BadResponse(format!("bad JSON: {e}")))
    }
}

/// The daemon's properties in one value.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Status {
    pub signed_in: bool,
    pub apple_id: Option<String>,
    /// The account's name as Apple has it; `None` when unknown, signed
    /// out, or when the daemon predates it.
    pub full_name: Option<String>,
    pub dsid: Option<String>,
    /// Unix seconds when the X-APPLE-WEBAUTH-TOKEN cookie expires; `None`
    /// for a session-only cookie or when unknown.
    pub expires_at: Option<u64>,
    /// The sign-in window is open (also while authorizing Find My).
    pub signing_in: bool,
    /// Find My was authorized with [`authorize_find_my`] and has not asked
    /// for the password again since. False when the daemon predates it.
    pub find_my_authorized: bool,
    /// The Apple ID password is stored in the keyring, so the daemon
    /// re-authorizes Find My by itself (`icloud auth password add`).
    /// False when signed out, or when the daemon predates it.
    pub find_my_password_stored: bool,
    /// Why the account was last signed out, worded for a sign-in banner
    /// (e.g. "Apple ended the iCloud session (…)"); `None` while signed
    /// in, before anyone ever signed in, or when the daemon predates it.
    pub sign_out_reason: Option<String>,
}

/// "sign in to iCloud required", with why when the daemon says (one
/// D-Bus round trip): "sign in to iCloud required: {reason}". For a
/// command line reporting [`Error::SignInRequired`], which carries no
/// reason. Never a reason in mock mode.
pub fn sign_in_required_message() -> String {
    let reason = status().ok().filter(|s| !s.signed_in).and_then(|s| s.sign_out_reason);
    output::sign_in_message(reason.as_deref())
}

/// The mock base URL when mock mode is on (`ICLOUD_SESSION_MOCK` set to
/// anything but empty or `0`), without a trailing slash.
pub fn mock_url() -> Option<String> {
    let on = std::env::var("ICLOUD_SESSION_MOCK").is_ok_and(|v| !v.is_empty() && v != "0");
    on.then(|| {
        std::env::var("ICLOUD_SESSION_MOCK_URL")
            .ok()
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| DEFAULT_MOCK_URL.to_string())
            .trim_end_matches('/')
            .to_string()
    })
}

fn mock_status() -> Status {
    Status {
        signed_in: true,
        apple_id: Some(MOCK_APPLE_ID.to_string()),
        full_name: Some(MOCK_FULL_NAME.to_string()),
        dsid: Some(MOCK_DSID.to_string()),
        expires_at: Some(time::now_secs() + 30 * 24 * 3600),
        signing_in: false,
        find_my_authorized: true,
        find_my_password_stored: false,
        sign_out_reason: None,
    }
}

// ------------------------------------------------------------------ D-Bus

#[zbus::proxy(
    interface = "io.github.ferdousbhai.ICloudSession",
    default_service = "io.github.ferdousbhai.ICloudSession",
    default_path = "/io/github/ferdousbhai/ICloudSession"
)]
trait Daemon {
    #[zbus(name = "Session")]
    fn session(&self) -> zbus::Result<SessionReply>;
    fn merge_cookies(&self, set_cookies: &[&str]) -> zbus::Result<()>;
    fn merge_cookies_for(&self, dsid: &str, set_cookies: &[&str]) -> zbus::Result<()>;
    fn report_sign_in_required(&self) -> zbus::Result<bool>;
    fn report_find_my_auth_required(&self) -> zbus::Result<bool>;
    #[zbus(name = "FindMySession")]
    fn find_my_session(&self) -> zbus::Result<(String, HashMap<String, String>)>;
    fn merge_find_my_cookies(&self, set_cookies: &[&str]) -> zbus::Result<()>;
    fn merge_find_my_cookies_for(&self, dsid: &str, set_cookies: &[&str]) -> zbus::Result<()>;
    fn sign_in(&self) -> zbus::Result<()>;
    fn authorize_find_my(&self) -> zbus::Result<()>;
    fn sign_out(&self) -> zbus::Result<()>;
}

async fn proxy(conn: &Connection) -> zbus::Result<DaemonProxy<'static>> {
    DaemonProxy::builder(conn)
        .cache_properties(zbus::proxy::CacheProperties::No)
        .build()
        .await
}

/// One call to the daemon, made on this thread: the D-Bus API is async, this crate's is blocking.
fn call<T>(conn: &Connection, f: impl AsyncFnOnce(&DaemonProxy<'static>) -> zbus::Result<T>) -> zbus::Result<T> {
    zbus::block_on(async { f(&proxy(conn).await?).await })
}

fn session_bus() -> Result<Connection> {
    Ok(zbus::block_on(Connection::session())?)
}

fn read_status(conn: &Connection) -> Result<Status> {
    Ok(status_from(&read_props(conn)?))
}

/// Every property of the daemon, one `GetAll`.
fn read_props(conn: &Connection) -> Result<HashMap<String, OwnedVariant>> {
    Ok(zbus::block_on(async {
        let props = zbus::fdo::PropertiesProxy::builder(conn)
            .destination(BUS_NAME)
            .path(OBJECT_PATH)
            .cache_properties(zbus::proxy::CacheProperties::No)
            .build()
            .await?;
        props
            .get_all(zbus::names::InterfaceName::from_static_str_unchecked(INTERFACE))
            .await
    })?)
}

fn status_from(all: &HashMap<String, OwnedVariant>) -> Status {
    let bool_of = |k: &str| all.get(k).and_then(|v| bool::try_from(v).ok()).unwrap_or(false);
    let str_of = |k: &str| {
        all.get(k)
            .and_then(|v| <&str>::try_from(v).ok())
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    Status {
        signed_in: bool_of("SignedIn"),
        apple_id: str_of("AppleId"),
        full_name: str_of("FullName"),
        dsid: str_of("Dsid"),
        expires_at: all
            .get("ExpiresAt")
            .and_then(|v| u64::try_from(v).ok())
            .filter(|&t| t > 0),
        signing_in: bool_of("SigningIn"),
        find_my_authorized: bool_of("FindMyAuthorized"),
        find_my_password_stored: bool_of("FindMyPasswordStored"),
        sign_out_reason: str_of("SignOutReason"),
    }
}

/// Asks the daemon to open its sign-in window (no-op if already open).
/// Returns at once; the outcome arrives as [`Status`] changes ([`watch`]).
/// In mock mode it tells the fake server instead
/// (`POST {mock url}/mock/reauthenticate`), which signs its account back in.
pub fn sign_in() -> Result<()> {
    if let Some(base) = mock_url() {
        Session::mock(&base).post_json(&format!("{base}/mock/reauthenticate"), &serde_json::json!({}))?;
        return Ok(());
    }
    sign_in_on(&session_bus()?)
}

/// [`sign_in`] on a given bus connection.
pub fn sign_in_on(conn: &Connection) -> Result<()> {
    Ok(call(conn, async |d| d.sign_in().await)?)
}

/// Asks the daemon to open its sign-in window on Find My, where Apple asks
/// for the Apple ID password before Find My answers (no-op if a window is
/// already open). Returns at once; `signing_in` is true while the window is
/// open, and `find_my_authorized` turns true once it is done ([`watch`]).
/// What it captures is kept as a separate Find My session, used for the
/// `findme` host only; the main session is untouched. Signed out, no
/// window opens: [`Error::SignInRequired`] ([`sign_in`] first).
pub fn authorize_find_my() -> Result<()> {
    if mock_url().is_some() {
        return Ok(());
    }
    authorize_find_my_on(&session_bus()?)
}

/// [`authorize_find_my`] on a given bus connection.
pub fn authorize_find_my_on(conn: &Connection) -> Result<()> {
    Ok(call(conn, async |d| d.authorize_find_my().await)?)
}

/// Forgets the account and the sign-in window's WebKit profile.
pub fn sign_out() -> Result<()> {
    if mock_url().is_some() {
        return Ok(());
    }
    sign_out_on(&session_bus()?)
}

/// [`sign_out`] on a given bus connection.
pub fn sign_out_on(conn: &Connection) -> Result<()> {
    Ok(call(conn, async |d| d.sign_out().await)?)
}

/// The daemon's properties, one D-Bus round trip (starts the daemon if needed).
pub fn status() -> Result<Status> {
    if mock_url().is_some() {
        return Ok(mock_status());
    }
    status_on(&session_bus()?)
}

/// [`status`] on a given bus connection.
pub fn status_on(conn: &Connection) -> Result<Status> {
    read_status(conn)
}

/// Tells `icloud-sessiond` that iCloud refused the sign-in so it checks the
/// session with Apple (signing everyone out if it is gone) and answers
/// whether it still works. False in mock mode.
pub fn report_sign_in_required() -> Result<bool> {
    if mock_url().is_some() {
        return Ok(false);
    }
    Ok(call(&session_bus()?, async |d| d.report_sign_in_required().await)?)
}

/// A blocking iterator yielding the new [`Status`] after every change.
/// It also notices the daemon going away or being restarted, and then
/// yields the status re-read from the new instance (D-Bus activation
/// starts one), with `signing_in` false if none can be reached.
/// Run it on its own thread. In mock mode it never yields.
pub fn watch() -> Result<Watch> {
    if mock_url().is_some() {
        return Ok(Watch { inner: None });
    }
    watch_on(&session_bus()?)
}

/// How long [`watch_forever`] waits before reconnecting at first, and at most.
const WATCH_RETRY_MIN: Duration = Duration::from_secs(2);
const WATCH_RETRY_MAX: Duration = Duration::from_secs(60);

/// An event from [`Watch::next_event`] or [`watch_forever_events`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchEvent {
    /// Authoritative sign-in status read from `icloud-sessiond`.
    Status(Status),
    /// Authoritative status was lost (daemon refresh failed or the bus
    /// connection closed); callers must not treat a previously confirmed
    /// account as active until a fresh [`WatchEvent::Status`] arrives.
    Unavailable,
}

/// Calls `f` with the status on every (re)connect to the daemon, then after
/// every change, until `f` returns false. A [`watch`] outlives
/// icloud-sessiond exiting when idle or being restarted, and ends only when
/// its bus connection closes; this then opens it again, which
/// D-Bus-activates the daemon, after 2 s, doubling up to 60 s while the
/// bus or the daemon cannot be reached. An outage is reported once on
/// stderr. Blocks: run it on its own thread. In mock mode it returns at once.
pub fn watch_forever(mut f: impl FnMut(Status) -> bool) {
    watch_forever_events(|event| match event {
        WatchEvent::Status(status) => f(status),
        WatchEvent::Unavailable => true,
    });
}

/// Like [`watch_forever`], but also reports [`WatchEvent::Unavailable`]
/// whenever authoritative status is lost (a failed daemon refresh, a closed
/// bus, or an unreachable daemon) and delivers a fresh [`WatchEvent::Status`]
/// once authoritative status is re-established. Blocks: run it on its own
/// thread. In mock mode it returns at once.
pub fn watch_forever_events(mut f: impl FnMut(WatchEvent) -> bool) {
    if mock_url().is_some() {
        return;
    }
    watch_loop_with(
        || {
            let mut w = watch()?;
            let first = w.current().cloned();
            let updates = std::iter::from_fn(move || w.next_event());
            Ok((first, updates))
        },
        std::thread::sleep,
        &mut f,
    );
}

fn watch_loop_with<W>(
    mut connect: impl FnMut() -> Result<(Option<Status>, W)>,
    mut sleep: impl FnMut(Duration),
    f: &mut impl FnMut(WatchEvent) -> bool,
) where
    W: Iterator<Item = WatchEvent>,
{
    let (mut retry, mut reported, mut unavailable_sent) = (WATCH_RETRY_MIN, false, false);
    loop {
        let started = Instant::now();
        match connect() {
            Ok((first, updates)) => {
                reported = false;
                if let Some(status) = first {
                    unavailable_sent = false;
                    if !f(WatchEvent::Status(status)) {
                        return;
                    }
                }
                for event in updates {
                    match event {
                        WatchEvent::Status(status) => {
                            unavailable_sent = false;
                            if !f(WatchEvent::Status(status)) {
                                return;
                            }
                        }
                        WatchEvent::Unavailable => {
                            if !unavailable_sent {
                                unavailable_sent = true;
                                if !f(WatchEvent::Unavailable) {
                                    return;
                                }
                            }
                        }
                    }
                }
                // The watch stream ended (e.g. bus connection closed): stop
                // treating the prior status as authoritative until reconnect.
                if !unavailable_sent {
                    unavailable_sent = true;
                    if !f(WatchEvent::Unavailable) {
                        return;
                    }
                }
            }
            Err(e) => {
                if !reported {
                    reported = true;
                    eprintln!("icloud-session: sign-in status unavailable: {e}");
                }
                if !unavailable_sent {
                    unavailable_sent = true;
                    if !f(WatchEvent::Unavailable) {
                        return;
                    }
                }
            }
        }
        // A watch that lasted a while ended normally: reconnect promptly.
        if started.elapsed() > WATCH_RETRY_MAX {
            retry = WATCH_RETRY_MIN;
        }
        sleep(retry);
        retry = (retry * 2).min(WATCH_RETRY_MAX);
    }
}

/// [`watch`] on a given bus connection.
pub fn watch_on(conn: &Connection) -> Result<Watch> {
    // Subscribe before reading, so no change falls between the two.
    let (changes, owners) = zbus::block_on(async {
        let props = zbus::fdo::PropertiesProxy::builder(conn)
            .destination(BUS_NAME)
            .path(OBJECT_PATH)
            .cache_properties(zbus::proxy::CacheProperties::No)
            .build()
            .await?;
        let changes = props.receive_properties_changed().await?;
        let dbus = zbus::fdo::DBusProxy::new(conn).await?;
        let owners = dbus.receive_name_owner_changed_with_args(&[(0, BUS_NAME)]).await?;
        Ok::<_, zbus::Error>((changes, owners))
    })?;
    let props = read_props(conn)?;
    Ok(Watch {
        inner: Some(WatchInner {
            conn: conn.clone(),
            changes: Some(changes),
            owners: Some(owners),
            state: WatchState::new(props),
        }),
    })
}

/// See [`watch`].
pub struct Watch {
    inner: Option<WatchInner>,
}

enum Event {
    Changed(zbus::fdo::PropertiesChanged),
    /// The daemon left the bus.
    OwnerGone,
    /// A daemon took the name. It announces every property right after,
    /// so nothing is read here while status is already authoritative: a read
    /// now would see the state as of now, and older changes still queued
    /// behind this event would then be replayed on top of it (a closed window
    /// reported open again). When authoritative status was previously lost,
    /// we re-read immediately so callers recover even if the daemon starts
    /// with unchanged properties.
    OwnerAppeared,
}

enum WatchInput {
    OwnerGone,
    OwnerAppeared,
    Changed {
        changed: Vec<(String, OwnedVariant)>,
        invalidated: bool,
    },
}

struct WatchState {
    /// The daemon's properties as last heard, and the authoritative status
    /// they make (`None` when a daemon refresh failed and status is unknown).
    props: HashMap<String, OwnedVariant>,
    last: Option<Status>,
}

impl WatchState {
    fn new(props: HashMap<String, OwnedVariant>) -> Self {
        let last = Some(status_from(&props));
        Self { props, last }
    }

    fn invalidate(&mut self) -> Option<WatchEvent> {
        self.props.clear();
        self.last.take().map(|_| WatchEvent::Unavailable)
    }

    fn apply(
        &mut self,
        input: WatchInput,
        refresh: impl FnOnce() -> Result<HashMap<String, OwnedVariant>>,
    ) -> Option<WatchEvent> {
        match input {
            WatchInput::OwnerAppeared => {
                if self.last.is_some() {
                    return None;
                }
                let fresh = refresh().ok()?;
                self.props = fresh;
            }
            WatchInput::OwnerGone => match refresh() {
                Ok(fresh) => self.props = fresh,
                Err(_) => return self.invalidate(),
            },
            WatchInput::Changed { changed, invalidated } => {
                if self.last.is_none() || invalidated {
                    match refresh() {
                        Ok(fresh) => self.props = fresh,
                        Err(_) => return self.invalidate(),
                    }
                } else {
                    for (name, value) in changed {
                        self.props.insert(name, value);
                    }
                }
            }
        }
        let next = status_from(&self.props);
        if self.last.as_ref() != Some(&next) {
            self.last = Some(next.clone());
            Some(WatchEvent::Status(next))
        } else {
            None
        }
    }
}

struct WatchInner {
    conn: Connection,
    changes: Option<zbus::fdo::PropertiesChangedStream>,
    owners: Option<zbus::fdo::NameOwnerChangedStream>,
    state: WatchState,
}

impl WatchInner {
    async fn next_event(&mut self) -> Option<Event> {
        std::future::poll_fn(|cx| {
            if let Some(changes) = self.changes.as_mut() {
                match Pin::new(changes).poll_next(cx) {
                    Poll::Ready(Some(sig)) => return Poll::Ready(Some(Event::Changed(sig))),
                    Poll::Ready(None) => self.changes = None,
                    Poll::Pending => {}
                }
            }
            if let Some(owners) = self.owners.as_mut() {
                match Pin::new(owners).poll_next(cx) {
                    Poll::Ready(Some(sig)) => {
                        let ev = match sig.args() {
                            Ok(args) if args.new_owner().is_some() => Event::OwnerAppeared,
                            _ => Event::OwnerGone,
                        };
                        return Poll::Ready(Some(ev));
                    }
                    Poll::Ready(None) => self.owners = None,
                    Poll::Pending => {}
                }
            }
            if self.changes.is_none() || self.owners.is_none() {
                Poll::Ready(None)
            } else {
                Poll::Pending
            }
        })
        .await
    }
}

impl Watch {
    /// The authoritative status as of the last yielded change (or the start of
    /// the watch), or `None` while status is unavailable.
    pub fn current(&self) -> Option<&Status> {
        self.inner.as_ref().and_then(|w| w.state.last.as_ref())
    }

    /// Waits for the next authoritative status change or unavailability event,
    /// returning `None` when the bus connection closes (or in mock mode).
    pub fn next_event(&mut self) -> Option<WatchEvent> {
        let w = self.inner.as_mut()?;
        loop {
            let input = match zbus::block_on(w.next_event())? {
                Event::OwnerAppeared => WatchInput::OwnerAppeared,
                Event::OwnerGone => WatchInput::OwnerGone,
                Event::Changed(signal) => {
                    let Ok(args) = signal.args() else { continue };
                    if args.interface_name().as_str() != INTERFACE {
                        continue;
                    }
                    let changed = args
                        .changed_properties()
                        .iter()
                        .filter_map(|(name, value)| OwnedVariant::try_from(value).ok().map(|v| (name.to_string(), v)))
                        .collect();
                    WatchInput::Changed {
                        changed,
                        invalidated: !args.invalidated_properties().is_empty(),
                    }
                }
            };
            if let Some(ev) = w.state.apply(input, || read_props(&w.conn)) {
                return Some(ev);
            }
        }
    }
}

impl Iterator for Watch {
    type Item = Status;

    fn next(&mut self) -> Option<Status> {
        match self.next_event()? {
            WatchEvent::Status(status) => Some(status),
            // No daemon to ask: its window went with it and the prior account
            // can no longer be treated as confirmed.
            WatchEvent::Unavailable => Some(status_from(&HashMap::new())),
        }
    }
}

// ---------------------------------------------------------------- Session

/// A signed-in account, as the daemon hands it out. Cheap to clone and
/// safe to share between threads; every call is blocking.
#[derive(Clone)]
pub struct Session {
    inner: Arc<Inner>,
}

struct Inner {
    /// `None` in mock mode.
    conn: Option<Connection>,
    mock_url: Option<String>,
    /// Only set by [`Session::connect_on_http_fixture`] (`testing` feature):
    /// allows plaintext HTTP to loopback hosts for daemon integration tests
    /// while keeping production builds strictly HTTPS-only.
    #[cfg(feature = "testing")]
    http_loopback: bool,
    agent: ureq::Agent,
    cached: Mutex<Option<(Instant, Snapshot)>>,
    /// The daemon's `FindMySession()`, until Find My sets cookies, refuses
    /// it, or the snapshot is dropped.
    find_my: Mutex<Option<(String, HashMap<String, String>)>>,
    apple_id: String,
    dsid: String,
}

type Origin = (String, String, Option<u16>);

/// One `Session()` answer.
#[derive(Clone)]
struct Snapshot {
    cookie: String,
    params: HashMap<String, String>,
    webservices: HashMap<String, String>,
    service_origins: std::collections::HashSet<Origin>,
    find_my_origin: Option<Origin>,
}

impl Snapshot {
    fn new(cookie: String, params: HashMap<String, String>, webservices: HashMap<String, String>) -> Self {
        let service_origins = webservices.values().filter_map(|s| origin(s)).collect();
        let find_my_origin = webservices.get("findme").and_then(|s| origin(s));
        Snapshot {
            cookie,
            params,
            webservices,
            service_origins,
            find_my_origin,
        }
    }

    fn is_session_origin(&self, o: &Origin, allow_http_loopback: bool, mock_origin: Option<&Origin>) -> bool {
        let (scheme, host, _) = o;
        if scheme == "https"
            && (host == "icloud.com"
                || host.ends_with(".icloud.com")
                || host == "icloud.com.cn"
                || host.ends_with(".icloud.com.cn"))
        {
            return true;
        }
        if mock_origin.is_some_and(|m| m == o) {
            return true;
        }
        if !scheme_allowed(scheme, host, allow_http_loopback) {
            return false;
        }
        self.service_origins.contains(o)
    }

    fn is_find_my_origin(&self, o: &Origin, allow_http_loopback: bool) -> bool {
        self.find_my_origin
            .as_ref()
            .is_some_and(|f| scheme_allowed(&f.0, &f.1, allow_http_loopback) && f == o)
    }
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("dsid", &self.inner.dsid)
            .field("mock", &self.inner.mock_url.is_some())
            .finish()
    }
}

/// An answer, its body still to read.
type HttpResponse = ureq::http::Response<ureq::Body>;

enum Sent {
    Ok(Box<HttpResponse>),
    Unauthorized {
        status: u16,
        body: String,
    },
    /// HTTP 450 from a session host, with the cookie header it was sent.
    FindMyAuth {
        cookie: String,
    },
    /// HTTP 429 / 503 backpressure, eligible for bounded jittered retry.
    Transient {
        status: u16,
        body: String,
        retry_after: Option<Duration>,
    },
}

/// Outcome of `send_retrying_transient` once any 429 / 503 retries have settled.
enum Settled {
    Ok(Box<HttpResponse>),
    Unauthorized { status: u16, body: String },
    FindMyAuth { cookie: String },
}

/// The request a public method asked for, before cookies and params.
struct Request<'a> {
    method: &'a str,
    url: &'a str,
    content_type: Option<&'a str>,
    body: Body<'a>,
    client_params: bool,
    accept: &'a str,
    /// More headers, after the ones every request carries.
    headers: &'a [(&'a str, &'a str)],
}

#[derive(Clone, Copy)]
enum Body<'a> {
    None,
    Bytes(&'a [u8]),
    /// Streamed from the file, opened afresh for every attempt.
    File(&'a Path),
}

impl Session {
    /// Whether `self` and `other` share the same underlying session handle.
    pub fn same_session(&self, other: &Session) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }

    /// Connects to `icloud-sessiond` on the session bus (D-Bus activates it)
    /// and fetches the session. `SignInRequired` when signed out.
    /// In mock mode ([`mock_url`]), a fake session and no D-Bus.
    pub fn connect() -> Result<Session> {
        match mock_url() {
            Some(base) => Ok(Session::mock(&base)),
            None => Session::connect_on(&session_bus()?),
        }
    }

    /// [`Session::connect`] on a given bus connection. Always requires HTTPS.
    pub fn connect_on(conn: &Connection) -> Result<Session> {
        Session::connect_on_inner(conn, false)
    }

    /// [`Session::connect_on`] allowing plaintext HTTP to loopback hosts alone,
    /// for daemon integration tests running against a local fake server.
    #[cfg(feature = "testing")]
    pub fn connect_on_http_fixture(conn: &Connection) -> Result<Session> {
        Session::connect_on_inner(conn, true)
    }

    fn connect_on_inner(conn: &Connection, http_loopback: bool) -> Result<Session> {
        let status = read_status(conn)?;
        if !status.signed_in {
            return Err(Error::SignInRequired);
        }
        let session = Session::new(
            Some(conn.clone()),
            None,
            http_loopback,
            status.apple_id.unwrap_or_default(),
            status.dsid.unwrap_or_default(),
        );
        session.snapshot()?;
        Ok(session)
    }

    /// Drops the in-process session and Find My caches, for daemon integration
    /// tests exercising a cache miss after an account switch.
    #[cfg(feature = "testing")]
    pub fn drop_cache(&self) {
        self.forget_snapshot();
    }

    /// A mock session sending everything to `base_url` (what
    /// `ICLOUD_SESSION_MOCK=1` gives [`Session::connect`]). Holds no D-Bus
    /// connection and no credentials.
    pub fn mock(base_url: &str) -> Session {
        Session::new(
            None,
            Some(base_url.trim_end_matches('/').to_string()),
            false,
            MOCK_APPLE_ID.to_string(),
            MOCK_DSID.to_string(),
        )
    }

    fn new(
        conn: Option<Connection>,
        mock_url: Option<String>,
        http_loopback: bool,
        apple_id: String,
        dsid: String,
    ) -> Session {
        #[cfg(not(feature = "testing"))]
        let _ = http_loopback;
        let agent = ureq::Agent::config_builder()
            // A connect that takes longer is a network that is down: fail
            // with `Offline` rather than sit for long.
            .timeout_connect(Some(Duration::from_secs(10)))
            .timeout_per_read(Some(Duration::from_secs(120)))
            .timeout_per_write(Some(Duration::from_secs(120)))
            // Apps download in parallel (thumbnails, attachments): keep an
            // idle connection per worker rather than ureq's default of three
            // per host, so a burst reuses its TLS connections.
            .max_idle_connections(100)
            .max_idle_connections_per_host(8)
            .user_agent(concat!("icloud-session/", env!("CARGO_PKG_VERSION")))
            .tls_config(tls())
            // Redirects are handled explicitly in `send_once` so every hop is
            // checked for HTTPS and session-host scope before sending cookies.
            .max_redirects(0)
            // An error status is answered here (its body read, a 421 judged), and no proxy is taken from the
            // environment.
            .http_status_as_error(false)
            .proxy(None)
            .build()
            .into();
        Session {
            inner: Arc::new(Inner {
                conn,
                mock_url,
                #[cfg(feature = "testing")]
                http_loopback,
                agent,
                cached: Mutex::new(None),
                find_my: Mutex::new(None),
                apple_id,
                dsid,
            }),
        }
    }

    pub fn apple_id(&self) -> &str {
        &self.inner.apple_id
    }

    pub fn dsid(&self) -> &str {
        &self.inner.dsid
    }

    fn mock_url(&self) -> Option<&str> {
        self.inner.mock_url.as_deref()
    }

    fn allow_http_loopback(&self) -> bool {
        #[cfg(feature = "testing")]
        {
            self.inner.http_loopback
        }
        #[cfg(not(feature = "testing"))]
        {
            false
        }
    }

    /// The daemon's `Session()`, reused in-process for up to
    /// [`SESSION_CACHE_TTL`], dropped after any cookie rotation.
    /// `SignInRequired` once the daemon holds a different account.
    fn snapshot(&self) -> Result<Snapshot> {
        if let Some(base) = self.mock_url() {
            let params = ["clientBuildNumber", "clientMasteringNumber", "clientId"]
                .map(|k| (k.to_string(), "mock".to_string()))
                .into();
            return Ok(Snapshot::new(String::new(), params, mock_webservices(base)));
        }
        let mut cached = self.inner.cached.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((at, snap)) = cached.as_ref()
            && at.elapsed() < SESSION_CACHE_TTL
        {
            return Ok(snap.clone());
        }
        let conn = self.inner.conn.as_ref().expect("a real session has a connection");
        let (cookie, params, webservices) = call(conn, async |d| d.session().await)?;
        // The cookies must belong to the account this Session was made for:
        // after a sign-out and a sign-in as someone else, they would go out
        // with the old dsid. Read after the reply, so a switch in between
        // is caught too. The app connects again for the new account.
        if !self.is_the_daemons_account(conn)? {
            *cached = None;
            return Err(Error::SignInRequired);
        }
        let snap = Snapshot::new(cookie, params, webservices);
        *cached = Some((Instant::now(), snap.clone()));
        Ok(snap)
    }

    /// Whether the daemon is signed in as the account this Session was
    /// made for.
    fn is_the_daemons_account(&self, conn: &Connection) -> Result<bool> {
        let now = read_status(conn)?;
        Ok(now.signed_in && now.dsid.as_deref() == Some(self.inner.dsid.as_str()))
    }

    /// Hands `Set-Cookie`s Apple answered this account with to the daemon
    /// (`find_my`: for its Find My jar), naming the account. This answer
    /// was sent with a snapshot that may be minutes old: after a sign-out
    /// and a sign-in as someone else the daemon merges nothing into their
    /// jar, and this is `SignInRequired` with the snapshot dropped.
    fn merge(&self, conn: &Connection, find_my: bool, set_cookies: &[&str]) -> Result<()> {
        let daemon = zbus::block_on(proxy(conn))?;
        let dsid = self.inner.dsid.as_str();
        let merged = zbus::block_on(async {
            if find_my {
                daemon.merge_find_my_cookies_for(dsid, set_cookies).await
            } else {
                daemon.merge_cookies_for(dsid, set_cookies).await
            }
        });
        let merged = match merged {
            // A daemon from before the methods that name the account (it
            // merges into whatever account it holds): ask who that is
            // first, which leaves only the moment between the two calls.
            Err(e) if is_unknown_method(&e) => match self.is_the_daemons_account(conn) {
                Ok(true) if find_my => zbus::block_on(daemon.merge_find_my_cookies(set_cookies)).map_err(Error::from),
                Ok(true) => zbus::block_on(daemon.merge_cookies(set_cookies)).map_err(Error::from),
                Ok(false) => Err(Error::SignInRequired),
                Err(e) => Err(e),
            },
            merged => merged.map_err(Error::from),
        };
        if matches!(merged, Err(Error::SignInRequired)) {
            self.forget_snapshot();
        }
        merged
    }

    fn forget_snapshot(&self) {
        *self.inner.cached.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.forget_find_my();
    }

    fn forget_find_my(&self) {
        *self.inner.find_my.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// Updates only the matching in-memory cookie jar (`find_my` or main
    /// `cached`) after a successful D-Bus `merge()`, avoiding unnecessary D-Bus
    /// round-trips on the next request and keeping Find My's cached jar intact
    /// when non-Find-My cookies rotate.
    fn apply_set_cookies(&self, find_my: bool, set_cookies: &[&str]) {
        let now = time::now_secs();
        if find_my {
            let mut cached = self.inner.find_my.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((cookie, _)) = cached.as_mut() {
                *cookie = merge_cookie_header(cookie, set_cookies, now);
            }
        } else {
            let mut cached = self.inner.cached.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((_, snap)) = cached.as_mut() {
                snap.cookie = merge_cookie_header(&snap.cookie, set_cookies, now);
            }
        }
    }

    /// The daemon's `FindMySession()`, reused until dropped.
    /// `SignInRequired` once the daemon holds a different account: its
    /// Find My jar is not ours to send (the snapshot may still be cached).
    fn find_my_jar(&self, conn: &Connection) -> Result<(String, HashMap<String, String>)> {
        {
            let mut cached = self.inner.find_my.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(jar) = cached.as_ref() {
                return Ok(jar.clone());
            }
            let jar = call(conn, async |d| d.find_my_session().await)?;
            // Read after the reply, as `snapshot` does.
            if self.is_the_daemons_account(conn)? {
                *cached = Some(jar.clone());
                return Ok(jar);
            }
        }
        self.forget_snapshot();
        Err(Error::SignInRequired)
    }

    /// The `webservices` map from the daemon's last `/validate`
    /// (it revalidates when that is older than 10 minutes, in the
    /// background unless it is older than 6 hours).
    pub fn webservices(&self) -> Result<Webservices> {
        Ok(Webservices {
            urls: self.snapshot()?.webservices,
        })
    }

    /// GET with the cookie header, `Origin`/`Referer: https://www.icloud.com`,
    /// and the client query params (clientBuildNumber, clientMasteringNumber,
    /// clientId, dsid) appended unless the URL has them. `Set-Cookie`s go
    /// back to the daemon. 421/401 → the daemon confirms with Apple:
    /// signed out → `SignInRequired`; still signed in → one retry with the
    /// fresh jar. Requests to the `findme` host carry the Find My jar from
    /// `FindMySession()` instead (`FindMyAuthRequired` when there is none),
    /// its `Set-Cookie`s go to `MergeFindMyCookiesFor`, and its 450 (or
    /// 421/401) → `ReportFindMyAuthRequired`: one retry if the daemon signed
    /// in to Find My again with the stored password, else `FindMyAuthRequired`.
    /// Other non-2xx → `Http`.
    pub fn get(&self, url: &str) -> Result<Response> {
        self.request(Request {
            method: "GET",
            url,
            content_type: None,
            body: Body::None,
            client_params: true,
            accept: "application/json",
            headers: &[],
        })
    }

    /// POST a JSON body, same behaviour as [`Session::get`].
    pub fn post_json(&self, url: &str, body: &serde_json::Value) -> Result<Response> {
        let bytes = serde_json::to_vec(body).map_err(|e| Error::Network(format!("cannot encode JSON: {e}")))?;
        self.request(Request {
            method: "POST",
            url,
            content_type: Some("application/json"),
            body: Body::Bytes(&bytes),
            client_params: true,
            accept: "application/json",
            headers: &[],
        })
    }

    /// POST a file's contents with a content type, streamed from disk
    /// rather than read into memory (large uploads). Same behaviour as
    /// [`Session::get`], including the one retry after a 421/401,
    /// which reads the file again from the start.
    pub fn post_file(&self, url: &str, content_type: &str, path: &Path) -> Result<Response> {
        self.request(Request {
            method: "POST",
            url,
            content_type: Some(content_type),
            body: Body::File(path),
            client_params: true,
            accept: "application/json",
            headers: &[],
        })
    }

    /// POST bytes to an upload URL a service handed out (a CloudKit asset
    /// upload): cookies attached, no client params appended, as
    /// [`Session::download`] fetches such a URL. Non-2xx → `Http`.
    pub fn upload_bytes(&self, url: &str, content_type: &str, bytes: &[u8]) -> Result<Response> {
        self.request(Request {
            method: "POST",
            url,
            content_type: Some(content_type),
            body: Body::Bytes(bytes),
            client_params: false,
            accept: "application/json",
            headers: &[],
        })
    }

    /// POST bytes of any content type with more headers, same behaviour as [`Session::post_json`] (cookies,
    /// client params, the 421/401 handling). For a service that does not speak JSON: iCloud's push registry
    /// takes protobuf.
    pub fn post_bytes(&self, url: &str, content_type: &str, headers: &[(&str, &str)], body: &[u8]) -> Result<Response> {
        self.request(Request {
            method: "POST",
            url,
            content_type: Some(content_type),
            body: Body::Bytes(body),
            client_params: true,
            accept: "*/*",
            headers,
        })
    }

    fn request(&self, request: Request<'_>) -> Result<Response> {
        let response = self.send(&request)?;
        let status = response.status().as_u16();
        let body = read_limited(response, MAX_BODY, "reading response")?;
        Ok(Response { status, body })
    }

    /// Streams a URL to `dest` (written to a temp file, fsynced, renamed on
    /// success), creating `dest`'s parent directories as needed. Returns
    /// bytes written. Cookies attached; no client params appended. For
    /// files that must survive a crash (originals, a user's attachments);
    /// [`Session::download_cache`] skips the fsync for files that can be
    /// fetched again.
    pub fn download(&self, url: &str, dest: &Path) -> Result<u64> {
        self.download_to(url, dest, true)
    }

    /// [`Session::download`] without the fsync, for cache files (thumbnails,
    /// previews): still a temp file renamed into place, so `dest` is never
    /// half-written, but after a crash it may be missing or empty and the
    /// caller fetches it again.
    pub fn download_cache(&self, url: &str, dest: &Path) -> Result<u64> {
        self.download_to(url, dest, false)
    }

    /// GET a URL into memory, as [`Session::download`] fetches it (cookies
    /// attached, no client params appended), without a temp file. A body
    /// over 32 MiB is [`Error::BadResponse`]: download larger files.
    pub fn get_bytes(&self, url: &str) -> Result<Vec<u8>> {
        read_limited(self.send_download(url)?, MAX_BYTES, "download interrupted")
    }

    /// A GET for a file: cookies attached, no client params appended.
    fn send_download(&self, url: &str) -> Result<HttpResponse> {
        self.send(&Request {
            method: "GET",
            url,
            content_type: None,
            body: Body::None,
            client_params: false,
            accept: "*/*",
            headers: &[],
        })
    }

    fn download_to(&self, url: &str, dest: &Path, durable: bool) -> Result<u64> {
        let response = self.send_download(url)?;
        if let Some(parent) = dest.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent)?;
        }
        let tmp = temp_sibling(dest);
        let result = (|| -> Result<u64> {
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o644)
                .open(&tmp)?;
            let mut reader = response.into_body().into_reader();
            let mut buf = [0u8; 64 * 1024];
            let mut written = 0u64;
            loop {
                let n = reader
                    .read(&mut buf)
                    .map_err(|e| Error::Network(format!("download interrupted: {e}")))?;
                if n == 0 {
                    break;
                }
                file.write_all(&buf[..n])?;
                written += n as u64;
            }
            file.flush()?;
            if durable {
                file.sync_all()?;
            }
            fs::rename(&tmp, dest)?;
            Ok(written)
        })();
        if result.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        result
    }

    /// Sends one request. Returns the 2xx response after handing its
    /// `Set-Cookie`s to the daemon; maps every other status. Transient
    /// 429/503 responses are retried up to [`MAX_TRANSIENT_RETRIES`] times with
    /// jittered backoff (honoring `Retry-After` up to [`MAX_RETRY_AFTER`]). On
    /// 421/401 from an icloud.com or service host the daemon confirms with
    /// Apple: still signed in → one retry with the fresh jar; signed out →
    /// `SignInRequired`.
    fn send(&self, request: &Request<'_>) -> Result<HttpResponse> {
        match self.send_retrying_transient(request)? {
            Settled::Ok(response) => Ok(*response),
            Settled::FindMyAuth { cookie } => self.find_my_auth_required(request, &cookie),
            Settled::Unauthorized { .. } if !self.report_sign_in_required()? => Err(Error::SignInRequired),
            Settled::Unauthorized { .. } => match self.send_retrying_transient(request)? {
                Settled::Ok(response) => Ok(*response),
                Settled::FindMyAuth { .. } => {
                    self.report_find_my_auth_required()?;
                    Err(Error::FindMyAuthRequired)
                }
                Settled::Unauthorized { status, body } => {
                    if self.report_sign_in_required()? {
                        Err(Error::Http { status, body })
                    } else {
                        Err(Error::SignInRequired)
                    }
                }
            },
        }
    }

    /// Runs `send_once` with bounded jittered retries on HTTP 429 / 503.
    fn send_retrying_transient(&self, request: &Request<'_>) -> Result<Settled> {
        for attempt in 0..=MAX_TRANSIENT_RETRIES {
            match self.send_once(request)? {
                Sent::Ok(response) => return Ok(Settled::Ok(response)),
                Sent::Unauthorized { status, body } => return Ok(Settled::Unauthorized { status, body }),
                Sent::FindMyAuth { cookie } => return Ok(Settled::FindMyAuth { cookie }),
                Sent::Transient {
                    status,
                    body,
                    retry_after,
                } => {
                    if attempt == MAX_TRANSIENT_RETRIES || retry_after.is_some_and(|d| d > MAX_RETRY_AFTER) {
                        return Err(Error::Http { status, body });
                    }
                    std::thread::sleep(transient_retry_delay(attempt, retry_after));
                }
            }
        }
        unreachable!("loop returns on attempt == MAX_TRANSIENT_RETRIES")
    }

    /// After a 450 sent with the Find My jar `cookie`: retry once if the
    /// daemon's Find My jar changed since (authorized again meanwhile), or
    /// if reporting the 450 made the daemon sign in to Find My again with
    /// the stored password. Otherwise, or if the retry also answers 450
    /// (reported too), `FindMyAuthRequired`. Never more than one retry, so
    /// a 450 cannot loop.
    fn find_my_auth_required(&self, request: &Request<'_>, cookie: &str) -> Result<HttpResponse> {
        let Some(conn) = &self.inner.conn else {
            return Err(Error::FindMyAuthRequired);
        };
        if !self.is_the_daemons_account(conn)? {
            self.forget_snapshot();
            self.forget_find_my();
            return Err(Error::SignInRequired);
        }
        self.forget_find_my();
        let changed = match call(conn, async |d| d.find_my_session().await) {
            Ok((now, _)) => now != cookie,
            // None held (another client's report is re-authorizing): report.
            Err(zbus::Error::MethodError(name, _, _)) if name.as_str() == ERROR_FIND_MY_AUTH_REQUIRED => false,
            Err(e) => return Err(e.into()),
        };
        if !changed && !self.report_find_my_auth_required()? {
            return Err(Error::FindMyAuthRequired);
        }
        match self.send_retrying_transient(request)? {
            Settled::Ok(response) => Ok(*response),
            Settled::Unauthorized { status, body } => Err(Error::Http { status, body }),
            Settled::FindMyAuth { .. } => {
                let reauthorized = self.report_find_my_auth_required()?;
                if changed && reauthorized {
                    return match self.send_retrying_transient(request)? {
                        Settled::Ok(response) => Ok(*response),
                        Settled::Unauthorized { status, body } => Err(Error::Http { status, body }),
                        Settled::FindMyAuth { .. } => Err(Error::FindMyAuthRequired),
                    };
                }
                Err(Error::FindMyAuthRequired)
            }
        }
    }

    /// `ReportFindMyAuthRequired()`: true when the daemon holds a new Find
    /// My jar (it signed in again with the stored password). False in mock
    /// mode. Its errors (e.g. `KeyringUnavailable`) are the caller's.
    fn report_find_my_auth_required(&self) -> Result<bool> {
        match &self.inner.conn {
            Some(conn) => Ok(call(conn, async |d| d.report_find_my_auth_required().await)?),
            None => Ok(false),
        }
    }

    /// `ReportSignInRequired()`: true when the daemon still has a session.
    fn report_sign_in_required(&self) -> Result<bool> {
        self.forget_snapshot();
        match &self.inner.conn {
            Some(conn) => Ok(call(conn, async |d| d.report_sign_in_required().await)?),
            None => Ok(false),
        }
    }

    fn send_once(&self, request: &Request<'_>) -> Result<Sent> {
        let mut snap = self.snapshot()?;
        let allow_http_loopback = self.allow_http_loopback();
        let mock = self.mock_url();

        let mut logical_url = url::Url::parse(request.url).map_err(|e| Error::Network(format!("bad URL: {e}")))?;
        let mut method = request.method;
        let mut content_type = request.content_type;
        let mut body = request.body;
        let mut extra_headers = request.headers;
        let mut client_params = request.client_params;

        // The jar is `.icloud.com` cookies: like a browser, send them (and
        // take Set-Cookie back) only over HTTPS to icloud.com and the service
        // hosts Apple listed, never over plain HTTP and never to signed content
        // hosts (icloud-content.com downloads and upload URLs). Re-evaluated on
        // every redirect hop: once a request starts on or redirects to a
        // non-session host, credentials are never attached or re-attached.
        let mock_origin = mock.and_then(origin);
        let initial_origin = origin_of(&logical_url);
        let started_find_my = initial_origin
            .as_ref()
            .is_some_and(|o| snap.is_find_my_origin(o, allow_http_loopback));
        let mut carry_session = true;
        let mut carry_find_my = started_find_my;
        let mut prev_origin = initial_origin;

        for hop in 0..=MAX_REDIRECTS {
            let hop_origin = if hop == 0 {
                prev_origin.clone()
            } else {
                origin_of(&logical_url)
            };
            let Some(ref cur_origin) = hop_origin else {
                return Err(Error::Network(format!("bad URL {}", redacted_url(&logical_url))));
            };
            let (scheme, host, _) = cur_origin;
            // Real (non-mock) sessions never use plaintext HTTP (except
            // loopback in the `testing` fixture mode, compiled out of
            // production builds).
            if mock.is_none() && !scheme_allowed(scheme, host, allow_http_loopback) {
                return Err(Error::Network(format!("refusing non-HTTPS URL ({scheme}://{host})")));
            }
            if hop > 0 && hop_origin != prev_origin {
                // Never resend caller-supplied headers to a different origin
                // (cross-origin redirects with a body are already refused below).
                extra_headers = &[];
            }

            let hop_icloud = snap.is_session_origin(cur_origin, allow_http_loopback, mock_origin.as_ref());
            let hop_find_my = snap.is_find_my_origin(cur_origin, allow_http_loopback);
            prev_origin = hop_origin;
            carry_session = carry_session && hop_icloud;
            carry_find_my = carry_find_my && hop_find_my;
            // Never cross-contaminate main and Find My jars across redirects.
            if (started_find_my && !carry_find_my) || (!started_find_my && hop_find_my) {
                carry_session = false;
            }

            // Find My has its own jar (a one-factor sign-in the main session
            // cannot stand in for): the `findme` host gets it instead.
            let find_my = match &self.inner.conn {
                Some(conn) if carry_session && carry_find_my => Some(self.find_my_jar(conn)?),
                _ => None,
            };
            let (cookie, params) = match &find_my {
                Some((cookie, params)) => (cookie, params),
                None => (&snap.cookie, &snap.params),
            };

            let wire_url = self.prepare(&logical_url, params, client_params && carry_session)?;
            // Defense in depth: verify the actual wire URL uses an allowed
            // scheme before attaching real credentials or merging Set-Cookie.
            let trusted_session_hop = self.inner.conn.is_some()
                && carry_session
                && origin(&wire_url).is_some_and(|(s, h, _)| scheme_allowed(&s, &h, allow_http_loopback));

            let is_cn = origin(&wire_url)
                .is_some_and(|(_, h, _)| h == "icloud.com.cn" || h.ends_with(".icloud.com.cn"))
                || snap
                    .service_origins
                    .iter()
                    .any(|(_, h, _)| h == "icloud.com.cn" || h.ends_with(".icloud.com.cn"));
            let (req_origin, req_referer) = if is_cn { (ORIGIN_CN, REFERER_CN) } else { (ORIGIN, REFERER) };

            let mut req = ureq::http::Request::builder()
                .method(method)
                .uri(&wire_url)
                .header("Origin", req_origin)
                .header("Referer", req_referer)
                .header("Accept", request.accept);
            if trusted_session_hop && !cookie.is_empty() {
                req = req.header("Cookie", cookie);
            }
            if let Some(ct) = content_type {
                req = req.header("Content-Type", ct);
            }
            for (name, value) in extra_headers {
                req = req.header(*name, *value);
            }
            let bad_request =
                |e: ureq::http::Error| Error::Network(format!("bad request to {}: {e}", redacted_url(&logical_url)));
            let agent = &self.inner.agent;
            let result = match body {
                Body::None => agent.run(req.body(()).map_err(bad_request)?),
                Body::Bytes(bytes) => agent.run(req.body(bytes).map_err(bad_request)?),
                Body::File(path) => {
                    let mut file = fs::File::open(path)?;
                    let len = file.metadata()?.len();
                    let req = req
                        .header("Content-Length", len)
                        .body(ureq::SendBody::from_reader(&mut file));
                    agent.run(req.map_err(bad_request)?)
                }
            };

            let response = match result {
                Ok(response) => response,
                Err(e) if is_offline(&e) => return Err(Error::Offline(e.to_string())),
                Err(e) => return Err(Error::Network(e.to_string())),
            };

            let status = response.status().as_u16();
            if status < 400 {
                let set_cookies: Vec<String> = response
                    .headers()
                    .get_all("set-cookie")
                    .iter()
                    .filter_map(|v| v.to_str().ok())
                    .map(str::to_string)
                    .collect();
                if trusted_session_hop
                    && !set_cookies.is_empty()
                    && let Some(conn) = &self.inner.conn
                {
                    let refs: Vec<&str> = set_cookies.iter().map(String::as_str).collect();
                    self.merge(conn, find_my.is_some(), &refs)?;
                    self.apply_set_cookies(find_my.is_some(), &refs);
                    if find_my.is_none() {
                        snap.cookie = merge_cookie_header(&snap.cookie, &refs, time::now_secs());
                    }
                }

                if matches!(status, 301 | 302 | 303 | 307 | 308) {
                    let Some(location) = response
                        .headers()
                        .get("location")
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_string)
                    else {
                        return Err(Error::Http {
                            status,
                            body: read_body_lossy(response),
                        });
                    };
                    if hop == MAX_REDIRECTS {
                        return Err(Error::Network(format!(
                            "too many redirects (more than {MAX_REDIRECTS})"
                        )));
                    }
                    let next_url = logical_url
                        .join(&location)
                        .map_err(|e| Error::Network(format!("bad redirect URL: {e}")))?;
                    if status == 303 || (matches!(status, 301 | 302) && method == "POST") {
                        method = "GET";
                        content_type = None;
                        body = Body::None;
                    }
                    if !matches!(body, Body::None) && origin(next_url.as_str()) != prev_origin {
                        return Err(Error::Network(format!(
                            "refusing cross-origin redirect with request body to {}",
                            redacted_url(&next_url)
                        )));
                    }
                    // Drain small redirect bodies so ureq returns the keep-alive
                    // connection to its pool instead of closing it unread.
                    drain_small_body(response);
                    logical_url = next_url;
                    client_params = false;
                    continue;
                }

                if status >= 300 {
                    return Err(Error::Http {
                        status,
                        body: read_body_lossy(response),
                    });
                }
                return Ok(Sent::Ok(Box::new(response)));
            }

            // Find My wants the password again (pyicloud's
            // FIND_MY_REAUTH_REQUIRED, empty body), or ended its session.
            if matches!(status, 450 | 401 | 421) && find_my.is_some() {
                // A refused jar is never reused: the daemon decides what next.
                self.forget_find_my();
                drain_small_body(response);
                return Ok(Sent::FindMyAuth { cookie: cookie.clone() });
            }
            // Only the session's own hosts judge the session; a content
            // host's 401 (an expired signed URL) is a plain HTTP error.
            if matches!(status, 401 | 421) && carry_session {
                return Ok(Sent::Unauthorized {
                    status,
                    body: read_body_lossy(response),
                });
            }
            // Mock mode, where Find My shares the (empty) main jar.
            if status == 450 && carry_session && self.inner.conn.is_none() {
                drain_small_body(response);
                return Ok(Sent::FindMyAuth { cookie: cookie.clone() });
            }
            if matches!(status, 429 | 503) {
                let retry_after = response
                    .headers()
                    .get("retry-after")
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| parse_retry_after(v, time::now_secs()));
                return Ok(Sent::Transient {
                    status,
                    body: read_body_lossy(response),
                    retry_after,
                });
            }
            return Err(Error::Http {
                status,
                body: read_body_lossy(response),
            });
        }
        unreachable!("loop returns on hop == MAX_REDIRECTS")
    }

    /// The final URL: client params added on session hosts, and in mock
    /// mode rewritten to the mock base keeping path and query.
    fn prepare(
        &self,
        logical_url: &url::Url,
        params: &HashMap<String, String>,
        add_client_params: bool,
    ) -> Result<String> {
        let mut url = logical_url.clone();
        if let Some(base) = self.mock_url()
            && origin(logical_url.as_str()) != origin(base)
        {
            let mut rewritten = format!("{base}{}", url.path());
            if let Some(query) = url.query() {
                rewritten.push('?');
                rewritten.push_str(query);
            }
            url = url::Url::parse(&rewritten)
                .map_err(|e| Error::Network(format!("bad URL {}: {e}", redacted_url(logical_url))))?;
        }
        if add_client_params {
            let present: Vec<String> = url.query_pairs().map(|(k, _)| k.into_owned()).collect();
            let param = |k: &str| params.get(k).map(String::as_str).unwrap_or_default();
            let wanted = [
                ("clientBuildNumber", param("clientBuildNumber")),
                ("clientMasteringNumber", param("clientMasteringNumber")),
                ("clientId", param("clientId")),
                ("dsid", self.inner.dsid.as_str()),
            ];
            let missing: Vec<_> = wanted.iter().filter(|(k, _)| !present.iter().any(|p| p == k)).collect();
            if !missing.is_empty() {
                let mut pairs = url.query_pairs_mut();
                for (k, v) in missing {
                    pairs.append_pair(k, v);
                }
            }
        }
        Ok(url.into())
    }
}

/// The name did not resolve or nothing answered the connect: no network,
/// rather than a slow or broken server.
pub fn is_offline(e: &ureq::Error) -> bool {
    use std::io::ErrorKind::{AddrNotAvailable, ConnectionRefused, HostUnreachable, NetworkDown, NetworkUnreachable};
    match e {
        ureq::Error::HostNotFound
        | ureq::Error::ConnectionFailed
        | ureq::Error::Timeout(ureq::Timeout::Resolve | ureq::Timeout::Connect) => true,
        ureq::Error::Io(e) => matches!(
            e.kind(),
            ConnectionRefused | HostUnreachable | NetworkUnreachable | NetworkDown | AddrNotAvailable
        ),
        _ => false,
    }
}

/// rustls on aws-lc-rs, with Mozilla's roots: the TLS of every request here, of the daemon's to Apple (`apple.rs`) and
/// of the apps' push channel.
pub fn tls_provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::aws_lc_rs::default_provider())
}

/// ureq's TLS on [`tls_provider`].
pub fn tls() -> ureq::tls::TlsConfig {
    ureq::tls::TlsConfig::builder()
        .unversioned_rustls_crypto_provider(tls_provider())
        .build()
}

#[cfg(test)]
fn is_session_host(
    url: &str,
    webservices: &HashMap<String, String>,
    allow_http_loopback: bool,
    mock_base: Option<&str>,
) -> bool {
    let Some(o) = origin(url) else {
        return false;
    };
    let snap = Snapshot::new(String::new(), HashMap::new(), webservices.clone());
    snap.is_session_origin(&o, allow_http_loopback, mock_base.and_then(origin).as_ref())
}

#[cfg(test)]
fn is_find_my_host(url: &str, webservices: &HashMap<String, String>, allow_http_loopback: bool) -> bool {
    let Some(o) = origin(url) else {
        return false;
    };
    let snap = Snapshot::new(String::new(), HashMap::new(), webservices.clone());
    snap.is_find_my_origin(&o, allow_http_loopback)
}

fn is_loopback_host(host: &str) -> bool {
    matches!(host, "127.0.0.1" | "localhost" | "[::1]" | "::1")
}

fn scheme_allowed(scheme: &str, host: &str, allow_http_loopback: bool) -> bool {
    scheme == "https" || (allow_http_loopback && scheme == "http" && is_loopback_host(host))
}

/// Lower-cased scheme, host and effective port of a parsed URL.
fn origin_of(u: &url::Url) -> Option<Origin> {
    Some((
        u.scheme().to_ascii_lowercase(),
        u.host_str()?.to_ascii_lowercase(),
        u.port_or_known_default(),
    ))
}

/// Lower-cased scheme, host and effective port of a URL string.
fn origin(url: &str) -> Option<Origin> {
    origin_of(&url::Url::parse(url).ok()?)
}

/// Scheme, host, port and path without query or userinfo, so error messages
/// never expose signed download tokens.
fn redacted_url(url: &url::Url) -> String {
    match url.host_str() {
        Some(host) => match url.port() {
            Some(port) => format!("{}://{host}:{port}{}", url.scheme(), url.path()),
            None => format!("{}://{host}{}", url.scheme(), url.path()),
        },
        None => format!("{}:", url.scheme()),
    }
}

fn mock_webservices(base: &str) -> HashMap<String, String> {
    MOCK_WEBSERVICES
        .iter()
        .map(|k| (k.to_string(), base.to_string()))
        .collect()
}

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// A unique sibling path for a temp file, so `rename` stays on one filesystem.
fn temp_sibling(path: &Path) -> PathBuf {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    path.with_file_name(format!(".{name}.{}.{n}.tmp", std::process::id()))
}

/// A body of at most `limit` bytes, counted after ureq has ungzipped it: a
/// longer one is a `BadResponse`, never read on.
fn read_limited(response: HttpResponse, limit: u64, interrupted: &str) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    response
        .into_body()
        .into_reader()
        .take(limit + 1)
        .read_to_end(&mut body)
        .map_err(|e| Error::Network(format!("{interrupted}: {e}")))?;
    if body.len() as u64 > limit {
        return Err(Error::BadResponse(format!("response larger than {} MiB", limit >> 20)));
    }
    Ok(body)
}

/// Up to 64 KiB of an error body as text. Bytes, not `read_to_string`,
/// which drops everything on invalid UTF-8, as a cut inside a character is.
fn read_body_lossy(response: HttpResponse) -> String {
    let mut body = Vec::new();
    let _ = response
        .into_body()
        .into_reader()
        .take(64 * 1024)
        .read_to_end(&mut body);
    String::from_utf8_lossy(&body).into_owned()
}

/// Drains up to [`MAX_DRAIN`] bytes of a redirect/auth response so ureq can
/// return the underlying keep-alive socket to its pool.
fn drain_small_body(response: HttpResponse) {
    let mut sink = std::io::sink();
    let _ = std::io::copy(&mut response.into_body().into_reader().take(MAX_DRAIN), &mut sink);
}

static JITTER_SEED: AtomicU64 = AtomicU64::new(1);

/// Non-cryptographic jitter value in `0..=max` without adding an RNG dependency.
fn jitter_upto(max: u64) -> u64 {
    if max == 0 {
        return 0;
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos() as u64);
    let mut x = JITTER_SEED
        .fetch_add(0x9e37_79b9_7f4a_7c15, Ordering::Relaxed)
        .wrapping_add(nanos);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    (x ^ (x >> 31)) % (max + 1)
}

/// Jittered delay for transient 429 / 503 retries: honors `Retry-After` (with
/// slight positive jitter) or uses ±25% jittered exponential backoff.
fn transient_retry_delay(attempt: u32, retry_after: Option<Duration>) -> Duration {
    if let Some(ra) = retry_after {
        let extra_cap = if ra.is_zero() {
            25
        } else {
            (ra.as_millis() as u64 / 10).min(250)
        };
        return (ra + Duration::from_millis(jitter_upto(extra_cap))).min(MAX_RETRY_AFTER);
    }
    let base = TRANSIENT_BASE_MS.saturating_mul(1u64 << attempt.min(6));
    let min = base * 3 / 4;
    let span = base / 2;
    Duration::from_millis(min + jitter_upto(span))
}

/// Parses an RFC 9110 `Retry-After` value (integer seconds or HTTP-date).
fn parse_retry_after(value: &str, now_secs: u64) -> Option<Duration> {
    let trimmed = value.trim();
    if let Ok(secs) = trimmed.parse::<u64>() {
        return Some(Duration::from_secs(secs));
    }
    parse_http_date(trimmed).map(|target| Duration::from_secs(target.saturating_sub(now_secs)))
}

/// Lenient RFC 6265 / HTTP-date parser returning Unix seconds (matches
/// `sessiond/src/cookies.rs::parse_cookie_date`).
fn parse_http_date(value: &str) -> Option<u64> {
    let is_delimiter = |c: char| {
        let c = c as u32;
        c == 0x09
            || (0x20..=0x2F).contains(&c)
            || (0x3B..=0x40).contains(&c)
            || (0x5B..=0x60).contains(&c)
            || (0x7B..=0x7E).contains(&c)
    };
    const MONTHS: [&str; 12] = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    let leading_digits = |t: &str, min: usize, max: usize| -> Option<u64> {
        let n = t.chars().take_while(char::is_ascii_digit).count();
        (min..=max).contains(&n).then(|| t[..n].parse().ok()).flatten()
    };
    let (mut time_hms, mut day, mut month, mut year) = (None, None, None, None);
    for token in value.split(is_delimiter).filter(|t| !t.is_empty()) {
        if time_hms.is_none() {
            let mut parts = token.splitn(3, ':');
            if let (Some(h), Some(m), Some(s)) = (parts.next(), parts.next(), parts.next())
                && let (Some(h), Some(m), Some(s)) = (
                    leading_digits(h, 1, 2),
                    leading_digits(m, 1, 2),
                    leading_digits(s, 1, 2),
                )
            {
                time_hms = Some((h, m, s));
                continue;
            }
        }
        if day.is_none()
            && let Some(d) = leading_digits(token, 1, 2)
        {
            day = Some(d);
            continue;
        }
        if month.is_none()
            && let Some(prefix) = token.get(..3)
            && let Some(i) = MONTHS.iter().position(|m| m.eq_ignore_ascii_case(prefix))
        {
            month = Some(i as u64 + 1);
            continue;
        }
        if year.is_none()
            && let Some(y) = leading_digits(token, 2, 4)
        {
            year = Some(match y {
                70..=99 => y + 1900,
                0..=69 => y + 2000,
                _ => y,
            });
        }
    }
    let ((h, m, s), day, month, year) = (time_hms?, day?, month?, year?);
    if !(1..=31).contains(&day) || year < 1601 || h > 23 || m > 59 || s > 59 {
        return None;
    }
    let days = time::days_from_civil(year as i64, month as u32, day as u32);
    let secs = days * 86_400 + (h * 3600 + m * 60 + s) as i64;
    Some(u64::try_from(secs).unwrap_or(0))
}

/// Applies `Set-Cookie` headers to a cached `Cookie` header string in place,
/// matching `sessiond`'s merge semantics (update existing by name, append new,
/// drop expired `Max-Age <= 0` / past `Expires`).
fn merge_cookie_header(existing: &str, set_cookies: &[&str], now: u64) -> String {
    let mut pairs: Vec<(String, String)> = existing
        .split(';')
        .filter_map(|part| {
            let trimmed = part.trim();
            let (name, value) = trimmed.split_once('=')?;
            let name = name.trim();
            (!name.is_empty()).then(|| (name.to_string(), value.to_string()))
        })
        .collect();
    for header in set_cookies {
        let mut parts = header.split(';');
        let Some(first) = parts.next().map(str::trim) else {
            continue;
        };
        let Some((raw_name, raw_value)) = first.split_once('=') else {
            continue;
        };
        let name = raw_name.trim();
        if name.is_empty() {
            continue;
        }
        let mut expires: Option<u64> = None;
        let mut max_age: Option<u64> = None;
        for attr in parts {
            let (key, value) = match attr.find('=') {
                Some(i) => (attr[..i].trim(), attr[i + 1..].trim()),
                None => (attr.trim(), ""),
            };
            match key.to_ascii_lowercase().as_str() {
                "expires" => expires = parse_http_date(value),
                "max-age" => {
                    if let Ok(secs) = value.parse::<i64>() {
                        max_age = Some(if secs <= 0 { 0 } else { now.saturating_add(secs as u64) });
                    }
                }
                _ => {}
            }
        }
        if max_age.is_some() {
            expires = max_age;
        }
        let pos = pairs.iter().position(|(k, _)| k == name);
        if expires.is_some_and(|e| e <= now) {
            if let Some(i) = pos {
                pairs.remove(i);
            }
            continue;
        }
        match pos {
            Some(i) => pairs[i].1 = raw_value.to_string(),
            None => pairs.push((name.to_string(), raw_value.to_string())),
        }
    }
    pairs
        .into_iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("; ")
}

#[cfg(test)]
mod tests {
    use super::{ERROR_PASSWORD_REJECTED, ERROR_SIGN_IN_REQUIRED, Error, read_body_lossy};
    use zbus::names::OwnedErrorName;

    #[test]
    fn an_error_body_cut_inside_a_character_keeps_its_text() {
        // The 64 KiB cut falls in the middle of the two-byte "é".
        let text = format!("{}é tail", "a".repeat(64 * 1024 - 1));
        let response = ureq::http::Response::builder()
            .status(500)
            .body(ureq::Body::builder().data(text))
            .unwrap();
        let body = read_body_lossy(response);
        assert_eq!(body.len(), 64 * 1024 - 1 + '\u{FFFD}'.len_utf8());
        assert!(
            body.starts_with("aaaa") && body.ends_with('\u{FFFD}'),
            "{}",
            &body[body.len() - 8..]
        );
    }

    fn method_error(name: &str, message: Option<&str>) -> zbus::Error {
        let msg = zbus::message::Message::method_call("/", "M").build(&()).unwrap();
        zbus::Error::MethodError(
            OwnedErrorName::try_from(name).unwrap(),
            message.map(str::to_string),
            msg,
        )
    }

    #[test]
    fn an_unreachable_daemon_is_service_and_its_own_errors_are_daemon() {
        for name in [
            "org.freedesktop.DBus.Error.ServiceUnknown",
            "org.freedesktop.DBus.Error.NameHasNoOwner",
            "org.freedesktop.DBus.Error.NoReply",
            "org.freedesktop.DBus.Error.Spawn.ChildExited",
        ] {
            assert!(
                matches!(Error::from(method_error(name, Some("why"))), Error::Service(_)),
                "{name}"
            );
        }
        let e = Error::from(method_error(
            "io.github.ferdousbhai.ICloudSession.Error.Failed",
            Some("storing failed: x"),
        ));
        assert!(
            matches!(&e, Error::Daemon { name, message }
                if name == "io.github.ferdousbhai.ICloudSession.Error.Failed" && message == "storing failed: x"),
            "{e:?}"
        );
        assert_eq!(e.to_string(), "icloud-sessiond: storing failed: x");
        let e = Error::from(method_error(ERROR_PASSWORD_REJECTED, None));
        assert!(matches!(&e, Error::Daemon { name, message } if name == ERROR_PASSWORD_REJECTED && message.is_empty()));
        assert_eq!(e.to_string(), format!("icloud-sessiond: {ERROR_PASSWORD_REJECTED}"));
        assert!(matches!(
            Error::from(method_error(ERROR_SIGN_IN_REQUIRED, None)),
            Error::SignInRequired
        ));
        // FDO errors, as proxies return them.
        assert!(matches!(
            Error::from(zbus::fdo::Error::ServiceUnknown("gone".into())),
            Error::Service(_)
        ));
        assert!(matches!(
            Error::from(zbus::fdo::Error::UnknownProperty("x".into())),
            Error::Daemon { name, message }
                if name == "org.freedesktop.DBus.Error.UnknownProperty" && message == "x"
        ));
        // Not a D-Bus error reply at all.
        assert!(matches!(Error::from(zbus::Error::InvalidReply), Error::Service(_)));
        // What an older daemon answers a method it lacks, either way zbus
        // hands it over.
        let unknown = "org.freedesktop.DBus.Error.UnknownMethod";
        assert!(super::is_unknown_method(&method_error(unknown, None)));
        assert!(super::is_unknown_method(&zbus::Error::from(
            zbus::fdo::Error::UnknownMethod("x".into())
        )));
        assert!(!super::is_unknown_method(&method_error(ERROR_SIGN_IN_REQUIRED, None)));
    }

    #[test]
    fn session_and_find_my_hosts_require_https() {
        let mut ws = std::collections::HashMap::new();
        ws.insert("ckdatabasews".into(), "https://p42-ckdatabasews.icloud.com:443".into());
        ws.insert("findme".into(), "https://p42-fmipweb.icloud.com:443".into());
        ws.insert("custom".into(), "https://svc.example.com".into());
        ws.insert("insecure".into(), "http://p42-insecure.icloud.com".into());
        ws.insert("loopback".into(), "http://127.0.0.1:8765".into());

        // HTTPS .icloud.com / .icloud.com.cn and HTTPS webservices match.
        assert!(super::is_session_host("https://icloud.com/a", &ws, false, None));
        assert!(super::is_session_host("https://www.icloud.com/a", &ws, false, None));
        assert!(super::is_session_host("https://icloud.com.cn/a", &ws, false, None));
        assert!(super::is_session_host("https://www.icloud.com.cn/a", &ws, false, None));
        assert!(super::is_session_host(
            "https://p42-ckdatabasews.icloud.com/a",
            &ws,
            false,
            None
        ));
        assert!(super::is_session_host(
            "https://svc.example.com:443/a",
            &ws,
            false,
            None
        ));
        assert!(super::is_find_my_host(
            "https://p42-fmipweb.icloud.com/fmip",
            &ws,
            false
        ));

        // Plaintext HTTP NEVER matches in production, even for .icloud.com,
        // matching port 443, or loopback entries in webservices.
        for url in [
            "http://icloud.com/a",
            "http://www.icloud.com/a",
            "http://p42-ckdatabasews.icloud.com/a",
            "http://p42-ckdatabasews.icloud.com:443/a",
            "http://p42-insecure.icloud.com/a",
            "http://svc.example.com/a",
            "http://127.0.0.1:8765/a",
            "https://cvws.icloud-content.com/B/asset",
            "https://evil-icloud.com/a",
        ] {
            assert!(
                !super::is_session_host(url, &ws, false, None),
                "production must reject {url}"
            );
        }
        for url in [
            "http://p42-fmipweb.icloud.com/fmip",
            "http://p42-fmipweb.icloud.com:443/fmip",
            "https://p42-ckdatabasews.icloud.com/fmip",
        ] {
            assert!(!super::is_find_my_host(url, &ws, false), "find_my must reject {url}");
        }

        // Loopback fixture mode permits ONLY loopback HTTP matching a
        // loopback webservice, never http://*.icloud.com or remote HTTP.
        assert!(super::is_session_host("http://127.0.0.1:8765/a", &ws, true, None));
        assert!(!super::is_session_host("http://www.icloud.com/a", &ws, true, None));
        assert!(!super::is_session_host(
            "http://p42-insecure.icloud.com/a",
            &ws,
            true,
            None
        ));
        assert!(!super::is_session_host("http://127.0.0.1:9999/a", &ws, true, None));
    }

    #[test]
    fn redacted_url_omits_query_and_userinfo() {
        let u = url::Url::parse("https://user:secret@cvws.icloud-content.com:443/B/asset?o=signed-token").unwrap();
        assert_eq!(super::redacted_url(&u), "https://cvws.icloud-content.com/B/asset");
    }

    fn signed_in_props(dsid: &str) -> std::collections::HashMap<String, zbus::OwnedVariant> {
        let mut props = std::collections::HashMap::new();
        props.insert("SignedIn".into(), zbus::OwnedVariant::from(true));
        props.insert("Dsid".into(), zbus::Variant::from(dsid).try_to_owned().unwrap());
        props
    }

    #[test]
    fn watch_state_invalidates_on_failed_daemon_refresh_and_reconfirms_same_account() {
        use super::{WatchEvent, WatchInput, WatchState};

        let mut state = WatchState::new(signed_in_props("111"));
        assert_eq!(state.last.as_ref().and_then(|s| s.dsid.as_deref()), Some("111"));

        // Daemon leaves bus and refresh fails: prior account must be invalidated.
        let ev = state.apply(WatchInput::OwnerGone, || Err(Error::Service("daemon gone".into())));
        assert_eq!(ev, Some(WatchEvent::Unavailable));
        assert!(state.last.is_none());
        assert!(state.props.is_empty());

        // Repeated failure while already unavailable does not emit duplicates.
        let ev = state.apply(WatchInput::OwnerGone, || Err(Error::Service("still gone".into())));
        assert_eq!(ev, None);

        // Partial property change while unavailable must refresh full props, not
        // fabricate a partial status; failing refresh stays unavailable.
        let ev = state.apply(
            WatchInput::Changed {
                changed: vec![("SigningIn".into(), zbus::OwnedVariant::from(false))],
                invalidated: false,
            },
            || Err(Error::Service("unreachable".into())),
        );
        assert_eq!(ev, None);
        assert!(state.last.is_none());

        // Daemon returns with the SAME account: fresh authoritative status is emitted.
        let ev = state.apply(WatchInput::OwnerAppeared, || Ok(signed_in_props("111")));
        assert!(matches!(
            ev,
            Some(WatchEvent::Status(ref s)) if s.signed_in && s.dsid.as_deref() == Some("111")
        ));

        // Invalidated properties whose refresh fails also invalidate status.
        let ev = state.apply(
            WatchInput::Changed {
                changed: vec![],
                invalidated: true,
            },
            || Err(Error::Service("refresh failed".into())),
        );
        assert_eq!(ev, Some(WatchEvent::Unavailable));
        assert!(state.last.is_none());

        // Subsequent signal with working refresh restores authoritative status.
        let ev = state.apply(
            WatchInput::Changed {
                changed: vec![],
                invalidated: false,
            },
            || Ok(signed_in_props("222")),
        );
        assert!(matches!(
            ev,
            Some(WatchEvent::Status(ref s)) if s.signed_in && s.dsid.as_deref() == Some("222")
        ));
    }

    #[test]
    fn watch_loop_notifies_unavailable_on_closed_bus_and_connect_error_then_reconfirms() {
        use super::{WatchEvent, status_from, watch_loop_with};

        let account_a = status_from(&signed_in_props("111"));
        let mut attempts = 0usize;
        let mut sleeps = 0usize;
        let mut seen = Vec::new();
        let a_first = account_a.clone();
        let a_reconnected = account_a.clone();

        watch_loop_with(
            move || {
                attempts += 1;
                match attempts {
                    // Initial connection delivers Status(111), then bus closes (empty iterator).
                    1 => Ok((Some(a_first.clone()), Vec::<WatchEvent>::new().into_iter())),
                    // Reconnect attempt fails while daemon/bus is unavailable.
                    2 => Err(Error::Service("bus closed".into())),
                    // Reconnect succeeds with the SAME account; Photos needs fresh confirmation.
                    _ => Ok((Some(a_reconnected.clone()), Vec::<WatchEvent>::new().into_iter())),
                }
            },
            |_| sleeps += 1,
            &mut |ev| {
                seen.push(ev);
                // Stop after receiving the fresh confirmation on reconnect.
                seen.len() < 3
            },
        );

        assert_eq!(
            seen,
            vec![
                WatchEvent::Status(account_a.clone()),
                WatchEvent::Unavailable,
                WatchEvent::Status(account_a),
            ]
        );
        assert_eq!(sleeps, 2);
    }

    #[test]
    fn merge_cookie_header_updates_appends_and_expires_in_place() {
        let now = 1_800_000_000_u64;
        let start = "A=1; B=old; C=keep";
        let updated = super::merge_cookie_header(
            start,
            &[
                "B=new; Path=/; Secure",
                "A=gone; Max-Age=0; Path=/",
                "D=added; Max-Age=3600; HttpOnly",
                "C=expired; Expires=Thu, 01 Jan 1970 00:00:00 GMT",
            ],
            now,
        );
        assert_eq!(updated, "B=new; D=added");
    }

    #[test]
    fn apply_set_cookies_updates_main_jar_without_wiping_find_my() {
        let s = super::Session::mock("http://127.0.0.1:1");
        *s.inner.cached.lock().unwrap() = Some((
            std::time::Instant::now(),
            super::Snapshot::new("TOKEN=old; KEEP=1".into(), Default::default(), Default::default()),
        ));
        *s.inner.find_my.lock().unwrap() = Some(("FMIP=secret".into(), Default::default()));

        s.apply_set_cookies(false, &["TOKEN=rotated; Path=/; Max-Age=3600"]);
        let main = s.inner.cached.lock().unwrap().as_ref().unwrap().1.cookie.clone();
        let fm = s.inner.find_my.lock().unwrap().as_ref().unwrap().0.clone();
        assert_eq!(main, "TOKEN=rotated; KEEP=1");
        assert_eq!(fm, "FMIP=secret", "main Set-Cookie must not wipe cached Find My jar");

        s.apply_set_cookies(true, &["FMIP=rotated2; Path=/"]);
        let main = s.inner.cached.lock().unwrap().as_ref().unwrap().1.cookie.clone();
        let fm = s.inner.find_my.lock().unwrap().as_ref().unwrap().0.clone();
        assert_eq!(
            main, "TOKEN=rotated; KEEP=1",
            "Find My Set-Cookie must not wipe main jar"
        );
        assert_eq!(fm, "FMIP=rotated2");
    }

    #[test]
    fn parse_retry_after_handles_seconds_and_http_date() {
        let now = 1_792_567_680_u64; // 2026-10-21T07:28:00Z
        assert_eq!(
            super::parse_retry_after("5", now),
            Some(std::time::Duration::from_secs(5))
        );
        assert_eq!(
            super::parse_retry_after("Wed, 21 Oct 2026 07:28:10 GMT", now),
            Some(std::time::Duration::from_secs(10))
        );
        assert_eq!(super::parse_retry_after("not-a-date", now), None);
    }

    #[test]
    fn retries_429_and_503_with_retry_after_and_drains_3xx() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let server = Arc::new(tiny_http::Server::http("127.0.0.1:0").unwrap());
        let base = format!("http://{}", server.server_addr().to_ip().unwrap());
        let attempts_429 = Arc::new(AtomicUsize::new(0));
        let attempts_503 = Arc::new(AtomicUsize::new(0));
        let attempts_cap = Arc::new(AtomicUsize::new(0));
        let (a429, a503, acap, srv) = (
            attempts_429.clone(),
            attempts_503.clone(),
            attempts_cap.clone(),
            server.clone(),
        );
        std::thread::spawn(move || {
            for request in srv.incoming_requests() {
                let path = request.url().split('?').next().unwrap_or("").to_string();
                let resp = match path.as_str() {
                    "/flaky-429" => {
                        if a429.fetch_add(1, Ordering::SeqCst) < 2 {
                            tiny_http::Response::from_string("slow down")
                                .with_status_code(429)
                                .with_header("Retry-After: 0".parse::<tiny_http::Header>().unwrap())
                        } else {
                            tiny_http::Response::from_string(r#"{"ok":"429"}"#).with_status_code(200)
                        }
                    }
                    "/flaky-503" => {
                        if a503.fetch_add(1, Ordering::SeqCst) < 1 {
                            tiny_http::Response::from_string("busy")
                                .with_status_code(503)
                                .with_header("Retry-After: 0".parse::<tiny_http::Header>().unwrap())
                        } else {
                            tiny_http::Response::from_string(r#"{"ok":"503"}"#).with_status_code(200)
                        }
                    }
                    "/huge-retry-after" => {
                        acap.fetch_add(1, Ordering::SeqCst);
                        tiny_http::Response::from_string("come back later")
                            .with_status_code(429)
                            .with_header("Retry-After: 3600".parse::<tiny_http::Header>().unwrap())
                    }
                    "/redir" => tiny_http::Response::from_string("redirect body".repeat(100))
                        .with_status_code(302)
                        .with_header("Location: /target".parse::<tiny_http::Header>().unwrap()),
                    "/target" => tiny_http::Response::from_string(r#"{"ok":"redir"}"#).with_status_code(200),
                    _ => tiny_http::Response::from_string("not found").with_status_code(404),
                };
                let _ = request.respond(resp);
            }
        });

        let s = super::Session::mock(&base);
        assert_eq!(
            s.get(&format!("{base}/flaky-429"))
                .unwrap()
                .json::<serde_json::Value>()
                .unwrap()["ok"],
            "429"
        );
        assert_eq!(attempts_429.load(Ordering::SeqCst), 3);

        assert_eq!(
            s.post_json(&format!("{base}/flaky-503"), &serde_json::json!({}))
                .unwrap()
                .json::<serde_json::Value>()
                .unwrap()["ok"],
            "503"
        );
        assert_eq!(attempts_503.load(Ordering::SeqCst), 2);

        // Retry-After above MAX_RETRY_AFTER fails immediately without sleeping or retrying.
        let err = s.get(&format!("{base}/huge-retry-after")).unwrap_err();
        assert!(matches!(err, Error::Http { status: 429, .. }), "{err:?}");
        assert_eq!(attempts_cap.load(Ordering::SeqCst), 1);

        // 3xx body is drained and redirect succeeds.
        assert_eq!(
            s.get(&format!("{base}/redir"))
                .unwrap()
                .json::<serde_json::Value>()
                .unwrap()["ok"],
            "redir"
        );
    }
}
