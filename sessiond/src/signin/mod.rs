//! The sign-in window: Apple's own sign-in page in a Chromium window of its
//! own ([`browser`]), watched over the DevTools protocol until it has signed
//! in. `icloud-session-signin` (`cli/src/signin_bin.rs`) is its command; what
//! it reads and prints is described there.
//!
//! Only a person signs in, unless the daemon hands the stored password
//! (`--autofill`). The window captures what the page's sign-in left in the
//! browser's cookie jar and nothing else.
//!
//! The client params are the default build numbers and a clientId this
//! window generates. Once the jar holds an X-APPLE-WEBAUTH-TOKEN (looked for
//! after each page load and on a timer), the window makes its own
//! `/validate` call from the page, with those params and the page's
//! cookies, and counts it signed in when it answers 2xx with `dsInfo` and no
//! pending `hsaChallengeRequired` (icloud-md's `isFullySignedInBody`); a
//! token `/validate` refused is not tried again until it changes (a check
//! that got no answer from Apple is simply made again). The cookies are
//! read from the browser a second later.

pub mod browser;
pub mod scripts;

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use self::browser::{Browser, Display, Launch, Next};
use crate::apple::hsa_challenge_pending;
use crate::cookies::{Cookie, HSA_TRUST, TOKEN};

/// How often the jar is checked for a sign-in.
const POLL: Duration = Duration::from_secs(2);
/// How often Find My is asked while waiting for its password (`--find`).
const FIND_POLL: Duration = Duration::from_secs(5);
/// A check Apple has not answered in this long is given up, and made again.
const CHECK_LIMIT: Duration = Duration::from_secs(60);
/// How long the browser may take to show its first page.
const START: Duration = Duration::from_secs(30);
/// How long `--autofill` works unseen before the window is shown.
pub const UNSEEN: Duration = Duration::from_secs(40);
const SAFARI_UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.5 Safari/605.1.15";

/// The class asked of the browser for the window (`--class`), and the name of its desktop entry: Omarchy's one
/// short name, the command's (`icloud-session`). Chromium gives an app window an app id of its own on Wayland, so
/// what a bar shows for the window is Chromium's to say (session/README.md, "Not yet tried"). The daemon's D-Bus
/// name stays `io.github.ferdousbhai.ICloudSession`, since every app addresses it; this window is no D-Bus service.
pub const NAME: &str = "icloud-session";

/// Whose sign-in the window shows: Apple's ([`Site::apple`]), the only one
/// the command knows; the tests' stand-in has the same shape on loopback.
#[derive(Debug, Clone)]
pub struct Site {
    /// The page a sign-in starts on.
    pub home: String,
    /// Find My's page: where Apple asks for the password again before Find
    /// My answers (HTTP 450 until then), as icloud.com does for Find Devices.
    pub find: String,
    /// `/validate`, asked from the page.
    pub validate: String,
    /// The only scheme pages and frames load over.
    pub scheme: String,
    /// The domains pages and frames load from: Apple's sign-in
    /// (idmsa.apple.com, inside www.icloud.com) and what it embeds.
    pub domains: Vec<String>,
    /// The session's cookies are this domain's.
    pub icloud: String,
    /// The sign-in frame's domain, whose `DES…` cookies are device trust.
    pub apple: String,
    /// The landing page's host, where `--autofill` presses "Sign In".
    pub top_host: String,
    /// The sign-in form's host.
    pub form_host: String,
}

/// `domain` (a cookie's, with or without a leading dot) is `base` or under it.
fn within(domain: &str, base: &str) -> bool {
    crate::cookies::domain_within(domain, base)
}

/// Whether China mainland iCloud (`icloud.com.cn`) is explicitly requested via
/// `ICLOUD_CN=1`, `ICLOUD_REGION=cn`, or `$XDG_CONFIG_HOME/icloud-session/cn`.
pub fn use_cn_region() -> bool {
    if std::env::var("ICLOUD_CN")
        .map(|v| matches!(v.trim(), "1" | "true" | "TRUE" | "yes" | "YES"))
        .unwrap_or(false)
    {
        return true;
    }
    if std::env::var("ICLOUD_REGION")
        .map(|v| v.trim().eq_ignore_ascii_case("cn"))
        .unwrap_or(false)
    {
        return true;
    }
    let cfg_dir = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".config")));
    cfg_dir
        .map(|d| d.join("icloud-session").join("cn").exists())
        .unwrap_or(false)
}

impl Site {
    pub fn apple() -> Site {
        Self::for_region(false)
    }

    pub fn apple_cn() -> Site {
        Self::for_region(true)
    }

    pub fn configured() -> Site {
        Self::for_region(use_cn_region())
    }

    fn for_region(cn: bool) -> Site {
        Site {
            home: if cn {
                "https://www.icloud.com.cn/"
            } else {
                "https://www.icloud.com/"
            }
            .into(),
            find: if cn {
                "https://www.icloud.com.cn/find"
            } else {
                "https://www.icloud.com/find"
            }
            .into(),
            validate: if cn {
                "https://setup.icloud.com.cn/setup/ws/1/validate"
            } else {
                "https://setup.icloud.com/setup/ws/1/validate"
            }
            .into(),
            scheme: "https".into(),
            domains: [
                "apple.com",
                "apple.com.cn",
                "icloud.com",
                "icloud.com.cn",
                "cdn-apple.com",
                "apple-cloudkit.com",
            ]
            .map(String::from)
            .to_vec(),
            icloud: "icloud.com".into(),
            apple: "apple.com".into(),
            top_host: if cn { "www.icloud.com.cn" } else { "www.icloud.com" }.into(),
            form_host: "idmsa.apple.com".into(),
        }
    }

    /// Whether a navigation (of the page or any frame) stays in the window:
    /// the site's scheme on one of its domains, or a local
    /// `about:`/`data:`/`blob:` document.
    pub fn stays_in_window(&self, uri: &str) -> bool {
        let Ok(url) = url::Url::parse(uri) else {
            return false;
        };
        match url.scheme() {
            "about" | "data" | "blob" => true,
            scheme if scheme == self.scheme => url
                .host_str()
                .is_some_and(|host| self.domains.iter().any(|d| within(host, d))),
            _ => false,
        }
    }

    pub fn is_icloud(&self, domain: &str) -> bool {
        within(domain, &self.icloud) || within(domain, "icloud.com.cn")
    }

    pub fn is_apple(&self, domain: &str) -> bool {
        within(domain, &self.apple) || within(domain, "apple.com.cn")
    }

    /// Device trust, as [`crate::cookies::is_trust_cookie`] has it.
    pub fn is_trust(&self, name: &str, domain: &str) -> bool {
        (name == HSA_TRUST && self.is_icloud(domain)) || (name.starts_with("DES") && self.is_apple(domain))
    }

    /// What is printed of the jar: its icloud.com cookies, and its device
    /// trust from any Apple domain.
    pub fn capture_cookies(&self, jar: Vec<Cookie>) -> (Vec<Cookie>, Vec<Cookie>) {
        let trust = jar
            .iter()
            .filter(|c| self.is_trust(&c.name, &c.domain))
            .cloned()
            .collect();
        let icloud = jar.into_iter().filter(|c| self.is_icloud(&c.domain)).collect();
        (icloud, trust)
    }

    /// The cookies a window may start with: named ones of icloud.com and apple.com.
    fn admits(&self, cookie: &Cookie) -> bool {
        !cookie.name.is_empty() && (self.is_icloud(&cookie.domain) || self.is_apple(&cookie.domain))
    }
}

/// What stdin holds: with `cookies`, a line of cookies for the jar (only
/// icloud.com and apple.com ones are kept); with `autofill`, then the
/// Apple ID and the password, one per line.
pub type Input = (Vec<Cookie>, Option<(String, String)>);

pub fn read_input(
    site: &Site,
    mut lines: impl Iterator<Item = std::io::Result<String>>,
    cookies: bool,
    autofill: bool,
) -> Result<Input, String> {
    let jar = if cookies {
        let line = lines.next().and_then(Result::ok).unwrap_or_default();
        let jar: Vec<Cookie> =
            serde_json::from_str(&line).map_err(|e| format!("--cookies needs a JSON list of cookies on stdin: {e}"))?;
        jar.into_iter().filter(|c| site.admits(c)).collect()
    } else {
        Vec::new()
    };
    let credentials = if autofill {
        match (lines.next(), lines.next()) {
            (Some(Ok(id)), Some(Ok(pw))) if !id.is_empty() && !pw.is_empty() => Some((id, pw)),
            _ => return Err("--autofill needs the Apple ID and the password on stdin".into()),
        }
    } else {
        None
    };
    Ok((jar, credentials))
}

/// What a window is opened with.
pub struct Options {
    /// Authorize Find My (`--find`) rather than sign in.
    pub find: bool,
    /// The cookies the jar starts with (`--cookies`).
    pub jar: Vec<Cookie>,
    /// The Apple ID and the password to fill in (`--autofill`).
    pub credentials: Option<(String, String)>,
    /// `$ICLOUD_SESSION_BROWSER`; `None` is the first of [`browser::FAMILY`] installed.
    pub browser: Option<PathBuf>,
    /// Where the private profile is made: `$XDG_RUNTIME_DIR`.
    pub runtime: PathBuf,
    /// Where the window is shown ([`Display::Window`]; the tests show none).
    pub display: Display,
    /// How long `--autofill` works unseen ([`UNSEEN`]).
    pub unseen: Duration,
    pub user_agent: Option<String>,
    /// Log each frame's form fields (never values) and the page's requests.
    pub trace: bool,
}

impl Options {
    /// The command's: a window on the desktop, the system's browser, the
    /// environment's settings.
    pub fn from_env(find: bool, (jar, credentials): Input) -> Options {
        let var = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
        Options {
            find,
            jar,
            credentials,
            browser: std::env::var_os("ICLOUD_SESSION_BROWSER")
                .filter(|p| !p.is_empty())
                .map(PathBuf::from),
            runtime: std::env::var_os("XDG_RUNTIME_DIR")
                .filter(|p| !p.is_empty())
                .map_or_else(std::env::temp_dir, PathBuf::from),
            display: Display::Window,
            unseen: UNSEEN,
            user_agent: var("ICLOUD_SESSION_SIGNIN_UA").map(
                |ua| {
                    if ua == "safari" { SAFARI_UA.to_owned() } else { ua }
                },
            ),
            trace: var("ICLOUD_SESSION_SIGNIN_TRACE").is_some_and(|v| v != "0"),
        }
    }
}

/// How a window ended.
#[derive(Debug)]
pub enum Outcome {
    /// Signed in: the capture, as `icloud-session-signin` prints it.
    SignedIn(Value),
    /// Apple said the autofilled password is wrong.
    Rejected,
    /// The window was closed first, or could not do its work.
    Failed(String),
}

/// A completed sign-in: account info present and no 2FA still pending
/// (icloud-md's `isFullySignedInBody`).
fn is_fully_signed_in(body: &Value) -> bool {
    body.get("dsInfo").is_some_and(Value::is_object) && !hsa_challenge_pending(body)
}

/// A cookie as the DevTools protocol gives it.
fn from_browser(c: &Value) -> Option<Cookie> {
    Some(Cookie {
        name: c["name"].as_str()?.to_owned(),
        value: c["value"].as_str().unwrap_or_default().to_owned(),
        domain: c["domain"].as_str()?.to_owned(),
        path: c["path"].as_str().unwrap_or("/").to_owned(),
        // A session cookie's is -1.
        expires: c["expires"].as_f64().filter(|&t| t > 0.0).map(|t| t as u64),
    })
}

/// A cookie as the browser's jar takes it. Every Apple cookie is Secure,
/// and `SameSite=None` lets the sign-in frame (idmsa.apple.com inside
/// www.icloud.com) send its own.
fn to_browser(c: &Cookie) -> Value {
    let mut cookie = json!({
        "name": c.name, "value": c.value, "domain": c.domain, "path": c.path,
        "secure": true, "sameSite": "None",
    });
    if let Some(expires) = c.expires {
        cookie["expires"] = json!(expires);
    }
    cookie
}

/// A URL as the log has it: no query and no fragment, which may hold what is not the log's.
fn for_log(uri: &str) -> String {
    match url::Url::parse(uri) {
        Ok(mut url) if url.has_host() => {
            let _ = url.set_username("");
            let _ = url.set_password(None);
            url.set_query(None);
            url.set_fragment(None);
            url.to_string()
        }
        Ok(url) => format!("{}:…", url.scheme()),
        Err(_) => "an address that does not parse".into(),
    }
}

/// Opens `uri` in the person's own browser.
fn open_elsewhere(uri: &str) {
    eprintln!("icloud-session-signin: opening {} in the browser", for_log(uri));
    match std::process::Command::new("xdg-open")
        .arg(uri)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    {
        Ok(mut child) => {
            std::thread::spawn(move || child.wait());
        }
        Err(e) => eprintln!("icloud-session-signin: xdg-open: {e}"),
    }
}

/// How one browser's turn ended.
enum Phase {
    Done(Value),
    Rejected,
    Failed(String),
    /// `--autofill` did not finish unseen: the jar so far, for the window that is shown.
    Unfinished(Vec<Cookie>),
}

/// A page or frame the window is attached to.
struct Target {
    id: String,
    /// A page of its own (the window's, or one a link opened), not a frame.
    page: bool,
    /// It has loaded a page of the site.
    loaded: bool,
}

/// What an answer from the browser is for.
enum Pending {
    /// The jar, read to look for a token.
    Jar,
    /// The page's check of the token given.
    Check(String),
    /// The sign-in page's load.
    Load,
    /// A step of a frame's setup: only a refusal is of interest.
    Setup(&'static str),
    /// A non-document child target (worker, worklet, ...) resumed after
    /// `waitForDebuggerOnStart`, to be detached once Chrome answers.
    Resume { parent: Option<String>, attached: String },
}

struct Window<'a> {
    site: &'a Site,
    opts: &'a Options,
    client_id: &'a str,
    browser: Browser,
    /// The window's page: its session and its address.
    main: String,
    address: String,
    /// The address last logged as loaded.
    logged: String,
    targets: HashMap<String, Target>,
    pending: HashMap<u64, Pending>,
    /// A check is running, since when.
    checking: Option<(u64, Instant)>,
    /// The token value /validate last refused: not tried again until the
    /// jar holds a different one (a fresh sign-in or a rotation). Only an
    /// answer from Apple sets it, never a check that failed to run.
    refused: Option<String>,
    /// When Find My was last asked.
    last_find: Option<Instant>,
    /// The dsid the page's /validate named (`--find`), printed with the jar
    /// so the daemon can check it without validating the jar itself.
    dsid: Option<String>,
    /// Signed in: when the jar is read.
    capture_at: Option<Instant>,
    /// The window is on the desktop, so a check rests while nobody can see it.
    rest: bool,
}

/// Runs the sign-in to its end. With credentials the browser first works
/// unseen, and the window is shown only if it has not finished within
/// `opts.unseen` (a 2FA code, say); the window shown starts with the unseen
/// one's cookies and fills the form again.
pub fn run(site: &Site, opts: &Options) -> Outcome {
    let client_id = icloud_session::uuid::Uuid::new_v4().to_string();
    let mut jar = opts.jar.clone();
    if opts.credentials.is_some() {
        match phase(site, opts, &client_id, &jar, Display::Hidden, Some(opts.unseen)) {
            Phase::Done(capture) => return Outcome::SignedIn(capture),
            Phase::Rejected => return Outcome::Rejected,
            Phase::Unfinished(cookies) => {
                eprintln!("icloud-session-signin: not finished by itself; showing the window");
                jar = cookies;
            }
            Phase::Failed(e) => eprintln!("icloud-session-signin: unseen: {e}; showing the window"),
        }
    }
    match phase(site, opts, &client_id, &jar, opts.display, None) {
        Phase::Done(capture) => Outcome::SignedIn(capture),
        Phase::Rejected => Outcome::Rejected,
        Phase::Failed(e) => Outcome::Failed(e),
        Phase::Unfinished(_) => Outcome::Failed("the window ended unfinished".into()),
    }
}

fn phase(
    site: &Site,
    opts: &Options,
    client_id: &str,
    jar: &[Cookie],
    display: Display,
    limit: Option<Duration>,
) -> Phase {
    let first_parties = [
        site.icloud.clone(),
        "icloud.com.cn".into(),
        site.apple.clone(),
        "apple.com.cn".into(),
    ];
    let launch = Launch {
        program: opts.browser.as_deref(),
        runtime: &opts.runtime,
        display,
        first_parties: &first_parties,
        user_agent: opts.user_agent.as_deref(),
        class: NAME,
        size: (1000, 800),
        verbose: opts.trace,
    };
    let browser = match Browser::launch(&launch) {
        Ok(browser) => browser,
        Err(e) => return Phase::Failed(e),
    };
    let mut window = Window {
        site,
        opts,
        client_id,
        browser,
        main: String::new(),
        address: String::new(),
        logged: String::new(),
        targets: HashMap::new(),
        pending: HashMap::new(),
        checking: None,
        refused: None,
        last_find: None,
        dsid: None,
        capture_at: None,
        rest: display == Display::Window,
    };
    match window.open(jar) {
        Ok(()) => window.watch(limit.map(|l| Instant::now() + l)),
        Err(e) => Phase::Failed(e),
    }
}

impl Window<'_> {
    /// Attaches to the browser's one page, fills the jar and loads the sign-in page.
    fn open(&mut self, jar: &[Cookie]) -> Result<(), String> {
        // Every page (the window's, and any a link opens) is attached to before it loads anything.
        self.browser.call(
            None,
            "Target.setAutoAttach",
            json!({"autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true, "filter": [{"type": "page"}]}),
        )?;
        let end = Instant::now() + START;
        let (session, info, waiting) = loop {
            match self.browser.next(end.saturating_duration_since(Instant::now())) {
                Next::Message(m) if m["method"] == "Target.attachedToTarget" => {
                    let p = &m["params"];
                    let session = p["sessionId"].as_str().unwrap_or_default().to_owned();
                    break (session, p["targetInfo"].clone(), p["waitingForDebugger"] == true);
                }
                Next::Message(_) => {}
                Next::Idle => return Err("the browser showed no window".into()),
                Next::Gone => return Err("the browser ended before it showed a window".into()),
            }
        };
        // A private window, or nothing: an ordinary one would write the session into its profile.
        let contexts = self.browser.call(None, "Target.getBrowserContexts", json!({}))?;
        let own = info["browserContextId"].as_str().unwrap_or_default();
        if own.is_empty() || Some(own) == contexts["defaultBrowserContextId"].as_str() {
            return Err("the browser did not open a private window; not signing in with it".into());
        }
        self.browser.refuse_listening()?;
        self.main = session.clone();
        self.setup(&session, &info, waiting, true)?;
        for cookie in jar {
            let set = self
                .browser
                .call(Some(&session), "Network.setCookie", to_browser(cookie));
            if !matches!(&set, Ok(v) if v["success"] == true) {
                eprintln!("icloud-session-signin: adding cookie {}: refused", cookie.name);
            }
        }
        let page = if self.opts.find {
            &self.site.find
        } else {
            &self.site.home
        };
        // Not waited for: the page's own request is one of those [`Window::navigation`] lets through.
        let id = self
            .browser
            .send(Some(&session), "Page.navigate", json!({"url": page}))
            .ok_or("the browser ended before it loaded the page")?;
        self.pending.insert(id, Pending::Load);
        Ok(())
    }

    /// Prepares a page or frame before its document loads: the scripts, the
    /// rule that keeps it on Apple, and the same for the frames inside it.
    /// For the window's own page (`must`) every step has to succeed.
    fn setup(&mut self, session: &str, info: &Value, waiting: bool, must: bool) -> Result<(), String> {
        let page = info["type"] == "page";
        self.targets.insert(
            session.to_owned(),
            Target {
                id: info["targetId"].as_str().unwrap_or_default().to_owned(),
                page,
                loaded: false,
            },
        );
        let mut steps: Vec<(&'static str, Value)> = Vec::new();
        // The page's events; a frame's scripts need its Page domain on too.
        steps.push(("Page.enable", json!({})));
        if must {
            steps.push(("Inspector.enable", json!({})));
        }
        // The scripts' reports: only `--autofill` and the trace make any. Bind
        // before adding `runImmediately` scripts so an already-loaded document
        // sees the binding immediately. The trace's script is in the page's own
        // world, so only then does the page see the function.
        if self.opts.trace || self.opts.credentials.is_some() {
            steps.push(("Runtime.enable", json!({})));
            let mut binding = json!({"name": scripts::HANDLER});
            if !self.opts.trace {
                binding["executionContextName"] = json!(scripts::WORLD);
            }
            steps.push(("Runtime.addBinding", binding));
        }
        for script in scripts::form_scripts(self.site, self.opts.credentials.as_ref()) {
            steps.push((
                "Page.addScriptToEvaluateOnNewDocument",
                json!({"source": script, "worldName": scripts::WORLD, "runImmediately": true}),
            ));
        }
        if self.opts.trace {
            steps.push((
                "Page.addScriptToEvaluateOnNewDocument",
                json!({"source": scripts::trace_script(), "runImmediately": true}),
            ));
        }
        steps.push((
            "Fetch.enable",
            json!({"patterns": [{"urlPattern": "*", "resourceType": "Document"}]}),
        ));
        // No `filter` here: Chromium's frame auto-attacher still pauses new
        // dedicated Web Workers (such as Apple's SRP crypto worker in
        // idmsa.apple.com) when `waitForDebuggerOnStart` is true, even when a
        // filter excludes them, suppressing `Target.attachedToTarget` and
        // freezing the worker forever. Attach to every child target and
        // immediately resume and detach non-document ones in [`Window::handle`].
        steps.push((
            "Target.setAutoAttach",
            json!({"autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true}),
        ));
        if waiting {
            steps.push(("Runtime.runIfWaitingForDebugger", json!({})));
        }
        for (method, params) in steps {
            if must {
                self.browser.call(Some(session), method, params)?;
            } else if let Some(id) = self.browser.send(Some(session), method, params) {
                // In order, and not waited for: the frame's document waits for the last of them.
                self.pending.insert(id, Pending::Setup(method));
            }
        }
        Ok(())
    }

    /// Handles what the browser says until the sign-in ends, the window is
    /// closed, or `end` passes.
    fn watch(&mut self, end: Option<Instant>) -> Phase {
        let mut tick = Instant::now() + POLL;
        loop {
            let now = Instant::now();
            if self.capture_at.is_some_and(|at| now >= at) {
                return self.capture();
            }
            if self.capture_at.is_none() && end.is_some_and(|end| now >= end) {
                return match self.jar() {
                    Ok(jar) => Phase::Unfinished(jar.into_iter().filter(|c| self.site.admits(c)).collect()),
                    Err(e) => Phase::Failed(e),
                };
            }
            if now >= tick {
                tick = now + POLL;
                self.check();
            }
            let until = [Some(tick), self.capture_at, end.filter(|_| self.capture_at.is_none())]
                .into_iter()
                .flatten()
                .min();
            let wait = until.map_or(POLL, |t| t.saturating_duration_since(now));
            match self.browser.next(wait) {
                Next::Message(message) => {
                    if let Some(ended) = self.handle(&message) {
                        return ended;
                    }
                }
                Next::Idle => {}
                Next::Gone => return Phase::Failed("window closed before sign-in completed".into()),
            }
        }
    }

    fn handle(&mut self, m: &Value) -> Option<Phase> {
        if let Some(id) = m["id"].as_u64() {
            match self.pending.remove(&id)? {
                Pending::Jar => self.token_read(m),
                Pending::Check(token) => self.checked(m, token),
                Pending::Load => {
                    let failed = m["error"]["message"]
                        .as_str()
                        .or_else(|| m["result"]["errorText"].as_str().filter(|e| !e.is_empty()));
                    if let Some(e) = failed {
                        eprintln!("icloud-session-signin: loading the sign-in page failed: {e}");
                    }
                }
                Pending::Setup(method) => {
                    if let Some(error) = m.get("error") {
                        eprintln!(
                            "icloud-session-signin: preparing a frame: {method}: {}",
                            error["message"].as_str().unwrap_or("refused")
                        );
                    }
                }
                Pending::Resume { parent, attached } => {
                    self.browser.send(
                        parent.as_deref(),
                        "Target.detachFromTarget",
                        json!({"sessionId": attached}),
                    );
                }
            }
            return None;
        }
        let session = m["sessionId"].as_str().unwrap_or_default().to_owned();
        let p = &m["params"];
        match m["method"].as_str().unwrap_or_default() {
            "Target.attachedToTarget" => {
                let attached = p["sessionId"].as_str().unwrap_or_default().to_owned();
                let info = &p["targetInfo"];
                let waiting = p["waitingForDebugger"] == true;
                match info["type"].as_str() {
                    Some("page" | "iframe") => {
                        let _ = self.setup(&attached, info, waiting, false);
                    }
                    _ => self.resume_other(&session, &attached, waiting),
                }
            }
            "Target.detachedFromTarget" => {
                let detached = p["sessionId"].as_str().unwrap_or_default();
                self.targets.remove(detached);
                if detached == self.main && self.capture_at.is_none() {
                    return Some(Phase::Failed("window closed before sign-in completed".into()));
                }
            }
            // A dead web process leaves a blank window that can never finish:
            // end with failure so the caller reports it rather than waiting.
            "Inspector.targetCrashed" if session == self.main => {
                return Some(Phase::Failed("the web process ended".into()));
            }
            "Fetch.requestPaused" => self.navigation(&session, p),
            "Runtime.bindingCalled" if p["name"] == scripts::HANDLER => {
                let text = p["payload"].as_str().unwrap_or_default();
                eprintln!("icloud-session-signin: {text}");
                // Apple saying the password is wrong ends the window with the error
                // `password_rejected`, so the daemon stops trying it.
                if text == scripts::PASSWORD_REJECTED_MESSAGE
                    && self.opts.credentials.is_some()
                    && self.capture_at.is_none()
                {
                    return Some(Phase::Rejected);
                }
            }
            "Page.frameNavigated" if session == self.main && p["frame"]["parentId"].is_null() => {
                self.address = p["frame"]["url"].as_str().unwrap_or_default().to_owned();
            }
            "Page.frameStoppedLoading" if session == self.main && self.is_main_frame(&session, p) => {
                if self.logged != self.address {
                    eprintln!("icloud-session-signin: loaded {}", for_log(&self.address));
                    self.logged.clone_from(&self.address);
                }
                self.check();
            }
            _ => {}
        }
        None
    }

    /// Resumes a non-document child target (worker, worklet, ...) that
    /// Chromium paused via `waitForDebuggerOnStart`, then detaches from it.
    fn resume_other(&mut self, parent: &str, attached: &str, waiting: bool) {
        if attached.is_empty() {
            return;
        }
        let parent = (!parent.is_empty()).then(|| parent.to_owned());
        if waiting {
            if let Some(id) = self
                .browser
                .send(Some(attached), "Runtime.runIfWaitingForDebugger", json!({}))
            {
                self.pending.insert(
                    id,
                    Pending::Resume {
                        parent,
                        attached: attached.to_owned(),
                    },
                );
            }
        } else {
            self.browser.send(
                parent.as_deref(),
                "Target.detachFromTarget",
                json!({"sessionId": attached}),
            );
        }
    }

    /// The event `p` of `session` is about the page itself, not a frame in it: a page's id is its main frame's.
    fn is_main_frame(&self, session: &str, p: &Value) -> bool {
        self.targets
            .get(session)
            .is_some_and(|t| t.page && p["frameId"].as_str() == Some(t.id.as_str()))
    }

    /// Keeps the window on Apple: a link elsewhere the person clicked opens
    /// in their browser, anything else off Apple is not loaded. The answer
    /// 204 leaves the page that asked as it is.
    fn navigation(&mut self, session: &str, p: &Value) {
        let uri = p["request"]["url"].as_str().unwrap_or_default();
        let request = p["requestId"].clone();
        let top = self.is_main_frame(session, p);
        if self.site.stays_in_window(uri) {
            if top && let Some(t) = self.targets.get_mut(session) {
                t.loaded = true;
            }
            self.browser
                .send(Some(session), "Fetch.continueRequest", json!({"requestId": request}));
            return;
        }
        self.browser.send(
            Some(session),
            "Fetch.fulfillRequest",
            json!({"requestId": request, "responseCode": 204}),
        );
        // A page a link opened that has shown nothing of Apple's: the browser opens one only on a click.
        let opened = top && session != self.main && self.targets.get(session).is_some_and(|t| !t.loaded);
        let web = uri.starts_with("https://") || uri.starts_with("http://");
        if top && web && (opened || self.clicked(session)) {
            open_elsewhere(uri);
        } else {
            eprintln!("icloud-session-signin: not loading {} (not Apple)", for_log(uri));
        }
        if opened && let Some(id) = self.targets.get(session).map(|t| t.id.clone()) {
            self.browser.send(None, "Target.closeTarget", json!({"targetId": id}));
        }
    }

    /// The person has just clicked or typed in this page.
    fn clicked(&mut self, session: &str) -> bool {
        self.browser
            .call(
                Some(session),
                "Runtime.evaluate",
                json!({"expression": "navigator.userActivation.isActive", "returnByValue": true}),
            )
            .is_ok_and(|v| v["result"]["value"] == true)
    }

    /// The browser's whole jar.
    fn jar(&mut self) -> Result<Vec<Cookie>, String> {
        let main = self.main.clone();
        let all = self.browser.call(Some(&main), "Network.getAllCookies", json!({}))?;
        Ok(all["cookies"]
            .as_array()
            .map(|cookies| cookies.iter().filter_map(from_browser).collect())
            .unwrap_or_default())
    }

    /// Once the jar holds a session token, asks Apple (from the page, with
    /// the page's cookies) whether it is a complete sign-in: account info
    /// and no 2FA still pending. The page's own calls to Apple are not
    /// watched, so this does not depend on them; it also covers a jar that
    /// is already signed in.
    fn check(&mut self) {
        if self.capture_at.is_some() {
            return;
        }
        // Wait until the page has navigated off `about:blank` onto the site's
        // scheme so an early poll doesn't make a doomed opaque-origin CORS call.
        if !self
            .address
            .strip_prefix(&self.site.scheme)
            .is_some_and(|rest| rest.starts_with("://"))
        {
            return;
        }
        if let Some((id, since)) = self.checking {
            if since.elapsed() < CHECK_LIMIT {
                return;
            }
            self.pending.remove(&id);
            self.checking = None;
        }
        if self.opts.find && self.last_find.is_some_and(|t| t.elapsed() < FIND_POLL) {
            return;
        }
        let main = self.main.clone();
        if let Some(id) = self.browser.send(Some(&main), "Network.getAllCookies", json!({})) {
            self.pending.insert(id, Pending::Jar);
            self.checking = Some((id, Instant::now()));
        }
    }

    /// The jar read for [`Window::check`]: with a token in it, the page asks Apple.
    fn token_read(&mut self, m: &Value) {
        self.checking = None;
        let token = m["result"]["cookies"].as_array().and_then(|cookies| {
            cookies
                .iter()
                .filter_map(from_browser)
                .find(|c| c.name == TOKEN && self.site.is_icloud(&c.domain) && !c.value.is_empty())
                .map(|c| c.value)
        });
        let Some(token) = token else {
            return;
        };
        if !self.opts.find && self.refused.as_deref() == Some(token.as_str()) {
            return;
        }
        let body = if self.opts.find {
            self.last_find = Some(Instant::now());
            scripts::find_js(self.site, self.client_id)
        } else {
            scripts::validate_js(self.site, self.client_id)
        };
        let main = self.main.clone();
        let asked = self.browser.send(
            Some(&main),
            "Runtime.evaluate",
            json!({"expression": scripts::check_expression(&body, self.rest), "awaitPromise": true, "returnByValue": true}),
        );
        if let Some(id) = asked {
            self.pending.insert(id, Pending::Check(token));
            self.checking = Some((id, Instant::now()));
        }
    }

    /// The page's answer to [`Window::check`].
    fn checked(&mut self, m: &Value, token: String) {
        self.checking = None;
        let result = &m["result"];
        let failure = m["error"]["message"]
            .as_str()
            .or_else(|| result["exceptionDetails"]["exception"]["description"].as_str())
            .or_else(|| result["exceptionDetails"]["text"].as_str());
        if let Some(e) = failure {
            eprintln!("icloud-session-signin: checking the sign-in: {e}");
            return;
        }
        let answer: Value = result["result"]["value"]
            .as_str()
            .and_then(|v| serde_json::from_str(v).ok())
            .unwrap_or(Value::Null);
        let status = answer["status"].as_u64().unwrap_or(0);
        let body: Value = answer["body"]
            .as_str()
            .and_then(|b| serde_json::from_str(b).ok())
            .unwrap_or(Value::Null);
        if (200..300).contains(&status) && is_fully_signed_in(&body) {
            if self.opts.find {
                self.dsid = match &body["dsInfo"]["dsid"] {
                    Value::String(d) => Some(d.clone()),
                    Value::Number(d) => Some(d.to_string()),
                    _ => None,
                };
            }
            // A moment for the validate response's own Set-Cookies to land in the jar.
            eprintln!("icloud-session-signin: signed in, capturing the session");
            self.capture_at = Some(Instant::now() + Duration::from_secs(1));
        } else if status != 0 {
            let what = if self.opts.find { "Find My" } else { "/validate" };
            eprintln!("icloud-session-signin: not signed in yet ({what} answered {status})");
            self.refused = Some(token);
        }
    }

    /// The jar and the params, as printed.
    fn capture(&mut self) -> Phase {
        if let Err(e) = self.browser.refuse_listening() {
            return Phase::Failed(e);
        }
        match self.jar() {
            Ok(jar) => {
                let mut out = scripts::client_params(self.client_id);
                let (icloud, trust) = self.site.capture_cookies(jar);
                out["cookies"] = json!(icloud);
                out["trust"] = json!(trust);
                if let Some(dsid) = &self.dsid {
                    out["dsid"] = Value::String(dsid.clone());
                }
                Phase::Done(out)
            }
            Err(e) => Phase::Failed(format!("reading cookies: {e}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cookies::{is_apple_domain, is_icloud_domain, is_trust_cookie};

    #[test]
    fn only_apple_stays_in_the_window() {
        let site = Site::apple();
        assert!(site.stays_in_window("https://www.icloud.com/"));
        assert!(site.stays_in_window("https://www.icloud.com.cn/"));
        assert!(site.stays_in_window("https://icloud.com.cn"));
        assert!(site.stays_in_window("https://idmsa.apple.com/appleauth/auth/signin"));
        assert!(site.stays_in_window("https://icloud.com"));
        assert!(site.stays_in_window("https://WWW.ICLOUD.COM/"));
        assert!(site.stays_in_window("https://www.cdn-apple.com/x.js"));
        assert!(site.stays_in_window("about:blank"));
        assert!(!site.stays_in_window("http://www.icloud.com/"));
        assert!(!site.stays_in_window("https://evilicloud.com/"));
        assert!(!site.stays_in_window("https://icloud.com.evil.example/"));
        assert!(!site.stays_in_window("https://example.com/?u=https://www.icloud.com/"));
        assert!(!site.stays_in_window("https://www.icloud.com@example.com/"));
        assert!(!site.stays_in_window("file:///etc/passwd"));
        assert!(!site.stays_in_window("chrome://settings/"));
        assert!(!site.stays_in_window("not a url"));
    }

    fn cookie(name: &str, domain: &str) -> Cookie {
        Cookie {
            domain: domain.into(),
            ..Cookie::new(name, "v")
        }
    }

    /// The window's own reading of a cookie's domain is the daemon's.
    #[test]
    fn apple_s_domains_are_the_daemon_s() {
        let site = Site::apple();
        for domain in [
            ".icloud.com",
            "icloud.com",
            "www.icloud.com",
            "evilicloud.com",
            "icloud.com.example",
            ".apple.com",
            "idmsa.apple.com",
            "apple.com",
            "pineapple.com",
            "example.com",
            "",
        ] {
            assert_eq!(site.is_icloud(domain), is_icloud_domain(domain), "{domain}");
            assert_eq!(site.is_apple(domain), is_apple_domain(domain), "{domain}");
            for name in [HSA_TRUST, "DES1f2e", TOKEN, "aasp"] {
                assert_eq!(
                    site.is_trust(name, domain),
                    is_trust_cookie(name, domain),
                    "{name} {domain}"
                );
            }
        }
    }

    #[test]
    fn the_capture_prints_icloud_cookies_and_trust_apart() {
        let jar = vec![
            cookie(TOKEN, ".icloud.com"),
            cookie("X-APPLE-WEBAUTH-HSA-TRUST", ".icloud.com"),
            cookie("DES1f2e", "idmsa.apple.com"),
            cookie("myacinfo", ".apple.com"),
            cookie("aasp", "idmsa.apple.com"),
            cookie("other", "example.com"),
        ];
        let (icloud, trust) = Site::apple().capture_cookies(jar);
        let names = |v: &[Cookie]| v.iter().map(|c| c.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&icloud), [TOKEN, "X-APPLE-WEBAUTH-HSA-TRUST"]);
        assert_eq!(names(&trust), ["X-APPLE-WEBAUTH-HSA-TRUST", "DES1f2e"]);
        // Printed as the daemon reads it.
        let printed = json!(trust).to_string();
        assert_eq!(serde_json::from_str::<Vec<Cookie>>(&printed).unwrap(), trust);
    }

    #[test]
    fn stdin_holds_the_cookies_then_the_credentials() {
        let site = Site::apple();
        let lines = |text: &str| text.lines().map(|l| Ok(l.to_string())).collect::<Vec<_>>().into_iter();
        let given = json!([
            cookie("DES1", "idmsa.apple.com"),
            cookie(TOKEN, ".icloud.com"),
            cookie("tracker", "example.com"),
            cookie("", ".icloud.com"),
        ]);
        let (jar, credentials) =
            read_input(&site, lines(&format!("{given}\nme@example.com\npw\n")), true, true).unwrap();
        assert_eq!(jar, [cookie("DES1", "idmsa.apple.com"), cookie(TOKEN, ".icloud.com")]);
        assert_eq!(credentials, Some(("me@example.com".into(), "pw".into())));

        let (jar, credentials) = read_input(&site, lines("me@example.com\npw\n"), false, true).unwrap();
        assert!(jar.is_empty());
        assert_eq!(credentials.unwrap().0, "me@example.com");
        assert_eq!(read_input(&site, lines("[]\n"), true, false).unwrap(), (vec![], None));
        // Nothing is read without a flag (a window run by hand).
        assert_eq!(
            read_input(&site, lines("garbage"), false, false).unwrap(),
            (vec![], None)
        );
        assert!(read_input(&site, lines("not json\n"), true, false).is_err());
        assert!(read_input(&site, lines(""), true, false).is_err());
        assert!(read_input(&site, lines("[]\nme@example.com\n"), true, true).is_err());
    }

    #[test]
    fn signed_in_bodies() {
        assert!(is_fully_signed_in(&json!({"dsInfo": {"dsid": "1"}})));
        assert!(!is_fully_signed_in(
            &json!({"dsInfo": {"dsid": "1"}, "hsaChallengeRequired": true})
        ));
        assert!(!is_fully_signed_in(&json!({"dsInfo": {"hsaChallengeRequired": true}})));
        assert!(!is_fully_signed_in(&json!({"error": 1})));
    }

    #[test]
    fn cookies_cross_the_protocol_as_they_are() {
        let persistent = from_browser(&json!({
            "name": "DES1", "value": "t", "domain": "idmsa.apple.com", "path": "/", "expires": 1900000000.5,
            "size": 5, "httpOnly": true, "secure": true, "session": false,
        }))
        .unwrap();
        assert_eq!(
            persistent,
            Cookie {
                name: "DES1".into(),
                value: "t".into(),
                domain: "idmsa.apple.com".into(),
                path: "/".into(),
                expires: Some(1900000000),
            }
        );
        let session =
            from_browser(&json!({"name": TOKEN, "value": "v", "domain": ".icloud.com", "path": "/", "expires": -1}))
                .unwrap();
        assert_eq!(session.expires, None);
        assert_eq!(from_browser(&json!({"value": "nameless"})), None);
        assert_eq!(
            to_browser(&persistent),
            json!({"name": "DES1", "value": "t", "domain": "idmsa.apple.com", "path": "/", "secure": true,
                "sameSite": "None", "expires": 1900000000u64})
        );
        assert!(to_browser(&session).get("expires").is_none());
    }

    #[test]
    fn the_log_has_no_query() {
        assert_eq!(
            for_log("https://www.icloud.com/find?token=secret#frag"),
            "https://www.icloud.com/find"
        );
        assert_eq!(for_log("data:text/html,secret"), "data:…");
        assert!(!for_log("nonsense secret").contains("secret"));
    }
}
