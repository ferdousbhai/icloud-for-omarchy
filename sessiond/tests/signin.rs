//! The sign-in window against a stand-in for Apple on loopback, in a real
//! browser that draws no window (`Display::Hidden`, as `--autofill` starts).
//! Nothing here reaches Apple, the keyring or the desktop.
//!
//! The stand-in has Apple's shape: a landing page (`www.icloud.localhost`)
//! whose sign-in form is a frame of another site (`idmsa.apple.localhost`),
//! a `/validate` on a third host, Find My on a fourth, and a host that is
//! not Apple's at all. Chromium resolves `*.localhost` to loopback itself.
//!
//! These tests drive the browser the window itself would start
//! (`browser::find`: `$ICLOUD_SESSION_BROWSER`, or the first of the Chromium
//! family on `$PATH`) and name it on stderr, past the harness's capture; with
//! none they say so there and pass: CI and the package build install none.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use icloud_session::temp;
use icloud_session::test_http::{Header, Method, Response, Server};
use icloud_sessiond::cookies::{Cookie, FIND_MY, HSA_TRUST, TOKEN};
use icloud_sessiond::signin::browser::{self, Display};
use icloud_sessiond::signin::{Options, Outcome, Site, run};
use serde_json::{Value, json};

const PASSWORD: &str = "correct horse battery";
const TRUST: &str = "trust-token-0451";
const FULL: &str = "token-full-7781";
const ONE_FACTOR: &str = "token-one-factor-3312";

/// How the stand-in's people and Apple behave.
#[derive(Clone, Copy, Default)]
struct Script {
    /// A person opens the form, types and signs in (nobody, for `--autofill`).
    person: bool,
    /// The first sign-in wants a 2FA code, which the person types three seconds later.
    two_factor: bool,
    /// Sign-ins up to this one get no further than the code's field.
    stuck_sign_ins: usize,
    /// Apple refuses the password.
    wrong_password: bool,
}

#[derive(Default)]
struct Seen {
    /// (host, method, path, the Cookie header, the body)
    requests: Vec<(String, String, String, String, String)>,
    /// Files of the browser's directory that hold a secret, when the sign-in completed.
    leaks: Vec<String>,
    /// Rows in the profile's cookie database then.
    stored_cookies: Option<i64>,
    /// Whether the port a launcher asked for answered then.
    port_open: Option<bool>,
}

struct StandIn {
    port: u16,
    seen: Arc<Mutex<Seen>>,
}

impl StandIn {
    fn site(&self) -> Site {
        let p = self.port;
        Site {
            home: format!("http://www.icloud.localhost:{p}/"),
            find: format!("http://www.icloud.localhost:{p}/find"),
            validate: format!("http://setup.icloud.localhost:{p}/setup/ws/1/validate"),
            scheme: "http".into(),
            domains: vec!["icloud.localhost".into(), "apple.localhost".into()],
            icloud: "icloud.localhost".into(),
            apple: "apple.localhost".into(),
            top_host: "www.icloud.localhost".into(),
            form_host: "idmsa.apple.localhost".into(),
        }
    }

    fn requests(&self, host: &str, path: &str) -> Vec<(String, String)> {
        let seen = self.seen.lock().unwrap();
        seen.requests
            .iter()
            .filter(|r| r.0.starts_with(host) && r.2.split('?').next() == Some(path))
            .map(|r| (r.3.clone(), r.4.clone()))
            .collect()
    }
}

fn header(name: &str, value: &str) -> Header {
    Header::from_bytes(name.as_bytes(), value.as_bytes()).unwrap()
}

fn page(script: Script, port: u16) -> String {
    format!(
        r#"<!doctype html><title>iCloud</title>
<button id="open">Sign In</button>
<iframe src="http://evil.localhost:{port}/frame"></iframe>
<script>
// A page that tries to leave Apple stays where it is.
location.href = "http://evil.localhost:{port}/top";
const open = () => {{
  if (document.querySelector("iframe.auth")) return;
  const f = document.createElement("iframe");
  f.className = "auth";
  f.src = "http://idmsa.apple.localhost:{port}/appleauth/auth/signin";
  document.body.appendChild(f);
}};
document.getElementById("open").onclick = open;
if ({person}) setTimeout(open, 300);
window.addEventListener("message", (e) => {{
  if (e.origin !== "http://idmsa.apple.localhost:{port}") return;
  fetch("http://setup.icloud.localhost:{port}/accountLogin", {{method: "POST", credentials: "include", body: e.data}});
}});
if (location.pathname === "/find") {{
  open();
  // The person types the password Find My asks for.
  setTimeout(() => fetch("http://fmip.icloud.localhost:{port}/auth", {{method: "POST", credentials: "include"}}), 6000);
}}
</script>"#,
        person = script.person,
    )
}

fn frame(script: Script) -> String {
    format!(
        r#"<!doctype html><title>Sign in</title>
<label><input type="checkbox" id="remember"> Keep me signed in</label>
<input id="account_name_text_field" type="text">
<input id="password_text_field" type="password">
<button id="sign-in">Sign In</button>
<div class="signin-v2__buttons-wrapper__button-wrapper signin-v2__buttons-wrapper__button-wrapper--passkey">
  <div><button id="swp">Sign in with iPhone</button></div>
  <div class="tk-caption"><p>Requires a device with iOS 17 or later.</p></div>
</div>
<div role="alert" id="alert"></div>
<script>
const account = document.getElementById("account_name_text_field");
const password = document.getElementById("password_text_field");
// Apple's sign-in frame computes SRP proof in a blob: dedicated Web Worker;
// a Target.setAutoAttach filter that leaves workers paused hangs Sign In here.
const srp = new Worker(URL.createObjectURL(new Blob(
  ['onmessage = (e) => postMessage({{proof: "srp:" + e.data.id}});'],
  {{type: "application/javascript"}}
)));
const prove = (id) => new Promise((resolve) => {{
  srp.addEventListener("message", (e) => resolve(e.data.proof), {{once: true}});
  srp.postMessage({{id}});
}});
const say = (step, code, proof) => fetch(step, {{method: "POST", body: JSON.stringify({{
  id: account.value, pw: password.value, code, proof, keep: document.getElementById("remember").checked,
  swp_hidden: document.getElementById("swp").offsetParent === null,
  binding: typeof icloudSessionTrace}})}});
const button = document.getElementById("sign-in");
button.onclick = async () => {{
  // As Apple's form does: no second press while one is on its way, and the fields go once it is taken.
  button.disabled = true;
  const proof = await prove(account.value);
  const r = await say("/signin", undefined, proof);
  if (!r.ok) {{ document.getElementById("alert").textContent = "Your Apple ID or password was incorrect."; return; }}
  account.hidden = password.hidden = true;
  const step = await r.text();
  if (step === "stuck") return;
  parent.postMessage(step, "*");
  if (step === "code") setTimeout(async () => parent.postMessage(await (await say("/code", "123456")).text(), "*"), 3000);
}};
if ({person}) setTimeout(() => {{
  account.value = "person@example.com";
  password.value = "typed by hand";
  button.click();
}}, 1600);
</script>"#,
        person = script.person,
    )
}

/// Looks at the browser's directory and at the launcher's port while the session is in the browser.
fn inspect(runtime: &Path, extra_port: Option<u16>, seen: &Mutex<Seen>) {
    fn files(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() && !path.is_symlink() {
                files(&path, out);
            } else {
                out.push(path);
            }
        }
    }
    let mut all = Vec::new();
    files(runtime, &mut all);
    let mut leaks = Vec::new();
    let mut rows = 0;
    for file in &all {
        let Ok(bytes) = std::fs::read(file) else {
            continue;
        };
        let holds = |secret: &str| bytes.windows(secret.len()).any(|w| w == secret.as_bytes());
        if [PASSWORD, TRUST, FULL, ONE_FACTOR].into_iter().any(holds) {
            leaks.push(file.display().to_string());
        }
        if file.file_name().is_some_and(|n| n == "Cookies") {
            let uri = format!("file:{}?immutable=1", file.display());
            let flags = rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_URI;
            if let Ok(db) = rusqlite::Connection::open_with_flags(uri, flags) {
                rows += db
                    .query_row("SELECT count(*) FROM cookies", [], |r| r.get::<_, i64>(0))
                    .unwrap_or(0);
            }
        }
    }
    let mut seen = seen.lock().unwrap();
    seen.leaks = leaks;
    seen.stored_cookies = Some(rows);
    seen.port_open = extra_port.map(|port| std::net::TcpStream::connect(("127.0.0.1", port)).is_ok());
}

fn stand_in(script: Script, runtime: &Path, extra_port: Option<u16>) -> StandIn {
    let server = Server::http("127.0.0.1:0").unwrap();
    let port = server.server_addr().to_ip().unwrap().port();
    let seen = Arc::new(Mutex::new(Seen::default()));
    let (shared, runtime) = (seen.clone(), runtime.to_path_buf());
    std::thread::spawn(move || {
        let mut sign_ins = 0;
        for mut request in server.incoming_requests() {
            let of = |name: &str| {
                request
                    .headers()
                    .iter()
                    .find(|h| h.field.as_str().eq_ignore_ascii_case(name))
                    .map(|h| h.value.as_str().to_owned())
                    .unwrap_or_default()
            };
            let (host, cookie) = (of("Host"), of("Cookie"));
            let mut body = String::new();
            let _ = request.as_reader().read_to_string(&mut body);
            let url = request.url().to_owned();
            let path = url.split('?').next().unwrap_or_default().to_owned();
            let post = *request.method() == Method::Post;
            shared.lock().unwrap().requests.push((
                host.clone(),
                request.method().to_string(),
                url,
                cookie.clone(),
                body.clone(),
            ));
            let sent = |name: &str| {
                cookie
                    .split("; ")
                    .find_map(|c| c.strip_prefix(&format!("{name}=")))
                    .map(str::to_owned)
            };
            let cors = [
                header(
                    "Access-Control-Allow-Origin",
                    &format!("http://www.icloud.localhost:{port}"),
                ),
                header("Access-Control-Allow-Credentials", "true"),
            ];
            let icloud = "Domain=.icloud.localhost; Path=/; Secure; HttpOnly; SameSite=None";
            let name = host.split('.').next().unwrap_or_default();
            let (status, text, mut headers): (u16, String, Vec<Header>) = match (name, path.as_str()) {
                ("www", "/" | "/find") => (200, page(script, port), vec![header("Content-Type", "text/html")]),
                ("idmsa", "/appleauth/auth/signin") => (200, frame(script), vec![header("Content-Type", "text/html")]),
                ("idmsa", "/signin") if post => {
                    sign_ins += 1;
                    let said: Value = serde_json::from_str(&body).unwrap_or_default();
                    if script.wrong_password || said["pw"].as_str().is_none_or(str::is_empty) {
                        (401, String::new(), vec![])
                    } else {
                        let step = if sign_ins <= script.stuck_sign_ins {
                            "stuck"
                        } else if script.two_factor {
                            "code"
                        } else {
                            "full"
                        };
                        let session = format!("aasp=frame-{sign_ins}; Path=/; Secure; HttpOnly; SameSite=None");
                        (200, step.into(), vec![header("Set-Cookie", &session)])
                    }
                }
                ("idmsa", "/code") if post => {
                    let trust = format!("DES5d1={TRUST}; Path=/; Secure; HttpOnly; SameSite=None; Max-Age=2592000");
                    (200, "full".into(), vec![header("Set-Cookie", &trust)])
                }
                ("setup", "/accountLogin") if post => {
                    let token = if body == "code" { ONE_FACTOR } else { FULL };
                    let mut headers = vec![
                        header("Set-Cookie", &format!("{TOKEN}={token}; {icloud}")),
                        header(
                            "Set-Cookie",
                            &format!("X-APPLE-WEBAUTH-USER=\"v=1:s=0:d=42\"; {icloud}"),
                        ),
                    ];
                    if body == "full" {
                        headers.push(header(
                            "Set-Cookie",
                            &format!("{HSA_TRUST}=hsa-trust; {icloud}; Max-Age=2592000"),
                        ));
                    }
                    (200, "{}".into(), headers)
                }
                ("setup", "/setup/ws/1/validate") if post => match sent(TOKEN).as_deref() {
                    Some(FULL) => {
                        inspect(&runtime, extra_port, &shared);
                        let account = json!({"dsInfo": {"dsid": "42"},
                            "webservices": {"findme": {"url": format!("http://fmip.icloud.localhost:{port}")}}});
                        let rotated = format!("X-APPLE-WEBAUTH-VALIDATE=validated; {icloud}");
                        (200, account.to_string(), vec![header("Set-Cookie", &rotated)])
                    }
                    Some(ONE_FACTOR) => (
                        200,
                        json!({"dsInfo": {"dsid": "42"}, "hsaChallengeRequired": true}).to_string(),
                        vec![],
                    ),
                    _ => (421, String::new(), vec![]),
                },
                ("fmip", "/auth") if post => (
                    200,
                    String::new(),
                    vec![header("Set-Cookie", &format!("{FIND_MY}=find-my-ok; {icloud}"))],
                ),
                ("fmip", "/fmipservice/client/web/initClient") if post => match sent(FIND_MY) {
                    Some(_) => (200, "{}".into(), vec![]),
                    None => (450, String::new(), vec![]),
                },
                _ => (404, String::new(), vec![]),
            };
            headers.extend(cors);
            let mut response = Response::from_string(text).with_status_code(status);
            for h in headers {
                response.add_header(h);
            }
            let _ = request.respond(response);
        }
    });
    StandIn { port, seen }
}

/// The browser the tests drive, found as the window finds its own, or `None` when there is none. Which it is,
/// or that the tests drive nothing, is said once, on the process's own stderr: the harness shows a passing
/// test's `eprintln!` to nobody.
fn family_browser() -> Option<PathBuf> {
    use std::io::Write;
    static SAID: std::sync::Once = std::sync::Once::new();
    let named = std::env::var_os("ICLOUD_SESSION_BROWSER")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from);
    let found = browser::find(named.as_deref());
    SAID.call_once(|| {
        let line = match &found {
            Ok(program) => format!("the sign-in window's tests drive {}\n", program.display()),
            Err(e) => format!("the sign-in window's tests drive no browser and pass: {e}\n"),
        };
        let _ = std::io::stderr().write_all(line.as_bytes());
    });
    found.ok()
}

/// A launcher in front of the browser, as a distribution's is: it records its arguments and the
/// configuration directory it was given, and adds `before` and `after` to the browser's arguments.
/// `drop` is a `case` pattern of the arguments it leaves out.
fn launcher(dir: &Path, browser: &Path, before: &str, after: &str, drop: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join("launcher");
    let script = format!(
        r#"#!/bin/sh
printf '%s\n' "$@" > '{dir}/args'
printf '%s\n' "$XDG_CONFIG_HOME" > '{dir}/config-home'
echo $$ > '{dir}/pid'
for a in "$@"; do
  shift
  case "$a" in
    {drop}) ;;
    *) set -- "$@" "$a" ;;
  esac
done
exec '{browser}' {before} "$@" {after}
"#,
        dir = dir.display(),
        browser = browser.display(),
        drop = if drop.is_empty() { "''" } else { drop },
    );
    std::fs::write(&path, script).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

struct Bench {
    /// Holds the launcher and what it recorded.
    dir: temp::TempDir,
    /// Stands in for `$XDG_RUNTIME_DIR`.
    runtime: temp::TempDir,
    browser: PathBuf,
}

impl Bench {
    fn new() -> Option<Bench> {
        let browser = family_browser()?;
        Some(Bench {
            dir: temp::tempdir().unwrap(),
            runtime: temp::tempdir().unwrap(),
            browser,
        })
    }

    fn options(&self, find: bool, jar: Vec<Cookie>, credentials: Option<(&str, &str)>) -> Options {
        self.options_through(
            launcher(self.dir.path(), &self.browser, "", "", ""),
            find,
            jar,
            credentials,
        )
    }

    fn options_through(
        &self,
        browser: PathBuf,
        find: bool,
        jar: Vec<Cookie>,
        credentials: Option<(&str, &str)>,
    ) -> Options {
        Options {
            find,
            jar,
            credentials: credentials.map(|(id, pw)| (id.to_owned(), pw.to_owned())),
            browser: Some(browser),
            runtime: self.runtime.path().to_path_buf(),
            display: Display::Hidden,
            unseen: Duration::from_secs(8),
            user_agent: None,
            trace: false,
        }
    }

    fn recorded(&self, name: &str) -> String {
        std::fs::read_to_string(self.dir.path().join(name)).unwrap_or_default()
    }

    /// Nothing of the window is left where its profile was.
    fn assert_no_profile_left(&self) {
        let left: Vec<_> = std::fs::read_dir(self.runtime.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert!(left.is_empty(), "{left:?}");
    }
}

fn signed_in(outcome: Outcome) -> Value {
    match outcome {
        Outcome::SignedIn(capture) => capture,
        other => panic!("not signed in: {other:?}"),
    }
}

fn cookies(capture: &Value, list: &str) -> HashMap<String, Cookie> {
    serde_json::from_value::<Vec<Cookie>>(capture[list].clone())
        .unwrap()
        .into_iter()
        .map(|c| (c.name.clone(), c))
        .collect()
}

fn cookie(name: &str, value: &str, domain: &str, expires: Option<u64>) -> Cookie {
    Cookie {
        value: value.into(),
        domain: domain.into(),
        expires,
        ..Cookie::new(name, "")
    }
}

/// A person signs in with a 2FA code. The capture is the icloud cookies and the device trust (the
/// frame's, a cookie of another site than the page's), with the client params the page's /validate
/// was asked with; a token that still wants its code is asked about once and not counted; nothing
/// that is not Apple's is loaded; and the session is in no file and on no port while it is taken.
#[test]
fn a_person_s_sign_in_is_captured() {
    let Some(bench) = Bench::new() else { return };
    let script = Script {
        person: true,
        two_factor: true,
        ..Script::default()
    };
    let apple = stand_in(script, bench.runtime.path(), None);
    let capture = signed_in(run(&apple.site(), &bench.options(false, vec![], None)));

    let icloud = cookies(&capture, "cookies");
    assert_eq!(icloud[TOKEN].value, FULL);
    assert_eq!(icloud[TOKEN].domain, ".icloud.localhost");
    assert_eq!(icloud[TOKEN].expires, None, "a session cookie");
    assert_eq!(icloud["X-APPLE-WEBAUTH-USER"].value, "\"v=1:s=0:d=42\"");
    assert_eq!(
        icloud["X-APPLE-WEBAUTH-VALIDATE"].value, "validated",
        "what the last /validate set"
    );
    assert!(icloud[HSA_TRUST].expires.is_some_and(|e| e > 1_700_000_000));
    assert!(
        !icloud.contains_key("aasp") && !icloud.contains_key("DES5d1"),
        "the frame's are not icloud's"
    );
    let trust = cookies(&capture, "trust");
    assert_eq!(trust["DES5d1"].value, TRUST);
    assert_eq!(trust["DES5d1"].domain, "idmsa.apple.localhost");
    assert!(trust["DES5d1"].expires.is_some());
    assert_eq!(trust.len(), 2, "{trust:?}");
    assert!(trust.contains_key(HSA_TRUST));
    assert!(capture.get("dsid").is_none(), "only --find names the account");

    // The page's /validate carried the params the capture names.
    let client_id = capture["clientId"].as_str().unwrap();
    assert_eq!(client_id.len(), 36);
    assert_eq!(capture["clientBuildNumber"], "2624Build27");
    let seen = apple.seen.lock().unwrap();
    let validates: Vec<_> = seen
        .requests
        .iter()
        .filter(|r| r.2.starts_with("/setup/ws/1/validate"))
        .collect();
    assert!(
        validates
            .iter()
            .all(|r| r.2.ends_with(&format!("&clientId={client_id}"))),
        "{validates:?}"
    );
    let asked = |token: &str| validates.iter().filter(|r| r.3.contains(token)).count();
    assert_eq!(asked(ONE_FACTOR), 1, "a refused token is not asked about again");
    assert_eq!(asked(FULL), 1);

    // The person ticked nothing: the window keeps them signed in and hides Sign in with iPhone.
    // The page sees none of the window's scripts.
    let said: Value = serde_json::from_str(&seen.requests.iter().find(|r| r.2 == "/signin").unwrap().4).unwrap();
    assert_eq!(said["keep"], true);
    assert_eq!(said["swp_hidden"], true);
    assert_eq!(said["binding"], "undefined");
    assert_eq!(said["pw"], "typed by hand");
    assert_eq!(said["proof"], "srp:person@example.com");

    assert!(
        !seen.requests.iter().any(|r| r.0.starts_with("evil.")),
        "only Apple is loaded"
    );
    assert_eq!(seen.leaks, Vec::<String>::new(), "the session is in no file");
    assert_eq!(
        seen.stored_cookies,
        Some(0),
        "the profile's jar is empty: the window is a private one"
    );
    drop(seen);

    // Nothing secret is an argument, and the owner's browser flags are not read.
    let args = bench.recorded("args");
    assert!(
        args.contains("--remote-debugging-pipe\n") && args.contains("--incognito\n"),
        "{args}"
    );
    assert!(args.contains("--remote-debugging-port=\n"), "{args}");
    assert!(
        !args.contains("--remote-debugging-port=0") && !args.contains("--no-sandbox"),
        "{args}"
    );
    assert!(Path::new(bench.recorded("config-home").trim()).starts_with(bench.runtime.path()));
    bench.assert_no_profile_left();
}

/// `--find` with the cookies the daemon hands over: they are in the jar before the page loads, the
/// frame's own among them; /validate is asked once and Find My until the password is in; the
/// capture names the account and holds Find My's cookie.
#[test]
fn find_my_is_authorized_with_the_given_cookies() {
    let Some(bench) = Bench::new() else { return };
    let apple = stand_in(Script::default(), bench.runtime.path(), None);
    // Within the 400 days Chromium keeps any cookie for: a later expiry comes back as that.
    let expires = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 30 * 86400;
    let jar = vec![
        cookie(TOKEN, FULL, ".icloud.localhost", None),
        cookie("DESgiven", "kept-trust", "idmsa.apple.localhost", Some(expires)),
    ];
    let capture = signed_in(run(&apple.site(), &bench.options(true, jar, None)));

    assert_eq!(capture["dsid"], "42");
    let icloud = cookies(&capture, "cookies");
    assert_eq!(icloud[FIND_MY].value, "find-my-ok");
    assert_eq!(icloud[TOKEN].value, FULL);
    let trust = cookies(&capture, "trust");
    assert_eq!(trust["DESgiven"].value, "kept-trust");
    assert_eq!(trust["DESgiven"].expires, Some(expires));

    let first_page = &apple.requests("www.", "/find")[0];
    assert!(first_page.0.contains(&format!("{TOKEN}={FULL}")), "{first_page:?}");
    let first_frame = &apple.requests("idmsa.", "/appleauth/auth/signin")[0];
    assert!(first_frame.0.contains("DESgiven=kept-trust"), "{first_frame:?}");
    assert_eq!(
        apple.requests("setup.", "/setup/ws/1/validate").len(),
        1,
        "each /validate rotates the token"
    );
    let asked = apple.requests("fmip.", "/fmipservice/client/web/initClient");
    assert!(asked.len() >= 2, "asked until the password is in: {}", asked.len());
    assert!(!asked[0].0.contains(FIND_MY) && asked.last().unwrap().0.contains(FIND_MY));
    bench.assert_no_profile_left();
}

/// `--autofill`: the Apple ID and the password reach Apple's form unseen, once, and are in no
/// argument and no file.
#[test]
fn the_stored_password_signs_in_unseen() {
    let Some(bench) = Bench::new() else { return };
    let apple = stand_in(Script::default(), bench.runtime.path(), None);
    let options = bench.options(false, vec![], Some(("me@example.com", PASSWORD)));
    let capture = signed_in(run(&apple.site(), &options));
    assert_eq!(cookies(&capture, "cookies")[TOKEN].value, FULL);

    let sign_ins = apple.requests("idmsa.", "/signin");
    assert_eq!(sign_ins.len(), 1);
    let said: Value = serde_json::from_str(&sign_ins[0].1).unwrap();
    assert_eq!(
        (said["id"].as_str(), said["pw"].as_str()),
        (Some("me@example.com"), Some(PASSWORD))
    );
    assert_eq!(said["keep"], true, "autofill keeps the session signed in");
    assert_eq!(said["swp_hidden"], true, "Sign in with iPhone stays hidden");
    assert_eq!(
        said["binding"], "undefined",
        "the page does not see the function the scripts report to"
    );
    assert!(
        bench.recorded("args").contains("--ozone-platform=headless"),
        "no window is drawn"
    );
    assert!(!bench.recorded("args").contains(PASSWORD) && !bench.recorded("args").contains("me@example.com"));
    assert_eq!(apple.seen.lock().unwrap().leaks, Vec::<String>::new());
    bench.assert_no_profile_left();
}

/// Apple refusing the autofilled password ends the window as rejected, after one try.
#[test]
fn a_refused_password_is_rejected_after_one_try() {
    let Some(bench) = Bench::new() else { return };
    let script = Script {
        wrong_password: true,
        ..Script::default()
    };
    let apple = stand_in(script, bench.runtime.path(), None);
    let options = bench.options(false, vec![], Some(("me@example.com", "not it")));
    let outcome = run(&apple.site(), &options);
    assert!(matches!(outcome, Outcome::Rejected), "{outcome:?}");
    assert_eq!(apple.requests("idmsa.", "/signin").len(), 1);
    bench.assert_no_profile_left();
}

/// An autofill that does not finish unseen (Apple wants a code) is given a window, which starts
/// with the unseen browser's cookies and fills the form in again.
#[test]
fn an_unfinished_autofill_is_shown_with_its_cookies() {
    let Some(bench) = Bench::new() else { return };
    let script = Script {
        stuck_sign_ins: 1,
        ..Script::default()
    };
    let apple = stand_in(script, bench.runtime.path(), None);
    let options = bench.options(false, vec![], Some(("me@example.com", PASSWORD)));
    let capture = signed_in(run(&apple.site(), &options));
    assert_eq!(cookies(&capture, "cookies")[TOKEN].value, FULL);

    let frames = apple.requests("idmsa.", "/appleauth/auth/signin");
    assert_eq!(frames.len(), 2, "one browser unseen, then the window");
    assert_eq!(frames[0].0, "");
    assert!(
        frames[1].0.contains("aasp=frame-1"),
        "the window has the unseen browser's cookies: {frames:?}"
    );
    assert_eq!(apple.requests("idmsa.", "/signin").len(), 2);
    assert!(!bench.recorded("args").contains(PASSWORD));
    bench.assert_no_profile_left();
}

fn free_port() -> u16 {
    std::net::TcpListener::bind(("127.0.0.1", 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// A launcher's own flags come before the window's (each browser's reads them from a file of its own:
/// `chromium-flags.conf`, `chrome-flags.conf`): a debugging port among them is taken back, so the session is on
/// no port.
#[test]
fn a_debugging_port_the_launcher_adds_is_taken_back() {
    let Some(bench) = Bench::new() else { return };
    let port = free_port();
    let script = Script {
        person: true,
        ..Script::default()
    };
    let apple = stand_in(script, bench.runtime.path(), Some(port));
    let before = format!("--remote-debugging-address=127.0.0.1 --remote-debugging-port={port}");
    let through = launcher(bench.dir.path(), &bench.browser, &before, "", "");
    let capture = signed_in(run(&apple.site(), &bench.options_through(through, false, vec![], None)));
    assert_eq!(cookies(&capture, "cookies")[TOKEN].value, FULL);
    assert_eq!(apple.seen.lock().unwrap().port_open, Some(false));
}

/// A browser that listens on a port all the same is not signed in with: Apple's page is never loaded.
#[test]
fn a_browser_that_listens_on_a_port_is_refused() {
    let Some(bench) = Bench::new() else { return };
    let port = free_port();
    let script = Script {
        person: true,
        ..Script::default()
    };
    let apple = stand_in(script, bench.runtime.path(), Some(port));
    let after = format!("--remote-debugging-port={port}");
    let through = launcher(bench.dir.path(), &bench.browser, "", &after, "");
    match run(&apple.site(), &bench.options_through(through, false, vec![], None)) {
        Outcome::Failed(e) => assert!(e.contains(&format!("listens on TCP port {port}")), "{e}"),
        other => panic!("{other:?}"),
    }
    assert!(apple.seen.lock().unwrap().requests.is_empty());
    bench.assert_no_profile_left();
}

/// A browser whose window is not a private one would write the session into its profile: refused.
#[test]
fn a_window_that_is_not_private_is_refused() {
    let Some(bench) = Bench::new() else { return };
    let script = Script {
        person: true,
        ..Script::default()
    };
    let apple = stand_in(script, bench.runtime.path(), None);
    let through = launcher(bench.dir.path(), &bench.browser, "", "", "--incognito|--inprivate");
    match run(&apple.site(), &bench.options_through(through, false, vec![], None)) {
        Outcome::Failed(e) => assert!(e.contains("did not open a private window"), "{e}"),
        other => panic!("{other:?}"),
    }
    assert!(apple.seen.lock().unwrap().requests.is_empty());
    bench.assert_no_profile_left();
}

/// The window that [`a_killed_window_takes_its_browser_with_it`] kills: it waits on a page nobody signs in on.
#[test]
#[ignore = "run by a_killed_window_takes_its_browser_with_it, in a process of its own"]
fn window_to_be_killed() {
    let (Some(dir), Some(runtime)) = (
        std::env::var_os("SIGNIN_TEST_DIR"),
        std::env::var_os("SIGNIN_TEST_RUNTIME"),
    ) else {
        return;
    };
    let (dir, runtime) = (PathBuf::from(dir), PathBuf::from(runtime));
    let apple = stand_in(Script::default(), &runtime, None);
    let options = Options {
        find: false,
        jar: vec![],
        credentials: None,
        browser: Some(launcher(&dir, &family_browser().unwrap(), "", "", "")),
        runtime,
        display: Display::Hidden,
        unseen: Duration::ZERO,
        user_agent: None,
        trace: false,
    };
    let site = apple.site();
    std::thread::spawn(move || {
        while apple.requests("www.", "/").is_empty() {
            std::thread::sleep(Duration::from_millis(15));
        }
        std::fs::write(dir.join("loaded"), "").unwrap();
    });
    let _ = run(&site, &options);
}

/// The daemon ends a window by killing it (a SignOut): the browser ends with it, since only the
/// window held its pipes, and the profile it could not remove is removed by the next window.
///
/// That window's process is one of its own, so it is also the one given an owner's flags, in every file and
/// variable a launcher of the family reads: the browser's own launcher, which runs here, passes none of them on.
#[test]
fn a_killed_window_takes_its_browser_with_it() {
    let Some(bench) = Bench::new() else { return };
    const OWNER_S: &str = "--icloud-session-test-owner-s-flag";
    let config = bench.dir.path().join("owner-s-config");
    std::fs::create_dir(&config).unwrap();
    for file in [
        "chromium-flags.conf",
        "chrome-flags.conf",
        "brave-flags.conf",
        "brave-origin-flags.conf",
        "microsoft-edge-stable-flags.conf",
    ] {
        std::fs::write(config.join(file), format!("{OWNER_S}\n")).unwrap();
    }
    let mut window = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "window_to_be_killed", "--ignored", "--nocapture"])
        .env("SIGNIN_TEST_DIR", bench.dir.path())
        .env("SIGNIN_TEST_RUNTIME", bench.runtime.path())
        .env("XDG_CONFIG_HOME", &config)
        .envs(
            [
                "CHROMIUM_USER_FLAGS",
                "CHROME_USER_FLAGS",
                "EDGE_USER_FLAGS",
                "FLAG_LIST",
                "CONF_LIST",
            ]
            .map(|name| (name, OWNER_S)),
        )
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let wait = |what: &str, done: &dyn Fn() -> bool| {
        let end = Instant::now() + Duration::from_secs(60);
        while !done() {
            assert!(Instant::now() < end, "{what}");
            std::thread::sleep(Duration::from_millis(15));
        }
    };
    wait("the window never loaded its page", &|| {
        bench.dir.path().join("loaded").exists()
    });
    let browser: u32 = bench.recorded("pid").trim().parse().unwrap();
    assert!(Path::new(&format!("/proc/{browser}")).exists());
    let command = std::fs::read(format!("/proc/{browser}/cmdline")).unwrap_or_default();
    window.kill().unwrap();
    window.wait().unwrap();
    // The browser's command, as it shows it (one line, its switches written its own way), has the window's
    // arguments and not the owner's.
    let command = String::from_utf8_lossy(&command);
    assert!(command.contains("--remote-debugging-pipe"), "{command}");
    assert!(!command.contains(OWNER_S), "{command}");
    assert!(!bench.recorded("args").contains(OWNER_S));
    wait("the browser outlived its window", &|| {
        !Path::new(&format!("/proc/{browser}")).exists()
    });

    assert_eq!(
        std::fs::read_dir(bench.runtime.path()).unwrap().count(),
        1,
        "the killed window's profile"
    );
    // The next window sweeps it.
    let script = Script {
        person: true,
        ..Script::default()
    };
    let apple = stand_in(script, bench.runtime.path(), None);
    signed_in(run(&apple.site(), &bench.options(false, vec![], None)));
    bench.assert_no_profile_left();
}
