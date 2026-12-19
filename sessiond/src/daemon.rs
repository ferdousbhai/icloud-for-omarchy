//! The daemon: the only owner of the account, its D-Bus interface, the
//! sign-in child, the heartbeat and the idle exit.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{BuildHasher, RandomState};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use icloud_session::dbus::{
    self, Connection, DbusError, INTROSPECT_IFACE, PEER_IFACE, PROPS_IFACE, REQUEST_NAME_DO_NOT_QUEUE,
    REQUEST_NAME_REPLY_PRIMARY_OWNER, ReplyHandle, Value, WireMessage,
};
use icloud_session::http::Agent;
use icloud_session::{BUS_NAME, INTERFACE, OBJECT_PATH, SessionReply, time};
use serde::Deserialize;

use crate::apple::{self, ValidateError};
use crate::cookies::{self, Cookie};
use crate::crash;
use crate::files::{self, Account, FindMyJar, Paths, Pending, SessionSecret, Stored};
use crate::notify;
use crate::old_profile;
use crate::secrets::{self, Kind, Password, SecretStore};
use zeroize::Zeroizing;

/// Heartbeat keeps running while a client called within this window
/// (the browser's own heartbeat is 14 minutes).
const ACTIVE_WINDOW: Duration = Duration::from_secs(15 * 60);
/// How long start-up waits for the keyring's answer before taking the bus
/// name (well inside D-Bus's activation timeout).
const KEYRING_LOOK_WAIT: Duration = Duration::from_secs(3);
/// The idle exit's longest wait for calls already sent to be read and
/// answered.
const FLUSH_WAIT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone)]
pub struct Config {
    pub paths: Paths,
    pub setup_url: String,
    signin_bin: PathBuf,
    /// Exit after this long with no clients and no sign-in (5 minutes).
    pub idle: Duration,
    /// Revalidate when the last `/validate` is older than this (10 minutes):
    /// in the background, without holding up the caller, while the jar is
    /// younger than `handout_max_age`.
    validate_max_age: Duration,
    /// `Session()` hands out a jar validated within this long at once (6
    /// hours); an older one is validated before it is handed out.
    handout_max_age: Duration,
    /// After a `/validate` that got no answer, hand out the session as it is
    /// for this long before trying Apple again (1 minute).
    validate_retry: Duration,
    /// How far ahead of `expires_at` to warn or silently renew with a stored
    /// password (3 days).
    renew_before: Duration,
}

fn env_secs(name: &str, default: u64) -> Duration {
    let secs = std::env::var(name)
        .ok()
        .and_then(|v| v.parse::<f64>().ok())
        .filter(|s| *s > 0.0);
    secs.map_or(Duration::from_secs(default), Duration::from_secs_f64)
}

impl Config {
    pub fn from_env() -> Config {
        Config {
            paths: Paths::from_env(),
            setup_url: apple::setup_url(),
            signin_bin: signin_bin(),
            idle: env_secs("ICLOUD_SESSIOND_IDLE_SECS", 5 * 60),
            validate_max_age: env_secs("ICLOUD_SESSIOND_VALIDATE_SECS", 10 * 60),
            handout_max_age: env_secs("ICLOUD_SESSIOND_HANDOUT_SECS", 6 * 3600),
            validate_retry: env_secs("ICLOUD_SESSIOND_RETRY_SECS", 60),
            renew_before: env_secs("ICLOUD_SESSIOND_RENEW_SECS", notify::WARN_BEFORE_SECS),
        }
    }
}

/// `$ICLOUD_SESSION_SIGNIN_BIN`, else `icloud-session-signin` beside `argv[0]`
/// or this executable, else on `PATH`.
fn signin_bin() -> PathBuf {
    if let Some(bin) = std::env::var_os("ICLOUD_SESSION_SIGNIN_BIN").filter(|v| !v.is_empty()) {
        return bin.into();
    }
    let beside = |p: PathBuf| {
        let candidate = p.parent()?.join("icloud-session-signin");
        candidate.exists().then_some(candidate)
    };
    std::env::args_os()
        .next()
        .map(PathBuf::from)
        .filter(|p| p.components().count() > 1)
        .and_then(beside)
        .or_else(|| std::env::current_exe().ok().and_then(beside))
        .unwrap_or_else(|| "icloud-session-signin".into())
}

#[derive(Debug)]
enum ServiceError {
    /// Signed out: the apps show a sign-in banner.
    SignInRequired(String),
    /// No Find My session: the apps offer `AuthorizeFindMy()`.
    FindMyAuthRequired(String),
    /// `SetPassword()`: Apple refused the password.
    PasswordRejected(String),
    /// `SetPassword()`/`ForgetPassword()`: Apple unreachable, keyring failed.
    Failed(String),
    /// `Session()`: `account.json` names an account, but its cookies, kept
    /// in the keyring, cannot be read (no Secret Service, locked, prompt
    /// dismissed). The message says why.
    KeyringUnavailable(String),
}

impl ServiceError {
    fn dbus_error(&self) -> (&'static str, &str) {
        match self {
            Self::SignInRequired(m) => ("io.github.ferdousbhai.ICloudSession.Error.SignInRequired", m),
            Self::FindMyAuthRequired(m) => ("io.github.ferdousbhai.ICloudSession.Error.FindMyAuthRequired", m),
            Self::PasswordRejected(m) => ("io.github.ferdousbhai.ICloudSession.Error.PasswordRejected", m),
            Self::Failed(m) => ("io.github.ferdousbhai.ICloudSession.Error.Failed", m),
            Self::KeyringUnavailable(m) => ("io.github.ferdousbhai.ICloudSession.Error.KeyringUnavailable", m),
        }
    }
}

impl std::fmt::Display for ServiceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (name, msg) = self.dbus_error();
        if msg.is_empty() {
            f.write_str(name)
        } else {
            write!(f, "{name}: {msg}")
        }
    }
}

// The `SignOutReason`s: why the account was signed out, worded for an
// app's sign-in banner. Never anything of the session itself.
/// `SignOut()`, from the user or an app.
const SIGNED_OUT: &str = "Signed out of iCloud";
/// A `/validate` answered 421/401.
const SESSION_ENDED: &str =
    "Apple ended the iCloud session (it expired, the password was changed, or it was signed out on another device)";
/// At start, the keyring had no session item (a sign-out elsewhere, or
/// deleted by hand).
const SESSION_REMOVED: &str = "The iCloud session was removed from the keyring";
const SESSION_DAMAGED: &str = "The iCloud session in the keyring was damaged";
const SESSION_OF_ANOTHER: &str = "The keyring held another Apple ID's iCloud session";
const ACCOUNT_FILE_UNREADABLE: &str = "The iCloud account file could not be read";

/// `sign-out-reason`'s text; empty when there is none.
fn read_reason(path: &Path) -> String {
    match std::fs::read_to_string(path) {
        Ok(text) => text.trim().to_string(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => {
            eprintln!("icloud-sessiond: reading {}: {e}", path.display());
            String::new()
        }
    }
}

/// Writes `reason` to `sign-out-reason` (empty: removes it), unless that
/// is what it holds. An error is logged; the next write tries again.
fn store_reason(path: &Path, written: &mut Written, reason: &str) {
    if written.reason == reason {
        return;
    }
    let result = if reason.is_empty() {
        files::remove(path)
    } else {
        files::write_text(path, &format!("{reason}\n"))
    };
    match result {
        Ok(()) => written.reason = reason.to_string(),
        Err(e) => eprintln!("icloud-sessiond: writing {}: {e}", path.display()),
    }
}

fn find_my_auth_required() -> ServiceError {
    ServiceError::FindMyAuthRequired("Find My needs the Apple ID password".into())
}

/// The D-Bus properties, as last announced.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Props {
    signed_in: bool,
    apple_id: String,
    full_name: String,
    dsid: String,
    expires_at: u64,
    signing_in: bool,
    find_my_authorized: bool,
    find_my_password_stored: bool,
    sign_out_reason: String,
}

impl Props {
    /// Each property's D-Bus name and value, in a fixed order.
    fn values(&self) -> [(&'static str, Value); 9] {
        [
            ("SignedIn", Value::Bool(self.signed_in)),
            ("AppleId", Value::Str(self.apple_id.clone())),
            ("FullName", Value::Str(self.full_name.clone())),
            ("Dsid", Value::Str(self.dsid.clone())),
            ("ExpiresAt", Value::U64(self.expires_at)),
            ("SigningIn", Value::Bool(self.signing_in)),
            ("FindMyAuthorized", Value::Bool(self.find_my_authorized)),
            ("FindMyPasswordStored", Value::Bool(self.find_my_password_stored)),
            ("SignOutReason", Value::Str(self.sign_out_reason.clone())),
        ]
    }
}

/// How the last `/validate` of an account ended.
#[derive(Debug, Clone, Copy)]
struct Attempt {
    finished: Instant,
    /// Apple answered 2xx (a 421/401 forgets the account instead).
    ok: bool,
    /// Whether a failed attempt was an offline/DNS error (for log deduplication).
    offline: bool,
    /// Consecutive failed attempts on this generation.
    failures: u32,
    generation: u64,
}

/// Why automatic Find My sign-in is holding off.
#[derive(Debug, Clone, Copy)]
enum LoginBlock {
    /// Apple refused this password (by fingerprint), or Find My refused
    /// the session it just made: wait until the stored password changes.
    Password(u64),
    /// Apple could not be reached: not before then.
    Until(Instant),
}

impl LoginBlock {
    fn is_waiting(block: Option<LoginBlock>) -> bool {
        matches!(block, Some(LoginBlock::Until(t)) if Instant::now() < t)
    }

    fn blocks_password(block: Option<LoginBlock>, fingerprint: u64) -> bool {
        matches!(block, Some(LoginBlock::Password(f)) if f == fingerprint)
    }

    fn is_blocked(block: Option<LoginBlock>) -> bool {
        matches!(block, Some(LoginBlock::Password(_))) || Self::is_waiting(block)
    }
}

/// The `code` of the error the sign-in window ends with when Apple refuses
/// the password it filled in (`--autofill`): it exits 1, as every failure
/// does, and says which failure on the last line of its stderr.
pub const PASSWORD_REJECTED: &str = "password_rejected";

/// What a sign-in window prints: its stdout (the capture), and the reader of
/// its stderr, which ends with the `code` of the error it failed with.
struct WindowOutput {
    stdout: ChildStdout,
    failure: thread::JoinHandle<Option<String>>,
}

/// The most a sign-in window may print on stdout (what it captured: a jar of
/// cookies and a few parameters, some kilobytes), and the most of one line of
/// its stderr that is kept; a window that prints more is closed.
const WINDOW_OUTPUT_MAX: u64 = 1 << 20;

/// Reads `r` to its end, or fails once it has given more than `max` bytes.
fn read_at_most(r: impl Read, max: u64) -> std::io::Result<Vec<u8>> {
    let mut out = Vec::new();
    r.take(max + 1).read_to_end(&mut out)?;
    if out.len() as u64 > max {
        return Err(std::io::Error::other(format!("it printed more than {max} bytes")));
    }
    Ok(out)
}

/// Passes the window's stderr on to the daemon's (the journal keeps both),
/// line by line as it comes, and gives the `code` of the last error object
/// among those lines. A line longer than [`WINDOW_OUTPUT_MAX`] is cut there.
fn window_failure(stderr: impl Read) -> Option<String> {
    use std::io::BufRead;
    let mut reader = std::io::BufReader::new(stderr);
    let mut code = None;
    let mut line = Vec::new();
    loop {
        line.clear();
        match (&mut reader).take(WINDOW_OUTPUT_MAX).read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        if line.last() != Some(&b'\n') {
            // Cut: what is left of the line goes unread, a buffer at a time.
            loop {
                let buf = match reader.fill_buf() {
                    Ok([]) | Err(_) => break,
                    Ok(buf) => buf,
                };
                let (used, end) = match buf.iter().position(|&b| b == b'\n') {
                    Some(i) => (i + 1, true),
                    None => (buf.len(), false),
                };
                reader.consume(used);
                if end {
                    break;
                }
            }
        }
        let text = String::from_utf8_lossy(&line);
        let text = text.trim_end_matches(['\n', '\r']);
        eprintln!("{text}");
        if let Some(error) = icloud_session::output::error_line(text.as_bytes()) {
            code = error["error"]["code"].as_str().map(str::to_owned);
        }
    }
    code
}

/// How an automatic Find My sign-in failed.
#[derive(Debug)]
enum LoginError {
    /// Apple said the password is wrong (the autofill window fails with
    /// [`PASSWORD_REJECTED`]). Not
    /// worth retrying until the password changes.
    Rejected,
    /// No answer, another status, an answer without Find My's cookie.
    Failed(String),
}

/// How the last automatic Find My sign-in ended.
#[derive(Debug, Clone, Copy)]
struct LoginAttempt {
    finished: Instant,
    ok: bool,
}

/// `FindMySession()`'s reply: cookie header, client params.
type FindMyReply = (String, HashMap<String, String>);

/// What asked for an automatic Find My sign-in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LoginWhy {
    /// A client got 450 with the Find My jar.
    Reported,
    /// `FindMySession()` found no jar.
    NoJar,
}

/// What asked for an automatic main-session renewal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RenewWhy {
    /// `expires_at` is within `renew_before` (proactive, while still signed in).
    Expiring,
    /// `/validate` returned 421/401 (reactive, right after signing out).
    Ended,
}

struct State {
    account: Option<Account>,
    /// `account.json` names an account whose cookies the keyring would not
    /// give: still signed in as it, but with no jar to hand out until a
    /// `Session()` reads them.
    unread: Option<Box<Unread>>,
    /// Bumped by every `SignIn()` or `AuthorizeFindMy()` that opens the window and by `SignOut()`,
    /// so a window that was signed out from under drops its late result.
    signin_seq: u64,
    /// Bumped whenever `account` is replaced or forgotten, so a `/validate`
    /// of an earlier account never touches the current one.
    generation: u64,
    last_attempt: Option<Attempt>,
    signing_in: bool,
    /// Last method call from a client (heartbeat).
    last_call: Instant,
    /// Last call or sign-in end (idle exit).
    last_activity: Instant,
    /// Unique bus names that called us, pruned when they leave the bus.
    clients: HashSet<String>,
    /// A password for the account's Apple ID is in the keyring, as of the
    /// last look (start, sign-in, `SetPassword`, `ForgetPassword`, a login).
    password_stored: bool,
    find_my_block: Option<LoginBlock>,
    /// Why automatic main-session renewal is holding off.
    session_renew_block: Option<LoginBlock>,
    find_my_last_login: Option<LoginAttempt>,
    /// The last Find My sign-in that worked, and its password's fingerprint.
    find_my_last_ok: Option<(Instant, u64)>,
    /// Bumped by every [`Daemon::save_account`], so the writes done after
    /// the lock is dropped never put an older account over a newer one.
    save_seq: u64,
    /// Bumped by every [`Daemon::follow_disk`] that followed another
    /// daemon's change, dropping the writes taken before it.
    follows: u64,
    /// When the last keyring read for `unread` failed, and why: callers
    /// that were already waiting share that answer rather than each
    /// asking (and prompting) again.
    keyring_failed: Option<(Instant, String)>,
    /// Why the account was last signed out, or the last sign-in could not
    /// be kept (a `SignOutReason`), as `sign-out-reason` keeps it; empty once signed in, and before anyone
    /// ever was.
    sign_out_reason: String,
    /// Highest `(captured_at, stage)` checked/sent for desktop notifications
    /// in this process (backed on disk by `notified.json`).
    notified: Option<(String, notify::Stage)>,
}

/// A write of the account (`account.json` and its keyring item), taken
/// under the state lock and done after it with [`Daemon::write`]: the
/// account as it was then (`None`: removed).
#[must_use = "write it once the state lock is dropped"]
struct Save {
    seq: u64,
    account: Option<Account>,
    sign_out_reason: String,
    /// With no account: a sign-out, which forgets the device trust too.
    forget_trust: bool,
}

/// An account whose cookies the keyring would not give, and why.
#[derive(Debug, Clone)]
struct Unread {
    stored: Stored,
    why: String,
}

impl Unread {
    fn pending(stored: Stored) -> Box<Unread> {
        Box::new(Unread {
            stored,
            why: "the session's cookies are not read from the keyring yet".into(),
        })
    }
}

impl State {
    fn clear_account_runtime_state(&mut self) {
        self.password_stored = false;
        self.find_my_block = None;
        self.find_my_last_login = None;
        self.find_my_last_ok = None;
    }

    fn props(&self) -> Props {
        let account = self.account.as_ref();
        let unread = self.unread.as_ref().map(|u| &u.stored);
        let text = |a: Option<&String>, u: Option<&String>| a.or(u).cloned().unwrap_or_default();
        Props {
            signed_in: account.is_some() || unread.is_some(),
            apple_id: text(account.map(|a| &a.apple_id), unread.map(|u| &u.apple_id)),
            full_name: text(account.map(|a| &a.full_name), unread.map(|u| &u.full_name)),
            dsid: text(account.map(|a| &a.dsid), unread.map(|u| &u.dsid)),
            expires_at: account.map_or(0, |a| cookies::token_expiry(&a.cookies)),
            signing_in: self.signing_in,
            find_my_authorized: account.is_some_and(|a| a.find_my_ready(time::now_secs())),
            find_my_password_stored: account.is_some() && self.password_stored,
            sign_out_reason: if account.is_some() || unread.is_some() {
                String::new()
            } else {
                self.sign_out_reason.clone()
            },
        }
    }

    /// `SignInRequired`, saying why when the account was signed out.
    fn sign_in_required(&self) -> ServiceError {
        let why = match self.sign_out_reason.as_str() {
            "" => "sign in to iCloud required",
            why => why,
        };
        ServiceError::SignInRequired(why.into())
    }
}

pub struct Daemon {
    cfg: Config,
    agent: Agent,
    state: Mutex<State>,
    /// One `/validate` at a time; a waiter re-checks freshness after it.
    validate_lock: Mutex<()>,
    /// Orders property announcements.
    published: Mutex<Props>,
    conn: OnceLock<Connection>,
    /// A background `/validate` is running (start-up, heartbeat, or a
    /// `Session()` that handed out a jar due for one), on its own thread so
    /// a slow Apple never holds up a caller or the idle exit.
    refreshing: AtomicBool,
    /// A background main-session renewal with the stored password is running.
    renewing: AtomicBool,
    /// Sign-in windows running (a sign-in and a hidden autofill one can
    /// overlap); the idle exit waits for them.
    windows: AtomicUsize,
    /// The open sign-in window, with the `signin_seq` that opened it.
    signin_child: Mutex<Option<(u64, Child)>>,
    /// The hidden Find My autofill window (one at a time, under
    /// `find_my_login_lock`), with the account `generation` it was opened
    /// for, so a SignOut closes it too.
    autofill_child: Mutex<Option<(u64, Child)>>,
    /// The hidden main-session renewal autofill window (one at a time, under
    /// `find_my_login_lock`), with the `signin_seq` it was opened for, so a
    /// SignOut or manual SignIn closes it too.
    renew_child: Mutex<Option<(u64, Child)>>,
    /// Serializes desktop notification checks and writes to `notified.json`.
    notify_lock: Mutex<()>,
    /// The keyring holding the Apple ID password (opt-in).
    secrets: Box<dyn SecretStore>,
    /// One Find My one-factor sign-in at a time; a waiter shares its answer.
    find_my_login_lock: Mutex<()>,
    /// Keys the in-memory password fingerprints (never stored or logged).
    fingerprint_key: RandomState,
    /// The last account write; held while writing.
    written: Mutex<Written>,
    /// Held, with the `flock` on `change.lock`, by whatever writes or
    /// removes the account in its two stores (see [`Change`]). Lock order:
    /// `change`, then `written`, then `state`.
    change: Mutex<()>,
    /// Method calls being answered (see [`Busy`]); the idle exit waits for
    /// them.
    in_flight: AtomicUsize,
    /// Pings this daemon sent itself that `track_clients` has seen: every
    /// call sent before such a ping has been seen too.
    pings_seen: AtomicU64,
    /// [`Daemon::follow_disk`] followed another daemon's change: the next
    /// tick reads the account it stored, so the properties that need its
    /// jars (`FindMyAuthorized`, `ExpiresAt`) say what it holds.
    followed: AtomicBool,
    /// True once this daemon owns the D-Bus name (guards background renewal
    /// and notifications so a losing racing daemon never starts them).
    owned: AtomicBool,
}

/// Counts a method call as in flight while it is answered.
struct Busy(Arc<Daemon>);

impl Busy {
    fn new(d: &Arc<Daemon>) -> Busy {
        d.in_flight.fetch_add(1, Ordering::SeqCst);
        Busy(d.clone())
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        self.0.in_flight.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Held while the account is written to, or removed from, its two stores
/// (the keyring's session item and `account.json`): in this process, and,
/// with the `flock` on `change.lock`, among daemons (one winding down
/// without the bus name can still be finishing a sign-in while the next
/// one starts). A killed daemon's `flock` goes with it. `None`: the lock
/// file could not be opened or locked (logged); the change goes on without.
struct Change<'a> {
    _in_process: MutexGuard<'a, ()>,
    _among_daemons: Option<std::fs::File>,
}

impl Drop for Change<'_> {
    fn drop(&mut self) {
        crash::point("unlock", "change");
    }
}

/// What [`Daemon::write`] last wrote.
#[derive(Default)]
struct Written {
    /// The `save_seq` of the last write.
    seq: u64,
    /// The session secret the keyring holds, as far as we know (`None`:
    /// unknown, or nothing), so an unchanged jar is not stored again.
    secret: Option<Zeroizing<String>>,
    /// What `sign-out-reason` holds (empty: no file).
    reason: String,
    /// `account.json` as this daemon last read or wrote it (`None`: there
    /// was none), so a change another daemon made is noticed.
    file: Option<Vec<u8>>,
}

/// `path`'s bytes (`None`: there is no such file), or why they could not
/// be read.
fn read_file(path: &Path) -> std::io::Result<Option<Vec<u8>>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// What [`load_account`] found.
#[derive(Debug)]
enum Loaded {
    /// No `account.json`: nobody is signed in.
    Nobody,
    Account(Box<Account>),
    /// Signed out, and why (a `SignOutReason`).
    SignedOut(&'static str),
}

/// The account `account.json` names, with its cookies from the keyring.
/// A file from before the cookies moved to the keyring has them moved
/// there (unless the keyring already holds the account's session, no
/// older than the file's), and is rewritten without them. `Err`: the keyring would not
/// answer, so the account is neither restored nor forgotten. It writes
/// both stores, so it runs only with [`Daemon::written`] held.
///
/// [`Loaded::SignedOut`] when `account.json` cannot be read, or the
/// keyring answers without the account's cookies, each case logged as
/// itself:
/// - no session item: it was removed (a sign-out elsewhere), and
///   `account.json` is removed with it;
/// - an item whose secret is empty or not a session: damaged.
///   `account.json` is moved aside to `account.json.bad` and the item is
///   left as it is, so both can be looked at (the next sign-in replaces
///   the item);
/// - another account's session: `account.json` is removed.
fn load_account(path: &Path, secrets: &dyn SecretStore) -> Result<Loaded, Box<Unread>> {
    let stored = match Stored::load_or_set_aside(path) {
        Ok(Some(stored)) => stored,
        Ok(None) => return Ok(Loaded::Nobody),
        Err(_) => return Ok(Loaded::SignedOut(ACCOUNT_FILE_UNREADABLE)),
    };
    let secret = match stored.legacy_secret() {
        Some(legacy) => {
            // The account's session already in the keyring: an earlier
            // start moved the cookies and could not rewrite the file (a
            // state directory that cannot be written). The keyring's has
            // been kept up to date since and the file's has not, so the
            // file's must not go over it. Unless its token expires later:
            // then an older daemon wrote the file since, and it is newer.
            let kept = match secrets.get_item(Kind::Session) {
                Ok(text) => text
                    .and_then(|text| serde_json::from_str::<SessionSecret>(&text).ok())
                    .filter(|kept| {
                        kept.dsid == legacy.dsid
                            && cookies::token_expiry(&kept.cookies) >= cookies::token_expiry(&legacy.cookies)
                    }),
                Err(e) => {
                    let why = format!("reading the session's cookies from the keyring: {e}");
                    return Err(Box::new(Unread { stored, why }));
                }
            };
            if kept.is_none() {
                let text = Zeroizing::new(serde_json::to_string(&legacy).expect("the session secret serializes"));
                if let Err(e) = secrets.set_item(Kind::Session, &stored.apple_id, &text) {
                    let why = format!("moving the session's cookies to the keyring: {e}");
                    return Err(Box::new(Unread { stored, why }));
                }
            }
            match stored.save(path) {
                Ok(()) => eprintln!("icloud-sessiond: moved the session's cookies from account.json to the keyring"),
                Err(e) => eprintln!("icloud-sessiond: rewriting {} without its cookies: {e}", path.display()),
            }
            kept.unwrap_or(legacy)
        }
        None => {
            let text = match secrets.get_item(Kind::Session) {
                Ok(text) => text,
                Err(e) => {
                    let why = format!("reading the session's cookies from the keyring: {e}");
                    return Err(Box::new(Unread { stored, why }));
                }
            };
            let Some(text) = text else {
                // Removed on purpose (a sign-out elsewhere): nothing to
                // sign in with.
                eprintln!("icloud-sessiond: the keyring holds no session item for account.json; signed out");
                remove_account_file(path);
                return Ok(Loaded::SignedOut(SESSION_REMOVED));
            };
            match serde_json::from_str::<SessionSecret>(&text) {
                Ok(secret) => secret,
                Err(e) => {
                    let bad = path.with_extension("json.bad");
                    let what = if text.is_empty() {
                        "is empty (0 bytes)".to_string()
                    } else {
                        // serde_json's error names a line and column, never the text.
                        format!("is not a session ({} bytes: {e})", text.len())
                    };
                    eprintln!(
                        "icloud-sessiond: error: the keyring's session item {what}; the cookies are lost, \
                         signed out. Moved {} to {} and left the keyring item as it is, for inspection",
                        path.display(),
                        bad.display()
                    );
                    if let Err(e) = files::set_aside(path) {
                        eprintln!("icloud-sessiond: moving {} aside: {e}", path.display());
                    }
                    return Ok(Loaded::SignedOut(SESSION_DAMAGED));
                }
            }
        }
    };
    match Account::join(stored, secret) {
        Some(account) => Ok(Loaded::Account(Box::new(account))),
        None => {
            eprintln!("icloud-sessiond: the keyring's session is another account's, not account.json's; signed out");
            remove_account_file(path);
            Ok(Loaded::SignedOut(SESSION_OF_ANOTHER))
        }
    }
}

fn remove_account_file(path: &Path) {
    if let Err(e) = files::remove(path) {
        eprintln!("icloud-sessiond: removing {}: {e}", path.display());
    }
}

/// How fresh the session must be before `ensure_fresh` skips `/validate`.
/// Either way, a `/validate` that finished while the caller waited for the
/// one in flight answers for it.
#[derive(Debug, Clone, Copy)]
enum Fresh {
    /// A client got 421/401: ask Apple, whatever the last answer was.
    Confirm,
    /// Validated at or after this unix time. After a failed attempt, the
    /// session is handed out as it is until `validate_retry` has passed.
    Since(u64),
}

enum Refresh {
    SignedOut,
    Failed,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Takes the bus name, never queueing behind another instance: whether
/// this one now owns it.
fn take_name(conn: &Connection) -> dbus::Result<bool> {
    let reply = conn.request_name(BUS_NAME, REQUEST_NAME_DO_NOT_QUEUE)?;
    Ok(reply == REQUEST_NAME_REPLY_PRIMARY_OWNER)
}

/// Kills a sign-in window and reaps it.
fn kill(mut child: Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// A client-params or webservices map as D-Bus replies carry it.
fn reply_map(m: &BTreeMap<String, String>) -> HashMap<String, String> {
    m.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
}

impl Daemon {
    pub fn new(cfg: Config) -> Arc<Daemon> {
        let secrets = secrets::from_env();
        // Only account.json here: the keyring may prompt to unlock, and
        // `run` reads it with a bounded wait before taking the bus name.
        // Read before the file is loaded: one changed in between is
        // followed later (see [`Daemon::follow_disk`]).
        let mut written = Written {
            reason: read_reason(&cfg.paths.sign_out_reason),
            file: read_file(&cfg.paths.account).ok().flatten(),
            ..Written::default()
        };
        let mut sign_out_reason = written.reason.clone();
        let unread = match Stored::load_or_set_aside(&cfg.paths.account) {
            Ok(stored) => stored.map(Unread::pending),
            Err(_) => {
                written.file = None;
                sign_out_reason = ACCOUNT_FILE_UNREADABLE.into();
                store_reason(&cfg.paths.sign_out_reason, &mut written, &sign_out_reason);
                None
            }
        };
        let state = State {
            account: None,
            unread,
            generation: 0,
            last_attempt: None,
            signin_seq: 0,
            signing_in: false,
            last_call: Instant::now(),
            last_activity: Instant::now(),
            clients: HashSet::new(),
            password_stored: false,
            find_my_block: None,
            session_renew_block: None,
            find_my_last_login: None,
            find_my_last_ok: None,
            save_seq: 0,
            follows: 0,
            keyring_failed: None,
            sign_out_reason,
            notified: None,
        };
        let props = state.props();
        Arc::new(Daemon {
            cfg,
            agent: apple::agent(),
            state: Mutex::new(state),
            validate_lock: Mutex::new(()),
            published: Mutex::new(props),
            conn: OnceLock::new(),
            refreshing: AtomicBool::new(false),
            renewing: AtomicBool::new(false),
            windows: AtomicUsize::new(0),
            signin_child: Mutex::new(None),
            autofill_child: Mutex::new(None),
            renew_child: Mutex::new(None),
            notify_lock: Mutex::new(()),
            secrets,
            find_my_login_lock: Mutex::new(()),
            fingerprint_key: RandomState::new(),
            written: Mutex::new(written),
            change: Mutex::new(()),
            in_flight: AtomicUsize::new(0),
            pings_seen: AtomicU64::new(0),
            followed: AtomicBool::new(false),
            owned: AtomicBool::new(false),
        })
    }

    /// Serves on the session bus until idle.
    pub fn run(self: &Arc<Daemon>) -> dbus::Result<()> {
        let conn = Connection::session()?;
        let _ = self.conn.set(conn.clone());

        // Listen for callers and register our object handler before taking the name:
        // the call that activated us is delivered as soon as we own it.
        let own = conn.unique_name().to_string();
        let me_obs = self.clone();
        conn.set_observer(move |msg| {
            if msg.path.as_deref() != Some(OBJECT_PATH) {
                return;
            }
            let Some(sender) = msg.sender.as_deref() else {
                return;
            };
            if sender == own {
                if msg.member.as_deref() == Some("Ping") {
                    me_obs.pings_seen.fetch_add(1, Ordering::SeqCst);
                }
                return;
            }
            let mut st = lock(&me_obs.state);
            st.clients.insert(sender.to_string());
            st.last_call = Instant::now();
            st.last_activity = Instant::now();
        });
        let me_handler = self.clone();
        conn.set_handler(move |reply, msg| dispatch_method(&me_handler, reply, msg));
        conn.set_on_disconnect(|| {
            // The bus went away (session ended): nothing left to serve.
            eprintln!("icloud-sessiond: lost the bus connection, exiting");
            std::process::exit(0);
        });
        // Look in the keyring before taking the name: the call that
        // activated us (often `status`, reading every property) is answered
        // as soon as we own it, and must not see FindMyPasswordStored
        // false for want of a look. A keyring slower than that is still
        // announced when it answers.
        // The session's cookies are read the same way: an unlocked keyring
        // answers at once, a locked one's prompt never holds up the name.
        let (looked, keyring_looked) = std::sync::mpsc::channel();
        let me = self.clone();
        thread::spawn(move || {
            // First, while `account.json` may be half of a change.
            me.settle();
            if let Err(ServiceError::KeyringUnavailable(why)) = me.retry_keyring() {
                eprintln!("icloud-sessiond: {why}; no session to hand out until it answers");
            }
            // After the keyring's look, so the trust is labelled with the
            // account, and (with a keyring that answers) before the name is
            // taken, so the first window gets it.
            me.move_old_profile();
            me.look_for_password();
            let _ = looked.send(());
            if me.owned.load(Ordering::SeqCst) {
                me.announce(false);
                me.check_expiry_and_renew();
            }
        });
        let _ = keyring_looked.recv_timeout(KEYRING_LOOK_WAIT);
        if !take_name(&conn)? {
            return Err(DbusError::NameTaken);
        }
        self.owned.store(true, Ordering::SeqCst);
        // A restarted daemon may differ from the one watchers last heard
        // from: announce every property once.
        self.announce(true);

        // Validate on start if the stored jar is due (`validated_at` is
        // kept in account.json, so a restart alone does not make it due).
        self.refresh_in_background();
        self.check_expiry_and_renew();

        self.tick_until_idle();
        Ok(())
    }

    fn conn(&self) -> Option<&Connection> {
        self.conn.get()
    }

    /// The sign-in window once kept a WebKit profile on disk, the whole web
    /// session in plaintext (`cookies.sqlite`). It keeps none now, so what
    /// an older one left goes, once its device trust (Apple's `DES…` token
    /// lived only there) is in the keyring, merged under what is stored.
    /// A keyring that will not take it leaves the profile with only the
    /// trust, for the next start. A sign-out still owed takes it all.
    ///
    /// Under [`Daemon::written`], as a SignOut's removal of the trust is.
    fn move_old_profile(&self) {
        let _written = lock(&self.written);
        let paths = &self.cfg.paths;
        let db = paths.webkit_data.join("cookies.sqlite");
        let mut keep = false;
        if db.exists() && !paths.removal_pending.exists() {
            match old_profile::trust(&db, time::now_secs()) {
                Ok(trust) if trust.is_empty() => {}
                Ok(trust) => match self.store_old_trust(trust) {
                    Ok(()) => eprintln!("icloud-sessiond: moved the old WebKit profile's device trust to the keyring"),
                    Err(e) => {
                        eprintln!(
                            "icloud-sessiond: storing the old WebKit profile's device trust in the keyring \
                             (retried at the next start): {e}"
                        );
                        match old_profile::keep_only_trust(&db, time::now_secs()) {
                            Ok(()) => keep = true,
                            Err(e) => eprintln!("icloud-sessiond: removing the old session from {e}"),
                        }
                    }
                },
                Err(e) => eprintln!("icloud-sessiond: reading the old device trust from {e}; not kept"),
            }
        }
        let dirs = if keep {
            vec![&paths.webkit_cache]
        } else {
            vec![&paths.webkit_data, &paths.webkit_cache]
        };
        for dir in dirs {
            if !dir.exists() {
                continue;
            }
            match files::remove_dir(dir) {
                Ok(()) => eprintln!(
                    "icloud-sessiond: removed {}, the sign-in window's old WebKit profile",
                    dir.display()
                ),
                Err(e) => eprintln!("icloud-sessiond: removing {}: {e}", dir.display()),
            }
        }
    }

    /// Stores the old profile's device trust with what the keyring has, a
    /// newer window's trust winning over the old, as the signed-in
    /// account's (none signed in: unattributed).
    fn store_old_trust(&self, old: Vec<Cookie>) -> Result<(), String> {
        let stored = self.read_trust()?.map(|t| t.cookies).unwrap_or_default();
        let trust = cookies::trust_cookies(old.into_iter().chain(stored), time::now_secs());
        let props = lock(&self.state).props();
        let dsid = Some(props.dsid).filter(|d| !d.is_empty());
        self.set_trust(&props.apple_id, dsid.as_deref(), &trust)
    }

    /// The keyring's device trust (`None`: none, or not a cookie list,
    /// logged).
    fn read_trust(&self) -> Result<Option<Trust>, String> {
        let Some(text) = self.secrets.get_item(Kind::Trust)? else {
            return Ok(None);
        };
        Ok(Trust::parse(&text)
            .map_err(|e| eprintln!("icloud-sessiond: the keyring's device trust is not a cookie list ({e}); not used"))
            .ok())
    }

    /// Stores `trust` as the keyring's device trust of the account `dsid`
    /// (`None`: unknown), labelled with `apple_id`.
    fn set_trust(&self, apple_id: &str, dsid: Option<&str>, trust: &[Cookie]) -> Result<(), String> {
        let stored = Trust {
            dsid: dsid.map(str::to_string),
            cookies: trust.to_vec(),
        };
        let text = Zeroizing::new(serde_json::to_string(&stored).expect("cookies serialize"));
        self.secrets.set_item(Kind::Trust, apple_id, &text)
    }

    // ----------------------------------------------------------- publish

    /// `PropertiesChanged` with the properties that changed since the last
    /// announcement (none: nothing is sent), or with all of them.
    fn announce(&self, all: bool) {
        let mut published = lock(&self.published);
        let now = lock(&self.state).props();
        if *published == now && !all {
            return;
        }
        let changed: Vec<(String, Value)> = now
            .values()
            .into_iter()
            .zip(published.values())
            .filter(|(new, old)| all || new.1 != old.1)
            .map(|((k, v), _)| (k.to_string(), v))
            .collect();
        if let Some(conn) = self.conn() {
            let args = [
                Value::Str(INTERFACE.to_string()),
                Value::variant_map(changed),
                Value::string_array(&[]),
            ];
            if let Err(e) = conn.emit_signal(None, OBJECT_PATH, PROPS_IFACE, "PropertiesChanged", &args) {
                eprintln!("icloud-sessiond: PropertiesChanged: {e}");
            }
        }
        // The bar widget's line, whether or not a bus heard the change: it
        // outlives this daemon's idle exit, and holds no name and no cookie.
        let mut line = serde_json::Map::new();
        line.insert("signed_in".into(), now.signed_in.into());
        line.insert("signing_in".into(), now.signing_in.into());
        line.insert("expires_at".into(), now.expires_at.into());
        // The sign-in ended without the owner asking: false before anyone
        // ever signed in, and after `icloud auth sign-out`.
        let ended = !now.signed_in && !now.sign_out_reason.is_empty() && now.sign_out_reason != SIGNED_OUT;
        line.insert("signed_out".into(), ended.into());
        if let Err(e) = icloud_app::bar::write("session", line) {
            eprintln!("icloud-sessiond: the bar widget's status file: {e}");
        }
        *published = now;
    }

    // ------------------------------------------------------------- store

    /// Forgets the account (confirmed 421/401 or `SignOut`) for `reason`
    /// (a `SignOutReason`); the returned [`Save`] removes `account.json`
    /// and the keyring's session (with `forget_trust`, the device trust
    /// too), and keeps the reason.
    fn forget(&self, st: &mut State, reason: &str, forget_trust: bool) -> Save {
        st.account = None;
        st.unread = None;
        st.clear_account_runtime_state();
        st.generation += 1;
        st.sign_out_reason = reason.into();
        Save {
            forget_trust,
            ..self.save_account(st)
        }
    }

    /// Takes the account's next stored state (the account now, or none):
    /// cheap, under the state lock. [`Daemon::write`] it once the lock is
    /// dropped, so no caller waits on the disk for the state.
    fn save_account(&self, st: &mut State) -> Save {
        st.save_seq += 1;
        Save {
            seq: st.save_seq,
            account: st.account.clone(),
            sign_out_reason: st.sign_out_reason.clone(),
            forget_trust: false,
        }
    }

    /// Writes (or removes) `account.json`, the keyring's session and
    /// `sign-out-reason` as `save` says, unless a later [`Save`] got there
    /// first. The keyring is written only when the jars changed. Errors are
    /// logged: the session in memory is still right, and the next change
    /// retries.
    fn write(&self, save: Save) {
        let change = self.change();
        self.write_under(&change, save);
    }

    /// [`Daemon::write`] for a caller that holds the [`Change`] already.
    fn write_under(&self, _change: &Change<'_>, save: Save) {
        let mut written = lock(&self.written);
        if save.seq <= written.seq {
            return;
        }
        written.seq = save.seq;
        let path = &self.cfg.paths.account;
        let mut errors = Vec::new();
        match &save.account {
            Some(a) => {
                let secret = a.secret();
                let store = written.secret.as_ref() != Some(&secret);
                let mut stored = a.stored();
                stored.jars = match store {
                    true => icloud_session::uuid::Uuid::new_v4().to_string(),
                    false => (written.file.as_deref())
                        .and_then(|file| serde_json::from_slice::<Stored>(file).ok())
                        .map(|file| file.jars)
                        .unwrap_or_default(),
                };
                if let Err(e) = stored.save(path) {
                    errors.push(format!("saving {}: {e}", path.display()));
                }
                if store {
                    written.secret = None;
                    match self.secrets.set_item(Kind::Session, &a.apple_id, &secret) {
                        Ok(()) => {
                            written.secret = Some(secret);
                            self.settle_owed_trust();
                        }
                        Err(e) => errors.push(format!("storing the session's cookies in the keyring: {e}")),
                    }
                }
            }
            None => {
                // The file goes first: killed before the keyring's items
                // have gone too, the next start removes them.
                self.mark_change_pending(&Pending {
                    account: None,
                    forget_trust: save.forget_trust,
                });
                store_reason(&self.cfg.paths.sign_out_reason, &mut written, &save.sign_out_reason);
                if let Err(e) = files::remove(path) {
                    errors.push(format!("removing {}: {e}", path.display()));
                }
                written.secret = None;
                let removed = self.secrets.remove_item(Kind::Session).and_then(|()| {
                    if save.forget_trust {
                        self.secrets
                            .remove_item(Kind::Trust)
                            .map(|()| self.clear_removal_pending())
                    } else {
                        self.settle_owed_trust();
                        Ok(())
                    }
                });
                if let Err(e) = removed {
                    errors.push(format!(
                        "removing the session (or the device trust) from the keyring (retried at the next start): {e}"
                    ));
                    let marker = &self.cfg.paths.removal_pending;
                    if let Err(e) = files::touch(marker) {
                        errors.push(format!("writing {}: {e}", marker.display()));
                    }
                }
            }
        }
        if errors.is_empty() {
            // Both stores hold the same account (or none) again.
            self.clear_change_pending();
        }
        for e in errors {
            eprintln!("icloud-sessiond: {e}");
        }
        store_reason(&self.cfg.paths.sign_out_reason, &mut written, &save.sign_out_reason);
        self.note_file(&mut written);
    }

    /// Notes `account.json` as it is now: call under the [`Change`], after
    /// this daemon read or wrote it.
    fn note_file(&self, written: &mut Written) {
        match read_file(&self.cfg.paths.account) {
            Ok(file) => written.file = file,
            Err(e) => eprintln!("icloud-sessiond: reading {}: {e}", self.cfg.paths.account.display()),
        }
    }

    /// Another daemon (one winding down, without the bus name, finishing
    /// a sign-in or sign-out) changed `account.json` since this one last
    /// read or wrote it: what it stored is the account now. Forgets the
    /// one held, takes the file's as not read from the keyring yet (the
    /// next call that needs the jar reads it), and drops every write taken
    /// before, so none puts the old account over the new one.
    fn follow_disk(&self) {
        let mut written = lock(&self.written);
        let file = match read_file(&self.cfg.paths.account) {
            Ok(file) if file != written.file => file,
            _ => return,
        };
        let stored = file
            .as_deref()
            .and_then(|bytes| serde_json::from_slice::<Stored>(bytes).ok());
        eprintln!("icloud-sessiond: another icloud-sessiond changed the account; following it");
        written.file = file;
        written.secret = None;
        written.reason = read_reason(&self.cfg.paths.sign_out_reason);
        let mut st = lock(&self.state);
        st.save_seq += 1;
        written.seq = st.save_seq;
        st.follows += 1;
        st.account = None;
        st.unread = stored.map(Unread::pending);
        st.clear_account_runtime_state();
        st.generation += 1;
        st.keyring_failed = None;
        st.sign_out_reason = written.reason.clone();
        drop(st);
        drop(written);
        self.followed.store(true, Ordering::SeqCst);
        self.announce(false);
    }

    /// With the cookies of the account `account.json` names unread (the
    /// keyring failed before), tries the keyring again: `Ok` once they are
    /// read (or the account is gone), else why not.
    ///
    /// It holds the [`Change`] throughout, so a sign-in or sign-out
    /// meanwhile, of this daemon or another, writes after it, and a result
    /// for an account replaced meanwhile is dropped.
    fn retry_keyring(self: &Arc<Daemon>) -> Result<(), ServiceError> {
        if lock(&self.state).unread.is_none() {
            return Ok(());
        }
        let arrived = Instant::now();
        // `load_account` may write both stores, and must not read half of
        // another daemon's change, or of one a crash cut off.
        let change = self.change();
        self.settle_cut_off(&change);
        let mut written = lock(&self.written);
        let generation = {
            let st = lock(&self.state);
            if st.unread.is_none() {
                return Ok(());
            }
            // Waited behind a read that failed meanwhile (a dismissed
            // prompt, say): its answer is ours, not another prompt.
            if let Some((at, why)) = &st.keyring_failed
                && *at >= arrived
            {
                return Err(ServiceError::KeyringUnavailable(why.clone()));
            }
            st.generation
        };
        let result = load_account(&self.cfg.paths.account, self.secrets.as_ref());
        self.note_file(&mut written);
        let mut st = lock(&self.state);
        if st.generation != generation || st.unread.is_none() {
            return Ok(());
        }
        let unread_cap = st
            .unread
            .as_ref()
            .map(|u| u.stored.captured_at.clone())
            .unwrap_or_default();
        match result {
            Ok(loaded) => {
                // Signed in again: no reason it was signed out is kept (a
                // crash can leave one, written before `account.json` went,
                // or not yet removed after a sign-in wrote it).
                let (account, reason, ended_reason) = match loaded {
                    Loaded::Nobody => (None, None, None),
                    Loaded::Account(account) => (Some(*account), Some(""), None),
                    Loaded::SignedOut(reason) => (None, Some(reason), Some(reason)),
                };
                written.secret = account.as_ref().map(Account::secret);
                if account.is_some() {
                    eprintln!("icloud-sessiond: read the session's cookies from the keyring");
                }
                st.account = account;
                st.unread = None;
                st.generation += 1;
                if let Some(reason) = reason {
                    st.sign_out_reason = reason.into();
                }
                let restored = st.account.is_some();
                drop(st);
                if let Some(reason) = reason {
                    store_reason(&self.cfg.paths.sign_out_reason, &mut written, reason);
                }
                drop(written);
                if restored {
                    // Unknown until now: FindMyPasswordStored, and the
                    // automatic Find My sign-in, depend on it.
                    self.look_for_password();
                }
                self.announce(false);
                if let Some(reason) = ended_reason
                    && self.owned.load(Ordering::SeqCst)
                {
                    self.notify_ended(unread_cap, reason);
                }
                Ok(())
            }
            Err(unread) => {
                let why = unread.why.clone();
                st.unread = Some(unread);
                st.keyring_failed = Some((Instant::now(), why.clone()));
                Err(ServiceError::KeyringUnavailable(why))
            }
        }
    }

    /// Settles what a crash or a refusing keyring left owed: a change cut
    /// off ([`Daemon::settle_cut_off`]), then the removal of the session
    /// and the device trust a sign-out could not make (see
    /// `removal_pending`), unless an account was stored since. At start,
    /// and before a sign-in window opens: it starts with the stored trust,
    /// which must not be a signed-out account's, and its own change would
    /// replace the marker of one cut off.
    fn settle(&self) {
        let change = self.change();
        self.settle_cut_off(&change);
        if self.cfg.paths.removal_pending.exists() {
            self.remove_signed_out_under(&change);
        }
    }

    /// With nobody signed in, removes the session and the device trust
    /// from the keyring, owed a removal or not: a `SignOut()` with no
    /// account to forget leaves no session there either (one `account.json`
    /// did not go with and a start left: another account's, a damaged one,
    /// that of a sign-out or sign-in cut off between the keyring and
    /// `account.json`). A keyring that will not leaves the removal owed.
    /// Call under the [`Change`].
    fn remove_signed_out_under(&self, _change: &Change<'_>) {
        let _written = lock(&self.written);
        {
            let st = lock(&self.state);
            if st.account.is_some() || st.unread.is_some() {
                return;
            }
        }
        match self
            .secrets
            .remove_item(Kind::Session)
            .and_then(|()| self.secrets.remove_item(Kind::Trust))
        {
            Ok(_) => {
                eprintln!("icloud-sessiond: removed the signed-out session from the keyring");
                self.clear_removal_pending();
                self.clear_change_pending();
            }
            Err(e) => {
                eprintln!("icloud-sessiond: removing the signed-out session from the keyring: {e}");
                let marker = &self.cfg.paths.removal_pending;
                if let Err(e) = files::touch(marker) {
                    eprintln!("icloud-sessiond: writing {}: {e}", marker.display());
                }
            }
        }
    }

    /// The keyring's session item was replaced or removed. If a sign-out
    /// still owed its removal, the device trust that sign-out left is owed
    /// one too: it goes now, and the marker only once it has. Call under
    /// [`Daemon::written`].
    fn settle_owed_trust(&self) {
        if !self.cfg.paths.removal_pending.exists() {
            return;
        }
        match self.secrets.remove_item(Kind::Trust) {
            Ok(()) => self.clear_removal_pending(),
            Err(e) => {
                eprintln!("icloud-sessiond: removing the signed-out device trust from the keyring (retried later): {e}")
            }
        }
    }

    /// Takes the [`Change`], waiting for this process's and any other
    /// daemon's, then follows what another daemon changed meanwhile, or
    /// settles a change of its that a crash cut off (see
    /// [`Daemon::settle_cut_off`]): holding an account read before it, this
    /// daemon would otherwise write it over half of that change.
    fn change(&self) -> Change<'_> {
        let in_process = lock(&self.change);
        let path = &self.cfg.paths.change_lock;
        let file = match files::open_lock(path).and_then(|file| file.lock().map(|()| file)) {
            Ok(file) => Some(file),
            Err(e) => {
                eprintln!("icloud-sessiond: locking {}: {e}", path.display());
                None
            }
        };
        crash::point("lock", "change");
        let change = Change {
            _in_process: in_process,
            _among_daemons: file,
        };
        self.follow_disk();
        if lock(&self.state).account.is_some() {
            self.settle_cut_off(&change);
        }
        change
    }

    /// The account is about to change in the keyring and `account.json`,
    /// one after the other, as `pending` says. Call under the [`Change`].
    fn mark_change_pending(&self, pending: &Pending) {
        let marker = &self.cfg.paths.change_pending;
        if let Err(e) = pending.save(marker) {
            eprintln!("icloud-sessiond: writing {}: {e}", marker.display());
        }
    }

    fn clear_change_pending(&self) {
        let marker = &self.cfg.paths.change_pending;
        if let Err(e) = files::remove(marker) {
            eprintln!("icloud-sessiond: removing {}: {e}", marker.display());
        }
    }

    /// At start: a daemon killed between the keyring and `account.json`
    /// (`session-change-pending` is still there) left the change it was
    /// making half done. What the keyring holds says how far it got:
    ///
    /// - a sign-in whose session is in the keyring is finished:
    ///   `account.json` is written as the marker has it. One whose session
    ///   is not (the keyring still holds the account before, or none) is
    ///   undone: `account.json` is still that account's;
    /// - a sign-out (or Apple ending the session) that removed
    ///   `account.json` is finished: the session goes, and for a sign-out
    ///   the device trust. One that had not is undone.
    ///
    /// Under the [`Change`]: a daemon making such a change now (one winding
    /// down, finishing a sign-in) is waited for, and then has removed its
    /// marker. Also before the account is read from the keyring, which a
    /// locked keyring may have kept the start from settling, and at every
    /// [`Change`] taken holding an account read before another daemon's
    /// sign-in was cut off (a finished one is then followed). An item that is
    /// empty or not a session is kept for inspection, as [`load_account`]
    /// keeps it.
    fn settle_cut_off(&self, _change: &Change<'_>) {
        let paths = &self.cfg.paths;
        if !paths.change_pending.exists() {
            return;
        }
        let mut written = lock(&self.written);
        let pending = match Pending::load(&paths.change_pending) {
            Ok(Some(pending)) => pending,
            Ok(None) => return,
            Err(e) => {
                eprintln!("icloud-sessiond: reading {}: {e}", paths.change_pending.display());
                return;
            }
        };
        // Holding an account read from the stores, a marker for it (or a
        // sign-out's) is this daemon's own, left by a write that failed:
        // its next write retries. A sign-in to another is another daemon's
        // (one winding down) that a crash cut off after this one read.
        if let Some(held) = &lock(&self.state).account
            && (pending.account.as_ref())
                .is_none_or(|new| (&new.dsid, &new.captured_at) == (&held.dsid, &held.captured_at))
        {
            return;
        }
        let mut followed = false;
        let session = match self.secrets.get_item(Kind::Session) {
            Ok(item) => item.and_then(|text| serde_json::from_str::<SessionSecret>(&text).ok()),
            Err(e) => {
                eprintln!(
                    "icloud-sessiond: reading the keyring to settle a cut-off sign-in or sign-out (retried at the next start): {e}"
                );
                return;
            }
        };
        let account = Stored::load_or_set_aside(&paths.account).ok().flatten();
        let settled = match (pending.account, account, session) {
            (Some(new), old, Some(session))
                if session.dsid == new.dsid
                    && (old.as_ref().is_none_or(|old| old.dsid != new.dsid)
                        || (!session.captured_at.is_empty()
                            && session.captured_at == new.captured_at
                            && old.as_ref().is_none_or(|old| old.captured_at != new.captured_at))) =>
            {
                new.save(&paths.account).map_err(|e| e.to_string()).map(|()| {
                    eprintln!("icloud-sessiond: finished the sign-in a crash cut off");
                    store_reason(&paths.sign_out_reason, &mut written, "");
                    // The account now, read from the keyring next, as a
                    // followed one is: an account held before and the
                    // writes taken of it are dropped.
                    written.secret = None;
                    let mut st = lock(&self.state);
                    st.save_seq += 1;
                    written.seq = st.save_seq;
                    st.follows += 1;
                    st.generation += 1;
                    st.keyring_failed = None;
                    st.sign_out_reason.clear();
                    st.account = None;
                    st.clear_account_runtime_state();
                    st.unread = Some(Unread::pending(new));
                    followed = true;
                })
            }
            (None, None, session) => session
                .map_or(Ok(()), |_| self.secrets.remove_item(Kind::Session))
                .and_then(|()| match pending.forget_trust {
                    true => self.secrets.remove_item(Kind::Trust),
                    false => Ok(()),
                })
                .map(|()| eprintln!("icloud-sessiond: finished the sign-out a crash cut off")),
            _ => Ok(()),
        };
        self.note_file(&mut written);
        match settled {
            Ok(()) => self.clear_change_pending(),
            Err(e) => eprintln!(
                "icloud-sessiond: settling a sign-in or sign-out a crash cut off (retried at the next start): {e}"
            ),
        }
        drop(written);
        if followed {
            self.followed.store(true, Ordering::SeqCst);
            self.announce(false);
        }
    }

    /// Nothing of a signed-out account is left in the keyring: the
    /// session item and the device trust were each replaced or removed.
    fn clear_removal_pending(&self) {
        let marker = &self.cfg.paths.removal_pending;
        if let Err(e) = files::remove(marker) {
            eprintln!("icloud-sessiond: removing {}: {e}", marker.display());
        }
    }

    // ---------------------------------------------------------- validate

    /// Calls `/validate` unless the session is already fresh enough, then
    /// merges rotated cookies and new webservices. A 421/401 signs out (and
    /// silently renews in the background when a password is stored).
    fn ensure_fresh(self: &Arc<Daemon>, fresh: Fresh) -> Result<(), Refresh> {
        let arrived = Instant::now();
        let _one = lock(&self.validate_lock);
        let (cookie, params, dsid, apple_id, token_expiry, captured_at, generation, is_cn) = {
            let st = lock(&self.state);
            let generation = st.generation;
            let Some(a) = &st.account else {
                return Err(Refresh::SignedOut);
            };
            let last = st.last_attempt.filter(|at| at.generation == generation);
            // Waited behind an attempt that finished meanwhile: its answer
            // is ours too, rather than another serial round trip to Apple.
            if let Some(at) = last.filter(|at| at.finished >= arrived) {
                return if at.ok { Ok(()) } else { Err(Refresh::Failed) };
            }
            if let Fresh::Since(t) = fresh {
                if a.validated_at >= t {
                    return Ok(());
                }
                if last.is_some_and(|at| !at.ok && at.finished.elapsed() < self.cfg.validate_retry) {
                    return Err(Refresh::Failed);
                }
            }
            let is_cn = a
                .cookies
                .iter()
                .any(|c| cookies::domain_within(&c.domain, "icloud.com.cn"))
                || a.webservices.values().any(|u| {
                    url::Url::parse(u)
                        .ok()
                        .and_then(|parsed| parsed.host_str().map(|h| cookies::domain_within(h, "icloud.com.cn")))
                        .unwrap_or(false)
                });
            (
                a.cookie_header(time::now_secs()),
                a.client_params.clone(),
                a.dsid.clone(),
                a.apple_id.clone(),
                cookies::token_expiry(&a.cookies),
                a.captured_at.clone(),
                generation,
                is_cn,
            )
        };
        let setup_url = if is_cn && self.cfg.setup_url == "https://setup.icloud.com" {
            apple::SETUP_URL_CN
        } else {
            &self.cfg.setup_url
        };
        // An answer about another account says nothing about this one: none
        // of it (name, webservices, cookies) is kept. A failed validate.
        let result = apple::validate(&self.agent, setup_url, &cookie, &params, Some(&dsid)).and_then(|v| {
            if v.dsid == dsid {
                return Ok(v);
            }
            Err(ValidateError::Failed(format!(
                "/validate answered for another account (dsid {}, signed in as {dsid}); not kept",
                v.dsid
            )))
        });
        let mut st = lock(&self.state);
        // Signed out or signed in again meanwhile: this answer is about a
        // jar we no longer hold.
        // (Every change of `account` bumps the generation, so the same
        // generation still holds the account that was validated.)
        let same = st.generation == generation;
        let prev_fail = st.last_attempt.filter(|at| at.generation == generation && !at.ok);
        if same {
            let (ok, offline, failures) = match &result {
                Ok(_) => (true, false, 0),
                Err(ValidateError::Offline(_)) => (false, true, prev_fail.map_or(1, |p| p.failures.saturating_add(1))),
                Err(_) => (false, false, prev_fail.map_or(1, |p| p.failures.saturating_add(1))),
            };
            st.last_attempt = Some(Attempt {
                finished: Instant::now(),
                ok,
                offline,
                failures,
                generation,
            });
        }
        let mut save = None;
        let mut validated = None;
        let mut on_signed_out = None;
        let outcome = match result {
            Ok(v) => {
                if same && let Some(prev) = prev_fail.filter(|p| p.failures > 1) {
                    eprintln!(
                        "icloud-sessiond: /validate succeeded again after {} failed attempt(s)",
                        prev.failures
                    );
                }
                if let Some(a) = st.account.as_ref().filter(|_| same) {
                    validated = Some(((a.dsid.clone(), a.captured_at.clone()), v));
                }
                Ok(())
            }
            Err(ValidateError::SignedOut(why)) => {
                if same {
                    let expiry_note = describe_token_expiry(token_expiry, time::now_secs());
                    eprintln!("icloud-sessiond: Apple ended the session ({why}; {expiry_note}); signed out");
                    let waiting = LoginBlock::is_blocked(st.session_renew_block);
                    let renew_target = if st.password_stored && !st.signing_in && !waiting {
                        Some((st.signin_seq, apple_id, dsid))
                    } else {
                        None
                    };
                    let notify_now = renew_target.is_none() && !st.signing_in;
                    save = Some(self.forget(&mut st, SESSION_ENDED, false));
                    if renew_target.is_some() || notify_now {
                        on_signed_out = Some((renew_target, captured_at));
                    }
                }
                Err(Refresh::SignedOut)
            }
            Err(ValidateError::Offline(msg)) => {
                if !same || prev_fail.is_none_or(|p| !p.offline) {
                    eprintln!("icloud-sessiond: {msg}");
                }
                Err(Refresh::Failed)
            }
            Err(ValidateError::Failed(msg)) => {
                eprintln!("icloud-sessiond: {msg}");
                Err(Refresh::Failed)
            }
        };
        drop(st);
        if let Some(save) = save {
            self.write(save);
        }
        // Into the sign-in validated, made again on it if another daemon's
        // write of it is followed meanwhile, so no rotation is dropped.
        if let Some((sign_in, v)) = validated {
            self.apply_following(
                |a| (&a.dsid, &a.captured_at) == (&sign_in.0, &sign_in.1),
                |a| {
                    cookies::merge_set_cookies(&mut a.cookies, &v.set_cookies, time::now_secs());
                    a.webservices = v.webservices.clone();
                    a.apple_id = v.apple_id.clone();
                    a.full_name = v.full_name.clone();
                    a.validated_at = time::now_secs();
                    true
                },
            );
        }
        self.announce(false);
        if outcome.is_ok() {
            self.check_expiry_and_renew();
        } else if let Some((renew_target, cap)) = on_signed_out {
            if let Some((seq, apple_id, dsid)) = renew_target {
                self.renew_session_in_background(seq, apple_id, dsid, cap, RenewWhy::Ended, None);
            } else {
                self.notify_ended(cap, SESSION_ENDED);
            }
        }
        outcome
    }

    /// [`Daemon::ensure_fresh`] with [`Daemon::fresh_enough`] on its own
    /// thread, unless one is running already; nobody waits for it. What it
    /// finds is announced as any `/validate`'s is: a 421/401 signs out and
    /// `PropertiesChanged` says so.
    fn refresh_in_background(self: &Arc<Daemon>) {
        if self.refreshing.swap(true, Ordering::SeqCst) {
            return;
        }
        let me = self.clone();
        thread::spawn(move || {
            let _ = me.ensure_fresh(me.fresh_enough());
            me.refreshing.store(false, Ordering::SeqCst);
        });
    }

    // ----------------------------------------------------------- methods

    /// Validated within `validate_max_age`.
    fn fresh_enough(&self) -> Fresh {
        Fresh::Since(time::now_secs().saturating_sub(whole_secs(self.cfg.validate_max_age)))
    }

    /// Hands out the jar. One validated within `handout_max_age` goes out
    /// at once, and if it is due (older than `validate_max_age`) is
    /// revalidated behind the caller: Apple almost surely still takes it,
    /// and if not, the app's request gets 421/401 and
    /// `ReportSignInRequired()` confirms. An older one is validated first.
    fn session(self: &Arc<Daemon>) -> Result<SessionReply, ServiceError> {
        self.retry_keyring()?;
        let validated_at = lock(&self.state).account.as_ref().map(|a| a.validated_at);
        let Some(validated_at) = validated_at else {
            return Err(lock(&self.state).sign_in_required());
        };
        let age = time::now_secs().saturating_sub(validated_at);
        if age >= whole_secs(self.cfg.handout_max_age) {
            match self.ensure_fresh(self.fresh_enough()) {
                Err(Refresh::SignedOut) => return Err(lock(&self.state).sign_in_required()),
                // Apple unreachable: hand out what we have; the app's own
                // request will fail the same way and say so.
                Err(Refresh::Failed) | Ok(()) => {}
            }
        } else if age >= whole_secs(self.cfg.validate_max_age) {
            self.refresh_in_background();
        }
        let st = lock(&self.state);
        let a = st.account.as_ref().ok_or_else(|| st.sign_in_required())?;
        Ok((
            a.cookie_header(time::now_secs()),
            reply_map(&a.client_params),
            reply_map(&a.webservices),
        ))
    }

    /// `MergeCookies()`, and `MergeCookiesFor()` with the `dsid` the
    /// cookies belong to.
    fn merge_cookies(self: &Arc<Daemon>, dsid: Option<&str>, set_cookies: &[String]) -> Result<(), ServiceError> {
        self.merge_into(dsid, set_cookies, |a| Some(&mut a.cookies))
    }

    /// Merges `Set-Cookie`s a client got into the jar `jar` picks of the
    /// account (none: nothing to do), and stores the account if it changed.
    /// With `dsid`, the account the client got them for: `SignInRequired`,
    /// and nothing merged, unless that is the account held now. Merged
    /// only into the sign-in held when the call came (checked under the
    /// same lock as the merge, so no sign-in comes between): made again
    /// after a follow, merging by name keeps the other daemon's cookies,
    /// but a later sign-in's jar must not get an earlier one's.
    fn merge_into(
        self: &Arc<Daemon>,
        dsid: Option<&str>,
        set_cookies: &[String],
        jar: impl Fn(&mut Account) -> Option<&mut Vec<Cookie>>,
    ) -> Result<(), ServiceError> {
        self.retry_keyring()?;
        let sign_in = {
            let st = lock(&self.state);
            match st.account.as_ref() {
                Some(a) if dsid.is_none_or(|dsid| a.dsid == dsid) => (a.dsid.clone(), a.captured_at.clone()),
                Some(_) => return Err(st.sign_in_required()),
                None if dsid.is_some() => return Err(st.sign_in_required()),
                None => return Ok(()),
            }
        };
        self.apply_following(
            |a| (&a.dsid, &a.captured_at) == (&sign_in.0, &sign_in.1),
            |a| jar(a).is_some_and(|jar| cookies::merge_set_cookies(jar, set_cookies, time::now_secs())),
        );
        self.announce(false);
        Ok(())
    }

    /// Makes a change of the account (`apply`: whether it changed
    /// anything) and writes it, if the account held is one `same` accepts.
    /// Another daemon's change followed before the write (see
    /// [`Daemon::follow_disk`]) drops it with the account it was made on:
    /// it is made again on the account followed, read from the keyring,
    /// if that one is accepted too (a few times at most). Whether an
    /// accepted account was held.
    fn apply_following(
        self: &Arc<Daemon>,
        same: impl Fn(&Account) -> bool,
        apply: impl Fn(&mut Account) -> bool,
    ) -> bool {
        for _ in 0..3 {
            if self.retry_keyring().is_err() {
                return false;
            }
            let mut st = lock(&self.state);
            let follows = st.follows;
            let Some(account) = st.account.as_mut().filter(|a| same(a)) else {
                return false;
            };
            if !apply(account) {
                return true;
            }
            let save = self.save_account(&mut st);
            drop(st);
            self.write(save);
            if lock(&self.state).follows == follows {
                return true;
            }
        }
        true
    }

    /// Confirms with Apple before signing every app out. A 2xx keeps the
    /// session; an unreachable Apple changes
    /// nothing. A `/validate` that finishes after the report arrived counts
    /// as the confirmation, so a burst of reports costs one round trip.
    /// Returns whether the account is still signed in.
    fn report_sign_in_required(self: &Arc<Daemon>) -> Result<bool, ServiceError> {
        self.retry_keyring()?;
        Ok(match self.ensure_fresh(Fresh::Confirm) {
            Ok(()) | Err(Refresh::Failed) => lock(&self.state).account.is_some(),
            Err(Refresh::SignedOut) => false,
        })
    }

    /// `FindMySession()`: the Find My jar's cookie header and client params.
    /// With no jar, and a password stored, signs in to Find My first.
    fn find_my_session(self: &Arc<Daemon>) -> Result<FindMyReply, ServiceError> {
        self.retry_keyring()?;
        let held = |st: &State| -> Result<Option<FindMyReply>, ServiceError> {
            let now = time::now_secs();
            let a = st.account.as_ref().ok_or_else(|| st.sign_in_required())?;
            Ok(a.find_my
                .as_ref()
                .filter(|f| cookies::find_my_cookie(&f.cookies, now))
                .map(|f| (cookies::header(&f.cookies, now), reply_map(&f.client_params))))
        };
        if let Some(jar) = held(&lock(&self.state))? {
            return Ok(jar);
        }
        self.auto_find_my_login(LoginWhy::NoJar);
        held(&lock(&self.state))?.ok_or_else(find_my_auth_required)
    }

    /// `MergeFindMyCookies()`: `Set-Cookie`s a client got from Find My.
    fn merge_find_my_cookies(
        self: &Arc<Daemon>,
        dsid: Option<&str>,
        set_cookies: &[String],
    ) -> Result<(), ServiceError> {
        self.merge_into(dsid, set_cookies, |a| a.find_my.as_mut().map(|f| &mut f.cookies))
    }

    /// A client got HTTP 450 from Find My: its session is spent. Forgets
    /// the Find My jar, then signs in to Find My again if a password is
    /// stored. Returns whether a new jar is held (the client retries once).
    fn report_find_my_auth_required(self: &Arc<Daemon>) -> Result<bool, ServiceError> {
        self.retry_keyring()?;
        Ok(self.auto_find_my_login(LoginWhy::Reported))
    }

    // ------------------------------------------------ Find My password

    /// An in-memory fingerprint of a password, to recognise one Apple
    /// refused without keeping it.
    fn fingerprint(&self, apple_id: &str, password: &str) -> u64 {
        self.fingerprint_key.hash_one((apple_id, password))
    }

    /// Looks in the keyring for the account's password, for
    /// `FindMyPasswordStored`; the caller announces it.
    fn look_for_password(&self) {
        let Some((apple_id, generation)) = ({
            let st = lock(&self.state);
            st.account.as_ref().map(|a| (a.apple_id.clone(), st.generation))
        }) else {
            return;
        };
        let stored = match self.secrets.contains(&apple_id) {
            Ok(stored) => stored,
            Err(e) => {
                eprintln!("icloud-sessiond: looking for the stored password: {e}");
                false
            }
        };
        let mut st = lock(&self.state);
        if st.generation == generation {
            st.password_stored = stored;
        }
    }

    /// Signs in to Find My in the hidden autofill window with a fresh jar
    /// and, if it worked for the account it was made for, keeps that jar
    /// (and the window's client params) as the Find My jar. The window
    /// starts with the main jar's cookies ([`Daemon::window_cookies`]), but
    /// what it prints is kept apart: the main jar is not touched. Records the attempt and what
    /// it means for the next one. Call under `find_my_login_lock`.
    fn find_my_login(
        self: &Arc<Daemon>,
        generation: u64,
        apple_id: &str,
        dsid: &str,
        password: &str,
    ) -> Result<(), LoginError> {
        let fingerprint = self.fingerprint(apple_id, password);
        // Apple's own sign-in page, filled in as a password manager would
        // (a plain-password accountLogin answers 421 now). The page's Find
        // My call answering is what completes it.
        let result = self
            .autofill_find_my(generation, apple_id, password)
            .and_then(|(jar, params, found, trust)| {
                same_account(found, dsid).map_err(LoginError::Failed)?;
                Ok((jar, params, trust))
            });
        let mut st = lock(&self.state);
        let finished = Instant::now();
        st.find_my_last_login = Some(LoginAttempt {
            finished,
            ok: result.is_ok(),
        });
        match &result {
            Ok(_) => {
                st.find_my_block = None;
                st.session_renew_block = None;
                st.find_my_last_ok = Some((finished, fingerprint));
            }
            Err(LoginError::Rejected) => {
                st.find_my_block = Some(LoginBlock::Password(fingerprint));
                st.session_renew_block = Some(LoginBlock::Password(fingerprint));
            }
            // A SignOut closed the window: that says nothing about Apple.
            Err(LoginError::Failed(_)) if st.generation != generation => {}
            Err(LoginError::Failed(_)) => {
                st.find_my_block = Some(LoginBlock::Until(finished + self.cfg.validate_retry))
            }
        }
        let (jar, params, trust) = result?;
        drop(st);
        // Kept for the same Apple ID, even if another daemon's change was
        // followed meanwhile (a SignOut closes the window).
        let jar = FindMyJar::captured_now(jar, params);
        let kept = self.apply_following(
            |a| a.dsid == dsid,
            |a| {
                a.find_my = Some(jar.clone());
                true
            },
        );
        if !kept {
            return Err(LoginError::Failed("signed out meanwhile".into()));
        }
        // The window shows itself when Apple asks for a code, and may have
        // been trusted then.
        self.keep_trust(&trust, |st| {
            (st.account.as_ref())
                .filter(|a| a.dsid == dsid)
                .map(|a| (a.apple_id.clone(), a.dsid.clone()))
        });
        Ok(())
    }

    /// Signs in to Find My with the stored password, unless there is none,
    /// Apple refused it, or Apple was unreachable a moment ago. `Reported`
    /// forgets the jar a client got 450 with first; `NoJar` does nothing
    /// if a jar is held by now. Concurrent callers share one attempt.
    /// Returns whether a Find My jar is held afterwards.
    fn auto_find_my_login(self: &Arc<Daemon>, why: LoginWhy) -> bool {
        let arrived = Instant::now();
        let _one = lock(&self.find_my_login_lock);
        let mut save = None;
        let found = {
            let mut st = lock(&self.state);
            // Waited behind a sign-in that finished meanwhile: its answer
            // is ours too (a 450 about the jar it replaced forgets nothing).
            if let Some(at) = st.find_my_last_login.filter(|at| at.finished >= arrived) {
                return at.ok && st.account.as_ref().is_some_and(|a| a.find_my.is_some());
            }
            let recent_ok = st
                .find_my_last_ok
                .filter(|(at, _)| at.elapsed() < self.cfg.validate_retry);
            let Some(a) = st.account.as_mut() else {
                return false;
            };
            match why {
                LoginWhy::NoJar if a.find_my_ready(time::now_secs()) => return true,
                LoginWhy::NoJar => {}
                LoginWhy::Reported => {
                    if a.find_my.take().is_some() {
                        eprintln!("icloud-sessiond: Find My asked for the password again");
                        save = Some(self.save_account(&mut st));
                    }
                    // Find My refused the session the stored password just
                    // made: signing in again would only do the same.
                    if let Some((_, fingerprint)) = recent_ok {
                        eprintln!(
                            "icloud-sessiond: Find My refused the session the stored password made; \
                             not signing in again until the password changes"
                        );
                        st.find_my_block = Some(LoginBlock::Password(fingerprint));
                    }
                }
            }
            let a = st.account.as_ref().expect("checked above");
            let found = (a.apple_id.clone(), a.dsid.clone(), st.generation);
            let waiting = LoginBlock::is_waiting(st.find_my_block);
            (st.password_stored && !waiting).then_some(found)
        };
        if let Some(save) = save {
            self.write(save);
        }
        self.announce(false);
        let Some((apple_id, dsid, generation)) = found else {
            return false;
        };
        let password: Password = match self.secrets.get(&apple_id) {
            Ok(Some(p)) => p,
            Ok(None) => {
                let mut st = lock(&self.state);
                if st.generation == generation {
                    st.password_stored = false;
                }
                drop(st);
                self.announce(false);
                return false;
            }
            Err(e) => {
                eprintln!("icloud-sessiond: reading the stored password: {e}");
                return false;
            }
        };
        let fingerprint = self.fingerprint(&apple_id, &password);
        if LoginBlock::blocks_password(lock(&self.state).find_my_block, fingerprint) {
            return false;
        }
        let result = self.find_my_login(generation, &apple_id, &dsid, &password);
        drop(password);
        match result {
            Ok(()) => eprintln!("icloud-sessiond: signed in to Find My with the stored password"),
            Err(LoginError::Rejected) => eprintln!(
                "icloud-sessiond: Apple refused the stored password for Find My; \
                 not trying it again until it changes (icloud auth password add)"
            ),
            Err(LoginError::Failed(m)) => eprintln!("icloud-sessiond: Find My sign-in: {m}"),
        }
        self.announce(false);
        lock(&self.state).account.as_ref().is_some_and(|a| a.find_my.is_some())
    }

    /// `SetPassword()`: signs in to Find My with `password` once, keeping
    /// the jar if that works, and stores the password in the keyring for
    /// the signed-in Apple ID unless Apple refused it: a sign-in that
    /// failed for another reason is reported, with the password stored.
    fn set_password(self: &Arc<Daemon>, password: Password) -> Result<(), ServiceError> {
        if password.is_empty() {
            return Err(ServiceError::Failed("the password is empty".into()));
        }
        if password.contains(['\n', '\r']) {
            return Err(ServiceError::Failed("the password cannot contain a newline".into()));
        }
        // Signed in with the jars unread (keyring locked at start): read
        // them now, or say why not.
        self.retry_keyring()?;
        let _one = lock(&self.find_my_login_lock);
        let (apple_id, dsid, generation) = {
            let st = lock(&self.state);
            let a = st.account.as_ref().ok_or_else(|| st.sign_in_required())?;
            (a.apple_id.clone(), a.dsid.clone(), st.generation)
        };
        let result = self.find_my_login(generation, &apple_id, &dsid, &password);
        self.announce(false);
        // Only Apple refusing the password keeps it out of the keyring; any
        // other failure (a changed or misread endpoint) says nothing about
        // the password, which usually comes from the user's own vault.
        let login_failure = match result {
            Ok(()) => None,
            Err(LoginError::Rejected) => {
                return Err(ServiceError::PasswordRejected(format!(
                    "Apple refused the password for {apple_id}; nothing stored"
                )));
            }
            Err(LoginError::Failed(m)) => Some(m),
        };
        let still_same = lock(&self.state).generation == generation;
        if !still_same {
            return Err(ServiceError::Failed(
                "signed out while checking the password; nothing stored".into(),
            ));
        }
        self.secrets
            .set(&apple_id, &password)
            .map_err(|e| ServiceError::Failed(format!("storing the password in the keyring failed: {e}")))?;
        eprintln!("icloud-sessiond: stored the Apple ID password for {apple_id} in the keyring");
        let mut st = lock(&self.state);
        if st.generation == generation {
            st.password_stored = true;
            st.session_renew_block = None;
        }
        drop(st);
        self.announce(false);
        self.check_expiry_and_renew();
        match login_failure {
            None => Ok(()),
            Some(m) => Err(ServiceError::Failed(format!(
                "stored the password, but the Find My sign-in with it failed: {m}"
            ))),
        }
    }

    /// `ForgetPassword()`: removes the stored password(s); the session's
    /// keyring item stays.
    fn forget_password(&self) -> Result<(), ServiceError> {
        let _one = lock(&self.find_my_login_lock);
        let n = self.secrets.forget_passwords().map_err(ServiceError::Failed)?;
        eprintln!("icloud-sessiond: removed {n} stored password(s) from the keyring");
        let mut st = lock(&self.state);
        st.password_stored = false;
        st.find_my_block = None;
        st.session_renew_block = None;
        drop(st);
        self.announce(false);
        Ok(())
    }

    /// `AuthorizeFindMy()`: the sign-in window on Find My, for the
    /// signed-in account; signed out, there is none to authorize it for.
    fn authorize_find_my(self: &Arc<Daemon>) -> Result<(), ServiceError> {
        self.retry_keyring()?;
        {
            let st = lock(&self.state);
            if st.account.is_none() {
                return Err(st.sign_in_required());
            }
        }
        self.sign_in(true);
        Ok(())
    }

    /// Opens the sign-in window (`find`: on Find My, to authorize it)
    /// unless one is open. The outcome arrives as property changes.
    fn sign_in(self: &Arc<Daemon>, find: bool) {
        let (seq, cancelled_renew) = {
            let mut renew = lock(&self.renew_child);
            let mut st = lock(&self.state);
            if st.signing_in {
                return;
            }
            st.signing_in = true;
            st.signin_seq += 1;
            let cancelled = renew.take().map(|(_, c)| c);
            (st.signin_seq, cancelled)
        };
        if let Some(child) = cancelled_renew {
            kill(child);
        }
        self.announce(false);
        let me = self.clone();
        thread::spawn(move || {
            let result = me.run_sign_in(seq, find);
            let what = if find { "Find My authorization" } else { "sign-in" };
            let failed = match &result {
                Ok(()) => None,
                Err(NotKept::Closed(e)) => {
                    eprintln!("icloud-sessiond: {what}: {e}");
                    None
                }
                Err(NotKept::Failed(e)) => {
                    eprintln!("icloud-sessiond: {what}: {e}");
                    (!find).then_some(e)
                }
            };
            // Look up any stored password for the newly signed-in account
            // *before* flipping `SigningIn` to false, so callers waiting on
            // `SigningIn` (like `icloud auth sign-in`) see the accurate
            // `FindMyPasswordStored` property immediately.
            if result.is_ok() && !find {
                me.look_for_password();
            }
            // A sign-in the person finished that could not be kept says
            // why where they look (status, the apps' banner, the CLI), not
            // only in the journal. Lock order: `written`, then `state`.
            let mut written = failed.map(|_| lock(&me.written));
            let mut st = lock(&me.state);
            let mut reason = None;
            // A SignOut (and maybe a new SignIn) took over this window.
            if st.signin_seq == seq {
                st.signing_in = false;
                if let Some(e) = failed
                    && st.account.is_none()
                    && st.unread.is_none()
                {
                    st.sign_out_reason = format!("The last sign-in could not be kept: {e}");
                    reason = Some(st.sign_out_reason.clone());
                }
            }
            st.last_activity = Instant::now();
            drop(st);
            if let (Some(reason), Some(written)) = (reason, written.as_mut()) {
                store_reason(&me.cfg.paths.sign_out_reason, written, &reason);
            }
            drop(written);
            me.announce(false);
        });
    }

    /// The device-trust cookies stored in the keyring, unless a sign-out
    /// removal or cut-off change is still pending.
    fn stored_trust_cookies(&self) -> Vec<Cookie> {
        // A removal still owed, or a change cut off that the keyring kept
        // from being settled: what the keyring holds may be a signed-out
        // account's trust, which no window gets.
        let paths = &self.cfg.paths;
        let trust = if paths.removal_pending.exists() || paths.change_pending.exists() {
            Ok(None)
        } else {
            self.read_trust()
        };
        match trust {
            Ok(trust) => trust.map(|t| t.cookies).unwrap_or_default(),
            Err(e) => {
                eprintln!("icloud-sessiond: reading the device trust from the keyring: {e}");
                Vec::new()
            }
        }
    }

    /// The cookies a sign-in window starts with (`--cookies`), as its first
    /// line of stdin: the device trust from the keyring, so Apple can skip
    /// 2FA, and (when `include_session` is true, i.e. Find My) the account's
    /// jar, so Find My opens already signed in. Main-session sign-in and
    /// renewal pass `include_session = false` so `www.icloud.com` asks for a
    /// fresh sign-in instead of capturing the old expiring token back.
    fn window_cookies(&self, include_session: bool) -> Zeroizing<String> {
        let mut jar = self.stored_trust_cookies();
        if include_session && let Some(account) = lock(&self.state).account.as_ref() {
            jar.extend(account.cookies.iter().cloned());
        }
        let mut line = Zeroizing::new(serde_json::to_string(&jar).expect("cookies serialize"));
        line.push('\n');
        line
    }

    /// Counts a sign-in window in until the guard drops.
    fn window_opened(&self) -> Window<'_> {
        self.windows.fetch_add(1, Ordering::SeqCst);
        Window(self)
    }

    /// Starts a sign-in window with `args`, parked in `slot` under `key`
    /// (the value `current` reads from the state now, or a SignOut has
    /// cancelled it already), and counts it in: its stdin, what it prints,
    /// and the count's guard for [`Daemon::finish_window`].
    fn spawn_window(
        &self,
        slot: &Mutex<Option<(u64, Child)>>,
        key: u64,
        current: impl FnOnce(&State) -> u64,
        args: &[&str],
    ) -> Result<(ChildStdin, WindowOutput, Window<'_>), WindowError> {
        let bin = &self.cfg.signin_bin;
        let display = session_display();
        // Spawned under the slot's lock, so a SignOut either sees the
        // child (and kills it) or has already moved `key` on.
        let mut slot = lock(slot);
        if current(&lock(&self.state)) != key {
            return Err(WindowError::Cancelled);
        }
        let mut child = Command::new(bin)
            .args(args)
            .envs(display)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| WindowError::Failed(spawn_error(bin, &e)))?;
        let stdin = child.stdin.take().expect("stdin is piped");
        let stdout = child.stdout.take().expect("stdout is piped");
        let stderr = child.stderr.take().expect("stderr is piped");
        *slot = Some((key, child));
        let output = WindowOutput {
            stdout,
            failure: thread::spawn(move || window_failure(stderr)),
        };
        Ok((stdin, output, self.window_opened()))
    }

    /// Reads all a window prints, then takes it back out of its slot and
    /// waits for it: how it exited, what it printed, and the `code` of the
    /// error it ended with, if it said why it failed.
    fn finish_window(
        &self,
        slot: &Mutex<Option<(u64, Child)>>,
        key: u64,
        output: WindowOutput,
        window: Window<'_>,
    ) -> Result<(ExitStatus, Vec<u8>, Option<String>), WindowError> {
        let WindowOutput { stdout, failure } = output;
        let read = read_at_most(stdout, WINDOW_OUTPUT_MAX);
        let mut child = take_window(slot, key)?;
        if read.is_err() {
            // Still running, and printing: no more of it is read.
            let _ = child.kill();
        }
        let status = child
            .wait()
            .map_err(|e| WindowError::Failed(format!("waiting for {}: {e}", self.cfg.signin_bin.display())))?;
        drop(window);
        let out = read.map_err(|e| WindowError::Failed(format!("reading the sign-in window's output: {e}")))?;
        // The window has exited, so its stderr is closed and the reader ends.
        let failure = failure.join().unwrap_or_default();
        Ok((status, out, failure.filter(|_| !status.success())))
    }

    /// Shared hidden `--autofill --cookies` window launcher used by both Find
    /// My (`--find`) and main-session renewal. Credentials reach stdin only and
    /// are zeroized immediately after writing.
    #[allow(clippy::too_many_arguments)]
    fn run_autofill_window(
        &self,
        slot: &Mutex<Option<(u64, Child)>>,
        key: u64,
        current: impl FnOnce(&State) -> u64,
        args: &[&str],
        include_session: bool,
        apple_id: &str,
        password: &str,
        crash_target: Option<&str>,
        label: &str,
    ) -> Result<Vec<u8>, LoginError> {
        let bin = &self.cfg.signin_bin;
        let failed = |m: String| LoginError::Failed(m);
        let cookies = self.window_cookies(include_session);
        let (mut stdin, output, window) = self.spawn_window(slot, key, current, args)?;
        {
            let mut input = Zeroizing::new(format!("{}{apple_id}\n{password}\n", *cookies));
            let written = stdin.write_all(input.as_bytes());
            zeroize::Zeroize::zeroize(&mut *input);
            drop(stdin);
            if let Err(e) = written {
                kill(take_window(slot, key)?);
                return Err(failed(format!("giving the sign-in window the password: {e}")));
            }
        }
        let (status, out, failure) = self.finish_window(slot, key, output, window)?;
        if let Some(target) = crash_target {
            crash::point("captured", target);
        }
        if failure.as_deref() == Some(PASSWORD_REJECTED) {
            return Err(LoginError::Rejected);
        }
        if !status.success() {
            return Err(failed(format!(
                "{label} did not finish ({} exited with {status})",
                bin.display()
            )));
        }
        Ok(out)
    }

    /// Runs the sign-in window hidden in `--find --autofill` mode: it signs
    /// in on Apple's own page with the stored password (showing itself only
    /// if Apple asks for more, like a 2FA code) and prints the jar once Find
    /// My answers. The password reaches it only on its stdin. A SignOut
    /// meanwhile (the account's `generation` gone) closes it.
    fn autofill_find_my(&self, generation: u64, apple_id: &str, password: &str) -> Result<FindMyCapture, LoginError> {
        let out = self.run_autofill_window(
            &self.autofill_child,
            generation,
            |st| st.generation,
            &["--find", "--autofill", "--cookies"],
            true,
            apple_id,
            password,
            Some("autofill"),
            "the Find My sign-in",
        )?;
        find_my_capture(&out).map_err(LoginError::Failed)
    }

    /// Runs the sign-in window hidden in `--autofill --cookies` mode for the
    /// main session, starting with ONLY the stored device trust so Apple
    /// issues a fresh session token (and skips 2FA when trusted). Shows itself
    /// only if Apple asks for more. A `SignOut` or manual `SignIn` meanwhile
    /// (`signin_seq` moved on) closes it.
    fn autofill_session(&self, seq: u64, apple_id: &str, password: &str) -> Result<Capture, LoginError> {
        let out = self.run_autofill_window(
            &self.renew_child,
            seq,
            |st| st.signin_seq,
            &["--autofill", "--cookies"],
            false,
            apple_id,
            password,
            None,
            "the session renewal",
        )?;
        parse_capture(&out).map_err(LoginError::Failed)
    }

    /// Validates a main-session window capture with Apple and builds the
    /// [`Account`] and its device trust cookies. If `expected_dsid` is set
    /// (automatic renewal), refuses a capture for another Apple ID.
    fn validate_capture(
        &self,
        capture: Capture,
        expected_dsid: Option<&str>,
    ) -> Result<(Account, Vec<Cookie>), String> {
        let trust = capture.trust();
        let (mut jar, params) = capture.into_parts();
        if jar.is_empty() {
            return Err("the sign-in window captured no icloud.com cookies".into());
        }
        let now = time::now_secs();
        let is_cn = jar.iter().any(|c| cookies::domain_within(&c.domain, "icloud.com.cn"));
        let setup_url = if is_cn && self.cfg.setup_url == "https://setup.icloud.com" {
            apple::SETUP_URL_CN
        } else {
            &self.cfg.setup_url
        };
        let v = apple::validate(&self.agent, setup_url, &cookies::header(&jar, now), &params, None).map_err(
            |e| match e {
                ValidateError::SignedOut(why) => format!("Apple did not accept the captured session ({why})"),
                ValidateError::Offline(m) | ValidateError::Failed(m) => m,
            },
        )?;
        if let Some(expected) = expected_dsid
            && v.dsid != expected
        {
            return Err(format!(
                "session renewal signed in as another Apple ID (dsid {}, expected {expected}); not kept",
                v.dsid
            ));
        }
        cookies::merge_set_cookies(&mut jar, &v.set_cookies, now);
        let account = Account {
            apple_id: v.apple_id,
            dsid: v.dsid,
            full_name: v.full_name,
            cookies: jar,
            client_params: params,
            webservices: v.webservices,
            validated_at: now,
            captured_at: time::rfc3339_millis(time::now_ms()),
            find_my: None,
        };
        Ok((account, trust))
    }

    /// Checks whether the signed-in session is within `renew_before` of
    /// expiring: with a stored password (and not blocked), silently renews in
    /// the background; otherwise sends a desktop notification once per stage.
    fn check_expiry_and_renew(self: &Arc<Daemon>) {
        enum Action {
            None,
            Renew {
                seq: u64,
                apple_id: String,
                dsid: String,
                captured_at: String,
                stage: notify::Stage,
                left: u64,
            },
            Notify {
                captured_at: String,
                stage: notify::Stage,
                left: u64,
            },
        }
        let action = {
            let st = lock(&self.state);
            let Some(a) = st.account.as_ref() else {
                return;
            };
            let expires_at = cookies::token_expiry(&a.cookies);
            let Some((stage, left)) =
                notify::expiring_stage(expires_at, time::now_secs(), whole_secs(self.cfg.renew_before))
            else {
                return;
            };
            if st.signing_in {
                Action::None
            } else {
                let blocked = LoginBlock::is_blocked(st.session_renew_block);
                if st.password_stored && !blocked {
                    Action::Renew {
                        seq: st.signin_seq,
                        apple_id: a.apple_id.clone(),
                        dsid: a.dsid.clone(),
                        captured_at: a.captured_at.clone(),
                        stage,
                        left,
                    }
                } else if !self.renewing.load(Ordering::SeqCst) {
                    Action::Notify {
                        captured_at: a.captured_at.clone(),
                        stage,
                        left,
                    }
                } else {
                    Action::None
                }
            }
        };
        match action {
            Action::None => {}
            Action::Renew {
                seq,
                apple_id,
                dsid,
                captured_at,
                stage,
                left,
            } => self.renew_session_in_background(
                seq,
                apple_id,
                dsid,
                captured_at,
                RenewWhy::Expiring,
                Some((stage, left)),
            ),
            Action::Notify {
                captured_at,
                stage,
                left,
            } => self.notify_expiring(captured_at, stage, left),
        }
    }

    /// Runs [`Daemon::renew_session`] on its own thread unless one is already
    /// running.
    fn renew_session_in_background(
        self: &Arc<Daemon>,
        seq: u64,
        apple_id: String,
        dsid: String,
        captured_at: String,
        why: RenewWhy,
        expiring: Option<(notify::Stage, u64)>,
    ) {
        if self.renewing.swap(true, Ordering::SeqCst) {
            return;
        }
        let me = self.clone();
        thread::spawn(move || {
            me.renew_session(seq, &apple_id, &dsid, &captured_at, why, expiring);
            let mut st = lock(&me.state);
            st.last_activity = Instant::now();
            drop(st);
            me.renewing.store(false, Ordering::SeqCst);
        });
    }

    /// Silently renews the main session using the stored keyring password and
    /// device trust. Serialized with Find My autofill (`find_my_login_lock`).
    /// Falls back to a desktop notification if renewal fails (never if
    /// cancelled by `SignOut` or manual `SignIn`).
    fn renew_session(
        self: &Arc<Daemon>,
        seq: u64,
        apple_id: &str,
        dsid: &str,
        captured_at: &str,
        why: RenewWhy,
        expiring: Option<(notify::Stage, u64)>,
    ) {
        let _one = lock(&self.find_my_login_lock);
        let mut why = why;
        {
            let st = lock(&self.state);
            if st.signin_seq != seq || st.signing_in {
                return;
            }
            if why == RenewWhy::Expiring {
                match st.account.as_ref() {
                    Some(a) => {
                        if a.dsid != dsid {
                            return;
                        }
                        let expires_at = cookies::token_expiry(&a.cookies);
                        if notify::expiring_stage(expires_at, time::now_secs(), whole_secs(self.cfg.renew_before))
                            .is_none()
                        {
                            return;
                        }
                    }
                    // `/validate` returned 421/401 while this proactive renewal
                    // was waiting on `find_my_login_lock`: promote to reactive
                    // renewal so neither renewal nor the signed-out notification
                    // is dropped.
                    None if st.unread.is_none() && st.sign_out_reason == SESSION_ENDED => {
                        why = RenewWhy::Ended;
                    }
                    None => return,
                }
            } else if st.account.is_some() {
                return;
            }
            if LoginBlock::is_waiting(st.session_renew_block) {
                drop(st);
                self.notify_after_failed_renewal(seq, captured_at, why, expiring);
                return;
            }
        }
        let password: Password = match self.secrets.get(apple_id) {
            Ok(Some(p)) => p,
            Ok(None) => {
                let mut st = lock(&self.state);
                if st.signin_seq == seq {
                    st.password_stored = false;
                }
                drop(st);
                self.announce(false);
                self.notify_after_failed_renewal(seq, captured_at, why, expiring);
                return;
            }
            Err(e) => {
                eprintln!("icloud-sessiond: reading the stored password for session renewal: {e}");
                let mut st = lock(&self.state);
                if st.signin_seq == seq {
                    st.session_renew_block = Some(LoginBlock::Until(Instant::now() + self.cfg.validate_retry));
                }
                drop(st);
                self.notify_after_failed_renewal(seq, captured_at, why, expiring);
                return;
            }
        };
        let fingerprint = self.fingerprint(apple_id, &password);
        if LoginBlock::blocks_password(lock(&self.state).session_renew_block, fingerprint) {
            drop(password);
            self.notify_after_failed_renewal(seq, captured_at, why, expiring);
            return;
        }
        self.settle();
        let why_label = match why {
            RenewWhy::Expiring => "expiring soon",
            RenewWhy::Ended => "session ended",
        };
        eprintln!("icloud-sessiond: renewing the iCloud session with the stored password ({why_label})");
        let capture = self.autofill_session(seq, apple_id, &password);
        drop(password);
        let result: Result<u64, LoginError> = capture.and_then(|capture| {
            let (account, trust) = self.validate_capture(capture, Some(dsid)).map_err(LoginError::Failed)?;
            let new_expires_at = cookies::token_expiry(&account.cookies);
            self.store_signed_in_account(seq, account, &trust)
                .map_err(|e| match e {
                    NotKept::Closed(m) | NotKept::Failed(m) => LoginError::Failed(m),
                })?;
            Ok(new_expires_at)
        });
        match result {
            Ok(new_expires_at) => {
                eprintln!("icloud-sessiond: renewed the iCloud session with the stored password");
                if new_expires_at > 0
                    && new_expires_at.saturating_sub(time::now_secs()) <= whole_secs(self.cfg.renew_before)
                {
                    let mut st = lock(&self.state);
                    if st.signin_seq == seq {
                        st.session_renew_block = Some(LoginBlock::Until(Instant::now() + self.cfg.validate_retry));
                    }
                }
                self.look_for_password();
                self.announce(false);
            }
            Err(LoginError::Rejected) => {
                eprintln!(
                    "icloud-sessiond: Apple refused the stored password during session renewal; \
                     not trying it again until it changes (icloud auth password add)"
                );
                let mut st = lock(&self.state);
                if st.signin_seq == seq {
                    st.session_renew_block = Some(LoginBlock::Password(fingerprint));
                    st.find_my_block = Some(LoginBlock::Password(fingerprint));
                }
                drop(st);
                self.notify_after_failed_renewal(seq, captured_at, why, expiring);
            }
            Err(LoginError::Failed(m)) => {
                let cancelled = {
                    let mut st = lock(&self.state);
                    if st.signin_seq != seq {
                        true
                    } else {
                        st.session_renew_block = Some(LoginBlock::Until(Instant::now() + self.cfg.validate_retry));
                        false
                    }
                };
                if cancelled {
                    eprintln!("icloud-sessiond: session renewal cancelled");
                } else {
                    eprintln!("icloud-sessiond: session renewal failed: {m}");
                    self.notify_after_failed_renewal(seq, captured_at, why, expiring);
                }
            }
        }
    }

    /// Sends the appropriate fallback notification when automatic renewal did
    /// not succeed (and was not cancelled by `SignOut` or manual `SignIn`).
    fn notify_after_failed_renewal(
        self: &Arc<Daemon>,
        seq: u64,
        captured_at: &str,
        why: RenewWhy,
        expiring: Option<(notify::Stage, u64)>,
    ) {
        let (cancelled, signed_out, reason) = {
            let st = lock(&self.state);
            let cancelled = st.signin_seq != seq || st.signing_in;
            let signed_out = st.account.is_none() && st.unread.is_none();
            (cancelled, signed_out, st.sign_out_reason.clone())
        };
        if cancelled {
            return;
        }
        if signed_out || why == RenewWhy::Ended {
            let reason = if reason.is_empty() { SESSION_ENDED } else { &reason };
            self.notify_ended(captured_at.to_string(), reason);
        } else if let Some((stage, left)) = expiring {
            self.notify_expiring(captured_at.to_string(), stage, left);
        }
    }

    fn notify_expiring(self: &Arc<Daemon>, captured_at: String, stage: notify::Stage, left: u64) {
        let (headline, body) = notify::expiring_text(left);
        self.send_notification(captured_at, stage, headline, body);
    }

    fn notify_ended(self: &Arc<Daemon>, captured_at: String, reason: &str) {
        let (headline, body) = notify::ended_text(reason);
        self.send_notification(captured_at, notify::Stage::Ended, headline, body);
    }

    fn send_notification(
        self: &Arc<Daemon>,
        captured_at: String,
        stage: notify::Stage,
        headline: String,
        body: String,
    ) {
        {
            let mut st = lock(&self.state);
            if st
                .notified
                .as_ref()
                .is_some_and(|(cap, s)| cap == &captured_at && *s >= stage)
            {
                return;
            }
            st.notified = Some((captured_at.clone(), stage));
        }
        let me = self.clone();
        let busy = Busy::new(self);
        thread::spawn(move || {
            let _busy = busy;
            let _guard = lock(&me.notify_lock);
            let still_applies = {
                let st = lock(&me.state);
                match stage {
                    notify::Stage::Expiring3d | notify::Stage::Expiring1d => {
                        st.account.as_ref().is_some_and(|a| a.captured_at == captured_at) && !st.signing_in
                    }
                    notify::Stage::Ended => {
                        st.account.is_none()
                            && st.unread.is_none()
                            && st.sign_out_reason != SIGNED_OUT
                            && !st.signing_in
                    }
                }
            };
            if still_applies {
                notify::send_once(&me.cfg.paths.notified, &captured_at, stage, &headline, &body);
            } else {
                let mut st = lock(&me.state);
                if st.notified.as_ref() == Some(&(captured_at, stage)) {
                    st.notified = None;
                }
            }
        });
    }

    /// Runs the sign-in window, validates what it captured, stores it.
    /// With `find` the window authorizes Find My (`--find`), and what it
    /// captures is kept as the Find My jar instead (see [`FindMyJar`]).
    fn run_sign_in(self: &Arc<Daemon>, seq: u64, find: bool) -> Result<(), NotKept> {
        let bin = &self.cfg.signin_bin;
        self.settle();
        let cookies = self.window_cookies(find);
        let slot = &self.signin_child;
        let args: &[&str] = if find { &["--find", "--cookies"] } else { &["--cookies"] };
        let (mut stdin, output, window) = self.spawn_window(slot, seq, |st| st.signin_seq, args)?;
        // A window that ends without reading them needed none.
        let _ = stdin.write_all(cookies.as_bytes());
        drop(stdin);
        let (status, out, _) = self.finish_window(slot, seq, output, window)?;
        crash::point("captured", if find { "find-my" } else { "sign-in" });
        if !status.success() {
            return Err(NotKept::Closed(format!(
                "{} exited with {status} (window closed?)",
                bin.display()
            )));
        }
        if find {
            let capture = find_my_capture(&out)?;
            // The account it joins may still be unread (keyring locked at
            // start); the window's sign-in unlocked nothing for it.
            self.retry_keyring().map_err(|e| match e {
                ServiceError::KeyringUnavailable(why) => format!("the keyring is unavailable: {why}"),
                e => e.to_string(),
            })?;
            return Ok(self.store_find_my(seq, capture)?);
        }
        let capture = parse_capture(&out)?;
        let (account, trust) = self.validate_capture(capture, None)?;
        self.store_signed_in_account(seq, account, &trust)
    }

    /// Stores a validated sign-in (from either a manual sign-in window or
    /// silent renewal) into the keyring and `account.json`, preserving any
    /// Find My jar for the same account and updating device trust.
    fn store_signed_in_account(&self, seq: u64, mut account: Account, trust: &[Cookie]) -> Result<(), NotKept> {
        let cancelled = || NotKept::from(WindowError::Cancelled);
        // The keyring write is serialized with every other (`written`, then
        // `state`), so no older jar's write lands after this one. Under the
        // `Change` until `account.json` is written too.
        let change = self.change();
        let mut written = lock(&self.written);
        let (unread_same, before) = {
            let st = lock(&self.state);
            if st.signin_seq != seq {
                return Err(cancelled());
            }
            // Whose an unattributed device trust is: the account signed
            // in now (a trust stored before trusts named theirs).
            let before = st
                .account
                .as_ref()
                .map(|a| a.dsid.clone())
                .or_else(|| st.unread.as_ref().map(|u| u.stored.dsid.clone()));
            // Signing in again as the same Apple ID keeps its Find My
            // session, which Apple judges on its own.
            if let Some(old) = st.account.as_ref().filter(|old| old.dsid == account.dsid) {
                account.find_my = old.find_my.clone();
            }
            // Its jars were never read (keyring locked at start): still in
            // an account.json the migration could not move, or in the
            // keyring.
            let unread_same = st
                .unread
                .as_ref()
                .filter(|u| st.account.is_none() && u.stored.dsid == account.dsid)
                .map(|u| u.stored.legacy_secret());
            (unread_same, before)
        };
        if let Some(legacy) = unread_same {
            // The keyring is unlocked if this sign-in is to be kept, so it
            // can be read now.
            let old = legacy.or_else(|| {
                let text = self.secrets.get_item(Kind::Session).ok().flatten()?;
                serde_json::from_str::<SessionSecret>(&text).ok()
            });
            if let Some(old) = old.filter(|old| old.dsid == account.dsid) {
                account.find_my = old.find_my;
            }
        }
        // Into the keyring first: a sign-in that cannot be kept fails, and
        // says why, rather than lasting only until the daemon exits. Killed
        // once it is there, the next start writes `account.json` as the
        // marker says; killed before, it undoes the sign-in.
        let secret = account.secret();
        written.secret = None;
        self.mark_change_pending(&Pending {
            account: Some(account.stored()),
            forget_trust: false,
        });
        // The window's trust replaces what was stored (it started with
        // that, so still holds what Apple has not dropped). With none
        // captured, the account's own is kept (losing it would only bring
        // 2FA back), but another Apple ID's goes: a trust is one account's,
        // and no help to another. The old goes before the session is
        // replaced, so no crash leaves one account's trust beside another's
        // session (only none). Not a signed-out account's, though, whose
        // removal is still owed (the window did not start with that): it
        // goes unless replaced.
        let stored_trust = match trust.is_empty() {
            true => self.read_trust().unwrap_or_else(|e| {
                eprintln!("icloud-sessiond: reading the device trust from the keyring: {e}");
                None
            }),
            false => None,
        };
        let owner = stored_trust
            .as_ref()
            .and_then(|t| t.dsid.clone().or_else(|| before.clone()));
        let foreign = owner.as_ref().is_some_and(|owner| *owner != account.dsid);
        let cleared = (!trust.is_empty() || foreign)
            && match self.secrets.remove_item(Kind::Trust) {
                Ok(()) => true,
                Err(e) => {
                    eprintln!("icloud-sessiond: replacing the device trust in the keyring: {e}");
                    false
                }
            };
        if let Err(e) = self.secrets.set_item(Kind::Session, &account.apple_id, &secret) {
            self.clear_change_pending();
            return Err(format!("storing the session's cookies in the keyring failed: {e}").into());
        }
        written.secret = Some(secret);
        if cleared {
            self.clear_removal_pending();
            if !trust.is_empty()
                && let Err(e) = self.set_trust(&account.apple_id, Some(&account.dsid), trust)
            {
                eprintln!("icloud-sessiond: storing the device trust in the keyring: {e}");
            }
        } else {
            self.settle_owed_trust();
            // The account's own trust, stored before trusts named theirs:
            // named now.
            if let Some(old) = stored_trust.filter(|t| t.dsid.is_none() && owner.is_some())
                && !self.cfg.paths.removal_pending.exists()
                && let Err(e) = self.set_trust(&account.apple_id, Some(&account.dsid), &old.cookies)
            {
                eprintln!("icloud-sessiond: storing the device trust in the keyring: {e}");
            }
        }
        // No SignOut can have come in since the check above: it takes the
        // `Change` before it moves `signin_seq` on.
        let mut st = lock(&self.state);
        // The Find My jar as it is now: a merge or Find My sign-in may have
        // changed it while the keyring was written (`write` below stores it).
        let switched = before.as_deref() != Some(account.dsid.as_str());
        if let Some(now) = st.account.as_ref().filter(|now| now.dsid == account.dsid) {
            account.find_my = now.find_my.clone();
        }
        if switched {
            st.clear_account_runtime_state();
        }
        st.account = Some(account);
        st.unread = None;
        st.generation += 1;
        st.sign_out_reason.clear();
        st.session_renew_block = None;
        st.notified = None;
        let save = self.save_account(&mut st);
        drop(st);
        drop(written);
        self.write_under(&change, save);
        notify::clear(&self.cfg.paths.notified);
        Ok(())
    }

    /// Keeps what the Find My window captured as the account's Find My jar:
    /// not validated (Apple's `/validate` refuses a one-factor session),
    /// and the main jar and its generation are left alone. The account
    /// it names (see [`find_my_capture`]) must be the signed-in one.
    fn store_find_my(self: &Arc<Daemon>, seq: u64, (jar, params, dsid, trust): FindMyCapture) -> Result<(), String> {
        let account_dsid = {
            let st = lock(&self.state);
            if st.signin_seq != seq {
                return Err(CANCELLED.into());
            }
            let account = st.account.as_ref().ok_or("signed out meanwhile; sign in first")?;
            same_account(dsid, &account.dsid)?;
            account.dsid.clone()
        };
        // Kept for the same Apple ID, even if another daemon's change was
        // followed meanwhile (a SignOut moves `signin_seq` on and forgets it).
        let jar = FindMyJar::captured_now(jar, params);
        let kept = self.apply_following(
            |a| a.dsid == account_dsid,
            |a| {
                a.find_my = Some(jar.clone());
                true
            },
        );
        if !kept || lock(&self.state).signin_seq != seq {
            return Err("signed out meanwhile; sign in first".into());
        }
        self.keep_trust(&trust, |st| {
            st.account
                .as_ref()
                .filter(|_| st.signin_seq == seq)
                .map(|a| (a.apple_id.clone(), a.dsid.clone()))
        });
        Ok(())
    }

    /// Keeps a Find My window's device trust in the keyring in place of
    /// what was stored, as a sign-in's is, if `current` (asked of the
    /// state) names the Apple ID it is still for. A SignOut since, which
    /// removes the trust under [`Daemon::written`] after changing the
    /// state, wins. None captured keeps the old.
    fn keep_trust(&self, trust: &[Cookie], current: impl FnOnce(&State) -> Option<(String, String)>) {
        if trust.is_empty() {
            return;
        }
        let _written = lock(&self.written);
        let Some((apple_id, dsid)) = current(&lock(&self.state)) else {
            return;
        };
        match self.set_trust(&apple_id, Some(&dsid), trust) {
            // Replaced, so a signed-out account's is no longer owed a removal.
            Ok(()) => self.clear_removal_pending(),
            Err(e) => eprintln!("icloud-sessiond: storing the device trust in the keyring: {e}"),
        }
    }

    /// Forgets the account and this browser's device trust, closes an
    /// open sign-in window (its result is dropped), then deletes any WebKit
    /// profile an older window left.
    ///
    /// `KeyringUnavailable`: signed out, but the keyring would not remove
    /// the session's cookies; the next start removes them.
    fn sign_out(&self) -> Result<(), ServiceError> {
        // Taken first: the account signed out is the one stored now, even
        // if another daemon stored it.
        let change = self.change();
        let (save, killed) = {
            let mut slot = lock(&self.signin_child);
            let mut autofill = lock(&self.autofill_child);
            let mut renew = lock(&self.renew_child);
            let mut st = lock(&self.state);
            let killed = [
                slot.take().map(|(_, c)| c),
                autofill.take().map(|(_, c)| c),
                renew.take().map(|(_, c)| c),
            ];
            st.signin_seq += 1;
            st.signing_in = false;
            st.session_renew_block = None;
            st.notified = None;
            st.last_activity = Instant::now();
            let save = (st.account.is_some() || st.unread.is_some()).then(|| self.forget(&mut st, SIGNED_OUT, true));
            (save, killed)
        };
        for child in killed.into_iter().flatten() {
            kill(child);
        }
        match save {
            Some(save) => self.write_under(&change, save),
            // Already signed out: whatever session the keyring still holds
            // goes (a removal an earlier SignOut owed is tried again).
            None => self.remove_signed_out_under(&change),
        }
        notify::clear(&self.cfg.paths.notified);
        drop(change);
        {
            // An old profile's trust too, before the start-up's move could
            // store it (under `written`, as that is).
            let _written = lock(&self.written);
            for dir in [&self.cfg.paths.webkit_data, &self.cfg.paths.webkit_cache] {
                if let Err(e) = files::remove_dir(dir) {
                    eprintln!("icloud-sessiond: removing {}: {e}", dir.display());
                }
            }
        }
        self.announce(false);
        if self.cfg.paths.removal_pending.exists() {
            return Err(ServiceError::KeyringUnavailable(
                "signed out, but the keyring would not remove the session's cookies; \
                 icloud-session removes them at its next start or sign-out with the keyring available"
                    .into(),
            ));
        }
        Ok(())
    }

    // ------------------------------------------------ clients, heartbeat

    fn tick_until_idle(self: &Arc<Daemon>) {
        let tick = (self.cfg.idle.min(self.cfg.validate_max_age) / 4)
            .clamp(Duration::from_millis(50), Duration::from_secs(30));
        loop {
            thread::sleep(tick);
            self.follow_disk();
            if self.followed.swap(false, Ordering::SeqCst) {
                // The other daemon just wrote the keyring: it answers.
                let _ = self.retry_keyring();
            }

            let clients: Vec<String> = lock(&self.state).clients.iter().cloned().collect();
            let gone: Vec<String> = clients
                .into_iter()
                .filter(|name| {
                    let Some(conn) = self.conn() else { return false };
                    !conn.name_has_owner(name).unwrap_or(true)
                })
                .collect();

            let (heartbeat, check_expiry) = {
                let mut st = lock(&self.state);
                for name in &gone {
                    st.clients.remove(name);
                }
                let idle = st.clients.is_empty()
                    && !st.signing_in
                    && !self.renewing.load(Ordering::SeqCst)
                    && self.windows.load(Ordering::SeqCst) == 0
                    && st.last_activity.elapsed() >= self.cfg.idle;
                if !idle {
                    let has_account = st.account.is_some();
                    (has_account && st.last_call.elapsed() < ACTIVE_WINDOW, has_account)
                } else {
                    drop(st);
                    if self.wind_down() {
                        return;
                    }
                    (false, false)
                }
            };
            if heartbeat {
                self.refresh_in_background();
            }
            if check_expiry {
                self.check_expiry_and_renew();
            }
        }
    }
}

impl Daemon {
    /// Idle: gives up the bus name, so later calls start a new daemon, and
    /// answers every call already sent to this one. A ping to itself, seen
    /// after every message sent before it, says when they have all been
    /// read. Returns false (serve on) if one came meanwhile and the name
    /// could be taken back.
    fn wind_down(&self) -> bool {
        let Some(conn) = self.conn() else {
            return true;
        };
        let decided = Instant::now();
        self.owned.store(false, Ordering::SeqCst);
        if let Err(e) = conn.release_name(BUS_NAME) {
            eprintln!("icloud-sessiond: releasing the bus name: {e}");
        }
        crash::point("release", "name");
        let pings = self.pings_seen.load(Ordering::SeqCst);
        let own = conn.unique_name().to_string();
        match conn.call_method(Some(own.as_str()), OBJECT_PATH, Some(PEER_IFACE), "Ping", &[]) {
            Ok(_) => {
                let start = Instant::now();
                while self.pings_seen.load(Ordering::SeqCst) == pings && start.elapsed() < FLUSH_WAIT {
                    thread::sleep(Duration::from_millis(5));
                }
            }
            Err(e) => eprintln!("icloud-sessiond: pinging itself before exiting: {e}"),
        }
        if lock(&self.state).last_call >= decided && take_name(conn).unwrap_or(false) {
            self.owned.store(true, Ordering::SeqCst);
            return false;
        }
        self.wait_for_calls();
        // A window opened by one of those calls (a sign-in, or Find My's
        // hidden autofill one, which can wait minutes on a 2FA code): serve
        // on if the name is still free, else let it finish storing what it
        // captures. An autofill window's result is stored by the call that
        // opened it, after the window closes.
        let window_open = || {
            lock(&self.state).signing_in
                || self.renewing.load(Ordering::SeqCst)
                || self.windows.load(Ordering::SeqCst) > 0
        };
        if window_open() {
            if take_name(conn).unwrap_or(false) {
                self.owned.store(true, Ordering::SeqCst);
                return false;
            }
            while window_open() {
                thread::sleep(Duration::from_millis(50));
            }
            self.wait_for_calls();
        }
        true
    }

    /// Waits, at most `FLUSH_WAIT`, for the calls in flight to be answered.
    fn wait_for_calls(&self) {
        let start = Instant::now();
        while self.in_flight.load(Ordering::SeqCst) > 0 && start.elapsed() < FLUSH_WAIT {
            thread::sleep(Duration::from_millis(5));
        }
    }
}

/// Why a sign-in window gave no result.
enum WindowError {
    /// A SignOut closed it (or came before it opened).
    Cancelled,
    /// It could not be started, waited for or read.
    Failed(String),
}

const CANCELLED: &str = "cancelled by SignOut";

impl From<WindowError> for NotKept {
    fn from(e: WindowError) -> NotKept {
        match e {
            WindowError::Cancelled => NotKept::Closed(CANCELLED.into()),
            WindowError::Failed(e) => NotKept::Failed(e),
        }
    }
}

impl From<WindowError> for LoginError {
    fn from(e: WindowError) -> LoginError {
        match e {
            WindowError::Cancelled => LoginError::Failed(CANCELLED.into()),
            WindowError::Failed(e) => LoginError::Failed(e),
        }
    }
}

/// Takes the window parked under `key` back out of `slot`; gone, a SignOut
/// killed and reaped it. Another key's window (a later sign-in's) stays.
fn take_window(slot: &Mutex<Option<(u64, Child)>>, key: u64) -> Result<Child, WindowError> {
    let mut slot = lock(slot);
    match slot.take() {
        Some((k, child)) if k == key => Ok(child),
        other => {
            *slot = other;
            Err(WindowError::Cancelled)
        }
    }
}

/// Why [`Daemon::run_sign_in`] kept nothing.
enum NotKept {
    /// The window closed without a sign-in, or a SignOut closed it.
    Closed(String),
    /// The window could not start, or what it captured could not be kept.
    Failed(String),
}

impl From<String> for NotKept {
    fn from(e: String) -> NotKept {
        NotKept::Failed(e)
    }
}

/// A running sign-in window ([`Daemon::window_opened`]), counted while it
/// lives. Its profile is in memory only, its device trust kept in the
/// keyring instead, so closing it leaves nothing on disk to clear.
struct Window<'a>(&'a Daemon);

impl Drop for Window<'_> {
    fn drop(&mut self) {
        self.0.windows.fetch_sub(1, Ordering::SeqCst);
    }
}

/// What says where the desktop is: the display a window opens on, and the
/// desktop it is (some browsers pick their window system by it).
const DISPLAY_VARS: [&str; 5] = [
    "WAYLAND_DISPLAY",
    "DISPLAY",
    "XAUTHORITY",
    "XDG_CURRENT_DESKTOP",
    "XDG_SESSION_TYPE",
];

/// Where the desktop is now, as the user's systemd manager has it, for a
/// sign-in window to open on. The daemon's own environment is the one D-Bus
/// started it with, which is often from before the desktop: at login the
/// apps' timers and iCloud Drive's service start it before the compositor
/// has said where it is, and their calls then keep it running all session,
/// so a window opened with that environment had no display and closed at
/// once. Nothing is read when there is no manager to ask; what the manager
/// does not have, the daemon's own environment gives.
/// The manager is asked once per window, before the window can be cancelled,
/// so it gets [`LOOKUP_DEADLINE`] to answer, in at most
/// [`ENVIRONMENT_MAX`] bytes; else the daemon's own environment it is.
fn session_display() -> Vec<(String, String)> {
    let mut systemctl = Command::new("systemctl");
    systemctl.args(["--user", "show-environment"]);
    match bounded_output(&mut systemctl, ENVIRONMENT_MAX, LOOKUP_DEADLINE) {
        Some(out) => display_vars(&String::from_utf8_lossy(&out)),
        None => Vec::new(),
    }
}

/// How long the user's systemd manager has to say where the desktop is, and
/// the most it may print: an environment block is a few kilobytes.
const LOOKUP_DEADLINE: Duration = Duration::from_secs(5);
const ENVIRONMENT_MAX: u64 = 256 << 10;

/// What `command` printed, if it exited successfully within `deadline`
/// having printed at most `max` bytes. Otherwise it is killed, and nothing
/// is given: the caller goes on without it.
fn bounded_output(command: &mut Command, max: u64, deadline: Duration) -> Option<Vec<u8>> {
    let start = Instant::now();
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let stdout = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel();
    // Ends at the end of what it prints, at `max`, or when it is killed.
    thread::spawn(move || {
        let _ = tx.send(read_at_most(stdout, max));
    });
    let out = rx.recv_timeout(deadline).ok().and_then(Result::ok);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if out.is_some() && start.elapsed() < deadline => thread::sleep(Duration::from_millis(5)),
            _ => {
                kill(child);
                break None;
            }
        }
    };
    out.filter(|_| status.is_some_and(|s| s.success()))
}

/// The [`DISPLAY_VARS`] in `systemctl show-environment`'s lines. A value it
/// quoted (`$'…'`, for a character a shell would read) is left out.
fn display_vars(environment: &str) -> Vec<(String, String)> {
    environment
        .lines()
        .filter_map(|line| line.split_once('='))
        .filter(|(name, value)| DISPLAY_VARS.contains(name) && !value.is_empty() && !value.starts_with("$'"))
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect()
}

/// Why the sign-in window could not be started, saying how to install it
/// when it is not there.
fn spawn_error(bin: &Path, e: &std::io::Error) -> String {
    if e.kind() == std::io::ErrorKind::NotFound {
        format!(
            "the sign-in window ({}) is not installed; reinstall icloud (sudo pacman -S icloud)",
            bin.display()
        )
    } else {
        format!("running {}: {e}", bin.display())
    }
}

/// Human-readable token-expiry diagnostic for the journal when Apple ends a
/// session (never logs cookie values).
fn describe_token_expiry(expires_at: u64, now: u64) -> String {
    if expires_at == 0 {
        return "session-only token (no expiry)".into();
    }
    let at = time::rfc3339(expires_at as i64);
    if expires_at <= now {
        format!("token expired {}s ago at {at}", now - expires_at)
    } else {
        format!("token had {}s left until {at}", expires_at - now)
    }
}

/// `d` in whole seconds, rounded up (unix-second timestamps compare with it).
fn whole_secs(d: Duration) -> u64 {
    d.as_secs_f64().ceil() as u64
}

/// The keyring's device-trust item: the cookies, and the account they
/// are the trust of. A trust stored before it named its account is the
/// bare cookie list (`dsid` none).
#[derive(Debug, serde::Serialize, Deserialize)]
struct Trust {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    dsid: Option<String>,
    cookies: Vec<Cookie>,
}

impl Trust {
    fn parse(text: &str) -> serde_json::Result<Trust> {
        serde_json::from_str::<Trust>(text)
            .or_else(|_| serde_json::from_str::<Vec<Cookie>>(text).map(|cookies| Trust { dsid: None, cookies }))
    }
}

/// What `icloud-session-signin` prints.
#[derive(Debug, Deserialize)]
struct Capture {
    cookies: Vec<Cookie>,
    /// The device-trust cookies, of any Apple domain (see
    /// [`cookies::is_trust_cookie`]).
    #[serde(default)]
    trust: Vec<Cookie>,
    /// The account the window saw (`--find` only).
    #[serde(default)]
    dsid: Option<String>,
    #[serde(rename = "clientId")]
    client_id: Option<String>,
    #[serde(rename = "clientBuildNumber")]
    client_build_number: Option<String>,
    #[serde(rename = "clientMasteringNumber")]
    client_mastering_number: Option<String>,
}

/// A `--find` capture: its jar (holding Find My's cookie), its client
/// params, the account it names, if it names one, and its device trust.
type FindMyCapture = (Vec<Cookie>, BTreeMap<String, String>, Option<String>, Vec<Cookie>);

fn parse_capture(out: &[u8]) -> Result<Capture, String> {
    serde_json::from_slice(out).map_err(|e| format!("reading the sign-in window's output: {e}"))
}

/// Reads what a `--find` window printed. The account is the dsid the
/// window reported, else the one the jar's X-APPLE-WEBAUTH-USER names; an
/// empty one counts as none.
fn find_my_capture(out: &[u8]) -> Result<FindMyCapture, String> {
    let capture = parse_capture(out)?;
    let window_dsid = capture.dsid.clone().filter(|d| !d.is_empty());
    let trust = capture.trust();
    let (jar, params) = capture.into_parts();
    if !cookies::find_my_cookie(&jar, time::now_secs()) {
        return Err(format!("the Find My window captured no {} cookie", cookies::FIND_MY));
    }
    let dsid = window_dsid.or_else(|| cookies::user_dsid(&jar).filter(|d| !d.is_empty()));
    Ok((jar, params, dsid, trust))
}

/// Refuses a Find My jar made for another account than `account_dsid`.
fn same_account(found: Option<String>, account_dsid: &str) -> Result<(), String> {
    match found {
        Some(other) if other != account_dsid => Err(format!(
            "Find My was signed in as another Apple ID (dsid {other}, signed in as {account_dsid}); not kept"
        )),
        _ => Ok(()),
    }
}

impl Capture {
    /// What of the capture is device trust, and nothing else: a cookie the
    /// window called trust that is not is dropped.
    fn trust(&self) -> Vec<Cookie> {
        cookies::trust_cookies(self.trust.iter().chain(&self.cookies).cloned(), time::now_secs())
    }

    /// The icloud.com cookies, and client params with icloud-md's fallbacks.
    fn into_parts(self) -> (Vec<Cookie>, BTreeMap<String, String>) {
        let mut jar: Vec<Cookie> = Vec::new();
        for mut cookie in self.cookies {
            if !cookies::is_icloud_domain(&cookie.domain) || cookie.name.is_empty() {
                continue;
            }
            cookie.expires = cookie.expires.filter(|&e| e > 0);
            match jar.iter_mut().find(|x| x.name == cookie.name) {
                Some(existing) => *existing = cookie,
                None => jar.push(cookie),
            }
        }
        let pick = |v: Option<String>, default: &str| v.filter(|s| !s.is_empty()).unwrap_or_else(|| default.into());
        let params = BTreeMap::from([
            (
                files::CLIENT_ID.to_string(),
                self.client_id
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| icloud_session::uuid::Uuid::new_v4().to_string()),
            ),
            (
                files::CLIENT_BUILD_NUMBER.to_string(),
                pick(self.client_build_number, files::DEFAULT_CLIENT_BUILD_NUMBER),
            ),
            (
                files::CLIENT_MASTERING_NUMBER.to_string(),
                pick(self.client_mastering_number, files::DEFAULT_CLIENT_MASTERING_NUMBER),
            ),
        ]);
        (jar, params)
    }
}

// ------------------------------------------------------------------ D-Bus

const INTROSPECT_XML: &str = r#"<!DOCTYPE node PUBLIC "-//freedesktop//DTD D-BUS Object Introspection 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/introspect.dtd">
<node>
  <interface name="org.freedesktop.DBus.Peer">
    <method name="Ping"/>
    <method name="GetMachineId"><arg type="s" direction="out"/></method>
  </interface>
  <interface name="org.freedesktop.DBus.Introspectable">
    <method name="Introspect"><arg type="s" direction="out"/></method>
  </interface>
  <interface name="org.freedesktop.DBus.Properties">
    <method name="Get"><arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="v" direction="out"/></method>
    <method name="GetAll"><arg type="s" direction="in"/><arg type="a{sv}" direction="out"/></method>
    <signal name="PropertiesChanged"><arg type="s"/><arg type="a{sv}"/><arg type="as"/></signal>
  </interface>
  <interface name="io.github.ferdousbhai.ICloudSession">
    <property name="SignedIn" type="b" access="read"/>
    <property name="AppleId" type="s" access="read"/>
    <property name="FullName" type="s" access="read"/>
    <property name="Dsid" type="s" access="read"/>
    <property name="ExpiresAt" type="t" access="read"/>
    <property name="SigningIn" type="b" access="read"/>
    <property name="FindMyAuthorized" type="b" access="read"/>
    <property name="FindMyPasswordStored" type="b" access="read"/>
    <property name="SignOutReason" type="s" access="read"/>
    <method name="Session">
      <arg name="cookie_header" type="s" direction="out"/>
      <arg name="client_params" type="a{ss}" direction="out"/>
      <arg name="webservices" type="a{ss}" direction="out"/>
    </method>
    <method name="MergeCookies"><arg name="set_cookies" type="as" direction="in"/></method>
    <method name="MergeCookiesFor"><arg name="dsid" type="s" direction="in"/><arg name="set_cookies" type="as" direction="in"/></method>
    <method name="ReportSignInRequired"><arg name="still_signed_in" type="b" direction="out"/></method>
    <method name="SignIn"/>
    <method name="AuthorizeFindMy"/>
    <method name="FindMySession">
      <arg name="cookie_header" type="s" direction="out"/>
      <arg name="client_params" type="a{ss}" direction="out"/>
    </method>
    <method name="MergeFindMyCookies"><arg name="set_cookies" type="as" direction="in"/></method>
    <method name="MergeFindMyCookiesFor"><arg name="dsid" type="s" direction="in"/><arg name="set_cookies" type="as" direction="in"/></method>
    <method name="ReportFindMyAuthRequired"><arg name="reauthorized" type="b" direction="out"/></method>
    <method name="SetPassword"><arg name="password" type="s" direction="in"/></method>
    <method name="ForgetPassword"/>
    <method name="SignOut"/>
  </interface>
</node>
"#;

fn send_service_result(reply: &ReplyHandle, msg: &WireMessage, res: Result<Vec<Value>, ServiceError>) {
    match res {
        Ok(vals) => reply.send_reply(msg, &vals),
        Err(e) => {
            let (name, text) = e.dbus_error();
            reply.send_error(msg, name, text);
        }
    }
}

fn dispatch_method(daemon: &Arc<Daemon>, reply: ReplyHandle, msg: WireMessage) {
    if msg.path.as_deref() != Some(OBJECT_PATH) {
        reply.send_error(&msg, "org.freedesktop.DBus.Error.UnknownObject", "unknown object path");
        return;
    }
    let iface = msg.interface.as_deref();
    let member = msg.member.as_deref().unwrap_or_default();

    if iface == Some(INTROSPECT_IFACE) && member == "Introspect" {
        reply.send_reply(&msg, &[Value::Str(INTROSPECT_XML.to_string())]);
        return;
    }

    if iface == Some(PROPS_IFACE) {
        let Ok(args) = msg.decode_body() else {
            reply.send_error(&msg, "org.freedesktop.DBus.Error.InvalidArgs", "invalid arguments");
            return;
        };
        let props = lock(&daemon.state).props();
        match member {
            "Get" => {
                let req_iface = args.first().and_then(Value::as_str).unwrap_or_default();
                let req_prop = args.get(1).and_then(Value::as_str).unwrap_or_default();
                if !req_iface.is_empty() && req_iface != INTERFACE {
                    reply.send_error(&msg, "org.freedesktop.DBus.Error.UnknownInterface", req_iface);
                    return;
                }
                if let Some((_, val)) = props.values().into_iter().find(|(k, _)| *k == req_prop) {
                    reply.send_reply(&msg, &[Value::variant(val)]);
                } else {
                    reply.send_error(&msg, "org.freedesktop.DBus.Error.UnknownProperty", req_prop);
                }
            }
            "GetAll" => {
                let req_iface = args.first().and_then(Value::as_str).unwrap_or_default();
                if !req_iface.is_empty() && req_iface != INTERFACE {
                    reply.send_error(&msg, "org.freedesktop.DBus.Error.UnknownInterface", req_iface);
                    return;
                }
                let entries = props.values().into_iter().map(|(k, v)| (k.to_string(), v));
                reply.send_reply(&msg, &[Value::variant_map(entries)]);
            }
            _ => reply.send_error(&msg, "org.freedesktop.DBus.Error.UnknownMethod", member),
        }
        return;
    }

    if iface.is_some() && iface != Some(INTERFACE) {
        reply.send_error(
            &msg,
            "org.freedesktop.DBus.Error.UnknownInterface",
            iface.unwrap_or_default(),
        );
        return;
    }

    let args = match msg.decode_body() {
        Ok(a) => a,
        Err(e) => {
            reply.send_error(&msg, "org.freedesktop.DBus.Error.InvalidArgs", &e.to_string());
            return;
        }
    };

    let d = daemon.clone();
    let busy = Busy::new(daemon);
    let member_owned = member.to_string();
    thread::spawn(move || {
        let _busy = busy;
        let invalid = || reply.send_error(&msg, "org.freedesktop.DBus.Error.InvalidArgs", "invalid arguments");
        match member_owned.as_str() {
            "Session" => send_service_result(
                &reply,
                &msg,
                d.session().map(|(cookie, params, ws)| {
                    vec![Value::Str(cookie), Value::string_map(&params), Value::string_map(&ws)]
                }),
            ),
            "MergeCookies" => {
                let Some(Ok(cookies)) = args.first().map(Value::to_string_vec) else {
                    invalid();
                    return;
                };
                send_service_result(&reply, &msg, d.merge_cookies(None, &cookies).map(|()| vec![]));
            }
            "MergeCookiesFor" => {
                let (Some(dsid), Some(Ok(cookies))) = (
                    args.first().and_then(Value::as_str),
                    args.get(1).map(Value::to_string_vec),
                ) else {
                    invalid();
                    return;
                };
                send_service_result(&reply, &msg, d.merge_cookies(Some(dsid), &cookies).map(|()| vec![]));
            }
            "ReportSignInRequired" => {
                send_service_result(&reply, &msg, d.report_sign_in_required().map(|v| vec![Value::Bool(v)]))
            }
            "SignIn" => {
                d.sign_in(false);
                reply.send_reply(&msg, &[]);
            }
            "AuthorizeFindMy" => send_service_result(&reply, &msg, d.authorize_find_my().map(|()| vec![])),
            "FindMySession" => send_service_result(
                &reply,
                &msg,
                d.find_my_session()
                    .map(|(cookie, params)| vec![Value::Str(cookie), Value::string_map(&params)]),
            ),
            "MergeFindMyCookies" => {
                let Some(Ok(cookies)) = args.first().map(Value::to_string_vec) else {
                    invalid();
                    return;
                };
                send_service_result(&reply, &msg, d.merge_find_my_cookies(None, &cookies).map(|()| vec![]));
            }
            "MergeFindMyCookiesFor" => {
                let (Some(dsid), Some(Ok(cookies))) = (
                    args.first().and_then(Value::as_str),
                    args.get(1).map(Value::to_string_vec),
                ) else {
                    invalid();
                    return;
                };
                send_service_result(
                    &reply,
                    &msg,
                    d.merge_find_my_cookies(Some(dsid), &cookies).map(|()| vec![]),
                );
            }
            "ReportFindMyAuthRequired" => send_service_result(
                &reply,
                &msg,
                d.report_find_my_auth_required().map(|v| vec![Value::Bool(v)]),
            ),
            "SetPassword" => {
                let Some(pw) = args.first().and_then(Value::as_str) else {
                    invalid();
                    return;
                };
                let pw = Password::new(pw.to_string());
                send_service_result(&reply, &msg, d.set_password(pw).map(|()| vec![]));
            }
            "ForgetPassword" => send_service_result(&reply, &msg, d.forget_password().map(|()| vec![])),
            "SignOut" => send_service_result(&reply, &msg, d.sign_out().map(|()| vec![])),
            _ => reply.send_error(&msg, "org.freedesktop.DBus.Error.UnknownMethod", &member_owned),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::{bounded_output, describe_token_expiry, display_vars, read_at_most, window_failure};
    use std::process::Command;
    use std::time::{Duration, Instant};

    #[test]
    fn token_expiry_diagnostic_covers_session_only_expired_and_future() {
        let now = 1_800_000_000;
        assert_eq!(describe_token_expiry(0, now), "session-only token (no expiry)");
        let past = describe_token_expiry(now - 90, now);
        assert!(past.starts_with("token expired 90s ago at "), "{past}");
        let future = describe_token_expiry(now + 120, now);
        assert!(future.starts_with("token had 120s left until "), "{future}");
    }

    fn sh(script: &str) -> Command {
        let mut sh = Command::new("sh");
        sh.args(["-c", script]);
        sh
    }

    #[test]
    fn a_lookup_gives_what_it_printed_only_within_its_time_and_bytes() {
        let second = Duration::from_secs(1);
        assert_eq!(
            bounded_output(&mut sh("echo A=1"), 64, second).as_deref(),
            Some(&b"A=1\n"[..])
        );
        // Too much, a failure, and a lookup that never ends are all nothing.
        assert_eq!(bounded_output(&mut sh("head -c 65 /dev/zero"), 64, second), None);
        assert_eq!(bounded_output(&mut sh("echo A=1; exit 1"), 64, second), None);
        let start = Instant::now();
        assert_eq!(
            bounded_output(&mut sh("echo A=1; exec sleep 30"), 64, Duration::from_millis(200)),
            None
        );
        assert_eq!(
            bounded_output(&mut sh("exec sleep 30"), 64, Duration::from_millis(200)),
            None
        );
        assert!(start.elapsed() < Duration::from_secs(5), "killed at the deadline");
    }

    #[test]
    fn a_window_that_prints_too_much_is_read_no_further() {
        assert_eq!(read_at_most(&b"12345"[..], 5).unwrap(), b"12345");
        let e = read_at_most(std::io::repeat(b'x'), 5).unwrap_err();
        assert_eq!(e.to_string(), "it printed more than 5 bytes");
    }

    #[test]
    fn a_window_error_is_found_after_a_line_too_long_to_keep() {
        let long = "x".repeat(super::WINDOW_OUTPUT_MAX as usize * 2);
        let stderr =
            format!("{long}\n{{\"ok\":false,\"error\":{{\"code\":\"password_rejected\",\"message\":\"no\"}}}}\n");
        assert_eq!(window_failure(stderr.as_bytes()).as_deref(), Some("password_rejected"));
        assert_eq!(window_failure(long.as_bytes()), None);
    }

    #[test]
    fn a_window_takes_the_display_the_manager_has_and_nothing_else() {
        let shown = "HOME=/home/greg\nWAYLAND_DISPLAY=wayland-1\nDISPLAY=:0\nXDG_CURRENT_DESKTOP=Hyprland\n\
                     XAUTHORITY=$'/tmp/odd\\nname'\nXDG_SESSION_TYPE=\nPATH=/usr/bin\n";
        assert_eq!(
            display_vars(shown),
            [
                ("WAYLAND_DISPLAY".to_string(), "wayland-1".to_string()),
                ("DISPLAY".to_string(), ":0".to_string()),
                ("XDG_CURRENT_DESKTOP".to_string(), "Hyprland".to_string()),
            ]
        );
        assert!(display_vars("").is_empty());
    }
}
