# iCloud Drive

`~/iCloud Drive` kept in sync with iCloud Drive, both ways, over the shared
[icloud-session](../session/README.md) sign-in. There is no window and no
file command: it is a folder, so the file manager, a terminal, an editor or
an agent reads and writes it like any other. `icloud drive` (the icloud package's command) reports on
the sync and turns it on and off, and names the files: what is in a folder,
which of it is on this computer and which is still only in iCloud. This package is the background sync's
service, which `icloud drive start` turns on.

```sh
icloud drive start      # turn the sync on, now and at every login
icloud drive status     # on or off, the last sync, problems, what is not synced
icloud drive sync       # sync once now (--dry-run says what it would do)
icloud drive stop       # turn it off; the folder and its files stay
icloud drive leave      # hand the folder to Omacloud for good (below)
icloud drive list [FOLDER] [--recursive] [--limit N]
icloud drive search WORDS [--in FOLDER] [--limit N]
icloud drive show Docs/Plan.pdf   # size, kind, modified, downloaded or in iCloud only, where it is here
icloud drive open Docs/Plan.pdf   # in your program for it, that one file downloaded first if it is not here
```

`list`, `search` and `show` read the folder and the last listing of iCloud the sync
kept: no network, and nothing is changed. A file is named by its path below
the folder, which is what `show` and `open` take. What is in iCloud and not
here (not downloaded yet, or left out by the sync, as a package is) is
listed with `downloaded` false. A listing holds only the page it gives and
those before it, and looks at no more than a million entries (here and in
iCloud together): past that it stops with `too_many_items`; list a folder
within it.

The first sync downloads your whole Drive and uploads whatever the folder
already holds; files that are the same on both sides are left as they are.
After that it syncs every half minute while you are signed in.

## What happens when

- When a file changes on one side, the other side gets it. A file edited
  here replaces the one in iCloud in place, so its history and sharing stay.
- When it changes on both sides, both are kept. Yours is renamed
  `name (conflicted copy <computer> <date>).ext` and uploaded; iCloud's
  version takes the name. Two versions with the same content are one file,
  whatever their dates.
- A file removed in iCloud goes to the desktop's trash here.
- A file removed here goes to Recently Deleted in iCloud, where
  it stays for 30 days. Nothing is ever deleted for good.
- When one side removes a file the other side edited, the edit wins and the
  file comes back.
- A rename or a move is replayed on the other side without sending the file
  again. One that iCloud or the folder refuses (a name iCloud does not take,
  say) is left as it is on both sides and listed by `icloud drive status`
  with the reason; everything else goes on syncing, and each sync tries the
  move again. A move that fails because there is no network or no sign-in
  stops the sync, which starts over later.
- Many removals at once (more than 20 and more than a quarter of what
  is in sync, or a folder emptied of everything) stop the sync and are
  reported in `icloud drive status`. Look with
  `icloud drive sync --dry-run`, then allow them once with
  `icloud drive sync --yes`.
- If the folder itself is missing (an unmounted disk, say), nothing is
  synced, so its absence is never read as everything having been deleted.

## Leaving iCloud for Omacloud

Optional: nothing offers it, no window has a button for it, and at a terminal it asks you to type `leave`. Elsewhere it needs `--yes`, which an agent passes only when you asked to leave iCloud for this app.

`icloud drive leave` hands the folder to [Omacloud](https://omacloud.computer),
for good on this computer, so the files are kept once:

1. Omacloud must be installed (from <https://omacloud.computer>),
   set up (`omacloud init`) and syncing the folder:
   `omacloud folders add ~/iCloud\ Drive`. Until `leave` finishes, Omacloud
   leaves the folder alone, since each sync of this app puts an empty
   `.nosync` file in it (hidden, so iCloud never gets it). Or name a new or
   empty folder inside one Omacloud already syncs with `--to`
   (`icloud drive leave --to ~/Documents/iCloud\ Drive`): the folder moves
   there, on the same disk.
2. A last sync, so everything made here reaches iCloud. If it leaves
   anything for later, nothing is left.
3. The background sync turns off, the sync state is kept aside in
   `~/.local/share/icloud-drive`, the `.nosync` file goes, and Omacloud
   syncs.

iCloud keeps its copy as it was. From then on `sync` and `start` refuse
(`left_icloud`), and `status` says where the files are. Run `leave` on each
of your computers: Omacloud merges their copies and deletes nothing.

## What is not synced

`icloud drive status` lists these as it meets them.

- App folders (Pages, Numbers, Shortcuts and the like at the top of Drive).
- Packages: Pages, Numbers and Keynote documents and other bundles, which
  are folders that iCloud presents as one file.
- Hidden names (starting with a dot), links, and names iCloud does not take
  (containing `:` or a line break). A folder removed in iCloud goes to the
  trash here whole, with any hidden files in it.
- Two names in one folder here that differ only by case: neither is synced.
  (iCloud takes such names as one: a folder or file made here and one made
  in iCloud under names that differ only by case are one item, named as in
  iCloud, or both kept if they differ.)
- Folders shared with you by other people.
- A folder iCloud lists only in part (a very large one, it may be) two
  syncs running: everything else syncs, and nothing in it is added,
  changed or removed on either side until iCloud lists it whole again.

A folder removed here stays in iCloud (and comes back here) while it holds
something in iCloud that is not synced, such as a hidden file: only what was
synced in it goes to Recently Deleted.

Requirements are the suite's: an Apple ID with Advanced Data Protection off
and Access iCloud Data on the Web on.

## How it works

Each run asks iCloud's change feed (CloudKit, container
`com.apple.clouddocs`) what changed since the last run. The feed names the
changed files and folders, not what changed, so the folders it names are
listed again through the Drive web API and everything else comes from the
last listing. Every six hours, and whenever the feed starts over,
everything is listed. Folders are listed one at a time, so the feed is
asked again after: while it names something new, they are listed again
(three passes at most), and a file another device moves meanwhile is not
read as removed. A listing that is incomplete or reports a folder as
gone stops the run before anything is removed.

The folder is scanned, and the plan is made by a pure function
(`src/plan.rs`) from three views: what was in step after the last sync
(SQLite in `~/.local/state/icloud-drive/`), iCloud now, and the folder now.
Moves are found by item id in iCloud and by inode here. Each operation
records its result as it finishes, so a run that stops half way is picked
up by the next from wherever both sides stand. A move made here that also
renames takes two requests to iCloud (the folder and the name); the
state notes where it is heading before the first, so a run that stops
between them is finished by the next, not read as a move made in iCloud.

An upload is first written as a form in `~/.cache/icloud-drive/`, so a large
file needs that much free space again while it goes up.

A replaced file is sent with the etag it had when listed; iCloud refuses the
replace if the file changed there meanwhile, and the next run keeps both.

Code: `src/remote.rs` (the web API, and what was measured about it),
`src/local.rs` (the folder, the trash), `src/state.rs`, `src/plan.rs` (the
rules, each with a test), `src/engine.rs`, `src/cli.rs`. `tests/sync.rs`
runs the engine end to end against an in-memory iCloud Drive that behaves
as the real one was measured to. `cargo run -p icloud-drive --example
scratch` makes a scratch folder in the real Drive for trying a sync
against one folder (`--top <id> --dir <dir> --state-dir <dir>`). A state
folder serves one local folder and one folder of iCloud Drive: `--dir` or
`--top` with another's state is refused (`other_folder`, `other_top`), and `start`/`stop` take no `--dir`, since the
background sync keeps `~/iCloud Drive` only.
