# Notes (icloud-notes)

GTK4 Apple Notes app (`icloud-notes`), two-way Markdown vault at `~/Documents/Notes` (`XDG_DOCUMENTS_DIR`), 1-minute background sync timer, and headless CLI (`icloud notes`, in `icloud`). Powered by the bundled Rust sync engine `/usr/lib/icloud-notes/icloud-notes-sync` ([notes-sync/](../notes-sync/README.md), originally derived from [icloud-md](https://github.com/coddingtonbear/icloud-md)) over the shared `icloud auth` session.

## Requirements and install

Needs an Apple ID with Advanced Data Protection off and Access iCloud Data on the Web on.

```bash
sudo bash -c 'f=$(mktemp) && trap "rm -f $f" EXIT &&
  curl -fsSLo "$f" https://github.com/ferdousbhai/icloud-for-omarchy/releases/download/v0.21.8/install.sh &&
  echo "3ca1abaccae2d40b4e52db4f8306a253536d72a80638539ceea552577e275dcb  $f" | sha256sum -c && bash "$f" icloud-notes'
```

Uninstalling (`omarchy pkg drop icloud-notes`) removes the window, sync engine, and timer. From source: `bin/build icloud-notes && target/release/icloud notes open` (set `ICLOUD_NOTES_SYNC_BIN` to override engine lookup).

Upgrading from legacy `~/Documents/icloud-notes`: the first start renames it in place to `~/Documents/Notes` unless a non-empty user folder already exists there (if both are vaults, neither is touched and a warning logs).

## First run and window

- First launch prompts **Clone my notes** (`icloud notes clone`). Interrupted clones keep downloaded notes and resume on next sync. If the vault disappears while signed in, Notes re-clones automatically.
- **Layout:** three panes wide; below ~1060 px collapses into a unified folder/note tree; below ~520 px toggles between tree and editor. Search filters all notes (plus Recall semantic matches if installed).
- **Editing:** Typora-style live Markdown rendering (files stay plain Markdown); first line is the title (editing it renames the note). Autosaves on pause, switch, or close. Closing with blocked unsaved edits prompts before discarding.
- **History:** read-only viewer with diffs (keeps newest 20 snapshots + 1/day for 30 days). Discarding local edits is CLI-only (`icloud notes revert NOTE --yes`).

### Keyboard shortcuts

| Key | Does |
|---|---|
| `Ctrl+N` | New note |
| `Ctrl+F` | Search notes |
| `Ctrl+S` | Save now (prompts on guardrail warning) |
| `Ctrl+Z` / `Ctrl+Shift+Z` | Undo / redo |
| `Ctrl+B` / `Ctrl+I` / `Ctrl+K` | Bold / italic / link |
| `Ctrl+Enter` | Toggle checklist item |
| `Ctrl+V` | Paste (copied image/file becomes attachment) |
| `Ctrl++` / `Ctrl+-` / `Ctrl+0` | Zoom editor in / out / reset |
| `Up` / `Down` | Select folder or note |
| `Right` / `Enter` | Step into note list / editor (or unfold folder in tree) |
| `Left` / `Escape` | Step back out (or fold folder in tree) |
| `Home` / `End` / `PageUp` / `PageDown` | Jump in list |
| `Ctrl+W` / `Ctrl+Q` | Close window / Quit |
| `F1` / `Ctrl+?` | Shortcuts overlay |

## Syncing and conflicts

- Pulling is automatic, pushing is deliberate: a change goes to iCloud once it is **committed**, as it was when committed, and a pull merges into whatever is here.
- **What the window changes, it commits itself:** the open note once you leave it, switch to another window, close Notes, or stop typing for 5 minutes; everything else (new notes, moves, deletes, folders) at once. If Notes ends before it could, the timer commits it.
- **What anything else changes** (an editor, the shell, an agent) stays on this computer until `icloud notes commit`, or **Commit…** in the window's banner, which lists the changes and asks for the reason.
- **Text Apple Notes cannot hold** (a `---` rule, a heading below `###`, a code block or a table inside a list) stays here: the note is marked **push refused**, with the lines to change and what to write there above its text. `icloud notes check` lists every such line before a commit, offline and with the window open; `add` and `edit` list those of the text they wrote (`problems`), and `commit` exits 1 with them. Nothing is rewritten for you.
- The window syncs ~12 s after a commit is due and every 1 min while active (backing off up to 15 min on failure), every 15 min while not, plus on launch, focus, or opening a note.
- Non-overlapping concurrent edits merge line-by-line (even against unsaved editor text). Overlapping edits open a side-by-side conflict resolver (or **Edit as text**); garbled markers offer **Keep this computer's text** / **Use the last synced version** after backing up to `.icloud-notes/conflict-backups/`. Unsaved edits on an already-conflicted note save as `<title> (unsaved edits)`.
- **Mass-deletion guard:** deleting >3 tracked own notes that are >50% of the vault is not committed (`too_many_deletions`); recover the files, inspect with `icloud notes commit --dry-run`, or confirm the deletion via the banner / `icloud notes commit --yes`.

### The history

Every commit, and every change that came from iCloud, is a commit in a bare git repository inside the vault, `.icloud-notes/history.git`. It never leaves this computer, has no remote, and uses none of your git settings. Commits made here carry the reason given (or what changed) and the author `this computer`; pulled changes are by `iCloud` and dated by when the note was edited. It starts with the past versions Notes still had.

```sh
git -C ~/Documents/Notes/.icloud-notes/history.git log --stat          # what changed, when, where and why
git -C ~/Documents/Notes/.icloud-notes/history.git log -p -- Groceries.md
```

Read it with any git command; Notes rewrites nothing in it, and deleting it loses only the history (the next commit starts it again).

## Background sync

`icloud-notes-background.timer` (enabled by `icloud-notes`) runs `icloud notes background` every minute while the window is closed (skipped while the window holds the vault lock or before cloning):

- Syncs every 15 minutes for remote changes, or within ~1 minute of a commit.
- Checks local vault state offline first (no network/lock/sign-in when idle). Failed pushes wait for the next 15-min cycle or new commit; failures are recorded in `.icloud-notes/background.json`, surfaced in `icloud notes status`, the Notes window, and the Omarchy bar widget, and notify once via `omarchy-notification-send` on failure and recovery.
- Control: `systemctl --user mask --now icloud-notes-background.timer`, logs via `journalctl --user -u icloud-notes-background`. For source builds without the package, install `notes/data/icloud-notes-background.{service,timer}` into `~/.config/systemd/user/` with `ExecStart` pointed at `target/release/icloud notes background`.

## Command line and leaving iCloud

```sh
icloud notes open [Groceries.md]
icloud notes status | list [--folder F] [--flag conflict] [--limit N] | show "Groceries" | search milk
icloud notes add "Groceries" --body "bread" [--folder .] [--push]
icloud notes edit Groceries --append --body "- [ ] jam" [--push]
icloud notes attachment add Groceries receipt.png [--push]
icloud notes attachment delete Groceries receipt.png --yes [--push]
icloud notes resolve NOTE --keep local|remote|both   # or --choices local,both,...
icloud notes check [NOTE...]                   # what of the changes here Apple Notes cannot hold, line by line
icloud notes commit [NOTE...] -m "Why" [--dry-run] [--yes]   # then syncs; every change when no NOTE is named
icloud notes sync [--only pull|push] [--dry-run] | clone
icloud notes history NOTE | diff NOTE REF | revert NOTE --yes
```

`--push` commits that one change and syncs; without it the change waits for `commit`. Mutating CLI commands take the vault lock (`vault_busy` while the Notes window is open); reads, `check` and `commit` always work, and the open window then sends the commit. Full CLI contract: [docs/CLI.md](../docs/CLI.md).

**Leaving iCloud (`icloud notes leave`):** optional, CLI-only. Requires [Omacloud](https://omacloud.computer) installed, initialized, and syncing `~/Documents`. Runs a final sync, moves engine state to `~/.local/share/icloud-notes/left-icloud-state/`, removes `.nosync` (kept while iCloud manages the folder), and triggers `omacloud sync`. The window continues editing local files offline without iCloud.

## Your files

- Unfiled notes (Apple's default **Notes** folder, CLI folder `.`) live directly at the top of `~/Documents/Notes`; folders are subdirectories (pre-0.18 `~/Documents/Notes/Notes/` migrates up automatically on first sync).
- Keep the YAML `apple-note-id` frontmatter block intact (deleting it causes the next commit to create a duplicate note; extra local frontmatter keys stay local).
- Attachments live in `attachments/` beside their notes (`![img.png](attachments/img.png)` for PNG/JPEG/HEIC/TIFF/GIF/WebP; `[file.pdf](attachments/file.pdf)` otherwise). Add via toolbar, drag-drop, paste, or `attachment add` (<=100 MB). Deleting an attachment link removes it across all devices once committed (never autosaved; requires `Ctrl+S` confirmation or `--yes`).
- **Syncthing:** `.sync-conflict-*.md` copies are never uploaded (flagged `conflict-copy` in UI/CLI until you merge and delete them). Add to `.stignore`:

```text
.icloud-notes
.icloud-md*
.*.tmp
```

## Limits

- **Unsupported features:** pinning, locking, sharing, tags/mentions, Quick Notes, drawings/scans.
- **Attachments & tables:** cannot add/remove attachments or add tables on shared notes, move an attachment's position within a note, take a table out of a note, or reorder table rows/columns. A table cell holds plain text: `**bold**` typed in one shows its asterisks. Uploads from Linux omit Apple-generated previews and OCR.
- **Unusual formatting:** unsupported paragraph styles or inline tables stay intact in untouched paragraphs; only rare notes with out-of-bounds formatting or undecodable text open read-only. Files read CRLF and write LF.
- **Latency:** Apple sends no push notification to web clients; remote edits arrive every ~1 min (window active) or 15 min (background timer).
- **Recovery:** discard local edits on one note with `icloud notes revert "<note>" --yes` (close Notes first).

Credits: originally derived from [icloud-md](https://github.com/coddingtonbear/icloud-md) (MIT); see [NOTICE](../NOTICE).
