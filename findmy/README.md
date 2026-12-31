# Find My (icloud-findmy)

GTK4 + `libshumate` map window (`icloud-findmy`) and CLI (`icloud findmy`, in `icloud`) for locating Apple ID devices, playing a sound, enabling Lost Mode, and viewing a 30-day local location trail. Shares the `icloud auth` session.

## Requirements and install

Needs an Apple ID with Advanced Data Protection off, Access iCloud Data on the Web on, and Find My enabled on target devices.

```bash
sudo bash -c 'f=$(mktemp) && trap "rm -f $f" EXIT &&
  curl -fsSLo "$f" https://github.com/ferdousbhai/icloud-for-omarchy/releases/download/v0.23.1/install.sh &&
  echo "2240b11d90239bf7d1d59ccc5bef34621121b7e0dcfbee5adf3c4e93f16de217  $f" | sha256sum -c && bash "$f" icloud-findmy'
```

See the root [README](../README.md#install) for installer details and uninstalling.

## The window

- Sidebar lists devices with model, battery, and last-seen age; selecting one centers the map and draws its 24-hour trail. The menu offers **Play Sound** and **Lost Mode** (phone + message).
- Refreshes every 60 s while visible on screen (not minimized/hidden) using passive server state so devices aren't woken every minute; first load and `Ctrl+R` request fresh fixes (`shouldLocate`).
- When Apple asks for Find My re-authentication (HTTP 450), a banner offers **Enter Password** (`icloud auth sign-in --find-my`), or opt into silent re-auth via `icloud auth password add`.

### Keyboard shortcuts

| Key | Does |
|---|---|
| `Up` / `Down` | Select previous / next device |
| `Enter` | Center map on selected device |
| `Ctrl+R` / `F5` | Refresh, requesting fresh positions |
| `?` / `F1` | Shortcuts overlay |
| `Ctrl+W` / `Ctrl+Q` | Close window / Quit |

## Local history

Stored only locally in `~/.local/share/icloud-findmy/history.db` (dir `0700`, DB `0600`, table `history(device_id, ts, lat, lon, accuracy, battery)`). Writes a new point only when a device moves >25 m AND farther than the larger fix accuracy radius. Auto-prunes rows older than 30 days on open and write (`icloud findmy prune` runs a manual pass); query stored trails directly with `sqlite3 -readonly -json ~/.local/share/icloud-findmy/history.db`. Cached device metadata (without coordinates) lives beside it in `devices.json`. Delete `history.db` to clear history.

## Command line

```sh
icloud findmy open [ID]                  # open window (optionally at device ID)
icloud findmy list [--locate] [--coords] # passive server state (--locate wakes devices)
icloud findmy list --cached              # last seen metadata from devices.json (no network, no coords)
icloud findmy show iphone --cached
icloud findmy locate "iPhone" --wait 60  # wake devices and wait for a fresh fix
icloud findmy sound iphone --yes
icloud findmy lost-mode ipad --phone "+358 40 123 4567" --message "Please call" --yes
icloud findmy prune
```

Full reference, output modes, and error codes: [docs/CLI.md](../docs/CLI.md).

## Limits

- **Devices only:** AirTags, Find My network items, People tab, Erase Device, "notify when found", and directions are not supported (Apple's web API exposes only Apple ID devices).
- **Live verification:** `playSound` was verified on a real iPhone 15 Pro (2026-09-30); `lostDevice` (Lost Mode) has NOT been verified against a real device.
- **Map tiles:** uses OpenStreetMap via `libshumate`; offline use shows cached device list/history only.

## Internals and development

`src/findme.rs` speaks Apple's `findme` web API (`initClient`, `refreshClient` with `serverContext`/`shouldLocate`, `playSound`, `lostDevice`) via `icloud-session` (which isolates Find My's separate one-factor jar and never retries HTTP 450 in a loop). Core modules (`findme.rs`, `history.rs`, `models.rs`, `seen.rs`, `cli.rs`) have no GTK dependency (`cargo test -p icloud-findmy --no-default-features`).

Run without an Apple account against `examples/fake_findme.rs` (serves `tests/fixtures/`, records actions at `GET /fake/actions`, supports `POST /fake/sign-out` and `POST /fake/find-my-password`):

```bash
cargo run -p icloud-findmy --example fake_findme &
ICLOUD_SESSION_MOCK=1 XDG_DATA_HOME=/tmp/findmy-dev cargo run -p icloud-findmy --bin icloud-findmy-app
cargo test -p icloud-findmy && cargo test -p icloud --test findmy
bin/qa findmy   # headless window QA (dev/qa/*.jsonl; needs feature icloud-findmy/qa)
```
