# The `icloud` CLI

Every iCloud app in this suite runs headlessly from the terminal or an agent through one binary: `icloud <app> <verb>`. Reading, searching, drafting, and history lean on plain files, Git, and SQLite mirrors on disk; `icloud` handles CloudKit/JMAP/CalDAV/CardDAV writes, live sync, push watchers, semantic/place photo search, Find My device actions, window launching, and Apple sign-in. Run `icloud <app> <verb> --help` or `icloud schema [PATH] [--markdown]` for any command's exact flags, output shape, and error codes. For a short agent prompt, see [skills/icloud/SKILL.md](skills/icloud/SKILL.md) (`icloud skill install`).

## Architecture and binaries

- `/usr/bin/icloud` (package `icloud`): single GTK-free multicall binary built from every app's library crate. Symlinked as `/usr/bin/icloud-sessiond` and `/usr/bin/icloud-session-signin` via `argv[0]` dispatch. `--help` and `icloud schema` need no display.
- `/usr/lib/icloud-<app>/icloud-<app>-app` (symlinked at `/usr/bin/icloud-<app>-app`, packaged per app): GTK4 window binaries accepting only `open [ID]`. `icloud <app> open [ID]` (or `icloud open <app>:<id>`) validates the ID, launches or focuses the window, and routes to the item (`notes`, `reminders`, `mail`, `contacts`, `calendar`, `findmy`); without the window package, `mail open` and `calendar open` fall back to icloud.com via `xdg-open`. `photos open` and `drive open` open the file in the desktop default app.
- Notes' sync engine (`icloud-notes-sync`) is linked directly into `icloud` and `icloud-notes-app` as a library rather than shipping a separate binary, so the window, CLI, and background timer share the exact same save guardrails, read-only rules, conflict resolver, and vault flock with no IPC subprocess. Override with `ICLOUD_NOTES_SYNC_BIN` in dev/tests.
- **Scope:** Mail, Calendar, Contacts, and Reminders talk to iCloud only (no linked accounts). Per-app omissions live under `Limits` in each crate's README ([mail](../mail/README.md#limits), [calendar](../calendar/README.md#limits), [contacts](../contacts/README.md#limits), [notes](../notes/README.md#limits), [photos](../photos/README.md#limits), [reminders](../reminders/README.md#limits), [findmy](../findmy/README.md#limits), [drive](../drive/README.md#limits)).
- **Human-only operations:** interactive Apple sign-in (`icloud auth sign-in`) and Find My password entry (`icloud auth sign-in --find-my`) require a person in Apple's page unless the password is stored once in the keyring via `icloud auth password add`.

## Local primitives first

| App | Local files / Git / SQLite (read, search, draft, history) | `icloud <app>` commands (remote writes, sync, watch, auth) |
|---|---|---|
| `notes` | `~/Documents/Notes/**/*.md` + `~/Documents/Notes/.git` (`rg`, `fd`, `$EDITOR`, `git log -p`, `git commit -m "WHY"`) | `status`, `check`, `sync`, `clone`, `resolve`, `recover`, `attachment add\|delete`, `export`, `open`, `leave` |
| `reminders` | `~/Documents/Reminders/*.md` + `~/Documents/Reminders/.git` (2-way checklist files) | `status`, `sync`, `add`, `edit`, `delete`, `lists list\|add\|edit\|delete`, `watch`, `open`, `leave` |
| `drive` | `~/iCloud Drive/` (`ls`, `fd`, `rg`, normal file tools) | `status`, `sync`, `start`, `stop`, `open`, `leave` |
| `mail` | `~/Mail/iCloud/<mailbox>/*.md` (1-way live mirror) + `~/Mail/iCloud/Drafts/*.md` (YAML frontmatter drafts) | `sync`, `send` (`--draft-file`), `reply`, `forward`, `edit`, `delete`, `attachment list\|export`, `address list`, `export`, `watch`, `open` |
| `calendar` | `~/Calendar/iCloud/YYYY-MM.md` (1-way monthly mirror refreshed by `background` & `sync`) | `sync`, `calendar list`, `add`, `edit`, `delete`, `watch`, `open` |
| `contacts` | `~/Contacts/iCloud/contacts.jsonl` + `~/Contacts/iCloud/*.md` (refreshed on `sync`, `add`, `edit`, `delete`) | `status`, `sync`, `add`, `edit`, `delete`, `export`, `open` |
| `photos` | `~/.local/share/icloud-photos/catalog.db` (`sqlite3 -readonly -json`: `assets`, `albums`, `album_assets`) + `~/Pictures/` | `status`, `sync`, `search` (`--like`, `--near`), `previews`, `export`, `add`, `delete`, `undelete`, `copy`, `wallpaper`, `prune`, `config`, `open`, `leave` |
| `findmy` | `~/.local/share/icloud-findmy/history.db` (`sqlite3 -readonly -json`: `history(device_id, ts, lat, lon, accuracy, battery)`) | `list`, `show`, `locate`, `sound`, `lost-mode`, `prune`, `open` |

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
| `mail` | thread | `attachment`, `address` |
| `calendar` | event | `calendar` |
| `contacts` | contact | |
| `notes` | note | `attachment` |
| `reminders` | reminder | `lists` |
| `drive` | file in `~/iCloud Drive` | |
| `photos` | photo or video | |
| `findmy` | device | |

Service/timer entrypoints (`calendar background`, `notes background`, `reminders background`, `drive run`) and internal daemon pollers (`mail list`, `calendar list`, `reminders list`) are hidden from `--help` and marked `"hidden": true` in `icloud schema`.

**Global and contract flags:**

| Flag | Scope | Behavior |
|---|---|---|
| `--json`, `--styled`, `--quiet`, `--ids-only`, `--count` | every command, any position | output mode; piped stdout defaults to `--json` |
| `--limit N`, `--page-token T`, `--all` | every `list` and `search` | paging up to 1000 items (`meta.next_page_token` set if more remain) |
| `--dry-run` | every write, delete, or send | report `{dry_run: true, ...}` without changing anything; exit 0 |
| `--yes` | every delete or send | skip confirmation; prompts only on a TTY in text mode, else fails with `usage` |

`mail send`, `reply`, and `forward` enforce the same `--yes` rule as deletes. Agents should write Markdown drafts in `~/Mail/iCloud/Drafts/<slug>.md` unless the user explicitly asked to send (`icloud mail send --draft-file FILE --yes`).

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
- **`ok:true` with exit 1:** used for partial failures (batch `photos export|delete|undelete|add`, multi-id `mail edit|delete`, notes `sync`/`clone`/`--push` where a half failed, `drive sync` with `problems`, `reminders sync` with `folder.restored`/`warnings`) and signed-out `status` (`auth`, `photos`, `notes`, `drive`, `contacts`).
- **Hard failures:** exit `1`, empty stdout, error on stderr:
  - Machine modes: single-line JSON as the last line of stderr: `{"ok":false,"error":{"code":"...","message":"...","hint":"..."}}`.
  - Text mode: `error: <message>` and optional `hint: <hint>`.
- **Exit codes:** `0` on success, `1` on any failure. Always branch on JSON `error.code`, never numeric exit codes.

## App quirks and caveats

- **`auth` & `leave`:** `icloud auth password add` reads from TTY without echo or from stdin (pipe from `bw`/`op`), verifying via one Find My sign-in before storing. `icloud leave [notes|reminders|drive|photos]` checks Omacloud prerequisites for every target folder before mutating anything; `--dry-run` returns per-app state without changes.
- **`notes`:**
  - Read, create, edit, move, and delete `.md` files and folders directly in `~/Documents/Notes`. Check Apple Notes Markdown compatibility offline with `icloud notes check [NOTE...]`.
  - When `~/Documents/Notes/.git` exists, `git -C ~/Documents/Notes commit -am "WHY"` followed by `icloud notes sync` (or the 1-min background timer) automatically adopts the Git commit and pushes to CloudKit; window saves and remote iCloud pulls commit directly to `~/Documents/Notes/.git` (`Author: this computer` / `iCloud`).
  - Mutating CLI commands (`attachment add|delete`, `resolve`, `recover`, `export`, `sync`, `clone`) take the vault flock (`vault_busy` while the Notes window is open); `status`, `check`, and `sync --dry-run` take no lock.
- **`photos`:**
  - `icloud photos search` supports text filters, `--near LAT,LON|PLACE [--radius 10]` (offline via `lastbook place`), and `--like WORDS` (via Recall over cached thumbnails; fetch missing thumbnails with `icloud photos previews`).
  - For direct catalog listings, album membership, or asset inspection, query `~/.local/share/icloud-photos/catalog.db` with `sqlite3 -readonly -json`.
- **`findmy`:**
  - `list` shows last server state (`--cached` reads `~/.local/share/icloud-findmy/devices.json` offline); `list --locate` and `locate` wake all devices. Coordinates print only with `--coords` or `locate`.
  - Query the 30-day trail directly via `sqlite3 -readonly -json ~/.local/share/icloud-findmy/history.db`.
- **`drive`:**
  - Inspect files directly in `~/iCloud Drive`. `open PATH` downloads a cloud-only item on demand under the sync lock without triggering a full sync.
- **`reminders`:**
  - Read and bulk-edit `~/Documents/Reminders/<List>.md` (Obsidian Tasks marks: `#tags`, `🚩`, `⏫`/`🔼`/`🔽`, read-only `🔁`, `📅 WHEN`, read-only `✅ DATE`); remote syncs auto-commit to `~/Documents/Reminders/.git` when present. Single writes (`add`/`edit`/`delete`/`lists ...`) hit iCloud immediately and refresh `reminders.json`.
- **`mail`:**
  - `icloud mail sync` and `icloud mail watch` maintain the 1-way Markdown mirror under `~/Mail/iCloud/<mailbox>/<YYYY-MM-DD>-<slug>-<tid>.md`.
  - Drafts are plain Markdown files in `~/Mail/iCloud/Drafts/*.md` with YAML frontmatter (`to:`, optional `cc:`, `bcc:`, `from:`, `subject:`, `reply_to:`, `reply_all:`, `attach:`) and body after `---`; send on explicit user request with `icloud mail send --draft-file FILE [--keep] --yes`.
- **`calendar`:**
  - `icloud calendar sync` and `icloud calendar background` maintain monthly Markdown files in `~/Calendar/iCloud/<YYYY-MM>.md`. Repeating events are `read_only` for `edit`/`delete`.
- **`contacts`:**
  - `icloud contacts sync` (and `add`/`edit`/`delete` on the default store) updates `~/Contacts/iCloud/contacts.jsonl` and `~/Contacts/iCloud/<slug>-<shortid>.md`. `delete` is permanent.

## Status files for the bar widget

Background processes write two atomic JSON files in `$XDG_RUNTIME_DIR/icloud/` (dir `0700`, files `0600`, no secrets/Apple ID) watched by `plugin/Widget.qml`:

| File | Writer | Fields |
|---|---|---|
| `session.json` | `icloud-sessiond` (start + state change) | `{signed_in, signing_in, expires_at, signed_out, at}` |
| `reminders.json` | `icloud reminders background` (1 min) + `add`/`edit`/`delete` on default data dir | `{due, titles, items, open, at}` |

On card open, the widget runs `icloud bar --quiet` (a single parallel local snapshot of Drive, Photos, Notes, and cached Find My state).

## Recipes

```bash
# Notes: edit Markdown directly, check format, commit in Git, sync
icloud notes check Groceries.md
git -C ~/Documents/Notes commit -am "Merge shopping lists" && icloud notes --quiet sync
icloud notes resolve --quiet "Work/Plan.md" --choices local,both --push

# Photos: semantic/place search & SQLite catalog query
icloud photos --quiet sync
icloud photos --quiet search harbour --near "Lisbon" --radius 25
icloud photos --quiet search --like "red bicycle" --limit 10
sqlite3 -readonly -json ~/.local/share/icloud-photos/catalog.db "SELECT id, filename, created FROM assets WHERE deleted=0 ORDER BY created DESC LIMIT 10"

# Find My, Drive, Reminders
icloud findmy --quiet locate "iPhone" --wait 30 && icloud findmy sound --quiet "iPhone" --yes
sqlite3 -readonly -json ~/.local/share/icloud-findmy/history.db "SELECT device_id, ts, lat, lon FROM history ORDER BY ts DESC LIMIT 20"
icloud reminders add --quiet "Renew passport" --list Personal --due "2026-11-01 09:00"

# Mail (write Drafts/*.md by default; send only on explicit user approval) & Calendar
rg -i "flight" ~/Mail/iCloud/inbox/
icloud mail send --draft-file ~/Mail/iCloud/Drafts/reply.md --yes
cat ~/Calendar/iCloud/2026-12.md

# Contacts
rg -i "lovelace" ~/Contacts/iCloud/contacts.jsonl
icloud open notes:Groceries.md
```
