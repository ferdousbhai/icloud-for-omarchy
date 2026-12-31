# Calendar (icloud-calendar)

GTK4 iCloud Calendar window (`icloud-calendar`, launcher entry **Calendar**), 1-minute alert notification timer, and headless CLI (`icloud calendar`, in the `icloud` package). Speaks only to icloud.com's calendar web service via the shared `icloud auth` session.

Installed with the suite; see the root [README](../README.md#install).

## The window

Launch via `icloud calendar open` (or `icloud calendar open ID` to jump to one event; clicking a notification runs this). Built with GTK4 + `omui` (no libadwaita).

- **Views:** Month, Week, Day, and 14-day Agenda (saved across restarts). Week start follows `LC_TIME`. Month cells show up to 3 events plus `+N more`.
- **Sidebar:** search box (1 year back to 1 year ahead, upcoming first), per-calendar visibility toggles (persisted; locked icon = read-only), and mini-month picker. Collapses automatically on narrow windows.
- **Event dialog:** displays schedule, calendar, location, notes, repeat rule, alerts, attendees/RSVPs, and link. Edit/Delete are enabled only on non-repeating events in writable calendars. Moving start time preserves duration; closing with unsaved changes prompts.
- **Refresh:** loads on view change, every 5 minutes on screen, and on `r` / `Ctrl+R`. Nothing is cached offline.

### Keyboard shortcuts

| Key | Does |
|---|---|
| `h` / `Left`, `l` / `Right` | Previous / next day, week, month, or 2 weeks |
| `t` | Today |
| `d` / `w` / `m` / `a` | Day, Week, Month, or Agenda view |
| `n` / `Ctrl+N` | New event |
| `r` / `Ctrl+R` / `F5` | Refresh from iCloud |
| `/` / `Ctrl+F` | Search |
| `Alt+E` / `Alt+D` / `Alt+S` / `Escape` | Dialog: edit, delete, save, close |
| `Ctrl+W` / `Ctrl+Q` | Close window / Quit |
| `?` / `F1` | Shortcuts overlay (`?` and letters ignored while typing) |

## Notifications

`icloud-calendar-background.timer` (enabled by `icloud-calendar`) runs `icloud calendar background --styled` every minute:

- Refreshes the coming week when cached data is >10 min old, and fetches each event's alerts on first sight and hourly thereafter. State lives in `~/.local/share/icloud-calendar/notify.json` (forgotten 1 day after the event).
- Fires `omarchy-notification-send` (click opens `icloud calendar open ID`) at each iCloud alert, or 10 min before timed events with no alerts (never for alert-less all-day events).
- Missed alerts during sleep fire on wake if the event hasn't started (or <=5 min past start for at-start/post-start alerts). Preview with `icloud calendar background --dry-run`.

## Command line

Events are mirrored as read-only monthly Markdown files in `~/Calendar/iCloud/YYYY-MM.md` (`icloud calendar sync`, refreshed automatically by `icloud calendar background` when `~/Calendar/iCloud` exists) for reading and searching with `rg`. See [docs/CLI.md](../docs/CLI.md) for the full schema, output contract (`--json`, `--quiet`, `--ids-only`, `--count`, `--styled`), and error codes.

```sh
icloud calendar sync [--dir ~/Calendar/iCloud] [--from -30] [--days 211]
icloud calendar calendar list
icloud calendar add [--calendar home] --title Lunch --start "tomorrow 12:30" --length 45m --location "Corner cafe"
icloud calendar edit home/1F2E3D4C-0000-4000-8000-000000000000 --start "2026-10-14 15:00" --location ""
icloud calendar delete home/1F2E3D4C-0000-4000-8000-000000000000 --yes
icloud calendar watch --minutes-before 30,10            # JSONL stream of upcoming timed leads
icloud calendar open [home/1F2E3D4C-0000-4000-8000-000000000000]
```

- **IDs:** calendar IDs come from `calendar list` (`add` defaults to the first writable calendar and accepts calendar names); event IDs are `<calendar>/<event>` (recorded as ``ID: `<calendar>/<event>` `` in `~/Calendar/iCloud/YYYY-MM.md`), and recurring occurrences append `~<start>` (`~20261013T080000Z` UTC or `~20261013` all-day). Always quote IDs.
- **Dates/times:** `DAY` = `YYYY-MM-DD`, `today`, `tomorrow`, `yesterday`, `+N`/`-N`. `WHEN` = `DAY` (all-day), `DAY HH:MM`, `HH:MM` (today), or RFC 3339 in local timezone (`TZ` or system). Lengths: `30m`, `1h30m`, `2d` (max 366d; defaults to 1h or 1d).
- **`sync`:** 1-way monthly read-only Markdown mirror under `~/Calendar/iCloud` (or `--dir`, dirs `0700`, files `0600`, atomic writes): `<YYYY-MM>.md` grouping events chronologically (repeating events marked `(recurring, read-only)`) plus `_status.json`, pruning stale month files outside the synced range (default 30 days back to 180 days ahead). Refreshed automatically every ~10 min by `icloud calendar background` when `~/Calendar/iCloud` exists, over the last `sync`'s window moved to today. Does not write `GHOST_SOURCES`.
- **`watch`:** streams raw JSONL (`{source:"calendar", id, at, from, title, text, event, start, end, location?, minutes_before}`, plus `change:"deleted"` when an upcoming event disappears). Woken by Apple's push WebSocket (+ 15-min poll, or `--interval 60` s without push). Skips all-day events.
- **`open`:** runs `icloud-calendar-app` if installed, else opens `https://www.icloud.com/calendar/` via `xdg-open` (icloud.com has no per-event URL).

## Limits

- **Repeating events are read-only (`read_only`):** listed, searched, and shown per occurrence, but cannot be added, edited, or deleted (icloud.com series mutation protocol is not established).
- **Read-only fields:** attendees/RSVPs, alarms, and links are shown only (cannot invite, RSVP, set alarms, or set URLs; edits preserve existing alarms and attendees). Attachments, travel time, and busy status are unsupported.
- **No calendar management:** cannot create, rename, recolor, share, subscribe to, or delete calendars, nor move events between calendars.
- **Timezone:** writes always use the local machine timezone.
- **Search:** fetches the entire date window (default +/-1 year, max 10 years) and filters locally; does not search attendees.
- **Window & notifications:** lacks time-grid drag/drop, year view, offline cache, snooze, and custom sound/email alerts; alerts >7 days ahead or modified <1 hour before firing may be missed; notifier polls every 10 minutes.
- **Local state:** `~/.local/share/icloud-calendar/notify.json` (notifier), `~/.config/icloud-calendar/window.json` (view + hidden calendars), and optional 1-way Markdown mirror in `~/Calendar/iCloud` (written by `icloud calendar sync`).
- **Undocumented Apple API:** event updates are the least established request (`src/icloud.rs` header); unreadable server shapes fail with `bad_response` instead of guessing.
