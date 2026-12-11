# iCloud Mail: Mail (icloud-mail) and `icloud mail`

iCloud Mail on Omarchy: a window, **Mail** in the app launcher, and the command line, for a person at a terminal and
for an agent that works through a shell. Both read, search, draft and send the mail of the Apple account `icloud auth`
is signed in to, as icloud.com's own Mail does. The command is a part of the one `icloud` command; the window is the
icloud-mail package. Both are installed with the suite: see the [repository's README](../README.md).

## The window

Mailboxes on the left (Inbox with its unread count, Archive, Sent, All Mail, Drafts), the conversations of the one
chosen in the middle, and the conversation chosen on the right, every message of it, newest last. In a narrow window
the three are one at a time, with a back button (and Esc) to the one before. It looks and is keyed like Notes,
Photos and Find My, in Omarchy's current theme and language.

- A conversation is marked read as it is opened; **u** marks it unread again.
- Designed mail is shown as its sender laid it out, in a page that runs no script and opens links in the browser.
  Pictures from the web are blocked, so that a sender cannot tell you opened it, until **L** for that conversation.
- **e** archives (and **i** moves back to the Inbox), with an Undo; **#** deletes, asking first, with an Undo, to
  iCloud Mail's Trash.
- **c** writes a new message, **r**, **a** and **f** reply, reply to all and forward, each in a window of its own,
  with From (any of the account's addresses), To, Cc, Subject, files (**Attach**), plain text, **Ctrl+Enter** to send
  and **Ctrl+S** to keep it in Drafts. A draft in Drafts opens in the same window, to change, send or discard.
- A file in a message is saved in `~/Downloads` with a click, under its own name and never over another file.
- **/** searches the Inbox, the Archive and Sent, as `icloud mail search WORDS` does.
- The list is asked for again every minute while the window is on screen, and on **Ctrl+R**.
- Signed out, a banner offers **Sign In**, the sign-in every iCloud app shares.

```bash
sudo bash -c 'f=$(mktemp) && trap "rm -f $f" EXIT &&
  curl -fsSLo "$f" https://github.com/ferdousbhai/icloud-for-omarchy/releases/download/v0.20.0/install.sh &&
  echo "60544d906478b2b1884f80a234bad2833bbac8a69d9172abe50b7a8addb1aa61  $f" | sha256sum -c && bash "$f" icloud-mail'
```

`icloud mail open` opens the window, and `icloud mail open ID` opens it on that conversation or draft (in the window
already open, when there is one): Ghost's cards for mail run `icloud open mail:<id>`, which is the same.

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

The window calls this crate's library in its own process (`src/bin/app/`, GTK 4 with omui and WebKitGTK for the
messages); `icloud` links none of it. `dev/qa/*.jsonl` drive it on a made-up mailbox (`examples/fake_mail.rs`), run
by `bin/qa mail`.

## The command line

Sending: `send`, `reply`, `forward` and `draft send` send mail: they ask at a terminal and need `--yes` anywhere else. An agent
writes a draft by default, and sends only when the person asked for it to be sent.

```sh
icloud mail list                                   # the Inbox's threads, newest first
icloud mail list --unread --limit 10               # only unread ones; also --since and --before (Unix ms)
icloud mail list --mailbox archive                                 # the Archive
icloud mail list --mailbox sent                                    # sent mail
icloud mail list --mailbox all               # the three together (inbox, archive, sent, all)
icloud mail search ferry tickets                    # words, in the Inbox, the Archive and Sent
icloud mail search --from ann@example.com --date last_30_days --attachment pdfs --in archive
icloud mail show THREAD                      # every message of a thread; never marks it read
icloud mail show THREAD --html               # with the original HTML bodies as well as the text
icloud mail edit THREAD... --read              # or --unread; --mailbox archive|inbox moves them
icloud mail delete THREAD... --yes           # to iCloud Mail's Trash (kept there 30 days)
icloud mail draft add --to ann@example.com --subject "Ferry" -m "Two for the 9:10."
icloud mail draft add --reply-to THREAD -m "Friday it is."   # a reply, addressed, quoted and threaded
icloud mail draft list                              # the Drafts mailbox
icloud mail draft show draft:77                     # one draft whole
icloud mail draft edit draft:77 --subject "Ferry, Friday" --attach plan.pdf   # prints the draft's new ID
icloud mail draft send draft:78 --yes               # sends it: only when the person asked
icloud mail draft delete draft:78 --yes             # to the Trash; asks on a terminal, needs --yes anywhere else
icloud mail send --to ann@example.com --subject "Ferry" -m "Two for the 9:10." --dry-run   # what would be sent
icloud mail send --to ann@example.com --subject "Plan" --message-file plan.txt --attach plan.pdf --yes   # sends
icloud mail reply THREAD -m "Friday it is." --dry-run   # a reply to the latest incoming message; -a to all
icloud mail forward THREAD --to sam@example.com -m "See below." --dry-run   # its latest message, with its files
icloud mail attachment list THREAD                  # the files of a thread
icloud mail attachment export ATTACHMENT -o ~/Downloads/   # one file; -o FILE, -o DIR/ or -o - (stdout)
icloud mail export MESSAGE -o message.eml              # a message as it was sent
icloud mail address list                               # the addresses the account sends from
icloud mail watch                                   # a JSON line for each Inbox thread as mail comes into it
icloud mail open THREAD                             # the window, on a thread or a draft
```

A thread's ID is `t…`, a message's `t…/m…` (`show` gives them), an attachment's `a…`, a draft's
`draft:<number>`. They are what the commands print. A thread's ID names the mailbox it was listed in, so an archived
thread is listed in the Archive under another ID; a changed draft gets a new ID, which `draft edit` prints.

The text of a message comes from `-m TEXT`, `--message-file FILE`, or stdin when it is piped (`-m -` reads stdin
too). At a terminal with none of them, `$VISUAL` or `$EDITOR` opens. Messages written here are plain text.

### Commands

| Command | Flags |
|---|---|
| `list` | `--mailbox inbox\|archive\|sent\|all` (inbox), `-n, --limit N` (25; iCloud gives at most 200), `--page-token T`, `--all`, `--before MS`, `--since MS`, `--unread` |
| `search [WORDS...]` | `--from WHO`, `--to WHO`, `--subject WORDS`, `--exact PHRASE`, `--any WORDS`, `--none WORDS`, `--date last_7_days\|last_30_days\|last_90_days\|YEAR`, `--since MS`, `--before MS`, `--in inbox\|archive\|sent`, `--attachment any\|images\|pdfs\|calendar_invites\|documents\|spreadsheets\|presentations\|media\|zip_files`, `-n, --limit N`, `--page-token T`, `--all` |
| `show ID` | `--html` |
| `edit ID...` | `--read`, `--unread`, `--mailbox archive\|inbox`, `--dry-run` |
| `delete ID...` | `-y, --yes`, `--dry-run` |
| `send` | `--to` (required), `--cc`, `--bcc`, `--from ADDRESS`, `-s, --subject` (required), `-m, --message`, `--message-file`, `--attach FILE` (repeat), `--dry-run`, `-y, --yes` |
| `reply THREAD` | `-a, --all`, `--from ADDRESS`, `-m`, `--message-file`, `--no-quote`, `--attach FILE`, `--dry-run`, `-y, --yes` |
| `forward THREAD` | `--to` (required), `--cc`, `--bcc`, `--from ADDRESS`, `-m`, `--message-file`, `--no-attachments`, `--attach FILE`, `--dry-run`, `-y, --yes` |
| `draft add` | `--to`, `--cc`, `--bcc`, `--from`, `-s, --subject`, `-m`, `--message-file`, `--attach FILE`, `--reply-to THREAD` or `--forward THREAD` (with `-a, --all`, `--no-quote`) |
| `draft list` | |
| `draft show ID` | |
| `draft edit ID` | `--to`, `--cc`, `--bcc` (each replaces; `""` clears), `--from`, `-s`, `-m`, `--message-file`, `--attach FILE`, `--detach NAME` |
| `draft send ID` | `-y, --yes`, `--dry-run` |
| `draft delete ID...` | `-y, --yes` |
| `attachment list THREAD` | |
| `attachment export ID` | `-o, --output FILE\|DIR/\|-` |
| `export MESSAGE` | `-o, --output FILE\|-` |
| `address list` | |
| `watch` | `--since UNIX_MS`, `--interval SECONDS` (30; 1 to 3600), `--max-polls N` |
| `open [ID]` | |

`search` asks iCloud Mail for one text in one field a request, as its own search does: each of the words, `--from`,
`--to`, `--subject` and `--exact` is a request and a thread must be found by all of them; `--any` is a request a
word; `--none` leaves out what its words find; `--attachment` reads each found thread for its files. What iCloud Mail
cannot hold to is said in the summary and in `meta.notes` (the words of `--exact` are found in any order).

`reply` answers the latest message you received in the thread: to its sender (its Reply-To when it has one), from
the address of yours it came to, with the message quoted below your text.

`open [ID]` takes a thread's or a draft's ID, checks only how it is written, and becomes the window (the
icloud-mail package), on that thread or draft. Without the window installed it opens `https://www.icloud.com/mail/`
in the desktop's browser (`xdg-open`) instead: icloud.com has no address for one thread that this tool knows of, so
that opens Mail, not the thread.

## Output

Text on a terminal; when piped, or with `--json`, the envelope `{"ok":true,"data","summary","meta"?}`. `--quiet`
prints only the data, `--ids-only` the IDs one a line, `--count` the number of results. A failure prints nothing on
stdout and exits 1: `{"ok":false,"error":{"code","message","hint"?}}` on one line of stderr, or `error:`/`hint:`
lines in text mode. A command given several IDs that failed for some of them prints its data and exits 1.

| Command | `data` | `--ids-only` |
|---|---|---|
| `list` | `[thread]`; `meta: {mailbox, next_page_token?}` (pass `next_page_token` as `--page-token` for the next page) | threads |
| `search` | `[thread]`; `meta: {query, refinements?, notes?}` | threads |
| `show` | `{thread, messages: [message]}` | messages |
| `edit`, `delete`, `draft delete` | `{done: [id], failed: [{id, error: {code, message}}]}` | those done |
| `send`, `reply`, `forward`, `draft send` | `{thread_id}`: the thread a reply went into, `null` for a new message | that thread |
| `send --dry-run`, `reply --dry-run`, `forward --dry-run` | `{dry_run: true, request: {from?, to, cc, bcc, subject, text, reply_to_message_id?, attachments?: [{filename, mime_type, size}]}}` (`draft send --dry-run`: `{dry_run: true, draft}`) | none |
| `draft add`, `draft show`, `draft edit` | `draft` | the draft |
| `draft list` | `[draft]`, each with `snippet` (its first words) in place of `text` | drafts |
| `attachment list` | `[{message_id, attachment}]` | attachments |
| `attachment export` | `{id, path, size, content_type}`; with `-o -` the bytes alone on stdout | the attachment |
| `export -o FILE` | `{id, path, size}`; without `-o FILE` the message alone on stdout | the message |
| `address list` | `[{name, email}]` | addresses |
| `open` | none: the Mail window takes this process's place; without `icloud-mail`, `{id \| null, url, opened: true}` | the ID |

`--count` gives how many of those there are.

- `thread`: `{id, subject, folder: "inbox"|"archive"|"sent", snippet, from: {name, email} | null, to_address,
  message_count, unread, has_attachments, last_at}`. `last_at` is when its last message came (Unix ms);
  `to_address` is the address of yours it came to, which only `show` knows (`null` in a list).
- `message`: `{id, thread_id, outgoing, from: {name, email}, to: [..], cc: [..], reply_to: [..], subject, date
  (Unix ms), text, has_html, message_id, attachments: [attachment]}`; with `--html`, `html` in place of `has_html`.
- `attachment`: `{id, filename, mime_type, size, inline}`.
- `draft`: `{id, from, to: [{name, email}], cc, bcc, subject, text, thread_id (the thread a reply answers) | null,
  attachments: [attachment], updated_at (Unix ms)}`. A file just attached has an empty `id` in what `draft add`
  and `draft edit` print: `draft show` gives the one to save it by.

`watch` prints no envelope: one JSON object a line (JSONL), flushed as it is written, for each Inbox thread with mail
since the last look, oldest first: `{"source":"mail","id","at","from","subject","text","unread"}`. `id` is the
thread's, `at` when its last message came (Unix ms), `from` the sender's name (the address of one without),
`text` its first words. When a previously seen Inbox thread leaves Inbox (deleted or moved), `watch` prints
`{"source":"mail","change":"deleted","id","at"}`. It starts from the newest mail there is, or from `--since`, and looks again when iCloud's push says Mail
changed (every `--interval` seconds, 30, while there is no push). It only reads: nothing is marked
read, moved or saved. A look that fails is said on stderr and tried again, more slowly; signed out, it stops
(`sign_in_required`).

Where `GHOST_SOURCES` names a file, the commands that show mail say what they showed (`icloud_app::sources`):
`list`, `search` and `draft list` each thread or draft as listed, `show`
and `draft show` as read. A line is `{"app":"icloud","id":"mail:<id>","how","title","from","at","text"}`: the subject, the
sender (a draft: "Draft to" whom), when its last message came and its first words. The `id` is one `icloud open` takes (after `mail:`, the one `icloud mail open` takes).
The commands that send, change, move, delete, save a file or watch say nothing.

### Error codes

| `code` | When |
|---|---|
| `usage` | bad arguments; an ID of the wrong kind; an address that is not yours; nothing to send or change; a draft only iCloud Mail can change or delete; `--yes` missing where nobody can be asked |
| `sign_in_required` | nobody is signed in to iCloud: run `icloud auth sign-in` |
| `session_rejected` | iCloud keeps refusing the session although `icloud-sessiond` still holds it: sign in again |
| `not_found` | the thread, message, draft or attachment is not there (moved, sent or deleted) |
| `cancelled` | the question was answered no, or the editor failed |
| `offline`, `network` | no network, or the connection failed |
| `session_service` | `icloud-sessiond` cannot be reached |
| `keyring_unavailable` | the keyring holding the session is locked |
| `bad_response` | iCloud answered with something this version cannot read |
| `http` | iCloud refused the request (the message carries its error; a 5xx says it has trouble) |
| `io`, `error` | a file could not be read or written; `xdg-open` failed; anything else |

## What is kept on this computer

Nothing. There is no cache, no index and no settings file: every command asks iCloud, and the sign-in is
`icloud-sessiond`'s. A file being attached passes through a private temporary file (mode 600), removed as soon as it
is uploaded; a message written in `$EDITOR` is in one likewise, removed when the editor closes. The only files left
are those you ask for: `attachment export` and `export -o`.

## Limits

- Missing, next to icloud.com's Mail: mailboxes other than the Inbox, the Archive, Sent and Drafts (your own folders,
  Junk, the Trash and VIP are not listed or searched, and a thread cannot be moved to a folder of yours); flags;
  marking or moving one message of a thread (iCloud's web service works on the thread), and forwarding any but its
  latest message; formatted text,
  signatures and pictures in the text of what is written here (plain text only, though a draft written in iCloud
  Mail keeps its formatting until its text is replaced); Hide My Email, Mail Drop, send later and undo send; rules,
  automatic replies and the other settings; restoring from the Trash, emptying it, and deleting for good.
- A draft that shows a picture in its text cannot be changed here (`usage`): change it in iCloud Mail. One of two
  drafts answering the same thread cannot be deleted alone (`usage`): iCloud moves a conversation's drafts together.
- A list is at most 200 threads a mailbox a request (page with `--page-token` or `--before`), `draft list` the newest 50
  drafts. Attachments are 14 MB in all a message. A file or message above 64 MB is not downloaded.
- A search narrowed by several refinements, `--none` or `--attachment` looks at the newest 200 threads each request
  finds in a mailbox.
- No offline use: without a network a command fails and says so; nothing is queued.
- Without the icloud-mail package, `open` opens icloud.com's Mail, not the one thread or draft.
- The window has what the command has, and no more: no flags, folders of your own, Junk, Trash or VIP; a
  conversation is marked read or unread whole; the Bcc of what you write is the command's alone (`send --bcc`,
  `draft add --bcc`); and no notifications of new mail (`icloud mail watch` is there for a program to make them).
- `watch` looks at the Inbox when iCloud's push says Mail changed (the WebSocket icloud.com keeps open, at
  `websocket.push.apple.com`, registered for the account as a browser tab registers), and every 15 minutes besides
  in case a push was lost. Push says only that something changed, so each look still asks for the Inbox. When push
  cannot be had (no network, a refused registration) it says so once on stderr, looks every `--interval` seconds,
  and keeps trying push, at most every five minutes. It follows threads, so a thread is printed again when more mail comes into it, your own reply included if iCloud
  counts it into the thread's time.
- Never saved on this computer: mail, attachments (but those you save), addresses, Apple's password or the session's
  cookies.
- Still arriving: nothing is planned beyond the above.
- The web service is Apple's own and not documented: a change on Apple's side can break a command until it is
  followed here.
