# Find My (icloud-findmy)

Find My for Omarchy: see where your Apple devices are on a map, play a
sound on one, or turn on Lost Mode. The app also keeps a local history of
where each device has been, so the map can draw its trail.

The iCloud sign-in comes from the
[`icloud`](../session/README.md) package,
which every iCloud app on the machine shares: after the first sign-in from
any of them (Notes, Find My, Photos), Find My opens with no prompt.

## Requirements

- An Apple ID with **Advanced Data Protection turned off** (off by
  default) and **Access iCloud Data on the Web turned on**, the same as
  Notes. On iPhone/iPad: Settings → your name → iCloud.
- **Find My** turned on for the devices you want to see.

AirTags and other Find My network items are not shown: Apple's web
service lists only devices signed in to your Apple ID.

## Install

On Omarchy (or any Arch Linux), the installer trusts the package-signing
key, adds the signed `[icloud-for-omarchy]` repository (all the iCloud
apps and what they share), and installs the app:

```bash
sudo bash -c 'f=$(mktemp) && trap "rm -f $f" EXIT &&
  curl -fsSLo "$f" https://github.com/ferdousbhai/icloud-for-omarchy/releases/download/v0.18.0/install.sh &&
  echo "60544d906478b2b1884f80a234bad2833bbac8a69d9172abe50b7a8addb1aa61  $f" | sha256sum -c && bash "$f" icloud-findmy'
```

Root downloads the installer to a file of its own, checks it is the file this
page was written for (its SHA-256), and runs that same file, so nothing
unchecked runs as root, and nothing can change it in between. Updates then
arrive with `omarchy update`. The installer is [`install.sh`](../install.sh)
at the root of this repository, told to install just this app. It also
installs an Omarchy `pre-refresh-pacman` hook so `omarchy refresh pacman`
keeps the repository. See the root [README](../README.md#install) for
uninstalling.

## Using it

- Your devices are listed on the left with their model, battery and when
  they were last seen. Click one to center the map on it.
- Markers on the map are clickable too; the selected device is
  highlighted and its trail for the last 24 hours is drawn.
- The **⋮** menu has **Play Sound** and **Lost Mode…** for the selected
  device. Lost Mode asks for a phone number and a message to show on the
  locked device.
- The list refreshes every minute while the window is on screen (not
  while it is minimised or on another workspace), and on **Ctrl+R**.
  Only the first load and **Ctrl+R** (or the refresh button) ask your
  devices to report a fresh position; the minute ticks show what Apple
  last heard, so the devices are not woken every minute.
- When no one is signed in to iCloud, or the sign-in has expired, a
  banner offers **Sign In**, which opens Apple's sign-in page (the
  icloud auth sign-in window). The banner follows the sign-in as it
  happens, in this app or any other, and the list loads once it is done.
- Apple's Find My also asks for your Apple password again from time to
  time, even while you are signed in (as icloud.com does on its Find
  Devices page). The banner then says **Find My needs your Apple
  password**; **Enter Password** opens Apple's Find My page in the
  sign-in window, the banner reads "Finish in the Apple window…" while
  it is open, and the devices are located again once Find My answers.

### Keyboard shortcuts

| Key | Does |
|---|---|
| `Up` / `Down` | Select the previous or next device in the list |
| `Enter` | Center the map on the selected device |
| `Ctrl+R` / `F5` | Refresh, asking your devices for a fresh position |
| `?` / `F1` | Show or hide the shortcuts |
| `Ctrl+W` | Close the window |
| `Ctrl+Q` | Quit |

The window follows Omarchy's language (Setup > Region > Language) as it
runs; only English is shipped so far. Your devices' names and the models'
are shown as they are.

### History

Positions are kept only on this computer, in
`~/.local/share/icloud-findmy/history.db` (SQLite, table `history`:
`device_id, ts, lat, lon, accuracy, battery`). A row is written on a
refresh only when the device moved more than 25 m, and more than the
larger accuracy radius of its fixes, since the last stored point, so a
phone sitting on a desk does not fill the file. Positions older than 30
days are deleted when the app or the command line opens the file and
with every refresh that is stored. The directory is readable only by you
(`0700`, the database files `0600`). Delete the file to clear the history.

## Command line

`icloud findmy <verb>` (the icloud package's command) runs without the window, with the
same Find My client and history as the app; `icloud findmy open` (what
the desktop entry, `icloud-findmy.desktop`, runs) opens the
app, `icloud-findmy-app`, which the package keeps in
`/usr/lib/icloud-findmy/`:

```console
$ icloud findmy open                     # the window
$ icloud findmy open ID                  # the window at that device (an id as list prints it)
$ icloud findmy list                  # name, model, battery, online, last fix
$ icloud findmy list --cached         # the same as last heard here: no request, nothing woken
$ icloud findmy list --locate --coords
$ icloud findmy show iphone --cached    # one device
$ icloud findmy locate "Dous iPhone 15 Pro" --wait 60
$ icloud findmy sound iphone        # asks first; --yes to skip
$ icloud findmy lost-mode ipad --phone "+358 40 123 4567" --message "Please call me" --yes
$ icloud findmy history iphone --since 7d
$ icloud findmy prune
$ icloud findmy --help
```

Every command, the output modes (text on a terminal, JSON when piped), the
exit and error codes and the JSON shapes are in the
[command-line reference](https://github.com/ferdousbhai/icloud-for-omarchy/blob/main/docs/CLI.md).

## Building from source

Needs `rust`, `cargo`, `gtk4` and `libshumate`; the
`icloud-session` client crate is the workspace's [`session/`](../session). From
the repository root:

```bash
bin/build icloud-findmy
target/release/icloud findmy open     # the app (target/release/icloud-findmy-app)
```

### Running without an Apple account

`examples/fake_findme.rs` is a small fake of Apple's Find My service
that serves `tests/fixtures/` (and walks the iPhone a little on every
refresh, so the trail has something to show). `icloud-session`'s mock
mode points every service at it:

```bash
cargo run --example fake_findme &     # listens on 127.0.0.1:8765
ICLOUD_SESSION_MOCK=1 XDG_DATA_HOME=/tmp/findmy-dev cargo run
```

(`ICLOUD_SESSION_MOCK_URL` moves the fake elsewhere; `XDG_DATA_HOME`
keeps the fake history out of your real one.) The command line works the
same way, with `--data-dir` for the history; the fake records every Play
Sound and Lost Mode request instead of acting, and lists them at
`GET /fake/actions`:

```bash
ICLOUD_SESSION_MOCK=1 cargo run -- play-sound "Test's iPhone" --yes --data-dir /tmp/findmy-dev
curl -s http://127.0.0.1:8765/fake/actions
```

`POST /fake/sign-out` makes it answer as signed out, and
`POST /fake/find-my-password` as wanting the Apple password, until the
app's button signs in again. `dev/preview.sh <out-dir> [theme-dir ...]`
takes pictures of the window on the fake in a nested Hyprland, with a
private home, session bus and Omarchy theme. `dev/qa/*.jsonl` drive the
window headless (`bin/qa findmy`, after building with `--features
icloud-findmy/qa`): the devices and their actions, the shortcut overlay
and a switch of language (`language.jsonl`), and the app ending by itself
once its window is closed, at once with nothing on its way (`idle.jsonl`)
and only after Apple has answered a Lost Mode that was (`close.jsonl`: the
fake answers the phone number `+1 555 0199` two seconds late).

`cli/tests/findmy.rs` runs the built binary this way for every command.

### Tests

```bash
cargo test -p icloud-findmy
```

runs the full Rust test suite (the root `bin/check` runs every crate's). The core
(`findme.rs`, `history.rs`, `models.rs`) and the command line (`cli.rs`)
have no GTK dependency, so `cargo test --no-default-features` tests them
on a machine without the GTK stack (the window is not built then). `cargo test -p icloud --test findmy` runs
`icloud findmy` against the fake.

## How it works

`src/findme.rs` talks to Apple's `findme` web service the way icloud.com
does (endpoints and payloads as in pyicloud's
`FindMyiPhoneServiceManager`): `initClient` once, then `refreshClient`
with the returned `serverContext` and `shouldLocate`, plus `playSound`
and `lostDevice`. Every request goes through the `icloud-session` client,
which gets the cookies from `icloud-sessiond` (the D-Bus service that owns
the Apple account), hands rotated cookies back to it, and reports
`SignInRequired` when Apple ends the session, or `FindMyAuthRequired`
when Find My answers HTTP 450 (it wants the password again; not retried,
since another `initClient` would only answer 450 too). The banner watches
the service's status on its own thread. Network and database calls run
on worker threads, never on the GTK main loop.

Play Sound was verified on a real iPhone 15 Pro on 2026-09-30; the Lost
Mode request (`lostDevice`) has not been checked against a real device.

## Releasing

Released with the other packages from the repository root; see the root
[README](../README.md#releasing). Releases are tagged `v<version>`: one
suite version for every package.
