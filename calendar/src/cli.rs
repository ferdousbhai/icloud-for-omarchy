//! The command line: every command, its output in each mode and its failures.
//! (From Cloud Calendar v0.5.0 `crates/cloud-calendar/src/cli.rs` and `main.rs`; what a command showed is said
//! as its `sources.rs` said it, through `icloud_app::sources`.)

use std::io::Write;
use std::path::PathBuf;

use clap::{Args as ClapArgs, Subcommand, ValueEnum};
use icloud_app::cli::{confirm, other, usage, warning};
use icloud_app::page::Paging;
use icloud_app::sources::{self, How, Item};
use icloud_session::cli::EXIT_ERROR;
use icloud_session::output::{CliError, Mode, Response, SERVICE_TROUBLE_HINT};
use jiff::{SignedDuration, Timestamp, ToSpan};
use serde_json::json;

use crate::error::Error;
use crate::icloud::ICloud;
use crate::types::{Event, EventChange, NewEvent, Range, check_span, soonest_first};
use crate::{ids, mirror, notify, render, time, watch};
use icloud_app::push::{Topic, Waiter};

const AFTER_HELP: &str = "\
Events are read from and written to iCloud at once, through the sign-in
`icloud auth` keeps for every app (`icloud calendar sync` writes a one-way
monthly Markdown mirror under ~/Calendar/iCloud), and there is no account
to link.

IDs: a calendar's is the one `icloud calendar calendar list` prints, an
event's is <calendar>/<event>, as the listings print it. A repeating event
is listed as its occurrences, each with an ID of its own that ends in
~<when it starts>; it is only read here (edit and delete refuse it:
read_only). Dates are YYYY-MM-DD, today, tomorrow, yesterday, +N or -N
(days from today); a time is a date and HH:MM (\"2026-10-09 14:00\",
\"tomorrow 09:30\"), HH:MM alone (today) or RFC 3339. Clock times are this
computer's (TZ, else the system's time zone); an event keeps its own zone
in iCloud. `icloud open calendar:<id>` opens an event.";

/// `icloud calendar`: iCloud Calendar.
#[derive(ClapArgs)]
#[command(
    about = "iCloud Calendar: events, search, and what is coming up",
    long_about = "iCloud Calendar: events, search, and what is coming up. An event is the main thing; the calendars are a noun of their own.",
    after_help = AFTER_HELP
)]
pub struct Cli {
    #[command(subcommand)]
    command: Command,
}

/// The ranges `list --range` names.
#[derive(ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
enum Span {
    /// Today
    Today,
    /// Tomorrow
    Tomorrow,
    /// The week (Monday to Sunday) --from falls in
    Week,
    /// --days days from --from (the default)
    Days,
}

#[derive(Subcommand)]
enum Command {
    /// Events in start order: today and the next 6 days, a day, a week, or any days
    ///
    /// Examples:
    ///   icloud calendar list
    ///   icloud calendar list --range today
    ///   icloud calendar list --range week --from 2026-10-12
    ///   icloud calendar list --from tomorrow --days 3
    #[command(verbatim_doc_comment)]
    List(ListArgs),
    /// Find events by the words in their title, location or notes
    ///
    /// Every word given must be in the event's title, location or notes, whatever its case (no words: every
    /// event); a part of a word finds it too (`dent` finds "Dentist"). It looks from one year back to one year
    /// ahead unless --since or --before says otherwise, and shows what is still ahead first, the soonest first,
    /// then the past, the latest first.
    ///
    /// Examples:
    ///   icloud calendar search dentist
    ///   icloud calendar search lunch sam --since 2026-01-01 --before 2026-07-01
    ///   icloud calendar search --calendar Work --since today --limit 50
    #[command(verbatim_doc_comment)]
    Search(SearchArgs),
    /// Show one event in full: its calendar, times, repeat rule, location, notes, attendees and their answers, alarms and link
    ///
    /// By the ID a listing printed for it. The ID of one occurrence of a repeating event shows that occurrence's
    /// own times, with the series' rule.
    Show {
        /// The event's ID, as the listings print it.
        id: String,
    },
    /// Add an event. A date alone (2026-10-09) makes it all-day; a time (2026-10-09 14:00) makes it timed
    Add(EventAddArgs),
    /// Change an event; only the options given change. A repeating event can't be changed here
    Edit(EventEditArgs),
    /// Delete an event. A repeating event can't be deleted here
    Delete {
        /// The event's ID, as the listings print it.
        id: String,
        /// Delete without asking (required where nobody can be asked).
        #[arg(long, short = 'y')]
        yes: bool,
        /// Say what would be deleted, and delete nothing.
        #[arg(long)]
        dry_run: bool,
    },
    /// Mirror events as monthly read-only Markdown files in a local folder (default ~/Calendar/iCloud)
    ///
    /// One-way mirror: writes `<dir>/<YYYY-MM>.md` grouping events chronologically with date/time, title,
    /// calendar name, location, notes, event ID and `(recurring, read-only)` for repeating events, writes
    /// `<dir>/_status.json`, and prunes stale month files outside the synced range.
    ///
    /// Examples:
    ///   icloud calendar sync
    ///   icloud calendar sync --from 2026-10-01 --days 60
    ///   icloud calendar sync --dir ~/Calendar/iCloud
    #[command(verbatim_doc_comment)]
    Sync(SyncArgs),
    /// Print one JSON object a line as each event reaches its lead time, until stopped
    ///
    /// For a program that reads a pipe: stays running and prints a line for each timed event as it comes within
    /// --minutes-before minutes of its start, at that moment; the events are read again when iCloud's push says
    /// the calendar changed. It only reads, shows no notification and saves nothing. All-day
    /// events are not printed, and neither is an event that has started.
    Watch {
        /// Also print leads reached since this time, in Unix milliseconds, for events that have not started (a day back at most).
        #[arg(long, value_name = "UNIX_MS")]
        since: Option<i64>,
        /// Seconds between looks while iCloud's push is not available (with it, a look every 15 minutes besides).
        #[arg(long, default_value_t = 60, value_name = "SECONDS")]
        interval: u64,
        /// Stop after this many looks (for scripts and tests).
        #[arg(long, value_name = "N")]
        max_polls: Option<u64>,
        /// How long before an event starts it is printed, in minutes, 0 to 10080; several (30,10) print it at each.
        #[arg(long, value_name = "MINUTES", value_delimiter = ',', default_values_t = [watch::DEFAULT_LEAD])]
        minutes_before: Vec<u32>,
    },
    /// Open the Calendar window; with an event's ID, at that event
    ///
    /// Runs icloud-calendar-app in this process's place, from /usr/lib/icloud-calendar/ (or beside this command in a
    /// build, or $ICLOUD_CALENDAR_APP); the desktop entry and a click on an event's notification run this. With ID
    /// (as the listings print it, an occurrence of a repeating event included) the window opens, or the one already
    /// open comes forward, on the day that event starts, with the event shown; nothing is asked of iCloud before. An
    /// ID not written as one is a usage error, and opens nothing. Where the window is not installed (the icloud
    /// package alone, without icloud-calendar) it opens https://www.icloud.com/calendar/ in the desktop's browser
    /// (xdg-open) instead, which has no address for one event.
    ///
    /// Examples:
    ///   icloud calendar open
    ///   icloud calendar open home/1F2E3D4C-0000-4000-8000-000000000000
    #[command(verbatim_doc_comment)]
    Open {
        /// The event to show, by the ID `list` and `search` print.
        #[arg(value_name = "ID")]
        id: Option<String>,
    },
    /// Notify at the alerts of events: what the icloud-calendar package's timer runs every minute
    ///
    /// Reads the next week's events from iCloud at most every ten minutes (or now, with --refresh) and their alerts
    /// every hour, keeps them in ~/.local/share/icloud-calendar/notify.json, and shows a desktop notification at each
    /// alert, once: ten minutes before a timed event that has none, never for an all-day event that has none.
    /// Clicking one opens the event in the window.
    ///
    /// JSON: {refreshed, refresh_error, notified: [{id, title, start}]}
    #[command(hide = true)]
    Background {
        /// Read the events from iCloud now, not only when the kept ones are ten minutes old.
        #[arg(long)]
        refresh: bool,
        /// Print what would run, and do nothing.
        #[arg(long)]
        dry_run: bool,
    },
    /// The calendars themselves
    #[command(subcommand)]
    Calendar(CalendarCommand),
}

#[derive(Subcommand)]
enum CalendarCommand {
    /// List the calendars
    List {
        /// How many calendars a page.
        #[arg(long, short = 'n', default_value_t = 100)]
        limit: usize,
        #[command(flatten)]
        paging: Paging,
    },
}

#[derive(ClapArgs)]
struct ListArgs {
    /// Which days: today, tomorrow, the week of --from, or --days days from --from
    #[arg(long, value_enum, default_value_t = Span::Days)]
    range: Span,
    /// First day, or a day of the week (YYYY-MM-DD, today, tomorrow, +N, -N).
    #[arg(long, default_value = "today", allow_hyphen_values = true)]
    from: String,
    /// How many days, 1 to 3660 (with --range days).
    #[arg(long, default_value_t = 7)]
    days: u32,
    /// How many events a page.
    #[arg(long, short = 'n', default_value_t = 50)]
    limit: usize,
    #[command(flatten)]
    paging: Paging,
}

#[derive(ClapArgs)]
struct SearchArgs {
    /// Words that must all be in the title, the location or the notes.
    words: Vec<String>,
    /// Only this calendar: its ID or its name (see `icloud calendar calendar list`).
    #[arg(long)]
    calendar: Option<String>,
    /// First day looked at (YYYY-MM-DD, today, tomorrow, +N, -N); default one year back.
    #[arg(long, allow_hyphen_values = true)]
    since: Option<String>,
    /// The day after the last one looked at, in the same form; default one year ahead.
    #[arg(long, allow_hyphen_values = true)]
    before: Option<String>,
    /// How many events a page.
    #[arg(long, short = 'n', default_value_t = 20)]
    limit: usize,
    #[command(flatten)]
    paging: Paging,
}

#[derive(ClapArgs)]
struct SyncArgs {
    /// Mirror directory (default ~/Calendar/iCloud).
    #[arg(long, value_name = "PATH")]
    dir: Option<PathBuf>,
    /// First day to sync (YYYY-MM-DD, today, tomorrow, +N, -N; default -30).
    #[arg(long, default_value = mirror::DEFAULT_DAYS_BACK, allow_hyphen_values = true)]
    from: String,
    /// How many days to sync, 1 to 3660 (default 211: 30 days back through 180 days ahead).
    #[arg(long, default_value_t = mirror::DEFAULT_DAYS)]
    days: u32,
    /// Say what would be synced, and change nothing.
    #[arg(long)]
    dry_run: bool,
}

#[derive(ClapArgs)]
struct EventAddArgs {
    /// The calendar's ID or name (see `icloud calendar calendar list`; defaults to the first writable calendar).
    #[arg(long)]
    calendar: Option<String>,
    /// The event's title.
    #[arg(long)]
    title: String,
    /// Start: 2026-10-09 14:00, tomorrow 09:30, 14:00 (today), or a date for all-day.
    #[arg(long)]
    start: String,
    /// End, in the same form (default: an hour later, or one day for all-day).
    #[arg(long, conflicts_with = "length")]
    end: Option<String>,
    /// Length instead of an end: 30m, 1h30m, 2d.
    #[arg(long)]
    length: Option<String>,
    /// Where it is.
    #[arg(long)]
    location: Option<String>,
    /// Its notes.
    #[arg(long)]
    notes: Option<String>,
    /// Say what would be added, and add nothing.
    #[arg(long)]
    dry_run: bool,
}

#[derive(ClapArgs)]
struct EventEditArgs {
    /// The event's ID, as the listings print it.
    id: String,
    /// New title.
    #[arg(long)]
    title: Option<String>,
    /// New start (keeps the length unless --end is given).
    #[arg(long)]
    start: Option<String>,
    /// New end, in the same form.
    #[arg(long)]
    end: Option<String>,
    /// New location ("" clears it).
    #[arg(long)]
    location: Option<String>,
    /// New notes ("" clears them).
    #[arg(long)]
    notes: Option<String>,
    /// Say what would change, and change nothing.
    #[arg(long)]
    dry_run: bool,
}

/// The command's own name: what its lines of `GHOST_SOURCES` say.
const NAME: &str = "calendar";

/// What `open` opens where the window is not installed: iCloud Calendar on the web, which has no address for one
/// event.
const WEB: &str = "https://www.icloud.com/calendar/";

/// The window's package and binary name (`icloud-calendar-app`), for `open`.
const WINDOW: &str = "icloud-calendar";

/// The longest window `list` or `search` reads, in days: ten years.
const MAX_DAYS: u32 = 3660;

type Outcome = Result<Response, CliError>;

/// A calendar failure as the contract's code, message and hint: icloud-session's failures as every iCloud tool
/// reports them.
fn failure(e: Error) -> CliError {
    let message = e.to_string();
    match e {
        Error::Session(e) => icloud_app::cli::session_failure(&e),
        Error::Usage(_) => usage(message),
        Error::NotFound(_) => CliError::new("not_found", EXIT_ERROR, message),
        Error::ReadOnly(_) => CliError::new("read_only", EXIT_ERROR, message),
        Error::Conflict(_) => CliError::new("conflict", EXIT_ERROR, message),
        Error::BadResponse(_) => CliError::new("bad_response", EXIT_ERROR, message).hint(SERVICE_TROUBLE_HINT),
        Error::Other(_) => other(message),
    }
}

/// An event as a line of `GHOST_SOURCES`: its ID (the one `open` takes), its title, its calendar, when it starts
/// and where it is, or else the first words of its notes.
fn source(e: &Event) -> Item {
    let text = [&e.location, &e.notes]
        .into_iter()
        .flatten()
        .find(|text| !text.trim().is_empty())
        .cloned()
        .unwrap_or_default();
    Item {
        id: e.id.clone(),
        title: e.title.clone(),
        from: e.calendar.clone(),
        at: Some(e.start.instant().as_millisecond()),
        text,
    }
}

fn today() -> jiff::civil::Date {
    jiff::ZonedDateTime::now().date()
}

/// Runs `icloud calendar` with what `icloud` parsed, in `mode`, and returns the exit code.
pub fn run(cli: Cli, mode: Mode) -> u8 {
    let ctx = Ctx {
        mode,
        icloud: ICloud::default(),
    };
    match ctx.dispatch(cli.command) {
        Ok(resp) => resp.print(mode),
        Err(e) => e.report(mode),
    }
}

struct Ctx {
    mode: Mode,
    icloud: ICloud,
}

impl Ctx {
    fn dispatch(&self, command: Command) -> Outcome {
        match command {
            Command::Calendar(CalendarCommand::List { limit, paging }) => self.calendars(limit, &paging),
            Command::List(a) => self.list(a),
            Command::Search(a) => self.search(a),
            Command::Show { id } => self.show(&id),
            Command::Add(a) => self.add(a),
            Command::Edit(a) => self.edit(a),
            Command::Delete { id, yes, dry_run: _ } => self.delete(&id, yes),
            Command::Sync(a) => self.sync(a),
            Command::Watch {
                since,
                interval,
                max_polls,
                minutes_before,
            } => self.watch(since, interval, max_polls, minutes_before),
            Command::Open { id } => open(id.as_deref(), window_installed(), window, xdg_open),
            Command::Background { refresh, dry_run: _ } => self.background(refresh),
        }
    }

    /// `list`: the days `--range` names.
    fn list(&self, a: ListArgs) -> Outcome {
        let from = time::parse_date(&a.from, today()).map_err(failure)?;
        let (range, what) = match a.range {
            Span::Today => (Range::days(today(), 1), format!("today, {}", today())),
            Span::Tomorrow => {
                let tomorrow = today().tomorrow().map_err(|_| usage("tomorrow is out of range"))?;
                (Range::days(tomorrow, 1), format!("tomorrow, {tomorrow}"))
            }
            Span::Week => {
                let monday = from
                    .checked_sub(from.weekday().to_monday_zero_offset().days())
                    .map_err(|_| usage(format!("the week of {from} is out of range")))?;
                (Range::days(monday, 7), format!("the week of {monday}"))
            }
            Span::Days => {
                if !(1..=MAX_DAYS).contains(&a.days) {
                    return Err(usage(format!("--days must be 1 to {MAX_DAYS}, not {}", a.days)));
                }
                (Range::days(from, a.days), format!("{} days from {from}", a.days))
            }
        };
        let range = range.map_err(failure)?;
        let events = self.icloud.events(&range).map_err(failure)?;
        let page = a.paging.page(events, a.limit)?;
        let events = &page.items;
        self.say(How::Listed, events);
        let summary = if page.next.is_some() {
            format!("showing {} of {} events in {what}", events.len(), page.total)
        } else {
            format!("{} events in {what}", events.len())
        };
        let mut human = render::agenda(events, &range).trim_end().to_string();
        if let Some(next) = &page.next {
            human.push_str(&format!(
                "\nShowing {} of {} events (pass --page-token {next} for more)",
                events.len(),
                page.total
            ));
        }
        Ok(page.meta(
            Response::new(events, summary)
                .human(human)
                .ids(events.iter().map(|e| e.id.clone()).collect()),
        ))
    }

    /// Says the events a command showed, unless only their number is printed, which shows none of them.
    fn say(&self, how: How, events: &[Event]) {
        if self.mode != Mode::Count {
            sources::say(NAME, how, events.iter().map(source));
        }
    }

    fn calendars(&self, limit: usize, paging: &Paging) -> Outcome {
        let page = paging.page(self.icloud.calendars().map_err(failure)?, limit)?;
        let list = &page.items;
        Ok(page.meta(
            Response::new(list, format!("{} calendars", list.len()))
                .human(render::calendars(list).trim_end())
                .ids(list.iter().map(|c| c.id.clone()).collect()),
        ))
    }

    fn search(&self, a: SearchArgs) -> Outcome {
        if a.limit == 0 {
            return Err(usage("--limit must be at least 1, not 0"));
        }
        let words: Vec<String> = a
            .words
            .iter()
            .flat_map(|w| w.split_whitespace())
            .map(str::to_lowercase)
            .collect();
        let today = today();
        let out_of_range = || usage("a year from today is out of range");
        let since = match &a.since {
            Some(day) => time::parse_date(day, today).map_err(failure)?,
            None => today.checked_sub(12.months()).map_err(|_| out_of_range())?,
        };
        let before = match &a.before {
            Some(day) => time::parse_date(day, today).map_err(failure)?,
            None => today.checked_add(12.months()).map_err(|_| out_of_range())?,
        };
        let days = i64::from((before - since).get_days());
        if days < 1 {
            return Err(usage(format!(
                "--since ({since}) must be before --before ({before}); give both to look outside the year back and the year ahead"
            )));
        }
        if days > i64::from(MAX_DAYS) {
            return Err(usage(format!(
                "{since} to {before} is more than ten years; give a shorter --since and --before"
            )));
        }
        let range = Range::days(since, days as u32).map_err(failure)?;
        // The calendar asked for, by its ID or its name: named wrongly it is a mistake to say, not no events.
        let (all_calendars, calendars) = match &a.calendar {
            None => (None, None),
            Some(wanted) => {
                let all = self.icloud.calendars().map_err(failure)?;
                let ids: Vec<String> = all
                    .iter()
                    .filter(|cal| cal.id == *wanted || cal.name.to_lowercase() == wanted.to_lowercase())
                    .map(|cal| cal.id.clone())
                    .collect();
                if ids.is_empty() {
                    return Err(failure(Error::NotFound(format!(
                        "no calendar \"{wanted}\" (see `icloud calendar calendar list`)"
                    ))));
                }
                (Some(all), Some(ids))
            }
        };
        let mut events = match &all_calendars {
            Some(all) => self.icloud.events_with_calendars(&range, all),
            None => self.icloud.events(&range),
        }
        .map_err(failure)?;
        events.retain(|e| e.has_words(&words) && calendars.as_ref().is_none_or(|ids| ids.contains(&e.calendar_id)));
        soonest_first(&mut events, Timestamp::now());
        let found = events.len();
        let page = a.paging.page(events, a.limit)?;
        let events = page.items.clone();
        let mut summary = if found > events.len() {
            format!("the first {} of {found} events", events.len())
        } else {
            format!("{found} events")
        };
        if !words.is_empty() {
            summary.push_str(&format!(" with \"{}\"", words.join(" ")));
        }
        if let Some(wanted) = &a.calendar {
            summary.push_str(&format!(" in calendar {wanted}"));
        }
        summary.push_str(&format!(" from {since} to {before}"));
        if a.since.is_none() && a.before.is_none() {
            summary.push_str(" (one year back to one year ahead)");
        }
        self.say(How::Listed, &events);
        let mut human = format!("{}{summary}", render::found(&events));
        if let Some(next) = &page.next {
            human.push_str(&format!(
                "\nShowing {} of {found} (pass --page-token {next} for more)",
                events.len()
            ));
        }
        Ok(page.meta(
            Response::new(&events, summary)
                .human(human)
                .ids(events.iter().map(|e| e.id.clone()).collect()),
        ))
    }

    fn show(&self, id: &str) -> Outcome {
        let shown = self.icloud.event(id).map_err(failure)?;
        self.say(How::Read, std::slice::from_ref(&shown.event));
        let summary = format!(
            "\"{}\" ({} – {})",
            shown.event.title, shown.event.start, shown.event.end
        );
        Ok(Response::new(&shown, summary)
            .human(render::event(&shown).trim_end())
            .ids(vec![shown.event.id.clone()]))
    }

    fn add(&self, a: EventAddArgs) -> Outcome {
        let today = today();
        let start = time::parse_time(&a.start, today).map_err(failure)?;
        let end = match (&a.end, &a.length) {
            (Some(e), _) => time::parse_time(e, start.local_date()),
            (None, Some(l)) => time::parse_length(l).and_then(|l| time::add_length(&start, l)),
            (None, None) => time::add_length(&start, SignedDuration::from_hours(if start.is_date() { 24 } else { 1 })),
        }
        .map_err(failure)?;
        check_span(&start, &end).map_err(failure)?;
        let calendar_id = match a.calendar {
            Some(wanted) => {
                if wanted.trim().is_empty() || wanted.contains('/') || wanted == "." || wanted == ".." {
                    return Err(usage(format!(
                        "{wanted:?} isn't a calendar's ID (see `icloud calendar calendar list`)"
                    )));
                }
                let all = self.icloud.calendars().map_err(failure)?;
                if all.iter().any(|c| c.id == wanted) {
                    wanted
                } else {
                    let named: Vec<&crate::types::Calendar> =
                        all.iter().filter(|c| c.name.eq_ignore_ascii_case(&wanted)).collect();
                    match named.as_slice() {
                        [cal] => cal.id.clone(),
                        [] => wanted,
                        many => {
                            let list = many
                                .iter()
                                .map(|c| format!("\n  {}  ({})", c.name, c.id))
                                .collect::<String>();
                            return Err(CliError::new(
                                "ambiguous",
                                EXIT_ERROR,
                                format!("more than one calendar is named {wanted:?}"),
                            )
                            .hint(format!("Try: pass --calendar <id>:{list}")));
                        }
                    }
                }
            }
            None => self
                .icloud
                .calendars()
                .map_err(failure)?
                .into_iter()
                .find(|c| c.writable)
                .map(|c| c.id)
                .ok_or_else(|| {
                    CliError::new("read_only", EXIT_ERROR, "no writable calendar found")
                        .hint("Try: icloud calendar calendar list")
                })?,
        };
        let id = self
            .icloud
            .create(&NewEvent {
                calendar_id,
                title: a.title.clone(),
                start,
                end,
                location: a.location,
                notes: a.notes,
            })
            .map_err(failure)?;
        let summary = format!("added \"{}\" ({start} – {end})", a.title);
        Ok(Response::new(json!({ "id": id }), summary).ids(vec![id]))
    }

    fn edit(&self, a: EventEditArgs) -> Outcome {
        let today = today();
        let start = a
            .start
            .as_deref()
            .map(|s| time::parse_time(s, today))
            .transpose()
            .map_err(failure)?;
        let end = match a.end.as_deref() {
            None => None,
            Some(s) => {
                let base = match start {
                    Some(s) => s.local_date(),
                    None if time::is_clock_only(s) => {
                        self.icloud.event(&a.id).map_err(failure)?.event.start.local_date()
                    }
                    None => today,
                };
                Some(time::parse_time(s, base).map_err(failure)?)
            }
        };
        let change = EventChange {
            title: a.title,
            start,
            end,
            location: a.location,
            notes: a.notes,
        };
        if change.is_empty() {
            return Err(usage(
                "nothing to change: give --title, --start, --end, --location or --notes",
            ));
        }
        let id = self.icloud.update(&a.id, &change).map_err(failure)?;
        Ok(Response::new(json!({ "id": id }), format!("changed {id}")).ids(vec![id]))
    }

    fn delete(&self, id: &str, yes: bool) -> Outcome {
        // What is no event's ID, and an occurrence of a repeating event, are refused before anyone is asked.
        self.icloud.event_ref(id, "delete").map_err(failure)?;
        confirm(
            self.mode,
            "icloud calendar delete",
            yes,
            "Delete this event from iCloud?",
        )?;
        self.icloud.delete(id).map_err(failure)?;
        Ok(Response::new(json!({ "id": id }), format!("deleted {id}")).ids(vec![id.to_string()]))
    }

    fn sync(&self, a: SyncArgs) -> Outcome {
        mirror::sync(
            &self.icloud,
            a.dir.as_deref(),
            &a.from,
            a.days,
            today(),
            MAX_DAYS,
            failure,
        )
    }

    /// `background`: one run of the notifier ([`crate::notify`]). The kept events are read again when stale; a read
    /// that fails keeps them, is said, and is tried again next minute, and what is due from them is still sent. A
    /// notification that could not be shown is tried again next minute.
    fn background(&self, refresh: bool) -> Outcome {
        /// The most events whose alerts one run reads.
        const ALERT_READS: usize = 40;
        let dir = notify::data_dir().ok_or_else(icloud_app::cli::no_data_dir)?;
        let file = |e: std::io::Error| other(e.to_string());
        let _lock = icloud_app::store::lock(&dir, ".lock").map_err(file)?;
        let mut state = notify::load(&dir).map_err(file)?;
        let before = state.clone();
        let now = Timestamp::now();
        let mut refreshed = false;
        let mut refresh_error = None;
        if refresh || notify::stale(&state, now) {
            match self.icloud.events(&notify::span(now)) {
                Ok(events) => {
                    notify::refreshed(&mut state, &events, now);
                    refreshed = true;
                }
                Err(e) => {
                    let e = failure(e);
                    warning(&format!(
                        "the calendar could not be read ({}); trying again next minute",
                        e.message
                    ));
                    refresh_error = Some(e.code);
                }
            }
        }
        // The events' own alerts, read as an event is first kept and again every hour, the soonest first and a few
        // dozen a minute at most; a read that fails leaves an event as it was (a timed one notifies at ten minutes
        // while it has none read) and is tried again in an hour.
        if refresh_error.is_none() {
            let mut stale = notify::alerts_to_read(&state, now);
            stale.sort_by_key(|i| state.upcoming[*i].start);
            for i in stale.into_iter().take(ALERT_READS) {
                let kept = &mut state.upcoming[i];
                match self.icloud.event_alarms(&kept.id) {
                    Ok(alerts) => kept.alerts = Some(alerts),
                    Err(e) => warning(&format!(
                        "the alerts of \"{}\" could not be read ({})",
                        kept.title,
                        failure(e).message
                    )),
                }
                kept.alerts_read = Some(now);
            }
        }
        let mut notified = Vec::new();
        for due in notify::due(&state, now) {
            match notify::send(&due.event, now) {
                Ok(()) => {
                    state.sent.insert(due.key.clone(), due.at);
                    notified.push(due.event);
                }
                Err(e) => warning(&format!("could not notify about \"{}\": {e}", due.event.title)),
            }
        }
        notify::tidy(&mut state, now);
        if state != before {
            notify::save(&dir, &state).map_err(file)?;
        }
        let count = notified.len();
        if count == 0 && self.mode == Mode::Human {
            return Ok(Response::silent());
        }
        let out = json!({
            "refreshed": refreshed,
            "refresh_error": refresh_error,
            "notified": notified
                .iter()
                .map(|e| json!({ "id": e.id, "title": e.title, "start": time::stamp::text(&e.start) }))
                .collect::<Vec<_>>(),
        });
        Ok(Response::new(out, format!("notified about {count} event(s)"))
            .ids(notified.iter().map(|e| e.id.clone()).collect()))
    }

    /// `watch`: follows the calendar and prints each line, flushed, until the reader is gone.
    fn watch(&self, since: Option<i64>, interval: u64, max_polls: Option<u64>, mut leads: Vec<u32>) -> Outcome {
        if !(1..=3600).contains(&interval) {
            return Err(usage(format!("--interval must be 1 to 3600 seconds, not {interval}")));
        }
        if let Some(lead) = leads.iter().find(|lead| **lead > watch::LONGEST_LEAD) {
            return Err(usage(format!(
                "--minutes-before must be 0 to {} minutes, not {lead}",
                watch::LONGEST_LEAD
            )));
        }
        leads.sort_unstable();
        leads.dedup();
        let since = since
            .map(|ms| {
                Timestamp::from_millisecond(ms)
                    .map_err(|_| usage(format!("--since must be a time in Unix milliseconds, not {ms}")))
            })
            .transpose()?;
        // Woken by iCloud's push for Calendar, at each lead, and every --interval while there is no push.
        let clock_offset = icloud_session::mock_url()
            .and_then(|_| std::env::var("ICLOUD_CALENDAR_CLOCK_OFFSET_MS").ok())
            .and_then(|s| s.parse::<i64>().ok())
            .map(jiff::SignedDuration::from_millis)
            .unwrap_or(jiff::SignedDuration::ZERO);
        let now = move || Timestamp::now() + clock_offset;
        let mut waiter = Waiter::new(&[Topic::Calendar], std::time::Duration::from_secs(interval));
        watch::follow(
            |range| self.icloud.events(range),
            &leads,
            since,
            max_polls,
            |next| {
                let until = next.map(|t| {
                    std::time::Instant::now()
                        + std::time::Duration::try_from(t.duration_since(now())).unwrap_or(std::time::Duration::ZERO)
                });
                waiter.wait(until)
            },
            now,
            |line| {
                let mut stdout = std::io::stdout().lock();
                let said = serde_json::to_string(line).unwrap_or_default();
                writeln!(stdout, "{said}").and_then(|()| stdout.flush()).is_ok()
            },
            |e| {
                warning(&format!(
                    "the calendar could not be read ({e}); trying again at every look"
                ))
            },
        )
        .map_err(failure)?;
        Ok(Response::silent())
    }
}

/// The desktop's program for an address (`xdg-open`), which says nothing on this command's stdout.
fn xdg_open(url: &str) -> Result<(), CliError> {
    icloud_app::cli::xdg_open(url)
}

/// The window, at `id` when given, in this process's place: returns only when it could not be started, with why.
fn window(id: Option<&str>) -> CliError {
    match id {
        Some(id) => icloud_app::cli::open_app_at(WINDOW, id),
        None => icloud_app::cli::open_app(WINDOW),
    }
}

/// Whether the window's binary is there to run: the one `$ICLOUD_CALENDAR_APP` names, the package's, or one beside
/// this command; else the web page is opened instead.
fn window_installed() -> bool {
    icloud_app::cli::window_installed(WINDOW)
}

/// `open`: see [`Command::Open`]. `window` runs the window in this process's place and `opener` is the desktop's
/// program for an address, both passed in so a test runs without a desktop. Nothing is asked of iCloud: an event
/// deleted since still has an ID written as one, and the window says so.
fn open(
    id: Option<&str>,
    installed: bool,
    window: impl FnOnce(Option<&str>) -> CliError,
    opener: impl FnOnce(&str) -> Result<(), CliError>,
) -> Outcome {
    if let Some(id) = id
        && !ids::is_event_id(id)
    {
        return Err(usage(format!("`open` takes an event's ID, and {id:?} is not one"))
            .hint("event IDs are <calendar>/<event>, as `icloud calendar search --ids-only` prints them"));
    }
    if installed {
        return Err(window(id));
    }
    opener(WEB)?;
    let data = match id {
        Some(id) => json!({ "id": id, "url": WEB, "opened": true }),
        None => json!({ "url": WEB, "opened": true }),
    };
    Ok(Response::new(data, format!("opened {WEB}")).ids(id.map(str::to_string).into_iter().collect()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Time;

    #[test]
    fn the_arguments_are_well_formed() {
        use clap::Args as _;
        Cli::augment_args(clap::Command::new("calendar")).debug_assert();
    }

    #[test]
    fn failures_have_their_stable_codes() {
        let code = |e: Error| failure(e).code;
        assert_eq!(code(Error::usage("x")), "usage");
        assert_eq!(code(Error::NotFound("x".into())), "not_found");
        assert_eq!(code(Error::ReadOnly("x".into())), "read_only");
        assert_eq!(code(Error::Conflict("x".into())), "conflict");
        assert_eq!(code(Error::Other("x".into())), "error");
        let unreadable = failure(Error::BadResponse("x".into()));
        assert_eq!(
            (unreadable.code.as_str(), unreadable.hint.as_deref()),
            ("bad_response", Some(SERVICE_TROUBLE_HINT))
        );
        assert_eq!(
            code(Error::Session(icloud_session::Error::Offline("x".into()))),
            "offline"
        );
    }

    #[test]
    fn an_event_is_said_with_its_calendar_its_start_and_its_place_or_else_its_notes() {
        let mut e = Event {
            id: "home/dentist".into(),
            calendar_id: "home".into(),
            calendar: "Home".into(),
            color: None,
            title: "Dentist".into(),
            start: Time::At(Timestamp::from_millisecond(1_760_000_000_000).unwrap()),
            end: Time::At(Timestamp::from_millisecond(1_760_003_600_000).unwrap()),
            all_day: false,
            location: Some("12 Harbour St".into()),
            notes: Some("Bring the card".into()),
            recurring: false,
        };
        let said = source(&e);
        assert_eq!(
            said,
            Item {
                id: "home/dentist".into(),
                title: "Dentist".into(),
                from: "Home".into(),
                at: Some(1_760_000_000_000),
                text: "12 Harbour St".into()
            }
        );
        // What a line names an event by is what `open` takes.
        assert!(ids::is_event_id(&said.id));
        e.location = Some("  ".into());
        assert_eq!(source(&e).text, "Bring the card", "notes stand in for a place");
        e.notes = None;
        assert_eq!(source(&e).text, "");
    }

    #[test]
    fn open_checks_the_id_before_anything_is_opened() {
        let never = |_: Option<&str>| -> CliError { panic!("no window for what is no ID") };
        let refused = open(Some("dentist"), true, never, |_| {
            panic!("nothing is opened for what is no ID")
        })
        .unwrap_err();
        assert_eq!(refused.code, "usage");
        // The window, at the event, where it is installed.
        let mut shown = None;
        let failed = open(
            Some("home/dentist"),
            true,
            |id| {
                shown = Some(id.map(str::to_string));
                other("no display")
            },
            |_| panic!("the web is for where there is no window"),
        )
        .unwrap_err();
        assert_eq!(
            (failed.code.as_str(), shown),
            ("error", Some(Some("home/dentist".to_string())))
        );
        // Else iCloud Calendar on the web.
        let mut opened = None;
        open(Some("home/dentist"), false, never, |url| {
            opened = Some(url.to_string());
            Ok(())
        })
        .unwrap();
        assert_eq!(opened.as_deref(), Some(WEB));
        let failed = open(None, false, never, |_| Err(other("no browser"))).unwrap_err();
        assert_eq!(failed.code, "error");
    }
}
