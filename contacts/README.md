# Contacts (icloud-contacts)

GTK4 iCloud Contacts window (`icloud-contacts`, launcher entry **Contacts**) and headless CLI (`icloud contacts`, in the `icloud` package). Speaks only to icloud.com's Contacts web service via the shared `icloud auth` session.

![The Contacts window: the list with its search on the left, a contact's card on the right](../docs/screenshots/contacts.png)

## Install

```bash
sudo bash -c 'f=$(mktemp) && trap "rm -f $f" EXIT &&
  curl -fsSLo "$f" https://github.com/ferdousbhai/icloud-for-omarchy/releases/download/v0.23.1/install.sh &&
  echo "2240b11d90239bf7d1d59ccc5bef34621121b7e0dcfbee5adf3c4e93f16de217  $f" | sha256sum -c && bash "$f" icloud-contacts'
```

See the root [README](../README.md#install) for installer details and uninstalling. Launch via **Contacts** or `icloud contacts open`.

## The window

- Left pane lists contacts by last name with instant search (`Ctrl+F` matches name, company, email, or phone digits; `Enter` opens the first match). Collapses to single-pane on narrow windows (`Escape` returns to the list).
- Card view copies phone/address on click, opens `mailto:` for email, and opens URLs in the browser.
- `New Contact` (`Ctrl+N`) and `Edit` (`Ctrl+E`) validate live and prompt on close with unsaved input. `Export as vCard` / `Export All as vCard` write vCard 3.0.
- Fetches on launch, every 5 minutes on screen, and on `Ctrl+R`. Changes go straight to iCloud (no offline queue). `icloud contacts open ID` focuses the window on that contact.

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

## Command line

```sh
icloud contacts list [QUERY]               # fetch and list by last name (filter by name/company/email/phone digits)
icloud contacts search QUERY               # paged search
icloud contacts show "Ann Lee"             # by ID, exact name, unique substring, email, phone digits, or `me`
icloud contacts add --first Dee --last Park --phone work=+15550100 --email dee@example.com
icloud contacts edit "Dee Park" --company Acme --remove-phone +15550100 --phone +15550111
icloud contacts edit "Dee Park" --address "work=1 Main St;Springfield;IL;62701;USA"  # replaces all addresses
icloud contacts delete "Dee Park" --yes    # permanent across all devices
icloud contacts export -o contacts.vcf     # vCard 3.0 (all or named contacts; atomic file replace)
icloud contacts sync [--dir ~/Contacts/iCloud] [--no-mirror]  # refresh local cache + 1-way Markdown mirror
icloud contacts status                     # sign-in state and cached count
icloud contacts open [CONTACT_ID]          # open Contacts window (optionally at ID)
```

Read commands fetch all contacts in one request into `~/.local/share/icloud-contacts/cache.json` (pass `--cached` for offline re-reads, or `--data-dir DIR` to relocate). `icloud contacts sync` also writes a 1-way per-contact Markdown mirror (`<slug>-<shortid>.md` + `_status.json`, dirs `0700`, files `0600`, pruning deleted contacts) into `~/Contacts/iCloud` (or `--dir`; pass `--no-mirror` to skip). Edits merge per field on HTTP 412 etag conflicts, retry expired tokens (HTTP 420), and echo unshown card fields (photo, social profiles, related names, extra dates) untouched.

Full output/error contract and JSON schema: [docs/CLI.md](../docs/CLI.md). `list`, `search`, `show`, and named `export` to stdout emit `contacts:<id>` lines when `GHOST_SOURCES` is set.

## Limits

- **Missing:** contact photos (preserved on edit, not shown/set/exported), groups/lists, social profiles, related names, non-birthday dates (preserved, not shown), vCard import, duplicate merge, and setting "My Card". Window omits middle name and department (supported by CLI).
- **Permanent delete:** iCloud has no Recently Deleted for contacts (recovery requires icloud.com Data Recovery).
- **No offline queue / no `watch`:** writes fail when offline.
- **Local state:** `~/.local/share/icloud-contacts/cache.json` and 1-way Markdown mirror in `~/Contacts/iCloud` (safe to delete; holds no password or cookies).
- **Undocumented Apple API:** upstream changes can break endpoints until updated.

## Development

`src/bin/app/` is the GTK4 window (default `ui` feature, disabled by `cli/`); `src/draft.rs` holds GUI-free validation tested headlessly. Run QA with `bin/qa contacts` against `examples/fake_contacts.rs` (`docs/screenshots/contacts.png` comes from `dev/qa/contacts.jsonl`).
