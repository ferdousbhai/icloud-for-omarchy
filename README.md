# iCloud for Omarchy

iCloud apps for [Omarchy](https://omarchy.org) (and any Arch Linux), sharing
one Apple sign-in, published as one signed pacman repository.

![Photos, Notes and Find My, one after another](docs/screenshots/tour.webp)

<sub>Screenshots use demo data.</sub>

- **Notes**: your Apple Notes as a folder of Markdown files, synced both
  ways. Edit, rename, move or delete them in the app, in Neovim or Obsidian,
  or with `mv` and `rm`, and iCloud follows.
- **Photos**: browse, download, upload and delete (with undo) your iCloud
  Photos, copy one or make it your wallpaper.
- **Find My**: your devices on a map, with play sound, Lost Mode and a
  location trail.
- **Reminders**: your lists and reminders, completed with a click, a
  desktop notification when one falls due, window open or not, and every
  list as a Markdown checklist in `~/Documents/Reminders` that an editor,
  an agent or Syncthing can change.
- **Mail**: your iCloud Mail, mailboxes, conversations and a reading pane,
  kept by keys (`j`/`k`, `e` archive, `r` reply, `c` compose, `/` search),
  with pictures from the web blocked until you ask for them.
- **Contacts**: search your contacts, open a card, add, edit and delete
  one, and export them as vCard.
- **Calendar**: your iCloud calendars by day, week, month or a two-week
  agenda, events added, changed and deleted, each calendar shown or hidden,
  and a desktop notification at each of an event's alerts, window open or
  not.
- **iCloud Drive**: `~/iCloud Drive`, a folder kept in sync both ways. No
  app: use your file manager.
- One command, `icloud <app> <verb>`, does every window action from the terminal, with JSON output for scripts
  and AI agents: `icloud --help`, and [docs/CLI.md](docs/CLI.md) for all of it.

```bash
sudo bash -c 'f=$(mktemp) && trap "rm -f $f" EXIT &&
  curl -fsSLo "$f" https://github.com/ferdousbhai/icloud-for-omarchy/releases/download/v0.18.0/install.sh &&
  echo "1c5a98d0d29da5498b092075f3c41d56c62dddeb385d3d5e2318f27dde12485d  $f" | sha256sum -c && bash "$f"'
```

| Directory | Package | What it is |
|---|---|---|
| [cli/](cli/) | `icloud` | The one command line, `icloud <app> <verb>`, for every app (no toolkit), with Mail ([mail/](mail/README.md)), Calendar ([calendar/](calendar/README.md)) and Contacts ([contacts/](contacts/README.md)) built in, and the shared sign-in's daemon and sign-in window. |
| [notes/](notes/README.md), [notes-sync/](notes-sync/README.md) | `icloud-notes` | Apple Notes in GTK4 (`icloud notes open` starts it), synced with iCloud by its engine, icloud-notes-sync (notes-sync/, in Rust, originally derived from icloud-md), which the package installs off PATH. |
| [photos/](photos/README.md) | `icloud-photos` | iCloud Photos in GTK4: browse, download, upload and delete. |
| [findmy/](findmy/README.md) | `icloud-findmy` | Find My devices in GTK4: locate, play a sound, Lost Mode, history trail. |
| [reminders/](reminders/README.md) | `icloud-reminders` | iCloud Reminders in GTK4 with Omarchy's current theme, and a systemd timer that notifies through Omarchy's notifications when a reminder falls due. |
| [mail/](mail/README.md) | `icloud-mail` | iCloud Mail in GTK4 (`icloud mail open` starts it): mailboxes, conversations, reading, archiving, writing and sending; its commands are `icloud mail`, in the icloud package. |
| [contacts/](contacts/README.md) | `icloud-contacts` | iCloud Contacts in GTK4: search, add, edit, delete and export as vCard (`icloud contacts`, in the icloud package, is its command line). |
| [calendar/](calendar/README.md) | `icloud-calendar` | iCloud Calendar in GTK4 (`icloud calendar open` starts it): day, week, month and agenda, events added, changed and deleted, and a systemd timer that notifies at each of an event's alerts. Its commands are in `icloud`. |
| [drive/](drive/README.md) | `icloud-drive` | iCloud Drive as the folder `~/iCloud Drive`, synced both ways by a background service; `icloud drive start` turns it on. |
| [session/](session/README.md), [sessiond/](sessiond/) | (in `icloud`) | The shared sign-in: the daemon and the sign-in window (sessiond/, built into the icloud package as `icloud-sessiond`), and the Rust client crate every app links (session/); `icloud auth` drives it. |

The shared sign-in's design (the daemon, its D-Bus interface, the session
files) is in [session/README.md](session/README.md#design).

## Keyboard shortcuts

Every window closes on `Ctrl+W` and quits on `Ctrl+Q`, and lists its
shortcuts on `?` and `F1` (on `F1` and `Ctrl+?` in Notes and the sign-in
window, where a text field has the keyboard); the rest is each app's own,
listed in a table in its README. Keys without Ctrl do nothing while a text
field has the keyboard.

| App | Shortcuts | In short |
|---|---|---|
| Notes | [table](notes/README.md#keyboard-shortcuts) | `Ctrl+N` new note, `Ctrl+F` search, `Ctrl+Z` / `Ctrl+Shift+Z` undo and redo, `Ctrl+B` / `Ctrl+I` / `Ctrl+K` styles, arrows walk the panes |
| Photos | [table](photos/README.md#keyboard-shortcuts) | `Ctrl+R` sync, `Ctrl+U` upload, `Ctrl+,` preferences; in the viewer `Left` / `Right`, `Ctrl+S`, `Ctrl+O`, `Ctrl+C`, `Delete` |
| Find My | [table](findmy/README.md#keyboard-shortcuts) | `Ctrl+R` refresh |
| Reminders | [table](reminders/README.md#keyboard-shortcuts) | `Ctrl+N` new reminder, `Ctrl+R` sync |
| Mail | [table](mail/README.md#the-window) | `j` / `k` move, `e` archive, `#` delete, `r` reply, `c` new message, `/` search, `L` remote images |
| Contacts | [table](contacts/README.md#keyboard-shortcuts) | `Ctrl+N` new contact, `Ctrl+E` edit, `Ctrl+F` search, `Ctrl+R` fetch |
| Calendar | [table](calendar/README.md#keyboard-shortcuts) | `d`/`w`/`m`/`a` the view, `t` today, `n` or `Ctrl+N` new event |

## Bar widget

iCloud in Omarchy's bar, one widget for all the apps: a cloud that is lit in
the bar's active colour when the Apple sign-in has to be made again (Apple
ended it, or it ran out) or reminders are due today, with their count beside
it; plain while all is well; dimmed where nobody has signed in yet.

![The widget in the bar and its card: reminders due today, devices, recent notes and photos, and the apps](preview.png)

A click drops a card from the bar, as Omarchy's own widgets do. Its first
line says the same: the sign-in when it needs you, and how many reminders
are due today (the overdue ones among them). Under it, each part only when
there is something for it:

- **The first five reminders due.** A click on a title opens that reminder
  in Reminders. The box before it completes it: the row goes at once, and
  for a few seconds a line says so with **Undo**; if iCloud could not be
  told, the row is back and the line says that.
- **Devices**, as Find My last heard of them, with how long ago that was:
  each one's name, whether it was online, and its battery, marked when it
  is under 20% and not charging. Five at most, then how many more. A click
  opens Find My at that device. The card wakes no device and asks Apple
  nothing: open Find My for a fresh look.
- **Recent notes**: the three changed last, by title, with how long ago. A
  click opens Notes at that note.
- **Recent photos**: the five newest, as small pictures. A click opens one
  in your image viewer. A photo whose preview is not on this computer yet
  is a plain tile until it has been fetched.
- **A row for each app that is installed** (Reminders, Calendar, iCloud Drive, Photos,
  Notes, Find My): a click opens the app, or for iCloud Drive its folder. A
  dot at the end of a row is the app's health: green working as it should,
  with what it holds beside it (12 open, 90 files, 1563 items, 99 notes, 4
  devices); yellow not there yet (syncing, offline, never synced, not set
  up, nobody signed in); red not working (a problem, sync turned off, a
  conflict in a note, a sign-in that ended), with a word for it beside a
  yellow or red one. An app that left iCloud for Omacloud is no longer on
  the card.

"Sign in" appears when the sign-in needs it, and opens Apple's own sign-in
window from a terminal; until then the card shows no device, note or photo.

The card shows titles of reminders and notes, names of devices and previews
of photos, and nothing else of yours: no note's text, no place, no file
name. It never asks for a password. It changes one thing, a reminder you
tick, and makes two kinds of network request: that tick (and its undo), and
the preview of a newest photo that is not on this computer yet (each photo
once, a round of them no more often than every ten minutes, and only while
signed in).

```bash
omarchy plugin add https://github.com/ferdousbhai/icloud-for-omarchy.git --enable   # add it to the bar
omarchy plugin update ferdousbhai.icloud                                            # update it
omarchy plugin remove ferdousbhai.icloud                                            # remove it
```

After an update the bar may keep running the previous version: the Omarchy shell (up to at least 4.6.0rc2) re-creates an updated plugin from code it loaded earlier ([omacom/omarchy#21053](https://github.com/omacom/omarchy/issues/21053)). If it looks or behaves unchanged, run `omarchy restart shell` once; turning the plugin off and on is not enough.

The widget only shows what the apps do: install the icloud package and at least one app
first, as [Install](#install) says; it runs the `icloud` command, so the packages of earlier releases, which had a
command for each app, show nothing. It reads two small files the
apps leave in `$XDG_RUNTIME_DIR/icloud/` and watches them, with no timer:
`session.json`, written by the sign-in daemon whenever the sign-in changes,
and `reminders.json`, written by Reminders' timer each minute (both from
version 0.15.0 on; with older packages the reminders are not counted).
It runs `icloud auth status --quiet` once as it starts, and each time
the card opens `icloud drive --quiet status`, `icloud photos --quiet
status`, `icloud notes --quiet status`, `icloud findmy list --quiet
--cached`, `icloud notes --quiet list --limit 3` and `icloud photos --quiet
list --limit 5`; none of the seven reaches the network. The files' shapes are
in [docs/CLI.md](docs/CLI.md#status-files-for-the-bar-widget), and
`tests/plugin_test.sh` runs the widget with no display on made-up data.

## Names

Each app has one name, Omarchy's way: `icloud-photos`, `icloud-notes`,
`icloud-findmy`, `icloud-reminders`, `icloud-mail`, `icloud-contacts` and `icloud-calendar` are the package, the
desktop entry, the icon, and the window's Wayland app id (Hyprland's
`class`); the command is `icloud <app>` (`icloud photos`), `icloud <app> open` opens the window, and `icloud
notes open PATH`, `icloud reminders open ID`, `icloud mail open ID`, `icloud contacts open ID` or `icloud calendar open ID` opens it at one note, reminder, conversation, contact or event. The sign-in window is the browser's
(an app window, as Omarchy's web apps are), so its app id is the browser's
own, not the daemon's. After upgrading from an earlier version: a Hyprland window rule
that matched the old class (`com.ferdousbhai.IcloudPhotos` and the like)
needs the short name instead, and a launcher that pinned or ranked the old desktop
entry sees the new one as new. The commands of earlier releases, `icloud-photos list` and the like, are gone:
[docs/CLI.md](docs/CLI.md#old-commands) has each one's new form.

## Calendar, Mail and the rest of iCloud

iCloud Mail, Calendar and Contacts are here as command-line tools, on the
same sign-in as the apps, and Mail as a window too:

- **iCloud Mail**: [`icloud mail`](mail/README.md) reads the inbox and the
  other mailboxes, searches, drafts, replies, sends, and files mail; the Mail
  window (icloud-mail) does the same with the keyboard.
- **iCloud Calendar**: [`icloud calendar`](calendar/README.md) lists the
  calendars and their events, finds and shows one, and adds, changes and
  deletes events.
- **iCloud Contacts**: [`icloud contacts`](contacts/README.md) lists,
  searches, shows, adds, edits, deletes and exports contacts, and opens
  the Contacts window.

They came from Cloudmail, Cloud Calendar and Cloud Contacts, which showed
iCloud next to Google and HEY; here each speaks to iCloud alone. Each
tool's README has a Limits section that says what it does not do.

Messages, Phone and Maps are not covered. iMessage and phone calls need an
Apple device: iCloud has no web service for them. Apple Maps' saved places
aren't available from iCloud on the web either.

## Command line and agents

Notes, Photos, Find My, Reminders, iCloud Drive, Mail, Calendar, Contacts and the shared sign-in have scriptable CLIs with one
output contract: text on a terminal, a JSON envelope when piped (`--quiet`
for the bare result), JSON errors with stable codes on stderr, and exit 0 on success, 1 on any failure;
see [docs/CLI.md](docs/CLI.md).
The installer installs the agent skill
([docs/skills/icloud/SKILL.md](docs/skills/icloud/SKILL.md)), as `icloud skill install` does:
to `~/.agents/skills/icloud`, linked
into `~/.claude/skills` for Claude Code; `icloud skill remove` removes it, and a new
release refreshes it.

- [docs/CLI.md](docs/CLI.md): the reference. Every GUI feature mapped to
  its command, the exit and error codes, each tool's notes with example
  JSON, the JSON shapes, recipes.
- [docs/skills/icloud/SKILL.md](docs/skills/icloud/SKILL.md): the short
  version to give an agent (auth, commands, safety rules), as a Claude Code
  skill; copy `docs/skills/icloud` into `~/.claude/skills/`.

Signing in is the one thing a person must do: Apple's page (password, 2FA)
opens in a window from `icloud auth sign-in`.

## Is this safe?

- **You sign in on Apple's own page**, password and two-factor code
  included, in a window opened by `icloud auth sign-in`. The apps never
  see your password.
- **What's kept** is the session cookies, in your system keyring (the
  Secret Service, e.g. GNOME Keyring). Only who is signed in and when the
  session was last checked are in a file,
  `~/.local/state/icloud-session/account.json`, readable only by you.
- **Your password is stored only if you choose to**, for Find My, which asks
  for it again from time to time: `icloud auth password add` puts it in
  your system keyring (the Secret Service, e.g. GNOME Keyring), and
  `icloud auth password delete` removes it.
- **The apps talk only to Apple**, plus OpenStreetMap for Find My's map
  tiles.
- **Notes and Photos deletes are recoverable**: a note or photo you
  delete goes to Recently Deleted in iCloud (about 30 days).
- **It's all open source**, and the packages are signed with a key whose
  fingerprint is pinned in [install.sh](install.sh).

## Install

```bash
sudo bash -c 'f=$(mktemp) && trap "rm -f $f" EXIT &&
  curl -fsSLo "$f" https://github.com/ferdousbhai/icloud-for-omarchy/releases/download/v0.18.0/install.sh &&
  echo "1c5a98d0d29da5498b092075f3c41d56c62dddeb385d3d5e2318f27dde12485d  $f" | sha256sum -c && bash "$f"'
```

Root downloads the installer to a file of its own, checks it is the file this
page was written for (its SHA-256), and runs that same file, so nothing
unchecked runs as root, and nothing can change it in between. It
installs Notes, Photos, Find My, Reminders, Mail, Contacts, Calendar and iCloud Drive (icloud-notes, icloud-photos, icloud-findmy, icloud-reminders, icloud-mail, icloud-contacts, icloud-calendar, icloud-drive) and the command line, `icloud`, with Mail, Calendar and Contacts (the icloud package, which every app pulls in). iCloud Drive syncs nothing until you run `icloud drive start`. To install only some, name them after `bash "$f"`, as in `bash "$f" icloud-photos icloud-findmy'`, or `bash "$f" icloud'` for the command line alone.

Coming from a Mac? One more script installs these, offers [Recall](https://github.com/ferdousbhai/recall-for-omarchy), then signs you in to iCloud once for all of them:

```bash
sudo bash -c 'f=$(mktemp) && trap "rm -f $f" EXIT &&
  curl -fsSLo "$f" https://github.com/ferdousbhai/icloud-for-omarchy/releases/download/v0.18.0/install-everything.sh &&
  echo "3f64b3c5165fcaf6008b8c4e1bc7ce2c7c307856a03de862999c7fa1d2def629  $f" | sha256sum -c && bash "$f"'
```

[install-everything.sh](install-everything.sh) runs each product's own installer: one release's `install.sh`, downloaded and run only if it has the SHA-256 written in the script. A file that differs is not run, and that product is reported as not installed. To install only one, name it after `bash "$f"`: `icloud` (the apps above) or `recall`, as in `bash "$f" icloud'`. At a terminal it asks one question: whether to add Recall, which searches these apps and your files by meaning. Without a terminal it asks nothing, leaves Recall out, and prints the sign in command to run as yourself. The apps' page is <https://ferdousbhai.com/icloud>.

The script ([install.sh](install.sh)) trusts the package-signing key (after
checking it against the fingerprint pinned in the script), adds the signed
`[icloud-for-omarchy]` repository on x86_64, or `[icloud-for-omarchy-aarch64]`
on aarch64, with the matching `/etc/pacman.d/<repository>.conf`
with an `Include` line in `/etc/pacman.conf`, installs an Omarchy
`pre-refresh-pacman` hook that restores the repository after
`omarchy refresh pacman`, and installs the packages (with `omarchy-pkg-add`
on Omarchy, otherwise in one `pacman -Syu`). Last, it installs the
[agent skill](#command-line-and-agents) for you, as you and in your home.
Re-running it is safe, and brings apps that were already installed up to
the repository's version. Updates then arrive with `omarchy update`.

In the app launcher they are Notes, Photos, Find My, Reminders and Contacts; searching "iCloud" finds them all. Photos saves originals straight into
`~/Pictures/<year>/<month>/`; after updating from a version that used
`~/Pictures/icloud-photos/`, its first start moves that folder's contents
up into `~/Pictures/` ([details](photos/README.md#your-files)).

### Install by hand

Rather not run a script as root? These are the same steps, one
at a time:

```bash
# 1. Download the package-signing key and check its fingerprint is
#    52130299581DAD685226900CA89CA1A6A1E74251
# These manual steps use the x86_64 repository. On ARM, use the installer above
# or replace icloud-for-omarchy with icloud-for-omarchy-aarch64 in repository/key names.
curl -fsSLO https://github.com/ferdousbhai/icloud-for-omarchy/releases/latest/download/icloud-for-omarchy-signing-key.asc
gpg --show-keys icloud-for-omarchy-signing-key.asc

# 2. Let pacman trust it
sudo pacman-key --add icloud-for-omarchy-signing-key.asc
sudo pacman-key --lsign-key 52130299581DAD685226900CA89CA1A6A1E74251

# 3. Add the signed repository
printf '[icloud-for-omarchy]\nSigLevel = Required DatabaseRequired\nServer = https://github.com/ferdousbhai/icloud-for-omarchy/releases/latest/download\n' \
  | sudo tee /etc/pacman.d/icloud-for-omarchy.conf
echo 'Include = /etc/pacman.d/icloud-for-omarchy.conf' | sudo tee -a /etc/pacman.conf

# 4. Install (on Omarchy: sudo pacman -Sy && omarchy-pkg-add icloud-notes icloud-photos icloud-findmy icloud-drive icloud-reminders icloud-mail icloud-contacts icloud-calendar)
sudo pacman -Syu icloud-notes icloud-photos icloud-findmy icloud-drive icloud-reminders icloud-mail icloud-contacts icloud-calendar
```

On Omarchy, `omarchy refresh pacman` rewrites `/etc/pacman.conf`; the
script installs a hook that adds the `Include` line back, so by hand you
would re-add it after a refresh.

On ARM, rerunning the installer removes the incompatible x86_64 repository
include, config and refresh hook before synchronizing the ARM repository.
Unsupported architectures stop before changing repository configuration.

Machines set up from earlier Notes releases, which had a repository of
their own (`[icloud-notes]`), are migrated: once `[icloud-for-omarchy]` is
added, the script removes `/etc/pacman.d/icloud-notes.conf`, its `Include`
line and its Omarchy hook.
The icloud package `replaces` icloud-session, so the next `omarchy update` swaps it for icloud; the script removes it itself before it installs, since pacman, asked nothing, would refuse the swap.
icloud-contacts is the Contacts window again: one left by releases 0.11 to 0.12 is brought up to date with the
rest, and on a machine whose 0.17.0 icloud took it away, the installer or `install-contacts.sh` puts it back.
The icloud-notes-sync package of earlier releases needs nothing from the
script: icloud-notes now carries the engine and `replaces` it, so the next
`omarchy update` swaps it out.

Every release also carries `install-everything.sh` (above) and one installer per app, `install-notes.sh`,
`install-photos.sh`, `install-findmy.sh`, `install-drive.sh`, `install-reminders.sh`, `install-mail.sh` and `install-contacts.sh`: install.sh with its default
set to that one app, generated by `bin/make-installers`. The website (not
in this repository) redirects
`https://ferdousbhai.com/icloud-<app>/install.sh` to that app's installer
in the latest release, e.g. `.../releases/latest/download/install-photos.sh`.
The apps' page is <https://ferdousbhai.com/icloud>.

To uninstall: `omarchy pkg drop <packages>`, then remove
`/etc/pacman.d/icloud-for-omarchy.conf` (`icloud-for-omarchy-aarch64.conf`
on aarch64), its `Include` line in `/etc/pacman.conf`, and
`~/.config/omarchy/hooks/pre-refresh-pacman.d/icloud-for-omarchy`
(`icloud-for-omarchy-aarch64` on aarch64).

## Layout

```
Cargo.toml, Cargo.lock   one Cargo workspace: cli, session, sessiond, notes, notes-sync, app, app/ui, photos, findmy, drive, reminders, mail, calendar, contacts
cli/                     icloud: the one command line (each app's commands mounted, their schema records), icloud-sessiond and the sign-in window's binaries
session/  sessiond/      the sign-in: client crate / daemon and sign-in window (built in cli/)
notes/                   icloud-notes: the vault, its commands (a library) and the window (its timer in notes/data/)
notes-sync/              icloud-notes-sync, the sync engine the icloud-notes package ships
app/  app/ui/            icloud-app, icloud-app-ui: what the GTK apps share (internal: no binary, in no package)
photos/  findmy/         icloud-photos, icloud-findmy: a library with their commands, and the window
drive/                   icloud-drive: the sync of ~/iCloud Drive and its service
reminders/               icloud-reminders: a library with its commands, the window and its systemd timer (reminders/data/)
mail/                    icloud-mail: a library with its commands, mounted in icloud, and the window
contacts/                icloud-contacts: a library with its commands (mounted in icloud) and the window
calendar/                icloud-calendar: a library with its commands (mounted in icloud), the window and its systemd timer (calendar/data/)
packaging/PKGBUILD       one split recipe builds all nine packages
install.sh               the one installer (per-app copies are generated at release)
bin/                     build, check, build-packages, arch-run, collect-packages, make-installers, release, verify-release; dev-install/dev-uninstall for the daemon
tests/                   the add_signed_repo hash pin; install_test.sh (installers against stubbed pacman); packaging_test.py
docs/                    the command-line reference (CLI.md) and the agent skill (skills/)
```

Each directory kept its history: the five former repositories
(ferdousbhai/icloud-session, icloud-notes-sync, icloud-photos, icloud-findmy
and icloud-notes) were imported with `git filter-repo` into their
subdirectories and merged, so `git log --follow` on a file reaches back past
the move. icloud-notes' release tags `v0.1.0`...`v0.3.8` are here as
`notes-v0.1.0`...`notes-v0.3.8`.

## Development

Needs `rust`, `sqlite`, `gtk4` and `libshumate` (findmy); the sign-in
window is the system's Chromium-family browser (Chromium, Chrome, Brave, Brave Origin or Edge, the first found). The apps talk to the icloud-sessiond
daemon over D-Bus; for development without the package, `bin/dev-install`
puts a release build of it in `~/.local/bin` with a user D-Bus activation
file (`bin/dev-uninstall` undoes it).

```bash
bin/build                       # every package; or name some: bin/build icloud-photos
bin/check                       # only what the files changed since origin/main can affect (the pre-push hook runs it so)
bin/check --all                 # everything: rustfmt, clippy, the Rust tests and Notes' black-box suite, the windows' QA scripts, the installer checks
tests/install_test.sh           # the installers alone: stubbed pacman, scratch /etc in a user namespace
cargo test -p icloud-findmy     # one crate
```

Binaries land in `target/release/`. Each app
can also run against a local fake of Apple's servers; its README says how.

notes-sync's recorded scenarios and golden corpora run with `cargo test`;
`ICLOUD_NOTES_SYNC_REGEN=1 cargo test -p icloud-notes-sync` re-records them
from the current code (see notes-sync/README.md).

## Releasing

Releases are cut from a checkout with the package-signing key in its
keyring. Native CI builds unsigned packages; signing stays on your machine:

```bash
bin/release 0.9.1
```

One suite version in `[workspace.package]` of `Cargo.toml` is inherited by
all Rust crates and the nine packages. Releases use `v<version>` tags;
older per-app tags remain historical. Development packages add
`.r<count>.<commit>` to the suite version. `bin/release` refuses a version
that is not newer than the current one, so installations always upgrade.

If `install.sh` changed since the last release, first point the install
commands in the READMEs and `docs/` at the new version and the file's new
SHA-256 (`tests/install_test.sh` says which pages). `bin/release` refuses
pages that name a release whose `install.sh` is not this one's.

`bin/release` updates that one version and the lockfile, runs `bin/check --changed`,
commits and tags, then dispatches native x86_64 and ARM CI at that commit, and
waits for the tag's own full run of the Check workflow as well.
One split `packaging/PKGBUILD` builds and tests the workspace once and emits
all nine independently installable packages. Before signing,
`bin/collect-packages` checks the complete package set, source commit,
architectures, filenames and exact suite version. Failed builds publish
nothing and leave the candidate tag for inspection.

Signing stays on the release machine. It signs each package and the
`[icloud-for-omarchy]` (x86_64) and `[icloud-for-omarchy-aarch64]` databases
with the same pinned key. Output goes to `dist/release/`, separately from
build artifacts and download caches.

After publication, CI alone runs `bin/verify-release <tag>` on both
architectures. It compares all ten published installers with the tagged
source, installs the complete suite once in a fresh Arch root, then checks
every installed version. Per-app installer behavior is covered by
`tests/install_test.sh`. Failures leave releases available for diagnosis;
retry the workflow or run `bin/verify-release v<version>` on a matching
native host with `sudo` and `arch-install-scripts`.

The client library's crates.io publication is separate: from a verified
release checkout, run `cargo publish --locked -p icloud-session` when needed.
It is never an automatic side effect of publishing the app suite.

GitHub's Ubuntu runners use `bin/arch-run` to bootstrap a disposable native
Arch chroot, without Docker. The host needs `arch-install-scripts`, `curl`,
`tar` and `zstd`. On Arch/Omarchy, install the build dependencies listed
above plus `base-devel`, `cargo` and `git`, then run
`bin/build-packages "$(uname -m)"` as a regular user. It builds committed
HEAD in scratch space and writes packages to `dist/<arch>/`.
Cargo uses available cores by default; `CARGO_BUILD_JOBS` overrides this.
CI caches downloads in `dist/cargo-<arch>/` by architecture and `Cargo.lock`;
compiled artifacts are reused within a run only. Scratch package builds omit
test debug symbols and incremental state; the chroot discards package downloads
after installing build dependencies.

The installer retains its pinned `add_signed_repo` hash as a regression
check; iCloud installer changes are tested here. Ghost no longer carries
this function, but the installers of recall-for-omarchy, cloud-mail,
cloud-calendar, keep-going, wacli, omacloud
and omacloud-bucket still carry the copy from before the primary-key pin
and the hook written as the user, and run their steps at top level rather
than from `main`. Each needs this version ported, with its own pinned hash
updated.

### The signing key

One key signs these packages and those of Cloudmail, Cloud Calendar
and Omacloud ("Omacloud (package signing)",
52130299581DAD685226900CA89CA1A6A1E74251); its fingerprint is pinned in
each installer and it lives in the releasing machine's keyring, protected by
a passphrase, with a backup kept off the machine.

Releases before October 2026 were signed with
35C47A06567940B6796B4D0F9B3C7BDF85268B31, which is no longer used. A
machine that installed from those releases trusts only the old key, so its
next update fails with "unknown trust"; running the one-liner again trusts
the current key, and it is idempotent.

## Optional Recall search

When Recall (Recall for Omarchy) is installed, search also finds things by meaning, with no extra syntax:

- **Notes:** text matches show as you type; once typing pauses, Recall ranks up to 2,000 local notes and the ones it adds appear below under "Related by meaning".
- **Photos:** on Enter, filename matches come first, then Recall's matches by meaning among the selected album's already cached thumbnails. Originals are never fetched for this. On the command line, `icloud photos search --like "red bicycle"` asks the same of the whole library's cached thumbnails, and `icloud photos previews` fetches the ones the cache lacks, when you ask it to.
- **Find My** does not use Recall.

Start a search with `~` (`~ trip to bali`) for matches by meaning alone. Without Recall (missing, incompatible, busy or warming up) search is plain text in Notes and filenames in Photos. Typing a search is the only thing that contacts Recall; requests run in the background with a bounded wait. This project does not install Recall, download embedding weights, or start its own model runtime; Recall's own service keeps one shared model cache and inference worker, and records stay on this machine.

## License

MIT, see [LICENSE](LICENSE). Third-party credits (icloud-md, node-diff3,
the mdast/micromark utilities, yaml, pyicloud) are in [NOTICE](NOTICE).
