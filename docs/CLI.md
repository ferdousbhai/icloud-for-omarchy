# The `icloud` CLI

Every iCloud app in this suite runs headlessly from the terminal or an agent through one binary: `icloud <app> <verb>`. This document defines the shared grammar, output/error contract, non-obvious per-app behavior, bar-widget status files, and recipes. Run `icloud <app> <verb> --help` or `icloud schema [PATH] [--markdown]` for any command's exact flags, output shape, and error codes. For a short agent prompt, see [skills/icloud/SKILL.md](skills/icloud/SKILL.md) (`icloud skill install`).

## Architecture and binaries

- `/usr/bin/icloud` (package `icloud`): single GTK-free multicall binary built from every app's library crate. Symlinked as `/usr/bin/icloud-sessiond` and `/usr/bin/icloud-session-signin` via `argv[0]` dispatch. `--help` and `icloud schema` need no display.
- `/usr/lib/icloud-<app>/icloud-<app>-app` (symlinked at `/usr/bin/icloud-<app>-app`, packaged per app): GTK4 window binaries accepting only `open [ID]`. `icloud <app> open [ID]` (or `icloud open <app>:<id>`) validates the ID, launches or focuses the window, and routes to the item (`notes`, `reminders`, `mail`, `contacts`, `calendar`, `findmy`); without the window package, `mail open` and `calendar open` fall back to icloud.com via `xdg-open`. `photos open` and `drive open` open the file in the desktop default app.
- Notes' sync engine (`icloud-notes-sync`) is linked directly into `icloud` and `icloud-notes-app` as a library rather than shipping a separate binary, so the window, CLI, and background timer share the exact same save guardrails, read-only rules, conflict resolver, and vault flock with no IPC subprocess. Override with `ICLOUD_NOTES_SYNC_BIN` in dev/tests.
- **Scope:** Mail, Calendar, Contacts, and Reminders talk to iCloud only (no linked accounts). Per-app omissions live under `Limits` in each crate's README ([mail](../mail/README.md#limits), [calendar](../calendar/README.md#limits), [contacts](../contacts/README.md#limits), [notes](../notes/README.md#limits), [photos](../photos/README.md#limits), [reminders](../reminders/README.md#limits), [findmy](../findmy/README.md#limits), [drive](../drive/README.md#limits)).
- **Human-only operations:** interactive Apple sign-in (`icloud auth sign-in`) and Find My password entry (`icloud auth sign-in --find-my`) require a person in Apple's page unless the password is stored once in the keyring via `icloud auth password add`.

## The grammar

```text
icloud [OUTPUT FLAGS] <app> [APP OPTIONS] <verb> [ARGS]          main resource
icloud [OUTPUT FLAGS] <app> [APP OPTIONS] <noun> <verb> [ARGS]   secondary resource
icloud open <app>:<id>                                           open any item by prefixed id
icloud bar                                                       local status + recent items snapshot for the bar widget
icloud schema [PATH] [--markdown]                                machine-readable command catalog
icloud skill [show|install|remove]                               embedded agent skill
icloud leave [APP...]                                            leave iCloud for Omacloud across apps
```

| App | Main resource | Secondary nouns |
|---|---|---|
| `auth` | Apple sign-in | `password` |
| `mail` | thread | `draft`, `attachment`, `address` |
| `calendar` | event | `calendar` |
| `contacts` | contact | |
| `notes` | note | `folder`, `attachment` |
| `reminders` | reminder | `lists` |
| `drive` | file in `~/iCloud Drive` | |
| `photos` | photo or video | `album` |
| `findmy` | device | |

**Shared verbs:**

| Verb | Meaning | Effect |
|---|---|---|
| `list` | list items (newest/soonest first) | read |
| `search` | query items by words and filters | read |
| `show` | full details of one item by id | read |
| `add` | create an item | write |
| `edit` | update named fields only | write |
| `delete` | remove item (Trash / Recently Deleted where supported) | delete |
| `open` | open window/app/file at item | read |
| `watch` | stream JSONL events until stopped | read |
| `status` | local sign-in/sync/cache state | read |
| `sync` | reconcile local state with iCloud | write |
| `export` | write PDF, vCard, original, attachment, or `.eml` | read |

App-specific verbs exist only where no shared verb fits (`mail send|reply|forward|draft send`, `notes check|commit|resolve|recover|revert|history|diff|clone`, `photos previews|undelete|copy|wallpaper|config|prune`, `findmy locate|sound|lost-mode|history|prune`, `drive start|stop`, `auth sign-in|sign-out|validate`, and `leave`). Service/timer entrypoints (`calendar background`, `notes background`, `reminders background`, `drive run`) are hidden from `--help` and marked `"hidden": true` in `icloud schema`.

**Global and contract flags:**

| Flag | Scope | Behavior |
|---|---|---|
| `--json`, `--styled`, `--quiet`, `--ids-only`, `--count` | every command, any position | output mode; piped stdout defaults to `--json` |
| `--limit N` | every `list` and `search` | page size |
| `--page-token T` | every `list` and `search` | opaque cursor from `meta.next_page_token` (must reuse identical command/options) |
| `--all` | every `list` and `search` | follow pages up to 1000 items (`meta.next_page_token` set if more remain) |
| `--dry-run` | every write, delete, or send | report `{dry_run: true, ...}` without changing anything; exit 0 |
| `--yes` | every delete or send | skip confirmation; prompts only on a TTY in text mode, else fails with `usage` |

`mail send`, `reply`, `forward`, and `draft send` enforce the same `--yes` rule as deletes. Agents should create drafts (`mail draft add`) unless the user explicitly asked to send.

Every id printed by `list`/`search`/`show` is accepted by `show`, `open`, and write commands. `icloud open <app>:<id>` splits on the first colon (so `mail:draft:77` routes to `mail` with `draft:77`). `icloud schema [PATH]` exports every command's args, effect, output shape, and error codes from the clap parser and `cli/src/records/`.

## Output modes and errors

Implemented in `session/src/output.rs` (mirrored by `notes/src/cli.rs`):

| Mode | stdout |
|---|---|
| TTY default / `--styled` | human-readable text |
| Piped default / `--json` | envelope `{"ok":true,"data":...,"summary":"...","meta":{...}?}` |
| `--quiet` | bare `data` JSON |
| `--ids-only` | one id per line (falls back to `--quiet` + stderr note if command has no ids) |
| `--count` | single integer count |

- Precedence: `--ids-only > --count > --quiet > --json > --styled`.
- Machine-mode stdout is a single JSON document (pretty-printed; parse full stdout, not one line). Progress, status lines, and warnings go to stderr.
- Exceptions: `icloud --version` and `icloud skill show` emit plain text/Markdown in every mode; `watch` emits raw JSONL (no envelope).
- **`ok:true` with exit 1:** used for partial failures (batch `photos export|delete|undelete|add`, multi-id `mail edit|delete|draft delete`, notes `sync`/`clone`/`--push` where a half failed, `drive sync` with `problems`, `reminders sync` with `folder.restored`/`warnings`) and signed-out `status` (`auth`, `photos`, `notes`, `drive`, `contacts`).
- **Hard failures:** exit `1`, empty stdout, error on stderr:
  - Machine modes: single-line JSON as the last line of stderr: `{"ok":false,"error":{"code":"...","message":"...","hint":"..."}}`.
  - Text mode: `error: <message>` and optional `hint: <hint>`.
- **Exit codes:** `0` on success, `1` on any failure. Always branch on JSON `error.code`, never numeric exit codes (pre-0.14 numeric exit codes 2..5 were removed). In mock mode (`ICLOUD_SESSION_MOCK=1`), 401/421 reports `sign_in_required` instead of `session_rejected`.

**Error code categories** (per-command lists: `icloud schema <app>.<verb>`):
- **Usage / input:** `usage`, `ambiguous` (hint lists matching ids), `exists`, `too_many_deletions` (preview with `--dry-run`, confirm with `--yes`), `too_many_items`, `other_account`, `other_folder`, `other_top`, `already_cloned`, `choices_mismatch`.
- **Human action required:** `sign_in_required`, `session_rejected`, `sign_in_not_completed`, `find_my_auth_required`, `find_my_auth_not_completed`, `password_rejected`, `*_unavailable` (service disabled on Apple ID), `not_cloned`, `left_icloud`, `omacloud_missing`, `omacloud_not_set_up`, `omacloud_folder_off`.
- **Missing:** `not_found`, `not_cached`, `folder_missing`, `not_downloaded`, `untracked_file`.
- **Transient / environment:** `offline`, `network`, `session_service`, `keyring_unavailable`, `bad_response`, `http` (5xx transient, 4xx refused), `sync_tool_missing`, `place_names_unavailable`, `recall_unavailable`.
- **Operational:** `vault_busy`, `read_only`, `guardrail`, `conflict`, `push_rejected`, `busy`, `cancelled`, `download_incomplete`, `folder_unsettled`, `io`, `error`.

### Other conventions

- **`GHOST_SOURCES` (`app/src/sources.rs`):** when set to a writable file path, read/list commands append one JSONL object per shown item (first 100 of a list): `{"app":"icloud","id":"<app>:<id>","how":"listed"|"read","title":"...","from"?,"at"?,"text"?}`.
  - `notes`: `list`, `search`, `show` (`id` = vault path, `from` = folder, `at` = mtime ms, `text` = snippet).
  - `photos`: `list`, `search`, `show`, `export ID...` (`id` = asset id, `title` = filename, `from` = album, `at` = created ms, `text` = caption).
  - `reminders`: `list`, `search`, `show` (`id` = reminder UUID, `from` = list, `at` = due ms, `text` = notes).
  - `drive`: `list`, `search`, `show` (`id` = relative path, `from` = parent folder, `at` = mtime ms).
  - `contacts`: `list`, `search`, `show`, named `export` to stdout (`id` = contact id, `from` = company, `text` = phones/emails, no `at`).
  - `mail`: `list`, `search`, `draft list`, `show`, `draft show` (`id` = thread/draft id, `title` = subject, `from` = sender or "Draft to ...", `at` = last_at ms, `text` = snippet).
  - `calendar`: `list`, `search`, `show` (`id` = event/occurrence id, `from` = calendar, `at` = start ms, `text` = location or notes; suppressed under `--count`).
  - Write, delete, sync, open, watch, and status commands write nothing. Every emitted `id` is accepted verbatim by `icloud open <id>`.
- **Mock / scratch env vars:** `ICLOUD_SESSION_MOCK=1` + `ICLOUD_SESSION_MOCK_URL` (bypass D-Bus, hit local fake server), `--data-dir DIR` (`photos`, `findmy`, `reminders`, `contacts`), `icloud notes --vault DIR` or `ICLOUD_NOTES_VAULT` (note: `icloud notes open` reads `ICLOUD_NOTES_VAULT`, not `--vault`).

## Old commands

Pre-`icloud` standalone commands (`icloud-<app>`) are removed, not aliased. Replacement map:

| Old | Now |
|---|---|
| `icloud-session status\|sign-in\|sign-out\|validate` | `icloud auth status\|sign-in\|sign-out\|validate` |
| `icloud-session authorize-find-my` | `icloud auth sign-in --find-my` |
| `icloud-session set-password` / `forget-password` | `icloud auth password add` / `auth password delete --yes` |
| `icloud-session skill [install\|remove]` / `leave` | `icloud skill show\|install\|remove` / `icloud leave` |
| `icloud-notes` / `read` / `new` / `write` | `icloud notes open` / `show` / `add` / `edit --body\|--file\|--stdin` |
| `icloud-notes rename\|move\|toggle` | `icloud notes edit --title\|--folder\|--toggle` |
| `icloud-notes attach\|detach` | `icloud notes attachment add\|delete` |
| `icloud-notes folders\|new-folder\|rename-folder\|delete-folder` | `icloud notes folder list\|add\|edit\|delete` |
| `icloud-notes export-pdf` / `pull` / `push` / `restore` | `icloud notes export` / `sync --only pull\|push` / `revert` |
| `icloud-photos albums\|info\|download\|thumb\|upload\|restore\|prune-cache` | `icloud photos album list\|show\|export\|export --thumb\|add\|undelete\|prune` |
| `icloud-photos sign-in` | `icloud auth sign-in` |
| `icloud-findmy devices\|play-sound\|prune-history` | `icloud findmy list\|sound\|prune` |
| `icloud-reminders list --query W` / `list --all` / `done` / `undone` | `icloud reminders search W` / `list --include-done` / `edit ID --done\|--undone` |
| `icloud-drive list --query W` | `icloud drive search W` |
| `icloud-mail inbox\|archive\|sent\|threads list --folder F` | `icloud mail list [--mailbox inbox\|archive\|sent\|all]` |
| `icloud-mail thread read\|markread\|unread\|archive\|unarchive\|delete` | `icloud mail show` / `edit --read\|--unread\|--mailbox archive\|inbox` / `delete --yes` |
| `icloud-mail compose` / `reply` / `draft create` / `attachment save` / `raw` / `addresses` | `icloud mail send --yes` / `reply --yes` / `draft add` / `attachment export` / `export` / `address list` |
| `icloud-calendar calendars` / `agenda\|today\|week` / `event show\|add\|edit\|delete` | `icloud calendar calendar list` / `list [--range today\|week]` / `show\|add\|edit\|delete` |
| `icloud-contacts refresh` | `icloud contacts sync` |

`GHOST_SOURCES` changed from `"app":"icloud-<app>"` + bare id to `"app":"icloud"` + `"id":"<app>:<id>"`.

## App quirks and caveats

- **`auth` & `leave`:** `icloud auth password add` reads from TTY without echo or from stdin (pipe from `bw`/`op`), verifying via one Find My sign-in before storing. `icloud leave [notes|reminders|drive|photos]` checks Omacloud prerequisites for every target folder before mutating anything; `--dry-run` returns per-app state (`ready`, `left`, `not_used`, `not_installed`, `omacloud`) without changes.
- **`notes`:**
  - `NOTE` accepts a vault path (`.md` optional), `apple-note-id`, or unique case-insensitive title. `F`: `""` = All Notes, `.` = default Notes folder at vault root (cannot be renamed, deleted, or hold subfolders).
  - Mutating commands take the vault flock: fail immediately with `vault_busy` while the Notes window is open, wait up to 30 s (`--wait`) for a background sync. Reads (`status`, `list`, `search`, `show`, `folder list`, `history`, `diff`, `sync --dry-run`) take no lock, nor do `check` and `commit`.
  - Only committed changes reach iCloud: `commit [NOTE...] -m WHY` records the named notes and folders (every change when none is named) and syncs; `--push` on a mutating command commits that change and syncs. While the Notes window holds the vault, `commit` still succeeds (no `sync` in its data) and the window sends it within a minute. `status` lists `uncommitted` and `unsent`; `sync` lists what it left as `uncommitted`, and as `refused` what iCloud cannot take as written (with `reason`); `commit` and `--push` exit `1` when that is the change they were to send (`.refused`, `.sync.refused`). Remote changes arrive via `icloud notes background` (1-min timer; see [notes/README.md](../notes/README.md#background-sync)).
  - `check [NOTE...]` lists what in the changes iCloud does not have yet Apple Notes cannot hold, as `{file, line, text, problem, instead}` (`line` as `show` counts, `null` for the note as a whole), and exits `1` when there is any. It reads only the vault. `add` and `edit` with text answer the same list as `problems` and exit `0`: the text is written as given.
  - Commits and pulled changes are kept in a local bare git repository, `.icloud-notes/history.git` ([the history](../notes/README.md#the-history)).
  - Committing the deletion of >3 tracked own notes that are >50% of the vault fails with `too_many_deletions` until `commit --yes`. Dropping an attachment link in `edit` requires `--yes` (`--force` does not bypass it).
  - `leave` runs a final sync, moves engine state to `~/.local/share/icloud-notes/left-icloud-state/`, removes `.nosync`, and triggers `omacloud sync`; subsequent iCloud ops fail with `left_icloud`.
- **`photos`:**
  - `list`/`search` query the local SQLite catalog offline (`sync` first for fresh items). Hidden items are omitted.
  - `--near` takes `LAT,LON` or a place name (resolved offline via `lastbook place`, 5 s timeout; check `summary` for disambiguation; default `--radius 10` km).
  - `--like WORDS` asks Recall (over its socket, collection `icloud-photos`) to rank cached thumbnails only; run `icloud photos previews` to fetch missing thumbnails. Never starts or configures Recall.
  - `export` saves into `~/Pictures/<year>/<month>/` (or `--out DIR/<year>/<month>/` without modifying `local_path`). `leave` downloads every missing original, writes `Albums/<name>.txt`, records `left-icloud.json`, and runs `omacloud sync`.
- **`findmy`:**
  - `NAME` matches case-insensitive unique substrings. `list` shows last server state; `list --locate` and `locate` wake all devices. Coordinates print only with `--coords` or `locate`.
  - `list --cached` / `show --cached` read `~/.local/share/icloud-findmy/devices.json` offline (never stores lat/lon).
- **`drive`:**
  - `list`/`search`/`show` read `~/iCloud Drive` + last cloud listing offline (capped at 1M entries -> `too_many_items`).
  - `open PATH` downloads a cloud-only item on demand via `Engine::fetch_one` under the sync lock (waits up to 2 min -> `busy`) without triggering a full sync; refuses excluded items (`not_downloaded`).
  - Active sync keeps an empty `.nosync` file in `~/iCloud Drive` so Omacloud ignores it until `icloud drive leave [--to DIR]`.
- **`reminders`:**
  - `list`/`search`/`show` read local cache offline (`id` = CloudKit UUID; after `leave`, `List/Title`). Single writes (`add`/`edit`/`delete`/`lists ...`) hit iCloud immediately and refresh `reminders.json` for the bar widget.
  - Bulk edits go through `~/Documents/Reminders/<List>.md` (Obsidian Tasks marks: `#tags`, `🚩`, `⏫`/`🔼`/`🔽`, read-only `🔁`, `📅 WHEN`, read-only `✅ DATE`, read-only `## Section`). Prefer `- [-] Exact Title` to delete; removing >3 lines that are >50% of a list is refused (`folder.restored`). Deleting a list file requires absence across two runs >=50 s apart, sole deletion, non-last, and non-shared. Shared lists (`(shared with you)`) only allow `- [-]` deletes.
  - `watch` streams due items as JSONL (driven by Apple push WebSocket, falling back to `--interval`). `leave` removes `.nosync` and hands the folder to Omacloud; `background` continues firing local due-date notifications offline.
- **`mail`:**
  - Read/write commands talk to iCloud directly; `icloud mail sync` writes a 1-way read-only Markdown mirror under `~/Mail/iCloud` (or `--dir`: `<mailbox>/<YYYY-MM-DD>-<slug>-<tid>.md`, empty `Drafts/`, and `_status.json`, dirs `0700`, files `0600`; `--follow` tracks incoming/removed Inbox threads via push/watch). Thread IDs (`t...`) include mailbox context, so archiving changes the thread's ID; `draft edit` returns a new `draft:N` ID.
  - `search` issues one server query per term/refinement and intersects results across pages; server caveats appear in `meta.notes` (e.g. `--exact` matches words in any order).
  - Message bodies come from `-m TEXT`, `--message-file`, piped stdin (`-m -`), `$VISUAL`/`$EDITOR` on a TTY, or `mail send --draft-file FILE` (Markdown with YAML frontmatter `to:`, optional `cc:`, `bcc:`, `from:`, `subject:`, `reply_to:`, `reply_all:`, `attach:`, plus body after `---`; deletes `FILE` on confirmed send unless `--keep` is passed). `watch` listens on Apple's push WebSocket (15-min safety poll; `--interval 30` s without push), with optional `--thread ID`, `--exit-on-first`, and `--timeout DURATION` for bounded single-reply waits.
- **`calendar`:**
  - Notifier cache lives in `~/.local/share/icloud-calendar/notify.json`; `icloud calendar sync` writes a 1-way monthly read-only Markdown mirror under `~/Calendar/iCloud` (or `--dir`: `<YYYY-MM>.md` and `_status.json`, default 30 days back to 180 days ahead, pruning stale month files). Event IDs: `<calendar>/<event>` (recurring occurrence: `<calendar>/<event>~<start>`).
  - `DAY` = `YYYY-MM-DD`, `today`, `tomorrow`, `yesterday`, `+N`/`-N`. `WHEN` = `DAY` (all-day), `DAY HH:MM`, `HH:MM`, or RFC 3339 in local timezone (`TZ` or system). Length = `30m`, `1h30m`, `2d`.
  - Repeating events are `read_only` for `edit`/`delete` (marked `(recurring, read-only)` in mirrored Markdown). `watch` streams upcoming timed leads as JSONL (push + 15-min poll; skips all-day events).
- **`contacts`:**
  - Read commands fetch all contacts in one request into `~/.local/share/icloud-contacts/cache.json`; pass `--cached` for offline re-reads. `icloud contacts sync` also writes a 1-way per-contact Markdown mirror under `~/Contacts/iCloud` (or `--dir`; pass `--no-mirror` to skip), writing `<slug>-<shortid>.md` + `_status.json` and pruning deleted contacts. `CONTACT` matches id, `me`, exact name, email, phone digits, or unique name substring.
  - `edit` merges per-field on 412 conflicts and preserves unshown fields (photo, social profiles, related names, extra dates). `delete` is permanent (no Recently Deleted). `export` writes vCard 3.0 (atomic replace with `-o`).

## Status files for the bar widget

Background processes write two atomic JSON files in `$XDG_RUNTIME_DIR/icloud/` (dir `0700`, files `0600`, no secrets/Apple ID) watched by `plugin/Widget.qml`:

| File | Writer | Fields |
|---|---|---|
| `session.json` | `icloud-sessiond` (start + state change) | `{signed_in, signing_in, expires_at, signed_out, at}` (`signed_out`: true only on unexpected/Apple sign-out, false after explicit `sign-out`) |
| `reminders.json` | `icloud reminders background` (1 min) + `add`/`edit`/`delete` on default data dir | `{due, titles, items, open, at}` (`titles`: first 5 due today/overdue <=80 chars; `items`: `[{id, title}]`; stale after 5 min; after `leave`, omits `id` and `open`) |

On card open, the widget runs `icloud bar --quiet` (a single parallel local snapshot of Drive, Photos, Notes, and cached Find My state, plus `icloud auth --quiet status` when no `session.json` exists yet). It keeps its own `$XDG_RUNTIME_DIR/icloud/widget-thumbs.json` (`{at, tried}`, <=500 ids) to rate-limit missing photo preview fetches (`icloud photos export --thumb`) to once per 10 minutes across shell restarts.

## Recipes

```bash
# Notes: sync, search, edit checklist, resolve conflict
icloud notes --quiet sync && icloud notes show --quiet "Groceries" | jq -r .body
icloud notes add --quiet "Meeting" --folder Work --body "- agenda" --push
icloud notes edit --quiet Groceries --append --body "- [ ] jam"
icloud notes resolve --quiet "Work/Plan.md" --choices local,both --push
icloud notes commit Groceries.md Work -m "Merge the two shopping lists"

# Photos: export album or search by place/meaning
icloud photos --quiet sync
icloud photos --ids-only list --album "$ID" | xargs -r icloud photos export --quiet --out ~/Downloads/album
icloud photos --quiet search harbour --near "Lisbon" --radius 25
icloud photos --quiet search --like "red bicycle" --limit 10

# Find My, Drive, Reminders
icloud findmy --quiet locate "iPhone" --wait 30 && icloud findmy sound --quiet "iPhone" --yes
icloud drive --quiet search "plan pdf" | jq -r '.[] | "\(.path)\t\(.downloaded)"'
icloud reminders --quiet list --due-before tomorrow | jq -r '.[] | "\(.id)\t\(.due)\t\(.title)"'
icloud reminders add --quiet "Renew passport" --list Personal --due "2026-11-01 09:00"

# Mail (draft first; send only on explicit user approval) & Calendar
icloud mail search --quiet --from ann --limit 5 | jq -r '.[] | "\(.id)\t\(.subject)"'
icloud mail draft add --quiet --reply-to "$THREAD" -m "Two for the 9:10, then."
icloud calendar list --quiet --range week | jq -r '.[] | "\(.start)\t\(.title)"'

# Open any listed item & inspect schema
icloud open notes:Groceries.md
icloud schema mail.send
```
