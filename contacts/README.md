# Contacts (icloud-contacts)

iCloud Contacts on Omarchy: a window to search, read, add, change, delete and export your contacts, and the same
from the command line, `icloud contacts`, for a person at a terminal and for an agent that works through a shell.
Both read and change the contacts of the Apple account `icloud auth` is signed in to, as icloud.com's own Contacts
does. The window is the `icloud-contacts` package; the command is part of the one `icloud` command, which every app
brings: see the [repository's README](../README.md).

![The Contacts window: the list with its search on the left, a contact's card on the right](../docs/screenshots/contacts.png)

## Install

On Omarchy (or any Arch Linux), the installer trusts the package-signing key, adds the signed
`[icloud-for-omarchy]` repository, and installs the app:

```bash
sudo bash -c 'f=$(mktemp) && trap "rm -f $f" EXIT &&
  curl -fsSLo "$f" https://github.com/ferdousbhai/icloud-for-omarchy/releases/download/v0.18.0/install.sh &&
  echo "1c5a98d0d29da5498b092075f3c41d56c62dddeb385d3d5e2318f27dde12485d  $f" | sha256sum -c && bash "$f" icloud-contacts'
```

Root downloads the installer to a file of its own, checks it is the file this page was written for (its SHA-256),
and runs that same file, so nothing unchecked runs as root. Updates arrive with `omarchy update`. Launch
**Contacts** from the app launcher (Super + Space), or run `icloud contacts open`.

## The window

- The list on the left holds every contact, by last name, with the company or **My Card** under the name. Type in
  **Search** (Ctrl+F) to narrow it by name, company, email or (digits) phone number; Enter opens the first match.
- A contact's card shows the name, the job and company, the nickname, phones, emails, web pages, addresses, the
  birthday and the notes. Click a phone number or an address to copy it, an email to write to it in your mail
  program, a web page to open it in the browser.
- **New Contact** (Ctrl+N) and **Edit** (Ctrl+E) open one dialog: first and last name, company, job title, nickname,
  birthday, "Show as Company", phones, emails and web pages with their labels, addresses, and notes. Save is off while
  something in it is not right, with a line that says what. A dialog with typed work asks before it is closed.
- **Delete** asks first, naming the contact. It goes from every device: iCloud has no Recently Deleted for
  contacts.
- **Export as vCard** saves the contact on screen; **Export All as vCard** (the menu) saves every contact, in one
  vCard 3.0 file, where you choose.
- The window fetches the contacts as it opens, every five minutes while it is on screen, and on Ctrl+R. A change
  goes straight to iCloud: without a network it fails and says so, and nothing is queued.
- When nobody is signed in to iCloud, a banner offers **Sign In**.
- In a narrow window the list and the card take turns: Escape goes back to the list.
- The window is in Omarchy's language and follows a switch at once (only English is translated so far); birthdays
  read as the language writes dates. Names and everything else you typed are yours, never translated.
- `icloud contacts open ID` (or `icloud open contacts:ID`) opens the window at that contact, or shows it in the
  window that is already open.

### Keyboard shortcuts

| Key | Does |
|---|---|
| `Ctrl+N` | New contact |
| `Ctrl+E` | Edit the chosen contact |
| `Ctrl+F` | Search |
| `Enter` | In the search, open the first match |
| `Up` / `Down` | The contact above or below in the list |
| `Ctrl+R` / `F5` | Fetch the contacts now |
| `Escape` / `Alt+Left` | In a narrow window, back from a contact to the list |
| `Enter` / `Escape` / `Alt+S` / `Alt+C` | In a dialog: save, cancel (asking first with something typed), save, cancel |
| `Ctrl+W` / `Ctrl+Q` | Close the window |
| `F1` / `Ctrl+?` | Show or hide every shortcut |

## The command line

```sh
icloud contacts list                       # every contact, by last name
icloud contacts list acme                  # those matching a name, company, email or (digits) a phone number
icloud contacts search acme                # the same, paged as every search is
icloud contacts show "Ann Lee"             # one contact in full: by ID, exact name, part of a name, email, phone, or `me`
icloud contacts add --first Dee --last Park --phone work=+15550100 --email dee@example.com
icloud contacts edit "Dee Park" --company Acme --remove-phone +15550100 --phone +15550111
icloud contacts edit "Dee Park" --address "work=1 Main St;Springfield;IL;62701;USA"   # replaces the addresses
icloud contacts delete "Dee Park" --yes    # on every device; asks on a terminal, needs --yes anywhere else
icloud contacts export -o contacts.vcf     # vCard 3.0: every contact, or those named
icloud contacts sync                       # fetch every contact into this computer's cache
icloud contacts status                     # signed in or not, and how many contacts the cache holds
icloud contacts open                      # the Contacts window
icloud contacts open ANN-LEE               # the window, at a contact by its ID
```

Reading commands fetch every contact first (one request; a few thousand cards are a few hundred kilobytes);
`--cached` reads what the last fetch left instead, with no network. A change goes straight to iCloud. An edit names
fields, so a contact another device changed meanwhile keeps that change wherever the edit did not name the same
field, and what this tool does not show of a card (photo, social profiles, related names, dates) is sent back as it
was.

## Output

Text on a terminal; when piped, or with `--json`, the envelope `{"ok":true,"data","summary","meta"?}`. `--quiet`
prints only the data, `--ids-only` the contact ids one a line, `--count` the number of results (`sync`: how many
changed; `status`: how many the cache holds). A failure prints nothing on stdout and exits 1:
`{"ok":false,"error":{"code","message","hint"?}}` on one line of stderr, or `error:`/`hint:` lines in text mode.

| Command | `data` |
|---|---|
| `list [QUERY]`, `search QUERY` | `[contact]` |
| `show CONTACT` | `contact` |
| `add`, `edit` | `{action: "add"\|"edit", contact, warning?}` |
| `delete` | `{action: "delete", contact: {id, name}, warning?}` |
| `export` | `{action: "export", count, file?, vcard?}` (`vcard` when there is no `--output`) |
| `sync` | `{contacts, changed}` |
| `status` | `{signed_in, contacts}` (signed out: the same, exit 1) |
| `open [CONTACT_ID]` | nothing: the window opens, in the command's place (a wrong or unknown ID is `usage` or `not_found`, and opens nothing) |

A `contact` is `{id, name, first, middle, last, nickname, company, job_title, department, is_company, me,
phones: [{label, value}], emails: [{label, value}], urls: [{label, value}], addresses: [{label, street, city, state,
postal_code, country, country_code}], birthday, notes, has_photo}`; a field the card lacks is `null`. `warning` says
that iCloud took the change but this computer's cache could not be updated.

Error codes: `usage`, `ambiguous` (the hint lists the matches with their ids), `not_found`, `cancelled`,
`sign_in_required` and `session_rejected` (run `icloud auth sign-in`), `offline`, `keyring_unavailable`,
`bad_response`, `http`, `error`.

Where `GHOST_SOURCES` names a file, `list`, `search`, `show` and an `export` of named contacts to stdout add one line
for each contact shown: `{app: "icloud", id: "contacts:<id>", how: "listed"|"read", title, from?, text?}` (`from` the
company, `text` the first phone numbers and email addresses). After `contacts:`, the id is the one `icloud contacts open` takes.

## What is kept on this computer

`~/.local/share/icloud-contacts/cache.json` (or `--data-dir DIR`): the contacts as last fetched, each card as iCloud
sent it, and the tokens iCloud's writes carry. The window and the command share it. It is a cache: a fetch replaces
it, and deleting it loses nothing. No password, cookie or session is in it; the sign-in is `icloud auth`'s. An
export is written only where you say.

## Limits

- Missing, in the window and the command: photos (a card's photo is kept when the card is edited, but not shown,
  set or exported), groups and lists, social profiles, related names and dates other than the birthday (kept, not
  shown), importing a vCard, merging duplicates, and choosing the "me" card (set My Card on an Apple device). The
  window does not set a middle name or a department (the command does), and does not call a number: a click copies
  it.
- Deleting cannot be undone from here: iCloud has no Recently Deleted for contacts, only icloud.com's Data Recovery.
- No offline changes: a change made without a network fails and says so; nothing is queued.
- Never saved: Apple's password, the session's cookies, or anything outside the cache above.
- Still arriving: nothing is planned beyond the above; `watch` does not exist, since iCloud Contacts has no event an
  agent waits for.
- The web service is Apple's own and not documented: a change on Apple's side can break a command until it is
  followed here.

Ported from the iCloud half of [Cloud Contacts](https://github.com/ferdousbhai/cloud-contacts) 0.5.5, its window
included.

## Working on it

`src/bin/app/` is the window (GTK 4 on omui, behind the default `ui` feature, which `icloud` turns off), and
`src/draft.rs` the edit dialog's rules, in the library so that they are tested without a display. `dev/qa/*.jsonl`
drive the window on a hidden display against the fake (`bin/qa contacts`); `docs/screenshots/contacts.png` is
`contacts.jsonl`'s card shot, on made-up contacts.
