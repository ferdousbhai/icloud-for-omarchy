//! iCloud's push channel, the one icloud.com keeps open in a tab: Apple says when mail, a calendar or the
//! reminders changed, so a watch looks then instead of on a timer. What a watch is told is only that something
//! changed for a topic; it then asks the service what, as it always did.
//!
//! How icloud.com does it (build 2642Build35, `main.js`, the `PushLink` and `APNSService` classes), and what
//! this does, step by step:
//!
//! 1. A P-256 key is made for the connection, and a nonce (the time and random bytes) signed with it.
//! 2. A WebSocket to `wss://websocket.push.apple.com/v2/<hex>`, the hex being a `WebClientConnectionMessage`
//!    that carries the key, the nonce, its signature and a request for a new token (`wire::connect_path`). No
//!    cookie goes with it. The server answers with `connectionResponseMessage { pushToken (base64), status }`.
//! 3. A `webFilterMessage` names the topics wanted, and a `jwtRequestMessage` asks for a JWT, which comes back as
//!    `jwtResponse { jwToken, status: 1 }`.
//! 4. The token is registered for the account at the push registry,
//!    `POST https://gatewayws.icloud.com/pds/WebObjects/pushregistry.woa/webBatchRegister/batchRegisterToken`, a
//!    protobuf `BatchRegisterReq` (the dsid, the token in upper-case hex, the JWT and a second signed nonce, the
//!    topics) sent with the session's cookies and four `x-…` headers; `BatchRegisterResp { status: 0,
//!    responseTtl: 43200 }` is success, and the registration lasts that many seconds.
//! 5. Pushes then arrive on the socket as `pushMessage { topic (the SHA-1 of its name), id, payload }`; each is
//!    acknowledged with its topic and id, as icloud.com does.
//!
//! Topics: `com.me.mail` (Mail), `com.me.cal` (Calendar) and `com.apple.icloud-container.com.apple.reminders`
//! (the CloudKit container the Reminders app and our reminders engine read; qualifier `com.apple.reminders_P`).
//!
//! What was seen of the real service on 2026-12-06: steps 1 to 4 succeed as written here, and a connection
//! stays open with no traffic for at least twenty minutes. The legacy long poll icloud.com's scripts still
//! carry (`getToken` at the session's `push` web service, then `GET <webCourierURL>?tok=…`) is gone: the
//! `pN-pushws.icloud.com` host the session names does not resolve.
//!
//! Each watch keeps its own connection, as each icloud.com tab does: nothing is shared through
//! `icloud-sessiond`, whose D-Bus interface stays as it is. It is renewed (a new key, token and registration)
//! an hour before the registration ends, and made again after a drop. While there is none, [`Waiter`] says so
//! once on stderr and the watch looks every `--interval` as before.
//!
//! What a watch has not taken yet is held to [`QUEUE`] events: a push that finds them that many is not kept, as a
//! look that comes after it is already among them (see [`tell`]), and a wake takes no more than that many, so a
//! channel that never stops saying something cannot hold a watch in its wait.
//!
//! Mock mode: with `ICLOUD_SESSION_MOCK` on, the channel is the one at `ICLOUD_PUSH_MOCK_URL` (`http://host:port`:
//! the WebSocket and the registry both there, the registry without cookies), and none without it.

pub mod wire;

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use tungstenite::Message;

/// The most events that wait for a watch to take them.
const QUEUE: usize = 64;

/// How often a watch looks while push is up, in case a push was lost.
pub const RECHECK: Duration = Duration::from_secs(15 * 60);
/// The real channel.
const HOST: &str = "websocket.push.apple.com";
const REGISTRY: &str =
    "https://gatewayws.icloud.com/pds/WebObjects/pushregistry.woa/webBatchRegister/batchRegisterToken";
/// The registry's headers, as icloud.com sends them.
const REGISTRY_HEADERS: [(&str, &str); 4] = [
    ("x-protocol-version", "1"),
    ("x-pds-client-version", "2"),
    ("x-pds-client-type", "iCloudCom"),
    ("x-registration-reason", "1"),
];
/// The mock channel's address, in mock mode.
pub const MOCK_ENV: &str = "ICLOUD_PUSH_MOCK_URL";
/// Debug builds only: renew the registration this many milliseconds after it is made, not an hour before it ends.
pub const RENEW_ENV: &str = "ICLOUD_PUSH_RENEW_MS";
/// How long to wait for each answer while connecting.
const ANSWER: Duration = Duration::from_secs(15);
/// The socket's read timeout: how often the connection's clocks are looked at.
const TICK: Duration = Duration::from_secs(20);
/// Silence after which a WebSocket ping is sent, and after which, with no answer, the connection is taken as dead.
const PING_AFTER: Duration = Duration::from_secs(4 * 60);
const DEAD_AFTER: Duration = Duration::from_secs(5 * 60);
/// The longest wait between two tries while push cannot be had.
const MAX_BACKOFF: Duration = Duration::from_secs(5 * 60);

/// What a watch can be told of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Topic {
    Mail,
    Calendar,
    Reminders,
}

impl Topic {
    pub fn name(self) -> &'static str {
        match self {
            Topic::Mail => "com.me.mail",
            Topic::Calendar => "com.me.cal",
            Topic::Reminders => "com.apple.icloud-container.com.apple.reminders",
        }
    }

    fn qualifier(self) -> &'static str {
        match self {
            Topic::Reminders => "com.apple.reminders_P",
            Topic::Mail | Topic::Calendar => "",
        }
    }

    /// The topic a push names: by the SHA-1 of its name, or by the name.
    fn of(named: &[u8], topics: &[Topic]) -> Option<Topic> {
        topics
            .iter()
            .copied()
            .find(|t| named == wire::topic_hash(t.name()).as_slice() || named == t.name().as_bytes())
    }
}

/// What the channel tells a watch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// Connected and registered: changes will be told from now on.
    Up,
    /// Something changed for the topic.
    Changed(Topic),
    /// No channel, and why. It is tried again, less and less often, up to every five minutes.
    Down(String),
}

/// Where the channel is.
#[derive(Clone)]
enum Endpoint {
    Apple,
    /// Mock mode: `http://host:port`.
    Mock(String),
}

impl Endpoint {
    fn find() -> Option<Endpoint> {
        if icloud_session::mock_url().is_none() {
            return Some(Endpoint::Apple);
        }
        std::env::var(MOCK_ENV)
            .ok()
            .filter(|v| !v.is_empty())
            .map(|v| Endpoint::Mock(v.trim_end_matches('/').to_string()))
    }
}

/// Starts the channel for `topics` on a thread of its own; its events come on the receiver. `None` in mock mode
/// without a mock channel. The thread ends once the receiver is dropped and it next has something to say.
pub fn start(topics: &[Topic]) -> Option<Receiver<Event>> {
    start_with_stop(topics, Arc::new(AtomicBool::new(false)))
}

/// Like [`start`], with a caller-owned stop flag that lets a window or service end the channel promptly on shutdown.
pub fn start_with_stop(topics: &[Topic], stop: Arc<AtomicBool>) -> Option<Receiver<Event>> {
    let endpoint = Endpoint::find()?;
    let (tx, rx) = mpsc::sync_channel(QUEUE);
    let topics = topics.to_vec();
    std::thread::Builder::new()
        .name("icloud-push".into())
        .spawn(move || run(&endpoint, &topics, &tx, &stop))
        .ok()?;
    Some(rx)
}

/// How a connection ended.
enum Ended {
    /// Its registration is due for renewal: connect again at once.
    Renew,
    /// Nobody listens any more.
    Gone,
}

fn run(endpoint: &Endpoint, topics: &[Topic], tx: &SyncSender<Event>, stop: &AtomicBool) {
    let mut failures = 0u32;
    loop {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        let mut was_up = false;
        match connection(endpoint, topics, tx, stop, &mut was_up) {
            Ok(Ended::Gone) => return,
            Ok(Ended::Renew) => failures = 0,
            Err(why) => {
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                if was_up {
                    failures = 0;
                }
                // A connection that was up and dropped is made again at once, quietly; anything else is said.
                if !(was_up && failures == 0) {
                    if tx.send(Event::Down(why)).is_err() {
                        return;
                    }
                    std::thread::sleep(backoff(failures));
                }
                failures += 1;
            }
        }
    }
}

/// 1, 2, 4 … seconds, at most five minutes.
fn backoff(failures: u32) -> Duration {
    Duration::from_secs(1u64 << failures.min(9)).min(MAX_BACKOFF)
}

fn now_ms() -> u64 {
    u64::try_from(icloud_session::time::now_ms()).unwrap_or(0)
}

/// One connection: made, registered, then read until it ends.
fn connection(
    endpoint: &Endpoint,
    topics: &[Topic],
    tx: &SyncSender<Event>,
    stop: &AtomicBool,
    was_up: &mut bool,
) -> Result<Ended, String> {
    let key = wire::Key::new()?;
    let (mut ws, token) = open(endpoint, &key)?;
    let names: Vec<&str> = topics.iter().map(|t| t.name()).collect();
    send(&mut ws, wire::filter(&names))?;
    send(&mut ws, wire::jwt_request())?;
    let jwt_until = Instant::now() + ANSWER;
    let jwt = loop {
        match read_answer_until(&mut ws, jwt_until)? {
            wire::Incoming::Jwt {
                jwt: Some(jwt),
                status: 1,
            } => break jwt,
            wire::Incoming::Jwt { status, .. } => {
                return Err(format!("the push service gave no JWT (status {status})"));
            }
            _ => {}
        }
    };
    let ttl = register(endpoint, &key, &token, &jwt, topics)?;
    let renew_at = Instant::now() + renew_after(ttl);
    if tx.send(Event::Up).is_err() {
        return Ok(Ended::Gone);
    }
    *was_up = true;
    let mut heard = Instant::now();
    let mut pinged = false;
    loop {
        if stop.load(Ordering::Relaxed) {
            let _ = ws.close(None);
            return Ok(Ended::Gone);
        }
        if Instant::now() >= renew_at {
            let _ = ws.close(None);
            return Ok(Ended::Renew);
        }
        let tick = TICK.min(renew_at.saturating_duration_since(Instant::now()));
        ws.get_mut().wait_at_most(tick.max(Duration::from_millis(1)));
        match ws.read() {
            Ok(Message::Binary(frame)) => {
                (heard, pinged) = (Instant::now(), false);
                if let Some(wire::Incoming::Push { topic, id, .. }) = wire::incoming(&frame) {
                    if let Some(id) = id {
                        send(&mut ws, wire::ack(&topic, id))?;
                    }
                    if let Some(t) = Topic::of(&topic, topics)
                        && !tell(tx, t)
                    {
                        return Ok(Ended::Gone);
                    }
                }
            }
            Ok(Message::Close(_)) => return Err("the push service closed the connection".into()),
            Ok(_) => (heard, pinged) = (Instant::now(), false),
            Err(tungstenite::Error::Io(e))
                if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) =>
            {
                let quiet = heard.elapsed();
                if quiet >= DEAD_AFTER {
                    return Err("the push service stopped answering".into());
                }
                if quiet >= PING_AFTER && !pinged {
                    ws.send(Message::Ping(Vec::new().into())).map_err(lost)?;
                    pinged = true;
                }
            }
            Err(e) => return Err(lost(e)),
        }
    }
}

/// Tells the watch of a push for `t`; false once nobody listens. Unlike `Up` and `Down`, which wait for room, a push
/// that finds [`QUEUE`] events waiting is not kept: a connection's `Up` is sent before its pushes and its `Down` only
/// once it has ended, so what waits is this connection's `Up` or its pushes since the watch last took one, each of
/// which calls for a look after this push.
fn tell(tx: &SyncSender<Event>, t: Topic) -> bool {
    match tx.try_send(Event::Changed(t)) {
        Ok(()) | Err(TrySendError::Full(_)) => true,
        Err(TrySendError::Disconnected(_)) => false,
    }
}

/// When to renew a registration that holds `ttl` seconds: an hour before it ends (at least a minute after it is
/// made), or what `ICLOUD_PUSH_RENEW_MS` says in a debug build.
fn renew_after(ttl: Option<u64>) -> Duration {
    #[cfg(debug_assertions)]
    if let Some(ms) = std::env::var(RENEW_ENV).ok().and_then(|v| v.parse().ok()) {
        return Duration::from_millis(ms);
    }
    let ttl = ttl.unwrap_or(wire::REGISTRATION_SECONDS);
    Duration::from_secs(ttl.saturating_sub(3600).max(60))
}

fn lost(e: tungstenite::Error) -> String {
    format!("the push connection failed: {e}")
}

type Socket = tungstenite::WebSocket<Stream>;

fn send(ws: &mut Socket, bytes: Vec<u8>) -> Result<(), String> {
    ws.send(Message::Binary(bytes.into())).map_err(lost)
}

/// The next message of the server while connecting, waiting no longer than [`ANSWER`].
fn read_answer(ws: &mut Socket) -> Result<wire::Incoming, String> {
    read_answer_until(ws, Instant::now() + ANSWER)
}

fn read_answer_until(ws: &mut Socket, until: Instant) -> Result<wire::Incoming, String> {
    loop {
        let remaining = until.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err("the push service did not answer".into());
        }
        ws.get_mut().wait_at_most(remaining);
        match ws.read() {
            Ok(Message::Binary(frame)) => {
                return wire::incoming(&frame).ok_or_else(|| "the push service sent what is not a message".into());
            }
            Ok(Message::Close(_)) => return Err("the push service closed the connection".into()),
            Ok(_) => {}
            Err(tungstenite::Error::Io(e))
                if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
            Err(e) => return Err(lost(e)),
        }
        if Instant::now() >= until {
            return Err("the push service did not answer".into());
        }
    }
}

/// The connection and its token: connects with a nonce signed now, and once more with the server's time if it
/// refused this computer's clock (as icloud.com does).
fn open(endpoint: &Endpoint, key: &wire::Key) -> Result<(Socket, Vec<u8>), String> {
    let mut ms = now_ms();
    for _ in 0..2 {
        let signed = key.sign(wire::Purpose::Connect, ms)?;
        let mut ws = socket(endpoint, &wire::connect_path(&signed))?;
        match read_answer(&mut ws)? {
            wire::Incoming::Connected {
                token: Some(token),
                status: 0,
                ..
            } => {
                use base64::Engine;
                let token = base64::engine::general_purpose::STANDARD
                    .decode(token.trim())
                    .map_err(|_| "the push service sent a token that is not base64".to_string())?;
                return Ok((ws, token));
            }
            wire::Incoming::Connected {
                status: 2,
                server_seconds: Some(s),
                ..
            } => {
                let _ = ws.close(None);
                ms = s.saturating_mul(1000);
            }
            wire::Incoming::Connected { status, .. } => {
                return Err(format!("the push service refused the connection (status {status})"));
            }
            _ => return Err("the push service did not say it connected".into()),
        }
    }
    Err("the push service refused this computer's clock".into())
}

/// The WebSocket at `path`.
fn socket(endpoint: &Endpoint, path: &str) -> Result<Socket, String> {
    let (url, stream) = match endpoint {
        Endpoint::Apple => {
            let tcp = tcp(&format!("{HOST}:443"))?;
            let tls = tls(tcp)?;
            (format!("wss://{HOST}/v2/{path}"), Stream::Tls(Box::new(tls)))
        }
        Endpoint::Mock(base) => {
            let host = base
                .strip_prefix("http://")
                .ok_or_else(|| format!("{MOCK_ENV} must be http://host:port"))?;
            (format!("ws://{host}/v2/{path}"), Stream::Plain(tcp(host)?))
        }
    };
    let mut request = tungstenite::client::IntoClientRequest::into_client_request(url.as_str()).map_err(lost)?;
    request.headers_mut().insert(
        "Origin",
        tungstenite::http::HeaderValue::from_static("https://www.icloud.com"),
    );
    let (ws, _) = tungstenite::client::client(request, stream).map_err(|e| match e {
        tungstenite::HandshakeError::Failure(e) => lost(e),
        tungstenite::HandshakeError::Interrupted(_) => "the push service did not answer".to_string(),
    })?;
    Ok(ws)
}

fn tcp(address: &str) -> Result<TcpStream, String> {
    let offline = |e: std::io::Error| format!("cannot reach the push service: {e}");
    let addresses: Vec<_> = address.to_socket_addrs().map_err(offline)?.collect();
    let mut last = None;
    for a in addresses {
        match TcpStream::connect_timeout(&a, Duration::from_secs(10)) {
            Ok(s) => {
                s.set_read_timeout(Some(TICK)).map_err(offline)?;
                s.set_write_timeout(Some(ANSWER)).map_err(offline)?;
                return Ok(s);
            }
            Err(e) => last = Some(e),
        }
    }
    Err(offline(last.unwrap_or_else(|| std::io::Error::other("no address"))))
}

fn tls_config() -> Result<Arc<rustls::ClientConfig>, String> {
    static CONFIG: OnceLock<Result<Arc<rustls::ClientConfig>, String>> = OnceLock::new();
    CONFIG
        .get_or_init(|| {
            let mut roots = rustls::RootCertStore::empty();
            roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
            let config = rustls::ClientConfig::builder_with_provider(icloud_session::tls_provider())
                .with_safe_default_protocol_versions()
                .map_err(|e| e.to_string())?
                .with_root_certificates(roots)
                .with_no_client_auth();
            Ok(Arc::new(config))
        })
        .clone()
}

fn tls(tcp: TcpStream) -> Result<rustls::StreamOwned<rustls::ClientConnection, TcpStream>, String> {
    let name = rustls::pki_types::ServerName::try_from(HOST).map_err(|e| e.to_string())?;
    let conn = rustls::ClientConnection::new(tls_config()?, name).map_err(|e| e.to_string())?;
    Ok(rustls::StreamOwned::new(conn, tcp))
}

enum Stream {
    Plain(TcpStream),
    Tls(Box<rustls::StreamOwned<rustls::ClientConnection, TcpStream>>),
}

impl Stream {
    /// A read returns after `d` with nothing.
    fn wait_at_most(&self, d: Duration) {
        let tcp = match self {
            Stream::Plain(s) => s,
            Stream::Tls(s) => s.get_ref(),
        };
        let _ = tcp.set_read_timeout(Some(d));
    }
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Stream::Plain(s) => s.read(buf),
            Stream::Tls(s) => s.read(buf),
        }
    }
}

impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            Stream::Plain(s) => s.write(buf),
            Stream::Tls(s) => s.write(buf),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Stream::Plain(s) => s.flush(),
            Stream::Tls(s) => s.flush(),
        }
    }
}

/// Registers the token for the topics; the seconds the registration holds.
fn register(
    endpoint: &Endpoint,
    key: &wire::Key,
    token: &[u8],
    jwt: &[u8],
    topics: &[Topic],
) -> Result<Option<u64>, String> {
    let signed = key.sign(wire::Purpose::Registry, now_ms())?;
    let wanted: Vec<wire::Topic<'_>> = topics
        .iter()
        .map(|t| wire::Topic {
            name: t.name(),
            qualifier: t.qualifier(),
        })
        .collect();
    let session = match endpoint {
        Endpoint::Apple => icloud_session::Session::connect().map_err(registry_failure)?,
        Endpoint::Mock(base) => icloud_session::Session::mock(base),
    };
    let request = wire::register(session.dsid(), token, jwt, &signed, &wanted);
    let body = session
        .post_bytes(REGISTRY, "application/protobuf", &REGISTRY_HEADERS, &request)
        .map_err(registry_failure)?
        .body;
    match wire::registered(&body) {
        Some((0, ttl)) => Ok(ttl),
        Some((status, _)) => Err(format!("the push registry refused the registration (status {status})")),
        None => Err("the push registry's answer is not a message".into()),
    }
}

fn registry_failure(e: icloud_session::Error) -> String {
    match e {
        icloud_session::Error::Http { status, .. } => format!("the push registry answered HTTP {status}"),
        e => format!("the push registry: {e}"),
    }
}

// ---------- what a watch waits on ----------

/// Why [`Waiter::wait`] returned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wake {
    /// iCloud said something changed, or push came up (and what changed meanwhile is unknown): look.
    Changed,
    /// The time the watch asked to be woken at came.
    Due,
    /// Time for a look of the watch's own: every `--interval` without push, every [`RECHECK`] with it.
    Look,
}

/// What a watch sleeps on: push, the time it asks for (a reminder's due time, an event's lead), and its own look
/// at a cadence. Push is started on the first wait, so that a watch that looks once (`--max-polls 1`) never
/// connects.
pub struct Waiter {
    topics: Vec<Topic>,
    interval: Duration,
    push: Option<Receiver<Event>>,
    stop: Arc<AtomicBool>,
    started: bool,
    up: bool,
    said_down: bool,
    last: Instant,
}

impl Drop for Waiter {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Waiter {
    /// A waiter for `topics`; none (an empty list) waits on the clock alone.
    pub fn new(topics: &[Topic], interval: Duration) -> Waiter {
        Waiter {
            topics: topics.to_vec(),
            interval,
            push: None,
            stop: Arc::new(AtomicBool::new(false)),
            started: false,
            up: false,
            said_down: false,
            last: Instant::now(),
        }
    }

    /// Whether push is up now.
    pub fn is_up(&self) -> bool {
        self.up
    }

    /// The next look of the watch's own: [`RECHECK`] after the last wake while push is up, `--interval` otherwise.
    fn next_look(&self) -> Instant {
        self.last + if self.up { RECHECK } else { self.interval }
    }

    /// Sleeps until push says something changed, `until` comes, or it is time for a look of the watch's own.
    /// The first time push cannot be had, says so on stderr, once.
    pub fn wait(&mut self, until: Option<Instant>) -> Wake {
        if !self.started {
            self.started = true;
            if !self.topics.is_empty() {
                self.push = start_with_stop(&self.topics, self.stop.clone());
            }
        }
        let mut wake = self.sleep(until);
        // What else push said meanwhile is the same look; what it says while this takes it waits for the next wake.
        for _ in 0..QUEUE {
            let Some(event) = self.push.as_ref().and_then(|rx| rx.try_recv().ok()) else {
                break;
            };
            if self.take(&event) {
                wake = Wake::Changed;
            }
        }
        // Only reset the periodic-look timer when the caller actually looked
        // (not on a timer-only Wake::Due, which would otherwise starve Wake::Look).
        if wake != Wake::Due {
            self.last = Instant::now();
        }
        wake
    }

    fn sleep(&mut self, until: Option<Instant>) -> Wake {
        loop {
            let look = self.next_look();
            let deadline = until.map_or(look, |u| u.min(look));
            let wait = deadline.saturating_duration_since(Instant::now());
            let event = match &self.push {
                Some(rx) => match rx.recv_timeout(wait) {
                    Ok(event) => Some(event),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => {
                        self.push = None;
                        self.up = false;
                        continue;
                    }
                },
                None => {
                    std::thread::sleep(wait);
                    None
                }
            };
            match event {
                None => {
                    return if until.is_some_and(|u| u <= look) {
                        Wake::Due
                    } else {
                        Wake::Look
                    };
                }
                Some(event) => {
                    if self.take(&event) {
                        return Wake::Changed;
                    }
                }
            }
        }
    }

    /// Takes in what push said; true when it calls for a look.
    fn take(&mut self, event: &Event) -> bool {
        match event {
            Event::Up => {
                self.up = true;
                true
            }
            Event::Changed(_) => true,
            Event::Down(why) => {
                self.up = false;
                if !self.said_down {
                    self.said_down = true;
                    crate::cli::warning(&format!(
                        "iCloud's push is not available ({why}); looking every {}s instead",
                        self.interval.as_secs()
                    ));
                }
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_push_names_its_topic_by_hash_or_by_name() {
        let all = [Topic::Mail, Topic::Calendar, Topic::Reminders];
        assert_eq!(Topic::of(&wire::topic_hash("com.me.cal"), &all), Some(Topic::Calendar));
        assert_eq!(Topic::of(b"com.me.mail", &all), Some(Topic::Mail));
        assert_eq!(Topic::of(b"com.me.mail", &[Topic::Calendar]), None);
        assert_eq!(wire::hex(&wire::topic_hash(Topic::Reminders.name()), false).len(), 40);
    }

    #[test]
    fn tries_come_less_often_up_to_five_minutes() {
        assert_eq!(backoff(0), Duration::from_secs(1));
        assert_eq!(backoff(3), Duration::from_secs(8));
        assert_eq!(backoff(30), MAX_BACKOFF);
        assert_eq!(renew_after(Some(43_200)), Duration::from_secs(39_600));
        assert_eq!(renew_after(Some(10)), Duration::from_secs(60));
    }

    #[test]
    fn a_waiter_without_push_wakes_at_the_time_asked_or_to_look() {
        let mut w = Waiter::new(&[], Duration::from_millis(200));
        let t = Instant::now();
        assert_eq!(w.wait(Some(Instant::now() + Duration::from_millis(30))), Wake::Due);
        assert!(t.elapsed() >= Duration::from_millis(30) && t.elapsed() < Duration::from_millis(190));
        assert_eq!(w.wait(None), Wake::Look);
        assert_eq!(w.wait(Some(Instant::now() + Duration::from_secs(60))), Wake::Look);
    }

    #[test]
    fn push_events_wake_a_waiter_and_a_down_channel_falls_back_to_the_interval() {
        let (tx, rx) = mpsc::sync_channel(QUEUE);
        let mut w = Waiter::new(&[Topic::Mail], Duration::from_millis(50));
        (w.started, w.push) = (true, Some(rx));
        tx.send(Event::Up).unwrap();
        assert_eq!(w.wait(None), Wake::Changed);
        assert!(w.is_up());
        tx.send(Event::Changed(Topic::Mail)).unwrap();
        tx.send(Event::Changed(Topic::Mail)).unwrap();
        assert_eq!(w.wait(None), Wake::Changed);
        // Both pushes were the one look: the next wake is the time asked.
        assert_eq!(w.wait(Some(Instant::now() + Duration::from_millis(10))), Wake::Due);
        tx.send(Event::Down("gone".into())).unwrap();
        let t = Instant::now();
        assert_eq!(w.wait(None), Wake::Look);
        assert!(!w.is_up() && w.said_down);
        assert!(
            t.elapsed() < Duration::from_secs(5),
            "the interval, not fifteen minutes"
        );
    }

    #[test]
    fn pushes_beyond_the_queue_are_not_kept_and_a_wake_takes_no_more_than_it() {
        let (tx, rx) = mpsc::sync_channel(QUEUE);
        tx.send(Event::Up).unwrap();
        // However many pushes come while the watch is busy, none waits for room and the queue stays as it was made.
        for _ in 0..100_000 {
            assert!(tell(&tx, Topic::Mail));
        }
        assert_eq!(rx.try_iter().count(), QUEUE);
        // However many are waiting (a channel that says more while they are taken), a wake takes the one that woke
        // it and no more than the queue after it.
        let (tx, rx) = mpsc::sync_channel(10 * QUEUE);
        for _ in 0..10 * QUEUE {
            assert!(tell(&tx, Topic::Mail));
        }
        let mut w = Waiter::new(&[Topic::Mail], Duration::from_secs(60));
        (w.started, w.push) = (true, Some(rx));
        assert_eq!(w.wait(None), Wake::Changed);
        assert_eq!(w.push.as_ref().unwrap().try_iter().count(), 10 * QUEUE - 1 - QUEUE);
        drop(w);
        assert!(
            !tell(&tx, Topic::Mail),
            "a push for a watch that is gone ends the channel"
        );
    }
}
