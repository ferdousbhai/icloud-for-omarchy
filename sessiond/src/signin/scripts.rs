//! The scripts the sign-in window runs in Apple's pages. Those that touch the
//! page's form run in a world of their own ([`WORLD`]): they see the page's
//! document, and the page's own scripts see nothing of them, the password
//! included. They report with [`HANDLER`], a function only that world has.

use serde_json::Value;

use super::Site;
use crate::files::{DEFAULT_CLIENT_BUILD_NUMBER, DEFAULT_CLIENT_MASTERING_NUMBER};

/// The world the form scripts run in, apart from the page's own.
pub const WORLD: &str = "icloudSession";
/// The function the scripts report to (a DevTools binding).
pub const HANDLER: &str = "icloudSessionTrace";
/// What [`AUTOFILL_JS`] reports when Apple refuses the password.
pub const PASSWORD_REJECTED_MESSAGE: &str = "autofill: password rejected";

/// Shared JS helper that ticks Apple's "Keep me signed in" checkbox once per
/// tick (skipping `remember` in the label scan so it cannot be double-clicked).
const KEEP_SIGNED_IN_HELPER_JS: &str = r#"  const keepSignedIn = () => {
    const remember = document.getElementById("remember-me");
    if (remember && remember.type === "checkbox" && !remember.checked) remember.click();
    for (const label of document.querySelectorAll("label")) {
      if (!/keep me signed in|stay signed in|保持登录/i.test(label.textContent || "")) continue;
      const box = label.control || label.querySelector("input[type=checkbox]") ||
        (label.htmlFor && document.getElementById(label.htmlFor));
      if (box && box !== remember && box.type === "checkbox" && !box.checked) box.click();
    }
  };"#;

/// Ticks "Keep me signed in" in Apple's sign-in frame (so the session lasts
/// ~30 days and a later sign-in can skip 2FA) and hides "Sign in with iPhone"
/// (`#swp`, which never offers "Keep me signed in" and only issues a session-only
/// cookie that expires in hours). Best effort.
const KEEP_SIGNED_IN_JS: &str = r#"
(() => {
  if (location.hostname !== __FORM_HOST__) return;
  const style = () => {
    if (document.getElementById('icloud-session-hide-swp')) return;
    const parent = document.head || document.documentElement;
    if (!parent) return;
    const el = document.createElement('style');
    el.id = 'icloud-session-hide-swp';
    el.textContent = '#swp, [class*="button-wrapper--passkey"] { display: none !important; }';
    parent.appendChild(el);
  };
  const hide = (el) => {
    const target = el.closest('[class*="button-wrapper--passkey"]') || el;
    target.style.setProperty('display', 'none', 'important');
  };
__KEEP_SIGNED_IN__
  const tick = () => {
    style();
    for (const el of document.querySelectorAll('#swp, [class*="button-wrapper--passkey"]')) hide(el);
    for (const btn of document.querySelectorAll('button, [role=button]')) {
      if (/sign in with iphone/i.test(btn.textContent || '')) hide(btn);
    }
    keepSignedIn();
  };
  tick();
  document.addEventListener('DOMContentLoaded', tick, { once: true });
  setInterval(tick, 200);
})();
"#;

/// `ICLOUD_SESSION_SIGNIN_TRACE=1`: reports each frame's form (field ids,
/// types and names, button ids and labels; never values) and the page's
/// own requests (method, host and path; no query), to see Apple's sign-in
/// without screen access. Runs in the page's own world, where its `fetch`
/// is.
const TRACE_JS: &str = r##"
(() => {
  const post = (m) => { try { icloudSessionTrace(location.host + location.pathname + ": " + m); } catch (_) {} };
  const where = (u) => { try { const x = new URL(u, location.href); return x.host + x.pathname; } catch (_) { return "?"; } };
  const f = window.fetch;
  if (f) window.fetch = async (...a) => {
    const url = typeof a[0] === "string" ? a[0] : (a[0] && a[0].url) || "";
    const r = await f(...a);
    post("fetch " + ((a[1] && a[1].method) || "GET") + " " + where(url) + " -> " + r.status);
    return r;
  };
  const open = XMLHttpRequest.prototype.open;
  XMLHttpRequest.prototype.open = function (m, u, ...rest) {
    this.addEventListener("loadend", () => post("xhr " + m + " " + where(u) + " -> " + this.status));
    return open.call(this, m, u, ...rest);
  };
  let last = "";
  setInterval(() => {
    const shown = (e) => e.offsetParent !== null;
    const inputs = [...document.querySelectorAll("input")].filter(shown)
      .map((e) => `${e.id || "-"}/${e.type}/${e.name || "-"}/${e.autocomplete || "-"}`);
    const buttons = [...document.querySelectorAll("button, [role=button]")].filter(shown)
      .map((e) => `${e.id || "-"}:${(e.textContent || "").trim().slice(0, 24)}`);
    const alerts = [...document.querySelectorAll("[role=alert], [aria-live], .form-message, .error, .si-error-message, h1, h2")]
      .filter(shown).map((e) => (e.textContent || "").trim().replace(/\s+/g, " ").slice(0, 80)).filter(Boolean);
    const filled = [...document.querySelectorAll("input")].filter(shown).map((e) => `${e.id || e.type}=${e.value ? "set" : "empty"}`);
    const now = `inputs [${inputs.join(" ")}] buttons [${buttons.join(" | ")}] text [${alerts.join(" / ")}] values [${filled.join(" ")}]`;
    if (now !== last && (inputs.length || buttons.length)) { last = now; post(now); }
  }, 1000);
})();
"##;

/// Fills Apple's sign-in form, as a password manager would: the Apple ID
/// if asked, then the password, submitting each; at most twice, so a
/// refused password can't be retried into a lockout. `__ID__` and `__PW__`
/// are replaced with JSON strings. Reports steps (never values).
const AUTOFILL_JS: &str = r##"
(() => {
  if (location.hostname !== __FORM_HOST__) return;
  const ID = __ID__, PW = __PW__;
  const post = (m) => { try { icloudSessionTrace("autofill: " + m); } catch (_) {} };
  const shown = (e) => e && e.offsetParent !== null && !e.disabled;
  const set = (el, v) => {
    el.focus();
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value").set.call(el, v);
    el.dispatchEvent(new Event("input", { bubbles: true }));
    el.dispatchEvent(new Event("change", { bubbles: true }));
  };
__KEEP_SIGNED_IN__
  const submit = (el) => {
    keepSignedIn();
    for (const sel of ["#sign-in", "#continue", "button[type=submit]"]) {
      const b = document.querySelector(sel);
      if (shown(b)) { b.click(); return sel; }
    }
    const k = { key: "Enter", code: "Enter", keyCode: 13, which: 13, bubbles: true };
    el.dispatchEvent(new KeyboardEvent("keydown", k));
    el.dispatchEvent(new KeyboardEvent("keyup", k));
    return "Enter";
  };
  let accountTries = 0, passwordTries = 0, signInClicks = 0, lastClick = 0;
  setInterval(() => {
    const account = document.querySelector("#account_name_text_field, input[autocomplete=username], input[type=email]");
    const password = document.querySelector("#password_text_field, input[type=password]");
    const said = [...document.querySelectorAll("[role=alert], [aria-live], .form-message, .si-error-message")]
      .map((e) => e.textContent || "").join(" ");
    if (passwordTries > 0 && /incorrect|not correct|wrong|locked/i.test(said)) {
      post("password rejected");
      return;
    }
    if (shown(password) && !password.value && passwordTries < 2) {
      passwordTries++;
      lastClick = Date.now();
      if (shown(account) && !account.value) set(account, ID);
      set(password, PW);
      post("password filled, submitted with " + submit(password));
    } else if (shown(password) && password.value && signInClicks < 2 && Date.now() - lastClick > 3000) {
      // The password step kept the value filled before "Continue": press
      // its "Sign In" (the Continue click above already counted once).
      const button = document.querySelector("#sign-in");
      if (shown(button) && /sign in/i.test(button.textContent || "")) {
        keepSignedIn();
        signInClicks++;
        lastClick = Date.now();
        button.click();
        post("pressed Sign In");
      }
    } else if (shown(account) && !account.value && !shown(password) && accountTries < 2) {
      accountTries++;
      set(account, ID);
      post("Apple ID filled, submitted with " + submit(account));
    }
  }, 700);
})();
"##;

/// With `--autofill`, on the landing page: clicks its "Sign In", which is
/// what loads Apple's sign-in frame. At most twice.
const OPEN_SIGN_IN_JS: &str = r##"
(() => {
  if ((location.hostname !== __TOP_HOST__ && location.hostname !== "www.icloud.com.cn") || window.top !== window) return;
  const post = (m) => { try { icloudSessionTrace("autofill: " + m); } catch (_) {} };
  let clicks = 0;
  const timer = setInterval(() => {
    if (clicks >= 2 || [...document.querySelectorAll("iframe")].some((f) => (f.src || "").includes(__FORM_HOST__))) { clearInterval(timer); return; }
    const button = [...document.querySelectorAll("button, [role=button]")]
      .find((b) => b.offsetParent !== null && /^(?:sign in|登录)$/i.test((b.textContent || "").trim()));
    if (button) { clicks++; button.click(); post("clicked Sign In"); }
  }, 1000);
})();
"##;

fn js_string(text: &str) -> String {
    Value::String(text.to_owned()).to_string()
}

fn for_site(script: &str, site: &Site) -> String {
    script
        .replace("__KEEP_SIGNED_IN__", KEEP_SIGNED_IN_HELPER_JS)
        .replace("__FORM_HOST__", &js_string(&site.form_host))
        .replace("__TOP_HOST__", &js_string(&site.top_host))
}

/// The scripts every document of the window starts with, in [`WORLD`]: each
/// acts only on the host it is for. With `credentials`, the ones that sign
/// in by themselves.
pub fn form_scripts(site: &Site, credentials: Option<&(String, String)>) -> Vec<String> {
    let mut scripts = vec![for_site(KEEP_SIGNED_IN_JS, site)];
    if let Some((id, pw)) = credentials {
        // The hosts first, then both in one go: an Apple ID or a password may hold a placeholder's text.
        let both = format!("{}, PW = {}", js_string(id), js_string(pw));
        scripts.push(for_site(AUTOFILL_JS, site).replace("__ID__, PW = __PW__", &both));
        scripts.push(for_site(OPEN_SIGN_IN_JS, site));
    }
    scripts
}

/// The script of `ICLOUD_SESSION_SIGNIN_TRACE`, for the page's own world.
pub fn trace_script() -> &'static str {
    TRACE_JS
}

/// The client params this window identifies as, to Apple and then to the daemon.
pub fn client_params(client_id: &str) -> Value {
    serde_json::json!({
        "clientId": client_id,
        "clientBuildNumber": DEFAULT_CLIENT_BUILD_NUMBER,
        "clientMasteringNumber": DEFAULT_CLIENT_MASTERING_NUMBER,
    })
}

/// [`client_params`] as a URL query.
fn client_query(client_id: &str) -> String {
    url::form_urlencoded::Serializer::new(String::new())
        .append_pair("clientBuildNumber", DEFAULT_CLIENT_BUILD_NUMBER)
        .append_pair("clientMasteringNumber", DEFAULT_CLIENT_MASTERING_NUMBER)
        .append_pair("clientId", client_id)
        .finish()
}

/// A /validate call made from the page itself, so it carries the browser's
/// own cookies (and rotates the token in the jar, as the page's heartbeat
/// does). The body of an async function that answers
/// `{"status": n, "body": "..."}` as a JSON string.
pub fn validate_js(site: &Site, client_id: &str) -> String {
    let q = client_query(client_id);
    let url = js_string(&format!("{}?{q}", site.validate));
    let cn_url = js_string(&format!("https://setup.icloud.com.cn/setup/ws/1/validate?{q}"));
    format!(
        r#"const h = typeof location !== "undefined" ? (location.hostname || "").toLowerCase() : "";
const targetUrl = (h === "icloud.com.cn" || h.endsWith(".icloud.com.cn")) ? {cn_url} : {url};
const r = await fetch(targetUrl, {{method: "POST", credentials: "include",
  headers: {{"Content-Type": "text/plain;charset=UTF-8"}}, body: ""}});
return JSON.stringify({{status: r.status, body: r.ok ? await r.text() : ""}});"#
    )
}

/// Like [`validate_js`], then Find My's own first call (initClient) with the
/// same cookies: 450 until the password has been entered for Find My.
/// Answers the validate body only once Find My answers 2xx.
pub fn find_js(site: &Site, client_id: &str) -> String {
    let query = js_string(&client_query(client_id));
    let validate = js_string(&site.validate);
    let cn_validate = js_string("https://setup.icloud.com.cn/setup/ws/1/validate");
    format!(
        r#"const q = {query};
const h = typeof location !== "undefined" ? (location.hostname || "").toLowerCase() : "";
const validateBase = (h === "icloud.com.cn" || h.endsWith(".icloud.com.cn")) ? {cn_validate} : {validate};
const post = (url, body) => fetch(url, {{method: "POST", credentials: "include",
  headers: {{"Content-Type": "text/plain;charset=UTF-8"}}, body}});
// Validate once per page (each /validate rotates the session token; many in
// a row alongside another copy of the session get it ended), then only ask
// Find My, which rotates nothing.
let text = globalThis.__icloudSessionAccount;
let account;
if (!text) {{
  const v = await post(validateBase + "?" + q, "");
  if (!v.ok) return JSON.stringify({{status: v.status, body: ""}});
  text = await v.text();
  try {{ account = JSON.parse(text); }} catch (_) {{ return JSON.stringify({{status: 0, body: ""}}); }}
  const pending = account && (account.hsaChallengeRequired === true || (account.dsInfo && account.dsInfo.hsaChallengeRequired === true));
  const findme = account && account.webservices && account.webservices.findme && account.webservices.findme.url;
  if (!findme || !account.dsInfo || pending) return JSON.stringify({{status: pending ? v.status : 0, body: pending ? text : ""}});
  globalThis.__icloudSessionAccount = text;
}} else {{
  account = JSON.parse(text);
}}
const findme = account.webservices.findme.url;
const f = await post(findme + "/fmipservice/client/web/initClient?" + q + "&dsid=" + account.dsInfo.dsid,
  JSON.stringify({{clientContext: {{appName: "iCloud Find (Web)", appVersion: "2.0", apiVersion: "3.0",
    deviceListVersion: 1, fmly: true, timezone: "UTC", inactiveTime: 0}}}}));
return JSON.stringify({{status: f.status, body: f.ok ? text : ""}});"#
    )
}

/// `body` (of [`validate_js`] or [`find_js`]) as an expression the page
/// evaluates. With `rest`, a page nobody can see (minimised, on another
/// workspace) asks Apple nothing and answers status 0, "not asked".
pub fn check_expression(body: &str, rest: bool) -> String {
    let rest = if rest {
        r#"if (document.visibilityState === "hidden") return JSON.stringify({status: 0, body: ""});"#
    } else {
        ""
    };
    format!("(async () => {{ {rest}\n{body}\n}})()")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn validate_call_carries_the_params() {
        let js = validate_js(&Site::apple(), "abc");
        assert!(js.contains(r#""https://setup.icloud.com/setup/ws/1/validate?clientBuildNumber=2624Build27&clientMasteringNumber=2624Build27&clientId=abc""#));
        assert!(js.contains(r#"credentials: "include""#));
        assert_eq!(client_params("abc")["clientId"], "abc");
    }

    #[test]
    fn find_call_validates_once_then_asks_find_my() {
        let js = find_js(&Site::apple(), "abc");
        assert!(js.contains(r#""clientBuildNumber=2624Build27&clientMasteringNumber=2624Build27&clientId=abc""#));
        assert!(js.contains(r#""https://setup.icloud.com/setup/ws/1/validate""#));
        assert!(js.contains("/fmipservice/client/web/initClient?"));
        assert!(js.contains(r#"credentials: "include""#));
        assert!(js.contains("globalThis.__icloudSessionAccount"));
        // A client id cannot break out of its string.
        let js = find_js(&Site::apple(), r#"a"; alert(1); ""#);
        assert!(js.contains(
            r#""clientBuildNumber=2624Build27&clientMasteringNumber=2624Build27&clientId=a%22%3B+alert%281%29%3B+%22""#
        ));
    }

    #[test]
    fn the_form_scripts_act_on_apple_s_hosts_only_and_hold_the_credentials_as_strings() {
        let site = Site::apple();
        let plain = form_scripts(&site, None);
        assert_eq!(plain.len(), 1, "nothing signs in by itself without credentials");
        assert!(plain[0].contains(r#"location.hostname !== "idmsa.apple.com""#));
        let credentials = (
            "me__PW__@example.com".to_owned(),
            r#"p"w\ __FORM_HOST____ID__"#.to_owned(),
        );
        let filled = form_scripts(&site, Some(&credentials));
        assert_eq!(filled.len(), 3);
        assert!(filled[1].contains(r#"location.hostname !== "idmsa.apple.com""#));
        // A password cannot break out of its string, and is not rewritten.
        assert!(filled[1].contains(r#"const ID = "me__PW__@example.com", PW = "p\"w\\ __FORM_HOST____ID__";"#));
        assert!(filled[2].contains(r#"(location.hostname !== "www.icloud.com" && location.hostname !== "www.icloud.com.cn") || window.top !== window"#));
        for script in [&plain[0], &filled[0], &filled[2]] {
            assert!(!script.contains("__"), "a placeholder is left");
            assert!(!script.contains("webkit"), "no WebKit message handler is left");
        }
    }

    #[test]
    fn a_resting_check_asks_nothing_of_a_hidden_page() {
        let body = validate_js(&Site::apple(), "abc");
        assert!(check_expression(&body, true).contains(r#"document.visibilityState === "hidden""#));
        assert!(!check_expression(&body, false).contains("visibilityState"));
        assert!(check_expression(&body, false).starts_with("(async () => {"));
    }

    /// Runs `find_js` three times in node against a fake `fetch`, if node
    /// is installed: one /validate in all, Find My asked every time, and
    /// the validate body handed back only once Find My answers 2xx.
    #[test]
    fn find_call_behaves_in_a_js_engine() {
        if std::process::Command::new("node").arg("--version").output().is_err() {
            eprintln!("node not found: skipping");
            return;
        }
        let body = find_js(&Site::apple(), "abc");
        let script = format!(
            r#"const calls = [];
let hsaPending = true;
let findStatus = 450;
globalThis.fetch = async (url, opts) => {{
  calls.push(url);
  if (url.startsWith("https://setup.icloud.com/")) {{
    return {{ok: true, status: 200, text: async () => JSON.stringify({{dsInfo: {{dsid: "42"}},
      hsaChallengeRequired: hsaPending,
      webservices: {{findme: {{url: "https://p1-fmipweb.icloud.com:443"}}}}}})}};
  }}
  return {{ok: findStatus < 300, status: findStatus, text: async () => ""}};
}};
const run = async () => {{ {body} }};
(async () => {{
  const pre = JSON.parse(await run());
  hsaPending = false;
  const a = JSON.parse(await run());
  const b = JSON.parse(await run());
  findStatus = 200;
  const c = JSON.parse(await run());
  console.log(JSON.stringify({{pre, a, b, c, calls}}));
}})();"#
        );
        let out = std::process::Command::new("node")
            .args(["-e", &script])
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(v["pre"]["status"], 200);
        assert!(
            v["pre"]["body"]
                .as_str()
                .unwrap()
                .contains("\"hsaChallengeRequired\":true")
        );
        assert_eq!(v["a"], json!({"status": 450, "body": ""}));
        assert_eq!(v["b"], json!({"status": 450, "body": ""}));
        assert_eq!(v["c"]["status"], 200);
        assert_eq!(
            serde_json::from_str::<Value>(v["c"]["body"].as_str().unwrap()).unwrap()["dsInfo"]["dsid"],
            "42"
        );
        let calls: Vec<&str> = v["calls"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c.as_str().unwrap())
            .collect();
        // One /validate while 2FA was pending (not cached), then one full /validate (cached).
        assert_eq!(calls.iter().filter(|c| c.contains("/validate")).count(), 2, "{calls:?}");
        assert_eq!(calls.iter().filter(|c| c.contains("/initClient")).count(), 3);
        assert!(calls[2].starts_with("https://p1-fmipweb.icloud.com:443/fmipservice/client/web/initClient?"));
        assert!(calls[2].ends_with("&dsid=42"));
    }
}
