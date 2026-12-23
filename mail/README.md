# Mail (icloud-mail)

GTK4 + WebKitGTK iCloud Mail window (`icloud-mail`, launcher entry **Mail**) and stateless CLI (`icloud mail`, in the `icloud` package). Speaks only to icloud.com's `mcc`/`mccgateway` web services via the shared `icloud auth` session.

## The window

Three panes: mailboxes (Inbox with unread count, Archive, Sent, All Mail, Drafts), conversation list, and reading pane (all messages, newest last); collapses to single-pane on narrow windows (`Esc` goes back).

- Opening a thread marks it read (`u` toggles). HTML is sanitized via `ammonia` and rendered in WebKitGTK with scripts disabled, links opened externally, and remote images blocked until `L`.
- `e` archives and `i` moves to Inbox (with Undo); `#` deletes to iCloud Mail Trash (prompts first, with Undo).
- `c`/`r`/`a`/`f` open a plain-text compose window (supports account aliases, Cc, attachments, `Ctrl+Enter` send, `Ctrl+S` save draft). Attachments download to `~/Downloads` without overwriting existing files.
- Refreshes every 60 s while visible on screen and on `R` / `Ctrl+R`.

```bash
sudo bash -c 'f=$(mktemp) && trap "rm -f $f" EXIT &&
  curl -fsSLo "$f" https://github.com/ferdousbhai/icloud-for-omarchy/releases/download/v0.23.1/install.sh &&
  echo "2240b11d90239bf7d1d59ccc5bef34621121b7e0dcfbee5adf3c4e93f16de217  $f" | sha256sum -c && bash "$f" icloud-mail'
```

`icloud mail open [ID]` launches or focuses the window at a thread or draft (falls back to `https://www.icloud.com/mail/` via `xdg-open` if `icloud-mail` is not installed).

| Key | Does |
|---|---|
| `j / k` | Next / previous conversation |
| `Enter / o` | Read the conversation (arrows and Space scroll it) |
| `e` | Archive |
| `i` | Move to Inbox |
| `#` | Delete (asks first; to Trash) |
| `u` | Mark as unread or read |
| `r` | Reply |
| `a` | Reply all |
| `f` | Forward |
| `c` | New message |
| `L` | Load remote images |
| `R / Ctrl+R` | Refresh |
| `1 2 3 4 5` | Inbox · Archive · Sent · All Mail · Drafts |
| `/` | Search |
| `Esc` | Clear the search; in a narrow window, back |
| `Enter` | Drafts: open the draft, to change, send or discard it |
| `Ctrl+Enter` | Send |
| `Ctrl+S` | Save the draft in Drafts |
| `Esc` | Close (asks first when there is something to lose) |
| `Ctrl+W` | Close the window |
| `Ctrl+Q` | Quit (every window) |
| `? / F1` | Every shortcut (while typing: F1) |

The window (`src/bin/app/`) calls the library in-process (`Mail`) and is tested headless by `bin/qa mail` against `examples/fake_mail.rs`.

## Command line

**Safety:** `send`, `reply`, `forward`, and `draft send` send immediately (prompt on a TTY, require `--yes` elsewhere; use `--dry-run` to inspect). Agents draft by default (`draft add`) and send only when explicitly asked.

```sh
icloud mail list [--mailbox inbox|archive|sent|all] [--unread] [--limit 25]
icloud mail search ferry --from ann@example.com --date last_30_days --attachment pdfs --in archive
icloud mail show THREAD [--html]                    # never marks read
icloud mail edit THREAD... --read|--unread|--mailbox archive|inbox
icloud mail delete THREAD... --yes                  # to Trash (30 days)
icloud mail draft add --to ann@example.com --subject "Ferry" -m "Two for 9:10."
icloud mail draft add --reply-to THREAD -m "Friday works."
icloud mail draft list | show draft:77 | edit draft:77 --attach plan.pdf | send draft:78 --yes | delete draft:78 --yes
icloud mail send --to ann@example.com --subject "Ferry" -m "Two for 9:10." --dry-run
icloud mail send --draft-file ~/Mail/iCloud/Drafts/ferry.md --dry-run
icloud mail reply THREAD [-a] [-m TEXT] [--no-quote] --yes
icloud mail forward THREAD --to sam@example.com [-m TEXT] [--no-attachments] --yes
icloud mail attachment list THREAD
icloud mail attachment export ATTACHMENT -o ~/Downloads/
icloud mail export MESSAGE -o message.eml
icloud mail address list
icloud mail sync [--dir ~/Mail/iCloud] [--mailbox inbox|archive|sent|all] [--limit 100] [--follow]
icloud mail watch [--since UNIX_MS] [--thread ID] [--exit-on-first] [--timeout DURATION] [--interval 30]
icloud mail open [THREAD|DRAFT]
```

- **IDs:** thread `t...` (mailbox-specific; archiving gives a new ID), message `t.../m...`, attachment `a...`, draft `draft:<N>` (`draft edit` returns a new ID; newly attached files get an empty attachment `id` until `draft show`).
- **Body input & Markdown drafts:** `-m TEXT`, `--message-file FILE`, piped stdin (`-m -`), `$VISUAL`/`$EDITOR` on a TTY, or `send --draft-file FILE` (Markdown with `---` YAML frontmatter: `to:`, optional `cc:`, `bcc:`, `from:`, `subject:`, `reply_to:`, `reply_all:`, `attach:`, plus body after `---`; deletes `FILE` on confirmed send unless `--keep`). Plain text only.
- **`sync`:** 1-way read-only Markdown mirror under `~/Mail/iCloud` (or `--dir`, dirs `0700`, files `0600`, atomic writes): `<mailbox>/<YYYY-MM-DD>-<slug>-<tid>.md`, empty `Drafts/`, and `_status.json`. Prunes stale thread files in synced mailbox folders without touching `Drafts/`. With `--follow`, tracks Inbox changes via push/watch. Does not write `GHOST_SOURCES`.
- **`search`:** iCloud Mail accepts one term/field per request, so multi-term and refined searches run separate queries and intersect locally across pages; server caveats appear in `meta.notes` (e.g. `--exact` matches words in any order).
- **`watch`:** streams raw JSONL for incoming Inbox threads (`{source:"mail", id, at, from, subject, text, unread}`) and Inbox removals (`change:"deleted"`). Woken by Apple's push WebSocket (`websocket.push.apple.com`) plus 15-min safety poll (falls back to `--interval 30` s without push). `--thread ID` scopes to one conversation (Inbox, Archive, or Sent ID), `--exit-on-first` ignores removals and exits `0` after the first matching incoming event, and `--timeout DURATION` (e.g. `90s`, `30m`, `2h`) bounds the wait.
- **`GHOST_SOURCES`:** `list`, `search`, `draft list`, `show`, and `draft show` emit `mail:<id>` lines.

Full schema, output modes, and error codes: [docs/CLI.md](../docs/CLI.md).

## Local state

Read/write commands and the window keep no offline cache. `icloud mail sync` writes a 1-way read-only Markdown mirror in `~/Mail/iCloud` (or `--dir`, mode `0700` dirs / `0600` files). Temporary files for `$EDITOR` and attachment staging use mode `0600` and are deleted immediately. Only explicit `sync`, `attachment export`, and `export -o` outputs remain.

## Limits

- **Mailboxes & ops:** only Inbox, Archive, Sent, and Drafts (no custom folders, Junk, Trash, VIP, or flags). Operations act on whole threads; `forward` forwards only the latest message.
- **Composition:** plain text only (existing rich drafts keep HTML until body text is replaced); no signatures, inline images, Hide My Email, Mail Drop, send later, undo send, rules, auto-replies, or Trash restore/empty.
- **Draft quirks:** drafts containing inline images cannot be edited here (`usage`); deleting one of multiple drafts on the same thread is refused (`usage`, iCloud groups conversation drafts).
- **Bounds:** max 200 threads per server request (CLI pages automatically; continue with `--page-token`), 14 MB total attachments per message, 64 MB max download size.
- **Window omissions:** no Bcc field (CLI only via `--bcc`) and no desktop notifications (build on `icloud mail watch`). Without `icloud-mail`, `open` opens icloud.com Mail root rather than the specific thread.
- **Undocumented Apple API:** upstream changes can break endpoints until updated.
