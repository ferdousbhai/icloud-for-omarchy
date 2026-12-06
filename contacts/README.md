# iCloud Contacts: `icloud contacts`

iCloud Contacts on Omarchy from the command line, for a person at a terminal and for an agent that works through a
shell. It reads and changes the contacts of the Apple account `icloud auth` is signed in to, as icloud.com's own
Contacts does. There is no window. It is a part of the one `icloud` command, installed with the suite: see the
[repository's README](../README.md).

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
icloud contacts open ANN-LEE               # icloud.com's Contacts in the browser, for a contact by its ID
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
| `open CONTACT_ID` | `{id, url, opened: true}` |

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
sent it, and the tokens iCloud's writes carry. It is a cache: a fetch replaces it, and deleting it loses nothing. No
password, cookie or session is in it; the sign-in is `icloud auth`'s.

## Limits

- Missing: photos (a card's photo is kept when the card is edited, but not shown, set or exported), groups and
  lists, social profiles, related names and dates other than the
  birthday (kept, not shown), importing a vCard, merging duplicates, and choosing the "me" card (set My Card on an
  Apple device).
- Deleting cannot be undone from here: iCloud has no Recently Deleted for contacts, only icloud.com's Data Recovery.
- No offline changes: a change made without a network fails and says so; nothing is queued.
- `open` opens icloud.com's Contacts, not the one contact: icloud.com has no address for a single card that this
  tool knows of.
- Never saved: Apple's password, the session's cookies, or anything outside the cache above.
- Still arriving: nothing is planned beyond the above; `watch` does not exist, since iCloud Contacts has no event an
  agent waits for.
- The web service is Apple's own and not documented: a change on Apple's side can break a command until it is
  followed here.

Ported from the iCloud half of [Cloud Contacts](https://github.com/ferdousbhai/cloud-contacts) 0.5.5.
