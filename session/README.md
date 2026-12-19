# Shared sign-in (`icloud auth`, `icloud-session`, `icloud-sessiond`)

One D-Bus user service owns the machine's Apple web session; every app in this suite links `icloud-session` instead of signing in on its own.

| Crate | Binary (in `icloud` package) | Role |
|---|---|---|
| `icloud-session` (`session/`) | none | Blocking D-Bus + HTTP client library linked by every app |
| `icloud-sessiond` (`sessiond/`) | none | Library implementing the daemon, browser sign-in helper, `icloud auth`, `icloud skill`, `icloud leave` |
| `icloud` (`cli/`) | `icloud-sessiond` | D-Bus user service, sole owner of cookies and `/validate` |
| | `icloud-session-signin` | Isolated Chromium-family browser helper for Apple's login & Find My pages |
| | `icloud` | Unified CLI (`icloud auth ...`) |

Requires an Apple ID with Advanced Data Protection off and Access iCloud Data on the Web on, a D-Bus session bus, Secret Service keyring, and any installed Chromium-family browser (`chromium`, `google-chrome-stable`, `brave`, `brave-origin`, or `microsoft-edge-stable`). Links no GUI toolkit or web engine.

## Design

`icloud-sessiond` is D-Bus activated (`/usr/share/dbus-1/services/io.github.ferdousbhai.ICloudSession.service`) and idles out after 5 minutes with no connected clients and no sign-in active.

- **Sign-in (`SignIn()`):** spawns `icloud-session-signin` on `https://www.icloud.com/`. Hides "Sign in with iPhone" (yields short-lived cookies) and auto-ticks "Keep me signed in" (~30-day `X-APPLE-WEBAUTH-TOKEN`). Feeds stored device-trust cookies (`X-APPLE-WEBAUTH-HSA-TRUST`, `DES...`) via stdin (`--cookies`) without the old session token so renewals skip 2FA. Once the page's `/validate` returns `dsInfo` with no pending `hsaChallengeRequired`, it prints cookies + client params as JSON and exits; the daemon validates and stores them.
- **Find My HTTP 450 (`AuthorizeFindMy()`):** Apple's `findme` service returns HTTP 450 to normal sessions until the password is re-entered on `www.icloud.com/find`. That yields a one-factor jar (`X-APPLE-WEBAUTH-FMIP`) that `/validate` refuses, so the daemon stores it separately under `find_my` in the keyring (never validated; dsid verified against the signed-in account) and serves it via `FindMySession()` for the `findme` host only.
- **Heartbeat & caching:** `/validate` runs on start and while clients are active (every 15 min if last validate >10 min old). `Session()` returns immediately when `validated_at` is <=6 h old (triggering a single background refresh if >10 min old); blocks on `/validate` only if >6 h old. Offline/DNS failures return cached cookies and suppress retries for 60 s (connect timeout 10 s, total 20 s). A `/validate` naming a different dsid is discarded.
- **Expiry & sign-out:** tracks `X-APPLE-WEBAUTH-TOKEN` expiry. Within 3 days of `expires_at`, the daemon either silently renews (if password is stored) or notifies via `omarchy-notification-send` (at 3 days, 1 day, and unexpected sign-out; clicking runs `icloud auth sign-in --no-wait`). `/validate` 401/421 signs out (attempting one hidden renewal if password is stored); a client's 401/421 calls `ReportSignInRequired()`, which runs `/validate` first so a stray 401 never logs out every app.

## Client library (`icloud-session`)

Blocking API (pure-Rust D-Bus + HTTP/1.1 over system `libcurl.so.4`, no tokio; cheap to clone and `Send + Sync`).

- `Session::connect()` -> connects over D-Bus, caches `Session()` in-process for <=5 min (updated in place on `Set-Cookie` rotation via `MergeCookiesFor(dsid, ...)`, without dropping cached Find My cookies). If another account signs in, existing handles return `SignInRequired`.
- `s.webservices()` -> map of Apple's service keys (`ckdatabasews`, `findme`, ...) to URLs from `/validate`.
- `s.get`, `post_json`, `post_file` (streams with `Content-Length`), `download` (atomic + fsync for originals), `download_cache` (atomic, no fsync), `get_bytes`. Attaches cookies, `Origin`/`Referer: https://www.icloud.com`, and client query params.
- **Automatic retry:** 401/421 on an Apple service host triggers `ReportSignInRequired()` and retries once if still signed in. `findme` host requests use `FindMySession()`, merge cookies via `MergeFindMyCookiesFor`, and retry HTTP 450 once if `ReportFindMyAuthRequired()` re-authorized.
- Top-level helpers: `sign_in()`, `authorize_find_my()`, `sign_out()`, `status()`, `watch()`, `watch_forever(f)` / `watch_forever_events(f)` (exponential backoff 2 s..60 s, reporting `WatchEvent::Unavailable` when authoritative status is lost), `sign_in_required_message()`, plus `*_on(&conn)` variants and `Session::mock(url)`.
- Shared CLI modules (feature `clap`): `cli` (`EXIT_OK`/`EXIT_ERROR`, `confirm`) and `output` (`OutputFlags`, `Response`, `CliError`, `session_failure`, `http_failure`, shared hints).
- `Error` (`#[non_exhaustive]`): `SignInRequired`, `FindMyAuthRequired`, `Http { status, body }`, `Network`, `Offline`, `BadResponse`, `KeyringUnavailable`, `Service`, `Daemon { name, message }`, `Io`.

## D-Bus interface

Session bus: name & interface `io.github.ferdousbhai.ICloudSession`, path `/io/github/ferdousbhai/ICloudSession`. State changes emit standard `org.freedesktop.DBus.Properties.PropertiesChanged`.

| Member | Kind | Notes |
|---|---|---|
| `SignedIn`, `SigningIn`, `FindMyAuthorized`, `FindMyPasswordStored` | prop (`b`) | `SigningIn` covers both `SignIn()` and `AuthorizeFindMy()` |
| `AppleId`, `FullName`, `Dsid`, `SignOutReason` | prop (`s`) | `SignOutReason` persists across restarts until next sign-in |
| `ExpiresAt` | prop (`t`) | Unix seconds (`0` = session-only or unknown) |
| `Session()` | method | `-> (cookie_header, client_params, webservices)`; errors `SignInRequired`, `KeyringUnavailable` |
| `MergeCookiesFor(s dsid, as)` / `MergeCookies(as)` | method | Merge rotated `Set-Cookie` headers (`*For` rejects mismatched dsid) |
| `ReportSignInRequired()` | method | `-> b still_signed_in`; confirms via `/validate` before signing out |
| `SignIn()` / `AuthorizeFindMy()` / `SignOut()` | method | `SignIn`/`AuthorizeFindMy` return immediately; outcomes arrive via `PropertiesChanged` |
| `FindMySession()` | method | `-> (cookie_header, client_params)`; triggers silent autofill if password stored; else `FindMyAuthRequired` |
| `MergeFindMyCookiesFor(s dsid, as)` / `MergeFindMyCookies(as)` | method | Merge rotated `findme` cookies |
| `ReportFindMyAuthRequired()` | method | `-> b reauthorized`; clears Find My jar, runs silent autofill if password stored |
| `SetPassword(s)` / `ForgetPassword()` | method | Verifies via Find My autofill first (`PasswordRejected` on bad password); stores/removes keyring item |

## Files and crash safety

All daemon state files live in `$XDG_STATE_HOME/icloud-session/` (default `~/.local/state/icloud-session/`, mode `0600`, atomic temp + fsync + rename + dir fsync):

| Location | Contents |
|---|---|
| `account.json` | Non-secret metadata: `apple_id`, `full_name`, `dsid`, `client_params`, `webservices`, `validated_at`, `captured_at`, `jars` ID. Corrupt files move to `account.json.bad`. |
| `change.lock` | `flock` serializing multi-store (keyring + `account.json`) reads/writes across overlapping daemon startups. |
| `session-change-pending` | Journal marker during sign-in/sign-out between keyring and `account.json` writes. Next start rolls forward or back based on keyring state so both stores stay consistent. |
| `session-removal-pending` | Set if `SignOut()` could not reach the keyring; suppresses device trust and retries keyring deletion on next start. |
| `sign-out-reason`, `notified.json` | Persisted `SignOutReason` and highest expiry notification stage (`{captured_at, stage}`). |
| Keyring (`application=icloud-session`, `kind=session`) | Secret JSON `{dsid, cookies, find_my}` (main + Find My jars). Never written to disk. |
| Keyring (`application=icloud-session`, `kind=trust`) | Secret JSON `{dsid, cookies}` ("Trust this browser" cookies; kept on Apple sign-out, deleted on `SignOut()`). |
| Keyring (`application=icloud-session`, `apple-id=<id>`) | Optional Apple ID password from `icloud auth password add` (survives `sign-out`; removed by `password delete`). |
| `$XDG_RUNTIME_DIR/icloud-session-signin-<pid>-<n>/` (`0700`) | Ephemeral incognito browser profile; deleted on exit (stale ones cleaned by next launch). |

**Keyring details:**
- Secrets are stored with a `base64:` prefix because GNOME Keyring's password-less file backend unescapes backslashes on read ([gnome-keyring#158](https://gitlab.gnome.org/GNOME/gnome-keyring/-/issues/158)), corrupting raw JSON `\"`.
- Keyring reads run off the D-Bus startup path so an unlock prompt cannot stall bus activation; callers wait on `Session()`. If the keyring is locked/unavailable, the daemon stays signed in per `account.json` and returns `KeyringUnavailable` on jar methods.
- Legacy plaintext WebKit profiles under `$XDG_DATA_HOME/icloud-session/webkit/` and `$XDG_CACHE_HOME/icloud-session/webkit/` (<=v0.9.4) are deleted at startup.

## Automatic renewal and Find My re-auth

Opt-in via `icloud auth password add` (prompts without echo on a TTY, or reads stdin for `bw`/`op`; remove with `icloud auth password delete`). Password travels over D-Bus/stdin/pipe only (never argv, env, or disk).

- Runs `icloud-session-signin --autofill` (with `--find` for Find My HTTP 450, without `--find` for 30-day main-session renewal using stored device trust).
- Fills Apple's form at most twice (prevents lockouts). If 2FA or another check stalls >40 s, opens a visible window seeded with cookies so the user can finish (two separate Chromium processes, so Apple may send a second 2FA code: use the latest).
- `password_rejected` halts all auto-renewal until the stored password changes and sends a desktop notification; other failures retry after 60 s.
- Trade-off: any process running as your user can read unlocked Secret Service items; skip `password add` if you prefer manual browser sign-in.

## The sign-in window

`icloud-session-signin` (`sessiond/src/signin/`) drives the first installed Chromium-family browser (`$ICLOUD_SESSION_BROWSER`, else `chromium`, `google-chrome-stable`, `brave`, `brave-origin`, `microsoft-edge-stable`) over CDP pipes:

- **Incognito & ephemeral profile:** mode-`0700` runtime dir; refuses to sign in if the browser opens a normal (non-private) window.
- **Pipe-only DevTools:** uses `--remote-debugging-pipe`. Passes an empty config dir and stripped env so user `*-flags.conf` (which may load extensions or open a TCP debug port) is ignored; refuses if the browser opens any TCP listening port.
- **Origin isolation & secrecy:** blocks non-`https` / non-Apple pages and frames (user-clicked external links open in `xdg-open`). Form-fill scripts run in an isolated world; logs strip URL queries; secrets travel only over stdin/pipe.
- **Known quirks:** `navigator.webdriver` is `true`; Chromium caps cookie expiry at 400 days; Edge labels incognito as `InPrivate`; window Wayland class is the browser's.

### Not yet tried

**No real Apple sign-in has been run through the Chromium helper yet; verify before releasing:**
1. Full Apple login + 2FA + "Trust this browser" with `navigator.webdriver = true` and private-window third-party cookie setting.
2. `DES...` device-trust capture enabling 2FA-free second sign-in.
3. `--find` and `--find --autofill` against real `www.icloud.com/find` (including headless password fill).
4. Wayland window appearance/WMClass (`hyprctl clients`) and clicking an external link (`xdg-open`).
5. Brave, Brave Origin, and Edge launchers (tests ran on Chromium and Chrome only).

Manual dry check (writes nothing): `cargo run -p icloud --bin icloud-session-signin` (add `ICLOUD_SESSION_SIGNIN_TRACE=1` to inspect form/request traces without values).

## Mock mode and environment

`ICLOUD_SESSION_MOCK=1` bypasses D-Bus with a fake session (`mock@example.com`, dsid `mock`) routing every webservice and content URL to `ICLOUD_SESSION_MOCK_URL` (default `http://127.0.0.1:8765`). `sign_in()` POSTs `/mock/reauthenticate`.

| Variable | Used by | Default |
|---|---|---|
| `ICLOUD_SESSION_MOCK`, `ICLOUD_SESSION_MOCK_URL` | client | off, `http://127.0.0.1:8765` |
| `ICLOUD_SESSION_SIGNIN_BIN` | daemon | sibling `icloud-session-signin`, else `PATH` |
| `ICLOUD_SESSION_SIGNIN_TRACE` | sign-in | off (`1` logs form/request metadata without values) |
| `ICLOUD_SESSION_SIGNIN_UA` | sign-in | browser UA (`safari` for macOS Safari, or verbatim) |
| `ICLOUD_SESSION_BROWSER` | sign-in | first installed Chromium-family browser |
| `ICLOUD_SESSION_SETUP_URL` | daemon (tests) | `https://setup.icloud.com` |
| `ICLOUD_SESSION_TEST_SECRET_FILE` | daemon (tests) | unset (uses JSON file instead of Secret Service) |
| `ICLOUD_SESSIOND_{IDLE,VALIDATE,HANDOUT,RETRY,RENEW}_SECS` | daemon (tests) | `300`, `600`, `21600`, `60`, `259200` |
| `ICLOUD_SESSIOND_{CRASH,PAUSE}_AT` | daemon (debug tests only) | unset (`sessiond/src/crash.rs`) |

## Install and development

```bash
sudo bash -c 'f=$(mktemp) && trap "rm -f $f" EXIT &&
  curl -fsSLo "$f" https://github.com/ferdousbhai/icloud-for-omarchy/releases/download/v0.23.0/install.sh &&
  echo "1eb8322c0e1c7b8f3423654a7fb97fa7f50fd70563fa3051353a414d23500812  $f" | sha256sum -c && bash "$f" icloud'
```

For local dev without packaging: `bin/dev-install` installs release binaries to `~/.local/bin` and a user D-Bus service into `~/.local/share/dbus-1/services/` (`bin/dev-uninstall` reverts; neither touches your session).

```bash
cargo test -p icloud-session -p icloud-sessiond -p icloud
cargo clippy -p icloud-session -p icloud-sessiond -p icloud --all-targets -- -D warnings
```

`sessiond/tests/signin.rs` drives the installed Chromium browser headless against a loopback fake (passes cleanly if no Chromium browser is installed). Never invoke `icloud-session-signin` directly in tests. `cli/tests/daemon.rs` tests D-Bus activation, cookie rotation, autofill, and crash-point recovery on a private `dbus-daemon`.
