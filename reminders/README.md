# Reminders (icloud-reminders)

Your iCloud Reminders on Omarchy: the lists you keep on your iPhone, a
check box to complete each reminder, a line to add one, and a desktop
notification when one falls due, whether the window is open or not.

The iCloud sign-in comes from the
[`icloud`](../session/README.md) package, which every iCloud app
on the machine shares: after the first sign-in from any of them,
Reminders opens with no prompt.

## Requirements

- An Apple ID with **Advanced Data Protection turned off** (off by
  default) and **Access iCloud Data on the Web turned on**, the same as
  the other apps. On iPhone/iPad: Settings → your name → iCloud.
- Reminders upgraded to the iOS 13 format (every account made or used
  since 2019 is): those live in CloudKit, which this app reads; the old
  CalDAV reminders are not shown.

## Install

On Omarchy (or any Arch Linux), the installer trusts the package-signing
key, adds the signed `[icloud-for-omarchy]` repository, and installs the
app:

```bash
sudo bash -c 'f=$(mktemp) && trap "rm -f $f" EXIT &&
  curl -fsSLo "$f" https://github.com/ferdousbhai/icloud-for-omarchy/releases/download/v0.18.0/install.sh &&
  echo "60544d906478b2b1884f80a234bad2833bbac8a69d9172abe50b7a8addb1aa61  $f" | sha256sum -c && bash "$f" icloud-reminders'
```

Root downloads the installer to a file of its own, checks it is the file this
page was written for (its SHA-256), and runs that same file, so nothing
unchecked runs as root, and nothing can change it in between. The installer
is [`install.sh`](../install.sh), told to install
just this app. Updates arrive
with `omarchy update`. It also starts the notification timer (below) at
once; otherwise it starts at your next login.

## Using it

- The sidebar lists **Upcoming** (every open reminder, soonest due first)
  and each of your lists with how many reminders are open in it.
- Tick a reminder's box to complete it; the check button in the header
  shows completed ones too, so you can untick them.
- Type a title in **New reminder** (Ctrl+N), and optionally a due time in
  the box beside it (`tomorrow 9:00`, `2026-10-12`, `17:30`, `+2h`), then
  Enter. It goes to the list on screen (under Upcoming, choose a list
  first, unless you have only one: iCloud records no default list).
- Click a reminder to change its title, notes or due date, or delete it.
  A deleted reminder goes to **Recently Deleted** on your Apple devices.
- The window syncs on opening, every minute while it is on screen, and on
  **Ctrl+R**. Overdue reminders show their date in red.
- When nobody is signed in to iCloud, a banner offers **Sign In**.
- The window is in Omarchy's language and follows a switch at once (only
  English is translated so far); due dates read as the language writes
  them (**Today, 09:00**). Titles, notes and list names are yours, never
  translated, and the due box still reads `today`, `tomorrow` and
  `2026-10-12` as written above.

Changes go straight to iCloud: without a network a change fails and says
so, and nothing is queued.

### Keyboard shortcuts

| Key | Does |
|---|---|
| `Ctrl+N` | Go to **New reminder** |
| `Enter` | Add the reminder typed there; on a reminder, edit it |
| `Space` | On a reminder's box: complete or reopen it |
| `Escape` | In a narrow window: back to the lists |
| `Ctrl+R` / `F5` | Sync with iCloud |
| `Alt+S` / `Alt+D` / `Escape` | In a reminder's dialog: save, delete, close without saving |
| `Ctrl+W` | Close the window |
| `Ctrl+Q` | Quit (every window) |
| `?` / `F1` | Show every shortcut (`?` only outside a text field) |

### Notifications

A systemd user timer, `icloud-reminders-background.timer`, runs
`icloud reminders background --styled` every minute. That syncs when the last
attempt is over 4 minutes old (skipped when signed out, offline or the keyring is
locked; the journal says why), then shows a notification for each open reminder that
has just fallen due:

- through Omarchy's own `omarchy-notification-send` (its look, a
  reminder glyph, click to open the app); without Omarchy the journal
  says it is missing and nothing is shown;
- once per due time: moving a reminder's due time makes it notify again;
- a timed reminder at its time; an all-day one at 09:00;
- up to 12 hours late, for a machine that slept through the time;
- not for reminders created or moved into the past, nor, on the very
  first run, for what was already overdue.

Alerts set on an Apple device (extra alarms, location alerts) are not
read: notifications follow the due date. Changing the due date here does
not move those alerts; the edit dialog says so when a reminder has some.

```bash
systemctl --user status icloud-reminders-background.timer
journalctl --user -u icloud-reminders-background     # what each run did
systemctl --user mask --now icloud-reminders-background.timer      # no notifications (unmask undoes it)
```

### Reminders as files

Your lists are also Markdown checklists in `~/Documents/Reminders`, one
file per list, for anything that only carries files: Syncthing to a phone,
an editor, an agent. Nothing turns this on: the background timer writes the folder
after its first sync and keeps it and iCloud in step from then on. iCloud
stays where the reminders are kept; the folder is a working copy.

```markdown
# Work

- [ ] Send the quote #client 🚩 ⏫ 🔁 every week 📅 2026-11-18 09:00
    Notes are the indented lines under a reminder.
    - [ ] A subtask
- [x] Submit the sitemap ✅ 2026-11-14

## Later

- [ ] Redo the pricing page
```

The marks after a title are the ones Obsidian's Tasks plugin uses, so the
folder reads well as an Obsidian vault.

A changed file is sent within a minute, and what changed in iCloud is
written at the next sync. `icloud reminders sync` does both at once and
says what it did, and any file it refused or could not read.

- Tick a box to complete a reminder; untick to reopen it.
- A new line adds one. A bare line of text is enough; the checkbox is
  written for you. An indented checkbox under a line is its
  subtask.
- After the title: `#tags`, `🚩` for flagged, and a priority (`⏫` high,
  `🔼` medium, `🔽` low). Add, change or remove them to change the reminder.
- `🔁 every week` says how a reminder repeats and `✅ 2026-11-14` when it
  was completed. Both are shown only; set a repeat in the app or on an
  Apple device.
- A list's sections are `## Headings`. They are shown only: a line stays
  in the section it has in iCloud, and a new line is in none.
- A removed line deletes the reminder, to Recently Deleted on Apple devices.
  So does a line whose box you change to `[-]` (`- [-] Milk`, the mark
  Obsidian reads as cancelled): the sure way to delete, which works for any
  number of lines and in a list someone shared with you. Leave the title
  as it is: a marked line deletes only the one reminder whose title it has
  exactly, when no other line or reminder in the file has that title too.
  Otherwise nothing is deleted, the line is written back, and a warning
  says so.
- The text after 📅 is the due date: `2026-10-10`, `2026-10-10 17:30`,
  `today` or `tomorrow` with an optional time (`📅 tomorrow 9:00`), `17:30`,
  or `+30m`/`+2h`/`+3d`; it is rewritten as a date and time.
- Open reminders come in the list's order, then those completed in the
  last 7 days. A reorder made in the file is not kept.
- The files are the lists, and a file's name is its list's name (the
  `# Work` heading is only for reading). A new file makes a list of its
  name, in Apple's default colour, once it has not changed for 10 seconds,
  and its lines are its reminders. Renaming a file renames its list and
  keeps its reminders. Removing a file deletes the list and its reminders
  (to Recently Deleted), and a notification says so.
- Groups are not in the folder; change them and a list's sections, and
  share lists, in the app or on an Apple device. A list someone else shares with
  you shows in the window, marked as shared, and has a file headed
  `(shared with you)`: its ticks, new lines and edits are sent, but a
  removed line deletes nothing of theirs (it is written back: mark the
  line `- [-]` to delete it), and the
  file removed or renamed leaves their list as it is.
- A line has no ID. A line whose title changed a little is the same
  reminder; one rewritten beyond recognition is one deleted and one added.
  A new line is a new reminder, even beside one of the same text just
  added on the phone; a run cut short while adding it does not add it twice.
  Alerts are never written, so they stay as they are.

What keeps a bad file from costing reminders: a file that no longer
lists more than three reminders that are also most of its list deletes
none of them; the lines are written back, with a notification (to delete
that many, use the app). A removed list file deletes its list only when
it is gone on two runs in a row at least 50 seconds apart (a file away
for a moment while an editor saves or Syncthing replaces it costs
nothing), when no other list file went with it (an emptied or replaced
folder deletes nothing: remove one list file at a time), when another
list's file is still in the folder, and when the list is not shared with
other people; otherwise the file is written back, with a notification
saying why. A new file whose lines are most of a list whose file is gone
is that file renamed, never a new list and a deleted one. A file found
already in the folder only ever adds. From one of Syncthing's conflict copies (`Work.sync-conflict-….md`)
only ticks and unknown lines are taken, after which the copy is removed.
The file of a list deleted in iCloud is removed too, with its conflict
copies (the journal names each), unless it holds changes that were never
sent or cannot be removed: then it stays as it is with its copies (a copy
that cannot be removed stays too), no longer kept in step, and a new list
of that name gets a file of its own (`Work 2.md`). A file that
Syncthing brings back after this computer moved or removed it (the phone
had changed it meanwhile) is never left unread: under a renamed list's old
name it is read like a conflict copy and removed; a deleted list's (under
any name it had), or a conflict copy of it, stays in the folder like one
with changes never sent. The journal names each.

With Syncthing, share the folder with the phone and one computer only:
two computers that both sync it with iCloud would each answer the other's
writes. Each computer gets its reminders from iCloud.

### Leaving iCloud for Omacloud

Optional: nothing offers it, no window has a button for it, and at a terminal it asks you to type `leave`. Elsewhere it needs `--yes`, which an agent passes only when you asked to leave iCloud for this app.

`icloud reminders leave` makes the folder the reminders, for good, on
this computer: [Omacloud](https://omacloud.computer) carries the files
to your other computers and nothing here talks to iCloud again. iCloud
keeps its copy as it was. It needs Omacloud installed, set up and syncing
`~/Documents`, and says what to do for whichever step is missing:

```console
$ omacloud init                                                # if needed
$ omacloud folders add ~/Documents                             # if needed
$ icloud reminders leave
```

It syncs with iCloud a last time, so the files hold every reminder, and
asks first, naming what a file cannot hold and so stays behind in iCloud:
reminders completed over a week ago, alerts, priorities, flags, list
colours, groups, sections, repeats and sharing. Afterwards edit the files;
the timer still notifies when a reminder falls due (a `📅 tomorrow` is
written as the date it means), and the window only shows where the files
are. Run it on each computer you use. While iCloud keeps the folder it
holds an empty `.nosync` file, which keeps Omacloud from syncing the same
files too.

### What is kept on this computer

`~/.local/share/icloud-reminders/`: `cache.json` (the lists and
reminders as last synced, and CloudKit's sync token; only a cache, since
iCloud holds the reminders), `notified.json` (what has notified), and
`replica` (this computer's ID in the merge tokens Apple keeps per field),
and `folder.json` (the folder's files as last written); after leaving,
`left-icloud.json` and `files-waiting.json` (the reminders waiting to
fall due).
Delete the directory to start over; the next sync fetches everything.

## Command line

`icloud reminders <verb>` (the icloud package's command) runs without the window. It links
no GTK, so the timer can run it every minute; `icloud reminders open` opens the app, running the window's binary
`/usr/lib/icloud-reminders/icloud-reminders-app` (beside the command in a
cargo build). `add`, `edit` and `delete` change one reminder in iCloud at once, `lists` the lists, and the files
above the rest; `list`, `search` and `show` print the ones this computer holds (as last synced: no
network, nothing changed), each with the id `open` takes to show it in the
window.

```console
$ icloud reminders open                       # the window (the desktop entry runs this)
$ icloud reminders list [--list NAME] [--done | --include-done] [--flagged]
                        [--due-before WHEN] [--due-after WHEN] [--limit N]
$ icloud reminders search WORDS               # the same options
$ icloud reminders show ID                    # one reminder in full: notes, tags, subtasks
$ icloud reminders open ID                    # the window at that reminder
$ icloud reminders add TITLE --list NAME [--due WHEN] [--notes T] [--priority P] [--flagged] [--tag T]
$ icloud reminders edit ID --done             # complete that one reminder in iCloud now (--undone reopens it)
$ icloud reminders edit ID --title T --due WHEN
$ icloud reminders delete ID --yes            # to Recently Deleted
$ icloud reminders lists list | add NAME | edit LIST --name NEW | delete LIST --yes
$ icloud reminders sync [--full]              # sync now and apply the files' edits
$ icloud reminders watch                      # stays running: a JSON line as each reminder falls due (to the second), for a program; syncs when iCloud pushes a change
$ icloud reminders leave [--yes]              # leave iCloud: the folder goes to Omacloud
```

Every command, the files' format, the output modes
(text on a terminal, JSON when piped), the exit and error codes and the
JSON shapes are in the [command-line reference](https://github.com/ferdousbhai/icloud-for-omarchy/blob/main/docs/CLI.md).

## Building from source

Needs `rust`, `cargo` and `gtk4`. From the repository root:

```bash
bin/build icloud-reminders
target/release/icloud reminders open     # the app (target/release/icloud-reminders-app)
```

### Running without an Apple account

`examples/fake_reminders.rs` is an in-memory fake of the CloudKit
Reminders zone (sync tokens, paging, partial updates, change tags and
`CONFLICT`), seeded with two lists and reminders due around now.
`icloud-session`'s mock mode points every service at it:

```bash
cargo run -p icloud-reminders --example fake_reminders &     # 127.0.0.1:8765
ICLOUD_SESSION_MOCK=1 XDG_DATA_HOME=/tmp/reminders-dev cargo run -p icloud-reminders --bin icloud-reminders-app
ICLOUD_SESSION_MOCK=1 HOME=/tmp/reminders-dev cargo run -p icloud -- reminders sync --data-dir /tmp/reminders-dev/icloud-reminders   # writes /tmp/reminders-dev/Documents/Reminders
curl -s http://127.0.0.1:8765/fake/requests                    # what was sent
```

### Tests

```bash
cargo test -p icloud-reminders -p icloud --test reminders   # the library, then `icloud reminders` against the fake
cargo build -p icloud-reminders --bins --examples --features icloud-reminders/qa && bin/qa reminders
```

`bin/qa reminders` drives the window headless through `dev/qa/*.jsonl`:
`reminders.jsonl` the lists, adding, editing and completing;
`language.jsonl` the shortcut overlay and a language switch (Danish and
Arabic made up by omui's QA `language` command, then English again); `close.jsonl`
the window closed while a write is on its way (the fake answers a `Slow …`
reminder late), which `close.after` checks reached the cache before the
app ended by itself.

`cli/tests/reminders.rs` runs the built command line against the fake: `sync`, the
folder's files, and notifications (a stand-in `omarchy-notification-send`
records them). `cli/tests/reminders_folder_model.rs` runs seeded random edits to the
folder's files and to iCloud, list files made, renamed, removed (one, two
at once, the whole folder, a shared list's) or away for a moment,
Syncthing conflict copies, runs killed
mid-write or at one of the folder's crash points
(`ICLOUD_REMINDERS_CRASH_AT=<point>[:<n>]`, debug builds only) and two runs
at once against the fake, and checks that no reminder is lost or made
twice and each file reads as iCloud has it, the same whichever way the new
reminders' IDs sort (each case runs with them rising, then falling:
`ICLOUD_REMINDERS_UUID_ORDER`, debug builds only) (`ICLOUD_REMINDERS_MODEL_SEED`,
`_CASES` and `_STEPS` choose the cases). The library has no GTK dependency (the window's code is in
`src/bin/app/`), so `cargo test --no-default-features` runs on a machine
without the GTK stack.

## How it works

Since iOS 13, Reminders live in CloudKit: the private database of the
`com.apple.reminders` container, zone `Reminders`, reached through the
`ckdatabasews` web service as icloud.com's Reminders does. There is no
public description of it; the request shapes and record fields follow
[timlaing/pyicloud](https://github.com/timlaing/pyicloud)'s Reminders
service (`services/reminders/`), whose synthetic fixtures are in
`tests/fixtures/pyicloud/`, and the due-date semantics follow
[Psavvas/iCloud-Reminders-for-Windows](https://github.com/Psavvas/iCloud-Reminders-for-Windows)'
protocol notes.

- **Records.** `List` (`Name`, `Color`, `ReminderIDs` for its order) and
  `Reminder` (`TitleDocument`, `NotesDocument`, `List`, `Completed`,
  `CompletionDate`, `DueDate`, `AllDay`, `TimeZone`, `Priority`,
  `Flagged`, `Deleted`, `LastModifiedDate`, `ResolutionTokenMap`, ...).
  Titles and notes are Apple's mergeable "topotext" strings, a protobuf
  in a protobuf, zlib-compressed (`src/topotext.rs`).
- **Sync** (`src/service.rs`): every `List` through `changes/zone`, then
  the `Reminder` records changed since the stored sync token (all of them
  without one, or when CloudKit refuses it). A record that does not read
  (a title that does not decode, an unknown time zone) is skipped, named
  on stderr, as `warning` in the data and in a toast in the window, and
  kept as last synced: never taken as deleted. The sync token then stays
  where it was, so each sync fetches it again until it reads.
- **Lists shared with you** (`src/cloudkit.rs`, `src/service.rs`): after
  the account's own zone, `changes/database` in the shared database lists
  the zones others share with it, and each is read the same way, its
  `zoneID` naming the owner, with a sync token of its own. A zone no longer
  listed (or `ZONE_NOT_FOUND`) takes its lists and reminders with it; when
  the shared database cannot be read, or reading it takes more than a
  sync's budget for it (1,000 requests, 100,000 records, two minutes), they
  keep their cached copy and the sync says so, while the account's own
  still sync. Its reminders are
  ticked, added, edited and deleted in the window as any other, by a
  `records/modify` to the shared database with the owner's `zoneID`. It
  has a file too, headed `(shared with you)`, which ticks, adds and edits
  but deletes only a line marked `- [-]`: a removed line, or the file
  removed or renamed, is written back (see `src/folder.rs`). A list shared view-only refuses that
  (`ACCESS_DENIED`), and the list itself is its owner's to rename or
  delete: both are `read_only`. The shape is notes-sync's for shared notes
  folders; a Reminders account with a list shared with it has not been
  tried.
- **Writes**: `records/modify` with the record's change tag. An update
  writes only the fields it changes, and raises those fields' counters in
  `ResolutionTokenMap` (Apple's per-field merge tokens) with this
  computer's replica ID; a delete is an update to `Deleted = 1`. If the
  reminder changed on another device meanwhile (`CONFLICT`), it is
  fetched again and the change written once more over it.
- **Due dates** (`src/due.rs`): with a `TimeZone`, `DueDate` is the
  moment the reminder is due, in UTC (09:00 in New York in December is
  `T14:00:00Z`), as records made on an iPhone show. Without one the time
  floats: the wall clock stored as if it were UTC (09:00 is `T09:00:00Z`),
  as is an all-day date's midnight. New timed reminders are anchored to
  this computer's zone.

- **Lists** (`src/model.rs`): made, renamed and deleted from the folder's
  files with the writes
  [YashwanthKamireddi/Skykeep](https://github.com/YashwanthKamireddi/Skykeep)
  makes against a real account: a create with `Name` (marked
  `isEncrypted`, which CloudKit requires), `Deleted`, `IsGroup`, `Color`,
  `IsLinkedToAccount` and `SortingStyle`, as icloud.com makes a list; an
  update of `Name`; and for a deletion each reminder's `Deleted = 1`, then
  the list's. Psavvas/iCloud-Reminders-for-Windows holds back from list
  writes until it has seen them reach Apple devices; this app has not
  checked that on a device either. Making, renaming and deleting a list
  were tried once, in November 2026, on a real account with a throwaway
  list and confirmed in iCloud, not on a device; whether a deleted list
  reaches Recently Deleted has not been checked.

Not done yet: the window shows subtasks flat and no tags; attachments and
alarms are not read; a repeat is read as every N days, weeks, months or
years and no more; sections are read as the reminders-bridge project
measured them (two JSON assets on the list's record) and never written.
Tags are written as pyicloud writes them (a `Hashtag` record per tag,
named in the reminder's `HashtagIDs`), which this app has not checked on
an Apple device.

## Releasing

Released with the other packages from the repository root; see the root
[README](../README.md#releasing). Releases are tagged `v<version>`: one
suite version for every package.
