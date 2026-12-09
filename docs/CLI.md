# The command line: every GUI feature, and how the commands agree

Every iCloud app here can be driven from a terminal or by an agent, with no
window and no display, through one command: `icloud <app> <verb>`. This page
fixes its grammar, maps each thing a person can do in a window to the command
that does it, and fixes the conventions every command shares.
[App by app](#app-by-app) has each app's defaults and caveats with example
output, [Recipes](#recipes) the common tasks, and [Every command](#every-command)
each command's options, effect, output and error codes, generated from
`icloud schema`. The agent skill ([skills/icloud/SKILL.md](skills/icloud/SKILL.md),
`icloud skill install`) is the short version for an agent.

| Command | Package | What it drives |
|---|---|---|
| `icloud auth <verb>` | icloud | the one Apple sign-in every app uses (the `icloud-sessiond` D-Bus daemon and its sign-in window) |
| `icloud notes <verb>` | icloud (the window and the engine: icloud-notes) | Notes: the vault `~/Documents/Notes`, its rules and its lock |
| (`icloud-notes-sync`) | icloud-notes | the sync engine under Notes, installed off PATH at `/usr/lib/icloud-notes/icloud-notes-sync`; reached through `icloud notes`, run directly only for development |
| `icloud photos <verb>` | icloud (the window: icloud-photos) | Photos: catalog, downloads and exports, uploads, deletes; `leave` hands the library folder to Omacloud for good |
| `icloud findmy <verb>` | icloud (the window: icloud-findmy) | Find My: devices (also as last heard, with no request), locate, sound, Lost Mode, history |
| `icloud reminders <verb>` | icloud (the window and the timer: icloud-reminders) | Reminders: `list`, `search` and `show` (the reminders this computer holds), `add`, `edit` and `delete` (one reminder, in iCloud at once), `lists` (the reminder lists), `sync` (iCloud and the Markdown lists in `~/Documents/Reminders`); `background` is its notification timer; `leave` hands the folder to Omacloud for good |
| `icloud drive <verb>` | icloud (the service: icloud-drive) | the sync of the folder `~/iCloud Drive`: status, a sync now, on and off; `list`, `search`, `show` and `open` name its files and open one (no window) |
| `icloud mail <verb>` | icloud (the window: icloud-mail) | iCloud Mail: the Inbox, the Archive and Sent, a refined search, a thread and its attachments, drafts, replying and sending, read marks, archive and trash, and `watch` for a program that waits for mail; it asks iCloud each time and keeps nothing |
| `icloud calendar <verb>` | icloud (the window and the timer: icloud-calendar) | iCloud Calendar: the calendars, the events of a range, a search, one event in full, adding, changing and deleting an event, `open` (the window), and `watch` for a program that waits for events; it asks iCloud each time; `background` is its notification timer |
| `icloud contacts <verb>` | icloud | iCloud Contacts: list, search, show, add, edit, delete and export contacts, straight in iCloud, with a cache of the last fetch on this computer; `open` starts the window (icloud-contacts) |

`icloud` is one program, `/usr/bin/icloud` in the icloud package, built from
every app's library; it links no GTK, and `--help` needs no display. The
windows of Notes, Photos, Find My, Reminders, Mail, Contacts and Calendar are separate programs their
packages install off `PATH`, as `/usr/lib/<name>/<name>-app`
(`/usr/bin/<name>-app` is kept as a link to it), where `<name>` is the app's
one name: its package, desktop entry, icon and window (Wayland app id,
Hyprland's `class`). `icloud <app> open` starts the window (what the desktop
entries run), and `open` with an item's id opens that item, and is what a
card of the item runs (Ghost, and the bar widget's card): `icloud notes open
Groceries.md`, `icloud reminders open ID`, `icloud contacts open ID`, `icloud findmy open ID` and
`icloud mail open ID` show the note, the reminder, the contact, the device or the
conversation (a draft: in a composer) in the window, which comes forward and
moves to it when it is open already (without the icloud-mail package, `icloud
mail open` opens icloud.com's Mail in the browser instead); `icloud photos open <id>` opens one
photo in the default app (`--medium` without an id is a `usage` error), and
`icloud drive open PATH` one file, iCloud Drive having no window; `icloud
calendar open ID` shows the event in the Calendar window (icloud.com's Calendar
in the browser where that window is not installed). The id is the one the app's `list` prints and its
line of `GHOST_SOURCES` records. What is not written as an id is a `usage`
error and an id nothing has is `not_found`; both exit 1 and open nothing.
`icloud open <app>:<id>` is the same with the app in the one argument.

Mail, Calendar and Contacts are command lines with a window each: the iCloud halves of
Cloudmail, Cloud Calendar and Cloud Contacts, which showed iCloud beside
Google and HEY, moved here so that one set of commands reaches everything in
iCloud. Nothing of the other services came with them: no accounts to link,
no merged lists. Each has its reference in its own README
([mail](../mail/README.md), [calendar](../calendar/README.md),
[contacts](../contacts/README.md)), with what it cannot do under Limits.

## The grammar

One command, `icloud`, reaches every app. Every line has the same shape:

```
icloud [OUTPUT FLAGS] <app> [APP OPTIONS] <verb> [ARGS]          the app's main thing
icloud [OUTPUT FLAGS] <app> [APP OPTIONS] <noun> <verb> [ARGS]   another kind of thing in the app
icloud open <app>:<id>                                           any item, by one argument
icloud schema [PATH] [--markdown]                                every command, as data
icloud skill [show|install|remove]                               the agent skill
icloud leave [APP...]                                            every app's `leave` at once
```

| App | Main thing (`icloud <app> <verb>`) | Other things (`icloud <app> <noun> <verb>`) |
|---|---|---|
| `auth` | the Apple sign-in | `password` (the one Find My may answer with) |
| `mail` | a thread | `draft`, `attachment`, `address` |
| `calendar` | an event | `calendar` |
| `contacts` | a contact | |
| `notes` | a note | `folder`, `attachment` |
| `reminders` | a reminder | `lists` (the reminder lists: `list` is the verb) |
| `drive` | a file of `~/iCloud Drive` | |
| `photos` | a photo or video | `album` |
| `findmy` | a device | |

**Verbs.** A verb means the same thing in every app, and an app has it
wherever the thing it names exists:

| Verb | Means | Effect |
|---|---|---|
| `list` | the things, newest or soonest first, filtered by options | reads |
| `search` | the things matching words (and the app's refinements) | reads |
| `show` | one thing in full, by the id `list` printed | reads |
| `add` | make a new one | writes |
| `edit` | change one (only what the options name changes) | writes |
| `delete` | remove one (to a Trash or Recently Deleted where the app has one) | deletes |
| `open` | the window at it, or the file in its program, or icloud.com in the browser | reads |
| `watch` | stay running and print one JSON object a line as things happen | reads |
| `status` | the state of the sign-in, the sync, the cache | reads |
| `sync` | bring this computer and iCloud in step now | writes |
| `export` | write a thing out to a file (a PDF, a vCard, an original, an attachment, a message's `.eml`) | reads |

An app keeps a verb of its own only for an act no shared verb names:
`mail send`, `mail reply`, `mail forward`, `mail draft send`; `notes resolve`, `recover`,
`revert`, `history`, `diff`, `clone`; `photos undelete`, `copy`,
`wallpaper`, `config`, `prune`; `findmy locate`, `sound`, `lost-mode`,
`history`, `prune`; `drive start`, `stop`; `auth sign-in`, `sign-out`,
`validate`; and `leave` in each app that can leave iCloud for Omacloud.
Commands a timer or a service runs (`notes background`, `reminders
background`, `drive run`) are hidden from `--help` and listed by `icloud
schema` with `"hidden": true`; they are not for people.

**Flags.** The same name means the same thing everywhere it appears:

| Flag | On | Means |
|---|---|---|
| `--json`, `--styled`, `--quiet`, `--ids-only`, `--count` | every command, anywhere on the line | the output mode ([Output modes](#output-modes)); the JSON envelope is the default when stdout is not a terminal |
| `--limit N` | every `list` and `search` | at most N items on this page (each command's default is in its `--help`) |
| `--page-token T` | every `list` and `search` | the page after the one whose `meta.next_page_token` was T; a token from another command or other options is `usage` |
| `--all` | every `list` and `search` | follow the pages up to 1000 items; when more remain, `meta.next_page_token` is set and the summary says so |
| `--dry-run` | every command that writes, deletes or sends | print what would be sent or changed (`data.dry_run: true`) and change nothing; exit 0 |
| `--yes` | every command that deletes or sends | do it without asking. Without it a terminal asks; anywhere else the command refuses with `usage` and the hint says to pass `--yes` |

`meta.next_page_token` is absent on the last page. A token is opaque: pass
it back unchanged with the same command and options.

**Sending mail is like deleting.** `mail send`, `mail reply`, `mail forward` and `mail draft
send` need `--yes` (or a yes at a terminal), as a `delete` does: an agent
drafts (`mail draft add`) unless the person asked for the message to be
sent, and passes `--yes` only then.

**Ids.** Every id a command prints is taken by `show`, `open` and the other
verbs of its app. `icloud open <app>:<id>` opens any of them: the app's name,
a colon, and the id exactly as printed (`icloud open notes:Groceries.md`,
`icloud open mail:draft:77`): the first colon ends the app's name. The lines
a command adds to `GHOST_SOURCES` carry `"app":"icloud"` and that same
`"id":"<app>:<id>"`, so a card runs `icloud open <id>`.

**One envelope, one set of errors.** Every command prints the envelope of
[Output modes](#output-modes), fails with the error object of
[Errors](#errors) and exits 0 or 1 ([Exit codes](#exit-codes)). A usage
error's hint is ``run `icloud <app> <verb> --help` ``. `icloud schema`
lists each command's codes.

**Schema.** `icloud schema` prints every command as JSON: its path
(`mail.draft.add`), what it does, its arguments and options (name, type,
whether required, default, allowed values, what it is), whether it reads,
writes, deletes or sends, whether it needs the sign-in, the shape of its
`data` and `meta`, and its error codes. `icloud schema mail.list` prints
one, `icloud schema --markdown` the same for a person. It is made from the
parser itself and one record a command (`cli/src/schema.rs`, the records in `cli/src/records/`), and a test
fails when a command has no record, a record names no command, a command
that writes lacks `--dry-run`, one that deletes or sends lacks `--yes`, or a
`list`/`search` lacks the paging flags.

## Old commands

Until the `icloud` command, each app had a program of its own. Those names are gone, not kept as aliases: a script
that runs one fails with "command not found". Each old command and the one that does its work now (the options
not named stay as they were):

| Old | Now |
|---|---|
| `icloud-session status`, `sign-in [--no-wait]`, `sign-out`, `validate` | `icloud auth status`, `auth sign-in [--no-wait]`, `auth sign-out`, `auth validate` |
| `icloud-session authorize-find-my` | `icloud auth sign-in --find-my` |
| `icloud-session set-password`, `forget-password` | `icloud auth password add`, `auth password delete --yes` |
| `icloud-session skill [install\|remove]` | `icloud skill show\|install\|remove` |
| `icloud-session leave` | `icloud leave` |
| `icloud-notes` (no command), `icloud-notes open [NOTE]` | `icloud notes open [NOTE]` |
| `icloud-notes status`, `list`, `search`, `delete`, `sync`, `clone`, `history`, `diff`, `resolve`, `recover`, `leave` | `icloud notes` and the same verb (`list` and `search` page; `resolve --all` is `--keep`) |
| `icloud-notes read NOTE` | `icloud notes show NOTE` |
| `icloud-notes new TITLE` | `icloud notes add TITLE` |
| `icloud-notes write NOTE` | `icloud notes edit NOTE --body\|--file\|--stdin` |
| `icloud-notes rename NOTE TITLE`, `move NOTE FOLDER`, `toggle NOTE LINE` | `icloud notes edit NOTE --title TITLE`, `--folder FOLDER`, `--toggle LINE` |
| `icloud-notes attach NOTE FILE`, `detach NOTE FILE` | `icloud notes attachment add NOTE FILE`, `attachment delete NOTE FILE` |
| `icloud-notes folders`, `new-folder`, `rename-folder`, `delete-folder` | `icloud notes folder list`, `folder add`, `folder edit`, `folder delete` |
| `icloud-notes export-pdf NOTE` | `icloud notes export NOTE` |
| `icloud-notes pull`, `push` | `icloud notes sync --only pull`, `sync --only push` |
| `icloud-notes restore NOTE` | `icloud notes revert NOTE` |
| `icloud-notes --sync` (the timer) | `icloud notes background` (hidden) |
| `icloud-photos` (no command), `open [ID]`, `status`, `sync`, `list`, `search`, `previews`, `copy`, `wallpaper`, `delete`, `config`, `leave` | `icloud photos` and the same verb |
| `icloud-photos albums` | `icloud photos album list` |
| `icloud-photos info ID` | `icloud photos show ID` |
| `icloud-photos download ID...\|--all` | `icloud photos export ID...\|--all` |
| `icloud-photos thumb ID [--out PATH]` | `icloud photos export --thumb ID [--out PATH]` |
| `icloud-photos upload FILE...` | `icloud photos add FILE...` |
| `icloud-photos restore ID...` | `icloud photos undelete ID...` |
| `icloud-photos prune-cache` | `icloud photos prune` |
| `icloud-photos sign-in` | `icloud auth sign-in` |
| `icloud-findmy` (no command), `open [ID]`, `locate`, `lost-mode`, `history` | `icloud findmy` and the same verb |
| `icloud-findmy devices [--cached]` | `icloud findmy list [--cached]` (and `icloud findmy show DEVICE` for one) |
| `icloud-findmy play-sound DEVICE` | `icloud findmy sound DEVICE` |
| `icloud-findmy prune-history` | `icloud findmy prune` |
| `icloud-reminders` (no command), `open [ID]`, `status`, `list`, `show`, `sync`, `watch`, `leave` | `icloud reminders` and the same verb |
| `icloud-reminders list --query WORDS` | `icloud reminders search WORDS` |
| `icloud-reminders list --all` | `icloud reminders list --include-done` (`--all` now follows the pages) |
| `icloud-reminders done ID`, `undone ID` | `icloud reminders edit ID --done`, `edit ID --undone` |
| `icloud-reminders background` (the timer) | `icloud reminders background` (hidden) |
| `icloud-drive status`, `sync`, `start`, `stop`, `leave`, `list`, `show`, `open` | `icloud drive` and the same verb |
| `icloud-drive list --query WORDS` | `icloud drive search WORDS` |
| `icloud-drive run` (the service) | `icloud drive run` (hidden) |
| `icloud-mail inbox`, `archive`, `sent`, `threads list --folder F` | `icloud mail list`, `list --mailbox archive`, `list --mailbox sent`, `list --mailbox F` |
| `icloud-mail search` | `icloud mail search` |
| `icloud-mail thread read THREAD` | `icloud mail show THREAD` |
| `icloud-mail thread markread\|unread THREAD...` | `icloud mail edit THREAD... --read\|--unread` |
| `icloud-mail thread archive\|unarchive THREAD...` | `icloud mail edit THREAD... --mailbox archive\|inbox` |
| `icloud-mail thread delete THREAD...` | `icloud mail delete THREAD... --yes` |
| `icloud-mail compose` | `icloud mail send --yes` |
| `icloud-mail reply THREAD` | `icloud mail reply THREAD --yes` |
| `icloud-mail draft create`, `draft list`, `draft show`, `draft edit`, `draft delete` | `icloud mail draft add`, `draft list`, `draft show`, `draft edit`, `draft delete --yes` |
| `icloud-mail draft send ID` | `icloud mail draft send ID --yes` |
| `icloud-mail attachment list`, `attachment save` | `icloud mail attachment list`, `attachment export` |
| `icloud-mail raw MESSAGE` | `icloud mail export MESSAGE` |
| `icloud-mail addresses` | `icloud mail address list` |
| `icloud-mail watch`, `open ID` | `icloud mail watch`, `mail open ID` |
| `icloud-calendar calendars` | `icloud calendar calendar list` |
| `icloud-calendar agenda`, `today`, `week [DAY]` | `icloud calendar list`, `list --range today`, `list --range week [--from DAY]` |
| `icloud-calendar search`, `watch`, `open ID` | `icloud calendar search`, `watch`, `open ID` |
| `icloud-calendar event show\|add\|edit\|delete` | `icloud calendar show\|add\|edit\|delete` (`delete` needs `--yes` off a terminal) |
| `icloud-contacts status`, `list`, `search`, `show`, `add`, `edit`, `delete`, `export`, `open` | `icloud contacts` and the same verb |
| `icloud-contacts refresh` | `icloud contacts sync` |

In `GHOST_SOURCES` a line's `app` was the program (`"icloud-notes"`) and its `id` the app's own; it is now
`"app":"icloud"` and `"id":"<app>:<id>"` (`"notes:Groceries.md"`), which `icloud open` takes.

## The audit: GUI feature → command

"Added" marks a gap this audit found and filled; everything else already
existed. The GUI code audited: the Notes window of the time (Qt/QML, since
replaced by `notes/src/bin/app/`), `photos/src/ui/`, `findmy/src/bin/app/`, and the
sign-in flows in `sessiond/src/signin/` and `sessiond/src/daemon.rs`. The commands are written as they are
now, after the move to `icloud` ([Old commands](#old-commands) has the names they had).

### Notes (`notes/src`)

Notes had no command line beyond the background timer's sync. All of it is
new, in the notes crate's library: see
[Why Notes' commands live in the notes crate](#why-notes-commands-live-in-the-notes-crate).

| In the window | Command | |
|---|---|---|
| Folder list with recursive note counts | `icloud notes folder list` | added |
| Note list: title, preview, date, badges (new, conflict, read-only, ...) | `icloud notes list [--folder F] [--flag FLAG] [--limit N]` | added |
| Search box (text matches; the window adds Recall's related notes, not the CLI, and reads only the first 2000 notes, where the CLI reads them all) | `icloud notes search QUERY` | added |
| Open a note: text, attachments, read-only reason | `icloud notes show NOTE [--raw]` | added |
| The window at one note | `icloud notes open PATH` (the note's path in the vault with its `.md`, as `list` gives it: the window opens, or the one open on the vault comes forward, with that note open) | added |
| Edit (saves on its own) | `icloud notes edit NOTE --body/--file/--stdin [--append]` | added |
| Ctrl+S past a save warning (conflict markers, duplicate id) | `icloud notes edit ... --force` | added |
| Ctrl+S past "This removes the attachment NAME from this note on all your devices." (an attachment's link deleted from the text; autosave never writes that) | `icloud notes edit ... --yes`, `icloud notes attachment delete NOTE FILE --yes` | added |
| Bold, italic, link buttons | `edit` (they only insert Markdown) | added |
| Checklist toggle (Ctrl+Enter) | `icloud notes edit NOTE --toggle LINE` | added |
| Attach a file to the open note (the paperclip button, a file dropped on the note, or a copied file or picture pasted into it) | `icloud notes attachment add NOTE FILE` | added |
| New note (Ctrl+N) | `icloud notes add TITLE [--folder F] [--body ...]` | added |
| Rename (edit the title line) | `icloud notes edit NOTE --title TITLE` | added |
| Delete note (to the trash) | `icloud notes delete NOTE --yes` | added |
| (not in the window) move a note to another folder | `icloud notes edit NOTE --folder FOLDER` | added |
| Export PDF | `icloud notes export NOTE` | added |
| New folder / Rename folder… / Delete folder… | `icloud notes folder add`, `folder edit`, `folder delete --yes` | added |
| Conflict picker: per change, All from this computer, All from iCloud, Keep both | `icloud notes resolve NOTE --choices local,remote,both,...` / `--keep local\|remote\|both` | added |
| Conflict: Edit as text | `show --raw`, then `edit --force` | added |
| Unreadable markers: Remove the markers / Use the last synced version | `icloud notes recover NOTE --strip` / `--synced` | added |
| Automatic sync (launch, focus, every minute: `icloud-notes-sync background`, the timer's step) | `icloud notes sync` (push, then pull, in one engine run) | added |
| (not in the window) pull or push only | `icloud notes sync --only pull` / `icloud notes sync --only push` | added (the engine's `pull` existed) |
| Sync status, then Sync now | `icloud notes sync --only push --dry-run`, then `icloud notes sync` | added |
| The banner when most of the notes' files are gone: Show them, Delete them… (confirmed, keeping them by default) | `icloud notes sync --only push --dry-run`, then `icloud notes sync --yes` (or `sync --only push --yes`) | added |
| Note history, diffs | `icloud notes history NOTE [--records]`, `icloud notes diff NOTE REF` | added (the engine's existed) |
| Discard local edits (the History dialog points to a terminal) | `icloud notes revert NOTE --yes` | added (the engine's `restore`, which it runs, existed) |
| Link your Apple Notes: Clone my notes | `icloud notes clone` | added |
| (not in the window, on purpose) leave iCloud for Omacloud | `icloud notes leave --yes` | added |
| Sign-in banner, days left, Sign in | `icloud notes status` (`signed_in`, `sign_in_days_left`), then `icloud auth sign-in` | added |
| Sync log | each command's output; `sync`'s data carries `log` | added |
| Background sync while closed | `icloud notes background` (the systemd timer, every minute: the engine's `background` step, the window's own while it is open: a sync when the last is 15 minutes old, or within a minute of a local change to push; see [notes/README.md](../notes/README.md#background-sync)) | existed |
| Refresh | nothing: every command reads the disk afresh | n/a |
| Merging unsaved editor text with a change on disk | nothing: a command writes whole under the lock, with no editor buffer | n/a |
| Theme, fonts, pane sizes | presentation only | n/a |

### Photos (`photos/src/ui`)

| In the window | Command | |
|---|---|---|
| All Photos grid, by month; album sidebar | `icloud photos list [--album ID] [--since DATE] [--kind K] [--limit N]`, `icloud photos album list` | existed |
| Search field (file names; with Recall, its matches by meaning among the cached thumbnails) | `icloud photos search [WORDS...] [--since DATE] [--before DATE] [--kind K] [--favorite] [--album ID\|NAME] [--near LAT,LON\|PLACE [--radius KM]] [--like WORDS] [--limit N]`: by what iCloud says of an item (title, caption, keywords, dates, kind, favourite, album, place: the command line only), and with `--like` by what its cached preview looks like, as Recall sees it | added |
| (the grid fetches a thumbnail as it shows it) | `icloud photos previews [--limit N]`: fetch the previews the cache lacks, so that `search --like` covers every item | added |
| Thumbnails | `icloud photos export --thumb ID [--out PATH]` | existed |
| Viewer: large preview | `icloud photos export ID --medium [--out DIR]` | existed |
| Viewer: info line | `icloud photos show ID` | existed |
| Viewer: Download Original (Ctrl+S); the Saved toast's Show | `icloud photos export ID...` (prints the path) | existed |
| Viewer: Open in Default App (Ctrl+O) | `icloud photos open ID [--medium]` | added |
| Viewer: Delete (Del) | `icloud photos delete ID... --yes` | existed |
| Undo on the Moved to Recently Deleted toast | `icloud photos undelete ID...` | added |
| Viewer: Copy Image (Ctrl+C) | `icloud photos copy ID` (with `wl-copy`) | added |
| Viewer: Set as Wallpaper | `icloud photos wallpaper ID` (with `omarchy-theme-bg-set`) | added |
| Viewer: previous / next | the order of `list` | n/a |
| Sync Now (Ctrl+R) | `icloud photos sync [--full]` | existed |
| Upload… (Ctrl+U), Stop After This File | `icloud photos add FILE... [--album ID] [--no-sync]` (album, no-sync: command line only) | existed |
| Preferences: library folder, download originals on demand / all | `icloud photos config [--library-dir DIR] [--download on-demand\|all]`; `export --all` | existed |
| Sign-in banner | `icloud photos status` (exits 1 signed out), `icloud auth sign-in` | existed |
| About | `icloud photos --version` | existed |
| Cache trimming (automatic) | `icloud photos prune` | existed |
| (no window action) | `icloud photos leave`: every original into the library folder, which Omacloud syncs, and iCloud is left; the window then only shows where the photos are, with Open Folder | added |
| Favourites, editing, album management | not in the app either | n/a |

### Find My (`findmy/src/bin/app`)

| In the window | Command | |
|---|---|---|
| Device list: model, battery, online, Lost Mode | `icloud findmy list`; `icloud findmy list --cached` for the list as last heard, with no request to Apple | existed |
| One device's details | `icloud findmy show NAME\|ID [--cached]` | added |
| The window at one device | `icloud findmy open ID`: that device chosen in the list | added |
| Map pins | `icloud findmy list --coords` | existed |
| Refresh (Ctrl+R; every 60 s while shown) | `icloud findmy list --locate`; the cadence is the caller's | existed |
| Select a device for a fresh fix | `icloud findmy locate NAME\|ID [--wait SECS]` | existed |
| History trail on the map | `icloud findmy history NAME\|ID [--since 24h]` | existed |
| Play Sound | `icloud findmy sound NAME\|ID --yes` | existed |
| Lost Mode… (phone, message) | `icloud findmy lost-mode NAME\|ID --phone P --message M --yes` | existed |
| Sign-in banner | `sign_in_required`, then `icloud auth sign-in` | existed |
| Find My password banner (Enter Password) | `find_my_auth_required`, then `icloud auth sign-in --find-my` (or `icloud auth password add` once) | existed |
| Old positions dropped after 30 days | `icloud findmy prune` | existed |

### Reminders (`reminders/src/bin/app`)

Reminders are changed one at a time in iCloud with `add`, `edit` and
`delete`, which take effect at once and change the list's file at the next
sync, or as Markdown files, one per list, in `~/Documents/Reminders` (the
format is in [icloud reminders](#icloud-reminders) below), whose edits `sync`
applies at once. `list`, `search` and `show` print the reminders this
computer holds, with the ids `open`, `edit` and `delete` take, and change
nothing.

| In the window | Command |
|---|---|
| Sidebar, Upcoming, a list's reminders, Show Completed, a reminder's notes and due date | `icloud reminders list [--list NAME] [--done \| --include-done] [--flagged] [--due-before WHEN] [--due-after WHEN] [--limit N]`, `icloud reminders search WORDS`, `icloud reminders show ID`; or read `~/Documents/Reminders/LIST.md` (open ones, then those completed in the last 7 days) |
| The window at one reminder | `icloud reminders open ID`: its list chosen, Show Completed on for a completed one, the keyboard on its row |
| New reminder line (title, due) | `icloud reminders add TITLE [--list NAME] [--due WHEN] [--notes T] [--priority high\|medium\|low] [--flagged] [--tag T]... [--parent ID]`, or a line `- [ ] TITLE 📅 WHEN` in the list's file |
| Edit dialog: title, due date, notes | `icloud reminders edit ID [--title T] [--due WHEN \| --no-due] [--notes T] [--priority P] [--flagged \| --unflagged] [--tags A,B]`, or change the line, its `📅 WHEN`, the indented lines under it |
| Check box | `icloud reminders edit ID --done` / `--undone`, or `- [ ]` ↔ `- [x]` |
| Edit dialog: Delete | `icloud reminders delete ID --yes`, or remove the line |
| Sync (Ctrl+R; every 60 s while shown) | `icloud reminders sync [--full]` (also sends the files' edits now; otherwise the timer does within a minute) |
| What falls due, for a program that reads a pipe | `icloud reminders watch`: stays running and prints one JSON object a line, `{source: "reminders", id, at, from, title, text, all_day}` (`at` in Unix ms, `from` the list), as each open reminder falls due; `--since <unix ms>` also prints what fell due since then (12 hours back at most). It reads what the timer keeps and says each at the moment it falls due; when iCloud's push says the reminders changed it syncs the cache as the timer does (nothing is written to iCloud). No notification, nothing else saved |
| Notifications (the timer, window open or not) | `icloud reminders background` (the timer runs it with `--styled`, which prints nothing when nothing fell due) |
| Sign-in banner | `sign_in_required`, then `icloud auth sign-in` |
| New List / rename a list / Delete List | `icloud reminders lists add NAME` / `lists edit LIST --name NEW` / `lists delete LIST --yes`, or make a file `NAME.md` / rename the list's file / remove it (see [icloud reminders](#icloud-reminders) for the guards) |
| The lists, with their counts | `icloud reminders lists list` |
| Priority, flag, tags | the marks after the title: `⏫` `🔼` `🔽`, `🚩`, `#tag` |
| Subtasks | an indented `- [ ]` under the reminder |
| Groups, sections, repeats, sharing, alerts | not changed in the files: the app or an Apple device (sections and repeats are shown) |
| (no window action) | `icloud reminders leave`: the folder goes to Omacloud and iCloud is left; the window then only shows where the files are, with Open Folder |

### iCloud Drive (`drive/`)

No window: the folder `~/iCloud Drive` is the interface, and files are read
and written there. The command covers what a tray icon would, and names the
files as a file manager's iCloud column does.

| What a sync client shows | Command |
|---|---|
| What is in a folder, and which of it is here or still only in iCloud | `icloud drive list [FOLDER] [--recursive] [--limit N]` |
| Find a file by its name | `icloud drive search WORDS [--in FOLDER]` |
| One file's size, kind, date, downloaded or not, and where it is here | `icloud drive show PATH` |
| Open a file (that one file downloaded first when it is still only in iCloud; no sync) | `icloud drive open PATH` |
| Syncing or not, last sync, problems, what is left out | `icloud drive status` |
| Sync now | `icloud drive sync` (`--dry-run` to look first) |
| Turn syncing on or off | `icloud drive start`, `icloud drive stop` |
| Confirm a large removal | `icloud drive sync --yes` |
| Leave iCloud Drive for Omacloud | `icloud drive leave [--to DIR] [--yes]` |

### iCloud Mail, Calendar and Contacts (`mail/`, `calendar/`, `contacts/`)

Each has a window: Mail's keys are in [its README](../mail/README.md#the-window), Contacts' and Calendar's in
theirs (`icloud contacts open`, `icloud calendar open`). What icloud.com's own Mail, Calendar and Contacts do, as far as each tool goes:

| On icloud.com | Command |
|---|---|
| Mail: the Inbox, Archive and Sent lists | `icloud mail list`, `icloud mail list --mailbox archive`, `icloud mail list --mailbox sent`, `icloud mail list --mailbox inbox\|archive\|sent\|all` (`--limit N`, `--unread`, `--since MS`, `--before MS`) |
| Mail: the search field and its refinements | `icloud mail search [WORDS...] [--from WHO] [--to WHO] [--subject WORDS] [--exact PHRASE] [--any WORDS] [--none WORDS] [--date last_7_days\|last_30_days\|last_90_days\|YEAR] [--in inbox\|archive\|sent] [--attachment KIND]` |
| Mail: a conversation | `icloud mail show THREAD [--html] [--mark-read]` (it marks nothing read unless asked) |
| Mail: mark read or unread, archive, move back to the Inbox, delete | `icloud mail edit THREAD... --read\|--unread`, `icloud mail edit THREAD... --mailbox archive\|inbox`, `icloud mail delete THREAD... --yes` (delete moves to the Trash) |
| Mail: an attachment, a message's source | `icloud mail attachment list THREAD`, `icloud mail attachment export ATTACHMENT [-o FILE\|DIR/\|-]`, `icloud mail export MESSAGE [-o FILE]` |
| Mail: Drafts | `icloud mail draft list`, `draft show ID`, `draft add [--to A] [--subject S] [-m TEXT] [--attach FILE] [--reply-to THREAD]`, `draft edit ID ...` (the draft gets a new id), `draft delete ID... --yes` |
| Mail: Send (a new message, a reply, a draft) | `icloud mail send --to A --subject S [-m TEXT] [--attach FILE] --yes`, `icloud mail reply THREAD [-a] [-m TEXT] --yes`, `icloud mail draft send ID --yes`: a terminal asks first, anything else needs `--yes`; `--dry-run` prints what would be sent |
| Mail: the addresses you send from | `icloud mail address list` |
| New mail, for a program that reads a pipe | `icloud mail watch`: stays running and prints one JSON object a line for each Inbox thread as mail comes into it, woken by iCloud's push (every `--interval` seconds without it); `--since <unix ms>` starts from then. It only reads: nothing is marked read or saved |
| (a card of a thread or a draft, in Ghost) | `icloud mail open ID` opens icloud.com's Mail in the browser |
| Mail: Forward | `icloud mail forward THREAD --to A [-m TEXT] [--no-attachments] --yes` (the thread's latest message, its files sent again), or `icloud mail draft add --forward THREAD --to A` |
| Mail: your own folders, Junk, the Trash, flags, formatted text, rules | not here (see the README's Limits) |
| Calendar: the sidebar's calendars | `icloud calendar calendar list` |
| Calendar: the day, week and list views | `icloud calendar list --range today`, `icloud calendar list --range week [DAY]`, `icloud calendar list [--from DAY] [--days N]` |
| Calendar: the search field | `icloud calendar search [WORDS...] [--calendar ID\|NAME] [--since DAY] [--before DAY] [--limit N]` |
| Calendar: an event's details (invitees, alarms, repeat, link) | `icloud calendar show ID` |
| Calendar: New Event | `icloud calendar add --calendar ID --title T --start WHEN [--end WHEN \| --length L] [--location T] [--notes T]` |
| Calendar: change an event | `icloud calendar edit ID [--title T] [--start WHEN] [--end WHEN] [--location T] [--notes T]` (not a repeating one: `read_only`) |
| Calendar: Delete Event | `icloud calendar delete ID --yes` (asks on a terminal; not a repeating one) |
| An event coming up, for a program that reads a pipe | `icloud calendar watch [--minutes-before M[,M...]]`: stays running and prints one JSON object a line as a timed event reaches the lead time (10 minutes by default), at that moment; `--since <unix ms>` also prints what was reached since then (a day back at most). It only reads: no notification, nothing saved |
| (a card of an event, in Ghost) | `icloud calendar open ID` opens icloud.com's Calendar in the browser |
| Calendar: invitations, alarms, repeating events, calendars themselves | shown, not changed (see the README's Limits) |
| Contacts: the list, and the search field | `icloud contacts list [QUERY]`, `icloud contacts search QUERY` (a name, nickname, company or email; digits match phone numbers) |
| Contacts: one card | `icloud contacts show CONTACT` (an id, `me`, a name or a unique part of one, an email, a phone number) |
| Contacts: New Contact | `icloud contacts add [--first N] [--last N] [--company N] [--phone [LABEL=]P] [--email [LABEL=]E] [--url [LABEL=]U] [--birthday D] [--notes T] [--is-company]` (also `--middle`, `--nickname`, `--job-title`, `--department`) |
| Contacts: Edit | `icloud contacts edit CONTACT` with the same fields (an empty value removes one) and `--remove-phone`, `--remove-email`, `--remove-url`; `--address [LABEL=]STREET;CITY;STATE;POSTAL;COUNTRY` (repeatable, on `add` too) sets the street addresses, `--no-address` removes them |

| Contacts: Delete | `icloud contacts delete CONTACT --yes` (asks on a terminal) |
| Contacts: Export vCard | `icloud contacts export [CONTACT...] [-o FILE]` |
| (the cache) | `icloud contacts sync` fetches every contact; `--cached` on a reading command reads the last fetch instead; `icloud contacts status` |
| (a card of a contact, in Ghost) | `icloud contacts open CONTACT_ID` opens the Contacts window at that contact; `icloud contacts open`, the window |
| Contacts: photos, groups, My Card, import | not here (see the README's Limits) |

### Sign-in (`sessiond`)

| In the window / daemon | Command | |
|---|---|---|
| State, expiry | `icloud auth status` (exits 1 signed out) | existed |
| Sign in (Apple's page) | `icloud auth sign-in [--no-wait]` | `--no-wait` added |
| Find My's password page | `icloud auth sign-in --find-my [--no-wait]` | `--no-wait` added |
| Remember the password for Find My | `icloud auth password add` (a no-echo prompt, or stdin: `bw get password "Apple ID" \| icloud auth password add`, `op read "op://…/password" \| icloud auth password add`) | existed |
| Forget it | `icloud auth password delete` | existed |
| Sign out | `icloud auth sign-out` | existed |
| Check the session with Apple | `icloud auth validate` | existed |
| Agent skill for these tools | `icloud skill show`, `skill install`, `skill remove` | added |
| Leave iCloud for Omacloud, every app at once | `icloud leave [notes] [reminders] [drive] [--yes]` | added |

### What cannot be a command

- **Signing in.** Apple's sign-in page (password, two-factor code, "Trust
  this browser") runs in the sign-in window (the system's Chromium, Chrome, Brave or Edge), and a person types
  into it. `icloud auth sign-in` opens it and waits; nothing signs in
  headlessly. A sign-in with "Keep me signed in" lasts about 30 days.
- **Find My's password page**, the same way, unless the password was stored
  once with `icloud auth password add`; after that the daemon answers
  it by itself.
- **Unlocking a password manager** to pipe the password into
  `icloud auth password add`: `bw unlock` asks on the terminal unless `BW_SESSION` is
  exported (1Password's `op` unlocks through its app).

## Why Notes' commands live in the notes crate

They could have gone into the sync engine, `icloud-notes-sync`, instead. They did not,
because everything that makes an edit safe is the app's: which notes are
read-only, the save checks, how a title maps to a file in each vault shape,
how the conflict picker rewrites a note, the backups `recover` makes, and the
vault's lock. That is the notes library (`notes/src`: `backend.rs`,
`syncmodel.rs`, and `command.rs` and `cli.rs`, the commands), which the window links too, so the two cannot
drift. The engine takes the same lock itself for clone, pull, push, sync and restore (the command hands it the one
it holds), and tells the command what it needs of the vault's state through `vault-info` (and in each `sync`
answer, so a sync costs one engine run). `icloud notes <verb>` runs that code with no toolkit (`export`, which lays
out a page, runs in `icloud-notes-app`, with no display). `icloud-notes-sync` stays the engine, shipped inside the
icloud-notes package and off PATH, and `icloud notes` is the one command for notes: it runs the engine for `sync`
(both halves, or `--only pull|push`) and `clone` the way the window does (a refused sign-in is reported to the
sign-in daemon), and for `sync --only push --dry-run`, `history [--records]`, `diff` and `revert` (the engine's
`restore`) it runs the engine and passes its answer on, with the output flags and `--wait`: the first three only
read and take no lock, so they work while the window is open. The engine's other flag is the app's to choose:
`clone --filename-as-title` (the app clones with titles in the first line) is not exposed.

`icloud notes` runs the engine at `$ICLOUD_NOTES_SYNC_BIN` when set (tests, development; nothing else is tried
then), else `/usr/lib/icloud-notes/icloud-notes-sync`, else `icloud-notes-sync` on PATH (a development build).
Without the icloud-notes package the commands that read and change the vault work, and those that need the engine (or, for `export`, the window program)
say it is missing.

## Conventions every command follows

Every `icloud` command, and the Notes engine `icloud-notes-sync`, follow the same output contract
(`session/src/output.rs`; `notes/src/cli.rs` mirrors it).

### Output modes

| Flag | stdout |
|---|---|
| (none, on a terminal) | human-readable text |
| (none, piped) | the JSON envelope, as `--json` |
| `--json` | the envelope `{"ok":true,"data":…,"summary":"…","meta":{…}?}` |
| `--styled` | human-readable text, even when piped |
| `--quiet` | only `data`, as JSON: the bare result. Use this when you want the result and nothing else |
| `--ids-only` | one id per line (what an id is depends on the command, see below) |
| `--count` | one number: how many results |

- The flags are global (before or after the app and the verb) and may be combined;
  the strongest wins: `--ids-only` > `--count` > `--quiet` > `--json` >
  `--styled`.
- `data` is the command's result; the [JSON shapes](#json-shapes) below
  describe `data`. `summary` is one line for people ("6 items", "Created
  Packing.md"). `meta` is optional extra context (Notes' engine runs:
  `meta.lines`, the text report of clone, pull and push, and `meta.text`,
  diff's whole text, present for either kind of diff).
- In a machine mode (everything but text) stdout is exactly one JSON
  document (or the id lines, or the number), pretty-printed over several
  lines: parse the whole of stdout, not a line. Progress (`[1/2] sending …`,
  `icloud-notes:progress:…`), status lines and warnings go to stderr.
- `ok` comes first; any other key order is not part of the contract
  (`icloud notes` sorts the keys inside `data`).
- `--ids-only` on a command without ids prints the result as `--quiet`
  would, plus `note: this command has no ids to list; printing its result
  instead` on stderr. `--count` on a command without a list counts 1 for an
  object (an array: its length).
- `icloud --version` prints `icloud VERSION` as plain text in every mode;
  `icloud skill show` prints the skill's Markdown as it is in
  every mode.

**`ok:true` with exit 1.** The envelope's `ok` says the command produced
its result; the exit code says whether everything succeeded. A batch that
partly failed, or a sync that ran but failed, prints its data on stdout
and exits 1:

- `icloud photos export`/`delete`/`undelete`/`add`: when some items
  failed, or the sign-in lapsed part-way through a `delete`, an `undelete` or
  an `add`; each failed item carries its own `error`.
- `icloud notes sync` (with or without `--only`) and `clone`: their data gains `ok:false`
  and `error:{code, message, hint?}` (offline: `offline`) and the process
  exits 1. A change's `--push` puts the sync's result, with its `error`, in
  `data.sync`, and exits 1 when the sync failed. When both halves of a sync fail,
  `error` is the one that matters most: one a person must act on (a
  sign-in, a vault not set up, `left_icloud`), then one of a service
  unavailable, then not found, then usage, then any other.
- the engine's `icloud-notes-sync sync`: a failed half is `{ok:false, exit_code, error}`
  inside `data` (`exit_code` is 0 or 1); the run exits 1 when either half
  failed.
- `status` in `icloud auth`, `icloud photos`, `icloud notes` and
  `icloud drive` prints the status and exits 1 when signed out.

### Errors

A command that could not produce its result exits 1, prints nothing on
stdout (which only ever holds a result), and puts its error on **stderr**:

- machine modes (`--json`, piped, `--quiet`, `--ids-only`, `--count`): one
  JSON document on one line, the last line of stderr (status and progress
  lines may come before it):

  ```json
  {"ok":false,"error":{"code":"sign_in_required","message":"sign in to iCloud required","hint":"run `icloud auth sign-in` (a person signs in in the window)"}}
  ```

- text mode: `error: <message>` and `hint: <hint>` lines.

`code` is stable and machine-readable: the exit code says only that the
command failed, `code` which failure it was, so branch on it. `message` says what happened and `hint` (optional) how to fix it; both
are for people. Remediation commands (`run icloud auth sign-in`) are in
`hint`, never in `message`. A usage error carries the hint ``run `icloud <app> <verb>
--help` ``.

### Other conventions

- **`--help`** on every command (`icloud <app> <verb> --help`), with the command's
  JSON shape (of `data`) where it has one; `icloud --help` and `icloud <app> --help`
  list them, with the grammar, the output modes and the exit codes. `icloud schema [PATH] [--markdown]` prints
  every command, or one (`icloud schema notes.edit`), as JSON: its options, effect, output shape and error codes.
- **Nothing asks unless it is in text mode with stdin and stdout on a
  terminal.** Every command that deletes or sends (`icloud notes delete`, `folder delete`,
  `revert`, `attachment delete`, and an `edit` that empties a note, which the next push deletes;
  `icloud photos delete`; `icloud findmy sound`, `lost-mode`; `icloud reminders delete`, `lists delete`;
  `icloud mail send`, `reply`, `forward`, `delete`, `draft send`, `draft delete`; `icloud calendar delete`;
  `icloud contacts delete`; `icloud auth password delete`; every `leave`) asks there; anywhere else it refuses
  with `usage` unless `--yes` is given.
- **`--dry-run`** on every command that changes something: it says what would change, as the command's own data or
  as `{dry_run:true, command, arguments}` (the request as parsed), and changes nothing.
- **Paging.** Every `list` and `search` takes `--limit N` (a page), `--page-token TOKEN` (the page after the one
  whose `meta.next_page_token` this is, with the same command and options) and `--all` (follow the pages, up to
  1000 items; `meta.next_page_token` says where any rest begins). (`icloud auth password add` reads the password
  from a terminal without echo, or from stdin.)
- **What a command showed, for an agent's harness.** Where `GHOST_SOURCES`
  names a file, a command that shows items adds a line to it for each, one
  JSON object a line (`{"app","id","how","title","from"?,"at"?,"text"?}`,
  the first 100 of a longer list), in every output mode; Ghost draws them
  as cards under its answer. Each line's `app` is `"icloud"` and its `id` is `<app>:<id>`, the one
  argument `icloud open` takes. `icloud notes`: `list` and `search` (`how`
  `listed`) and `show` (`read`), `id` `notes:` and the note's vault path, `from` its
  folder, `at` its last change in Unix milliseconds, `text` its first
  words. `icloud photos`: `list` and `search` (`listed`) and `show`
  and `export ID…` (`read`), `id` `photos:` and the item's id, `title` its file
  name, `from` the album `--album` named, `at` when it was taken, `text`
  its caption.
  `icloud reminders`: `list` and `search` (`listed`) and `show` (`read`), `id` `reminders:` and the
  reminder's id, `from` its list, `at` its due time, `text` its notes.
  `icloud drive`: `list` and `search` (`listed`) and `show` (`read`), `id` `drive:` and the item's
  path below the folder, `title` its name, `from` the folder it is in
  (`iCloud Drive` at the top), `at` when it was last changed.
  `icloud contacts`: `list` and `search` (`listed`), `show` and an `export`
  of named contacts to stdout (`read`), `id` `contacts:` and the contact's id, `title` the
  name its list shows, `from` its company, `text` its first phone numbers
  and email addresses, and no `at`.
  `icloud mail`: `list`, `search` and
  `draft list` (`listed`) and `show` and `draft show` (`read`), `id`
  `mail:` and the thread's or the draft's id, `title` its subject, `from` its sender (a
  draft: "Draft to" whom), `at` when its last message came, `text` its
  first words.
  `icloud calendar`: `list` and `search` (`listed`) and
  `show` (`read`), `id` `calendar:` and the event's id (an occurrence of a repeating
  event has its own), `from` its calendar, `at` its start, `text` where it
  is, else its notes' first words; with `--count` nothing is said.
  Every `id` after the colon is
  the one the app's `open` takes. A command that opens, changes, syncs
  or reports a status says nothing. Without the variable nothing is
  written; a file that cannot be written changes nothing.
- **Mock and scratch modes** for tests: `ICLOUD_SESSION_MOCK=1` with
  `ICLOUD_SESSION_MOCK_URL` (no D-Bus; photos, findmy and reminders
  talk to a fake Apple server, `examples/` in each crate),
  `--data-dir DIR` on each of those three, `icloud notes --vault DIR` (or
  `ICLOUD_NOTES_VAULT`). `icloud notes open` takes no `--vault`: the window
  and `open ID` go by `ICLOUD_NOTES_VAULT`, else the usual vault, so an id
  listed with `--vault` is not one `open` finds.

### `--ids-only` and `--count` per command

| App | `--ids-only` | `--count` |
|---|---|---|
| auth | `validate`: the webservice keys, sorted | the same, counted |
| skill | `install`/`remove`: the paths | the same, counted |
| notes | `list`, `search`: note paths; `show`: its path; `folder list`: folder paths (not the vault root `""`; Notes is `.`); a change: the path it touched (`export`: the PDF); `history`, `sync --only push --dry-run`, `diff`, `revert`: the engine's | `list`, `search`: notes; `folder list`: folders (not the root); `status`: notes; engine commands: the engine's |
| (engine) `icloud-notes-sync` | `status`, `push` (and `--dry-run`): entry files; `restore`: the file; `history`: epoch or snapshot ids | `status`, `push`: entries; `pull`: changes; `history`: rows; `vault-info`: tracked notes |
| photos | `album list`: album ids; `list`, `search`, `show`, `export --thumb`, `open`, `copy`, `wallpaper`: item ids; `previews`: none; `export`, `delete`, `undelete`: the ids that succeeded; `add`: the new asset ids (duplicates included) | the same ids, counted; `prune`: files removed |
| findmy | `list`, `show`, `locate`, `sound`, `lost-mode`: device ids | `list`: devices; `history`: positions; `prune`: positions deleted |
| reminders | `list`, `search`, `show`, `add`, `edit`, `delete`: reminder ids; `lists list`: list ids; `background`: the reminders it notified about | `list`, `search`: reminders; `edit`: reminders changed (0 when it was so already); `lists list`: lists; `sync`: records changed; `background`: notifications sent |
| drive | `list`, `search`, `show`, `open`: item paths; `sync`: one line per change made (or planned) | `list`, `search`: items; `sync`: changes made (or planned) |
| mail | `list` and `search`: thread ids; `show`: its messages' ids; `edit`, `delete`, `draft delete`: the ids done; `send`, `reply`, `forward`, `draft send`: the thread a reply went into; `draft add\|show\|edit`: the draft's id; `draft list`: draft ids; `attachment list\|export`: attachment ids; `export -o`: the message; `address list`: addresses; `open`: the id; `watch`: ignored (it prints lines) | the same, counted |
| calendar | `calendar list`: calendar ids; `list`, `search`: event ids; `show`, `add`, `edit`, `delete`, `open`: the event's id; `watch`: ignored (it prints lines) | `calendar list`: calendars; `list`, `search`: events; `show`, `add`, `edit`, `delete`, `open`: 1 |
| contacts | `list`, `search`, `show`, `export`: contact ids; `add`, `edit`, `delete`, `open`: the contact's id | `list`, `search`, `export`: contacts; `sync`: contacts changed since the last fetch; `status`: contacts in the cache |

### Exit codes

Omarchy's convention: every command exits **0** on success and **1** on any
failure. The JSON `code` (on stderr, see [Errors](#errors)) says which
failure it was; these are its kinds:

| Kind | Codes | What to do |
|---|---|---|
| usage | invalid usage or request: `usage` (bad arguments, a destructive command without `--yes` and nobody to ask), `ambiguous`, `exists`, … | fix the call |
| a person acts | not signed in, credentials rejected, or not set up: `sign_in_required`, `session_rejected` → `icloud auth sign-in`; `find_my_auth_required` → `icloud auth sign-in --find-my`; `password_rejected`; `*_unavailable` (the service is off for this Apple ID); `not_cloned`; `left_icloud` | a person acts; see `error.code` and `hint` |
| not found | `not_found`, `untracked_file`, `folder_missing`, … | check the name or id |
| unavailable | a service or a required tool unavailable: no network (`offline`, `network`), icloud-sessiond unreachable (`session_service`), a locked keyring (`keyring_unavailable`), iCloud failing (`http` for a 5xx, `bad_response`), the sync engine missing (`sync_tool_missing`) | retry later, or fix what `hint` names |
| other | anything else (a refused edit, a busy vault, an HTTP 4xx, …) | read `error.code` (or the items' `error`) |

`sync --only push --dry-run`, `diff` and the engine's `status` report their changes in
the result and exit 0. Releases up to 0.13.0 gave these kinds exit codes of
their own (2 usage, 3 a person acts, 4 not found, 5 unavailable); a script
that tested those numbers tests `error.code` now.

### Error codes

Every code each app can emit, by kind (`icloud schema` lists them command by command). Every one of them exits 1.

**icloud auth**

| Kind | Codes |
|---|---|
| other | `error` (icloud-sessiond answered with a failure), `io`, `http` (a 4xx), `skill_unmanaged` (a path `skill install` did not write is in the way) |
| usage | `usage` |
| a person acts | `sign_in_required`, `sign_in_not_completed` (the window closed and you are still signed out; when the sign-in could not be kept, such as a keyring that refused it, the message says why and `sign_out_reason` keeps it), `find_my_auth_required`, `find_my_auth_not_completed`, `password_rejected` (Apple refused the password given to `icloud auth password add`), `session_rejected` (Apple keeps answering 401/421 although icloud-sessiond still holds the session: sign in again); also `status` while signed out (the status is printed) |
| unavailable | `session_service` (icloud-sessiond unreachable), `keyring_unavailable` (signed in, but the keyring holding the session is locked or missing: unlock it), `network`, `offline` (no network: a name that does not resolve, a refused or timed-out connect), `bad_response` (Apple answered with something unreadable), `http` (a 5xx) |

**icloud notes**

| Kind | Codes |
|---|---|
| other | `read_only`, `error` (also an `attachment add` FILE that cannot be read, is not a regular file, is empty or is larger than 100 MB), `guardrail` (the text would add conflict markers or another note's id; `--force` overrides), `not_a_list_item`, `no_conflicts`, `conflicts_unreadable`, `no_synced_copy`, `vault_busy` (the Notes window, or another sync, holds the vault), `vault_lock`, `sync_failed` (a sync or clone failed without an error from the engine: see the log; when the engine reports an error, that code is passed through, e.g. `account_mismatch`, `cloudkit_request_failed`), `push_rejected` (the push ran, but iCloud refused a change or something it depends on failed: the message names the first, the log the rest), `cancelled`, `error` |
| usage | `usage` (also `delete`, `folder delete`, `revert`, `attachment delete`, or an `edit` that would leave the note empty or drop the link of one of its attachments, without `--yes` when nobody can be asked; a note or folder name that sync skips: one starting with a dot, or a folder named `attachments`), `ambiguous` (a title several notes have: use the path), `exists`, `already_cloned`, `choices_mismatch`, and the engine's `too_many_deletions` passed through as it is (a `sync` or a change's `--push` found most of the vault's note files gone, more than 3 of them: nothing was pushed, a `sync`'s pull still ran; `icloud notes sync --only push --dry-run` lists them, and `icloud notes sync --only push --yes` or `sync --yes` moves them to Recently Deleted) |
| a person acts | `sign_in_required`, `session_rejected` (Apple refused the session icloud-sessiond holds: sign in again), `not_cloned` (run `icloud notes clone`), `left_icloud` (the vault left iCloud on this computer: `sync`, `clone`, `history`, `diff`, `revert` and a change's `--push` refuse; the files are Omacloud's), the engine's `leave` codes (`omacloud_missing`, `omacloud_not_set_up`, `omacloud_folder_off`), and the engine's codes of this kind a sync, pull, push or clone passes through (`account_mismatch`, `not_cloned_directory`, `unbound_account`, …); also `status` while signed out (the status is printed; with icloud-session unreachable the sign-in is unknown, `sign_in_known:false`, and `status` exits 0) |
| not found | `not_found` (no such note or folder, no such FILE for `attachment add`, or no attachment of the note named FILE for `attachment delete`) |
| unavailable | `offline`, `network` (iCloud out of reach: retry later), `session_service` (icloud-sessiond unreachable), `sync_tool_missing` (the engine is missing), and the engine's codes of this kind a sync, pull, push or clone passes through (`bad_response`, `cloudkit_request_failed` for a 5xx, `keyring_unavailable`, …) |

`sync --only push --dry-run`, `history`, `diff` and `revert` run the engine and pass its answer on, so
they fail with the engine's codes, below.

**icloud-notes-sync**, the engine (`code` is the error's class in snake case)

| Kind | Codes |
|---|---|
| other | `internal` (a bug or an unexpected answer), `io` (a file or disk failure), `error` (icloud-sessiond answered with a failure), `vault_busy`, `vault_lock`, `vault_needs_update` (a read-only command on a layout 2 vault: a sync updates it), `vault_from_newer_tool`, `unsupported_vault_layout`, `corrupt_state_file`, `version_content_unavailable`, `cloudkit_request_failed` for an HTTP 4xx (iCloud refused the request) |
| usage | `usage`, `ambiguous_tracked_file`, `already_cloned_directory`, `too_many_deletions` (a `push` or `sync` found more than 3 tracked notes without a file, or with an empty one, and they are most of your own notes tracked (notes others share with you are never deleted from here and do not count): note files gone by accident look like this, so nothing was pushed; `push --dry-run` lists them, and `push --yes` or `sync --yes` moves them to Recently Deleted. In a `sync` it is the push half's error, and the pull still runs) |
| a person acts | `sign_in_required`, `session_rejected` (both: sign in again), `not_cloned_directory`, `unbound_account`, `account_mismatch`, `requested_account_mismatch`, `notes_unavailable` (Notes is not on for this Apple ID), `left_icloud` (the vault left iCloud on this computer), and `leave`'s `omacloud_missing` (install Omacloud: the hint has the command), `omacloud_not_set_up` (`omacloud init`), `omacloud_folder_off` (Omacloud doesn't sync the vault's folder of home: `omacloud folders add ~/Documents`) |
| not found | `untracked_file`, `unknown_version_snapshot`, `cloudkit_zone_fetch_failed` for a zone that no longer exists (`ZONE_NOT_FOUND`) |
| unavailable | `offline` (no network at all), `network` (a connection that failed), `session_service`, `keyring_unavailable`, `bad_response`, `cloudkit_request_failed` (an HTTP 5xx or a transport failure), `cloudkit_zone_fetch_failed` |

**icloud photos**

| Kind | Codes |
|---|---|
| other | `cancelled`, `io`, `error` (also a signed download URL Apple refused even after a fresh lookup: not the session), `http` (a 4xx); a batch with failed items (the data lists them); `download_incomplete` (`leave`: some originals did not download, so nothing was left; run it again to resume), `omacloud`/`omacloud_<code>` (`leave`: Omacloud failed, with its own code) |
| usage | `usage` (also `delete` or `leave` without `--yes` when nobody can be asked) |
| a person acts | `sign_in_required`, `photos_unavailable` (iCloud Photos is not on for this Apple ID), `session_rejected`; also `status` while signed out (the status is printed; not once Photos left iCloud); `left_icloud` (any command that would reach iCloud once Photos left it on this computer: everything but `status`, `album list`, `list`, `search`, `show`, `prune`, `config`, `leave`); `leave`'s `omacloud_missing` (install Omacloud), `omacloud_not_set_up` (`omacloud init`), `omacloud_folder_off` (Omacloud does not sync the library folder here: `omacloud folders add ~/Pictures`) |
| not found | `not_found` (no such item or album in the catalog: `sync` first; also `search --near NAME` with a name Lastbook knows no place of) |
| unavailable | `offline`, `network`, `session_service`, `keyring_unavailable`, `bad_response`, `http` (a 5xx), `place_names_unavailable` (`search --near NAME`: Lastbook, which says where a named place is, is not installed or did not answer as it should: give `LAT,LON`), `recall_unavailable` (`search --like`: Recall is not installed, its service is not running, or it did not rank the previews; the hint says which) |

**icloud findmy**

| Kind | Codes |
|---|---|
| other | `unsupported`, `no_fix` (no fresh fix in time), `cancelled`, `io`, `error`, `http` (a 4xx) |
| usage | `usage` (also `sound`/`lost-mode` without `--yes` when nobody can be asked; `open` with what is not written as a device's id), `ambiguous` (the hint lists the matches: use the ID) |
| a person acts | `sign_in_required`, `find_my_auth_required` (`icloud auth sign-in --find-my`, or `icloud auth password add` once), `find_my_unavailable` (Find My is not on for this Apple ID), `session_rejected` |
| not found | `not_found` (no device matches; the hint lists them; also `open` with an id of no device heard of here), `not_cached` (`list --cached` or `show --cached` before any device was heard of on this computer: run `icloud findmy list` once) |
| unavailable | `offline`, `network`, `session_service`, `keyring_unavailable`, `bad_response`, `http` (a 5xx) |

**icloud reminders**

| Kind | Codes |
|---|---|
| other | `io`, `error` (also a record or zone CloudKit refused), `read_only` (someone else's, shared with you: their list to rename or delete, or one they shared view-only), `http` (a 4xx), `folder_unsettled` (`leave` found the folder not in step with iCloud: nothing was left), `omacloud`/`omacloud_<code>` (`leave`: Omacloud failed, with its own code); also `sync` with its data when the folder step reported a problem (`folder.restored` or `folder.warnings` not empty) |
| usage | `usage` (also `leave` without `--yes` where nobody can be asked; `show`, `open`, `edit` or `delete` with what is not written as a reminder's id) |
| a person acts | `sign_in_required`, `session_rejected`; `left_icloud` (`sync`, `add`, `edit`, `delete` and `lists add|edit|delete` once the reminders left iCloud on this computer: tick the line in the file); `leave`'s `omacloud_missing` (install Omacloud), `omacloud_not_set_up` (`omacloud init`), `omacloud_folder_off` (Omacloud does not sync `~/Documents` here: `omacloud folders add ~/Documents`) |
| not found | `not_found` (also `show`, `open`, `edit` or `delete` with an id no reminder has, and `list --list` with a name no list has) |
| unavailable | `offline` (no network), `network` (a connection that failed), `session_service`, `keyring_unavailable`, `bad_response`, `http` (a 5xx) |

`background` exits 0 when its sync fails and says so in `sync_error`: a
timer that fails every minute while signed out would only fill the journal.
`sync` that cannot sync fails (`sign_in_required`, `offline`, …) and leaves the files as
they are: their edits are sent by the next sync that works.

**icloud drive**

| Kind | Codes |
|---|---|
| other | `busy` (the service stayed mid-sync for two minutes), `io`, `error`, `http` (a 4xx); a `sync` that left items for later (with data); `sync_incomplete` (`leave`: the last sync left items for later, so nothing was left); `omacloud` (`leave`: omacloud gave no answer) |
| usage | `usage`, `too_many_deletions` (look with `sync --dry-run`, confirm with `sync --yes`), `other_account` (the folder was synced with another Apple ID), `other_folder` (`--dir` names a folder other than the one the sync state belongs to; give it its own with `--state-dir`), `other_top` (`--top` names a folder of iCloud Drive other than the one the sync state belongs to; give it its own `--dir` and `--state-dir`), `start`/`stop`/`leave` with `--dir` (`usage`: the background sync keeps `~/iCloud Drive` only), `list`, `search`, `show` or `open` with a path that is not below the folder (absolute, with a `..` or a hidden step), `exists` (`leave --to` a folder that is not empty); `leave` without `--yes` where nobody can be asked; `too_many_items` (`list` or `search` came to more than a million entries, in the folder and in the last listing of iCloud together, and stopped: list a folder within it, or without `--recursive`) |
| a person acts | `sign_in_required`, `session_rejected`, `drive_unavailable` (iCloud Drive is not on for this Apple ID); `status` while signed out (with data); `left_icloud` (`sync`, `start` or `leave` once iCloud Drive left iCloud on this computer); `omacloud_missing`, `omacloud_not_set_up`, `omacloud_folder_off` (`leave`: Omacloud is not installed, not set up, or does not sync the folder; the hint is the command that fixes it, and nothing changed) |
| not found | `folder_missing` (the local folder is gone, so nothing is synced or listed; `leave --to` into a folder that is not there); `not_found` (`list`, `show`, `open`: no such folder or file, here or in the last listing of iCloud); `not_downloaded` (`open`: the file is still only in iCloud and stays there: the sync leaves it, as it does a package or an app's folder, or it is a folder, or something is in its way here) |
| unavailable | `offline`, `network`, `session_service`, `keyring_unavailable`, `bad_response`, `http` (a 5xx) |

**icloud mail**

| Kind | Codes |
|---|---|
| other | `error` (also `open` when `xdg-open` is missing or fails), `io` (a file could not be read or written), `http` (a 4xx: the message carries iCloud Mail's own error), `cancelled` (a question answered no, or the editor failed); a command given several ids that failed for some of them (with data: `failed`) |
| usage | `usage` (also an id of the wrong kind, an address that is not one of yours, nothing to send or change, a draft only iCloud Mail can change or delete, `send`, `reply`, `delete`, `draft send` or `draft delete` without `--yes` where nobody can be asked) |
| a person acts | `sign_in_required`, `session_rejected` |
| not found | `not_found` (the thread, message, draft or attachment is not there: moved, sent or deleted) |
| unavailable | `offline`, `network`, `session_service`, `keyring_unavailable`, `bad_response`, `http` (a 5xx) |

**icloud calendar**

| Kind | Codes |
|---|---|
| other | `error` (also when this computer's time zone cannot be told, and `open` when `xdg-open` is missing or fails), `http` (a 4xx), `read_only` (a repeating event, or a calendar that takes no changes), `conflict` (the event changed elsewhere since it was read: read it again), `cancelled` (the question `delete` asked was answered no) |
| usage | `usage` (also what is not written as an event's id, a day, time or length that does not read, `edit` with nothing to change, `delete` without `--yes` where nobody can be asked) |
| a person acts | `sign_in_required`, `session_rejected` |
| not found | `not_found` (no such event, or no such calendar for `add` and `search --calendar`) |
| unavailable | `offline`, `network`, `session_service`, `keyring_unavailable`, `bad_response`, `http` (a 5xx) |

**icloud contacts**

| Kind | Codes |
|---|---|
| other | `error` (also a card iCloud refused, and a file `export` could not write), `http` (a 4xx), `cancelled` (the question `delete` asked was answered no) |
| usage | `usage` (also `delete` without `--yes` where nobody can be asked, `add` that names nobody, `open` with what is not written as a contact's id), `ambiguous` (CONTACT matches several: the hint lists them with their ids) |
| a person acts | `sign_in_required`, `session_rejected`; `status` while signed out (with data) |
| not found | `not_found` (no contact matches; `open` with an id the cache does not hold: `list` first) |
| unavailable | `offline`, `network`, `session_service`, `keyring_unavailable`, `bad_response`, `http` (a 5xx) |

In mock mode (`ICLOUD_SESSION_MOCK=1`) there is no daemon to confirm a
session, so a 401/421 is `sign_in_required`, not `session_rejected`.

## App by app

What each app's commands do beyond the tables above: defaults, argument
forms and caveats. The example output is `--quiet`'s, on fewer lines than
`icloud` prints it.

### icloud auth

One Apple account per computer, held by the daemon; every app takes its
session from it and none signs in by itself.

- `sign-in` waits for the window and exits 0 once signed in. With
  `--no-wait` it returns at once: poll `icloud auth status --quiet` until
  `signing_in` is false.
- `sign-in --find-my` needs a signed-in account: signed out it opens no
  window and fails with `sign_in_required`.
- `expires_at` says when the sign-in lapses.
- `icloud leave` is every app's `leave` at once (optional, as each app's is):
  Notes, Reminders, iCloud Drive and Photos, or those named, skipping what isn't
  installed, isn't used here or left already. It checks Omacloud for every
  folder before anything changes (failing with the apps' `omacloud_*` codes,
  every app named in the message), asks once (type `leave`; elsewhere
  `--yes`, only when the person asked), then runs each app's
  `leave --yes`; the first that fails stops the rest, its code in
  `failed`, and the command exits 1. `not_found` when the apps named have nothing to leave.
  `--dry-run` says each app's state and changes nothing (the Omacloud app's
  Move from iCloud dialog reads it).

### icloud notes

```console
$ icloud notes --quiet list --limit 1
[{"path":"Groceries.md","folder":"","file":"Groceries.md","title":"Groceries","snippet":"bread",
  "modified":"2026-09-30T08:12:00Z","modified_ms":1790755920000,"id":"8C1F...","flags":[]}]
$ icloud notes add --quiet "Packing" --body "- [ ] passport" --push
{"action":"new","path":"Packing.md","folder":"","file":"Packing.md","title":"Packing",
 "sync":{"ok":true,"runs":[{"command":"push","ok":true,"exit_code":0,"result":{...}},{"command":"pull",...}],"log":"..."}}
$ icloud notes --ids-only list --flag conflict
Work/Plan.md
```

- **The lock.** Commands that change the vault or sync take the vault's
  lock first, as the window and the background sync do. While the window is
  open it holds that lock, so they fail at once with `vault_busy`:
  make the change in the window, or quit it. A background sync holding it is
  waited for (30 s, or `--wait SECS`). Reading (`status`, `folder list`, `list`,
  `show`, `search`, and `history`, `diff`, `sync --only push --dry-run`) never needs it.
- **Changes reach iCloud on their own**: with the window closed, the
  background timer sends a change (a command's, or any program's edit of a
  file in the vault) within about a minute, once the file has not been
  written for 10 seconds; the open window syncs itself. `icloud notes
  sync`, or `--push` on any change (push, then pull, right after it), is
  for when it must be in iCloud now, or to hear about a refusal
  (`too_many_deletions`, `push_rejected`, a refused entry), which the timer
  only logs. `sync --only push --dry-run` previews one: `entries` lists
  what would go, and an entry with `resolution: "refused"` what will not and
  why. In a sync's data, `log` holds the engine's report and warnings, never
  its progress lines.
- `sync --yes` (with or without `--only push`) is the only way a push deletes most of the
  vault: without it, more than 3 tracked notes without a file, when they
  are most of the notes, fail the push with `too_many_deletions`
  before anything is sent. A change's `--push`, the background timer and
  the window's own syncs never pass it; the window shows a banner with
  **Delete them…**, whose confirmation defaults to keeping them.
- A push entry whose `outcome` has `skipped: true` (the file was saved again
  while the push ran) was neither sent nor refused: the push still counts
  as worked, and the next one takes the change up.
- `add TITLE [--folder F] [--body T | --file P | --stdin]`: the default
  folder is the account's "Notes"; the body goes below the title line.
- `edit NOTE (--body T | --file P | --stdin) [--append]` replaces the text
  `show` prints (its first line is the title), or appends to it. `edit NOTE --title T` renames it, `--folder F`
  moves it, `--toggle LINE` ticks a checklist line (LINE counts from 1 in `show`'s body): one change a run.
- `folder add NAME [--in F]` makes the folder inside F.
- `delete` moves the note to the trash and, on push, to Recently Deleted in
  iCloud (recoverable there for about 30 days).
- `resolve`: `local` is this computer's side of a conflict block, `remote`
  iCloud's. `recover --strip` keeps every line and drops the markers,
  `--synced` takes the last synced text; both back the note up first.
- `export` writes the note as a PDF next to it.
- Every note can be edited. Where Markdown can't say exactly what a note
  holds (a paragraph style or highlight it has no spelling for, a table in a
  list, heading or quote, written as its embed marker), a paragraph the edit
  leaves alone stays as Notes has it, and one that is edited takes what its
  Markdown says. Embed markers, attachment links, and text an embed this tool
  can't read sits on, must stay as they are: an edit that changes them is
  refused with the reason. `read_only` is set (and the note can't be
  edited, renamed or moved) only for a note whose formatting runs past the
  end of its text, or whose text in iCloud this version can't read at all:
  its file is its plain text, and it is edited in Apple Notes. A very large
  note is edited like any other: its text goes up as a separate file, as
  Apple's own apps send it.
- A note with attachments can be edited and moved (the next push takes its
  attachment files along); its attachment links must stay as they are.
  `attachment add` does not work on a note someone else shared.
- `not_cloned` is this tool's own check before the engine runs; the engine
  says `not_cloned_directory`.
- `leave [--yes]` (optional; the window never offers it): the vault leaves
  iCloud for Omacloud on this computer. Omacloud must be installed, set up
  and syncing `~/Documents` (else `omacloud_missing`, `omacloud_not_set_up`
  or `omacloud_folder_off`, each hint the command that fixes it;
  nothing changes). Then one last sync (a failure is `sync_failed`, or the
  engine's own code, and nothing changes), the engine's state moves to
  `~/.local/share/icloud-notes/left-icloud-state/`, the vault's `.nosync`
  marker (which keeps Omacloud off it while iCloud has it) goes, and
  `omacloud sync` runs. iCloud keeps its copy as it was. The notes stay
  plain files the window and these commands read and change; what would
  reach iCloud refuses with `left_icloud`. Run on each computer; run again,
  it finishes a leave cut short (`already: true`). `vault_busy` while the
  window is open. Data: `{folder, left_at, kept_state, omacloud_synced,
  already}`.
- The commands the engine answers (`sync --only push --dry-run`, `history`,
  `diff`, `revert`) get the output flags as given; with none, `--styled` on
  a terminal and `--json` when piped.

### icloud photos

A local catalog of the iCloud library; `sync` refreshes it.

```console
$ icloud photos album list --quiet
[{"id":"A1B2...","name":"Holiday","count":42}]
$ icloud photos --quiet list --album A1B2... --limit 1
[{"id":"AQx...","filename":"IMG_0001.HEIC","created":"2026-08-01T10:00:00Z","created_unix":1785578400,"kind":"live",
  "size":2048576,"width":4032,"height":3024,"local_path":null,"live_path":null,"favorite":false,"duration":null,
  "title":null,"caption":"Dinner at the harbour","keywords":[],"latitude":38.7223,"longitude":-9.1393}]
$ icloud photos --ids-only search --favorite --kind screenshot --since 2026-07-01
AQy...
$ icloud photos --quiet search harbour --near 38.72,-9.14 --radius 25 --limit 1   # the same rows, with distance_km
$ icloud photos export --quiet AQx... --out ~/Downloads/holiday
[{"id":"AQx...","path":"/home/me/Downloads/holiday/2026/08/IMG_0001.HEIC","live_path":"...MOV","live_error":null}]
```

- `sync` is incremental, falling back to a full listing; `--full` forces
  one.
- `list` is newest first. DATE (`--since`) is `YYYY-MM-DD`,
  `YYYY-MM-DDTHH:MM:SS` (UTC) or Unix seconds; dates print as UTC. Lists in
  text mode are tab-separated.
- `search` finds items by what iCloud says of them, newest first, from the
  catalog alone (no network; `sync` first for what changed). Every option
  must hold: `--since DATE` (taken at or after) and `--before DATE` (taken
  before; a day alone means before it began); `--kind photo|video|live|screenshot`
  (`photo` is a still that is neither of the last two); `--favorite`;
  `--album` (an id, or the album's name, case aside); `--near LAT,LON` with
  `--radius KM` (10 unless given), which keeps the items that say where
  they were taken and were taken that near, each with its `distance_km`;
  `--limit N`. WORDS must all be in the item's file name, title, caption or
  keywords, case aside. It cannot find a photo by what is in the picture
  or by a person: iCloud's web service sends no people and no index of
  what pictures show.
- `--near` also takes a place's name (`--near "Ubud, Bali"`). iCloud sends
  coordinates and no name, and Photos keeps no list of places: the name is
  asked of Lastbook, the offline library,
  where it is installed (`lastbook place NAME`, its offline index of the
  world's places: no network, the name one argument, five seconds at
  most). The first place of exactly that name is used, else the first
  place, and the summary says which: `3 items near Ubud, Bali, Indonesia
  (10 km)`. When several places have exactly that name the summary names
  the others, to ask again with the region (`--near "Springfield,
  Missouri"`). Without Lastbook, or when it does not answer as it should,
  the error is `place_names_unavailable`; a name it does not know is
  `not_found`; both say to give `LAT,LON`. Two numbers with a
  comma between are always coordinates, which have to be on the globe; one
  number alone, and a name starting with `-`, are `usage` errors.
  Hidden items are in neither `list` nor `search`.
- `--like WORDS` (`--like "red bicycle"`) finds items by what is in the
  picture. Photos looks at no picture itself: it asks Recall, where it is
  installed and its service runs, which of the previews in the cache look
  like the words, as the window's search field does (the same records
  under the same collection, `icloud-photos`, over Recall's socket, so a
  preview either has asked about is not looked at twice). The other
  options narrow first; of what they leave, the items with a cached
  preview are ranked, and the best come first, 20 unless `--limit` says,
  each with its `score`. An item whose preview is not in the cache cannot
  be found, and the summary says how far the search reached: `20 items
  most like "red bicycle"; searched 812 of 1563 items; run
  `icloud photos previews` to cover the rest`. Every covered item is
  ranked, so the last of a long list are not alike at all: read the
  scores, or keep `--limit` small. The first search has Recall look at
  each preview it has not seen, which takes it minutes for a large
  library (progress on stderr in text mode); later ones take a second or
  two. Without Recall it is `recall_unavailable`, whose hint says whether
  to install it or start its service; nothing here starts Recall or
  changes its settings. No network.
- `previews [--limit N]` fetches iCloud's small preview of each item that
  has none in the cache, the newest first, four at a time, with progress on
  stderr in text mode. It is the only thing that fetches previews nobody
  looked at: it runs when asked and never in the background. A lapsed
  sign-in stops it at once (`sign_in_required`); a preview that fails is
  counted, the rest go on, and it exits 1 with the data. It can be stopped
  and run again.
- A catalog an earlier release made has every item and none of what
  `search` goes by until the next `sync`, which lists the whole library once
  for it; until then `list` and `search` say so (`warning:` on stderr,
  `meta.warning` in the envelope).
- `export` saves originals (plus a Live Photo's video) into the library
  folder, `~/Pictures/<year>/<month>/` unless changed with `config`.
  `--out DIR` exports them to `DIR/<year>/<month>/` instead: copied from the
  library when already downloaded, never replacing a file there, and not
  recorded as the library's copy (`local_path` stays the library's). `DIR`
  being the library folder itself is a plain download.
  `--medium` fetches the viewer's preview instead, and `--all` every original.
- `export --thumb ID` fetches iCloud's thumbnail into the cache (and copies it to
  `--out PATH`). `open` downloads the original if needed (or, with
  `--medium`, the preview) and opens it with `xdg-open`.
- `add` prints the new ids, then syncs until they are in the catalog
  (`--no-sync` skips that); `--album ID` adds them to an album.
- `delete` moves items to Recently Deleted, on every device. One that
  conflicts with a change made on another device syncs and tries once more,
  as the app does. The data is `[{id, deleted, already, error?}]`: an item
  iCloud has deleted already (a delete that was cut off, run again) is done,
  `deleted: true, already: true`, "already deleted" in text mode, exit 0.
  When iCloud cannot confirm that (no clear answer to asking about the
  item), the item fails as "already deleted" (exit 1, with the data).
- `undelete` undoes `delete`: `[{id, restored, already, error?}]`. An item
  restored here already (an undelete cut off part-way, run again) is done,
  `already: true`, "already restored" in text mode; the others are
  restored. An id that was never deleted fails the command (`error`).
- `delete` and `undelete`: when the sign-in lapses part-way through, the
  report of what was done is still printed (each item not done carries the
  error) and the exit code is 1; with nothing done it is the plain
  `sign_in_required` error.
- `wallpaper` on a video is a usage error.
- `prune` drops cached previews of deleted items and trims the
  preview cache.
- `export`, `delete` and `add` in text mode print each saved path or
  deleted id as it finishes, failures on stderr.
- `--data-dir DIR` keeps the catalog, cache, preferences and library all
  under `DIR` (`DIR/data`, `DIR/cache`, `DIR/config`, `DIR/library`).
- Every "unavailable" error (`offline`, `network`, `session_service`,
  `keyring_unavailable`, `bad_response`, an `http` 5xx) has a hint.

#### Leaving iCloud

Optional: nothing offers it, no window has a button for it, and at a terminal it asks you to type `leave`. Elsewhere it needs `--yes`, which an agent passes only when you asked to leave iCloud for this app.

`icloud photos leave` hands the library folder (`~/Pictures` unless
changed with `config`) to Omacloud for good, on this computer:

1. Omacloud must be installed, set up and syncing the folder, or it
   refuses with the command that fixes it, and nothing changes.
2. It syncs the catalog, then asks, naming how many originals will
   download and about how big they are.
3. It downloads every original and Live Photo video not in the folder
   yet. One that fails stops it with `download_incomplete`, and nothing
   is left; run it again and it picks up where it stopped.
4. Each album becomes `Albums/<name>.txt` in the folder: one line per
   file, its path relative to the folder, newest first, a Live Photo's
   video on the line after it. These files are written fresh each time
   `leave` runs. Favourites are not in the catalog, so they are not kept.
5. It records the leaving (`left-icloud.json` in the data directory) and
   runs `omacloud sync` (a failure there is only a warning).

Afterwards nothing of Photos talks to iCloud on this computer: every
command that would refuses with `left_icloud`, and the window only shows
where the photos are, with Open Folder. iCloud keeps its copy, and an
iPhone keeps sending new photos to iCloud, not to Omacloud. Photos puts
no `.nosync` file in the folder: it never synced the folder both ways,
it only downloaded copies, so Omacloud can sync it from the start.
Run again, `leave` only asks Omacloud to sync (`already: true`).

### icloud findmy

```console
$ icloud findmy list --quiet
[{"id":"aVBo...","name":"Dous's iPhone","model":"iPhone 15 Pro","class":"iphone","battery_percent":81,
  "charging":false,"online":true,"lost_mode":false,"can_play_sound":true,"can_lost_mode":true,
  "last_fix":{"time":"2026-09-30T09:58:02Z","timestamp_ms":1790762282000,"age_secs":95,"accuracy_m":12.0,"is_old":false}}]
$ icloud findmy --quiet locate "iphone" --wait 30
{"id":"aVBo...","name":"Dous's iPhone",...,"last_fix":{...,"lat":60.17,"lon":24.94}}
$ icloud findmy sound --quiet "iphone" --yes
{"action":"play_sound","device":{"id":"aVBo...","name":"Dous's iPhone"}}
$ icloud findmy list --quiet --cached
[{"id":"aVBo...","name":"Dous's iPhone",...,"as_of":"2026-09-30T09:59:37Z","as_of_unix":1790762377}]
```

- A device is named by its ID or its name, ignoring case; a unique part of
  the name is enough.
- `list` shows what Apple last heard; `--locate` asks every device to
  report first (it wakes them). Coordinates are printed only with
  `--coords`. Positions are stored in the history as the app stores them.
- `list --cached` (and `show --cached`) asks Apple nothing: it prints the devices of the last
  refresh on this computer, the window's or a command's, each with `as_of`
  and `as_of_unix`, when that was. They are kept beside the history, in
  `devices.json` (private as the history is: name, model, battery, online,
  when the last fix was; never where). Before any refresh it is
  `not_cached`. It takes neither `--locate` nor `--coords`.
- `open ID` opens the window at that device (see the top of this page);
  the id is checked against the same file, with no request.
- `locate` asks for fresh fixes (the request goes to every device, as
  `--locate` does, and wakes them) and waits (30 s unless `--wait SECS`)
  until one from the named device newer than its last arrives, then prints
  it with its coordinates. A device that left the Apple ID while it waited
  is `not_found`.
- `history` prints the stored trail (24 h unless `--since`, e.g. `90m`,
  `7d`); a device ID already in the history needs no network.
- Lost Mode locks the device.
- `find_my_auth_required` comes after icloud-sessiond could not re-authorize
  with a stored password.
- `--data-dir DIR` keeps `history.db` in `DIR` instead of
  `~/.local/share/icloud-findmy`. Like the output flags, it may come before
  or after the command.
- `show DEVICE` is one device's row, as `list` gives it.

### icloud drive

```console
$ icloud drive --quiet status
{"files":93,"folder":"/home/me/iCloud Drive","folders":19,"last_sync":"2026-11-11T02:50:06Z",
 "not_synced":[{"path":"letter.pages","reason":"a package (a Pages document, say), which is not synced"}],
 "problem":null,"signed_in":true,"starts_at_login":true,"sync":"on"}
$ icloud drive --quiet sync --dry-run
{"done":["upload notes/todo.txt"],"dry_run":true,"pending":[],"problems":[],"skipped":[]}
```

- `list [FOLDER]` prints what is in the folder (or in FOLDER of it, and
  below with `--recursive`), `show PATH` one item. Both read
  `~/iCloud Drive` and the last listing of iCloud the sync kept: no
  network, nothing changed, and never a file's content. An item's `path`
  below the folder is its id. `downloaded` is false for what that listing
  names and the folder does not hold: not downloaded yet (the sync is off,
  or mid-way), or left in iCloud by the sync (a package, an app's folder, a
  name that cannot be a file here: what `status` lists as `not_synced`, and
  all below it), then with the `reason`. Hidden names and links are not
  listed, and nothing is listed or shown through a folder that is a link.
  `search WORDS [--in FOLDER]` lists the items, in every folder below, with each word in the name, case aside.

  ```console
  $ icloud drive --quiet show Docs/Plan.pdf
  {"downloaded":true,"kind":"file","local_path":"/home/me/iCloud Drive/Docs/Plan.pdf",
   "modified":"2026-11-11T02:50:06Z","name":"Plan.pdf","path":"Docs/Plan.pdf","size":48213}
  ```
- `open PATH` opens the file (or folder) in the desktop's program for it
  (`xdg-open`). A file that is still only in iCloud is downloaded first:
  that one file and nothing else, whether the background sync is on or
  off. It is brought as a sync brings it (the listing looked at again, so
  it comes as iCloud has it now; a temp file beside its name, dated as in
  iCloud, renamed onto no other file, recorded as in step), under the
  sync's own lock: a sync that is running is waited for (two minutes at
  most, then `busy`), none starts meanwhile, and the next one finds the
  file as one it brought itself. Nothing is sent, moved or removed, and
  the service is neither started, stopped nor asked. What a sync leaves in
  iCloud is not downloaded and nothing is opened (`not_downloaded`, the
  message saying why): an item with a `reason` (a package, an app's
  folder), a folder, a file whose folder here is a link or a file, and a
  name something else has taken here. Signed out it is
  `sign_in_required`, and a file that went from iCloud since the last
  listing `not_found`. A second `open` finds the file here and downloads
  nothing. There is no window, so `open` always takes a path.
- `start` turns the background service on, now and at login; the first sync
  downloads the whole Drive. `stop` turns it off.
- A file written into the folder reaches iCloud within about a minute.
  Removals go to the trash on the other side, never away for good.
- `sync` while the service is mid-sync waits up to two minutes, then fails
  with `busy`.
- While iCloud keeps the folder, each sync leaves an empty `.nosync` file in
  it (hidden, so never sent to iCloud): Omacloud leaves a folder holding one
  alone, so the files are never synced twice.
- `leave` hands the folder to Omacloud for good on this computer. First
  Omacloud must be installed (from <https://omacloud.computer>),
  set up (`omacloud init`) and syncing the folder (`omacloud folders add ~/iCloud Drive`),
  or `--to DIR` names a new or empty folder inside one Omacloud syncs, on the
  same disk, that the folder moves to. Then a last sync, the service turned
  off, the sync state kept aside in `~/.local/share/icloud-drive`, the
  `.nosync` file removed, and `omacloud sync`. iCloud keeps its copy as it
  was. From then on `sync` and `start` fail with `left_icloud`. Run it on
  each computer.

### icloud reminders

`list` and `show` print the reminders this computer holds: what the timer
last synced (a file edited in the last minute may not be in yet), or the
files themselves once the reminders left iCloud. No network, and nothing is
changed.

```console
$ icloud reminders --quiet list --list Groceries
[{"id":"1F2E3D4C-0000-4000-8000-000000000000","title":"Milk","list":"Groceries","due":"2026-11-18 09:00",
  "due_at":1794992400000,"all_day":false,"priority":"high","flagged":true,"tags":["dairy"],
  "notes":"Oat, 2 cartons","subtasks":[],"parent":null,"done":false}]
$ icloud reminders edit 1F2E3D4C-0000-4000-8000-000000000000 --done --quiet
{"id":"1F2E3D4C-0000-4000-8000-000000000000","title":"Milk","list":"Groceries","done":true,"changed":true}
```

- `list` prints the open reminders, the due ones soonest first, then the
  undated in their list's order; `--done` the completed ones, `--include-done` both.
  `--list NAME` keeps one list (case aside), `--flagged` the flagged.
  `search WORDS` takes the same options and keeps those with each word in the title, the notes or a tag.
  `--due-before WHEN` keeps what is due before WHEN and `--due-after WHEN`
  what is due at WHEN or later (WHEN as a file's `📅` takes it: a date,
  `today`, `"tomorrow 9:00"`, `+3d`); a reminder with no due date is in
  neither, so `--due-after today --due-before tomorrow` is today's.
  Subtasks are listed too, each naming its `parent`.
- A reminder's `id` is its record's UUID, which iCloud gives it for good:
  no edit of it or of another reminder changes it. `show`, `open`, `edit`
  and `delete` take it. Once the reminders left iCloud a line carries no id, and it is
  `List/Title`, which a retitle or a move of that reminder changes.
- `open ID` opens the window at that reminder (see the top of this page).
  Once the reminders left iCloud the window only says where the files are,
  and `open ID` opens it as that.
- `add`, `edit`, `delete` and `lists add|edit|delete` change iCloud at once: one write, no sync of anything
  else, and no file edited (the timer writes the list's file within a minute). `add TITLE` goes into `--list`
  (a name, case aside, or an id from `lists list`; without it, the only list of yours). `edit ID --done` completes
  a reminder and `--undone` reopens it; one that is so already is left as it is, with `changed: false` and exit 0.
  `delete ID --yes` moves it to Recently Deleted; `lists delete LIST --yes` deletes a list of yours and every
  reminder in it. They rewrite the bar widget's status file, so its card agrees at once, and record nothing in
  `GHOST_SOURCES`. Once the reminders left iCloud they are `left_icloud`: change the file. A list someone shared
  with you is changed as far as its owner lets you (`read_only` otherwise).

Reminders are changed in `~/Documents/Reminders`: one Markdown
file per list, named after it (`Groceries.md`; a `/` in the name becomes
`-`, and a second list of one name gets `Groceries 2.md`). The background
timer writes the folder after its first sync and keeps it and iCloud in
step every minute; `icloud reminders sync` does the same at once and says
what it did.

```markdown
# Groceries

- [ ] Milk #dairy 🚩 ⏫ 🔁 every week 📅 2026-11-18 09:00
    Oat, 2 cartons
    - [ ] A subtask
- [x] Eggs ✅ 2026-11-16

## Later

- [ ] Paint
```

- The heading and blank lines are layout. Any other line at the margin is a
  reminder, with a checkbox or not: `- [ ]` open, `- [x]` completed. Tick
  to complete, untick to reopen.
- A new line adds a reminder; a bare line of text is enough. A changed
  title is the same reminder (the closest of the old titles); a line
  rewritten beyond recognition is one reminder deleted and one added.
- Indented lines under a reminder are its notes. Subtasks made on an Apple
  device are written indented under their parent, as checkboxes, and can be
  ticked, edited and removed like any line; a new indented checkbox is
  added as a subtask of the line at the margin above it. Indenting or
  outdenting a line that is a reminder already does not move it.
- After the title come the marks Obsidian's Tasks plugin uses, in this
  order, each optional: `#tags` (letters, digits, `_`, `-`, `/`; not digits
  alone), `🚩` flagged, a priority (`⏫` high, `🔼` medium, `🔽` low; `🔺`
  and `⏬` are read as high and low), then `🔁 every week` (how it repeats)
  before the `📅`, and `✅ DATE` (the day it was completed) after it. Adding,
  changing or removing a tag, the flag or the priority changes the
  reminder. The repeat and the completion date are shown only: set a
  repeat in the app or on an Apple device. A title that itself ends with a
  tag or a mark is written with a backslash before it (`Fix \#bug`).
- A list's sections are `## Headings`, the reminders in none first. They
  are shown only: a line belongs to the section iCloud has it in, a new
  line is in none wherever it is written, and a section with nothing to
  show has no heading. Sections are read as the reminders-bridge project
  measured them, not from Apple's documentation.
- `📅 WHEN` at the end of a line is its due date: `2026-10-10` (all day),
  `2026-10-10 17:30`, `today` or `tomorrow` with an optional time, `17:30`,
  or `+30m`/`+2h`/`+3d`. It is written back as a date and time. Removing the
  `📅 WHEN` removes the due date; a 📅 followed by no date stays part of the
  title. Alerts set on an Apple device keep their own time.
- A removed line deletes its reminder (to Recently Deleted on Apple
  devices). More than 3 removed lines that are also most of the list delete
  nothing: the lines are written back, `sync` reports the file in
  `folder.restored` and a notification says so.
- A line whose box is changed to `[-]` (`- [-] Milk`, the mark Obsidian
  and other task tools read as cancelled) deletes its reminder too, and is
  the sure way to: asked for, where a line gone may have been lost, so it
  works for any number of lines and in a list someone shared with you. The
  line leaves the file with the next write. It deletes only the one
  reminder whose title it has exactly, when no other line or reminder of
  the file has that title: a marked line that was also retitled, or one
  of two with a title, deletes nothing, is written back, and a warning says
  so. A marked line that is no reminder's (new, or unlike any) adds
  nothing; a note that reads as one is written with a backslash before it.
- Open reminders come in the list's order, then those completed in the last
  7 days; a reorder made in the file is not kept.
- The files are the lists, as in Apple's app, and the file name is the
  list's name (the `# Groceries` heading is not read):
  - A new `.md` file makes a list of its name (without `.md`, as it is),
    in Apple's default colour, and its lines are added to it. It waits
    until the file has not changed for 10 seconds (`sync` names it in
    `folder.warnings` meanwhile). A name another list has (case aside)
    makes none, said once in `folder.warnings`.
  - A renamed file renames its list, keeping its reminders: a new file
    whose lines are more than half those of a list whose file is gone is
    that file. Line changes made with the rename are then edits.
  - A removed file deletes its list and its reminders (to Recently Deleted),
    and a notification says so; `folder.lists_deleted` names it. Only when
    the file is gone on two runs at least 50 seconds apart (the timer runs
    every minute; a file back in between starts again), no other list file
    went at the same time (remove one at a time), the folder holds another
    list's file, and the list is not shared with other people. Otherwise
    nothing is deleted and the file is written back, said in
    `folder.lists_kept`, `folder.warnings` and a notification.
  - Groups, sections, repeats and alerts are not changed in the files:
    change them in the app or on an Apple device. A list made in the app
    with the name of a file already there takes that file, and its lines
    are added to it.
  - A list someone else shared with you is synced (from their zone in
    iCloud's shared database) and shown in the window, marked as shared. It
    has a file like any other, its heading ending `(shared with you)`.
    A tick, a new line and an edited line are sent, as far as its owner
    lets you (the file of a list shared view-only is written back as
    iCloud has it, with a warning). A removed line deletes nothing of
    theirs: the line is written back, with a warning, however few they
    are; a reminder of it is deleted by marking its line `- [-]`, in the
    window or on an Apple device.
    The file removed does not delete the list, and renamed does not rename
    it: it is written back, or renamed back. One no longer shared goes,
    with its reminders, at the next sync. `sync` counts them in
    `shared_lists`.
- A file found in the folder before this computer wrote it (or with
  `folder.json` gone) only adds. Syncthing conflict copies
  (`Groceries.sync-conflict-….md`) give only ticks of open reminders and
  new lines, then are removed. A list deleted in iCloud takes its file
  along unless the file has edits never sent; then it stays, named in
  `folder.warnings`.

```console
$ icloud reminders --quiet sync
{"lists":2,"shared_lists":0,"reminders":5,"changed":0,"full":false,
 "folder":{"added":1,"edited":1,"deleted":1,"written":["Groceries.md"],"restored":[],"warnings":[],
  "lists_created":["Hardware"],"lists_renamed":[{"from":"Groceries","to":"Food"}],
  "lists_deleted":[{"list":"Old","file":"Old.md","reminders":3}],"lists_kept":[]}}
```

- `sync` fetches what changed in iCloud, then sends the files' edits and
  rewrites the files as iCloud has them. Without a network or signed out it
  fails (`offline`, `sign_in_required`) and the files keep their edits.
- `background` is what the systemd timer runs every minute: it syncs if the
  last sync is stale or a file changed, keeps the folder in step, and
  notifies about reminders that fell due.
- While iCloud keeps the folder it holds an empty `.nosync` file, so
  Omacloud leaves it on this computer instead of syncing it as well.

#### Leaving iCloud

Optional: nothing offers it, no window has a button for it, and at a terminal it asks you to type `leave`. Elsewhere it needs `--yes`, which an agent passes only when you asked to leave iCloud for this app.

`icloud reminders leave` hands `~/Documents/Reminders` to Omacloud for
good, on this computer: the files become the reminders, Omacloud carries
them to your other computers, and nothing here talks to iCloud again.
iCloud keeps its copy as it was; nothing there is deleted.

```console
$ icloud reminders --quiet leave --yes
{"folder":"/home/me/Documents/Reminders","left_at":1795000000,"already":false,"omacloud_synced":true,
 "lost":{"completed_long_ago":12,"alerts":2,"priority":0,"flagged":0,"lists_with_colour":3,"shared_lists":0,"groups":0,"lists_shared_with_you":0}}
```

1. Omacloud must be installed, set up and syncing `~/Documents`; each
   missing step fails with its code and the command that fixes it in
   `hint` (`omacloud_missing`, `omacloud_not_set_up`, `omacloud_folder_off`),
   and nothing changes.
2. It asks first (`--yes` where nobody can be asked), naming what stays
   behind in iCloud because a file cannot hold it: reminders completed over
   a week ago, alerts, list colours, groups, sharing,
   sections and repeats. `lost` counts them.
3. It syncs with iCloud a last time, folder step included; a folder not in
   step (a file put back, a warning, a new file still settling) fails with
   `folder_unsettled` and leaves nothing.
4. It records the leaving (`left-icloud.json` in the data directory),
   removes the `.nosync` file and runs `omacloud sync` (a failure is a
   warning: Omacloud's daemon takes the folder in anyway; `omacloud_synced`
   says which). Run again, it only does this last step (`already: true`).

Afterwards `sync` fails with `left_icloud`, and `background`, still
run by the timer every minute, sends no request: it writes a relative due
date (`📅 tomorrow 9:00`, `+2h`) as the date it means, and notifies about a
reminder when its due time comes if it saw it waiting before (one written
already past due is not news). Its data is `{synced: false, sync_error:
null, notified: [{list, title}], folder: null, left: true, pinned: [file]}`.
The window shows where the files are, with Open Folder. Leave on each
computer: one still on iCloud keeps its folder out of Omacloud until it
leaves too, and then the two copies are joined, deleting nothing.

### icloud mail

```console
$ icloud mail list --quiet --limit 1
[{"folder":"inbox","from":{"email":"ann@example.com","name":"Ann Example"},"has_attachments":false,"id":"tSU5CT1gvMTIz",
  "last_at":1796572800000,"message_count":2,"snippet":"Two for the 9:10, then.","subject":"Ferry","to_address":null,"unread":true}]
```

- Nothing is kept on this computer: every command asks iCloud then, so none
  works offline, and there is no `--data-dir`.
- Ids are what the commands print: a thread `t…`, a message `t…/m…` (from
  `show`), an attachment `a…`, a draft `draft:<number>`. A thread's
  id names the mailbox it was listed in, so the same conversation has
  another id in the Archive; a changed draft has a new id, which `draft
  edit` prints.
- **Sending asks first.** `send`, `reply`, `forward` and `draft send` ask on a terminal and need `--yes` anywhere else;
  `--dry-run` prints the request instead. An agent writes a draft (`draft
  add`, `draft add --reply-to THREAD`) and sends only when the person
  asked for it to be sent.
- A message's text is `-m TEXT`, `--message-file FILE`, or stdin when piped
  (`-m -` too); on a terminal with none, `$VISUAL` or `$EDITOR` opens. What
  is written here is plain text. `reply` answers the latest message
  received in the thread, quoted below (`--no-quote`), `-a` to everyone.
- `search` asks iCloud Mail for one text in one field a request, as its own
  search does: each word, `--from`, `--to`, `--subject` and `--exact` is a
  request and a thread must be found by all; `--any` is a request a word,
  `--none` leaves out what its words find, `--attachment` reads each found
  thread for its files. What iCloud cannot hold to is said in the summary
  and `meta.notes`.
- A list is 25 threads unless `--limit` (200 at most a request);
  `--page-token` with `meta.next_page_token` is the next page, and `--all` follows them. `show`
  marks nothing read without `--mark-read`.
- `delete` and `draft delete` move to iCloud Mail's Trash; `edit` marks threads read or unread
  (`--read`, `--unread`) or moves them (`--mailbox archive|inbox`). A command
  given several ids prints `{done, failed}` and exits 1 when any failed.
- `watch` looks at the Inbox when iCloud's push says Mail changed (the
  channel icloud.com keeps open), and every 15 minutes besides; when push
  cannot be had it says so once on stderr and looks every `--interval`
  seconds (30). It prints
  `{source:"mail", id, at, from, subject, text, unread}` for each thread
  with mail since the last look, oldest first: `id` the thread's, `at` when
  its last message came in Unix ms, `from` the sender. It starts from the
  newest mail there is, or from `--since`. A look that fails is said on
  stderr and tried again; signed out, it stops (`sign_in_required`).
- `open ID` takes a thread's or a draft's id, checks how it is written,
  asks iCloud nothing, and opens icloud.com's Mail with `xdg-open`.

### icloud calendar

```console
$ icloud calendar list --quiet --days 2
[{"all_day":false,"calendar":"Home","calendar_id":"home","end":"2026-12-07T15:00:00-07:00","id":"home/1F2E3D4C-0000-4000-8000-000000000000",
  "location":"Main St","recurring":false,"start":"2026-12-07T14:00:00-07:00","title":"Dentist"}]
```

- Nothing is kept on this computer: every command asks iCloud then, so none
  works offline, and there is no `--data-dir`.
- Ids: a calendar is its `id` from `calendar list`; an event is
  `<calendar>/<event>`, and an occurrence of a repeating event
  `<calendar>/<event>~<start>` (`~20261207T210000Z`, or `~20261207` for a
  whole day). What is not written so is `usage`.
- A DAY is `YYYY-MM-DD`, `today`, `tomorrow`, `yesterday`, `+N` or `-N`; a
  WHEN is a DAY (an all-day event), `DAY HH:MM`, `YYYY-MM-DDTHH:MM`,
  `HH:MM` (today) or RFC 3339; a length is `30m`, `1h30m`, `2d`. Times are
  read and printed in this computer's time zone.
- `list` covers `--days` (7) from `--from` (today); `--range today` one day, `--range week` Monday to
  Sunday around `--from`. `search` matches every word in the title, location
  or notes (attendees are not searched) over a year back and a year ahead
  unless `--since`/`--before` say otherwise, what is ahead first.
- `add` needs `--calendar`, `--title` and `--start`; without `--end`
  or `--length` it lasts an hour, or a day when all-day. `edit`
  changes what it names (`--location ""` clears; `--start` alone keeps the
  length). A repeating event, one occurrence or the series, is `read_only`
  for `edit` and `delete`. An event changed on another device since it was
  read is `conflict`.
- `watch` keeps the coming events in memory, read again when iCloud's push
  says the calendar changed and every 15 minutes besides (every
  `--interval` seconds, 60, while push cannot be had, said once on stderr),
  and prints, at the moment it is reached,
  `{source:"calendar", id, at, from, title, text, event, start, end, location?, minutes_before}`
  for each timed event as it reaches each lead of `--minutes-before`: `at`
  is that moment in Unix ms, `event` the event's id, `from` its calendar,
  `id` the event, its start and the lead together. All-day events are not
  printed. A first read that fails ends it; a later one is a `warning:` on
  stderr and is tried again.
- `open ID` checks how the id is written, asks iCloud nothing, and opens
  icloud.com's Calendar with `xdg-open`.

### icloud contacts

```console
$ icloud contacts --quiet show "ann lee"
{"addresses":[],"birthday":"1990-05-01","company":"Acme","department":null,"emails":[{"label":"work","value":"ann@acme.example"}],
 "first":"Ann","has_photo":false,"id":"1F2E3D4C-0000-4000-8000-000000000000","is_company":false,"job_title":null,"last":"Lee",
 "me":false,"middle":null,"name":"Ann Lee","nickname":null,"notes":null,"phones":[{"label":"mobile","value":"+1 555 010 0100"}],"urls":[]}
```

- A reading command (`list`, `search`, `show`, `export`, and the lookup
  `edit` and `delete` begin with) fetches every contact first, in one
  request, and leaves them in `~/.local/share/icloud-contacts/cache.json`;
  `--cached` reads that file instead, with no network. `--data-dir DIR`
  keeps it elsewhere.
- CONTACT is an id, `me` (the account's own card), an exact name whatever
  its case, an email address, a phone number by its digits, or a part of a
  name only one contact has. Several matches are `ambiguous`, and the hint
  lists them with their ids.
- `add` needs a name, a company, a phone or an email. `--phone`, `--email`
  and `--url` repeat and take `LABEL=VALUE` (`work=+1 555 0100`); without a
  label a phone is mobile, an email home, a URL homepage.
- `edit` sends field-level changes: what it does not name stays, what this
  tool does not show (photo, social profiles, related names, dates) is sent
  back untouched, and a card another device changed meanwhile keeps that
  change wherever the edit named another field. An empty value removes a
  field; `--remove-phone` matches by digits.
- `delete` cannot be undone from here: iCloud has no Recently Deleted for
  contacts. Only with `--yes` where nobody can be asked.
- `export` writes vCard 3.0, without photos: to `-o FILE` (replaced in one
  step), or to stdout, as the cards themselves with `--styled` and inside
  the JSON otherwise.
- `open [CONTACT_ID]` starts the Contacts window (the icloud-contacts
  package); with an id, which it looks for in the cache (no request), the
  window opens at that contact, or the window already open shows it.
- There is no `watch`: nothing in an address book happens at a time.

## JSON shapes

These are the `data` of the envelope (what `--quiet` prints). Stable:
fields are added, never renamed or removed without a note here.

### icloud auth

`status`, `sign-in` (and `--find-my`), `password add`, `password delete`,
`sign-out` (`sign-in` prints it once the
window closes, or at once with `--no-wait`; when the window closes without
success they print only the error):

```json
{"signed_in":true,"apple_id":"you@example.com","full_name":"Your Name","dsid":"1234567890","expires_at":1793000000,"signing_in":false,"find_my_authorized":true,"find_my_password_stored":false,"sign_out_reason":null}
```

`expires_at` is Unix seconds (null for a sign-in without "Keep me signed
in"); `sign_out_reason` says why the account was last signed out, or why
the last sign-in could not be kept.

| Command | `data` |
|---|---|
| `validate` | `{dsid, apple_id, webservices:{"findme":"https://...",...}}` (keys sorted) |
| `icloud skill install`, `skill remove` | `{paths:[path], notices:[text]}` |
| `icloud leave` | `{left:[{app, result}], skipped:[{app, why}], failed:{app, code, message} or null}`: `app` is `notes`, `reminders`, `drive` or `photos`; `result` is that app's own `leave` data |
| `icloud leave --dry-run` | `{apps:[{app, name, folder, state, code?, message?, hint?}]}`: `state` is `ready`, `left`, `not_used`, `not_installed`, or `omacloud` (Omacloud not ready for that folder: `code`, `message`, `hint` as `leave` would fail) |
| `icloud skill show` | not JSON: the Markdown |

### icloud notes

NOTE is a vault path (`Groceries.md`, `Trips/Kyoto.md`; `.md` optional), an
apple-note-id, or a title exactly one note has (ignoring case). A note outside
any folder (in Notes' default folder) is at the top of the vault, and its path
is its file name; a folder's notes are in its directory. A folder is F, its
path: `""` is All Notes, every note; `.` is Notes, the default folder, which
holds the notes at the top alone (`Notes` names it too, unless a folder of yours
has that name). Notes is listed right after All Notes; it cannot be renamed or
deleted (`default_folder`) and holds no folder, and a note made without
`--folder` goes into it.

| Command | `data` |
|---|---|
| `status` | `{vault, cloned, title_mode, sync_tool, sign_in_known, signed_in, apple_id, sign_in_days_left, lock:{held_by, app_open}, notes, folders, flagged:{FLAG:[path]}}` |
| `folder list` | `[{folder, name, notes, default}]` (`folder` `""` is the vault root, All Notes, then `.`, Notes, the default folder, `default` true on it; a folder's count includes its subfolders', Notes' only the notes at the top. A vault no pull has moved to this layout yet has a `Notes` folder as its default instead) |
| `list` | `[{path, folder, file, title, snippet, modified, modified_ms, id, flags}]` (`--folder` includes descendants, matching the window and folder counts) |
| `show` | `{path, folder, file, title, id, modified, modified_ms, flags, read_only, body, text?, attachments:[{name, path, image}], conflicts:[{local:[line], remote:[line], before:[line], after:[line]}], conflicts_unreadable, has_synced_copy}` |
| `search` | `[{path, folder, file, title, snippet}]` |
| `add` | `{action:"new", path, folder, file, title, sync?}` |
| `edit --body\|--file\|--stdin` | `{action:"write", path, changed, sync?}` (text that no longer holds the link of one of the note's attachments removes that attachment at the next push, on every device: `usage` without `--yes`; `--force` does not stand in for it) |
| `edit --title`, `edit --folder` | `{action:"rename"\|"move", path, from, title?, sync?}` |
| `delete` | `{action:"delete", path, sync?}` |
| `edit --toggle` | `{action:"toggle", path, line, text, sync?}` |
| `attachment add` | `{action:"attach", path, file, link, sync?}` (`file`: the copy, a vault path under the note folder's `attachments/`, renamed `name 2.ext` when the name was taken; `link`: the line added at the end of the note, `![name](attachments/name)` for a PNG, JPEG, HEIC, TIFF, GIF or WebP and `[name](attachments/name)` for anything else. The next push uploads the file; `status` and `push --dry-run` show the note as `update` with `remark: "adds the attachment NAME"`. FILE is a regular, non-empty file of at most 100 MB) |
| `attachment delete` | `{action:"detach", path, file, sync?}` (FILE is the attachment's file name, `name` in `show`'s `attachments`; `file`: its vault path under the note folder's `attachments/`. The link is taken out of the note's text, with its line when nothing else is on it; the next push removes the attachment in iCloud, on every device, and deletes the file here. `status` and `push --dry-run` show the note as `update` with `remark: "removes the attachment NAME"`. Needs `--yes` when nobody can be asked: `usage`. No attachment of that name: `not_found`. A read-only note: `read_only`. A file added by `attach` and never pushed is only unlinked: its copy stays in `attachments/`) |
| `resolve` | `{action:"resolve", path, choices, sync?}` |
| `recover` | `{action:"recover", path, how, backup, message, sync?}` |
| `export` | `{action:"export-pdf", path, pdf}` |
| `folder add`, `folder edit`, `folder delete` | `{action:"new-folder"\|"rename-folder"\|"delete-folder", folder, from?, sync?}` |
| `sync [--only pull\|push]`, `clone` | `{ok, runs:[{command, ok, exit_code, result}], log, error?}`; `result` is the engine's data for that run, or `{error:{code, message, hint?}}` when it failed; `error` (with `ok:false`) says why the whole command failed, and the exit code is 1. `sync` is one engine run (`icloud-notes-sync sync`) reported as two runs, `push` then `pull` (no `pull` after a refused sign-in) |
| `sync` under a change's `--push` | the same object as `sync?`, or `{ok:false, error}` when the sync could not start (signed out, icloud-sessiond unreachable, …) |
| `sync --only push --dry-run`, `history [--records]`, `diff`, `revert` | the engine's own output (below: `push --dry-run`, `history`, `diff`, `restore`) |

`flags`: `new` (not synced yet), `conflict`, `read-only`, `missing-id`,
`foreign-id`, `conflict-copy` (a Syncthing conflict copy,
`<name>.sync-conflict-<date>-<time>-<device>.md`: never synced; merge what
you want from it into the note and delete it), `tables`. `modified` is UTC
ISO 8601.

### icloud-notes-sync (the engine, in the icloud-notes package)

| Command | `data` |
|---|---|
| `status` | `{entries:[{kind, file, resolution, reason?, ...}], unchanged, notices}` |
| `push` (and `--dry-run`) | `{dryRun, pushed?, entries:[{kind, file, resolution, outcome?:{succeeded, message}, ...}], unchanged, notices}`; a push with an entry whose `outcome.succeeded` is false (iCloud refused the change) prints this all the same and exits 1 |
| `pull` | `{added, updated, merged, removed, changes:[{kind, file}], conflicts, notices, ...}` |
| `clone` | `{written, writtenShared, attachmentsDownloaded, notices, ...}` |
| `history` | `{mode:"epochs", epochs:[{id, timestamp, changed, carriedOver}]}`; with `--records`, `{mode:"records", records:[...]}`. A history file that can't be read is left out and named in `notices:[{level, message}]` (absent otherwise; a warning on stderr in text mode) |
| `diff` | a snapshot ref: `{kind:"snapshot", from, to, hasDifferences, text}`; an epoch ref: `{kind:"epoch", epochId, hasDifferences, sections:[{label, skipped, hasDifferences?, text}]}` (no top-level `text`). The whole diff's text is always in `meta.text` |
| `restore` | `{file}` |
| `sync` | `{push, pull, vault_info}` (below) |
| `vault-info` | `{vault, cloned, stateDir, stateFile, titleMode, defaultFolderDir, notes, lockPath, left}` (`left`: the vault left iCloud here; `titleMode` is then the one it had) |
| `leave [--yes]` | `{folder, left_at, kept_state, omacloud_synced, already}` (see icloud notes above); `background` then answers `{synced:false, step:"left"}` |
| `background [--every SECS]` | `{synced, step}`, plus `sync`'s `{push, pull, vault_info}` when it synced. What the Notes app runs every minute (its window while open, its timer while closed): `step` is `due` (the last sync is `--every` old, default 900, or there was none) or `changes` (local changes to push made since the last sync started), and then it syncs as `sync` does, never with `--yes`; or `settling` (a change younger than 10 s), `idle`, `signed_out` or `session_unavailable` (a due sync with nobody to sync as), and nothing else happens. A change a sync left behind waits for the next due sync or a new edit. Deciding needs no network and no lock and writes nothing; every sync (`sync` too) records its start and outcome in `background.json` beside the state. Exit 0 when it did not sync, else `sync`'s (0, or 1 when a half failed); text mode prints nothing then |

See `/usr/lib/icloud-notes/icloud-notes-sync COMMAND --help`. `sync` (push,
then pull, in one run: what the app runs) prints `{push, pull, vault_info}`
even when a half failed: each half is `{ok, exit_code, result, lines}`
(`result` the command's own data, `lines` its human report) or `{ok,
exit_code, error}` (`exit_code` 0 or 1); `pull` is null when it did not run (the push found the
sign-in gone or refused, or iCloud out of reach), and `vault_info` is what
`vault-info` would print after it. A push half that ran but had a change
refused is `{ok:false, exit_code:1, result, lines, error}` with the error
`push_rejected`: its result and its error both; so is one whose push, run
again after the pull to send a move it had refused, failed (the error is
that second run's, e.g. `cloudkit_request_failed`). It exits 1 if either half
failed, 0 otherwise; each failed half's `error.code` says why. `stateDir` is the engine's state directory,
`.icloud-notes` (or a layout 3 vault's `.icloud-md`, until a command that
takes the lock moves it; see notes-sync/docs/DESIGN.md §1). In a machine
mode progress goes to stderr as `icloud-notes:progress:...` lines.

### icloud photos

| Command | `data` |
|---|---|
| `status` | `{signed_in, sign_in_error, mock, catalog, catalog_exists, assets, albums, downloaded, last_sync, last_sync_unix, incremental_sync_ready, library_dir, cache_dir, settings, download_mode, left}`: `left` is `{at, folder}` once Photos left iCloud here, else null |
| `sync` | `{mode:"full"\|"incremental", assets, removed, albums, fell_back}` |
| `album list` | `[{id, name, count}]` |
| `list` | `[{id, filename, created, created_unix, kind:"photo"\|"video"\|"live"\|"screenshot", size, width, height, local_path, live_path, thumb_path, favorite, duration, title, caption, keywords:[word], latitude, longitude}]`: `duration` a video's seconds, else null; `title` (the title Photos on a Mac gives) and `caption` null when there is none; `latitude` and `longitude` in degrees, null for an item that does not say where it was taken; `thumb_path` the item's preview in the cache, null until `thumb` or the window fetched it |
| `search` | `list`'s rows; with `--near` each also has `distance_km`, with `--like` its `score` (Recall's: higher is more like the words) |
| `show` | a `list` row plus `{master_id, deleted, change_tag, original_type, live_type, medium_path, albums:[{id, name}]}` |
| `export --thumb` | `{id, path, cache_path}` |
| `previews` | `{fetched, failed, missing, remaining, covered, total}`: `missing` items had no preview before it ran, `remaining` have none now, `covered` of the `total` items have one; exit 1 with the data when `failed` is not 0 |
| `export` | `[{id, path, live_path, live_error} \| {id, error}]`, one per id asked for, in order |
| `open` | `{id, path, opened}` |
| `copy` | `{id, path, type:"image/jpeg"\|"image/png"}` |
| `wallpaper` | `{id, path}` (the file the background now points at) |
| `add` | `{files:[{file, asset_id, master_id, duplicate} \| {file, error}], uploaded, duplicates, failed, album, album_error, sync, sync_error, not_in_catalog}`; a sync that failed after the upload is `sync_error` (the files are in iCloud, `not_in_catalog` lists them), exit 1 |
| `delete` | `[{id, deleted, already, error?}]` |
| `undelete` | `[{id, restored, already, error?}]` |
| `prune` | `{removed}` |
| `sign-in` | `{started, mock}` |
| `config` | `{library_dir, download, file, saved}` |
| `leave` | `{folder, left_at, downloaded, albums, omacloud_synced, already, warnings:[text]}`: `downloaded` items fetched now, `albums` album files written; `omacloud_synced` false when `omacloud sync` failed (its next sync takes the folder in) |

### icloud findmy

| Command | `data` |
|---|---|
| `list`, `locate` (`show`: one row) | `[{id, name, model, class, battery_percent, charging, online, lost_mode, can_play_sound, can_lost_mode, last_fix:{time, timestamp_ms, age_secs, accuracy_m, is_old, lat?, lon?} \| null}]` (`last_fix` is `null` for a device with no fix; `locate`: one object, with coordinates) |
| `list --cached` (`show --cached`) | the same rows, never with `lat` or `lon`, each with `{as_of, as_of_unix}`: when Apple was last asked, in RFC 3339 and in Unix seconds |
| `sound`, `lost-mode` | `{action:"play_sound"\|"lost_mode", device:{id, name}}` |
| `history` | `{device:{id, name}, since, points:[{time, timestamp, lat, lon, accuracy_m, battery_percent}]}` |
| `prune` | `{deleted, remaining, retention_days}` |

### icloud drive

| Command | `data` |
|---|---|
| `status` | `{sync:"on"\|"off", starts_at_login, signed_in, folder, files, folders, last_sync \| null, problem:{code, message, hint \| null} \| null, not_synced:[{path, reason}]}`; `not_synced` is everything the last sync left out: packages, app folders, links, hidden names in iCloud, names iCloud does not take, names that differ only by case, and a move or rename that iCloud or the folder refused (its `reason` says why; the item is left as it is on both sides, everything else syncs, and each sync tries the move again) |
| `sync` | `{done:[line], problems:[line], pending:[path], skipped:[line], dry_run}`; `done` is what was carried out (with `--dry-run`: what would be), one line each; exit 1 with data when `problems` is not empty (a refused move or rename is in `problems` and in `skipped`) |
| `start`, `stop` | `{sync:"on"\|"off", folder}` |
| `list` | `[item]`, by path; an item is `{path, name, kind:"file"\|"folder", size \| null, modified \| null, downloaded, local_path \| null, reason?}`: `path` below the folder (the id), `size` in bytes (null for a folder), `modified` in RFC 3339 (null for a folder that is only in iCloud), `local_path` where it is on this computer (null while `downloaded` is false), `reason` why the sync leaves it in iCloud, when it does |
| `show` | the item |
| `open` | `{path, local_path, opened: true}` |
| `leave` | `{folder, left_at, omacloud_synced, warnings:[text]}`: `folder` is where Omacloud syncs the files now; `omacloud_synced` false when `omacloud sync` failed (its next sync takes the folder in) |
| `status` after `leave` | `{sync:"off", left:{at, folder}, folder}` |

Its error codes are in the table under [Error codes](#error-codes).

### icloud reminders

| Command | `data` |
|---|---|
| `list` | `[reminder]`; a reminder is `{id, title, list, due \| null, due_at \| null, all_day, priority \| null, flagged, tags:[name], notes, subtasks:[{id, title, done}], parent \| null, done}`: `list` the list's name, `due` a date or a date and time here (`2026-10-10`, `2026-10-10 17:30`), `due_at` that instant in Unix milliseconds (an all-day one's day start), `priority` `high`, `medium` or `low`, `parent` the id of the reminder it is a subtask of |
| `show` | the reminder |
| `search` | as `list` |
| `add`, `edit` | `{id, title, list, done, changed}`: `done` as it now is, `changed` false when it was so already (`add`: `done:false, changed:true`); `warning` when the status file for the bar could not be rewritten |
| `delete` | `{id, title, list, deleted: true, warning?}` |
| `lists list` | `[{id, name, color \| null, shared, shared_with_you, reminders}]` (`reminders`: the open ones) |
| `lists add`, `lists edit` | `{id, name, warning?}` |
| `lists delete` | `{id, name, reminders, warning?}` (`reminders`: how many were deleted with it) |
| `sync` | `{lists, shared_lists, reminders, changed, full, folder}` (`lists` counts every list; `shared_lists` those of them someone else shared with you, whose files never delete): `folder` is `{added, edited, deleted, written:[file], restored:[{list, file, kept}], warnings:[text], lists_created:[name], lists_renamed:[{from, to}], lists_deleted:[{list, file, reminders}], lists_kept:[{list, file, why}]}`, what the files in `~/Documents/Reminders` changed in iCloud, the files written, the files put back because they no longer listed `kept` reminders that were most of their list, each problem (a list whose run failed, a conflict copy removed unread or left, a file of a deleted list left, a new file not made into a list or still settling, a removed list file written back), the lists made from new files, renamed after their files, and deleted with their removed files (`reminders`: how many went with it), and the lists whose removed file was written back instead (`why`); or null with no home directory. Exit 1 with the data when `restored` or `warnings` is not empty |
| `background` | `{synced, sync_error, notified:[{id, title}], folder}`; exit 0 also when the sync failed (`sync_error` says why). `folder` as for `sync` (null when changed files are waiting for a sync; a new file still settling is not named here); a folder run that failed is one entry in its `warnings` |
| `background` (after `leave`) | `{synced: false, sync_error: null, notified:[{list, title}], folder: null, left: true, pinned:[file]}`: no request to iCloud; `pinned` names the files whose relative due dates were written as dates |
| `leave` | `{folder, left_at, already, omacloud_synced, lost}`: `left_at` in seconds since the epoch; `already` when it had left before (then `lost` is null); `lost` is `{completed_long_ago, alerts, priority, flagged, lists_with_colour, shared_lists, groups, lists_shared_with_you}`, what stays behind in iCloud (`lists_shared_with_you`: others' lists, whose files stay as they were) |
| (syncs) | `sync` and `background` also carry `warning` naming the records (`Reminder/<UUID>: why`) a sync skipped because it couldn't read them; the rest synced, the skipped ones keep their cached copy; that alone still exits 0. It also says when lists shared with you could not be read: they keep their cached copy, your own lists synced, and that alone exits 0 too |

### icloud mail

| Command | `data` |
|---|---|
| `list` | `[thread]`, newest first, with `meta: {folder, next_before?, next_page_token?}`; a thread is `{id, subject, folder:"inbox"\|"archive"\|"sent", snippet, from:{name, email} \| null, to_address, message_count, unread, has_attachments, last_at}`: `last_at` when its last message came, in Unix ms; `to_address` the address of yours it came to, null in a list |
| `search` | `[thread]`, with `meta: {query, refinements?, notes?}` |
| `show` | `{thread, messages:[message]}`; a message is `{id, thread_id, outgoing, from:{name, email}, to:[…], cc:[…], reply_to:[…], subject, date, text, has_html, message_id, attachments:[attachment]}` (`date` in Unix ms; with `--html`, `html` in place of `has_html`); an attachment is `{id, filename, mime_type, size, inline}` |
| `edit`, `delete`, `draft delete` | `{done:[id], failed:[{id, error:{code, message}}]}`; exit 1 with the data when `failed` is not empty |
| `send`, `reply`, `forward`, `draft send` | `{thread_id}`: the thread a reply went into, null for a new message |
| `send --dry-run`, `reply --dry-run`, `forward --dry-run` | `{dry_run: true, request:{from?, to, cc, bcc, subject, text, reply_to_message_id?, attachments?:[{filename, mime_type, size}]}}` |
| `draft add`, `draft show`, `draft edit` | the draft: `{id, from, to:[{name, email}], cc, bcc, subject, text, thread_id \| null, attachments:[attachment], updated_at}`; a file just attached has an empty `id` until `draft show` |
| `draft list` | `[draft]`, each with `snippet` in place of `text` |
| `attachment list` | `[{message_id, attachment}]` |
| `attachment save` | `{id, path, size, content_type}`; with `-o -` the bytes alone on stdout |
| `export -o FILE` | `{id, path, size}`; without `-o FILE` the message alone on stdout |
| `address list` | `[{name, email}]` |
| `open` | `{id, url, opened: true}` |
| `watch` | no envelope: one object a line (see [icloud mail](#icloud-mail)) |

### icloud calendar

| Command | `data` |
|---|---|
| `calendar list` | `[calendar]`, by name; a calendar is `{id, name, color?, writable}` |
| `list`, `search` | `[event]`; an event is `{id, calendar_id, calendar, color?, title, start, end, all_day, location?, notes?, recurring}`: `start` and `end` in RFC 3339 in this computer's zone, or `YYYY-MM-DD` with the end exclusive for an all-day one |
| `show` | the event with `{repeat?, attendees:[{name?, email?, answer, organizer}], alarms:[{minutes_before, how?}], link?}`: `answer` is `accepted`, `declined`, `tentative` or `pending`, else iCloud's own word |
| `add`, `edit`, `delete` | `{id}` |
| `open` | `{id, url, opened: true}` |
| `watch` | no envelope: one object a line (see [icloud calendar](#icloud-calendar)) |

### icloud contacts

| Command | `data` |
|---|---|
| `list`, `search` | `[contact]`, by last name; a contact is `{id, name, first, middle, last, nickname, company, job_title, department, is_company, me, phones:[{label, value}], emails:[{label, value}], urls:[{label, value}], addresses:[{label, street, city, state, postal_code, country, country_code}], birthday, notes, has_photo}`: a field the card lacks is null, `name` is what the list shows (the company's for a company card), `me` marks the account's own card, `birthday` is `YYYY-MM-DD` or `MM-DD` without a year |
| `show` | the contact |
| `add`, `edit` | `{action:"add"\|"edit", contact, warning?}`: the contact as iCloud saved it; `warning` when iCloud took the change and this computer's cache could not be updated |
| `delete` | `{action:"delete", contact:{id, name}, warning?}` |
| `export` | `{action:"export", count, file?, vcard?}`: `vcard` (the text) when there is no `-o` |
| `sync` | `{contacts, changed}` |
| `status` | `{signed_in, contacts}`: `contacts` counts the cache; exit 1 with the data when signed out |
| `open` | `{id, url, opened: true}` |

### Status files for the bar widget

Not command output: two files the background processes leave in
`$XDG_RUNTIME_DIR/icloud/` (mode 700, the files 600) for the bar widget
(`manifest.json`, `plugin/`) to watch. Each is replaced whole (written
beside, then renamed), goes with the login session, and holds no Apple ID,
name, cookie or note. `at` is when it was written, in Unix seconds. Fields
are added, never renamed.

| File | Written by | Shape |
|---|---|---|
| `session.json` | icloud-sessiond, as it starts and whenever one of these changes | `{signed_in, signing_in, expires_at, signed_out, at}`: `expires_at` in Unix seconds, 0 when unknown or signed out; `signed_out` is true when the sign-in ended without `icloud auth sign-out` (Apple ended the session, the keyring lost it), false before anyone signed in and after a sign-out that was asked for |
| `reminders.json` | `icloud reminders background` (the timer, each minute) and `add`, `edit`, `delete` as they change one, on the default data directory only: a run with `--data-dir` writes none | `{due, titles, items, open, at}`: `due` counts the open reminders due by the end of today, the overdue ones among them; `titles` are the first 5 of them, soonest first, each one line of at most 80 characters; `items` are the same five as `{id, title}`, `id` the one `open`, `done` and `undone` take, left out where the reminder has none; `open` counts every open reminder. Also written once the reminders left iCloud, from the files: then no item has an id and there is no `open` |

A `reminders.json` older than five minutes is one whose timer stopped. There
is none for Notes, Photos, Find My or iCloud Drive: the widget asks
`icloud drive --quiet status`, `icloud photos --quiet status`,
`icloud notes --quiet status`, `icloud findmy list --quiet --cached`,
`icloud notes --quiet list --limit 3` and `icloud photos --quiet list
--limit 5` when its card opens, none of which reaches the network. What it
runs that does: `icloud reminders edit ID --done --quiet` (and `--undone`) for a
box ticked on the card, and `icloud photos export --thumb --quiet ID` for a newest
photo with no preview in the cache yet, each photo once and a round of them
no more often than every ten minutes, only while signed in. To hold to that
when the shell starts again, the widget keeps one file of its own beside
the two above, `widget-thumbs.json`: `{at, tried}`, when the last round
started and the ids asked for, 500 at most. It goes with the login session
like the others, and nothing else reads it.

## Recipes

**Sync notes and read one**

```bash
icloud notes --quiet sync                      # exit 1: .error.code sign_in_required: ask the user to sign in; offline: retry later
icloud notes --ids-only search "dentist"       # the paths of matching notes
icloud notes show --quiet "Dentist.md" | jq -r .body
```

**Add a note and push it**

```bash
icloud notes add --quiet "Meeting 30 Sep" --folder Work --body "- agenda" --push
# exit 1, error.code "vault_busy": Notes is open; ask the user to quit it or add it there
# exit 1 with data: written locally, not synced (.sync.error.code sign_in_required); after the user signs in: icloud notes sync
```

**Append to a checklist and tick an item**

```bash
icloud notes edit --quiet Groceries --append --body "- [ ] jam"
icloud notes show --quiet Groceries | jq -r .body   # find the line number (first line is 1)
icloud notes edit --quiet Groceries --toggle 3 --push
```

**Attach a file to a note**

```bash
icloud notes attachment add --quiet Groceries ~/Pictures/receipt.png --push
```

**Remove an attachment from a note** (it is deleted on every device)

```bash
icloud notes show --quiet Groceries | jq -r '.attachments[].name'
icloud notes attachment delete --quiet Groceries receipt.png --yes --push
```

**Resolve a conflict**

```bash
icloud notes --ids-only list --flag conflict
icloud notes show --quiet "Work/Plan.md"       # .conflicts[i].local / .remote
icloud notes --quiet resolve "Work/Plan.md" --choices local,both --push
# .conflicts_unreadable true instead: icloud notes recover "Work/Plan.md" --strip
```

**Download the photos of an album**

```bash
icloud photos --quiet sync
icloud photos album list --quiet                   # pick the album's id
icloud photos --ids-only list --album "$ID" | xargs -r icloud photos export --quiet --out ~/Downloads/album
```

**Locate a device and play a sound**

```bash
icloud findmy --quiet locate "iPhone" --wait 30     # exit 1, find_my_auth_required: ask for icloud auth sign-in --find-my
icloud findmy sound --quiet "iPhone" --yes
```

**What is due today, and show one in the window**

```bash
icloud reminders --quiet list --due-before tomorrow | jq -r '.[] | "\(.id)  \(.due)  \(.title)"'
icloud reminders open "$ID"                    # the Reminders window, at that reminder
```

**Find a file in iCloud Drive**

```bash
icloud drive --quiet search "plan pdf" | jq -r '.[] | "\(.path)  \(.downloaded)"'
icloud drive open "Docs/Plan.pdf"              # in your program for it
```

**Add a reminder, tick one**

```bash
icloud reminders lists list --quiet | jq -r '.[].name'
icloud reminders add --quiet "Renew passport" --list Personal --due "2026-11-01 09:00"
icloud reminders edit --quiet "$ID" --done
```

**Or through the files, applied now**

```bash
ls ~/Documents/Reminders                       # one file per list
printf -- '- [ ] Renew passport 📅 2026-11-01 09:00\n' >> ~/Documents/Reminders/Personal.md
icloud reminders --quiet sync | jq .folder     # exit 1: read .folder.restored and .folder.warnings
printf -- '- [ ] Screws\n' > ~/Documents/Reminders/Hardware.md   # a new list, within a minute
```

**Answer a mail as a draft (send only when asked)**

```bash
icloud mail search --quiet --from ann --limit 5 | jq -r '.[] | "\(.id)  \(.subject)"'
icloud mail show --quiet "$THREAD" | jq -r '.messages[-1].text'
icloud mail draft add --quiet --reply-to "$THREAD" -m "Two for the 9:10, then."
icloud mail draft send "$DRAFT" --yes          # only when the person said to send it
```

**This week's events, and one in full**

```bash
icloud calendar list --quiet --range week | jq -r '.[] | "\(.start)  \(.title)"'
icloud calendar show --quiet "$EVENT"
```

**Open whatever a command listed**

```bash
icloud open notes:Groceries.md                 # the app's name, a colon, the id (as GHOST_SOURCES writes it)
```

**Every command, for a program**

```bash
icloud schema --quiet | jq '.commands | length'
icloud schema mail.send                        # one command: options, effect, output, error codes
```

## Every command

Made by `icloud schema --markdown` from the parser and the records
(`cli/src/records/`); a test fails when this differs from what the command
prints, so it cannot drift. `icloud schema` gives the same as JSON.

<!-- icloud schema --markdown: start -->
### icloud auth

#### `icloud auth status`

The sign-in: signed_in, apple_id, full_name, dsid, expires_at, signing_in, find_my_authorized, find_my_password_stored, sign_out_reason

effect: read; works without the sign-in.

- data: `status = {signed_in, apple_id, full_name, dsid, expires_at (Unix seconds, or null), signing_in, find_my_authorized, find_my_password_stored, sign_out_reason}; signed out, the same data and exit 1`
- errors: `error`, `keyring_unavailable`, `session_service`, `usage`

#### `icloud auth sign-in`

Open the sign-in window (Apple's page: password and 2FA, typed by a person) and wait for it

effect: write; works without the sign-in; --dry-run: native.

| Argument | Type | Default | Description |
|---|---|---|---|
| `--find-my` | boolean |  | Authorize Find My (Apple asks for the password again) instead of signing in |
| `--no-wait` | boolean |  | Print the status at once instead of waiting; poll `icloud auth status` until signing_in is false |
| `--dry-run` | boolean |  | Say that the window would open, and open nothing |

- data: `status, once the window closed (with --no-wait, at once); --dry-run: {dry_run: true, status}`
- errors: `error`, `find_my_auth_not_completed`, `keyring_unavailable`, `session_service`, `sign_in_not_completed`, `sign_in_required`, `usage`

#### `icloud auth sign-out`

Forget the account and the sign-in window's profile: every iCloud app is signed out

effect: write; works without the sign-in; --dry-run: native.

| Argument | Type | Default | Description |
|---|---|---|---|
| `--dry-run` | boolean |  | Say what would be forgotten, and forget nothing |

- data: `status, signed out; --dry-run: {dry_run: true, status}`
- errors: `error`, `keyring_unavailable`, `session_service`, `usage`

#### `icloud auth validate`

Whether Apple accepts the sign-in: {dsid, apple_id, webservices}

effect: read; needs the sign-in.

- data: `{dsid, apple_id, webservices: {name: url}}; --ids-only the webservices' names`
- errors: `bad_response`, `error`, `http`, `keyring_unavailable`, `network`, `offline`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

#### `icloud auth password add`

Store the Apple ID password in the keyring, so Find My re-authorizes by itself

effect: write; needs the sign-in; --dry-run: native.

| Argument | Type | Default | Description |
|---|---|---|---|
| `--dry-run` | boolean |  | Check that a password could be stored (signed in), read none and store nothing |

- data: `status, with find_my_password_stored; --dry-run: {dry_run: true, status}`
- errors: `bad_response`, `error`, `http`, `keyring_unavailable`, `network`, `offline`, `password_rejected`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

#### `icloud auth password delete`

Remove the stored password from the keyring, then print the status

effect: delete; works without the sign-in; --dry-run: native.

| Argument | Type | Default | Description |
|---|---|---|---|
| `--yes` | boolean |  | Remove it without asking: only when the person asked |
| `--dry-run` | boolean |  | Say what would be removed, and remove nothing |

- data: `status, with find_my_password_stored false; --dry-run: {dry_run: true, status}`
- errors: `cancelled`, `error`, `keyring_unavailable`, `session_service`, `usage`

### icloud mail

#### `icloud mail list`

List threads in a mailbox, newest first

effect: read; needs the sign-in.

| Argument | Type | Default | Description |
|---|---|---|---|
| `--mailbox`, `-f` | inbox \| archive \| sent \| all | `inbox` | Which mailbox: the Inbox, the Archive, Sent, or the three together |
| `--limit`, `-n` | integer | `25` | Maximum number of threads a page (iCloud gives at most 200 a mailbox) |
| `--before` | integer |  | Only threads with mail before this time (Unix ms) |
| `--since` | integer |  | Only threads with mail after this time (Unix ms) |
| `--unread` | boolean |  | Only unread threads |
| `--page-token` | string |  | The page after the one whose meta.next_page_token this is (with the same command and options) |
| `--all` | boolean |  | Follow the pages, up to 1000 items (meta.next_page_token says where any rest begin) |

- data: `[{id, subject, folder, snippet, from: {name, email} | null, to_address: null, message_count, unread, has_attachments, last_at (Unix ms)}]`
- meta: `{mailbox, next_page_token?}`
- errors: `bad_response`, `error`, `http`, `keyring_unavailable`, `network`, `offline`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

#### `icloud mail search`

Search the Inbox, the Archive and Sent, by words and refinements

effect: read; needs the sign-in.

| Argument | Type | Default | Description |
|---|---|---|---|
| `QUERY` | string, repeatable |  | Words to search for (all must match); optional when a refinement is given |
| `--from` | string |  | Sender name or address |
| `--to` | string |  | Recipient name or address |
| `--subject` | string |  | Words in the subject |
| `--exact` | string |  | A phrase that must appear (iCloud finds its words in any order) |
| `--any` | string |  | Words where at least one must appear |
| `--none` | string |  | Words that must not appear |
| `--date` | string |  | Date range: last_7_days, last_30_days, last_90_days, or a year (2025) |
| `--since` | integer |  | Only mail after this time (Unix ms) |
| `--before` | integer |  | Only mail before this time (Unix ms) |
| `--in` | inbox \| archive \| sent |  | Only this mailbox (default: all three) |
| `--attachment` | any \| images \| pdfs \| calendar_invites \| documents \| spreadsheets \| presentations \| media \| zip_files |  | Only mail with an attached file of this kind |
| `--limit`, `-n` | integer | `25` | Maximum number of threads a page |
| `--page-token` | string |  | The page after the one whose meta.next_page_token this is (with the same command and options) |
| `--all` | boolean |  | Follow the pages, up to 1000 items (meta.next_page_token says where any rest begin) |

- data: `[thread], as mail.list gives them`
- meta: `{query, refinements?: {from, to, subject, exact, any, none, date_since, date_before, in, attachment}, notes?: [text], next_page_token?}`
- errors: `bad_response`, `error`, `http`, `keyring_unavailable`, `network`, `offline`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

#### `icloud mail show`

Show every message in a thread (nothing is marked read: `icloud mail edit ID --read` does)

effect: read; needs the sign-in.

| Argument | Type | Default | Description |
|---|---|---|---|
| `ID` (required) | string |  | Thread ID (t…) |
| `--html` | boolean |  | Output the original HTML bodies as well as the text |

- data: `{thread: {id, subject, folder, snippet, from, to_address (the address of yours it came to), message_count, unread, has_attachments, last_at}, messages: [{id, thread_id, outgoing, from: {name, email}, to: [..], cc: [..], reply_to: [..], subject, date (Unix ms), text, has_html, message_id, attachments: [{id, filename, mime_type, size, inline}]}]}; with --html each message has html in place of has_html`
- errors: `bad_response`, `error`, `http`, `keyring_unavailable`, `network`, `not_found`, `offline`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

#### `icloud mail edit`

Mark threads read or unread, or move them to the Archive or back to the Inbox

effect: write; needs the sign-in; --dry-run: echo.

| Argument | Type | Default | Description |
|---|---|---|---|
| `IDS` (required) | string, repeatable |  | Thread IDs (t…) |
| `--read` | boolean |  | Mark them read |
| `--unread` | boolean |  | Mark them unread |
| `--mailbox` | inbox \| archive |  | Move them to this mailbox |
| `--dry-run` | boolean |  | Say what would change, and change nothing |

- data: `{done: [id], failed: [{id, error: {code, message}}]}`
- errors: `bad_response`, `error`, `http`, `keyring_unavailable`, `network`, `not_found`, `offline`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

#### `icloud mail delete`

Move threads to iCloud Mail's Trash, which empties itself after 30 days

effect: delete; needs the sign-in; --dry-run: echo.

| Argument | Type | Default | Description |
|---|---|---|---|
| `IDS` (required) | string, repeatable |  | Thread IDs (t…) |
| `--yes`, `-y` | boolean |  | Delete without asking (required where nobody can be asked) |
| `--dry-run` | boolean |  | Say what would be deleted, and delete nothing |

- data: `{done: [id], failed: [{id, error: {code, message}}]}`
- errors: `bad_response`, `cancelled`, `error`, `http`, `keyring_unavailable`, `network`, `not_found`, `offline`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

#### `icloud mail send`

Write and send a new message

effect: send; needs the sign-in; --dry-run: native.

| Argument | Type | Default | Description |
|---|---|---|---|
| `--to` (required) | string, repeatable |  | Recipient(s); repeat or comma-separate. "Name <a@example.org>" works |
| `--cc` | string, repeatable |  | Cc recipient(s); repeat or comma-separate |
| `--bcc` | string, repeatable |  | Bcc recipient(s); repeat or comma-separate |
| `--from` | string |  | One of your addresses (see `icloud mail address list`); defaults to the first |
| `--subject`, `-s` (required) | string |  | The subject line |
| `--message`, `-m` | string |  | Message body (plain text); use - to read it from stdin |
| `--message-file` | path |  | Read the message body from a file (- for stdin) |
| `--attach` | path, repeatable |  | Attach a file; repeat for more (the type is guessed from the extension; 14 MB in all) |
| `--dry-run` | boolean |  | Show the request that would be sent, without sending |
| `--yes`, `-y` | boolean |  | Send without asking (required where nobody can be asked) |

- data: `{thread_id: the thread a reply went into | null}; with --dry-run {dry_run: true, request: {from?, to, cc, bcc, subject, text, reply_to_message_id?, attachments?: [{filename, mime_type, size}]}}`
- errors: `bad_response`, `cancelled`, `error`, `http`, `io`, `keyring_unavailable`, `network`, `offline`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

#### `icloud mail reply`

Reply to the latest incoming message in a thread

effect: send; needs the sign-in; --dry-run: native.

| Argument | Type | Default | Description |
|---|---|---|---|
| `THREAD_ID` (required) | string |  | Thread ID (t…) |
| `--all`, `-a` | boolean |  | Reply to everyone on the latest message (your own addresses are left out) |
| `--from` | string |  | Send from this address of yours instead of the one the thread was addressed to |
| `--message`, `-m` | string |  | Message body (plain text); use - to read it from stdin |
| `--message-file` | path |  | Read the message body from a file (- for stdin) |
| `--no-quote` | boolean |  | Don't quote the original message |
| `--attach` | path, repeatable |  | Attach a file; repeat for more (the type is guessed from the extension; 14 MB in all) |
| `--dry-run` | boolean |  | Show the request that would be sent, without sending |
| `--yes`, `-y` | boolean |  | Send without asking (required where nobody can be asked) |

- data: `{thread_id: the thread a reply went into | null}; with --dry-run {dry_run: true, request: {from?, to, cc, bcc, subject, text, reply_to_message_id?, attachments?: [{filename, mime_type, size}]}}`
- errors: `bad_response`, `cancelled`, `error`, `http`, `io`, `keyring_unavailable`, `network`, `not_found`, `offline`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

#### `icloud mail forward`

Forward a thread's latest message, with its attachments

effect: send; needs the sign-in; --dry-run: native.

| Argument | Type | Default | Description |
|---|---|---|---|
| `THREAD_ID` (required) | string |  | Thread ID (t…): its latest message is forwarded |
| `--to` (required) | string, repeatable |  | Recipient(s); repeat or comma-separate. "Name <a@example.org>" works |
| `--cc` | string, repeatable |  | Cc recipient(s); repeat or comma-separate |
| `--bcc` | string, repeatable |  | Bcc recipient(s); repeat or comma-separate |
| `--from` | string |  | One of your addresses (see `icloud mail address list`); defaults to the first |
| `--message`, `-m` | string |  | Message body (plain text); use - to read it from stdin |
| `--message-file` | path |  | Read the message body from a file (- for stdin) |
| `--no-attachments` | boolean |  | Leave the forwarded message's attachments out |
| `--attach` | path, repeatable |  | Attach a file besides; repeat for more (14 MB in all, the forwarded ones included) |
| `--dry-run` | boolean |  | Show the request that would be sent, without sending |
| `--yes`, `-y` | boolean |  | Send without asking (required where nobody can be asked) |

- data: `{thread_id: the thread a reply went into | null}; with --dry-run {dry_run: true, request: {from?, to, cc, bcc, subject, text, reply_to_message_id?, attachments?: [{filename, mime_type, size}]}}`
- errors: `bad_response`, `cancelled`, `error`, `http`, `io`, `keyring_unavailable`, `network`, `not_found`, `offline`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

#### `icloud mail export`

Download a message as it was sent (.eml)

effect: read; needs the sign-in.

| Argument | Type | Default | Description |
|---|---|---|---|
| `ID` (required) | string |  | Message ID (t…/m…, from `icloud mail show`) |
| `--output`, `-o` | path |  | Write to a file instead of stdout |

- data: `with -o FILE {id, path, size}; otherwise the message's bytes on stdout, no envelope`
- errors: `bad_response`, `error`, `http`, `io`, `keyring_unavailable`, `network`, `not_found`, `offline`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

#### `icloud mail watch`

Print one JSON object a line for each Inbox thread as mail comes into it, until stopped

effect: read; needs the sign-in.

| Argument | Type | Default | Description |
|---|---|---|---|
| `--since` | integer |  | Also print the threads with mail since this time, in Unix milliseconds |
| `--interval` | integer | `30` | Seconds between looks while iCloud's push is not available (with it, a look every 15 minutes besides) |
| `--max-polls` | integer |  | Stop after this many looks (for scripts and tests) |

- data: `no envelope: one JSON object a line, {source: "mail", id (the thread's), at (Unix ms, its last message), from (the sender's name, or address), subject, text (its first words), unread}`
- errors: `bad_response`, `error`, `http`, `keyring_unavailable`, `network`, `offline`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

#### `icloud mail open`

Open the Mail window, at a thread or a draft

effect: read; works without the sign-in.

| Argument | Type | Default | Description |
|---|---|---|---|
| `ID` | string |  | The thread or the draft, by the ID the lists print |

- data: `nothing: the Mail window opens (at the thread or the draft), in this command's place; without the icloud-mail package, {id | null, url, opened: true} once iCloud Mail on the web is open in the browser`
- errors: `error`, `usage`

#### `icloud mail draft list`

List the drafts in iCloud Mail's Drafts mailbox, newest first (the newest 50)

effect: read; needs the sign-in.

| Argument | Type | Default | Description |
|---|---|---|---|
| `--limit`, `-n` | integer | `50` | Maximum number of drafts a page |
| `--page-token` | string |  | The page after the one whose meta.next_page_token this is (with the same command and options) |
| `--all` | boolean |  | Follow the pages, up to 1000 items (meta.next_page_token says where any rest begin) |

- data: `[the draft as mail.draft.add gives it, with snippet (its first words, where iCloud lists them) in place of text]`
- meta: `{next_page_token?}`
- errors: `bad_response`, `error`, `http`, `keyring_unavailable`, `network`, `offline`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

#### `icloud mail draft show`

Show a draft whole: who it is to, its text and its files

effect: read; needs the sign-in.

| Argument | Type | Default | Description |
|---|---|---|---|
| `ID` (required) | string |  | Draft ID (draft:…, see `icloud mail draft list`) |

- data: `the draft, as mail.draft.add gives it`
- errors: `bad_response`, `error`, `http`, `keyring_unavailable`, `network`, `not_found`, `offline`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

#### `icloud mail draft add`

Save a new message, or a reply (--reply-to), as a draft; nothing is sent

effect: write; needs the sign-in; --dry-run: echo.

| Argument | Type | Default | Description |
|---|---|---|---|
| `--to` | string, repeatable |  | Recipient(s); repeat or comma-separate. A draft needs none until it is sent |
| `--cc` | string, repeatable |  | Cc recipient(s); repeat or comma-separate |
| `--bcc` | string, repeatable |  | Bcc recipient(s); repeat or comma-separate |
| `--from` | string |  | One of your addresses (see `icloud mail address list`); defaults to the first |
| `--subject`, `-s` | string |  | The subject line |
| `--message`, `-m` | string |  | Message body (plain text); use - to read it from stdin |
| `--message-file` | path |  | Read the message body from a file (- for stdin) |
| `--attach` | path, repeatable |  | Attach a file; repeat for more (the type is guessed from the extension; 14 MB in all) |
| `--reply-to` | string |  | Draft a reply to this thread's latest incoming message: addressed, quoted and threaded as `reply` does |
| `--all`, `-a` | boolean |  | With --reply-to: reply to everyone on the latest message |
| `--no-quote` | boolean |  | With --reply-to: don't quote the original message |
| `--forward` | string |  | Draft a forward of this thread's latest message, with its attachments, as `forward` does |
| `--dry-run` | boolean |  | Say what would be saved, and save nothing |

- data: `{id, from, to: [{name, email}], cc, bcc, subject, text, thread_id (the thread a reply answers) | null, attachments: [{id, filename, mime_type, size, inline}], updated_at (Unix ms)}`
- errors: `bad_response`, `error`, `http`, `io`, `keyring_unavailable`, `network`, `not_found`, `offline`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

#### `icloud mail draft edit`

Change a draft: only what you name changes

effect: write; needs the sign-in; --dry-run: echo.

| Argument | Type | Default | Description |
|---|---|---|---|
| `ID` (required) | string |  | Draft ID (see `icloud mail draft list`) |
| `--to` | string, repeatable |  | Replace the recipients; --to "" clears them |
| `--cc` | string, repeatable |  | Replace the Cc recipients; --cc "" clears them |
| `--bcc` | string, repeatable |  | Replace the Bcc recipients; --bcc "" clears them |
| `--from` | string |  | Send it from another of your addresses |
| `--subject`, `-s` | string |  | The subject line |
| `--message`, `-m` | string |  | Message body (plain text); use - to read it from stdin |
| `--message-file` | path |  | Read the message body from a file (- for stdin) |
| `--attach` | path, repeatable |  | Add a file; repeat for more |
| `--detach` | string, repeatable |  | Remove a file by its name; repeat for more |
| `--dry-run` | boolean |  | Say what would change, and change nothing |

- data: `the draft as it now stands (with its new id), as mail.draft.add gives it`
- errors: `bad_response`, `error`, `http`, `io`, `keyring_unavailable`, `network`, `not_found`, `offline`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

#### `icloud mail draft delete`

Delete drafts: to iCloud Mail's Trash

effect: delete; needs the sign-in; --dry-run: echo.

| Argument | Type | Default | Description |
|---|---|---|---|
| `IDS` (required) | string, repeatable |  | Draft IDs (draft:…) |
| `--yes`, `-y` | boolean |  | Delete without asking (required where nobody can be asked) |
| `--dry-run` | boolean |  | Say what would be deleted, and delete nothing |

- data: `{done: [id], failed: [{id, error: {code, message}}]}`
- errors: `bad_response`, `cancelled`, `error`, `http`, `keyring_unavailable`, `network`, `not_found`, `offline`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

#### `icloud mail draft send`

Send a draft as it stands; it is then no longer a draft

effect: send; needs the sign-in; --dry-run: native.

| Argument | Type | Default | Description |
|---|---|---|---|
| `ID` (required) | string |  | Draft ID (see `icloud mail draft list`) |
| `--yes`, `-y` | boolean |  | Send without asking (required where nobody can be asked) |
| `--dry-run` | boolean |  | Show the draft that would be sent, without sending |

- data: `{thread_id: the thread a reply went into | null}; with --dry-run {dry_run: true, draft}`
- errors: `bad_response`, `cancelled`, `error`, `http`, `keyring_unavailable`, `network`, `not_found`, `offline`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

#### `icloud mail attachment list`

List the attachments in a thread

effect: read; needs the sign-in.

| Argument | Type | Default | Description |
|---|---|---|---|
| `THREAD_ID` (required) | string |  | Thread ID (t…) |
| `--limit`, `-n` | integer | `100` | Maximum number of attachments a page |
| `--page-token` | string |  | The page after the one whose meta.next_page_token this is (with the same command and options) |
| `--all` | boolean |  | Follow the pages, up to 1000 items (meta.next_page_token says where any rest begin) |

- data: `[{message_id, attachment: {id, filename, mime_type, size, inline}}]`
- meta: `{next_page_token?}`
- errors: `bad_response`, `error`, `http`, `keyring_unavailable`, `network`, `not_found`, `offline`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

#### `icloud mail attachment export`

Download an attachment (a message's, or a draft's) to a file

effect: read; needs the sign-in.

| Argument | Type | Default | Description |
|---|---|---|---|
| `ID` (required) | string |  | Attachment ID (a…, from `icloud mail show`, `attachment list` or `draft show`) |
| `--output`, `-o` | path |  | Output file or directory (- for stdout); defaults to the attachment's name in the current directory |

- data: `{id, path, size, content_type}; with -o - the bytes alone on stdout, no envelope`
- errors: `bad_response`, `error`, `http`, `io`, `keyring_unavailable`, `network`, `not_found`, `offline`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

#### `icloud mail address list`

The addresses the account sends from, its usual one first

effect: read; needs the sign-in.

| Argument | Type | Default | Description |
|---|---|---|---|
| `--limit`, `-n` | integer | `100` | Maximum number of addresses a page |
| `--page-token` | string |  | The page after the one whose meta.next_page_token this is (with the same command and options) |
| `--all` | boolean |  | Follow the pages, up to 1000 items (meta.next_page_token says where any rest begin) |

- data: `[{name, email}]`
- meta: `{next_page_token?}`
- errors: `bad_response`, `error`, `http`, `keyring_unavailable`, `network`, `offline`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

### icloud calendar

#### `icloud calendar list`

Events in start order: today and the next 6 days, a day, a week, or any days

effect: read; needs the sign-in.

| Argument | Type | Default | Description |
|---|---|---|---|
| `--range` | today \| tomorrow \| week \| days | `days` | Which days: today, tomorrow, the week of --from, or --days days from --from |
| `--from` | string | `today` | First day, or a day of the week (YYYY-MM-DD, today, tomorrow, +N, -N) |
| `--days` | integer | `7` | How many days, 1 to 366 (with --range days) |
| `--limit`, `-n` | integer | `200` | How many events a page |
| `--page-token` | string |  | The page after the one whose meta.next_page_token this is (with the same command and options) |
| `--all` | boolean |  | Follow the pages, up to 1000 items (meta.next_page_token says where any rest begin) |

- data: `[{id, calendar_id, calendar, color?, title, start, end, all_day, location?, notes?, recurring}]: start and end are RFC 3339 in this computer's time zone, or dates (YYYY-MM-DD, the end exclusive) for an all-day event`
- meta: `{next_page_token?}`
- errors: `bad_response`, `error`, `http`, `keyring_unavailable`, `network`, `offline`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

#### `icloud calendar search`

Find events by the words in their title, location or notes

effect: read; needs the sign-in.

| Argument | Type | Default | Description |
|---|---|---|---|
| `WORDS` | string, repeatable |  | Words that must all be in the title, the location or the notes |
| `--calendar` | string |  | Only this calendar: its ID or its name (see `icloud calendar calendar list`) |
| `--since` | string |  | First day looked at (YYYY-MM-DD, today, tomorrow, +N, -N); default one year back |
| `--before` | string |  | The day after the last one looked at, in the same form; default one year ahead |
| `--limit`, `-n` | integer | `20` | How many events a page, 1 to 500 |
| `--page-token` | string |  | The page after the one whose meta.next_page_token this is (with the same command and options) |
| `--all` | boolean |  | Follow the pages, up to 1000 items (meta.next_page_token says where any rest begin) |

- data: `events as calendar.list gives them: what is still ahead first, the soonest first, then the past, the latest first`
- meta: `{next_page_token?}`
- errors: `bad_response`, `error`, `http`, `keyring_unavailable`, `network`, `not_found`, `offline`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

#### `icloud calendar show`

Show one event in full: its calendar, times, repeat rule, location, notes, attendees and their answers, alarms and link

effect: read; needs the sign-in.

| Argument | Type | Default | Description |
|---|---|---|---|
| `ID` (required) | string |  | The event's ID, as the listings print it |

- data: `the event as calendar.list gives it, and {repeat?, attendees: [{name?, email?, answer, organizer}], alarms: [{minutes_before, how?}], link?}`
- errors: `bad_response`, `error`, `http`, `keyring_unavailable`, `network`, `not_found`, `offline`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

#### `icloud calendar add`

Add an event. A date alone (2026-10-09) makes it all-day; a time (2026-10-09 14:00) makes it timed

effect: write; needs the sign-in; --dry-run: echo.

| Argument | Type | Default | Description |
|---|---|---|---|
| `--calendar` (required) | string |  | The calendar's ID (see `icloud calendar calendar list`) |
| `--title` (required) | string |  | The event's title |
| `--start` (required) | string |  | Start: 2026-10-09 14:00, tomorrow 09:30, 14:00 (today), or a date for all-day |
| `--end` | string |  | End, in the same form (default: an hour later, or one day for all-day) |
| `--length` | string |  | Length instead of an end: 30m, 1h30m, 2d |
| `--location` | string |  | Where it is |
| `--notes` | string |  | Its notes |
| `--dry-run` | boolean |  | Say what would be added, and add nothing |

- data: `{id}`
- errors: `bad_response`, `error`, `http`, `keyring_unavailable`, `network`, `not_found`, `offline`, `read_only`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

#### `icloud calendar edit`

Change an event; only the options given change. A repeating event can't be changed here

effect: write; needs the sign-in; --dry-run: echo.

| Argument | Type | Default | Description |
|---|---|---|---|
| `ID` (required) | string |  | The event's ID, as the listings print it |
| `--title` | string |  | New title |
| `--start` | string |  | New start (keeps the length unless --end is given) |
| `--end` | string |  | New end, in the same form |
| `--location` | string |  | New location ("" clears it) |
| `--notes` | string |  | New notes ("" clears them) |
| `--dry-run` | boolean |  | Say what would change, and change nothing |

- data: `{id}`
- errors: `bad_response`, `conflict`, `error`, `http`, `keyring_unavailable`, `network`, `not_found`, `offline`, `read_only`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

#### `icloud calendar delete`

Delete an event. A repeating event can't be deleted here

effect: delete; needs the sign-in; --dry-run: echo.

| Argument | Type | Default | Description |
|---|---|---|---|
| `ID` (required) | string |  | The event's ID, as the listings print it |
| `--yes`, `-y` | boolean |  | Delete without asking (required where nobody can be asked) |
| `--dry-run` | boolean |  | Say what would be deleted, and delete nothing |

- data: `{id}`
- errors: `bad_response`, `cancelled`, `conflict`, `error`, `http`, `keyring_unavailable`, `network`, `not_found`, `offline`, `read_only`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

#### `icloud calendar watch`

Print one JSON object a line as each event reaches its lead time, until stopped

effect: read; needs the sign-in.

| Argument | Type | Default | Description |
|---|---|---|---|
| `--since` | integer |  | Also print leads reached since this time, in Unix milliseconds, for events that have not started (a day back at most) |
| `--interval` | integer | `60` | Seconds between looks while iCloud's push is not available (with it, a look every 15 minutes besides) |
| `--max-polls` | integer |  | Stop after this many looks (for scripts and tests) |
| `--minutes-before` | integer, repeatable | `10` | How long before an event starts it is printed, in minutes, 0 to 10080; several (30,10) print it at each |

- data: `no envelope: one JSON object a line, {source: "calendar", id, at (Unix ms, when the lead was reached), from (the calendar), title, text, event (the event's ID), start, end (RFC 3339, UTC), location?, minutes_before}`
- errors: `bad_response`, `error`, `http`, `keyring_unavailable`, `network`, `offline`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

#### `icloud calendar open`

Open the Calendar window; with an event's ID, at that event

effect: read; works without the sign-in.

| Argument | Type | Default | Description |
|---|---|---|---|
| `ID` | string |  | The event to show, by the ID `list` and `search` print |

- data: `nothing: the Calendar window takes this process's place; where it is not installed, {id?, url, opened: true} for icloud.com's page opened instead`
- errors: `error`, `usage`

#### `icloud calendar background` (hidden: for a timer or a service)

Notify at the alerts of events: what the icloud-calendar package's timer runs every minute

effect: write; needs the sign-in; --dry-run: echo.

| Argument | Type | Default | Description |
|---|---|---|---|
| `--refresh` | boolean |  | Read the events from iCloud now, not only when the kept ones are ten minutes old |
| `--dry-run` | boolean |  | Print what would run, and do nothing |

- data: `{refreshed, refresh_error: code | null, notified: [{id, title, start}]}; a read that failed keeps the events read before and still notifies from them`
- errors: `bad_response`, `error`, `http`, `keyring_unavailable`, `network`, `offline`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

#### `icloud calendar calendar list`

List the calendars

effect: read; needs the sign-in.

| Argument | Type | Default | Description |
|---|---|---|---|
| `--limit`, `-n` | integer | `100` | How many calendars a page |
| `--page-token` | string |  | The page after the one whose meta.next_page_token this is (with the same command and options) |
| `--all` | boolean |  | Follow the pages, up to 1000 items (meta.next_page_token says where any rest begin) |

- data: `[{id, name, color?, writable}]`
- meta: `{next_page_token?}`
- errors: `bad_response`, `error`, `http`, `keyring_unavailable`, `network`, `offline`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

### icloud contacts

#### `icloud contacts status`

Whether iCloud is signed in, and what the cache holds (no request to iCloud)

effect: read; works without the sign-in.

| Argument | Type | Default | Description |
|---|---|---|---|
| `--data-dir` | path |  | Keep the cache in DIR (default ~/.local/share/icloud-contacts) |
| `--cached` | boolean |  | Read the cache without fetching first |

- data: `{signed_in, contacts}: contacts is how many the last fetch left on this computer; signed out, the same data and exit 1`
- errors: `error`, `session_service`, `usage`

#### `icloud contacts list`

Every contact, or those matching QUERY, sorted by last name

effect: read; needs the sign-in.

| Argument | Type | Default | Description |
|---|---|---|---|
| `QUERY` | string |  | Only the contacts matching this (a name, nickname, company or email; digits match phone numbers) |
| `--limit`, `-n` | integer | `500` | How many contacts a page |
| `--page-token` | string |  | The page after the one whose meta.next_page_token this is (with the same command and options) |
| `--all` | boolean |  | Follow the pages, up to 1000 items (meta.next_page_token says where any rest begin) |
| `--data-dir` | path |  | Keep the cache in DIR (default ~/.local/share/icloud-contacts) |
| `--cached` | boolean |  | Read the cache without fetching first |

- data: `[contact], sorted by last name: contact = {id, name, first, middle, last, nickname, company, job_title, department, is_company, me, phones: [{label, value}], emails, urls, addresses: [{label, street, city, state, postal_code, country, country_code}], birthday, notes, has_photo}`
- meta: `{next_page_token?}`
- errors: `bad_response`, `error`, `http`, `keyring_unavailable`, `network`, `offline`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

#### `icloud contacts search`

The contacts matching QUERY (a name, nickname, company or email; digits match phone numbers)

effect: read; needs the sign-in.

| Argument | Type | Default | Description |
|---|---|---|---|
| `QUERY` (required) | string |  | What to look for: a name, nickname, company or email; digits match phone numbers |
| `--limit`, `-n` | integer | `50` | How many contacts a page |
| `--page-token` | string |  | The page after the one whose meta.next_page_token this is (with the same command and options) |
| `--all` | boolean |  | Follow the pages, up to 1000 items (meta.next_page_token says where any rest begin) |
| `--data-dir` | path |  | Keep the cache in DIR (default ~/.local/share/icloud-contacts) |
| `--cached` | boolean |  | Read the cache without fetching first |

- data: `[contact], as contacts.list gives them`
- meta: `{next_page_token?}`
- errors: `bad_response`, `error`, `http`, `keyring_unavailable`, `network`, `offline`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

#### `icloud contacts show`

One contact, with everything it holds

effect: read; needs the sign-in.

| Argument | Type | Default | Description |
|---|---|---|---|
| `CONTACT` (required) | string |  | The contact: its ID, `me`, a name or a unique part of one, an email, or a phone number |
| `--data-dir` | path |  | Keep the cache in DIR (default ~/.local/share/icloud-contacts) |
| `--cached` | boolean |  | Read the cache without fetching first |

- data: `{id, name, first, middle, last, nickname, company, job_title, department, is_company, me, phones: [{label, value}], emails, urls, addresses: [{label, street, city, state, postal_code, country, country_code}], birthday, notes, has_photo}`
- errors: `ambiguous`, `bad_response`, `error`, `http`, `keyring_unavailable`, `network`, `not_found`, `offline`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

#### `icloud contacts add`

Add a contact

effect: write; needs the sign-in; --dry-run: echo.

| Argument | Type | Default | Description |
|---|---|---|---|
| `--first` | string |  | First name ("" removes it) |
| `--middle` | string |  | Middle name ("" removes it) |
| `--last` | string |  | Last name ("" removes it) |
| `--nickname` | string |  | Nickname ("" removes it) |
| `--company` | string |  | Company ("" removes it) |
| `--job-title` | string |  | Job title ("" removes it) |
| `--department` | string |  | Department ("" removes it) |
| `--birthday` | string |  | YYYY-MM-DD, or MM-DD without a year |
| `--notes` | string |  | Notes ("" removes them) |
| `--phone` | string, repeatable |  | Add a phone number (repeatable) |
| `--email` | string, repeatable |  | Add an email address (repeatable) |
| `--url` | string, repeatable |  | Add a URL (repeatable) |
| `--address` | string, repeatable |  | A street address, `[LABEL=]STREET;CITY;STATE;POSTAL CODE;COUNTRY` (parts may be left empty; repeatable). On edit the addresses given replace the card's |
| `--is-company` | boolean |  | Show it as a company (by --company, not a person's name) |
| `--dry-run` | boolean |  | Say what would be added, and add nothing |
| `--data-dir` | path |  | Keep the cache in DIR (default ~/.local/share/icloud-contacts) |
| `--cached` | boolean |  | Read the cache without fetching first |

- data: `{action: "add", contact, warning?}`
- errors: `bad_response`, `error`, `http`, `keyring_unavailable`, `network`, `offline`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

#### `icloud contacts edit`

Change a contact's fields, add phones, emails and URLs, or remove them

effect: write; needs the sign-in; --dry-run: echo.

| Argument | Type | Default | Description |
|---|---|---|---|
| `CONTACT` (required) | string |  | The contact: its ID, `me`, a name or a unique part of one, an email, or a phone number |
| `--first` | string |  | First name ("" removes it) |
| `--middle` | string |  | Middle name ("" removes it) |
| `--last` | string |  | Last name ("" removes it) |
| `--nickname` | string |  | Nickname ("" removes it) |
| `--company` | string |  | Company ("" removes it) |
| `--job-title` | string |  | Job title ("" removes it) |
| `--department` | string |  | Department ("" removes it) |
| `--birthday` | string |  | YYYY-MM-DD, or MM-DD without a year |
| `--notes` | string |  | Notes ("" removes them) |
| `--phone` | string, repeatable |  | Add a phone number (repeatable) |
| `--email` | string, repeatable |  | Add an email address (repeatable) |
| `--url` | string, repeatable |  | Add a URL (repeatable) |
| `--address` | string, repeatable |  | A street address, `[LABEL=]STREET;CITY;STATE;POSTAL CODE;COUNTRY` (parts may be left empty; repeatable). On edit the addresses given replace the card's |
| `--remove-phone` | string, repeatable |  | Remove a phone number, matched by its digits (repeatable) |
| `--remove-email` | string, repeatable |  | Remove an email address (repeatable) |
| `--remove-url` | string, repeatable |  | Remove a URL (repeatable) |
| `--no-address` | boolean |  | Remove every street address |
| `--dry-run` | boolean |  | Say what would change, and change nothing |
| `--data-dir` | path |  | Keep the cache in DIR (default ~/.local/share/icloud-contacts) |
| `--cached` | boolean |  | Read the cache without fetching first |

- data: `{action: "edit", contact, warning?}`
- errors: `ambiguous`, `bad_response`, `error`, `http`, `keyring_unavailable`, `network`, `not_found`, `offline`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

#### `icloud contacts delete`

Delete a contact, on every device

effect: delete; needs the sign-in; --dry-run: echo.

| Argument | Type | Default | Description |
|---|---|---|---|
| `CONTACT` (required) | string |  | The contact: its ID, `me`, a name or a unique part of one, an email, or a phone number |
| `--yes`, `-y` | boolean |  | Do not ask; required when nobody can be asked (not a terminal, or a machine output mode) |
| `--dry-run` | boolean |  | Say what would be deleted, and delete nothing |
| `--data-dir` | path |  | Keep the cache in DIR (default ~/.local/share/icloud-contacts) |
| `--cached` | boolean |  | Read the cache without fetching first |

- data: `{action: "delete", contact: {id, name}, warning?}`
- errors: `ambiguous`, `bad_response`, `cancelled`, `error`, `http`, `keyring_unavailable`, `network`, `not_found`, `offline`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

#### `icloud contacts export`

Write contacts as vCard 3.0: every one, or those named

effect: read; needs the sign-in.

| Argument | Type | Default | Description |
|---|---|---|---|
| `CONTACT` | string, repeatable |  | The contacts to export (as for show); none: every one |
| `--output`, `-o` | path |  | Write to this file instead of stdout |
| `--data-dir` | path |  | Keep the cache in DIR (default ~/.local/share/icloud-contacts) |
| `--cached` | boolean |  | Read the cache without fetching first |

- data: `{action: "export", count, file?, vcard?} (vcard when there is no --output); in text mode into a pipe, the vCards themselves`
- errors: `ambiguous`, `bad_response`, `error`, `http`, `keyring_unavailable`, `network`, `not_found`, `offline`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

#### `icloud contacts sync`

Fetch every contact into this computer's cache (--count prints how many changed)

effect: write; needs the sign-in; --dry-run: echo.

| Argument | Type | Default | Description |
|---|---|---|---|
| `--dry-run` | boolean |  | Say what would be fetched, and fetch nothing |
| `--data-dir` | path |  | Keep the cache in DIR (default ~/.local/share/icloud-contacts) |
| `--cached` | boolean |  | Read the cache without fetching first |

- data: `{contacts, changed}; --count prints changed`
- errors: `bad_response`, `error`, `http`, `keyring_unavailable`, `network`, `offline`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

#### `icloud contacts open`

Open the Contacts window, at a contact when given its ID

effect: read; works without the sign-in.

| Argument | Type | Default | Description |
|---|---|---|---|
| `CONTACT_ID` | string |  | The contact's ID, as list --ids-only prints it |
| `--data-dir` | path |  | Keep the cache in DIR (default ~/.local/share/icloud-contacts) |
| `--cached` | boolean |  | Read the cache without fetching first |

- data: `nothing: the Contacts window opens (at the contact), in this command's place`
- errors: `error`, `not_found`, `usage`

### icloud notes

#### `icloud notes status`

The vault, the sign-in, the lock, and the notes the window badges

effect: read; works without the sign-in.

| Argument | Type | Default | Description |
|---|---|---|---|
| `--vault` | string |  | The vault: a folder of notes other than ~/Documents/Notes |
| `--wait` | string |  | How long to wait for the vault's lock, in seconds (30 when a background sync holds it; none while the Notes window holds it) |

- data: `{vault, cloned, title_mode, sync_tool, sign_in_known, signed_in, apple_id, sign_in_days_left, lock: {held_by, app_open}, notes, folders, flagged: {FLAG: [path]}}; signed out, the same and exit 1; --count the number of notes`
- errors: `ambiguous`, `error`, `not_cloned`, `not_found`, `usage`, `vault_busy`, `vault_lock`

#### `icloud notes list`

The notes, newest first within each folder, with the badges the window shows

effect: read; works without the sign-in.

| Argument | Type | Default | Description |
|---|---|---|---|
| `--folder` | string |  | Only this folder and its subfolders ("" is every note, All Notes; "." the notes outside any folder, Notes) |
| `--flag` | string |  | Only notes with this badge: conflict, new, read-only, missing-id, foreign-id, conflict-copy or tables |
| `--limit` | integer | `500` | At most this many notes on the page |
| `--page-token` | string |  | The page after the one whose meta.next_page_token this is (with the same command and options) |
| `--all` | boolean |  | Follow the pages, up to 1000 items (meta.next_page_token says where any rest begin) |
| `--vault` | string |  | The vault: a folder of notes other than ~/Documents/Notes |
| `--wait` | string |  | How long to wait for the vault's lock, in seconds (30 when a background sync holds it; none while the Notes window holds it) |

- data: `[{path, folder, file, title, snippet, modified, modified_ms, id, flags}]: path is the note's id; --ids-only the paths`
- meta: `{next_page_token?}`
- errors: `ambiguous`, `error`, `not_cloned`, `not_found`, `usage`, `vault_busy`, `vault_lock`

#### `icloud notes search`

Notes whose text holds the words (ignoring case, at least 2 characters), as the window's search finds them

effect: read; works without the sign-in.

| Argument | Type | Default | Description |
|---|---|---|---|
| `QUERY` (required) | string |  | What to look for |
| `--limit` | integer | `100` | At most this many notes on the page |
| `--page-token` | string |  | The page after the one whose meta.next_page_token this is (with the same command and options) |
| `--all` | boolean |  | Follow the pages, up to 1000 items (meta.next_page_token says where any rest begin) |
| `--vault` | string |  | The vault: a folder of notes other than ~/Documents/Notes |
| `--wait` | string |  | How long to wait for the vault's lock, in seconds (30 when a background sync holds it; none while the Notes window holds it) |

- data: `[{path, folder, file, title, snippet}]`
- meta: `{next_page_token?}`
- errors: `ambiguous`, `error`, `not_cloned`, `not_found`, `usage`, `vault_busy`, `vault_lock`

#### `icloud notes show`

One note's text as the window shows it, its attachments and its conflict blocks

effect: read; works without the sign-in.

| Argument | Type | Default | Description |
|---|---|---|---|
| `NOTE` (required) | string |  | a note's path in the vault (Groceries.md, Trips/Kyoto.md; .md optional), its apple-note-id, or its title when only one note has it |
| `--raw` | boolean |  | The whole file, ID block and all |
| `--vault` | string |  | The vault: a folder of notes other than ~/Documents/Notes |
| `--wait` | string |  | How long to wait for the vault's lock, in seconds (30 when a background sync holds it; none while the Notes window holds it) |

- data: `{path, folder, file, title, id, modified, modified_ms, flags, read_only, body, text? (--raw), attachments: [{name, path, image}], conflicts: [{local: [line], remote: [line], before, after}], conflicts_unreadable, has_synced_copy}`
- errors: `ambiguous`, `error`, `not_cloned`, `not_found`, `usage`, `vault_busy`, `vault_lock`

#### `icloud notes add`

Make a note: TITLE is its first line, and --body, --file or --stdin the text below it

effect: write; works without the sign-in; --dry-run: echo.

| Argument | Type | Default | Description |
|---|---|---|---|
| `TITLE` (required) | string |  | The note's title |
| `--folder` | string |  | The folder to make it in (unless given the account's default folder, Notes: the top of the vault) |
| `--body` | string |  | The text |
| `--file` | string |  | The text, from this file |
| `--stdin` | boolean |  | The text, from stdin |
| `--push` | boolean |  | Sync afterwards (push, then pull) |
| `--dry-run` | boolean |  | Print what would be made, and make nothing |
| `--vault` | string |  | The vault: a folder of notes other than ~/Documents/Notes |
| `--wait` | string |  | How long to wait for the vault's lock, in seconds (30 when a background sync holds it; none while the Notes window holds it) |

- data: `{action: "new", path, folder, file, title, sync?}`
- errors: `ambiguous`, `error`, `exists`, `guardrail`, `not_cloned`, `not_found`, `usage`, `vault_busy`, `vault_lock`

#### `icloud notes edit`

Change one note: its text (--body, --file, --stdin), its title, its folder, or one checklist item

effect: write; works without the sign-in; --dry-run: echo.

| Argument | Type | Default | Description |
|---|---|---|---|
| `NOTE` (required) | string |  | a note's path in the vault (Groceries.md, Trips/Kyoto.md; .md optional), its apple-note-id, or its title when only one note has it |
| `--body` | string |  | The text |
| `--file` | string |  | The text, from this file |
| `--stdin` | boolean |  | The text, from stdin |
| `--append` | boolean |  | Add the text at the end instead of replacing the note's |
| `--force` | boolean |  | Write text that adds conflict markers or another note's id anyway |
| `--title` | string |  | A new title: the note's first line, or its file name in a filename-as-title vault |
| `--folder` | string |  | Move the note to this existing folder ("." or "" is the top of the vault, Notes); its attachments go with it |
| `--toggle` | string |  | Tick or untick the checklist item on this line (1 is the first line `show` prints) |
| `--yes` | boolean |  | Empty the note, or drop an attachment's link, without asking: only when the person asked |
| `--push` | boolean |  | Sync afterwards (push, then pull) |
| `--dry-run` | boolean |  | Print what would change, and change nothing |
| `--vault` | string |  | The vault: a folder of notes other than ~/Documents/Notes |
| `--wait` | string |  | How long to wait for the vault's lock, in seconds (30 when a background sync holds it; none while the Notes window holds it) |

- data: `text: {action: "write", path, changed, sync?}; --title: {action: "rename", path, from, title, sync?}; --folder: {action: "move", path, from, sync?}; --toggle: {action: "toggle", path, line, text, sync?}`
- errors: `ambiguous`, `cancelled`, `error`, `exists`, `guardrail`, `not_a_list_item`, `not_cloned`, `not_found`, `read_only`, `usage`, `vault_busy`, `vault_lock`

#### `icloud notes delete`

Move a note to the trash; the next push moves it to Recently Deleted in iCloud (about 30 days)

effect: delete; works without the sign-in; --dry-run: echo.

| Argument | Type | Default | Description |
|---|---|---|---|
| `NOTE` (required) | string |  | a note's path in the vault (Groceries.md, Trips/Kyoto.md; .md optional), its apple-note-id, or its title when only one note has it |
| `--yes` | boolean |  | Delete without asking: only when the person asked |
| `--push` | boolean |  | Sync afterwards (push, then pull) |
| `--dry-run` | boolean |  | Print what would be deleted, and delete nothing |
| `--vault` | string |  | The vault: a folder of notes other than ~/Documents/Notes |
| `--wait` | string |  | How long to wait for the vault's lock, in seconds (30 when a background sync holds it; none while the Notes window holds it) |

- data: `{action: "delete", path, sync?}`
- errors: `ambiguous`, `cancelled`, `error`, `not_cloned`, `not_found`, `usage`, `vault_busy`, `vault_lock`

#### `icloud notes open`

The Notes window, or the window at one note (ID: its path in the vault, as `list` gives it)

effect: read; works without the sign-in.

| Argument | Type | Default | Description |
|---|---|---|---|
| `ID` | string |  | A note's path in the vault, as `list` gives it (Groceries.md, Trips/Kyoto.md) |
| `--vault` | string |  | The vault: a folder of notes other than ~/Documents/Notes |
| `--wait` | string |  | How long to wait for the vault's lock, in seconds (30 when a background sync holds it; none while the Notes window holds it) |

- data: `nothing: the Notes window opens (at the note), in this command's place`
- errors: `ambiguous`, `error`, `not_cloned`, `not_found`, `usage`, `vault_busy`, `vault_lock`

#### `icloud notes export`

Save a note as a PDF next to it (never over an existing one)

effect: read; works without the sign-in.

| Argument | Type | Default | Description |
|---|---|---|---|
| `NOTE` (required) | string |  | a note's path in the vault (Groceries.md, Trips/Kyoto.md; .md optional), its apple-note-id, or its title when only one note has it |
| `--vault` | string |  | The vault: a folder of notes other than ~/Documents/Notes |
| `--wait` | string |  | How long to wait for the vault's lock, in seconds (30 when a background sync holds it; none while the Notes window holds it) |

- data: `{action: "export-pdf", path, pdf}: the PDF is written next to the note`
- errors: `ambiguous`, `error`, `not_cloned`, `not_found`, `usage`, `vault_busy`, `vault_lock`

#### `icloud notes sync`

Push what changed here, then pull what changed in iCloud, as the window does on its own

effect: write; needs the sign-in; --dry-run: native.

| Argument | Type | Default | Description |
|---|---|---|---|
| `--only` | push \| pull |  | Only one half: push what changed here, or pull what changed in iCloud |
| `--yes` | boolean |  | Push even when most of the vault's notes are gone: they go to Recently Deleted |
| `--dry-run` | boolean |  | Print what a push would send (icloud-notes-sync push --dry-run), and send nothing |
| `--vault` | string |  | The vault: a folder of notes other than ~/Documents/Notes |
| `--wait` | string |  | How long to wait for the vault's lock, in seconds (30 when a background sync holds it; none while the Notes window holds it) |

- data: `{ok, runs: [{command, ok, exit_code, result}], log, error?}: result is icloud-notes-sync's data for that half, or {error: {code, message, ...}}; a sync that ran but failed prints this with error and exits 1`
- errors: `ambiguous`, `bad_response`, `error`, `http`, `keyring_unavailable`, `left_icloud`, `network`, `not_cloned`, `not_found`, `offline`, `session_rejected`, `session_service`, `sign_in_required`, `sync_failed`, `sync_tool_missing`, `too_many_deletions`, `usage`, `vault_busy`, `vault_lock`

#### `icloud notes clone`

Download every note into the (empty) vault, as the window's "Clone my notes"

effect: write; needs the sign-in; --dry-run: echo.

| Argument | Type | Default | Description |
|---|---|---|---|
| `--dry-run` | boolean |  | Print what would be done, and download nothing |
| `--vault` | string |  | The vault: a folder of notes other than ~/Documents/Notes |
| `--wait` | string |  | How long to wait for the vault's lock, in seconds (30 when a background sync holds it; none while the Notes window holds it) |

- data: `{ok, runs: [{command, ok, exit_code, result}], log, error?}: result is icloud-notes-sync's data for that half, or {error: {code, message, ...}}; a sync that ran but failed prints this with error and exits 1`
- errors: `account_mismatch`, `already_cloned`, `ambiguous`, `bad_response`, `error`, `http`, `keyring_unavailable`, `left_icloud`, `network`, `not_cloned`, `not_found`, `offline`, `session_rejected`, `session_service`, `sign_in_required`, `sync_failed`, `sync_tool_missing`, `usage`, `vault_busy`, `vault_lock`

#### `icloud notes history`

A note's past versions, newest first (icloud-notes-sync history)

effect: read; needs the sign-in.

| Argument | Type | Default | Description |
|---|---|---|---|
| `NOTE` (required) | string |  | a note's path in the vault (Groceries.md, Trips/Kyoto.md; .md optional), its apple-note-id, or its title when only one note has it |
| `--records` | boolean |  | Every snapshot record instead of the epoch timeline |
| `--vault` | string |  | The vault: a folder of notes other than ~/Documents/Notes |
| `--wait` | string |  | How long to wait for the vault's lock, in seconds (30 when a background sync holds it; none while the Notes window holds it) |

- data: `icloud-notes-sync's {mode, epochs: [{id, timestamp, changed, carriedOver}]}, or with --records {mode: "records", records: [...]}; --ids-only the epoch (or record) ids`
- errors: `ambiguous`, `bad_response`, `error`, `http`, `keyring_unavailable`, `left_icloud`, `network`, `not_cloned`, `not_found`, `offline`, `session_rejected`, `session_service`, `sign_in_required`, `sync_tool_missing`, `usage`, `vault_busy`, `vault_lock`

#### `icloud notes diff`

A past version (an id from history) against iCloud's copy, or FROM..TO

effect: read; needs the sign-in.

| Argument | Type | Default | Description |
|---|---|---|---|
| `NOTE` (required) | string |  | a note's path in the vault (Groceries.md, Trips/Kyoto.md; .md optional), its apple-note-id, or its title when only one note has it |
| `REF` (required) | string |  | A version id from `history`, or FROM..TO |
| `--vault` | string |  | The vault: a folder of notes other than ~/Documents/Notes |
| `--wait` | string |  | How long to wait for the vault's lock, in seconds (30 when a background sync holds it; none while the Notes window holds it) |

- data: `icloud-notes-sync's diff of the two versions; exits 0 whether or not they differ`
- errors: `ambiguous`, `bad_response`, `error`, `http`, `keyring_unavailable`, `left_icloud`, `network`, `not_cloned`, `not_found`, `offline`, `session_rejected`, `session_service`, `sign_in_required`, `sync_tool_missing`, `usage`, `vault_busy`, `vault_lock`

#### `icloud notes revert`

Throw away a note's local edits and go back to the last synced copy

effect: delete; needs the sign-in; --dry-run: echo.

| Argument | Type | Default | Description |
|---|---|---|---|
| `NOTE` (required) | string |  | a note's path in the vault (Groceries.md, Trips/Kyoto.md; .md optional), its apple-note-id, or its title when only one note has it |
| `--yes` | boolean |  | Throw them away without asking: only when the person asked |
| `--dry-run` | boolean |  | Print what would be thrown away, and change nothing |
| `--vault` | string |  | The vault: a folder of notes other than ~/Documents/Notes |
| `--wait` | string |  | How long to wait for the vault's lock, in seconds (30 when a background sync holds it; none while the Notes window holds it) |

- data: `icloud-notes-sync's restore result`
- errors: `ambiguous`, `bad_response`, `cancelled`, `error`, `http`, `keyring_unavailable`, `left_icloud`, `network`, `not_cloned`, `not_found`, `offline`, `session_rejected`, `session_service`, `sign_in_required`, `sync_tool_missing`, `usage`, `vault_busy`, `vault_lock`

#### `icloud notes resolve`

Settle a note's conflict blocks: this computer's version, iCloud's, or both

effect: write; works without the sign-in; --dry-run: echo.

| Argument | Type | Default | Description |
|---|---|---|---|
| `NOTE` (required) | string |  | a note's path in the vault (Groceries.md, Trips/Kyoto.md; .md optional), its apple-note-id, or its title when only one note has it |
| `--keep` | local \| remote \| both |  | Keep this version of every block |
| `--choices` | string |  | Block by block, in order (`show` lists them): local, remote or both, comma-separated |
| `--push` | boolean |  | Sync afterwards (push, then pull) |
| `--dry-run` | boolean |  | Print what would change, and change nothing |
| `--vault` | string |  | The vault: a folder of notes other than ~/Documents/Notes |
| `--wait` | string |  | How long to wait for the vault's lock, in seconds (30 when a background sync holds it; none while the Notes window holds it) |

- data: `{action: "resolve", path, choices, sync?}`
- errors: `ambiguous`, `choices_mismatch`, `conflicts_unreadable`, `error`, `no_conflicts`, `not_cloned`, `not_found`, `read_only`, `usage`, `vault_busy`, `vault_lock`

#### `icloud notes recover`

For conflict markers the picker cannot read: drop the marker lines, or go back to the text last synced

effect: write; works without the sign-in; --dry-run: echo.

| Argument | Type | Default | Description |
|---|---|---|---|
| `NOTE` (required) | string |  | a note's path in the vault (Groceries.md, Trips/Kyoto.md; .md optional), its apple-note-id, or its title when only one note has it |
| `--strip` | boolean |  | Drop only the marker lines and keep every other line |
| `--synced` | boolean |  | Go back to the text last synced with iCloud |
| `--push` | boolean |  | Sync afterwards (push, then pull) |
| `--dry-run` | boolean |  | Print what would change, and change nothing |
| `--vault` | string |  | The vault: a folder of notes other than ~/Documents/Notes |
| `--wait` | string |  | How long to wait for the vault's lock, in seconds (30 when a background sync holds it; none while the Notes window holds it) |

- data: `{action: "recover", path, how, backup, message, sync?}`
- errors: `ambiguous`, `error`, `no_conflicts`, `not_cloned`, `not_found`, `read_only`, `usage`, `vault_busy`, `vault_lock`

#### `icloud notes leave`

Leave iCloud for Omacloud: one last sync, then Omacloud syncs the folder (for good on this computer)

effect: write; needs the sign-in; --dry-run: echo.

| Argument | Type | Default | Description |
|---|---|---|---|
| `--yes` | boolean |  | Leave without asking: only when the person asked |
| `--dry-run` | boolean |  | Print what would be done, and change nothing |
| `--vault` | string |  | The vault: a folder of notes other than ~/Documents/Notes |
| `--wait` | string |  | How long to wait for the vault's lock, in seconds (30 when a background sync holds it; none while the Notes window holds it) |

- data: `icloud-notes-sync's {folder, left_at, kept_state, omacloud_synced, already}`
- errors: `ambiguous`, `bad_response`, `cancelled`, `error`, `http`, `keyring_unavailable`, `left_icloud`, `network`, `not_cloned`, `not_found`, `offline`, `omacloud_folder_off`, `omacloud_missing`, `omacloud_not_set_up`, `session_rejected`, `session_service`, `sign_in_required`, `usage`, `vault_busy`, `vault_lock`

#### `icloud notes folder list`

Every folder, Apple Notes' order, with how many notes it and its subfolders hold

effect: read; works without the sign-in.

| Argument | Type | Default | Description |
|---|---|---|---|
| `--limit` | integer | `500` | At most this many folders on the page |
| `--page-token` | string |  | The page after the one whose meta.next_page_token this is (with the same command and options) |
| `--all` | boolean |  | Follow the pages, up to 1000 items (meta.next_page_token says where any rest begin) |
| `--vault` | string |  | The vault: a folder of notes other than ~/Documents/Notes |
| `--wait` | string |  | How long to wait for the vault's lock, in seconds (30 when a background sync holds it; none while the Notes window holds it) |

- data: `[{folder, name, notes, default}]: the vault root is "" (All Notes), the notes outside any folder "." (Notes, the default folder); --ids-only and --count leave out the root`
- meta: `{next_page_token?}`
- errors: `ambiguous`, `error`, `not_cloned`, `not_found`, `usage`, `vault_busy`, `vault_lock`

#### `icloud notes folder add`

Make a folder; the next push makes it in Notes

effect: write; works without the sign-in; --dry-run: echo.

| Argument | Type | Default | Description |
|---|---|---|---|
| `NAME` (required) | string |  | The folder's name |
| `--in` | string |  | The folder to make it in (a folder path; not Notes, which holds no folder) |
| `--push` | boolean |  | Sync afterwards (push, then pull) |
| `--dry-run` | boolean |  | Print what would be made, and make nothing |
| `--vault` | string |  | The vault: a folder of notes other than ~/Documents/Notes |
| `--wait` | string |  | How long to wait for the vault's lock, in seconds (30 when a background sync holds it; none while the Notes window holds it) |

- data: `{action: "new-folder", folder, sync?}`
- errors: `ambiguous`, `default_folder`, `error`, `exists`, `not_cloned`, `not_found`, `usage`, `vault_busy`, `vault_lock`

#### `icloud notes folder edit`

Rename a folder; the next push renames it in iCloud

effect: write; works without the sign-in; --dry-run: echo.

| Argument | Type | Default | Description |
|---|---|---|---|
| `FOLDER` (required) | string |  | The folder's path |
| `--name` (required) | string |  | Its new name |
| `--push` | boolean |  | Sync afterwards (push, then pull) |
| `--dry-run` | boolean |  | Print what would change, and change nothing |
| `--vault` | string |  | The vault: a folder of notes other than ~/Documents/Notes |
| `--wait` | string |  | How long to wait for the vault's lock, in seconds (30 when a background sync holds it; none while the Notes window holds it) |

- data: `{action: "rename-folder", folder, from, sync?}`
- errors: `ambiguous`, `default_folder`, `error`, `exists`, `not_cloned`, `not_found`, `usage`, `vault_busy`, `vault_lock`

#### `icloud notes folder delete`

Move a folder and its notes to the trash; the next push deletes it in iCloud

effect: delete; works without the sign-in; --dry-run: echo.

| Argument | Type | Default | Description |
|---|---|---|---|
| `FOLDER` (required) | string |  | The folder's path |
| `--yes` | boolean |  | Delete without asking: only when the person asked |
| `--push` | boolean |  | Sync afterwards (push, then pull) |
| `--dry-run` | boolean |  | Print what would be deleted, and delete nothing |
| `--vault` | string |  | The vault: a folder of notes other than ~/Documents/Notes |
| `--wait` | string |  | How long to wait for the vault's lock, in seconds (30 when a background sync holds it; none while the Notes window holds it) |

- data: `{action: "delete-folder", folder, sync?}`
- errors: `ambiguous`, `cancelled`, `default_folder`, `error`, `not_cloned`, `not_found`, `usage`, `vault_busy`, `vault_lock`

#### `icloud notes attachment add`

Add a file to a note: copied into the folder's attachments/, and a link added at the end of the note

effect: write; works without the sign-in; --dry-run: echo.

| Argument | Type | Default | Description |
|---|---|---|---|
| `NOTE` (required) | string |  | a note's path in the vault (Groceries.md, Trips/Kyoto.md; .md optional), its apple-note-id, or its title when only one note has it |
| `FILE` (required) | string |  | The file to attach |
| `--push` | boolean |  | Sync afterwards (push, then pull) |
| `--dry-run` | boolean |  | Print what would be added, and add nothing |
| `--vault` | string |  | The vault: a folder of notes other than ~/Documents/Notes |
| `--wait` | string |  | How long to wait for the vault's lock, in seconds (30 when a background sync holds it; none while the Notes window holds it) |

- data: `{action: "attach", path, file, link, sync?}`
- errors: `ambiguous`, `error`, `not_cloned`, `not_found`, `read_only`, `usage`, `vault_busy`, `vault_lock`

#### `icloud notes attachment delete`

Remove an attachment (its file name, as `show` lists it); the next push removes it on every device

effect: delete; works without the sign-in; --dry-run: echo.

| Argument | Type | Default | Description |
|---|---|---|---|
| `NOTE` (required) | string |  | a note's path in the vault (Groceries.md, Trips/Kyoto.md; .md optional), its apple-note-id, or its title when only one note has it |
| `FILE` (required) | string |  | The attachment's file name |
| `--yes` | boolean |  | Remove it without asking: only when the person asked |
| `--push` | boolean |  | Sync afterwards (push, then pull) |
| `--dry-run` | boolean |  | Print what would be removed, and remove nothing |
| `--vault` | string |  | The vault: a folder of notes other than ~/Documents/Notes |
| `--wait` | string |  | How long to wait for the vault's lock, in seconds (30 when a background sync holds it; none while the Notes window holds it) |

- data: `{action: "detach", path, file, sync?}`
- errors: `ambiguous`, `cancelled`, `error`, `not_cloned`, `not_found`, `read_only`, `usage`, `vault_busy`, `vault_lock`

#### `icloud notes background` (hidden: for a timer or a service)

What the systemd timer runs every minute while Notes is closed: a sync when one is due

effect: write; needs the sign-in; --dry-run: echo.

| Argument | Type | Default | Description |
|---|---|---|---|
| `--dry-run` | boolean |  | Print what would run, and sync nothing |
| `--vault` | string |  | The vault: a folder of notes other than ~/Documents/Notes |
| `--wait` | string |  | How long to wait for the vault's lock, in seconds (30 when a background sync holds it; none while the Notes window holds it) |

- data: `a line of text when it synced or skipped; nothing when nothing was due`
- errors: `ambiguous`, `bad_response`, `error`, `http`, `keyring_unavailable`, `network`, `not_cloned`, `not_found`, `offline`, `session_rejected`, `session_service`, `sign_in_required`, `usage`, `vault_busy`, `vault_lock`

### icloud reminders

#### `icloud reminders status`

The reminders this computer holds: how many, when the last sync was, and whether they left iCloud

effect: read; works without the sign-in.

| Argument | Type | Default | Description |
|---|---|---|---|
| `--data-dir` | path |  | Keep the cache in DIR (default ~/.local/share/icloud-reminders) |

- data: `{lists, reminders (open), completed, synced_at (Unix ms) | null, left_icloud, folder}; --count the open reminders`
- errors: `error`, `left_icloud`, `usage`

#### `icloud reminders open`

Open the Reminders window; with a reminder's id, at that reminder

effect: read; works without the sign-in.

| Argument | Type | Default | Description |
|---|---|---|---|
| `ID` | string |  | The reminder to show, by the id list and show give |
| `--data-dir` | path |  | Keep the cache in DIR (default ~/.local/share/icloud-reminders) |

- data: `nothing: the Reminders window opens (at the reminder), in this command's place`
- errors: `error`, `left_icloud`, `not_found`, `usage`

#### `icloud reminders list`

The open reminders this computer holds, soonest due first (undated last)

effect: read; works without the sign-in.

| Argument | Type | Default | Description |
|---|---|---|---|
| `--list` | string |  | Only the reminders of this list (its name, case aside) |
| `--done` | boolean |  | Only completed reminders |
| `--include-done` | boolean |  | Open and completed reminders |
| `--due-before` | string |  | Only reminders due before WHEN |
| `--due-after` | string |  | Only reminders due at WHEN or after it |
| `--flagged` | boolean |  | Only flagged reminders |
| `--limit` | integer | `200` | At most this many on this page |
| `--page-token` | string |  | The page after the one whose meta.next_page_token this is (with the same command and options) |
| `--all` | boolean |  | Follow the pages, up to 1000 items (meta.next_page_token says where any rest begin) |
| `--data-dir` | path |  | Keep the cache in DIR (default ~/.local/share/icloud-reminders) |

- data: `[{id, title, list, due ("2026-10-10" or "2026-10-10 17:30") | null, due_at (Unix ms) | null, all_day, priority ("high", "medium", "low") | null, flagged, tags: [name], notes, subtasks: [{id, title, done}], parent (id) | null, done}]`
- meta: `{next_page_token?}`
- errors: `error`, `left_icloud`, `not_found`, `usage`

#### `icloud reminders search`

The reminders with each of these words in the title, the notes or a tag

effect: read; works without the sign-in.

| Argument | Type | Default | Description |
|---|---|---|---|
| `WORDS` (required) | string |  | The words |
| `--list` | string |  | Only the reminders of this list (its name, case aside) |
| `--done` | boolean |  | Only completed reminders |
| `--include-done` | boolean |  | Open and completed reminders |
| `--due-before` | string |  | Only reminders due before WHEN |
| `--due-after` | string |  | Only reminders due at WHEN or after it |
| `--flagged` | boolean |  | Only flagged reminders |
| `--limit` | integer | `200` | At most this many on this page |
| `--page-token` | string |  | The page after the one whose meta.next_page_token this is (with the same command and options) |
| `--all` | boolean |  | Follow the pages, up to 1000 items (meta.next_page_token says where any rest begin) |
| `--data-dir` | path |  | Keep the cache in DIR (default ~/.local/share/icloud-reminders) |

- data: `[reminder], as reminders.list gives them`
- meta: `{next_page_token?}`
- errors: `error`, `left_icloud`, `not_found`, `usage`

#### `icloud reminders show`

One reminder in full, by the id list gives

effect: read; works without the sign-in.

| Argument | Type | Default | Description |
|---|---|---|---|
| `ID` (required) | string |  | The reminder, by the id list gives |
| `--data-dir` | path |  | Keep the cache in DIR (default ~/.local/share/icloud-reminders) |

- data: `the reminder, as in reminders.list`
- errors: `error`, `left_icloud`, `not_found`, `usage`

#### `icloud reminders add`

Add a reminder to a list, in iCloud at once

effect: write; needs the sign-in; --dry-run: echo.

| Argument | Type | Default | Description |
|---|---|---|---|
| `TITLE` (required) | string |  | The title |
| `--list` | string |  | The list: its name (case aside) or its id |
| `--notes` | string |  | Its notes |
| `--due` | string |  | When it is due: 2026-10-10, "2026-10-10 17:30", today, "tomorrow 9:00", 17:30, +2h, +3d |
| `--priority` | high \| medium \| low \| none |  | Its priority |
| `--flagged` | boolean |  | Flag it |
| `--tag` | string, repeatable |  | A tag (repeat for more), a word without spaces or # |
| `--parent` | string |  | Make it a subtask of this reminder (by its id; of the same list) |
| `--dry-run` | boolean |  | Print what would be added, and add nothing |
| `--data-dir` | path |  | Keep the cache in DIR (default ~/.local/share/icloud-reminders) |

- data: `{id, title, list, done, changed, warning?}`
- errors: `ambiguous`, `bad_response`, `error`, `http`, `keyring_unavailable`, `left_icloud`, `network`, `not_found`, `offline`, `read_only`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

#### `icloud reminders edit`

Change one reminder in iCloud at once: only what the options name

effect: write; needs the sign-in; --dry-run: echo.

| Argument | Type | Default | Description |
|---|---|---|---|
| `ID` (required) | string |  | The reminder, by the id list gives |
| `--title` | string |  | A new title |
| `--notes` | string |  | New notes ("" removes them) |
| `--due` | string |  | A new due date (as add takes one) |
| `--no-due` | boolean |  | No due date |
| `--priority` | high \| medium \| low \| none |  | A new priority (none removes it) |
| `--flagged` | boolean |  | Flag it |
| `--unflagged` | boolean |  | Unflag it |
| `--tags` | string |  | Its tags are to be these, comma-separated ("" removes every tag) |
| `--done` | boolean |  | Complete it |
| `--undone` | boolean |  | Reopen it |
| `--dry-run` | boolean |  | Print what would change, and change nothing |
| `--data-dir` | path |  | Keep the cache in DIR (default ~/.local/share/icloud-reminders) |

- data: `{id, title, list, done, changed, warning?}`
- errors: `bad_response`, `error`, `http`, `keyring_unavailable`, `left_icloud`, `network`, `not_found`, `offline`, `read_only`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

#### `icloud reminders delete`

Delete one reminder, on every device

effect: delete; needs the sign-in; --dry-run: echo.

| Argument | Type | Default | Description |
|---|---|---|---|
| `ID` (required) | string |  | The reminder, by the id list gives |
| `--yes`, `-y` | boolean |  | Do not ask; required when nobody can be asked |
| `--dry-run` | boolean |  | Print what would be deleted, and delete nothing |
| `--data-dir` | path |  | Keep the cache in DIR (default ~/.local/share/icloud-reminders) |

- data: `{id, title, list, deleted: true, warning?}`
- errors: `bad_response`, `cancelled`, `error`, `http`, `keyring_unavailable`, `left_icloud`, `network`, `not_found`, `offline`, `read_only`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

#### `icloud reminders sync`

Sync with iCloud and apply the files' edits now

effect: write; needs the sign-in; --dry-run: echo.

| Argument | Type | Default | Description |
|---|---|---|---|
| `--full` | boolean |  | Fetch every reminder again, not only the changes |
| `--dry-run` | boolean |  | Print what would run, and sync nothing |
| `--data-dir` | path |  | Keep the cache in DIR (default ~/.local/share/icloud-reminders) |

- data: `{lists, shared_lists, reminders, changed, full, warning?, folder: {added, edited, deleted, written, restored: [{list, file, kept}], warnings, lists_created, lists_renamed: [{from, to}], lists_deleted: [{list, file, reminders}], lists_kept: [{list, file, why}]} | null}; a folder problem exits 1 with the data`
- errors: `bad_response`, `error`, `http`, `keyring_unavailable`, `left_icloud`, `network`, `offline`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

#### `icloud reminders background` (hidden: for a timer or a service)

What the systemd timer runs every minute: sync when the last one is over 4 minutes old, keep ~/Documents/Reminders (the lists as Markdown checklists) and iCloud in step, then notify about reminders that just fell due

effect: write; needs the sign-in; --dry-run: echo.

| Argument | Type | Default | Description |
|---|---|---|---|
| `--sync` | boolean |  | Sync even if the last sync is recent |
| `--dry-run` | boolean |  | Print what would run, and do nothing |
| `--data-dir` | path |  | Keep the cache in DIR (default ~/.local/share/icloud-reminders) |

- data: `{synced, sync_error, notified: [{id, title}], folder | null, warning?}; once left: {synced: false, notified: [{list, title}], left: true, pinned}`
- errors: `bad_response`, `error`, `http`, `keyring_unavailable`, `left_icloud`, `network`, `offline`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

#### `icloud reminders leave`

Leave iCloud: hand ~/Documents/Reminders to Omacloud for good

effect: write; needs the sign-in; --dry-run: echo.

| Argument | Type | Default | Description |
|---|---|---|---|
| `--yes` | boolean |  | Leave without asking |
| `--dry-run` | boolean |  | Print what would be done, and leave nothing |
| `--data-dir` | path |  | Keep the cache in DIR (default ~/.local/share/icloud-reminders) |

- data: `{folder, left_at, already, omacloud_synced, lost: {completed_long_ago, alerts, priority, flagged, lists_with_colour, shared_lists, groups} | null}`
- errors: `bad_response`, `cancelled`, `error`, `folder_unsettled`, `http`, `keyring_unavailable`, `left_icloud`, `network`, `offline`, `omacloud_folder_off`, `omacloud_missing`, `omacloud_not_set_up`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

#### `icloud reminders watch`

Print one JSON object a line as each open reminder falls due, until stopped

effect: read; works without the sign-in.

| Argument | Type | Default | Description |
|---|---|---|---|
| `--since` | integer |  | Also print what fell due since this time, in Unix milliseconds (12 hours back at most) |
| `--interval` | integer | `30` | Seconds between looks while iCloud's push is not available (with it, a look every 15 minutes besides) |
| `--max-polls` | integer |  | Stop after this many looks (for scripts and tests) |
| `--data-dir` | path |  | Keep the cache in DIR (default ~/.local/share/icloud-reminders) |

- data: `JSON lines, no envelope: {source: "reminders", id, at (Unix ms), from (the list), title, text, all_day}`
- errors: `error`, `left_icloud`, `usage`

#### `icloud reminders lists list`

The lists, by name (groups of lists left out)

effect: read; works without the sign-in.

| Argument | Type | Default | Description |
|---|---|---|---|
| `--limit` | integer | `200` | At most this many on this page |
| `--page-token` | string |  | The page after the one whose meta.next_page_token this is (with the same command and options) |
| `--all` | boolean |  | Follow the pages, up to 1000 items (meta.next_page_token says where any rest begin) |
| `--data-dir` | path |  | Keep the cache in DIR (default ~/.local/share/icloud-reminders) |

- data: `[{id, name, color | null, shared, shared_with_you, reminders (open)}]`
- meta: `{next_page_token?}`
- errors: `error`, `left_icloud`, `usage`

#### `icloud reminders lists add`

Make a list, in iCloud at once

effect: write; needs the sign-in; --dry-run: echo.

| Argument | Type | Default | Description |
|---|---|---|---|
| `NAME` (required) | string |  | The list's name |
| `--dry-run` | boolean |  | Print what would be made, and make nothing |
| `--data-dir` | path |  | Keep the cache in DIR (default ~/.local/share/icloud-reminders) |

- data: `{id, name, warning?}`
- errors: `bad_response`, `error`, `exists`, `http`, `keyring_unavailable`, `left_icloud`, `network`, `offline`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

#### `icloud reminders lists edit`

Rename a list of yours, in iCloud at once

effect: write; needs the sign-in; --dry-run: echo.

| Argument | Type | Default | Description |
|---|---|---|---|
| `LIST` (required) | string |  | The list: its name (case aside) or its id |
| `--name` (required) | string |  | Its new name |
| `--dry-run` | boolean |  | Print what would change, and change nothing |
| `--data-dir` | path |  | Keep the cache in DIR (default ~/.local/share/icloud-reminders) |

- data: `{id, name, from, warning?}`
- errors: `ambiguous`, `bad_response`, `error`, `http`, `keyring_unavailable`, `left_icloud`, `network`, `not_found`, `offline`, `read_only`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

#### `icloud reminders lists delete`

Delete a list of yours and every reminder in it, on every device

effect: delete; needs the sign-in; --dry-run: echo.

| Argument | Type | Default | Description |
|---|---|---|---|
| `LIST` (required) | string |  | The list: its name (case aside) or its id |
| `--yes`, `-y` | boolean |  | Do not ask; required when nobody can be asked |
| `--dry-run` | boolean |  | Print what would be deleted, and delete nothing |
| `--data-dir` | path |  | Keep the cache in DIR (default ~/.local/share/icloud-reminders) |

- data: `{id, name, reminders (deleted), warning?}`
- errors: `ambiguous`, `bad_response`, `cancelled`, `error`, `http`, `keyring_unavailable`, `left_icloud`, `network`, `not_found`, `offline`, `read_only`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

### icloud drive

#### `icloud drive status`

Whether the sync is on, when it last ran, and what it left out

effect: read; works without the sign-in.

| Argument | Type | Default | Description |
|---|---|---|---|
| `--dir` | path |  | The local folder for `status` and `sync` (default: ~/iCloud Drive, the one the background sync keeps) |
| `--state-dir` | path |  | Where the sync state is kept (default: ~/.local/state/icloud-drive). One state serves one folder |
| `--top` | string |  | Sync one folder of iCloud Drive (its drivewsid) instead of all of it |

- data: `{sync ("on", "off"), starts_at_login, signed_in, folder, files, folders, last_sync, ...}; once left: {sync: "off", left: {at, folder}, folder}; signed out, the same and exit 1`
- errors: `error`, `folder_missing`, `io`, `left_icloud`, `usage`

#### `icloud drive sync`

Sync once, now

effect: write; needs the sign-in; --dry-run: native.

| Argument | Type | Default | Description |
|---|---|---|---|
| `--dry-run` | boolean |  | Say what would be done, and do nothing |
| `--yes` | boolean |  | Go ahead with a sync that removes many items at once |
| `--dir` | path |  | The local folder for `status` and `sync` (default: ~/iCloud Drive, the one the background sync keeps) |
| `--state-dir` | path |  | Where the sync state is kept (default: ~/.local/state/icloud-drive). One state serves one folder |
| `--top` | string |  | Sync one folder of iCloud Drive (its drivewsid) instead of all of it |

- data: `what the sync did (or with --dry-run would do), and what it left out; a sync that left items for later exits 1`
- errors: `bad_response`, `busy`, `drive_unavailable`, `error`, `folder_missing`, `http`, `io`, `keyring_unavailable`, `left_icloud`, `network`, `offline`, `other_account`, `other_folder`, `other_top`, `session_rejected`, `session_service`, `sign_in_required`, `too_many_deletions`, `usage`

#### `icloud drive start`

Turn the background sync on, now and at every login

effect: write; works without the sign-in; --dry-run: echo.

| Argument | Type | Default | Description |
|---|---|---|---|
| `--dry-run` | boolean |  | Say what would be done, and do nothing |
| `--dir` | path |  | The local folder for `status` and `sync` (default: ~/iCloud Drive, the one the background sync keeps) |
| `--state-dir` | path |  | Where the sync state is kept (default: ~/.local/state/icloud-drive). One state serves one folder |
| `--top` | string |  | Sync one folder of iCloud Drive (its drivewsid) instead of all of it |

- data: `{sync: "on", ...}`
- errors: `error`, `folder_missing`, `io`, `left_icloud`, `usage`

#### `icloud drive stop`

Turn the background sync off

effect: write; works without the sign-in; --dry-run: echo.

| Argument | Type | Default | Description |
|---|---|---|---|
| `--dry-run` | boolean |  | Say what would be done, and do nothing |
| `--dir` | path |  | The local folder for `status` and `sync` (default: ~/iCloud Drive, the one the background sync keeps) |
| `--state-dir` | path |  | Where the sync state is kept (default: ~/.local/state/icloud-drive). One state serves one folder |
| `--top` | string |  | Sync one folder of iCloud Drive (its drivewsid) instead of all of it |

- data: `{sync: "off", ...}`
- errors: `error`, `folder_missing`, `io`, `left_icloud`, `usage`

#### `icloud drive leave`

Leave iCloud Drive for Omacloud on this computer: a last sync, then the folder syncs through Omacloud only

effect: write; needs the sign-in; --dry-run: echo.

| Argument | Type | Default | Description |
|---|---|---|---|
| `--to` | path |  | Move the folder here first: a folder that does not exist yet (or is empty), in one Omacloud syncs, on the same disk |
| `--yes` | boolean |  | Leave without asking |
| `--dry-run` | boolean |  | Say what would be done, and do nothing |
| `--dir` | path |  | The local folder for `status` and `sync` (default: ~/iCloud Drive, the one the background sync keeps) |
| `--state-dir` | path |  | Where the sync state is kept (default: ~/.local/state/icloud-drive). One state serves one folder |
| `--top` | string |  | Sync one folder of iCloud Drive (its drivewsid) instead of all of it |

- data: `{folder, left_at, already, omacloud_synced, ...}`
- errors: `bad_response`, `cancelled`, `error`, `folder_missing`, `http`, `io`, `keyring_unavailable`, `left_icloud`, `network`, `offline`, `omacloud_folder_off`, `omacloud_missing`, `omacloud_not_set_up`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

#### `icloud drive list`

The files and folders in iCloud Drive's folder, or in FOLDER of it

effect: read; works without the sign-in.

| Argument | Type | Default | Description |
|---|---|---|---|
| `FOLDER` | string |  | A folder's path below ~/iCloud Drive (default: the folder itself) |
| `--recursive` | boolean |  | Also what is in the folders below it |
| `--limit` | integer | `500` | At most this many on this page |
| `--page-token` | string |  | The page after the one whose meta.next_page_token this is (with the same command and options) |
| `--all` | boolean |  | Follow the pages, up to 1000 items (meta.next_page_token says where any rest begin) |
| `--dir` | path |  | The local folder for `status` and `sync` (default: ~/iCloud Drive, the one the background sync keeps) |
| `--state-dir` | path |  | Where the sync state is kept (default: ~/.local/state/icloud-drive). One state serves one folder |
| `--top` | string |  | Sync one folder of iCloud Drive (its drivewsid) instead of all of it |

- data: `[{path, name, kind ("file", "folder"), size (bytes) | null, modified (RFC 3339) | null, downloaded, local_path | null, reason?}]: path is the item's id, below the folder`
- meta: `{next_page_token?}`
- errors: `error`, `folder_missing`, `io`, `left_icloud`, `not_found`, `too_many_items`, `usage`

#### `icloud drive search`

The files and folders with each of these words in the name, in every folder (or below --in FOLDER)

effect: read; works without the sign-in.

| Argument | Type | Default | Description |
|---|---|---|---|
| `WORDS` (required) | string |  | The words (case aside) |
| `--in` | string |  | Only below this folder (its path below ~/iCloud Drive) |
| `--limit` | integer | `500` | At most this many on this page |
| `--page-token` | string |  | The page after the one whose meta.next_page_token this is (with the same command and options) |
| `--all` | boolean |  | Follow the pages, up to 1000 items (meta.next_page_token says where any rest begin) |
| `--dir` | path |  | The local folder for `status` and `sync` (default: ~/iCloud Drive, the one the background sync keeps) |
| `--state-dir` | path |  | Where the sync state is kept (default: ~/.local/state/icloud-drive). One state serves one folder |
| `--top` | string |  | Sync one folder of iCloud Drive (its drivewsid) instead of all of it |

- data: `[item], as drive.list gives them`
- meta: `{next_page_token?}`
- errors: `error`, `folder_missing`, `io`, `left_icloud`, `not_found`, `too_many_items`, `usage`

#### `icloud drive show`

One file's or folder's facts, by its path below the folder

effect: read; works without the sign-in.

| Argument | Type | Default | Description |
|---|---|---|---|
| `PATH` (required) | string |  | Its path below ~/iCloud Drive, as list gives it (Docs/Plan.pdf) |
| `--dir` | path |  | The local folder for `status` and `sync` (default: ~/iCloud Drive, the one the background sync keeps) |
| `--state-dir` | path |  | Where the sync state is kept (default: ~/.local/state/icloud-drive). One state serves one folder |
| `--top` | string |  | Sync one folder of iCloud Drive (its drivewsid) instead of all of it |

- data: `the item, as in drive.list`
- errors: `error`, `folder_missing`, `io`, `left_icloud`, `not_found`, `usage`

#### `icloud drive open`

Open a file or a folder in the desktop's program for it

effect: read; needs the sign-in.

| Argument | Type | Default | Description |
|---|---|---|---|
| `PATH` (required) | string |  | Its path below ~/iCloud Drive, as list gives it (Docs/Plan.pdf) |
| `--dir` | path |  | The local folder for `status` and `sync` (default: ~/iCloud Drive, the one the background sync keeps) |
| `--state-dir` | path |  | Where the sync state is kept (default: ~/.local/state/icloud-drive). One state serves one folder |
| `--top` | string |  | Sync one folder of iCloud Drive (its drivewsid) instead of all of it |

- data: `{path, local_path, opened: true}: a file only in iCloud is downloaded first, that one file`
- errors: `bad_response`, `error`, `folder_missing`, `http`, `io`, `keyring_unavailable`, `left_icloud`, `network`, `not_downloaded`, `not_found`, `offline`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

#### `icloud drive run` (hidden: for a timer or a service)

Sync again and again (what the background service runs)

effect: write; needs the sign-in; --dry-run: echo.

| Argument | Type | Default | Description |
|---|---|---|---|
| `--dry-run` | boolean |  | Say what would be done, and do nothing |
| `--dir` | path |  | The local folder for `status` and `sync` (default: ~/iCloud Drive, the one the background sync keeps) |
| `--state-dir` | path |  | Where the sync state is kept (default: ~/.local/state/icloud-drive). One state serves one folder |
| `--top` | string |  | Sync one folder of iCloud Drive (its drivewsid) instead of all of it |

- data: `nothing: syncs every half minute until stopped (the service)`
- errors: `bad_response`, `error`, `folder_missing`, `http`, `io`, `keyring_unavailable`, `left_icloud`, `network`, `offline`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

### icloud photos

#### `icloud photos status`

Sign-in state, where things live, catalog counts and the last sync

effect: read; works without the sign-in.

| Argument | Type | Default | Description |
|---|---|---|---|
| `--data-dir` | path |  | Keep the catalog, cache, settings and library all under DIR instead of the XDG directories and ~/Pictures |

- data: `{signed_in, sign_in_error, mock, catalog, catalog_exists, assets, albums, downloaded, last_sync, last_sync_unix, incremental_sync_ready, library_dir, cache_dir, settings, download_mode, left}; signed out, the same and exit 1`
- errors: `error`, `io`, `left_icloud`, `photos_unavailable`, `usage`

#### `icloud photos sync`

Bring the catalog up to date (incremental, falling back to a full listing)

effect: write; needs the sign-in; --dry-run: echo.

| Argument | Type | Default | Description |
|---|---|---|---|
| `--full` | boolean |  | List the whole library even when an incremental sync is possible |
| `--dry-run` | boolean |  | Say what would be done, and do nothing |
| `--data-dir` | path |  | Keep the catalog, cache, settings and library all under DIR instead of the XDG directories and ~/Pictures |

- data: `{mode ("full", "incremental"), assets, removed, albums, fell_back}`
- errors: `bad_response`, `error`, `http`, `io`, `keyring_unavailable`, `left_icloud`, `network`, `offline`, `photos_unavailable`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

#### `icloud photos album list`

Albums in the catalog: id, name, photo count

effect: read; works without the sign-in.

| Argument | Type | Default | Description |
|---|---|---|---|
| `--limit` | integer | `500` | At most N albums on this page |
| `--page-token` | string |  | The page after the one whose meta.next_page_token this is (with the same command and options) |
| `--all` | boolean |  | Follow the pages, up to 1000 items (meta.next_page_token says where any rest begin) |
| `--data-dir` | path |  | Keep the catalog, cache, settings and library all under DIR instead of the XDG directories and ~/Pictures |

- data: `[{id, name, count}]`
- meta: `{next_page_token?}`
- errors: `error`, `io`, `left_icloud`, `photos_unavailable`, `usage`

#### `icloud photos list`

Photos and videos in the catalog, newest first

effect: read; works without the sign-in.

| Argument | Type | Default | Description |
|---|---|---|---|
| `--album` | string |  | Only this album (an id from `album list`) |
| `--since` | integer |  | Only items taken at or after DATE (YYYY-MM-DD, YYYY-MM-DDTHH:MM:SS[Z], UTC, or Unix seconds) |
| `--limit` | integer | `500` | At most N items on this page |
| `--page-token` | string |  | The page after the one whose meta.next_page_token this is (with the same command and options) |
| `--all` | boolean |  | Follow the pages, up to 1000 items (meta.next_page_token says where any rest begin) |
| `--kind` | photo \| video \| live \| screenshot |  | Only this kind |
| `--data-dir` | path |  | Keep the catalog, cache, settings and library all under DIR instead of the XDG directories and ~/Pictures |

- data: `[{id, filename, created, created_unix, kind ("photo", "video", "live", "screenshot"), size, width, height, local_path, live_path, thumb_path, favorite, duration | null, title | null, caption | null, keywords: [word], latitude | null, longitude | null}]`
- meta: `{next_page_token?, warning?}`
- errors: `error`, `io`, `left_icloud`, `not_found`, `photos_unavailable`, `usage`

#### `icloud photos search`

Find photos and videos in the catalog by what iCloud says of them, newest first

effect: read; works without the sign-in.

| Argument | Type | Default | Description |
|---|---|---|---|
| `WORDS` | string, repeatable |  | Words to find in the file name, title, caption or keywords |
| `--album` | string |  | Only this album: an id from `album list`, or its name |
| `--since` | integer |  | Only items taken at or after DATE (YYYY-MM-DD, YYYY-MM-DDTHH:MM:SS[Z], UTC, or Unix seconds) |
| `--before` | integer |  | Only items taken before DATE (a day alone: before that day began) |
| `--kind` | photo \| video \| live \| screenshot |  | Only this kind |
| `--favorite` | boolean |  | Only favourites |
| `--near` | string |  | Only items taken within --radius of this point, in degrees (38.72,-9.14), or of the place of this name ("Ubud, Bali"), which Lastbook looks up |
| `--radius` | number | `10` | How far from --near, in kilometres |
| `--like` | string |  | Only the items whose preview looks most like these words, the best first (asks Recall) |
| `--limit` | integer |  | At most N items on this page (20 with --like, else 500) |
| `--page-token` | string |  | The page after the one whose meta.next_page_token this is (with the same command and options) |
| `--all` | boolean |  | Follow the pages, up to 1000 items (meta.next_page_token says where any rest begin) |
| `--data-dir` | path |  | Keep the catalog, cache, settings and library all under DIR instead of the XDG directories and ~/Pictures |

- data: `[item], as photos.list gives them, with distance_km (--near) and score (--like)`
- meta: `{next_page_token?, warning?}`
- errors: `error`, `io`, `left_icloud`, `not_found`, `photos_unavailable`, `place_names_unavailable`, `recall_unavailable`, `usage`

#### `icloud photos previews`

Fetch the previews the cache lacks, so that `search --like` covers every item

effect: read; needs the sign-in.

| Argument | Type | Default | Description |
|---|---|---|---|
| `--limit` | integer |  | At most N previews, the newest items first |
| `--data-dir` | path |  | Keep the catalog, cache, settings and library all under DIR instead of the XDG directories and ~/Pictures |

- data: `{fetched, failed, missing, remaining, covered, total}; exit 1 with the data when some failed`
- errors: `bad_response`, `error`, `http`, `io`, `keyring_unavailable`, `left_icloud`, `network`, `offline`, `photos_unavailable`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

#### `icloud photos show`

Everything the catalog knows about one item

effect: read; works without the sign-in.

| Argument | Type | Default | Description |
|---|---|---|---|
| `ID` (required) | string |  | The item, by the id list gives |
| `--data-dir` | path |  | Keep the catalog, cache, settings and library all under DIR instead of the XDG directories and ~/Pictures |

- data: `everything the catalog knows of the item: as in photos.list, and more`
- errors: `error`, `io`, `left_icloud`, `not_found`, `photos_unavailable`, `usage`

#### `icloud photos export`

Download originals (and a Live Photo's video) into the library folder, or export them

effect: read; needs the sign-in.

| Argument | Type | Default | Description |
|---|---|---|---|
| `IDS` | string, repeatable |  | The items, by the ids list gives |
| `--all` | boolean |  | Every original, or Live Photo video, not in the library folder (never downloaded, or its file gone) (what "download all" does in the app) |
| `--medium` | boolean |  | iCloud's large JPEG preview (the viewer's image) instead of the original |
| `--thumb` | boolean |  | iCloud's thumbnail of one item, into the cache (--out: copied to that file too) |
| `--out` | path |  | Export originals to DIR/<year>/<month>/ instead of the library folder (copied from the library when already downloaded; nothing there is replaced, and the catalog keeps the library's paths; DIR being the library folder is a plain download); with --medium, copy the preview to DIR |
| `--data-dir` | path |  | Keep the catalog, cache, settings and library all under DIR instead of the XDG directories and ~/Pictures |

- data: `[{id, path, live_path, live_error} | {id, error}], one per id asked for; --thumb: {id, path, cache_path}; exit 1 if any failed`
- errors: `bad_response`, `error`, `http`, `io`, `keyring_unavailable`, `left_icloud`, `network`, `not_found`, `offline`, `photos_unavailable`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

#### `icloud photos open`

Open the Photos window; with an item id, download that original if needed and open it in the default app instead (the viewer's Open)

effect: read; needs the sign-in.

| Argument | Type | Default | Description |
|---|---|---|---|
| `ID` | string |  | The item to open in the default app; without one, the window opens |
| `--medium` | boolean |  | Open iCloud's large JPEG preview instead of the original |
| `--data-dir` | path |  | Keep the catalog, cache, settings and library all under DIR instead of the XDG directories and ~/Pictures |

- data: `{id, path, opened: true}; with no id, nothing: the window opens in this command's place`
- errors: `bad_response`, `error`, `http`, `io`, `keyring_unavailable`, `left_icloud`, `network`, `not_found`, `offline`, `photos_unavailable`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

#### `icloud photos copy`

Put a photo on the clipboard as an image (the viewer's Copy Image)

effect: read; needs the sign-in.

| Argument | Type | Default | Description |
|---|---|---|---|
| `ID` (required) | string |  | The item, by the id list gives |
| `--data-dir` | path |  | Keep the catalog, cache, settings and library all under DIR instead of the XDG directories and ~/Pictures |

- data: `{id, path, type}`
- errors: `bad_response`, `error`, `http`, `io`, `keyring_unavailable`, `left_icloud`, `network`, `not_found`, `offline`, `photos_unavailable`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

#### `icloud photos wallpaper`

Make a photo the Omarchy background (the viewer's Set as Wallpaper)

effect: write; needs the sign-in; --dry-run: echo.

| Argument | Type | Default | Description |
|---|---|---|---|
| `ID` (required) | string |  | The item, by the id list gives |
| `--dry-run` | boolean |  | Say what would be done, and do nothing |
| `--data-dir` | path |  | Keep the catalog, cache, settings and library all under DIR instead of the XDG directories and ~/Pictures |

- data: `{id, path}`
- errors: `bad_response`, `error`, `http`, `io`, `keyring_unavailable`, `left_icloud`, `network`, `not_found`, `offline`, `photos_unavailable`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

#### `icloud photos add`

Upload photos and videos, then sync so they appear in the catalog

effect: write; needs the sign-in; --dry-run: echo.

| Argument | Type | Default | Description |
|---|---|---|---|
| `FILES` (required) | path, repeatable |  | The photos and videos to upload |
| `--album` | string |  | Also add the uploaded items to this album |
| `--no-sync` | boolean |  | Skip the sync afterwards |
| `--dry-run` | boolean |  | Say what would be uploaded, and upload nothing |
| `--data-dir` | path |  | Keep the catalog, cache, settings and library all under DIR instead of the XDG directories and ~/Pictures |

- data: `{files: [{file, asset_id, master_id, duplicate} | {file, error}], uploaded, duplicates, failed, album, album_error, sync, sync_error, not_in_catalog}; exit 1 if any failed`
- errors: `bad_response`, `error`, `http`, `io`, `keyring_unavailable`, `left_icloud`, `network`, `offline`, `photos_unavailable`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

#### `icloud photos delete`

Move items to Recently Deleted in iCloud (on every device)

effect: delete; needs the sign-in; --dry-run: echo.

| Argument | Type | Default | Description |
|---|---|---|---|
| `IDS` (required) | string, repeatable |  | The items, by the ids list gives |
| `--yes`, `-y` | boolean |  | Do not ask; required when nobody can be asked (not a terminal, or a machine output mode) |
| `--dry-run` | boolean |  | Say what would be deleted, and delete nothing |
| `--data-dir` | path |  | Keep the catalog, cache, settings and library all under DIR instead of the XDG directories and ~/Pictures |

- data: `[{id, deleted, already, error?}]; exit 1 if any failed`
- errors: `bad_response`, `cancelled`, `error`, `http`, `io`, `keyring_unavailable`, `left_icloud`, `network`, `not_found`, `offline`, `photos_unavailable`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

#### `icloud photos undelete`

Bring items back from Recently Deleted: undo `delete`

effect: write; needs the sign-in; --dry-run: echo.

| Argument | Type | Default | Description |
|---|---|---|---|
| `IDS` (required) | string, repeatable |  | The items, by the ids delete printed |
| `--dry-run` | boolean |  | Say what would be brought back, and change nothing |
| `--data-dir` | path |  | Keep the catalog, cache, settings and library all under DIR instead of the XDG directories and ~/Pictures |

- data: `[{id, restored, already, error?}]; exit 1 if any failed`
- errors: `bad_response`, `error`, `http`, `io`, `keyring_unavailable`, `left_icloud`, `network`, `not_found`, `offline`, `photos_unavailable`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

#### `icloud photos prune`

Remove cached previews of deleted items and trim the preview cache

effect: write; works without the sign-in; --dry-run: echo.

| Argument | Type | Default | Description |
|---|---|---|---|
| `--dry-run` | boolean |  | Say what would be removed, and remove nothing |
| `--data-dir` | path |  | Keep the catalog, cache, settings and library all under DIR instead of the XDG directories and ~/Pictures |

- data: `{removed}: the cached previews removed`
- errors: `error`, `io`, `left_icloud`, `photos_unavailable`, `usage`

#### `icloud photos leave`

Leave iCloud for Omacloud: every original into the library folder, which Omacloud syncs

effect: write; needs the sign-in; --dry-run: echo.

| Argument | Type | Default | Description |
|---|---|---|---|
| `--yes` | boolean |  | Leave without asking: only when the person asked to leave iCloud for Photos |
| `--dry-run` | boolean |  | Say what would be done, and do nothing |
| `--data-dir` | path |  | Keep the catalog, cache, settings and library all under DIR instead of the XDG directories and ~/Pictures |

- data: `{folder, left_at, downloaded, albums, omacloud_synced, already, warnings}`
- errors: `bad_response`, `cancelled`, `download_incomplete`, `error`, `http`, `io`, `keyring_unavailable`, `left_icloud`, `network`, `offline`, `omacloud_folder_off`, `omacloud_missing`, `omacloud_not_set_up`, `photos_unavailable`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

#### `icloud photos config`

Show the preferences, or change them

effect: write; works without the sign-in; --dry-run: echo.

| Argument | Type | Default | Description |
|---|---|---|---|
| `--library-dir` | path |  | Folder for downloaded originals |
| `--download` | on-demand \| all |  | Download originals on demand, or all of them in the background (the app) |
| `--dry-run` | boolean |  | Say what would change, and change nothing |
| `--data-dir` | path |  | Keep the catalog, cache, settings and library all under DIR instead of the XDG directories and ~/Pictures |

- data: `{library_dir, download ("on-demand", "all"), file, saved}`
- errors: `error`, `io`, `left_icloud`, `photos_unavailable`, `usage`

### icloud findmy

#### `icloud findmy open`

Open the Find My window; with a device's id, at that device

effect: read; works without the sign-in.

| Argument | Type | Default | Description |
|---|---|---|---|
| `ID` | string |  | The device to show, by the id list gives |
| `--data-dir` | path |  | Keep history.db in DIR (default ~/.local/share/icloud-findmy) |

- data: `nothing: the window opens in this command's place, at the device given`
- errors: `error`, `find_my_auth_required`, `find_my_unavailable`, `io`, `not_found`, `usage`

#### `icloud findmy list`

List devices: model, battery, online, last fix

effect: read; needs the sign-in.

| Argument | Type | Default | Description |
|---|---|---|---|
| `--locate` | boolean |  | Ask every device for a fresh fix first (wakes them, like Refresh in the app) |
| `--coords` | boolean |  | Include coordinates |
| `--cached` | boolean |  | The devices as last heard of, from this computer alone: no request to Apple |
| `--limit` | integer | `200` | At most N devices on this page |
| `--page-token` | string |  | The page after the one whose meta.next_page_token this is (with the same command and options) |
| `--all` | boolean |  | Follow the pages, up to 1000 items (meta.next_page_token says where any rest begin) |
| `--data-dir` | path |  | Keep history.db in DIR (default ~/.local/share/icloud-findmy) |

- data: `[{id, name, model, class, battery_percent, charging, online, lost_mode, can_play_sound, can_lost_mode, last_fix: {time, timestamp_ms, age_secs, accuracy_m, is_old, lat?, lon?} | null, as_of?, as_of_unix?}]; lat and lon with --coords; as_of and as_of_unix with --cached`
- meta: `{next_page_token?}`
- errors: `bad_response`, `error`, `find_my_auth_required`, `find_my_unavailable`, `http`, `io`, `keyring_unavailable`, `network`, `not_cached`, `offline`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

#### `icloud findmy show`

One device, as list gives it, with its coordinates

effect: read; needs the sign-in.

| Argument | Type | Default | Description |
|---|---|---|---|
| `NAME|ID` (required) | string |  | The device: a unique part of its name, or its id |
| `--cached` | boolean |  | As last heard of, from this computer alone: no request to Apple |
| `--data-dir` | path |  | Keep history.db in DIR (default ~/.local/share/icloud-findmy) |

- data: `the device, as in findmy.list --coords (with --cached, as in findmy.list --cached)`
- errors: `ambiguous`, `bad_response`, `error`, `find_my_auth_required`, `find_my_unavailable`, `http`, `io`, `keyring_unavailable`, `network`, `not_cached`, `not_found`, `offline`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

#### `icloud findmy locate`

Wait for one device's fresh fix and print it

effect: read; needs the sign-in.

| Argument | Type | Default | Description |
|---|---|---|---|
| `NAME|ID` (required) | string |  | The device: a unique part of its name, or its id |
| `--wait` | integer | `30` | How long to wait for the fix, in seconds |
| `--data-dir` | path |  | Keep history.db in DIR (default ~/.local/share/icloud-findmy) |

- data: `the device, as in findmy.list --coords, with a fix newer than its last`
- errors: `ambiguous`, `bad_response`, `error`, `find_my_auth_required`, `find_my_unavailable`, `http`, `io`, `keyring_unavailable`, `network`, `no_fix`, `not_found`, `offline`, `session_rejected`, `session_service`, `sign_in_required`, `usage`

#### `icloud findmy sound`

Play a sound on a device

effect: send; needs the sign-in; --dry-run: native.

| Argument | Type | Default | Description |
|---|---|---|---|
| `NAME|ID` (required) | string |  | The device: a unique part of its name, or its id |
| `--yes`, `-y` | boolean |  | Do not ask; required when nobody can be asked (not a terminal, or a machine output mode) |
| `--dry-run` | boolean |  | Say which device would ring, and ring none |
| `--data-dir` | path |  | Keep history.db in DIR (default ~/.local/share/icloud-findmy) |

- data: `{action: "play_sound", device: {id, name}}; --dry-run: the same with dry_run: true`
- errors: `ambiguous`, `bad_response`, `cancelled`, `error`, `find_my_auth_required`, `find_my_unavailable`, `http`, `io`, `keyring_unavailable`, `network`, `not_found`, `offline`, `session_rejected`, `session_service`, `sign_in_required`, `unsupported`, `usage`

#### `icloud findmy lost-mode`

Turn on Lost Mode (locks the device)

effect: send; needs the sign-in; --dry-run: native.

| Argument | Type | Default | Description |
|---|---|---|---|
| `NAME|ID` (required) | string |  | The device: a unique part of its name, or its id |
| `--phone` (required) | string |  | The number to call |
| `--message` (required) | string |  | The text shown |
| `--yes`, `-y` | boolean |  | Do not ask; required when nobody can be asked (not a terminal, or a machine output mode) |
| `--dry-run` | boolean |  | Say which device would lock, and lock none |
| `--data-dir` | path |  | Keep history.db in DIR (default ~/.local/share/icloud-findmy) |

- data: `{action: "lost_mode", device: {id, name}}; --dry-run: the same with dry_run: true`
- errors: `ambiguous`, `bad_response`, `cancelled`, `error`, `find_my_auth_required`, `find_my_unavailable`, `http`, `io`, `keyring_unavailable`, `network`, `not_found`, `offline`, `session_rejected`, `session_service`, `sign_in_required`, `unsupported`, `usage`

#### `icloud findmy history`

Stored positions of one device, oldest first

effect: read; works without the sign-in.

| Argument | Type | Default | Description |
|---|---|---|---|
| `NAME|ID` (required) | string |  | The device: a unique part of its name, or its id |
| `--since` | integer | `24h` | How far back: e.g. 90m, 24h (the map's), 7d, 1w2d |
| `--data-dir` | path |  | Keep history.db in DIR (default ~/.local/share/icloud-findmy) |

- data: `{device: {id, name}, since, points: [{time, timestamp, lat, lon, accuracy_m, battery_percent}]}`
- errors: `ambiguous`, `error`, `find_my_auth_required`, `find_my_unavailable`, `io`, `not_found`, `usage`

#### `icloud findmy prune`

Delete positions older than 30 days

effect: write; works without the sign-in; --dry-run: echo.

| Argument | Type | Default | Description |
|---|---|---|---|
| `--dry-run` | boolean |  | Say how many would go, and delete none |
| `--data-dir` | path |  | Keep history.db in DIR (default ~/.local/share/icloud-findmy) |

- data: `{deleted, remaining, retention_days}`
- errors: `error`, `find_my_auth_required`, `find_my_unavailable`, `io`, `usage`

### icloud open

#### `icloud open`

Open any item by one argument: the app's name, a colon, and the id as a command printed it

effect: read; works without the sign-in.

| Argument | Type | Default | Description |
|---|---|---|---|
| `APP:ID` (required) | string |  | <app>:<id>, as the `id` of a line of GHOST_SOURCES |

- data: `what `icloud <app> open <id>` prints: {id, url?, path?, opened: true}`
- errors: `error`, `not_found`, `usage`

### icloud skill

#### `icloud skill show`

Print the skill (SKILL.md, Markdown) as it is, in every output mode

effect: read; works without the sign-in.

- data: `the skill's Markdown itself, in every output mode (no envelope)`
- errors: `usage`

#### `icloud skill install`

Copy the skill to ~/.agents/skills/icloud/ and link it into ~/.claude/skills/ when Claude Code is here

effect: write; works without the sign-in; --dry-run: native.

| Argument | Type | Default | Description |
|---|---|---|---|
| `--dry-run` | boolean |  | Say where it would go, and write nothing |

- data: `{paths, notices}; --ids-only the paths; --dry-run: {dry_run: true, paths, notices}`
- errors: `error`, `io`, `skill_unmanaged`, `usage`

#### `icloud skill remove`

Remove what `icloud skill install` made, then print {paths, notices}

effect: write; works without the sign-in; --dry-run: native.

| Argument | Type | Default | Description |
|---|---|---|---|
| `--dry-run` | boolean |  | Say what would be removed, and remove nothing |

- data: `{paths, notices}; --ids-only the paths; --dry-run: {dry_run: true, paths, notices}`
- errors: `error`, `io`, `skill_unmanaged`, `usage`

### icloud leave

#### `icloud leave`

Leave iCloud for Omacloud: Notes, Reminders, iCloud Drive and Photos at once, or those named

effect: write; works without the sign-in; --dry-run: native.

| Argument | Type | Default | Description |
|---|---|---|---|
| `APPS` | notes \| reminders \| drive \| photos, repeatable |  | The apps to leave iCloud for [default: every one used here] |
| `--yes` | boolean |  | Leave without asking: only when the person asked to leave iCloud for these |
| `--dry-run` | boolean |  | Say what each app's state is (ready, left, not_used, not_installed, or omacloud with its code and hint) and change nothing: {apps: [{app, name, folder, state, code?, message?, hint?}]} |

- data: `{left: [{app, result}], skipped: [{app, why}], failed: {app, code, message} or null}; --dry-run: {apps: [{app, name, folder, state: ready|left|not_used|not_installed|omacloud, code?, message?, hint?}]}`
- errors: `cancelled`, `error`, `not_found`, `omacloud_<code>`, `omacloud_folder_off`, `omacloud_missing`, `omacloud_not_set_up`, `usage`

### icloud schema

#### `icloud schema`

Every command as JSON: its options, effect, output shape and error codes

effect: read; works without the sign-in.

| Argument | Type | Default | Description |
|---|---|---|---|
| `PATH` | string |  | A command's path, its words joined by dots (`mail.draft.add`), or the start of one (`mail`) |
| `--markdown` | boolean |  | The same for a person, as Markdown |

- data: `{program, version, global_options: [argument], conventions, commands: [command]}; with PATH one command, or [command] of those below it: command = {path, command, description, effect: read|write|delete|send, needs_sign_in, arguments: [{name, kind: positional|flag|option, type, required, multiple, description, flag?, short?, value_name?, default?, values?, inherited?}], output: {data, meta?}, errors: [code], dry_run?: native|echo, hidden?}`
- errors: `not_found`, `usage`
<!-- icloud schema --markdown: end -->
