# icloud-for-omarchy

Native iCloud apps for Omarchy/Arch — Notes, Photos, Find My, Reminders, iCloud Drive — sharing one
Apple web sign-in held by the `icloud-session` D-Bus daemon. Each app is a GUI plus a
scriptable `--json` CLI; iCloud Drive is a synced folder with a small control command; iCloud Mail, Calendar and
Contacts are command lines alone (`icloud-mail`, `icloud-calendar`, `icloud-contacts`).

This file is for working on the code. For *using* the CLIs as an agent, read
[docs/CLI.md](docs/CLI.md) (every command, JSON shape
and error code); `docs/skills/icloud/SKILL.md` is the installable skill, embedded in `icloud-session skill` (`sessiond/src/agent_skill.rs`, shared verbatim with our other product CLIs).

## Code index

Cargo workspace (`Cargo.toml`):

- `session/` — `icloud-session` client crate (`lib.rs`, `cli.rs`): talks to the daemon over
  D-Bus. Published separately to crates.io when needed and consumed by sibling repos
  (cloud-calendar pins it by git `rev`), so keep its API stable.
- `sessiond/` — `icloud-sessiond`: the daemon (`daemon.rs`), Apple auth (`apple.rs`), keyring
  (`secrets.rs`), cookies, the sign-in window (`src/bin/signin.rs`, the `icloud-session-signin` command, over
  `src/signin/`: the system's Chromium-family browser (`browser::FAMILY`, the first installed: Chromium, Chrome, Brave, Brave Origin, Edge) in a private window of its own, started by `browser.rs` and spoken to over
  the DevTools protocol on a pipe, never a port; `scripts.rs` is what runs in Apple's pages; no toolkit and no web
  engine is linked, which `tests/links.rs` holds both binaries to; `tests/signin.rs` drives that browser, which
  draws no window, against a stand-in for Apple on loopback, names it on stderr, and passes without one), D-Bus activation files in
  `data/`.
- `notes-sync/` — `icloud-notes-sync`, the Notes sync engine (Rust port of icloud-md): CloudKit
  (`cloudkit/`), Markdown (`md/`), vault (`vault/`), commands (`cmd/`). Recorded scenarios and
  golden corpora live in `tests/`; regenerate with `ICLOUD_NOTES_SYNC_REGEN=1 cargo test -p
  icloud-notes-sync`. Ships inside the icloud-notes package, not on its own.
- `notes/` — `icloud-notes`: a library, the command line, and the window. The library has no toolkit
  in it: the vault and its notes (`backend.rs`, with the save path and its guardrails), the pure rules
  behind safe sync and the merge of unsaved edits (`syncmodel.rs`), the sidebar tree (`notetree.rs`),
  the vault's lock (`lock.rs`), runs of the engine as a separate process (`engine.rs`, `sync.rs`),
  and the command line and the timer's `--sync` (`cli.rs`, `main.rs`), which print the bytes the Qt
  app that came before printed (`json.rs` is QJsonDocument's layout, `files.rs` its text decoding).
  Started with `open`, no command, or a first word that is none, the `icloud-notes` binary runs
  `icloud-notes-app` (`icloud_app::cli::app_binary`: `/usr/lib/icloud-notes/` in the package, beside it in a
  cargo build); so does `export-pdf`, which lays out a page. The window is that
  binary (`src/bin/app/`, GTK 4 on omui behind the default `ui` feature, so the command line links
  no GTK), one per vault (its GApplication id; with no session bus, an app lock beside the vault's),
  keeping its layout in `$XDG_CONFIG_HOME/icloud-notes/window.json`; `dev/preview.sh` takes pictures of it on a seeded
  vault and the stub engine. `tests/blackbox/` holds the binary to its behaviour: the command line
  driven as a separate process, the window on a Broadway display of the test's own, whichever binary
  `ICLOUD_NOTES_BIN` names (`bin/check`, CI and the PKGBUILD's `check()` name the one cargo built;
  without the variable the tests fail, unless `ICLOUD_NOTES_BLACKBOX=skip` leaves them out of a local run). `tests/fixtures/syncmodel.json` pins what no command
  reaches (the merge of unsaved edits, the sidebar tree) as calls and the answers the Qt app's C++
  gave (`tests/syncmodel.rs`); `tests/backend.rs` holds the window's save path and search,
  `tests/cli.rs` what the binary links and hands to the app.
- `app/` — `icloud-app`, what the GTK apps share (Notes, Photos, Find My, Reminders, and Cloud Contacts by git), with no GTK in it: the command lines'
  helpers on top of `icloud_session::output` (`cli.rs`: confirm, the "or Sign In in the app" hint,
  `session_failure`, warnings, name folding, the launcher that turns `icloud-<app> open` or no command
  into `icloud-<app>-app` (and `open ID` into `icloud-<app>-app open ID`), found in `/usr/lib/icloud-<app>/` or beside the command), an app's data directory, its `flock` and JSON files replaced whole
  (`store.rs`), the items a command showed, said to Ghost (`sources.rs`), the lazily connected `SessionTransport` (`transport.rs`), and what the apps'
  `tests/cli.rs` share (`testing.rs`, feature `testing`, dev-dependencies only). `app/ui/` —
  `icloud-app-ui`, the GTK half: `application`, omui's with the app's catalogs and app/ui's registered (omui
  gives every window the app's short name as its Wayland app id; `name_window` is `omui::name_window`, kept for
  callers), the catalog test (`catalog_check`), the sign-in banner (`banner.rs`, with Find
  My's password ask, translated, its strings in `app/ui/src/i18n/en.json`), and feature `qa`, which turns on
  omui's scripted QA (whose `language`, `close` and `picker` commands the scripts use); drawn by
  [omui](https://github.com/ferdousbhai/omui), whose `main`, `background` and `hold` the windows take. Both are internal: no binary, in
  no package. Put here what two or more of the apps would otherwise copy. Not here: anything
  every iCloud tool shares, GTK app or not (that is `icloud-session`, whose API is frozen), what
  one app alone needs (it stays in that app), and any GTK in `icloud-app` itself, not even
  behind a feature: the command lines link it, a debug build shares generic code between the
  modules of one crate, and each app's `the_command_line_binary_does_not_link_gtk` test fails
  when GTK reaches them. Only the `*-app` binaries use `icloud-app-ui`.
- `photos/`, `findmy/`, `reminders/` — one crate per app: a library, a GTK-free CLI
  binary (`src/main.rs` + `cli.rs`), and the GTK window as a separate `*-app` binary
  (`src/bin/app/`; Photos keeps its UI in `src/ui/` + `app.rs`): plain GTK 4 with omui's look,
  Omarchy theme, icons and widgets (a git dependency pinned by `rev` in the workspace
  `Cargo.toml`), which must not load libadwaita (their `tests/cli.rs` check, and the PKGBUILD's
  `_check_links` for the release binaries). Each app's `dev/preview.sh` takes pictures of its
  window on the fake, in a nested compositor, and its `dev/qa/*.jsonl` drive the window headless
  through omui's scripted QA (feature `qa`, which release builds leave off), run by `bin/qa`,
  which says what they cannot reach (a script's `<name>.args` are the arguments its window starts with). Each has a fake Apple server
  under `examples/` (selected with `ICLOUD_SESSION_MOCK=1 ICLOUD_SESSION_MOCK_URL=…`) and CLI
  tests in `tests/`.
- `photos/` — besides the above: `cloudkit.rs` is the web service (its header says where each shape comes from;
  `Details` is what a CPLAsset says of an item beyond its date, each field verified on the real service or marked
  not), `bplist.rs` reads the binary property lists two of those fields are, `catalog.rs` keeps it all in SQLite
  (`Catalog::search` is `list` and `search`; a column added later goes in `DETAIL_COLUMNS`, which makes the next
  sync a full listing so that items already here gain it). The `search` command goes only by what iCloud sends
  (`--near NAME` asks Lastbook's `lastbook place` where a named place is, `place.rs`: no list of places here); the
  window's search field (`recall_client.rs`, the window's, a shared-support copy that stays byte for byte) and
  `search --like` (`recall.rs`, in the library) also ask Recall, where it runs, about the cached thumbnails: both
  hand it the same records (`recall::record`) under one collection over its socket, and Recall is never told a
  folder, started or configured from here; `previews` fills the cache when the owner asks. No model, OCR, geocoder or list of places belongs in this crate.
- `reminders/` — `icloud-reminders`, built like Photos and
  Find My: a library, a GTK-free CLI (`src/main.rs` + `cli.rs`) and the window as `*-app`
  (`src/bin/app/`), with a fake Apple server in `examples/`. It speaks CloudKit
  (`cloudkit.rs`, container `com.apple.reminders`) and has the systemd timer that syncs and sends
  due-time notifications (`data/`, `notify.rs`; `watch.rs` is `icloud-reminders watch`, the same moment as JSON lines for a program, read-only), `shown.rs` is `list` and `show` (the reminders the cache holds, or the files' once the reminders left iCloud, read only, with the ids `open` takes), and `folder.rs` keeps the reminders as Markdown
  checklists in `~/Documents/Reminders` for what only carries files (Syncthing to a phone), from
  the same timer with no command to turn it on: read its header before changing how lines are matched to
  reminders or what a file may delete. It was away from 2026-10-13 to 2026-11-13 as the iCloud half of
  Cloud Tasks; do not add a second provider beside iCloud here; another service may only be
  imported from. A Contacts window was here from 2026-11-13 to 2026-11-18 and became
  [Cloud Contacts](https://github.com/ferdousbhai/cloud-contacts) (iCloud and Google together), which
  links `icloud-session`, `icloud-app` and `icloud-app-ui` from this repository by git `rev`: keep
  their APIs in mind when changing them. Its iCloud half is back as `contacts/`, a command line (below).
- `drive/` — `icloud-drive`: keeps `~/iCloud Drive` in sync both ways. No window: a library
  (`remote.rs` the Drive web API behind a trait, `plan.rs` the pure sync rules, `engine.rs`,
  `state.rs`, `local.rs`; `shown.rs` the files as `list` and `show` give them, from the folder and the last listing of
  iCloud in the state, read only), the `icloud-drive` command (`status`, `sync`, `start`, `stop`, `leave`, and `list`,
  `show`, `open` by a file's path below the folder; `open` brings a file that is only in iCloud with
  `Engine::fetch_one`, one download carried out as a sync's is, under the sync's lock, and never a sync; `tests/cli.rs` runs the built command on a scratch home) and a
  systemd user service in `data/`, off until `icloud-drive start`. `tests/sync.rs` runs the engine
  against an in-memory Drive that mirrors what was measured of the real one; read the notes at the
  top of `remote.rs` before changing how changes are detected.
- `mail/`, `calendar/`, `contacts/` — `icloud-mail`, `icloud-calendar`, `icloud-contacts`: iCloud Mail, Calendar and
  Contacts from the command line, for the owner and for an agent that works through a shell. A library and one
  GTK-free binary each, no window, no timer, no desktop entry. They are the iCloud halves of Cloudmail 0.9.0, Cloud
  Calendar 0.5.0 and Cloud Contacts 0.5.5, moved here on 2026-12-06 when those products stopped mixing iCloud with
  Google and HEY: do not add a second provider, an account to link, a merge across services or a window to them.
  Each reaches icloud.com's own web service through `icloud_session::Session` (the file that speaks to it has a
  header saying where every request shape comes from: read it before changing a request), prints the shared
  contract, says what it showed where `GHOST_SOURCES` asks, and has `open ID`, which checks the id and opens
  icloud.com's page for the app in the desktop's browser (`xdg-open`, a stand-in on `PATH` in the tests). Each
  crate's `README.md` is its reference, installed as the package's doc, with a Limits section that must stay true.
  `tests/cli.rs` runs the built binary in icloud-session's mock mode against a fake of the web service.
  - `contacts/` — `api.rs` (the `contacts` web service), `model.rs` (a card kept whole as iCloud sent it, and
    `Change`s applied to a copy), `service.rs` (fetch, writes, the 412 and 420 retries), `store.rs` (the one thing
    kept: `cache.json` under `~/.local/share/icloud-contacts`, which the writes' tokens and `--cached` need),
    `vcard.rs` (`export`), `cli.rs`. `examples/fake_contacts.rs` is the fake; `tests/model.rs` is the random-edit
    suite (`--deep`).
  - `calendar/` — `icloud.rs` (the `calendar` web service: reads, add, change, delete; its header says how established
    each request is, the change least of all), `ids.rs` (an event is `<pGuid>/<guid>`, an occurrence
    `<pGuid>/<guid>~<start>`), `types.rs`, `time.rs` (days, times and lengths as typed, in this computer's zone, never
    a pinned one), `watch.rs` (`icloud-calendar watch`: an event reaching a lead time, as JSON lines, state in memory),
    `render.rs`, `cli.rs`. It keeps nothing on disk. Repeating events are read-only on purpose. `tests/fake/mod.rs` is
    the fake and `tests/bin/xdg-open` the stand-in `open` runs in the tests (a file with its executable bit, not a link).
  - `mail/` — `service.rs` (iCloud Mail's web services, `mcc` and `mccgateway`: lists, search, a thread, flags and
    moves, sending, drafts, attachments), `mail.rs` (reading and sending commands), `drafts.rs`, `search.rs` (the
    refinements, a field a request), `attach.rs`, `address.rs`, `text.rs`, `types.rs`, `open.rs` (a thread's or a
    draft's id by its shape), `sources.rs`, `watch.rs` (`icloud-mail watch`: Inbox threads as mail comes in, as JSON
    lines), `render.rs`, `cli.rs`. It keeps nothing on disk. `compose`, `reply` and `draft send` send at once: the
    skill tells an agent to draft by default, and that wording must stay. `tests/support/mod.rs` is the fake.
- `packaging/PKGBUILD` — one split recipe for all nine packages, built and tested together. Each package ends with
  `_check_links`, which refuses a binary linking a library the package does not name there, or needing a glibc above
  `_glibc_ceiling`: one build is installed on every Omarchy ring, where the libraries are older than the builder's, so
  a new library is named only if its soname is the same on all of them (never OpenSSL, Qt or libadwaita) and the
  package's `depends` bring it. `install.sh` — the signed-repo installer. `install-everything.sh` — iCloud on
  Omarchy in one run, a release file like `install.sh`: it runs the pinned installers of Cloudmail, Cloud Calendar,
  Cloud Contacts, this suite and (when asked for) Recall, then one iCloud sign-in and each app's link to it. No
  repository or signing logic of its own.
- `bin/` — `build`, `check` (with `check-changed`, its `.rules` and `.cases`, and `test-check-changed`: what `--changed` runs), `qa` (the windows' QA scripts, headless), `check-shared-support` (vendored copies shared with sibling repos; this repo holds the canonical checker and its test, `tests/test_shared_support.py`; see `SHARED_SUPPORT.md`), `build-packages <arch>` (native Arch build), `arch-run` (disposable CI/verification chroot), `collect-packages`,
  `make-installers`, `release`, `verify-release`, `dev-install`/`dev-uninstall` (puts a release
  sessiond in `~/.local/bin` with a user D-Bus activation file).
- `manifest.json`, `plugin/` — the bar widget, an Omarchy shell plugin (Quickshell QML) installed from this
  repository with `omarchy plugin add`, in no package: `Widget.qml` (what it reads and runs, at its top), `Card.qml`,
  `open.sh`, `signin.sh`, `i18n/en.json`. It watches the two status files the background processes leave through
  `icloud_app::bar` (`app/src/bar.rs`; written in `sessiond/src/daemon.rs` `announce` and `reminders/src/bar.rs`,
  shapes in docs/CLI.md): keep those to counts, flags, times, ids and a few short one-line strings. As its card opens
  it reads what the apps keep on this computer (`status`, `icloud-findmy devices --cached` from
  `findmy/src/seen.rs`'s `devices.json`, `icloud-notes list --limit 3`, `icloud-photos list --limit 5`); what it
  sends to iCloud is a ticked reminder (`icloud-reminders done|undone ID`) and a missing preview
  (`icloud-photos thumb ID`, each once, a round no more often than every ten minutes, both held across a shell
  that starts again by the one file it writes, `widget-thumbs.json` beside the status files). An item is opened by
  `open.sh <app> <id>`, which runs the app's own `open ID`. Everything it reads is untrusted: plain text only,
  bounded, an id checked for its shape in the widget and again in `open.sh`, and never part of a line a shell reads. `tests/plugin_test.sh` runs it with no display
  on stand-ins (`tests/plugin/`) and made-up data, then on the Omarchy shell's own components where there is one;
  `tests/plugin/preview.sh` draws a picture of it the same way; `preview.png` at the root is that picture, the one
  the README shows and the plugin marketplace reads (a file, never a link; made-up data only).
- `tests/` — installer tests (`install_test.sh`, stubbed pacman in a user namespace),
  `packaging_test.py`, and the pinned hash of `add_signed_repo`.

## Commands

```sh
bin/check                      # as `bin/check --changed`: only what the files changed since origin/main can affect
bin/check --changed [BASE]     # only the groups of checks the files changed since BASE can affect (default: since origin/main), by bin/check-changed.rules; says which first, `--list` says it and runs nothing; in doubt, or with CHECK_ALL=1, everything (the pre-push hook, and CI on a push to main)
bin/check --all                # everything routine: rustfmt, clippy -D warnings, all Rust tests, Notes' black-box suite, the QA scripts, installer + packaging tests (a release's package build runs the same but the QA scripts)
bin/check --deep               # everything plus the random-exploration suites (#[ignore = "deep: ..."]): bug hunting after big changes, not every push
bin/build [icloud-photos ...] # release binaries into target/release/
cargo test -p icloud-findmy   # one crate
cargo fmt --all               # max_width = 120 (rustfmt.toml)
bin/build-packages "$(uname -m)" # native Arch packages; no Docker
```

Build deps: rust, sqlite, gtk4, libshumate (findmy). Run deps beside them: a Chromium-family browser, whichever the
owner has (the sign-in window; an optional dependency of the package, never a required one, which would install a
browser the owner removed; its tests in `sessiond/tests/signin.rs` drive the same one, and say so and pass where
there is none, as in CI and the package build). Notes' window tests run gtk4's `gtk4-broadwayd`. GitHub's Ubuntu runners use `bin/arch-run` with `arch-install-scripts` to build
in a disposable native Arch chroot; local package builds run directly as a regular
Arch user. Release installer checks also use fresh chroots, never the host.
CI: every push runs `.github/workflows/check.yml`, which is `bin/check` in an Arch container (as a regular
user, with `CI` set, so Notes' black-box suite cannot be skipped) plus the installer and packaging tests on the
runner itself, where user namespaces work. A push to main is checked with `--changed` against the commit main was at
(when that commit's own run passed), and the run's summary names what it skipped; a tag, another branch, a run started
by hand and main every night are checked in full, and `bin/release` publishes only once the tag's own full run has
passed. `--changed` goes by one table, `bin/check-changed.rules` (path patterns to groups of checks; a path with no
line runs everything): a new crate, a file one crate reads from another's folder, or a script a test runs needs its
line there and an example in `bin/check-changed.cases`. `bin/check-changed` and `bin/test-check-changed` are the
sibling repositories' own, byte for byte; `tests/check_changed_test.py` holds the table to `cargo metadata`. On a release, `.github/workflows/packages.yml` runs fmt, the installer
(which syntax-checks the scripts) and packaging tests, then native x86_64/aarch64 package builds.

## Conventions and gotchas

- CLI contract, shared by every tool (Rust: `session/src/output.rs` — `OutputFlags`, `Response`,
  `CliError`, the shared hints and `session_failure`/`http_failure`; Notes mirrors it in
  `notes/src/cli.rs`): text on a terminal, the envelope `{"ok":true,"data","summary","meta"?}`
  when piped or with `--json`; `--styled`, `--quiet` (data only), `--ids-only`, `--count`, combinable
  (ids-only > count > quiet > json > styled). Failures are `{"ok":false,"error":{"code","message",
  "hint"?}}` on one line of stderr in machine modes, `error:`/`hint:` on stderr in text mode, so stdout
  only ever holds a result; remediation goes in `hint`. Exit codes are Omarchy's: 0 on success, 1 on any
  failure (`icloud_session::cli::EXIT_ERROR`; the old `EXIT_USAGE`/`EXIT_SIGN_IN`/`EXIT_NOT_FOUND`/
  `EXIT_UNAVAILABLE` are deprecated aliases of 1, kept for the crates pinned by `rev`): the stable JSON
  `code` is what tells failures apart, so nothing in the repository branches on an exit number. A program
  that runs one of the tools reads the error with `icloud_session::output::error_line(stderr)`. Data plus
  exit 1 (`Response::exit`) for partial failures and signed-out `status`.
  `push --dry-run` and `diff` report their changes and exit 0. Nothing prompts outside text mode on
  a TTY. New commands must follow this and be added to docs/CLI.md and the skill.
- A command that shows items says so where `GHOST_SOURCES` names a file (`icloud_app::sources`, `app/src/sources.rs`):
  a line an item it listed or showed in full, appended, for Ghost to draw as cards under its answer (Ghost's
  CONTRACTS.md, "Sources"). Today `icloud-notes` `list`, `search`, `read`, `icloud-photos` `list`, `search`, `info`, `thumb`,
  `download ID`, `icloud-reminders` `list`, `show`, `icloud-drive` `list`, `show`, `icloud-contacts` `list`, `search`,
  `show` (and an `export` of named contacts to stdout), and the listing, searching and reading commands of
  `icloud-mail` and `icloud-calendar` (each README names them). A new command that lists or shows
  a note, a photo, a reminder or a Drive file calls `sources::say` with the id its own commands take; one that creates,
  changes, deletes, uploads, syncs, opens or reports a status does not. Shapes in docs/CLI.md, "Other conventions".
- The id a line records is the one `<command> open <id>` takes, as one argument: Ghost's bar runs exactly that for a
  card of the item. Mail, Calendar and Contacts, which have no window, open icloud.com's page for the app in the browser. Notes and Reminders show it in the window (`icloud_app::cli::open_app_at` hands the window's
  binary `open` and the id; the window's `app.show-note` / `app.show-reminder` action is what a second launch sends
  the one already open), Photos and Drive open the file in the desktop's program for it. The command checks the id
  (not written as one: `usage`; none has it: `not_found`; neither opens anything) and the window checks what it is
  handed again, with the same function (`icloud_notes::cli::note_id`, `icloud_reminders::shown::valid_id`), or
  `icloud-reminders-app open X` would run the command line, which runs the app again. `open` alone stays the window.
  Each window's `dev/qa/open.jsonl` starts it with `open.args` and sends the action.
- No app signs in by itself: everything goes through icloud-sessiond. Tests never touch the real
  account; use the fakes.
- The sign-in window holds the whole web session while it is open. Keep what `sessiond/src/signin/browser.rs`
  lists at its top: a private (incognito) window, so no file holds the session; a mode-700 profile under
  `$XDG_RUNTIME_DIR`, removed; the DevTools protocol on a pipe, and a browser that listens on a TCP port refused
  (the owner's flags file, `chromium-flags.conf` or the other browsers' own, may name one, so it is not read); the password and the cookies on stdin and
  the pipe only, never an argument, a file or a line of the log. Never run `icloud-session-signin` in a test or to
  try something: it opens Apple's real page in a window on the desktop. `icloud_sessiond::signin::run` takes the
  stand-in's `Site` and `Display::Hidden`.
- One suite version in `[workspace.package]` of `Cargo.toml` is inherited by every Rust crate
  and package. `bin/release <version>` tests, tags `v<version>`, dispatches native CI and signs
  locally; published-install verification runs only in CI. Do not release unless asked.
  Versions must increase (`bin/release` refuses otherwise); historical per-app tags remain untouched.
  crates.io publication is a separate explicit `cargo publish --locked -p icloud-session`.
- The installer pins `add_signed_repo` in `tests/add_signed_repo.sha256`; update the hash
  deliberately when changing the function. Ghost has removed its old copy.
- No page pipes a download into a shell. The install command in the READMEs and the skill downloads one release's
  `install.sh`, checks its SHA-256, then runs it; `tests/install_test.sh` holds every page to this tree's `install.sh`.
  Nor does an installer, in a comment or in what it prints (the same test); for another project it prints the
  address of that project's install page, never a command or a version and hash of its installer.
  A change to `install.sh` moves the pages to the version that will carry it and the new SHA-256, in the same
  commit; `bin/release` refuses pages naming a release whose `install.sh` is another. `install-everything.sh` is
  held the same way, by its own version and SHA-256 in `README.md`.
- `install-everything.sh` runs other projects' installers as root, so each line of its table names one release's
  `install.sh` (never `latest`) and the SHA-256 that file must have; a file that differs is not run. Its `icloud`
  line is this tree's `install.sh` at the release the pages name (the test holds it): a change to `install.sh` moves
  that line too, and so the README's pin of `install-everything.sh`. A release of Cloudmail, Cloud Calendar, Cloud
  Contacts or Recall obliges nothing here: the pinned installer of their earlier release still installs their newest
  packages (it adds the repository at `latest`). Move a line only to take up a changed `install.sh` of theirs (its
  version and SHA-256 are in that project's README, checked there against its own tree; download the release file
  and hash it rather than copy), or when the pinned release is withdrawn. Moving one changes this file, so the
  README's command for it moves to the next version and the new SHA-256, and takes effect with that release.
- The Notes, Photos, Find My and Reminders windows hold omui's Strata-derived
  code and Lucide icons: a change of the omui `rev` keeps `NOTICE` (installed by the PKGBUILD) true.
- `/target`, `/dist` and makepkg dirs are gitignored build output.
