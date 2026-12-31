# Reminders (icloud-reminders)

GTK4 iCloud Reminders window (`icloud-reminders`), 1-minute sync and due-time notification timer, two-way Markdown checklists in `~/Documents/Reminders`, and headless CLI (`icloud reminders`, in `icloud`). Shares the `icloud auth` session.

## Requirements and install

Needs an Apple ID with Advanced Data Protection off, Access iCloud Data on the Web on, and iOS 13+ CloudKit Reminders (legacy CalDAV reminders are not supported).

```bash
sudo bash -c 'f=$(mktemp) && trap "rm -f $f" EXIT &&
  curl -fsSLo "$f" https://github.com/ferdousbhai/icloud-for-omarchy/releases/download/v0.23.1/install.sh &&
  echo "2240b11d90239bf7d1d59ccc5bef34621121b7e0dcfbee5adf3c4e93f16de217  $f" | sha256sum -c && bash "$f" icloud-reminders'
```

Installer starts `icloud-reminders-background.timer` immediately. See the root [README](../README.md#install) for installer details and uninstalling.

## The window

- Sidebar shows **Upcoming** (open reminders, soonest due first) and all lists with open counts. Overdue dates show in red.
- Inline **New reminder** (`Ctrl+N`) accepts title + due expression (`tomorrow 9:00`, `2026-10-12`, `17:30`, `+2h`). Click a reminder to edit title/notes/due or delete (to Recently Deleted).
- Syncs on launch, every 60 s on screen, and on `Ctrl+R`. Writes go straight to iCloud (no offline queue).

### Keyboard shortcuts

| Key | Does |
|---|---|
| `Ctrl+N` | Go to **New reminder** |
| `Enter` | Add the reminder typed there; on a reminder, edit it |
| `Space` | On a reminder's box: complete or reopen it |
| `Escape` | In a narrow window: back to the lists |
| `Ctrl+R` / `F5` | Sync with iCloud |
| `Alt+S` / `Alt+D` / `Escape` | In a reminder's dialog: save, delete, close without saving |
| `Ctrl+W` / `Ctrl+Q` | Close window / Quit |
| `?` / `F1` | Shortcuts overlay (`?` ignored while typing) |

## Notifications

`icloud-reminders-background.timer` runs `icloud reminders background --styled` every minute:
- Syncs if last attempt is >15 min old (or local files changed), then sends `omarchy-notification-send` once per due time (timed at exact minute, all-day at 09:00, up to 12 h late after sleep; skips items created in the past or already overdue on first run). Click opens Reminders.
- Follows due dates only (ignores extra Apple alarms/location alerts). Disable via `systemctl --user mask --now icloud-reminders-background.timer`; inspect with `journalctl --user -u icloud-reminders-background`.

## Markdown checklists (`~/Documents/Reminders`)

Managed automatically by the background timer (one `.md` file per list; Obsidian Tasks compatible):

```markdown
# Work

- [ ] Send the quote #client 🚩 ⏫ 🔁 every week 📅 2026-11-18 09:00
    Indented notes under a reminder.
    - [ ] A subtask
- [x] Submit the sitemap ✅ 2026-11-14
```

- **Editing:** `- [ ]` open, `- [x]` completed; bare lines add reminders; indented checkboxes add subtasks. Writable marks: `#tags`, `🚩`, priority (`⏫`/`🔼`/`🔽`), `📅 WHEN` (`YYYY-MM-DD`, `YYYY-MM-DD HH:MM`, `today`/`tomorrow`, `HH:MM`, `+30m`/`+2h`/`+3d`). Read-only marks: `🔁`, `✅ DATE`, `## Section` headings.
- **Deleting reminders:** prefer `- [-] Exact Title` (works for any count and in shared lists; requires unique exact title). Removing >3 lines that are also >50% of a list is refused and restored (`folder.restored`).
- **List files:** filename = list name (`# Heading` ignored). New file creates a list after 10 s quiet; rename renames list; removing a file deletes the list ONLY if absent on two runs >=50 s apart, sole deletion, not the last list, and not shared (else restored in `folder.lists_kept`).
- **Shared lists** (`(shared with you)`): edits/ticks/adds sync; only `- [-]` deletes reminders (line removal or file rename/delete is restored).
- **Syncthing:** share `~/Documents/Reminders` between phone and ONE computer only (two iCloud-syncing machines will fight). `.sync-conflict-*.md` copies apply only ticks and new lines, then delete themselves.

## Leaving iCloud for Omacloud

Optional, CLI-only (`icloud reminders leave [--yes]`). Needs [Omacloud](https://omacloud.computer) syncing `~/Documents`. Runs a final sync (fails with `folder_unsettled` if warnings/restores remain), warns what files cannot hold (items completed >7 days ago, alerts, list colors, groups, sections, repeats, sharing), writes `left-icloud.json`, removes `.nosync`, and triggers `omacloud sync`. Afterwards the timer continues firing local due-date notifications offline.

## Command line and local files

Read, search (`rg`), and edit reminders directly in `~/Documents/Reminders/*.md` (when `~/Documents/Reminders/.git` exists, `sync` and `background` auto-commit iCloud-written checklist changes so completed items remain in `git log` after >7-day `.md` pruning).

```sh
icloud reminders status
icloud reminders open [ID]
icloud reminders add TITLE --list NAME [--due WHEN] [--notes T] [--priority P] [--flagged] [--tag T]
icloud reminders edit ID --done|--undone|--title T|--due WHEN | delete ID --yes
icloud reminders lists list | add NAME | edit LIST --name NEW | delete LIST --yes
icloud reminders sync [--full] | watch | leave [--yes]
```

Full reference: [docs/CLI.md](../docs/CLI.md). Local state lives in `~/.local/share/icloud-reminders/` (`cache.json`, `notified.json`, `replica`, `folder.json`; safe to delete to re-sync).

## CloudKit internals

Speaks CloudKit private and shared databases for `com.apple.reminders` (zone `Reminders`; shapes from `timlaing/pyicloud`, `Psavvas/iCloud-Reminders-for-Windows`, and `Skykeep`):
- `TitleDocument`/`NotesDocument` are zlib-compressed nested protobufs ("topotext", `src/topotext.rs`).
- Updates send only changed fields and bump `ResolutionTokenMap` using this machine's `replica` ID; `CONFLICT` refetches and replays once. Unreadable records skip with a warning without advancing the sync token.
- **Due dates (`src/due.rs`):** with `TimeZone`, `DueDate` is UTC instant; without one (or all-day), wall clock is stored as UTC. New timed reminders anchor to local timezone.
- **Shared zones:** enumerated via `changes/database` (bounded at 1,000 reqs / 100,000 records / 2 min).

## Limits

- **Unverified Apple writes:** shared list CloudKit paths have not been live-tested; list create/rename/delete were verified in iCloud once (Nov 2026) but not on an Apple device; tag writes (`Hashtag` records) are unverified on Apple devices.
- **Missing / read-only:** window displays subtasks flat without tags; attachments and extra alarms are unread; repeats read simple `every N days/weeks/months/years` only; sections are read-only; file reordering is not preserved; files omit items completed >7 days ago.
- **No offline write queue:** writes fail when offline; local cache lives in `~/.local/share/icloud-reminders/`.

## Development

Library (`src/*.rs`) is GTK-free (`cargo test -p icloud-reminders --no-default-features`).

```bash
cargo run -p icloud-reminders --example fake_reminders &
ICLOUD_SESSION_MOCK=1 XDG_DATA_HOME=/tmp/rem-dev cargo run -p icloud-reminders --bin icloud-reminders-app
cargo test -p icloud-reminders && cargo test -p icloud --test reminders
bin/qa reminders   # headless QA (needs feature icloud-reminders/qa)
```

Randomized crash/model suite (`--deep`): `cli/tests/reminders_folder_model.rs` (supports `ICLOUD_REMINDERS_CRASH_AT`, `ICLOUD_REMINDERS_UUID_ORDER`, `ICLOUD_REMINDERS_MODEL_SEED`).
