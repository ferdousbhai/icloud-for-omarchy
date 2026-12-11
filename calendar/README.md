# iCloud Calendar: the Calendar window and `icloud calendar`

iCloud Calendar on Omarchy: a window (the icloud-calendar package, "Calendar" in the app launcher) that shows
your calendars by day, week, month or a two-week agenda and adds, changes and deletes events; a desktop
notification at each of an event's alerts, window open or not (the same package's timer); and the command
line, `icloud calendar` (in the icloud package): list calendars, read the events of a day, a week or any range,
search them, show one in full, add, change and delete events, and be told as an event comes up, for a person at
a terminal and for a program or an agent that runs commands.

It speaks to icloud.com's own calendar service through the one iCloud sign-in `icloud auth` keeps for every
iCloud tool on this computer: there is no account to link here, no password and no configuration. Signed out,
every command says `sign_in_required`; `icloud auth sign-in` opens the sign-in window.

Installed with the suite, see the repository's README.

## The window

`icloud calendar open` starts it, as the app launcher's "Calendar" does, and `icloud calendar open ID` starts it
at one event (or shows that event in the window already open): what a click on a notification runs. It is GTK 4
with omui's widgets, in Omarchy's current theme and language, and links no libadwaita.

- **Month**, **Week**, **Day** and **Agenda** (fourteen days from the day shown), with the period's name above
  and Back, Today and Ahead beside it. Weeks start on the day the locale's do (`LC_TIME`), in the views as in
  the sidebar's month. An event is a button in its calendar's colour: in a month its title first, with the room,
  and after it the time, short ("9a", or "9:00" where the language's clock runs to 24 hours), left out when
  the days are narrow; in a week, a day or the agenda its time, title, place and calendar. A month's day shows
  three events and "+N more", which goes to that day, as its number does. The view is kept for the next start.
- The sidebar holds a search field, the calendars (each with its colour and a box that shows or hides its events,
  kept for the next start; a lock marks one that takes no events), and a month to pick a day from. A narrow window
  hides it; the header's first button brings it back.
- **Search** looks at every event from a year back to a year ahead with each word in its title, place or
  notes, what is ahead first, as `icloud calendar search` does. Escape ends it.
- **An event** opens in a dialog: when, its calendar, place and notes, and from a read of the event how it
  repeats, its alerts, who is invited and what they answered, and its link. **Edit** and **Delete** are there
  unless the event repeats or its calendar is read-only, which the dialog says.
- **New Event** (`n`, `Ctrl+N`, the header's `+`) and **Edit**: a title, a calendar (a new event's only), all day
  or from a time to a time (a moved start keeps the length), a place and notes. What cannot be read is said in
  the dialog, which keeps the work; closing it with changes asks first. **Delete** asks first.
- Signed out, a banner offers the sign-in. The events are read from iCloud as a period is shown, every five
  minutes while the window is on screen, and after every change; nothing of them is kept.

### Keyboard shortcuts

| Key | Does |
|---|---|
| `h` / `Left`, `l` / `Right` | Back and ahead a day, a week, a month or two weeks |
| `t` | Today |
| `d` / `w` / `m` / `a` | Day, Week, Month or Agenda |
| `n` / `Ctrl+N` | New event |
| `r` / `Ctrl+R` / `F5` | Read the events from iCloud again |
| `/` / `Ctrl+F` | Search |
| `Alt+E` / `Alt+D` / `Alt+S` / `Escape` | In a dialog: edit, delete, save, close |
| `Ctrl+W` | Close the window |
| `Ctrl+Q` | Quit |
| `?` / `F1` | Show every shortcut (`?` and the single letters only outside a text field) |

## Notifications

A systemd user timer, `icloud-calendar-background.timer` (in the icloud-calendar package, on for every user;
the installer starts it at once), runs `icloud calendar background --styled` every minute. It reads the coming
week's events from iCloud when the ones it kept are ten minutes old, and each event's alerts as it first sees
it and every hour after (a failed read keeps what was read before, and the journal says why), then shows a
notification for each alert whose moment has come:

- at each alert the event has in iCloud, as `icloud calendar show` lists them (minutes, hours or days before
  it starts, at the start, or after it);
- ten minutes before a timed event that has no alert (or whose alerts could not be read yet);
- an all-day event at its own alerts (an alert at "9:00 the day before" at 9:00 the day before), and never
  when it has none;
- through Omarchy's own `omarchy-notification-send` (its look, a calendar glyph); a click runs
  `icloud calendar open ID`, which shows the event in the window;
- once for each alert and start: an event moved notifies again at its new time;
- an alert missed while the computer slept is shown on waking if the event has not begun, one at or after the
  start up to five minutes late, and never later.

Between reads it reads only its file, `~/.local/share/icloud-calendar/notify.json` (the coming week's events,
their alerts and the notifications sent). `icloud calendar background --dry-run` says what it would send; it is hidden from
`--help`, as it is the timer's.

## Commands

Every command takes `--json`, `--styled`, `--quiet`, `--ids-only` and `--count` (see "Output").

| Command | What it does |
|---|---|
| `calendar list` | The calendars, by name |
| `list [--from DAY] [--days N]` | Events from a day on: today and the next 6 days unless told otherwise (`--days` 1 to 366) |
| `list --range today` | Today's events (or `--from`'s day) |
| `list --range week [--from DAY]` | The events of the week, Monday to Sunday, a day falls in (default today) |
| `search [WORDS...] [--calendar ID\|NAME] [--since DAY] [--before DAY] [--limit N]` | Events with every word in the title, location or notes |
| `show ID` | One event in full |
| `add --calendar ID --title T --start WHEN [--end WHEN \| --length L] [--location X] [--notes X]` | Add an event |
| `edit ID [--title T] [--start WHEN] [--end WHEN] [--location X] [--notes X]` | Change an event; only what is given changes |
| `delete ID [--yes]` | Delete an event (asks on a terminal, needs `--yes` anywhere else) |
| `watch [--minutes-before M[,M...]] [--since UNIX_MS] [--interval SECONDS] [--max-polls N]` | Print a JSON line as each event reaches its lead time, until stopped |
| `open [ID]` | Open the Calendar window, at the event when given; without the window, iCloud Calendar on the web |

```sh
icloud calendar calendar list
icloud calendar list --from tomorrow --days 3
icloud calendar list --range today
icloud calendar list --range week --from 2026-10-14
icloud calendar search dentist
icloud calendar search lunch sam --since 2026-01-01 --before 2026-07-01
icloud calendar search --calendar Work --since today --limit 50
icloud calendar show home/1F2E3D4C-0000-4000-8000-000000000000
icloud calendar add --calendar home --title Lunch --start "tomorrow 12:30" --length 45m --location "Corner café"
icloud calendar add --calendar home --title "Trade fair" --start 2026-10-20 --end 2026-10-23
icloud calendar edit home/1F2E3D4C-0000-4000-8000-000000000000 --start "2026-10-14 15:00"
icloud calendar edit home/1F2E3D4C-0000-4000-8000-000000000000 --location ""
icloud calendar delete home/1F2E3D4C-0000-4000-8000-000000000000 --yes
icloud calendar watch --minutes-before 30,10
icloud calendar open "$(icloud calendar search dentist --limit 1 --ids-only)"
```

### IDs

A calendar's ID is the one `calendar list` prints (iCloud's own, such as `home`). An event's is
`<calendar>/<event>`, as every listing prints it. A repeating event is listed as its occurrences, and each
occurrence's ID ends in `~<when it starts>` (`~20261013T080000Z` for a timed one, in UTC; `~20261013` for an
all-day one), so each has an ID of its own. Pass an ID as one argument, in quotes: iCloud's own may hold any
character.

### Days and times

A day is `YYYY-MM-DD`, `today`, `tomorrow`, `yesterday`, or `+N` / `-N` days from today. A start or an end is
a day alone (which makes the event all-day), a day and a clock time (`2026-10-09 14:00`, `2026-10-09T14:00`,
`tomorrow 09:30`), a clock time alone (today), or RFC 3339 (`2026-10-09T14:00:00+02:00`). A length is `30m`,
`1h`, `1h30m` or `2d`, 366 days at most. With no end and no length an event is an hour long, or one day.
A new start alone keeps the event's length.

Clock times are read and shown in this computer's time zone: `TZ` when it is set, else the system's. An event
keeps its own zone in iCloud, and an event written here is written in this computer's.

### search

Every word must be in the event's title, location or notes, whatever its case, and a part of a word finds it
too (`dent` finds "Dentist"); no words find every event. It looks from one year back to one year ahead unless
`--since` (the first day) or `--before` (the day after the last) say otherwise, ten years at most, and shows
what is still ahead first, the soonest first, then the past, the latest first. `--limit` is 1 to 500, 20
unless given. `--calendar` takes a calendar's ID or its name.

### delete

Asks before it deletes, at a terminal. Where nobody can be asked (piped, or any of the JSON modes) it refuses
with `usage` unless `--yes` is given.

### watch

Stays running and prints one JSON object a line (no envelope, whatever the output flags) for each timed event
as it comes within `--minutes-before` minutes of its start: 10 unless given, 0 to 10080, and several
(`30,10`) print a line at each, at the moment the lead is reached. `--interval` is the seconds between looks
while iCloud's push cannot be had (60 unless given, 1 to 3600);
`--since` also prints the leads reached since that time, in Unix milliseconds, a day back at most, for events
that have not started; `--max-polls` stops after that many wakes. It keeps the coming day's events in memory
only, and reads them again when iCloud's push (the WebSocket icloud.com keeps open) says the calendar changed,
and every 15 minutes besides; without push, which it says once on stderr, every `--interval`. It shows no notification and changes nothing. All-day events are not
printed, and neither is an event that has started. If the first read fails the command fails with that error;
a later read that fails is a warning on stderr and is tried again at every look.

### open

Starts the Calendar window (`icloud-calendar-app`, in `/usr/lib/icloud-calendar/`), at the event when given an
ID: the window reads it and shows it, or says it cannot. Anything not written as an event's ID is `usage`, and
opens nothing. Where the window is not installed (the icloud package alone), it runs the desktop's `xdg-open` on
`https://www.icloud.com/calendar/` instead: icloud.com has no address for one event, so the page is Calendar's
own, not the event's.

## Output

Text on a terminal; when piped, or with `--json`, the envelope:

```json
{"ok": true, "data": ..., "summary": "3 events in 7 days from 2026-10-12"}
```

`--quiet` prints `data` alone, `--ids-only` one ID a line, `--count` the number of results, `--styled` text
even when piped. They combine: ids-only > count > quiet > json > styled.

| Command | `data` | `--ids-only` | `--count` |
|---|---|---|---|
| `calendar list` | `[Calendar]` | calendar IDs | calendars |
| `list` | `[Event]`, in start order | event IDs | events |
| `search` | `[Event]`, ahead first | event IDs | events shown |
| `show` | `EventDetail` | the event's ID | 1 |
| `add`, `edit`, `delete` | `{"id"}` | the event's ID | 1 |
| `open` | none: the window takes the process's place; without it, `{"id"?, "url", "opened": true}` | the event's ID | 1 |
| `watch` | none: JSON lines | (ignored) | (ignored) |

`Calendar`:

```json
{"id": "home", "name": "Home", "color": "#FF2968", "writable": true}
```

`color` is left out where iCloud gives none. `writable` is false for a calendar that takes no events here
(Birthdays, a subscription).

`Event`:

```json
{
  "id": "home/1F2E3D4C-0000-4000-8000-000000000000",
  "calendar_id": "home",
  "calendar": "Home",
  "color": "#FF2968",
  "title": "Dentist",
  "start": "2026-10-14T10:00:00+01:00",
  "end": "2026-10-14T11:00:00+01:00",
  "all_day": false,
  "location": "Main St",
  "notes": "bring forms",
  "recurring": false
}
```

`start` and `end` are RFC 3339 in this computer's time zone. For an all-day event they are dates
(`"2026-10-16"`), and the end is the day after its last day. `color`, `location` and `notes` are left out when
empty. `recurring` is true for an occurrence of a repeating event.

`EventDetail` is the `Event`, and:

```json
{
  "repeat": "Repeats every week",
  "attendees": [
    {"name": "Mira Okafor", "email": "mira@example.com", "answer": "accepted", "organizer": true},
    {"email": "sam@example.com", "answer": "pending", "organizer": false}
  ],
  "alarms": [{"minutes_before": 30, "how": "message"}],
  "link": "https://example.com/agenda"
}
```

`repeat` is how it repeats in iCloud's own words, or else an iCalendar rule (`FREQ=WEEKLY;INTERVAL=2`); it is
left out for an event that does not repeat. `answer` is `accepted`, `declined`, `tentative` or `pending`.
`minutes_before` is negative for an alarm after the start. `link` is the event's URL field. `attendees` and
`alarms` are always there, empty when there are none.

A line of `watch`:

```json
{"source": "calendar", "id": "home/1F2E…|1791968400|10", "at": 1791967800000, "from": "Home", "title": "Dentist", "text": "Dentist · in 10 min · 10:00–11:00 · Main St · Home", "event": "home/1F2E…", "start": "2026-10-14T09:00:00Z", "end": "2026-10-14T10:00:00Z", "location": "Main St", "minutes_before": 10}
```

`id` is the event, its start and the lead, so a reader can drop a repeat. `at` is when the lead was reached, in
Unix milliseconds; `from` is the calendar; `event` is the ID the other commands take; `start` and `end` are
UTC; `location` is left out when there is none. When an upcoming event disappears on refresh, `watch` prints
`{"source":"calendar","change":"deleted","id","event","at"}`.

### Failures

A failure prints nothing on stdout and exits 1 (success exits 0). On stderr it is one line,
`{"ok":false,"error":{"code","message","hint"?}}`, or `error:` and `hint:` lines in text mode. The `code`
says what failed:

| Code | Meaning |
|---|---|
| `usage` | Bad arguments: a day or time that is none, an end before its start, an ID not written as one, nothing to change, a delete without `--yes` where nobody can be asked |
| `sign_in_required` | Signed out: run `icloud auth sign-in` |
| `session_rejected` | iCloud keeps refusing the session although icloud-sessiond still holds it: sign in again |
| `not_found` | No such event or calendar (deleted elsewhere?) |
| `read_only` | A repeating event, or a calendar that takes no events |
| `conflict` | The event changed elsewhere while it was being saved: read it again and retry |
| `cancelled` | `delete` was not confirmed at the terminal |
| `offline`, `network` | iCloud could not be reached |
| `session_service` | icloud-sessiond could not be reached |
| `keyring_unavailable` | The keyring holding the session is locked |
| `bad_response` | iCloud answered with something this version cannot read |
| `http` | Another HTTP status from iCloud (a 5xx says iCloud has trouble) |
| `error` | Anything else: this computer's time zone unknown, `xdg-open` missing or failing |

## For an agent's harness

Where the environment variable `GHOST_SOURCES` names a file, each event that `list` and
`search` list (`"how": "listed"`, the first 100) and that `show` shows (`"how": "read"`) is a JSON line
added to it: `{"app": "icloud", "id": "calendar:<id>", "how", "title", "from"?, "at"?, "text"?}`, with `from` the
calendar, `at` the start in Unix milliseconds and `text` the location, or else the first words of the notes.
After `calendar:`, the `id` is the one `icloud calendar open ID` takes; the whole is the one `icloud open` takes. A command that adds, changes, deletes, opens, watches or
only counts (`--count`) adds nothing.

## Limits

What icloud.com's Calendar does and this tool does not:

- Repeating events are read-only: they are listed, searched and shown occurrence by occurrence with how they
  repeat, but none can be added, changed or deleted (neither one occurrence nor the series), because how
  icloud.com changes a whole series is not established (`read_only`).
- Invitations: who was invited and what they answered is shown, but nobody can be invited, an invitation
  cannot be answered, and invitations waiting for an answer are not listed.
- Alarms: an event's alarms are shown, none can be set or changed, and an event added here has none. A
  change made here sends the event's alarms and invitees back as they came.
- Other fields: an event's link is shown but cannot be set. Attachments, travel time and whether it shows
  as busy are neither shown nor set, and an event cannot be moved to another calendar.
- Time zones: an event added here is written in this computer's time zone, and one whose time is changed
  here is rewritten in it; a zone cannot be chosen.
- Calendars are listed only: none can be made, renamed, recoloured, shared, subscribed to or deleted.
- Without the window, `open` opens iCloud Calendar's web page, not the single event: icloud.com has no address
  for one event.
- Search reads every event of its window and matches the words here, so a long window is a large read,
  ten years is the most, and attendees are not searched.
- The window and the notifications have the same limits: no repeating event, invitation, alert, calendar
  or move to another calendar can be changed there either. Notifications follow the alerts the event has in
  iCloud, but an alert more than a week before its event is not shown, nor one changed elsewhere less than an
  hour before its moment if it was read before the change; a notification cannot be snoozed, and an alert's
  sound or email is not reproduced. The
  window has no time grid to drag events on, no year view, and shows nothing offline. The bar widget's card
  has a row for Calendar, and names no event.
- Changing an event is the least established request here (one old client is its only source), and what
  an answer of icloud.com looks like is known from other clients' code and a few answers seen. A shape this
  version cannot read is `bad_response`, not a guess.

What is saved on this computer: the notifier's `~/.local/share/icloud-calendar/notify.json` (the next week's
events, their titles, places, calendars and alerts, and which were notified, forgotten a day after),
and the window's `~/.config/icloud-calendar/window.json` (its view and the calendars hidden). Nothing else: no
event cache, so the window and every command ask iCloud at that moment and nothing works offline. `watch` keeps
the coming day's events in memory while it runs. The sign-in is icloud-sessiond's, in the keyring, not this
tool's. One more file is written where a harness names it in `GHOST_SOURCES` (titles, calendar names, and a
location or the first words of the notes of what a command showed).

What is still arriving: a change made on another device is there at the next command, and in the window at its
next read (every five minutes, or `r`); for `watch`, when iCloud's push says so (a lead reached between the change
and the push, a second or so, is said as soon as it is read). The notifier reads every ten minutes, so an event
added or moved less than ten minutes before its lead time may be notified late, or not at all. Writing to repeating events waits on how
icloud.com changes a series being established.
