# iCloud Drive (icloud-drive)

Two-way sync between `~/iCloud Drive` and iCloud Drive over the shared [icloud-session](../session/README.md) sign-in. No GUI window: read and write files directly in `~/iCloud Drive`. The `icloud-drive` package ships `icloud-drive.service` (off until `icloud drive start`); all commands live in the `icloud` package.

```sh
icloud drive start                    # enable and start background sync (every 30 s)
icloud drive status                   # on/off, last sync, problems, excluded items
icloud drive sync [--dry-run] [--yes] # one-shot sync
icloud drive stop                     # stop service; local files stay intact
icloud drive leave [--to DIR] [--yes] # permanently hand folder to Omacloud
icloud drive list [FOLDER] [--recursive] [--limit N]
icloud drive search WORDS [--in FOLDER] [--limit N]
icloud drive show Docs/Plan.pdf       # metadata + downloaded state (no network)
icloud drive open Docs/Plan.pdf       # open in default app (downloads that single file first if cloud-only)
```

`list`, `search`, and `show` read the local folder plus the last cloud listing offline (capped at 1M entries -> `too_many_items`). First sync downloads all of iCloud Drive and uploads existing local files without duplicating identical content.

## Sync rules

- **Edits & conflicts:** local edits replace iCloud files in place (preserving history/sharing) using the listed etag; concurrent changes on both sides keep iCloud's copy at the original path and rename yours to `name (conflicted copy <host> <date>).ext`. Identical bytes deduplicate regardless of mtime.
- **Deletes:** cloud deletes go to desktop Trash; local deletes go to iCloud Recently Deleted (30 days). Edit beats delete on opposite sides.
- **Moves/renames:** matched by item ID (cloud) and inode (local) to avoid re-upload. Refused moves (e.g. illegal cloud name) stay untouched on both sides and report in `status`; network/auth failures abort the pass cleanly.
- **Safety guards:** deleting >20 items AND >25% of synced items (or emptying a folder completely) stops sync with `too_many_deletions`; inspect with `sync --dry-run` and approve once with `sync --yes`. Missing `~/iCloud Drive` root (e.g. unmounted disk) aborts with `folder_missing` rather than deleting anything.

## Leaving iCloud for Omacloud

Optional, terminal-only (`--yes` off TTY, only when explicitly requested). `icloud drive leave` checks that [Omacloud](https://omacloud.computer) is installed, initialized (`omacloud init`), and tracking `~/iCloud Drive` (or `--to DIR`, an empty dir on the same filesystem inside an Omacloud folder), runs a final sync (aborting if incomplete), disables `icloud-drive.service`, archives sync state to `~/.local/share/icloud-drive`, deletes `.nosync` (kept while iCloud manages the folder so Omacloud ignores it), and triggers `omacloud sync`. iCloud keeps its copy; local `sync`/`start` thereafter return `left_icloud`.

## Limits

Items excluded from sync (reported in `icloud drive status`):
- App containers at top level (Pages, Numbers, Shortcuts, etc.).
- Packages/bundles (Pages/Numbers/Keynote docs presented by iCloud as single files).
- Dotfiles, symlinks, and names containing `:` or newlines (note: deleting a folder in iCloud trashes the local folder including hidden files inside it).
- Case-colliding sibling names on Linux (neither is synced).
- Folders shared with you by others, and creating shares.
- Folders iCloud returns only partially two syncs in a row (frozen on both sides until complete).
- Deleting a local folder containing unsynced cloud items (e.g. hidden files) leaves the folder in iCloud and deletes only tracked children.
- Uploads stage a multipart form in `~/.cache/icloud-drive/` (requires matching temporary free disk space).
- Requires Advanced Data Protection off and Access iCloud Data on the Web on.

## Internals and development

Each pass polls CloudKit's `com.apple.clouddocs` change feed for changed IDs, re-lists only affected folders via the Drive web API (full listing every 6 hours or on token reset; up to 3 re-checks to catch mid-listing moves), and feeds three snapshots (last synced SQLite state in `~/.local/state/icloud-drive/`, cloud, local) into the pure planner `src/plan.rs`. Every operation checkpoints to SQLite as it finishes; move+rename records intent before issuing the two remote calls so crashes resume cleanly.

Key files: `src/remote.rs` (measured Drive API notes at top), `src/plan.rs`, `src/engine.rs`, `src/state.rs`, `src/local.rs`, `src/shown.rs`, `src/cli.rs`. Tests live in `tests/suite/` (`sync.rs`, `crash.rs`, `model.rs`) against an in-memory Drive model. Use `cargo run -p icloud-drive --example scratch` to create an isolated remote test folder (`--top <id> --dir <dir> --state-dir <dir>`).
