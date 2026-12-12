# The `icloud` CLI

Every iCloud app in this suite runs headlessly from the terminal or an agent through one binary: `icloud <app> <verb>`. This document defines the shared grammar, output/error contract, non-obvious per-app behavior, bar-widget status files, and recipes. [Every command](#every-command) is generated from `icloud schema --markdown` and checked by `cli/src/tests.rs`. For a short agent prompt, see [skills/icloud/SKILL.md](skills/icloud/SKILL.md) (`icloud skill install`).

## Architecture and binaries

- `/usr/bin/icloud` (package `icloud`): single GTK-free CLI built from every app's library crate. `--help` and `icloud schema` need no display.
- `/usr/lib/icloud-<app>/icloud-<app>-app` (symlinked at `/usr/bin/icloud-<app>-app`, packaged per app): GTK4 window binaries accepting only `open [ID]`. `icloud <app> open [ID]` (or `icloud open <app>:<id>`) validates the ID, launches or focuses the window, and routes to the item (`notes`, `reminders`, `mail`, `contacts`, `calendar`, `findmy`); without the window package, `mail open` and `calendar open` fall back to icloud.com via `xdg-open`. `photos open` and `drive open` open the file in the desktop default app.
- `/usr/lib/icloud-notes/icloud-notes-sync` (package `icloud-notes`, off `PATH`): Notes sync engine invoked by `icloud notes`, the Notes window, and the background timer. Notes' CLI lives in the `notes` crate (not the engine) so the window and CLI share the exact same save guardrails, read-only rules, conflict resolver, and vault flock. Override binary path with `ICLOUD_NOTES_SYNC_BIN` in dev/tests.
- **Scope:** Mail, Calendar, Contacts, and Reminders talk to iCloud only (no linked accounts). Per-app omissions live under `Limits` in each crate's README ([mail](../mail/README.md#limits), [calendar](../calendar/README.md#limits), [contacts](../contacts/README.md#limits), [notes](../notes/README.md#limits), [photos](../photos/README.md#limits), [reminders](../reminders/README.md#limits), [findmy](../findmy/README.md#limits), [drive](../drive/README.md#limits)).
- **Human-only operations:** interactive Apple sign-in (`icloud auth sign-in`) and Find My password entry (`icloud auth sign-in --find-my`) require a person in Apple's page unless the password is stored once in the keyring via `icloud auth password add`.

## The grammar

```text
icloud [OUTPUT FLAGS] <app> [APP OPTIONS] <verb> [ARGS]          main resource
icloud [OUTPUT FLAGS] <app> [APP OPTIONS] <noun> <verb> [ARGS]   secondary resource
icloud open <app>:<id>                                           open any item by prefixed id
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

App-specific verbs exist only where no shared verb fits (`mail send|reply|forward|draft send`, `notes resolve|recover|revert|history|diff|clone`, `photos previews|undelete|copy|wallpaper|config|prune`, `findmy locate|sound|lost-mode|history|prune`, `drive start|stop`, `auth sign-in|sign-out|validate`, and `leave`). Service/timer entrypoints (`calendar background`, `notes background`, `reminders background`, `drive run`) are hidden from `--help` and marked `"hidden": true` in `icloud schema`.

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

**IDs and schema:** every id printed by `list`/`search`/`show` is accepted by `show`, `open`, and write commands. `icloud open <app>:<id>` splits on the first colon (so `mail:draft:77` routes to `mail` with `draft:77`). `icloud schema [PATH]` exports every command's args, effect, output shape, and error codes from the clap parser + `cli/src/records/`.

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

**Error code categories** (exact per-command lists are in [Every command](#every-command)):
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
  - Mutating commands take the vault flock: fail immediately with `vault_busy` while the Notes window is open, wait up to 30 s (`--wait`) for a background sync. Reads (`status`, `list`, `search`, `show`, `folder list`, `history`, `diff`, `sync --only push --dry-run`) take no lock.
  - Edits auto-sync via `icloud notes background` (1-min timer, after 10 s quiet; see [notes/README.md](../notes/README.md#background-sync)). Deleting >3 tracked own notes that are >50% of the vault aborts push with `too_many_deletions` until `sync --yes`. Dropping an attachment link in `edit` requires `--yes` (`--force` does not bypass it).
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
  - Stateless on disk (no offline mode). Thread IDs (`t...`) include mailbox context, so archiving changes the thread's ID; `draft edit` returns a new `draft:N` ID.
  - `search` issues one server query per term/refinement and intersects results (capped at newest 200 per mailbox query); server caveats appear in `meta.notes` (e.g. `--exact` matches words in any order).
  - Message bodies come from `-m TEXT`, `--message-file`, piped stdin (`-m -`), or `$VISUAL`/`$EDITOR` on a TTY (plain text only). `watch` listens on Apple's push WebSocket (15-min safety poll; `--interval 30` s without push).
- **`calendar`:**
  - Stateless except notifier cache `~/.local/share/icloud-calendar/notify.json`. Event IDs: `<calendar>/<event>` (recurring occurrence: `<calendar>/<event>~<start>`).
  - `DAY` = `YYYY-MM-DD`, `today`, `tomorrow`, `yesterday`, `+N`/`-N`. `WHEN` = `DAY` (all-day), `DAY HH:MM`, `HH:MM`, or RFC 3339 in local timezone (`TZ` or system). Length = `30m`, `1h30m`, `2d`.
  - Repeating events are `read_only` for `edit`/`delete`. `watch` streams upcoming timed leads as JSONL (push + 15-min poll; skips all-day events).
- **`contacts`:**
  - Read commands fetch all contacts in one request into `~/.local/share/icloud-contacts/cache.json`; pass `--cached` for offline re-reads. `CONTACT` matches id, `me`, exact name, email, phone digits, or unique name substring.
  - `edit` merges per-field on 412 conflicts and preserves unshown fields (photo, social profiles, related names, extra dates). `delete` is permanent (no Recently Deleted). `export` writes vCard 3.0 (atomic replace with `-o`).

## Status files for the bar widget

Background processes write two atomic JSON files in `$XDG_RUNTIME_DIR/icloud/` (dir `0700`, files `0600`, no secrets/Apple ID) watched by `plugin/Widget.qml`:

| File | Writer | Fields |
|---|---|---|
| `session.json` | `icloud-sessiond` (start + state change) | `{signed_in, signing_in, expires_at, signed_out, at}` (`signed_out`: true only on unexpected/Apple sign-out, false after explicit `sign-out`) |
| `reminders.json` | `icloud reminders background` (1 min) + `add`/`edit`/`delete` on default data dir | `{due, titles, items, open, at}` (`titles`: first 5 due today/overdue <=80 chars; `items`: `[{id, title}]`; stale after 5 min; after `leave`, omits `id` and `open`) |

On card open, the widget runs read-only local commands (`icloud auth|drive|photos|notes --quiet status`, `findmy list --cached`, `notes list --limit 3`, `photos list --limit 5`). It keeps its own `$XDG_RUNTIME_DIR/icloud/widget-thumbs.json` (`{at, tried}`, <=500 ids) to rate-limit missing photo preview fetches (`icloud photos export --thumb`) to once per 10 minutes across shell restarts.

## Recipes

```bash
# Notes: sync, search, edit checklist, resolve conflict
icloud notes --quiet sync && icloud notes show --quiet "Groceries" | jq -r .body
icloud notes add --quiet "Meeting" --folder Work --body "- agenda" --push
icloud notes edit --quiet Groceries --append --body "- [ ] jam"
icloud notes resolve --quiet "Work/Plan.md" --choices local,both --push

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

## Every command

Generated by `icloud schema --markdown` from the clap parser and `cli/src/records/`; verified by `cli/src/tests.rs` (regenerate with `ICLOUD_SCHEMA_REGEN=1 cargo test -p icloud --bin icloud`).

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

Store the Apple ID password in the keyring for automatic session renewal and Find My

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

- data: `no envelope: one JSON object a line, {source: "mail", id (the thread's), at (Unix ms, its last message), from (the sender's name, or address), subject, text (its first words), unread}; when an Inbox thread leaves Inbox (deleted or moved), {source: "mail", change: "deleted", id, at}`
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

- data: `no envelope: one JSON object a line, {source: "calendar", id, at (Unix ms, when the lead was reached), from (the calendar), title, text, event (the event's ID), start, end (RFC 3339, UTC), location?, minutes_before}; when an upcoming event is deleted, {source: "calendar", change: "deleted", id, event, at}`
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

- data: `JSON lines, no envelope: {source: "reminders", id, at (Unix ms), from (the list), title, text, all_day}; when a tracked open reminder is deleted or completed, {source: "reminders", change: "deleted", id, at}`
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
