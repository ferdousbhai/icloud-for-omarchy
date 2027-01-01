# iCloud for Omarchy

Native GTK4 desktop apps and one scriptable `icloud` CLI for Apple Notes, Photos, Find My, Reminders, Mail, Calendar, Contacts, and iCloud Drive on [Omarchy](https://omarchy.org) (and Arch Linux). Every app shares one D-Bus Apple web session (`icloud-sessiond`) and ships from one signed pacman repository.

> Want an encrypted, open-source **iCloud alternative for Omarchy** instead of Apple's servers (sync home folders, dotfiles, settings, 30-day Time Machine versions, machine migration, and chat with your files from Claude, Gemini, or Codex over MCP even when your PC is off)? Use **[Omacloud](https://omacloud.computer/)** ([GitHub](https://github.com/ferdousbhai/omacloud)): 1 GB hosted free or unlimited on your own storage, plus 100 GB + unlimited 24/7 remote MCP with a 14-day free trial.

![Photos, Notes and Find My, one after another](docs/screenshots/tour.webp)

<sub>Screenshots use demo data.</sub>

- **Notes:** Apple Notes as plain Markdown files in `~/Documents/Notes`, synced both ways. What you change in the app reaches iCloud on its own; what you or an agent change in Neovim, Obsidian, or the shell goes once it is committed, with the reason kept in a local git history.
- **Photos:** browse by month and album, download originals to `~/Pictures/<year>/<month>/`, upload, delete (with undo), copy, or set as wallpaper.
- **Find My:** devices on a map with 30-day local trail, Play Sound, and Lost Mode.
- **Reminders:** lists, due-time desktop notifications (window open or not), and two-way Markdown checklists in `~/Documents/Reminders`.
- **Mail:** Inbox, Archive, Sent, All Mail, and Drafts with Vim-style keys (`j`/`k`, `e`, `r`, `c`, `/`), sanitized HTML, and remote images blocked until `L`.
- **Calendar:** day, week, month, and two-week agenda views, event CRUD, and desktop notifications at each event's alerts.
- **Contacts:** search, edit, delete, and vCard 3.0 export.
- **iCloud Drive:** `~/iCloud Drive` synced both ways by a systemd user service (`icloud drive start`); no window, use your file manager.
- **Unified CLI:** `icloud <app> <verb>` drives every app headlessly with JSON output, stable error codes, `--dry-run`, and `icloud schema`; see [docs/CLI.md](docs/CLI.md).

```bash
sudo bash -c 'f=$(mktemp) && trap "rm -f $f" EXIT &&
  curl -fsSLo "$f" https://github.com/ferdousbhai/icloud-for-omarchy/releases/download/v0.23.1/install.sh &&
  echo "2240b11d90239bf7d1d59ccc5bef34621121b7e0dcfbee5adf3c4e93f16de217  $f" | sha256sum -c && bash "$f"'
```

| Directory | Package | Role |
|---|---|---|
| [cli/](cli/), [session/](session/README.md), [sessiond/](sessiond/) | `icloud` | Unified `icloud` CLI (no GTK), `icloud-sessiond` D-Bus daemon, `icloud-session-signin` browser sign-in helper, and Mail/Calendar/Contacts CLIs. |
| [notes/](notes/README.md), [notes-sync/](notes-sync/README.md) | `icloud-notes` | Notes GTK4 window (with linked `icloud-notes-sync` engine) and 1-minute background sync timer. |
| [photos/](photos/README.md) | `icloud-photos` | Photos GTK4 window. |
| [findmy/](findmy/README.md) | `icloud-findmy` | Find My GTK4 + libshumate map window. |
| [reminders/](reminders/README.md) | `icloud-reminders` | Reminders GTK4 window and 1-minute sync/notification timer. |
| [mail/](mail/README.md) | `icloud-mail` | Mail GTK4 + WebKitGTK window. |
| [contacts/](contacts/README.md) | `icloud-contacts` | Contacts GTK4 window. |
| [calendar/](calendar/README.md) | `icloud-calendar` | Calendar GTK4 window and 1-minute alert timer. |
| [drive/](drive/README.md) | `icloud-drive` | `icloud-drive.service` user unit for `~/iCloud Drive` (off until `icloud drive start`). |

Shared sign-in architecture (daemon, D-Bus API, keyring storage, browser sandbox): [session/README.md](session/README.md#design).

## Keyboard shortcuts

Every window closes on `Ctrl+W`, quits on `Ctrl+Q`, and opens its shortcut overlay on `?` / `F1` (`F1` / `Ctrl+?` in Notes and Contacts). Single-letter shortcuts are ignored while a text field has focus.

| App | Full table | Highlights |
|---|---|---|
| Notes | [shortcuts](notes/README.md#keyboard-shortcuts) | `Ctrl+N` new, `Ctrl+F` search, `Ctrl+B`/`I`/`K` styles, `Ctrl+Enter` toggle checkbox, arrows walk panes |
| Photos | [shortcuts](photos/README.md#keyboard-shortcuts) | `Ctrl+R` sync, `Ctrl+U` upload, `Ctrl+,` prefs; viewer: `Left`/`Right`, `Ctrl+S`, `Ctrl+O`, `Ctrl+C`, `Delete` |
| Find My | [shortcuts](findmy/README.md#keyboard-shortcuts) | `Ctrl+R` refresh, `Up`/`Down` select, `Enter` center map |
| Reminders | [shortcuts](reminders/README.md#keyboard-shortcuts) | `Ctrl+N` new, `Ctrl+R` sync, `Space` complete |
| Mail | [shortcuts](mail/README.md#the-window) | `j`/`k` move, `e` archive, `#` delete, `r`/`a`/`f` reply/all/forward, `c` compose, `/` search, `L` remote images |
| Contacts | [shortcuts](contacts/README.md#keyboard-shortcuts) | `Ctrl+N` new, `Ctrl+E` edit, `Ctrl+F` search, `Ctrl+R` fetch |
| Calendar | [shortcuts](calendar/README.md#keyboard-shortcuts) | `d`/`w`/`m`/`a` view, `t` today, `n`/`Ctrl+N` new event, `/` search |

## Bar widget

One Omarchy shell plugin (`ferdousbhai.icloud`) monitors sign-in health, reminders due today (with click-to-open and inline completion with Undo), cached Find My devices (low battery < 20% highlighted), 3 recent notes, 5 recent photo thumbnails, and per-app health dots.

![The widget in the bar and its card: reminders due today, devices, recent notes and photos, and the apps](preview.png)

```bash
omarchy plugin add https://github.com/ferdousbhai/icloud-for-omarchy.git --enable
omarchy plugin update ferdousbhai.icloud
omarchy plugin remove ferdousbhai.icloud
```

After updating, if the bar still runs old QML code ([omacom/omarchy#21053](https://github.com/omacom/omarchy/issues/21053)), run `omarchy restart shell` once.

The widget has no polling timer: it watches `$XDG_RUNTIME_DIR/icloud/session.json` and `reminders.json` ([schemas](docs/CLI.md#status-files-for-the-bar-widget)) and queries local cached state when the card opens. Network calls happen only when you tick a reminder or to fetch missing previews for the 5 newest photos (at most once per 10 minutes, while signed in).

## Names and scope

Each app uses one name (`icloud-notes`, `icloud-photos`, `icloud-findmy`, `icloud-reminders`, `icloud-mail`, `icloud-contacts`, `icloud-calendar`) for its package, desktop entry, icon, and Wayland app id (`class` in Hyprland). The sign-in window runs inside your Chromium-family browser, so its class is the browser's. Launch any app via `icloud <app> open` or jump to an item via `icloud open <app>:<id>`. Earlier per-app CLI binaries (`icloud-photos`, etc.) were replaced by `icloud <app>`; see [old commands](docs/CLI.md#old-commands).

**Scope:** iCloud accounts only (Advanced Data Protection off, Access iCloud Data on the Web on). Messages, Phone, and Maps saved places have no iCloud web API. Per-app omissions are documented under `Limits` in each crate's README ([Mail](mail/README.md#limits), [Calendar](calendar/README.md#limits), [Contacts](contacts/README.md#limits), [Notes](notes/README.md#limits), [Photos](photos/README.md#limits), [Reminders](reminders/README.md#limits), [Find My](findmy/README.md#limits), [Drive](drive/README.md#limits)).

## Command line and agents

All commands share one contract: text on a TTY, JSON envelope (`{"ok":true,"data",...}`) when piped or with `--json`, `--quiet` for bare `data`, JSON errors on stderr, and exit 0 (ok) / 1 (failure). Full reference: [docs/CLI.md](docs/CLI.md).

Coding-agent skill registration is opt-in: pass `--with-skill` to `install.sh` or run `icloud skill install` to install ([docs/skills/icloud/SKILL.md](docs/skills/icloud/SKILL.md)) into `~/.agents/skills/icloud` (linked into `~/.claude/skills` for Claude Code; `icloud skill remove` removes it).

## Security

- Sign-in runs on Apple's real web page inside an isolated incognito Chromium-family window (`icloud auth sign-in`). The apps never see your password.
- Session cookies live in the system keyring (Secret Service). Only non-secret account metadata is stored on disk (`~/.local/state/icloud-session/account.json`, mode `0600`).
- Optional password storage (`icloud auth password add`) puts the Apple ID password in your keyring for silent ~30-day session renewal and Find My HTTP 450 re-auth; remove anytime with `icloud auth password delete`.
- Apps connect only to Apple (plus OpenStreetMap tiles in Find My).
- Deleted notes, photos, Drive files, and reminders go to iCloud Recently Deleted (~30 days); deleted contacts do not.
- Packages are GPG-signed with key `52130299581DAD685226900CA89CA1A6A1E74251`, pinned in [install.sh](install.sh).

## Install

```bash
sudo bash -c 'f=$(mktemp) && trap "rm -f $f" EXIT &&
  curl -fsSLo "$f" https://github.com/ferdousbhai/icloud-for-omarchy/releases/download/v0.23.1/install.sh &&
  echo "2240b11d90239bf7d1d59ccc5bef34621121b7e0dcfbee5adf3c4e93f16de217  $f" | sha256sum -c && bash "$f"'
```

Root downloads the release `install.sh` to a private temp file, verifies its SHA-256, and executes that file. By default it installs all eight apps plus `icloud` (iCloud Drive stays off until `icloud drive start`). To install a subset, pass package names after `bash "$f"`, e.g. `bash "$f" icloud-photos icloud-findmy'` or `bash "$f" icloud'`.

To install this suite, optionally add [Recall](https://github.com/ferdousbhai/recall-for-omarchy), and run the shared sign-in in one step:

```bash
sudo bash -c 'f=$(mktemp) && trap "rm -f $f" EXIT &&
  curl -fsSLo "$f" https://github.com/ferdousbhai/icloud-for-omarchy/releases/download/v0.23.1/install-everything.sh &&
  echo "e3a2423b7b0796e8114a127f26ef786111650262e35903bec90da9efb6925e98  $f" | sha256sum -c && bash "$f"'
```

`install-everything.sh` downloads each product's pinned release `install.sh` and verifies its SHA-256 before running it. Pass `icloud` or `recall` to install one product; non-interactive runs skip Recall and print `icloud auth sign-in`. Project page: <https://ferdousbhai.com/icloud>.

`install.sh` pins and trusts the signing key from this release, configures `[icloud-for-omarchy]` (or `[icloud-for-omarchy-aarch64]` on ARM) in `/etc/pacman.d/`, adds an Omarchy `pre-refresh-pacman` hook so `omarchy refresh pacman` preserves the repo, installs packages from this release (`omarchy-pkg-add` on Omarchy, `pacman -Syu` on plain Arch), migrates older `[icloud-notes]`/`icloud-session` setups, and then points the repo at signed latest releases for ongoing `omarchy update` (pass `--pin-release` to stay on this release, or `--with-skill` to register the coding-agent skill). Re-running it is safe and upgrades installed apps. Per-app installers (`install-<app>.sh`) are also attached to every GitHub release.

Photos saves originals to `~/Pictures/<year>/<month>/` (first run migrates legacy `~/Pictures/icloud-photos/`; see [photos/README.md](photos/README.md#your-files)).

### Install by hand

```bash
# x86_64 (on aarch64, replace icloud-for-omarchy with icloud-for-omarchy-aarch64)
curl -fsSLO https://github.com/ferdousbhai/icloud-for-omarchy/releases/latest/download/icloud-for-omarchy-signing-key.asc
gpg --show-keys icloud-for-omarchy-signing-key.asc   # verify 52130299581DAD685226900CA89CA1A6A1E74251

sudo pacman-key --add icloud-for-omarchy-signing-key.asc
sudo pacman-key --lsign-key 52130299581DAD685226900CA89CA1A6A1E74251

printf '[icloud-for-omarchy]\nSigLevel = Required DatabaseRequired\nServer = https://github.com/ferdousbhai/icloud-for-omarchy/releases/latest/download\n' \
  | sudo tee /etc/pacman.d/icloud-for-omarchy.conf
echo 'Include = /etc/pacman.d/icloud-for-omarchy.conf' | sudo tee -a /etc/pacman.conf

# On Omarchy: sudo pacman -Sy && omarchy-pkg-add <packages>
sudo pacman -Syu icloud-notes icloud-photos icloud-findmy icloud-drive icloud-reminders icloud-mail icloud-contacts icloud-calendar
```

To uninstall: `omarchy pkg drop <packages>`, then remove `/etc/pacman.d/icloud-for-omarchy*.conf`, its `Include` line in `/etc/pacman.conf`, and `~/.config/omarchy/hooks/pre-refresh-pacman.d/icloud-for-omarchy*`.

Machines still trusting the retired pre-October 2026 signing key (`35C47A06567940B6796B4D0F9B3C7BDF85268B31`) instead of `52130299581DAD685226900CA89CA1A6A1E74251` ("Omacloud (package signing)") fix "unknown trust" by re-running the installer once.

## Optional Recall search

When [Recall](https://github.com/ferdousbhai/recall-for-omarchy) is installed and running, search adds semantic matches automatically (prefix with `~` for semantic-only):

- **Notes:** text matches show immediately; on pause, Recall ranks up to 2,000 local notes under "Related by meaning".
- **Photos:** on Enter, Recall ranks cached thumbnails in the selected album (never fetches originals). CLI: `icloud photos search --like "red bicycle"` (`icloud photos previews` populates missing thumbnails).

Without Recall, search falls back to plain text / filenames. This suite never installs, starts, or configures Recall.

## Development and releasing

Build dependencies: `rust`, `sqlite`, `gtk4`, `libshumate`, `webkitgtk-6.0`. Runtime sign-in browser: any installed Chromium-family browser (Chromium, Chrome, Brave, Brave Origin, Edge).

```bash
bin/build                       # release binaries in target/release/ (optional package names)
bin/dev-install                 # install dev icloud-sessiond + D-Bus service into ~/.local/
bin/check                       # changed-only checks since origin/main (rustfmt, clippy, tests, QA, installer)
bin/check --all                 # full check suite
bin/build-packages "$(uname -m)" # native Arch packages into dist/<arch>/
```

See [AGENTS.md](AGENTS.md) for the crate map, invariants, CI layout, and release checklist. Releases are cut with `bin/release <version>` (bumps workspace version, tags `v<version>`, builds native x86_64/aarch64 packages in CI, signs locally, publishes to GitHub; CI verifies the published install in a fresh Arch chroot). Publishing `icloud-session` to crates.io is separate (`cargo publish --locked -p icloud-session`).

## License

MIT ([LICENSE](LICENSE)). Third-party notices (icloud-md, node-diff3, mdast/micromark, yaml, pyicloud, Lucide icons): [NOTICE](NOTICE).

## More Linux & Omarchy apps

All native Linux and Omarchy apps live at [ferdousbhai.com](https://ferdousbhai.com):

- [Omacloud](https://omacloud.computer/) ([GitHub](https://github.com/ferdousbhai/omacloud)): encrypted iCloud alternative, backup, sync, and machine migration for Omarchy files, dotfiles, settings, and keys.
- [Messages](https://github.com/ferdousbhai/messages-for-omarchy): WhatsApp, Telegram, and Signal in one GTK4 app with a Screener, local plaintext folders, and CLIs.
- [Recall](https://github.com/ferdousbhai/recall-for-omarchy): offline Spotlight and semantic search for photos, screenshots, PDFs, audio, video, and code.
- [Cloudmail](https://github.com/ferdousbhai/cloudmail): private custom-domain email with a Screener, native desktop app, web PWA, and CLI on Cloudflare.
- [Ghost](https://ferdousbhai.com/ghost) ([GitHub](https://github.com/ferdousbhai/ghost)): local-first personal AI assistant for Omarchy, Linux, and Apple Silicon macOS over your mail, chats, calendar, notes, photos, and files, running on local models or your existing AI subscriptions.
- [For you](https://ferdousbhai.com/for-you) ([GitHub](https://github.com/ferdousbhai/for-you)): local AI chief of staff for Omarchy, Linux, and Apple Silicon macOS across mail, chats, calendar, and GitHub; mutes the noise, queues 1-click actions with undo, and wakes your coding agents when real events hit.
