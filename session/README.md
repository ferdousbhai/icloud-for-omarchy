# The shared sign-in: `icloud auth`

One iCloud web sign-in for every app on the machine. A small D-Bus user
service owns the Apple account; every iCloud app in this suite uses it
instead of signing in itself.

| crate | binary | role |
|---|---|---|
| `icloud-session` (`session/`) | – | client library the apps link |
| `icloud-sessiond` (`sessiond/`) | – | the daemon, the sign-in window and the `auth` commands, as a library |
| `icloud` (`cli/`) | `icloud-sessiond` | D-Bus user service, the only owner of the session |
| | `icloud-session-signin` | the sign-in window the daemon runs: Apple's page in the Chromium-family browser the system has |
| | `icloud` | the command line: `icloud auth` is the sign-in's, for people, scripts and debugging |

All three binaries are in the icloud package, which replaces the icloud-session package of earlier releases.

Requirements: an Apple ID with Advanced Data Protection off and "Access
iCloud Data on the Web" on. Runtime: a Chromium-family browser (the sign-in
window: Chromium, Chrome, Brave, Brave Origin or Edge, see
[The sign-in window](#the-sign-in-window)) and a D-Bus session bus. It needs
no systemd unit, Python, Node, GUI toolkit, or linked web engine.

## Design

`icloud-sessiond` is D-Bus activated
(`/usr/share/dbus-1/services/io.github.ferdousbhai.ICloudSession.service`)
and exits after 5 minutes with no connected clients and no sign-in in
progress. It is the only process that holds the cookie jar, calls
`setup.icloud.com/setup/ws/1/validate`, and writes session state. With one
owner there is no validate cache file, no truncated-read retries and no
status polling; its one lock and its markers are for a daemon killed, or
winding down, in the middle of a change (see [Files](#files)).

- Sign-in: `SignIn()` runs `icloud-session-signin`, a window showing
  `https://www.icloud.com/`: Apple's own page, so every 2FA flavour and
  "Trust this browser" work. The window hides Apple's "Sign in with iPhone"
  passkey option (which never offers "Keep me signed in" and only yields a
  few-hour session cookie) and ticks "Keep me signed in" automatically. The
  window is the system's browser, started for this alone (see [The sign-in
  window](#the-sign-in-window)): a private window, so the session is in memory
  only; the device trust any window leaves (icloud.com's
  `X-APPLE-WEBAUTH-HSA-TRUST`, the sign-in frame's `DES…` cookies) is kept in
  the keyring and handed to the next sign-in window on its stdin (`--cookies`)
  without the old session token (so signing in again while signed in gets a
  fresh 30-day session, usually without 2FA; Find My windows also get the
  account's jar so `www.icloud.com/find` opens already signed in). Once the
  jar holds a session token, the window makes its own `/validate` call from
  the page (the default build numbers and a clientId it generates); when that
  answers with `dsInfo` and no pending `hsaChallengeRequired` (icloud-md's
  rule), the window prints the icloud.com cookies (with expiry) and those
  client params as JSON and exits. The daemon validates the capture and stores
  it. `ICLOUD_SESSION_SIGNIN_TRACE=1` logs the page's form fields (never
  values) and requests to stderr.
- Find My: Apple's `findme` service answers HTTP 450 (pyicloud's
  `FIND_MY_REAUTH_REQUIRED`, empty body) to a normal signed-in session:
  icloud.com asks for the password again on `www.icloud.com/find` first.
  `AuthorizeFindMy()` runs `icloud-session-signin --find`, which loads that
  page, validates once in-page, then asks Find My's `initClient` every 5 s;
  once it answers 2xx the window prints the jar like a sign-in, plus the
  `dsid` its `/validate` named. With a stored password the daemon runs it
  hidden as `--find --autofill` instead (see [Automatic Find My
  re-authorization](#automatic-find-my-re-authorization)). That
  password step is a one-factor sign-in (pyicloud's
  `canLaunchWithOneFactor`): good for Find My, refused by `/validate`. So
  the daemon never validates it and leaves the main jar alone: it keeps
  it as a separate Find My jar beside the main one in the keyring
  (`find_my`: cookies, session-only ones such as `X-APPLE-WEBAUTH-FMIP`
  included, and client params), after checking the dsid the window
  reports (or the jar's X-APPLE-WEBAUTH-USER names), if any, is the
  account's. How long Apple honours it is unknown. Clients get it from
  `FindMySession()` for the `findme` host only. `FindMyAuthorized` is true
  while that jar exists and holds `X-APPLE-WEBAUTH-FMIP`; a client's 450
  (`ReportFindMyAuthRequired()`), a sign-out or another account forgets it.
- Heartbeat: the time of the last successful `/validate` is kept in
  `account.json` (`validated_at`), so it outlives the daemon's idle exit.
  `/validate` runs on start and whenever a client called within the last
  15 minutes (the browser's own heartbeat is 14), each time only if the
  last one is older than 10 minutes. `Session()` never waits for a jar
  validated within the last 6 hours: it answers at once, and if the jar is
  older than 10 minutes, revalidates behind the caller (one refresh at a
  time; concurrent callers never wait for it). A refresh that finds the
  sign-in ended signs out and announces it like any other (`SignedIn`
  false in `PropertiesChanged`); the app that got the old jar meanwhile
  gets a 421/401, which `ReportSignInRequired()` confirms. Only a jar
  older than 6 hours is validated before `Session()` answers. Rotated
  cookies merge by name. If Apple cannot be reached (10 s to connect, 20 s
  in all; a name that does not resolve or a refused connect fails at
  once and is logged as offline), callers get the session as it is, and
  `/validate` is not tried again for a minute; callers that queued behind
  a failed attempt share its answer. An answer that names another dsid
  than the account's counts as no answer: nothing of it is kept.
- Expiry is the captured X-APPLE-WEBAUTH-TOKEN cookie's own expiry,
  updated when Apple rotates it. Within 3 days of `expires_at` (configurable
  in tests with `ICLOUD_SESSIOND_RENEW_SECS`), `icloud-sessiond` either
  silently renews the session in the background (when the Apple ID password is
  stored in the keyring; see [Automatic renewal and Find My
  re-authorization](#automatic-find-my-re-authorization)) or sends desktop
  notifications through `omarchy-notification-send` (3 days before expiry,
  within 1 day of expiry, and on unexpected sign-out — never on `SignOut()`).
  Clicking a notification runs `icloud auth sign-in --no-wait`.
- Signing out: 421/401 on `/validate` signs out (logging the HTTP status and
  the local token's expiry delta, and deduplicating repeated offline DNS/connect
  errors until Apple answers again). When a password is stored, the daemon
  attempts one hidden renewal in the background right away (falling back to a
  desktop notification if renewal fails). A client's 421/401 on a data endpoint
  only triggers `ReportSignInRequired()`, which runs a `/validate` to confirm
  first, so one stray 401 does not sign every app out. Reports that arrive
  while a `/validate` is running share its answer.

## Library

```toml
[dependencies]
# Not on crates.io yet: pin a suite tag (or a commit with `rev`).
icloud-session = { git = "https://github.com/ferdousbhai/icloud-for-omarchy", tag = "v0.19.0" }
```

```rust
use icloud_session::{Error, Session};

let s = Session::connect()?;           // D-Bus; SignInRequired when signed out
let ws = s.webservices()?;             // from Session(); cached in-process ≤ 5 min, dropped on cookie rotation
let findme = ws.url("findme").unwrap();
let r = s.post_json(&format!("{findme}/fmipservice/client/web/refreshClient"), &body)?;
let devices: serde_json::Value = r.json()?;

match s.get(url) {
    Err(Error::SignInRequired) => { /* banner whose button calls icloud_session::sign_in() */ }
    Err(Error::FindMyAuthRequired) => { /* banner whose button calls icloud_session::authorize_find_my() */ }
    other => { /* ... */ }
}

icloud_session::sign_in()?;            // SignIn(), returns at once
icloud_session::authorize_find_my()?;  // AuthorizeFindMy(), returns at once
icloud_session::status()?;             // Status { signed_in, apple_id, full_name, dsid, expires_at, signing_in, find_my_authorized, find_my_password_stored, sign_out_reason }
for status in icloud_session::watch()? { /* on its own thread: one Status per change */ }
icloud_session::watch_forever(|status| { /* ... */ true }); // the same, reconnecting; false stops it
```

| item | what it does |
|---|---|
| `Session::connect()` | Reads the daemon's properties (D-Bus activates it) and fetches `Session()`. `SignInRequired` when signed out. |
| `s.webservices()` | The `webservices` map (`ckdatabasews`, `findme`, ...) from the daemon's last `/validate`: every service Apple listed, by Apple's own key, with its `url` (a service without one is left out; its other fields, such as `status`, are dropped). Nothing is added or renamed. |
| `s.get(url)`, `post_json(url, &value)`, `post_file(url, content_type, &path)` | Straight to Apple with the cookie header from `Session()`, `Origin`/`Referer: https://www.icloud.com`, and `clientBuildNumber`, `clientMasteringNumber`, `clientId`, `dsid` appended to the query (a parameter already in the URL is left alone). `post_file` streams the file with its `Content-Length` instead of reading it into memory. |
| `s.download(url, dest)` | Streams to a temp file beside `dest` (parent directories created), fsynced, renamed on success. Cookies attached, no client params. For files that must survive a crash (originals). |
| `s.download_cache(url, dest)` | The same without the fsync, for files that can be fetched again (thumbnails, previews): never half-written, but may be missing after a crash. |
| `s.get_bytes(url)` | The same request into memory: no temp file, no fsync. |
| `s.apple_id()`, `s.dsid()` | The account the session belongs to. If the daemon later holds another account, the session's calls return `SignInRequired`; connect again. |
| `sign_in()`, `sign_out()` | `SignIn()` / `SignOut()`; both return at once. |
| `authorize_find_my()` | `AuthorizeFindMy()`, returns at once: `signing_in` while its window is open, then `find_my_authorized`. `SignInRequired`, and no window, when signed out. No-op in mock mode. |
| `status()` | `Status { signed_in, apple_id, full_name, dsid, expires_at, signing_in, find_my_authorized, find_my_password_stored, sign_out_reason }`, one `GetAll`. `expires_at` is unix seconds or `None`; `find_my_authorized` is false from a daemon without the property. Mock mode reports it true. |
| `watch()` | Blocking iterator yielding the new `Status` after each `PropertiesChanged`, and after the daemon dies or restarts (re-read from the new instance). |
| `watch_forever(f)` | What a sign-in banner wants: calls `f` with the current `Status` on every (re)connect and after each change, until `f` returns false. When the watch ends (the daemon idle-exited or restarted) or cannot start, it reconnects after 2 s, doubling up to 60 s; an outage is reported once on stderr. Returns at once in mock mode. |
| `sign_in_required_message()` | For a command line reporting `SignInRequired` (which carries no reason): "sign in to iCloud required: {reason}" read from the daemon. |
| `Session::connect_on(&conn)`, `status_on`, `watch_on`, `sign_in_on`, `authorize_find_my_on`, `sign_out_on` | The same on a given `zbus::Connection` (tests, tools). |
| `Session::mock(base_url)` | What mock mode gives `Session::connect()`. |

Every `Set-Cookie` Apple sends a request goes back to the daemon through
`MergeCookiesFor`, and the in-process `Session()` cache is dropped so the next
request uses the merged jar. A `Session()` answer is reused for up to 5
minutes, so the call names the dsid the cookies were set for: after a
sign-out and a sign-in as someone else the daemon merges nothing and the
call returns `SignInRequired`. (A daemon from before `MergeCookiesFor` is
asked who is signed in first, then given `MergeCookies`.) The client checks
the daemon's account the same way after fetching `FindMySession()`, so the
other account's Find My jar is not sent. On 421/401 from icloud.com or a service host
(a content host's 401 is a plain `Http` error) the client calls
`ReportSignInRequired()`: if the daemon is still signed in it retries the
request once with the fresh jar (a 421/401 again is `Http`), otherwise it
returns `SignInRequired`. Requests to the `findme` web service's host
carry the Find My jar from `FindMySession()` instead (none yet:
`FindMyAuthRequired`, nothing sent), with its client params, and its
`Set-Cookie`s go to `MergeFindMyCookiesFor`. A 450 there (or 421/401) retries
once if the Find My jar changed since the request was sent (it was
authorized again meanwhile), or if `ReportFindMyAuthRequired()` answers
true (the daemon signed in again with the stored password); otherwise it
returns `FindMyAuthRequired`. One retry at most, so a 450 never loops.

Errors: `SignInRequired`, `FindMyAuthRequired`, `Http { status, body }` (any other non-2xx),
`Network`, `Offline` (the host's name did not resolve or nothing answered
the connect within 10 s: no network, so a background sync can skip its
run instead of trying every request), `BadResponse`, `KeyringUnavailable`,
`Service` (the daemon could not be reached: no bus, nothing owns or can
start its name, no reply), `Daemon { name, message }` (the daemon answered
with a D-Bus error of its own, e.g. `ERROR_PASSWORD_REJECTED` from
`SetPassword`, or a failure on its side), `Io`. The enum is
`#[non_exhaustive]`: match it with a wildcard arm.

Every call is blocking: ureq for HTTP, and for D-Bus zbus's async API
run to its end on the calling thread (`zbus::block_on`), the connection
served between calls on zbus's own helper thread; no tokio. GTK apps run calls on
`gio::spawn_blocking` or a thread pool. `Session` is cheap to clone and
safe to share between threads.

### Command-line helpers

Two modules the suite's command lines share (the `clap` feature adds
parsing):

- `cli`: the exit codes, Omarchy's 0 on success and 1 on any failure
  (`EXIT_OK`, `EXIT_ERROR`; the kind of failure is the JSON `code`, and
  `exit_status` turns any old number into 1), and `confirm` (a `[y/N]`
  question).
- `output`: the product output contract. `OutputFlags` (`--json`,
  `--styled`, `--quiet`, `--ids-only`, `--count`; combinable, resolved
  ids-only > count > quiet > json > styled > terminal ? text : JSON),
  `parse` (a usage error becomes `{"ok":false,"error":{"code":"usage",…,
  "hint":"run `<bin> --help`"}}` on stderr, exit 1), `Response` (data, summary,
  text, ids, count, meta, exit 1 for partial failures; `print`
  returns the exit code), `CliError` (code, message, hint, exit 1; always
  on stderr: machine modes print the error object on one line, text mode
  `error:`/`hint:` lines, so stdout only ever holds a result), and
  `interactive(mode)` (prompt only in text mode with stdin and stdout a
  terminal). The envelope and the error object always start with `ok`
  (`--quiet` prints the bare `data`). `Mode` is `#[non_exhaustive]`.
  The shared wording, so one situation reads the same in every tool:
  `SIGN_IN_HINT`, `FIND_MY_AUTH_HINT`, `SESSION_SERVICE_HINT`,
  `NETWORK_HINT`, `KEYRING_HINT`, `SERVICE_TROUBLE_HINT`,
  `sign_in_message(reason)`, `sign_in_required()`; and the shared mapping
  of this crate's `Error` (`session_failure(&e)`) and of an HTTP status
  (`http_failure(status, message)`: 401/421 that persists →
  `session_rejected` with `SIGN_IN_HINT`, 5xx → `http` with
  `SERVICE_TROUBLE_HINT`, other → `http`, all exiting 1).
  Every service-unavailable error carries a hint.

## D-Bus interface

Session bus, bus name and interface `io.github.ferdousbhai.ICloudSession`,
object `/io/github/ferdousbhai/ICloudSession`.

| member | kind | signature / notes |
|---|---|---|
| `SignedIn` | property | `b` |
| `AppleId` | property | `s`, empty when signed out |
| `FullName` | property | `s`, the account's name from `/validate`'s `dsInfo` (`fullName`, else `firstName lastName`), refreshed at sign-in and on every `/validate`; empty when signed out or unknown |
| `Dsid` | property | `s`, empty when signed out |
| `ExpiresAt` | property | `t` unix seconds, 0 = session-only or unknown |
| `SigningIn` | property | `b`, the sign-in window is open (also for `AuthorizeFindMy()`) |
| `FindMyAuthorized` | property | `b`, a Find My jar is held and has `X-APPLE-WEBAUTH-FMIP` |
| `SignOutReason` | property | `s`, why the account was last signed out, worded for an app's sign-in banner; empty while signed in and before anyone ever signed in, cleared by a sign-in, kept across restarts (`sign-out-reason`, see [Files](#files)). One of: `Signed out of iCloud` (`SignOut()`); `Apple ended the iCloud session (it expired, the password was changed, or it was signed out on another device)` (a `/validate` answered 421/401); at start, `The iCloud session was removed from the keyring`, `The iCloud session in the keyring was damaged`, `The keyring held another Apple ID's iCloud session` (see below) or `The iCloud account file could not be read` |
| `Session()` | method | `→ (s cookie_header, a{ss} client_params, a{ss} webservices)`; error `io.github.ferdousbhai.ICloudSession.Error.SignInRequired` when signed out (its message is `SignOutReason`, else "sign in to iCloud required"), `…Error.KeyringUnavailable` when the keyring holding the account's cookies cannot be read (see [Files](#files)). `webservices` is Apple's map as `/validate` gave it, key to `url`. Answers at once when the last validate is within 6 hours, revalidating in the background if it is older than 10 minutes; validates first only when it is older than 6 hours (if Apple is unreachable it answers with what it has) |
| `MergeCookies(as)` | method | raw `Set-Cookie` header values a client received, merged into the account held now; kept for clients from before `MergeCookiesFor` |
| `MergeCookiesFor(s dsid, as)` | method | the same, for the account `dsid` the client got them for: error `…Error.SignInRequired`, and nothing merged, when the daemon holds another account or none |
| `ReportSignInRequired()` | method | `→ b still_signed_in`. A client got 421/401. The daemon runs `/validate`: on 2xx it keeps the fresh jar and answers true (fetch `Session()` and retry once); on 421/401 it signs out and answers false |
| `SignIn()` | method | opens the sign-in window unless it is open; returns at once, the outcome arrives as property changes |
| `AuthorizeFindMy()` | method | opens the sign-in window on `www.icloud.com/find` (`--find`) unless a window is open; returns at once. On success the captured one-factor jar is kept, unvalidated, as the Find My jar (not if it names another dsid, or after a sign-out meanwhile); the main jar is untouched. Error `…Error.SignInRequired` when signed out: no window opens |
| `FindMySession()` | method | `→ (s cookie_header, a{ss} client_params)` of the Find My jar, for the `findme` host; with none, and a password stored, signs in to Find My first; error `io.github.ferdousbhai.ICloudSession.Error.FindMyAuthRequired` when there is still none (`SignInRequired` when signed out) |
| `MergeFindMyCookies(as)` | method | raw `Set-Cookie` header values a client received from the `findme` host |
| `MergeFindMyCookiesFor(s dsid, as)` | method | the same, for the account `dsid`, refused as `MergeCookiesFor` is |
| `ReportFindMyAuthRequired()` | method | `→ b reauthorized`. A client got HTTP 450 from Find My: the Find My jar is forgotten; with a password stored, the daemon signs in to Find My again (see below) and answers true, so the client retries once |
| `FindMyPasswordStored` | property | `b`, the keyring holds the Apple ID password for the signed-in account (false when signed out) |
| `SetPassword(s)` | method | signs in to Find My once with the password (the autofill window, below). If Apple refuses it, nothing is stored (`…Error.PasswordRejected`); otherwise it is stored in the keyring, and a sign-in that failed for another reason is reported as `…Error.Failed` ("stored the password, but the Find My sign-in with it failed: …"). Also `…Error.Failed` (keyring), `…Error.SignInRequired` |
| `ForgetPassword()` | method | removes the stored password(s) from the keyring; the session's item stays |
| `SignOut()` | method | forgets the account (and its Find My jar) and the device trust. With nobody signed in it still removes any session item the keyring holds (see [Files](#files)). `…Error.KeyringUnavailable`: signed out, but the keyring would not remove the session's item; the next start removes it |

Property changes are announced with the standard
`org.freedesktop.DBus.Properties.PropertiesChanged` signal, one signal per
state change carrying every property that changed, so apps watch one
signal for their sign-in banner. A newly started daemon announces every
property once.

```console
$ busctl --user introspect io.github.ferdousbhai.ICloudSession /io/github/ferdousbhai/ICloudSession
$ gdbus call --session -d io.github.ferdousbhai.ICloudSession -o /io/github/ferdousbhai/ICloudSession \
    -m io.github.ferdousbhai.ICloudSession.SignIn
```

## Command line

Text on a terminal, the shared JSON envelope `{"ok":true,"data","summary"}`
when piped (`--json`/`--styled`/`--quiet`/`--ids-only`/`--count` choose;
`--quiet` prints only `data`, e.g. the bare status object).

```console
$ icloud auth status
Signed in as you@example.com (Your Name)
Session expires 2026-10-26T07:33:20Z
Find My: not authorized (icloud auth sign-in --find-my)
Password: not stored
$ icloud auth status --quiet
{
  "signed_in": true,
  "apple_id": "you@example.com",
  "full_name": "Your Name",
  "dsid": "1234567890",
  "expires_at": 1793000000,
  "signing_in": false,
  "find_my_authorized": false,
  "find_my_password_stored": false,
  "sign_out_reason": null
}
$ icloud auth sign-in     # opens the window, waits for it to close, prints status
$ icloud auth sign-in --no-wait   # opens it and prints status at once
$ icloud auth sign-in --find-my   # the same on Find My's password page (also --no-wait)
$ icloud auth password add        # store the Apple ID password (see below)
$ icloud auth password delete
$ icloud auth validate --json     # {"ok":true,"data":{"dsid","apple_id","webservices":{…}},"summary":…}
$ icloud auth validate --ids-only # the webservice keys, one per line
$ icloud auth sign-out
$ icloud skill show|install|remove   # the agent skill
$ icloud auth <verb> --help
```

A failure is `{"ok":false,"error":{"code","message","hint"?}}` on stderr in
a machine mode, `error: …` / `hint: …` on stderr in text mode. A sign-in or
Find My authorization whose window closes without completing prints only
that error (`sign_in_not_completed` / `find_my_auth_not_completed`).
It exits 0 on success and 1 on any failure, as every `icloud` command does ([docs/CLI.md](../docs/CLI.md));
the codes: `error` (a failure the daemon reported), `io`, `http`; `usage`; not signed in or credentials rejected
(`sign_in_required`, `sign_in_not_completed`, `find_my_auth_required`, `find_my_auth_not_completed`,
`password_rejected`, `session_rejected`); a service unavailable (`session_service`: the daemon unreachable;
`keyring_unavailable`, `network`, `offline`, `bad_response`, HTTP 5xx).

## Files

| path | written by | contents |
|---|---|---|
| `$XDG_STATE_HOME/icloud-session/account.json` (0600) | daemon | What is not a secret: `apple_id`, `full_name`, `dsid`, `client_params` (clientId, clientBuildNumber, clientMasteringNumber), `webservices`, `validated_at`, `captured_at`, and `jars`, an id new each time the jars are stored in the keyring (so another daemon sees them change). One that cannot be read is moved to `account.json.bad` and the daemon starts signed out. |
| Secret Service (keyring), default collection | daemon | The cookie jars: one item labelled `iCloud session (icloud-session): <apple id>`, attributes `application=icloud-session`, `kind=session`, its secret JSON `{dsid, cookies, find_my}`: the main jar (name, value, domain, path, expires; session-only cookies too) and, once authorized, the Find My jar (`cookies`, `client_params`, `captured_at`). Written only when a jar changes. |
| `$XDG_STATE_HOME/icloud-session/session-removal-pending` (0600, empty) | daemon | Present while a sign-out still owes the keyring's session item a removal (the keyring was unavailable); the next start removes the item and the device trust, then this file; so does a sign-out, or a sign-in before its window opens, with the keyring available again. While it is present no window is given the stored trust, and it goes only once both the session item and the trust have been removed or replaced. |
| `$XDG_STATE_HOME/icloud-session/session-change-pending` (0600) | daemon | Present while a sign-in or sign-out is between its keyring writes and its `account.json` write: for a sign-in, the `account.json` it is writing; for a sign-out, `forget_trust` (empty when Apple ended the session). A daemon killed there leaves it, and the next start, or a sign-in before its window opens, finishes or undoes the change (see below); until then no window is given the stored trust. |
| `$XDG_STATE_HOME/icloud-session/change.lock` (0600, empty) | daemon | `flock`ed while the account is written to or removed from the keyring and `account.json`, or read from them, so a daemon starting while another (winding down, without the bus name) finishes a sign-in waits for it rather than reading half of it. A daemon that finds `account.json` changed since it last read or wrote it (checked at each change and every tick) follows it: what the other daemon stored is the account now, read from the keyring at the next tick. Never removed. |
| `$XDG_STATE_HOME/icloud-session/sign-out-reason` (0600) | daemon | `SignOutReason` as text, written at a sign-out, removed by a sign-in; absent before anyone ever signed in. |
| `$XDG_STATE_HOME/icloud-session/notified.json` (0600) | daemon | `{captured_at, stage}` of the highest expiry/sign-out desktop notification sent for the current sign-in (no secrets), so idle-exits and restarts never repeat a warning; removed on a fresh sign-in or explicit `SignOut()`. |
| Secret Service (keyring), default collection | daemon | The device trust: one item labelled `iCloud device trust (icloud-session): <apple id>`, attributes `application=icloud-session`, `kind=trust`, its secret JSON `{dsid, cookies}`: the account it is the trust of, and the cookies "Trust this browser" left (`X-APPLE-WEBAUTH-HSA-TRUST`, idmsa.apple.com's `DES…`), handed to the next sign-in window. A window's own trust replaces it; a sign-in whose window captured none keeps it only if it is the same account's (another Apple ID's goes: it would not help, and costs a 2FA prompt at most). A bare cookie list from an older daemon is the trust of the account signed in when it is read, and named when kept. Kept when Apple ends the session or a password is forgotten; removed by `SignOut()`. |
| `$XDG_DATA_HOME/icloud-session/webkit/`, `$XDG_CACHE_HOME/icloud-session/webkit/` | sign-in windows up to v0.9.4 | their WebKit profile, the web session in plaintext (`cookies.sqlite`). The window keeps none now; the daemon deletes both at start. |
| `$XDG_RUNTIME_DIR/icloud-session-signin-<pid>-<n>/` (0700) | sign-in window, while it is open | The browser's profile for this one window (`profile/`) and an empty configuration directory (`config/`). The window is a private one, so no cookie, password or page is written here: the profile holds the browser's own bookkeeping and one setting, which lets Apple's sign-in frame keep its cookies. Removed when the window ends; one a killed window left is removed by the next window (and by the end of the login session, with the rest of the runtime directory). |

`$XDG_STATE_HOME` defaults to `~/.local/state`, `$XDG_DATA_HOME` to
`~/.local/share`, `$XDG_CACHE_HOME` to `~/.cache`. Every daemon
write is atomic: temp file in the same directory, mode 0600, fsync, rename, then the directory fsynced (a removal too), so a power loss keeps the order of the writes.
One account at a time; signing in with another Apple ID replaces it.

The cookies are never written to a file. The daemon reads them from the
keyring off its start path, so a locked keyring's unlock prompt never
holds up its bus name; a `Session()` meanwhile waits for that read. An `account.json` from an older daemon
that still holds them has them moved into the keyring then, and is
rewritten without them. If that rewrite fails (a state directory that
cannot be written), later starts keep the keyring's session for the same
account rather than moving the file's old cookies over it. When the keyring cannot be read
(no Secret Service on the bus, a locked keyring whose unlock prompt was
dismissed), the daemon stays signed in as the account `account.json`
names (`SignedIn`, `AppleId`, `FullName` as before) but hands out no
jar: every method that needs the account (`Session()`, `MergeCookies()`,
`ReportSignInRequired()`, `FindMySession()`, `MergeFindMyCookies()`,
`ReportFindMyAuthRequired()`, `SetPassword()`) answers `…Error.KeyringUnavailable`
with the reason, and tries the keyring again on each call. A sign-in
whose jar cannot be stored fails.

Both items' secrets are stored base64-encoded, marked `base64:`.
GNOME Keyring's unencrypted keyring file, which Omarchy's password-less
keyring is, writes a secret as it is but reads it back unescaping
backslashes ([gnome-keyring#158](https://gitlab.gnome.org/GNOME/gnome-keyring/-/issues/158)):
the session's JSON, with its `\"`, came back empty. A password stored
unmarked by icloud-session 0.6 is read as it is.

At start, an `account.json` without its jars in the keyring signs nobody
in, and the daemon says which case it is on stderr:

- No session item (deleted in Seahorse, a sign-out elsewhere): it
  removes `account.json` and starts signed out.
- An item whose secret is empty or not a session: an error naming the
  secret's length (never its content). It moves `account.json` to
  `account.json.bad`, leaves the item as it is, so both can be looked
  at, and starts signed out. The next sign-in replaces the item.
- An item holding another account's session: it removes `account.json`
  and starts signed out.

A daemon killed in the middle of a change leaves `session-change-pending`,
and the next start (once `change.lock` is free: another daemon in the
middle of such a change finishes it first), or with a keyring that cannot
be read then, the first read of the account from it or the next sign-in
before its window opens (and a daemon that had read the account before
another's sign-in was cut off, at its next change), settles it by what
the keyring holds, so the stores hold the account before the change or the
one after, whole:

- A sign-in whose session is in the keyring is finished: `account.json`
  is written from the marker. One whose session is not is undone. A
  sign-in replacing the device trust removes the old trust before it
  stores the session, so a crash leaves none rather than one account's
  trust beside another's session.
- A sign-out (or Apple ending the session) that had removed
  `account.json` is finished: the session goes, and for a sign-out the
  device trust. One that had not is undone.

A damaged item is kept either way. Any other session item left with
nobody signed in (the last two cases above) is replaced by the next
sign-in and removed by a `SignOut()`.

No second copy of the session is kept: a copy in the same keyring does
not survive the keyring losing data, and reading it instead would hide
the failure.

## Automatic Find My re-authorization

Opt-in. Storing the Apple ID password in the keyring lets `icloud-sessiond`
both renew the main ~30-day web session automatically (starting 3 days before
`expires_at`, or immediately if `/validate` answers 421/401 after being
offline across day 30) and re-authorize Find My when it asks for the password
again (HTTP 450). By default neither runs automatically: an app shows a banner
(and the bar widget / desktop notifications warn 3 days before expiry) and the
user signs in through the window. With the password stored, the daemon handles
both itself:

```console
$ icloud auth password add                       # asks without echo (or reads stdin)
$ bw get password "Apple ID" | icloud auth password add           # from Bitwarden
$ op read "op://Private/Apple ID/password" | icloud auth password add  # from 1Password
$ icloud auth password delete                    # undo
```

When stdin is not a terminal, `icloud auth password add` reads the password from it
(one trailing newline dropped), so any password manager's CLI can pipe it
in: the password never goes through argv, env or disk. `bw` needs an
unlocked vault (`export BW_SESSION=$(bw unlock --raw)` first); `op`
unlocks through the 1Password app's CLI integration.

`icloud auth password add` checks the password with one Find My sign-in and stores it
unless Apple refuses it; if the sign-in fails for another reason (Apple
unreachable, the page changed) the password is stored anyway and the
failure reported, since it says nothing about the password. It lives in the Secret Service's default
collection (GNOME Keyring, unlocked at login) as `iCloud (icloud-session):
<apple id>` with the attributes `application=icloud-session`,
`apple-id=<apple id>`; nothing else is written to disk. `icloud auth sign-out` keeps it (it is yours);
`icloud auth password delete` removes it (and leaves the session's item alone), as does deleting the item in Seahorse
(the daemon notices at its next start).

When a client reports a 450, or asks `FindMySession()` with no Find My
jar, the daemon signs in on Apple's own page, filled in as a password
manager would (a plain-password `POST setup/ws/1/accountLogin` now
answers 421). It runs `icloud-session-signin --find --autofill` hidden
and writes the Apple ID and the password, one per line, to its stdin
(never argv, env or disk). The window loads `www.icloud.com/find`, opens
the sign-in, fills Apple's form (the Apple ID if asked, then the
password; at most twice, so a refused password cannot be retried into a
lockout), and once Find My's `initClient` answers prints the capture as
`--find` does: the one-factor jar with `X-APPLE-WEBAUTH-FMIP`, the
`dsid`, and the page's client params, which become the Find My jar's. If
Apple wants more than the password (a 2FA code, a new-browser check) and
the unseen browser has not finished after 40 s, a window opens for the user
to finish: it starts with the unseen browser's cookies and fills the form
in again (a Chromium that draws no window cannot be shown later, so Apple
may send a second code; use the one that arrives last). Like every
window, it starts from the device trust and the account's jar
(`--cookies`), and the trust it leaves replaces the stored one; the main
jar is left alone. The client then
retries its request once. Concurrent reports share one sign-in. Apple
saying the password is wrong (the window ends with the error
`password_rejected`), or Find My refusing
the session it just made, stops automatic sign-in until the stored
password changes; any other failure (the window exits non-zero) is
retried after a minute. Either way the apps fall back to the banner and
`AuthorizeFindMy()`. The password and cookie values are never logged;
`ICLOUD_SESSION_SIGNIN_TRACE=1` makes the window report the page's form
fields, buttons and requests (never values) on stderr, to see why an
autofill stalls.

Main-session renewal runs the same hidden autofill window without `--find`
(`icloud-session-signin --autofill --cookies`), starting with only the stored
device trust (so `www.icloud.com` issues a fresh 30-day session rather than
reusing the expiring token, and skips 2FA while the browser remains trusted;
if Apple asks for a 2FA code, the window shows itself after 40 s). On success
the fresh session replaces the expiring one (keeping Find My's jar intact for
the same account); if Apple refuses the password (`password_rejected`), both
automatic session renewal and automatic Find My sign-in stop until the stored
password changes, and a desktop notification is sent. `SignOut()` or a manual
`SignIn()` cancels any renewal in flight.

The trade-off: any process running as you can read keyring items while
the keyring is unlocked (as with every Secret Service secret), so a
program that can do that can read your Apple ID password. The password
alone does not pass 2FA for a new sign-in, but it is still your Apple ID
password. Skip this if that is not acceptable; the manual path stays.

## Mock mode

`ICLOUD_SESSION_MOCK=1` (any value but empty or `0`) makes the client
library use no D-Bus at all: a
signed-in fake session (dsid `mock`, Apple ID `mock@example.com`) whose
every `webservices` URL is `ICLOUD_SESSION_MOCK_URL` (default
`http://127.0.0.1:8765`). A request to any other host is sent there with its
path and query unchanged, so an app's mock server can serve fixtures for
CloudKit, Find My and download URLs alike. `sign_in` posts to the mock
server's `/mock/reauthenticate` (a fake that plays a signed-out account
signs it back in); `authorize_find_my`/`sign_out` do nothing, `watch`
never yields and `watch_forever` returns at once.

## Environment

| variable | used by | default |
|---|---|---|
| `ICLOUD_SESSION_MOCK`, `ICLOUD_SESSION_MOCK_URL` | client library | off, `http://127.0.0.1:8765` |
| `ICLOUD_SESSION_SIGNIN_BIN` | daemon | `icloud-session-signin` beside `icloud-sessiond`, else on `PATH` |
| `ICLOUD_SESSION_SIGNIN_TRACE` | sign-in window | off; `1` reports the page's form fields, buttons and requests (never values) on stderr, with the browser's own messages |
| `ICLOUD_SESSION_SIGNIN_UA` | sign-in window | the browser's own user agent; `safari` for a macOS Safari one, anything else verbatim |
| `ICLOUD_SESSION_BROWSER` | sign-in window | the first of `chromium`, `google-chrome-stable`, `brave`, `brave-origin`, `microsoft-edge-stable` on `PATH`; a command or a path names another browser of the Chromium family |
| `ICLOUD_SESSION_SETUP_URL` | daemon (tests) | `https://setup.icloud.com` |
| `ICLOUD_SESSION_TEST_SECRET_FILE` | daemon (tests only) | unset: the Secret Service. Set: a JSON file stands in for the keyring |
| `ICLOUD_SESSIOND_IDLE_SECS`, `ICLOUD_SESSIOND_VALIDATE_SECS`, `ICLOUD_SESSIOND_HANDOUT_SECS`, `ICLOUD_SESSIOND_RETRY_SECS`, `ICLOUD_SESSIOND_RENEW_SECS` | daemon (tests) | 300, 600, 21600, 60, 259200 |
| `ICLOUD_SESSIOND_CRASH_AT`, `ICLOUD_SESSIOND_PAUSE_AT` | daemon, debug builds only (tests) | unset: kill or hold the daemon at a named step (`sessiond/src/crash.rs`); release builds read neither |

## The sign-in window

`icloud-session-signin` shows Apple's page in a Chromium-family browser the
system has and watches it over the DevTools protocol
(`sessiond/src/signin/`). Up to v0.13.0 it was a WebKitGTK window of its
own; a browser of this family is part of nearly every Omarchy, WebKitGTK
was installed for this alone.

Which browser: `$ICLOUD_SESSION_BROWSER` when set, else the first of these
on `PATH`, the ones `omarchy install browser` offers of the family, Omarchy's
own first: `chromium`, `google-chrome-stable`, `brave`, `brave-origin`,
`microsoft-edge-stable`. It is not the default browser: that may be Firefox,
and any of these does. With none, the sign-in fails saying so and what to
install (`omarchy install browser chromium`); the package names them as
optional dependencies and requires none, so it never installs a browser the
owner removed.

What it is held to, since the browser has the whole web session while it
is open:

- A browser of its own: its profile is a new mode-700 directory under
  `$XDG_RUNTIME_DIR` (see [Files](#files)), never the owner's own
  profile, and its window is a private (incognito) one: the browser keeps a
  private window's cookies in memory and writes none of them. A browser
  that opens an ordinary window instead is not signed in with.
- No port: the DevTools protocol runs on a pair of pipes only the
  window's process holds (`--remote-debugging-pipe`). The owner's flags
  file is not read (`chromium-flags.conf`, `chrome-flags.conf`,
  `brave-flags.conf`, `brave-origin-flags.conf`,
  `microsoft-edge-stable-flags.conf` in `$XDG_CONFIG_HOME`; Omarchy's names
  extensions to load, and an owner's may name a debugging port, which would
  hand the session to anything on the computer that connects): each
  browser's launcher is given an empty configuration directory and none of
  the variables it takes flags from, a debugging port named before the
  window's own arguments is taken back, and a browser that listens on a TCP
  port all the same is not signed in with.
- Nothing secret in an argument, a file or the log: the cookies and the
  password reach the window on stdin and the browser on the pipe. The
  scripts that fill Apple's form run in a world of their own, which the
  page's scripts cannot read. The log names pages without their query.
- Only Apple: a page or frame that is not `https` on an Apple domain is
  not loaded; a link elsewhere that the person clicked opens in their own
  browser (`xdg-open`).
- It ends with its window: closing the window ends the sign-in. A
  window the daemon kills (a sign-out) takes the browser with it, since the
  browser ends when its pipes close.

How it differs from the WebKit window, by design:

- `navigator.webdriver` is `true` in the page: Chromium sets it for a
  browser driven over the DevTools pipe. The WebKit window left it `false`.
- With `--autofill`, the unseen browser and the window shown after 40 s are
  two browsers (see [Automatic Find My re-authorization](#automatic-find-my-re-authorization)).
- Chromium keeps no cookie for more than 400 days: a device trust with a
  later expiry comes back from a window with that one.
- The window is the browser's app window, as Omarchy's web apps are: no title
  bar of ours, no Ctrl+W/Ctrl+Q list, the browser's own keys. Its app id
  (Hyprland's `class`) is the browser's, not `icloud-session`.

What differs between the browsers, as far as is known: Chrome's launcher
makes an empty `mimeapps.list` in `$XDG_DATA_HOME` when there is none (as it
does whenever Chrome starts; nothing of the session is in it). Edge calls a
private window InPrivate, so the window is asked for under both names.

### Not yet tried: a real Apple sign-in

**No real Apple sign-in has gone through the browser's window yet. It is the
owner's to try before a release.** The tests drive the real browser, which
draws no window, against a stand-in for Apple on loopback
(`sessiond/tests/signin.rs`; they were written against Chromium and pass with
Google Chrome, and have never run with Brave, Brave Origin or Edge, whose
launchers were read but not run: with one of those, a window that is not
private or listens on a port is still refused, and nothing else is known): a landing page whose sign-in form is a frame
of another site, a `/validate`, Find My. They prove the mechanism (what is
captured, when the sign-in counts as done, the cookies handed in, autofill,
a refused password, what is refused or never written). They cannot prove:

- that Apple's page signs in in this browser at all: with
  `navigator.webdriver` true, with its form's cookies allowed by the
  profile's one setting (third-party cookies are otherwise refused in a
  private window), and through 2FA and "Trust this browser";
- that the `DES…` device trust comes back, so that a second sign-in skips
  2FA;
- that `--find` and `--find --autofill` end on Apple's real Find My page,
  and that Apple accepts a password filled in a browser that draws no
  window;
- the window on the desktop: that it opens on Wayland, how it looks, what
  its app id is (the desktop entry's `StartupWMClass=icloud-session` and
  any Hyprland rule depend on it), and that a check rests while it is out
  of sight;
- a link off Apple's pages opening in the default browser (it needs a real
  click).

To try it, by hand, with nothing stored:

```bash
cargo run -p icloud --bin icloud-session-signin
```

Sign in (password, 2FA, "Trust this browser"). When the page has signed in
the window closes by itself and the captured session is printed as JSON:
cookies for `.icloud.com` including `X-APPLE-WEBAUTH-TOKEN` with an
`expires`, the device-trust cookies as `trust`, plus `clientId`,
`clientBuildNumber`, `clientMasteringNumber` (the default build numbers and
the clientId the window generated; for a capture without them the daemon
uses the same defaults and a fresh clientId). Progress goes to stderr;
`ICLOUD_SESSION_SIGNIN_TRACE=1` adds the page's form fields and requests.
Nothing is written to disk: run by hand, without `--cookies`, it starts
with an empty jar, so Apple asks for 2FA. `hyprctl clients` names the
window's class while it is open.

To check that `/validate` accepts the capture, run the whole flow:
`icloud auth sign-in`, then `icloud auth validate` (installed
package, or the dev install below).

## Install

The iCloud apps pull the package in as a dependency from the signed
`[icloud-for-omarchy]` pacman repository. On its own:

```bash
sudo bash -c 'f=$(mktemp) && trap "rm -f $f" EXIT &&
  curl -fsSLo "$f" https://github.com/ferdousbhai/icloud-for-omarchy/releases/download/v0.18.0/install.sh &&
  echo "60544d906478b2b1884f80a234bad2833bbac8a69d9172abe50b7a8addb1aa61  $f" | sha256sum -c && bash "$f" icloud'
```

or build from this checkout with `bin/build-packages "$(uname -m)"`, then
install `dist/<arch>/icloud-[0-9]*.pkg.tar.zst` with `sudo pacman -U`.
Either installs the daemon, the `icloud` command, the sign-in window and the D-Bus activation
file. Nothing to enable; the bus starts the daemon on first use. Updates
arrive through `omarchy update`.

For development, without the package (from the repository root):

```bash
bin/dev-install     # release build into ~/.local/bin, D-Bus file into ~/.local/share/dbus-1/services
bin/dev-uninstall   # removes both; an installed package takes over again
```

`bin/dev-install` writes
`~/.local/share/dbus-1/services/io.github.ferdousbhai.ICloudSession.service`
with `Exec=~/.local/bin/icloud-sessiond` (expanded). The user services
directory is searched before `/usr/share`, so the dev build wins over an
installed package until `bin/dev-uninstall`. Both reload the bus's
configuration; a daemon already running keeps its old binary until it
idles out (or `pkill -x icloud-sessiond`). Neither touches the signed-in
session.

## Development

```bash
cargo test -p icloud-session -p icloud-sessiond -p icloud                # sign-in window and daemon included
cargo clippy -p icloud-session -p icloud-sessiond -p icloud --all-targets -- -D warnings
```

The sign-in window's tests (`sessiond/tests/signin.rs`) drive the browser
the window itself would start, which draws no window for them, and name it
on stderr; with none installed they say so and pass. Never run
`icloud-session-signin` itself as a test: it opens Apple's real page on the
desktop. The daemon tests run
`icloud-sessiond` through D-Bus activation on a private `dbus-daemon`, with
HOME and the XDG directories in a temp dir, a local HTTP server standing in
for Apple, and a shell script standing in for the sign-in window
(`ICLOUD_SESSION_SIGNIN_BIN`). They never touch the real session bus,
`~/.config`, `~/.local` or Apple. Covered: `Session()` and revalidation,
`MergeCookies`, `ReportSignInRequired` both ways, sign-in (captured,
closed, without params; nothing written under `~/.config/icloud-md`),
sign-out, the client library against the
daemon (requests, rotation, retry, sign-out), the CLI, idle exit, a second
daemon refusing to start, mock mode without D-Bus, and automatic Find My
re-authorization through a fake `--find --autofill` window (which checks
the password reaches it on stdin only) with a file standing in for the
keyring (`ICLOUD_SESSION_TEST_SECRET_FILE`). In a debug build they also
kill the daemon at every durable step of each change (sign-in, sign-out,
Find My, a merge, a refresh, the start's own, the settling of one cut
off) and check that the next start finds one account whole, or none and
nothing left for it, and start a second daemon in the middle of another's
change or settling.

## Releasing

The client and daemon inherit the suite version from the root Cargo workspace;
see [Releasing](../README.md#releasing). Historical `session-v*` tags remain.
Publishing the app suite does not publish the client crate. When a crates.io
release is needed, run `cargo publish --locked -p icloud-session` explicitly
from the verified suite checkout.

## License

MIT, see [LICENSE](../LICENSE).
