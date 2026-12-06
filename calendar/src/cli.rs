//! The command line: every command, its output in each mode and its failures.
//! (From Cloud Calendar v0.5.0 `crates/cloud-calendar/src/cli.rs` and `main.rs`; what a command showed is said
//! as its `sources.rs` said it, through `icloud_app::sources`.)

use std::io::Write;

use chrono::{DateTime, Utc};
use clap::{Args as ClapArgs, Parser, Subcommand};
use icloud_app::cli::{confirm, other, usage, warning};
use icloud_app::sources::{self, How, Item};
use icloud_session::cli::EXIT_ERROR;
use icloud_session::output::{self, CliError, Mode, OutputFlags, Response, SERVICE_TROUBLE_HINT};
use serde_json::json;

use crate::error::Error;
use crate::icloud::ICloud;
use crate::types::{Event, EventChange, NewEvent, Range, check_span, soonest_first};
use crate::{ids, render, time, watch};

const AFTER_HELP: &str = "\
Events are read from and written to iCloud at once, through the sign-in
icloud-session keeps for every iCloud tool: nothing is kept on this
computer, and there is no account to link.

IDs: a calendar's is the one `calendars` prints, an event's is
<calendar>/<event>, as the listings print it. A repeating event is listed
as its occurrences, each with an ID of its own that ends in ~<when it
starts>; it is only read here (event edit and event delete refuse it:
read_only). Dates are YYYY-MM-DD, today, tomorrow, yesterday, +N or -N
(days from today); a time is a date and HH:MM (\"2026-10-09 14:00\",
\"tomorrow 09:30\"), HH:MM alone (today) or RFC 3339. Clock times are this
computer's (TZ, else the system's time zone); an event keeps its own zone
in iCloud.

Output: human-readable text on a terminal, a JSON envelope
{\"ok\":true,\"data\",\"summary\",\"meta\"?} when piped. --json forces the
envelope, --styled text, --quiet prints only the data, --ids-only the ids
(calendars: the calendars'; agenda, today, week, search, event show, add,
edit, delete and open: the events'), --count the number of results
(calendars or events listed; 1 for one event). Flags combine:
ids-only > count > quiet > json > styled. watch prints JSON lines and no
envelope, whatever the mode. A failure prints nothing on stdout: it is
{\"ok\":false,\"error\":{\"code\",\"message\",\"hint\"?}} on one line of
stderr, or error:/hint: lines on stderr in text mode.

Exit codes: 0 ok; 1 any failure. The error's code says what failed:
  usage                 bad arguments: a date that is none, an end before
                        its start, an ID not written as one, a delete
                        without --yes where nobody can be asked
  sign_in_required      run icloud-session sign-in
  session_rejected      iCloud keeps refusing the session although
                        icloud-sessiond still holds it: sign in again
  not_found             no such event or calendar (deleted elsewhere?)
  read_only             a repeating event, or a calendar that takes no
                        events (Birthdays, a subscription)
  conflict              the event changed elsewhere while it was being
                        saved: read it again and retry
  cancelled             event delete was not confirmed
  offline, network, session_service (icloud-sessiond unreachable),
  keyring_unavailable (unlock the keyring holding the session),
  bad_response (iCloud answered with something unreadable), http (a 5xx
  says iCloud has trouble; a 4xx no hint), error";

#[derive(Parser)]
#[command(
    name = "icloud-calendar",
    version,
    about = "iCloud Calendar from the command line: calendars, events, search, and what is coming up.",
    after_help = AFTER_HELP
)]
struct Args {
    #[command(flatten)]
    out: OutputFlags,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// List the calendars.
    ///
    /// JSON: [{id, name, color?, writable}]
    #[command(after_help = AFTER_HELP)]
    Calendars,
    /// Events from a day on (default: today and the next 6 days).
    ///
    /// JSON: [{id, calendar_id, calendar, color?, title, start, end, all_day, location?, notes?, recurring}],
    /// in start order. start and end are RFC 3339 in this computer's time zone, or dates (YYYY-MM-DD, the end
    /// exclusive) for an all-day event.
    #[command(after_help = AFTER_HELP)]
    Agenda(AgendaArgs),
    /// Today's events.
    ///
    /// JSON: as agenda.
    #[command(after_help = AFTER_HELP)]
    Today,
    /// The events of the week (Monday to Sunday) a day falls in.
    ///
    /// JSON: as agenda.
    #[command(after_help = AFTER_HELP)]
    Week {
        /// Any day of the week (YYYY-MM-DD, today, tomorrow, +N); default today.
        date: Option<String>,
    },
    /// Find events by the words in their title, location or notes.
    ///
    /// Every word given must be in the event's title, location or notes, whatever its case (no words: every
    /// event); a part of a word finds it too (`dent` finds "Dentist"). It looks from one year back to one year
    /// ahead unless --since or --before says otherwise, and shows what is still ahead first, the soonest first,
    /// then the past, the latest first.
    ///
    /// JSON: as agenda, in that order.
    #[command(
        after_help = "EXAMPLES:\n  icloud-calendar search dentist\n  icloud-calendar search lunch sam --since 2026-01-01 --before 2026-07-01\n  icloud-calendar search --calendar Work --since today --limit 50\n  icloud-calendar search standup --ids-only"
    )]
    Search(SearchArgs),
    /// Show one event in full, or add, change or delete one.
    #[command(subcommand)]
    Event(EventCommand),
    /// Print one JSON object a line as each event reaches its lead time, until stopped.
    ///
    /// For a program that reads a pipe: stays running and prints a line for each timed event as it comes within
    /// --minutes-before minutes of its start. It only reads, shows no notification and saves nothing. All-day
    /// events are not printed, and neither is an event that has started.
    ///
    /// Each line (JSONL, no envelope): {source: "calendar", id, at (Unix ms, when the lead was reached), from
    /// (the calendar), title, text, event (the event's ID), start, end (RFC 3339, UTC), location?,
    /// minutes_before}
    #[command(after_help = AFTER_HELP)]
    Watch {
        /// Also print leads reached since this time, in Unix milliseconds, for events that have not started (a day back at most).
        #[arg(long, value_name = "UNIX_MS")]
        since: Option<i64>,
        /// Seconds between looks.
        #[arg(long, default_value_t = 60, value_name = "SECONDS")]
        interval: u64,
        /// Stop after this many looks (for scripts and tests).
        #[arg(long, value_name = "N")]
        max_polls: Option<u64>,
        /// How long before an event starts it is printed, in minutes, 0 to 10080; several (30,10) print it at each.
        #[arg(long, value_name = "MINUTES", value_delimiter = ',', default_values_t = [watch::DEFAULT_LEAD])]
        minutes_before: Vec<u32>,
    },
    /// Open iCloud Calendar on the web, for an event.
    ///
    /// Takes an event's ID, as the listings print it (an occurrence of a repeating event included), and opens
    /// https://www.icloud.com/calendar/ in the desktop's browser (xdg-open): this tool has no window, and
    /// icloud.com has no address for one event. Anything that is not written as an event's ID is a usage error,
    /// and opens nothing.
    ///
    /// JSON: {id, url, opened: true}
    #[command(
        after_help = "EXAMPLES:\n  icloud-calendar open home/1F2E3D4C-0000-4000-8000-000000000000\n  icloud-calendar open \"$(icloud-calendar search dentist --limit 1 --ids-only)\""
    )]
    Open {
        /// The event's ID, as `search`, `agenda`, `today` and `week` print it.
        id: String,
    },
}

#[derive(ClapArgs)]
struct AgendaArgs {
    /// First day (YYYY-MM-DD, today, tomorrow, +N, -N).
    #[arg(long, default_value = "today", allow_hyphen_values = true)]
    from: String,
    /// How many days, 1 to 366.
    #[arg(long, default_value_t = 7)]
    days: u32,
}

#[derive(ClapArgs)]
struct SearchArgs {
    /// Words that must all be in the title, the location or the notes.
    words: Vec<String>,
    /// Only this calendar: its ID or its name (see `icloud-calendar calendars`).
    #[arg(long)]
    calendar: Option<String>,
    /// First day looked at (YYYY-MM-DD, today, tomorrow, +N, -N); default one year back.
    #[arg(long, allow_hyphen_values = true)]
    since: Option<String>,
    /// The day after the last one looked at, in the same form; default one year ahead.
    #[arg(long, allow_hyphen_values = true)]
    before: Option<String>,
    /// How many events to show at most, 1 to 500.
    #[arg(long, default_value_t = 20)]
    limit: usize,
}

#[derive(Subcommand)]
enum EventCommand {
    /// Show one event in full: its calendar, times, repeat rule, location, notes, attendees and their answers, alarms and link.
    ///
    /// By the ID a listing printed for it. The ID of one occurrence of a repeating event shows that occurrence's
    /// own times, with the series' rule.
    ///
    /// JSON: what agenda gives of it, and {repeat?, attendees: [{name?, email?, answer, organizer}],
    /// alarms: [{minutes_before, how?}], link?}
    #[command(
        after_help = "EXAMPLES:\n  icloud-calendar event show home/1F2E3D4C-0000-4000-8000-000000000000\n  icloud-calendar event show \"$(icloud-calendar search dentist --limit 1 --ids-only)\" --json"
    )]
    Show {
        /// The event's ID, as the listings print it.
        id: String,
    },
    /// Add an event. A date alone (2026-10-09) makes it all-day; a time (2026-10-09 14:00) makes it timed.
    ///
    /// JSON: {id}
    #[command(after_help = AFTER_HELP)]
    Add(EventAddArgs),
    /// Change an event; only the options given change. A repeating event can't be changed here.
    ///
    /// JSON: {id}
    #[command(after_help = AFTER_HELP)]
    Edit(EventEditArgs),
    /// Delete an event. A repeating event can't be deleted here.
    ///
    /// JSON: {id}
    #[command(after_help = AFTER_HELP)]
    Delete {
        /// The event's ID, as the listings print it.
        id: String,
        /// Delete without asking.
        #[arg(long)]
        yes: bool,
    },
}

#[derive(ClapArgs)]
struct EventAddArgs {
    /// The calendar's ID (see `icloud-calendar calendars`).
    #[arg(long)]
    calendar: String,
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
    #[arg(long)]
    location: Option<String>,
    #[arg(long)]
    notes: Option<String>,
}

#[derive(ClapArgs)]
struct EventEditArgs {
    /// The event's ID, as the listings print it.
    id: String,
    #[arg(long)]
    title: Option<String>,
    /// New start (keeps the length unless --end is given).
    #[arg(long)]
    start: Option<String>,
    #[arg(long)]
    end: Option<String>,
    /// New location ("" clears it).
    #[arg(long)]
    location: Option<String>,
    /// New notes ("" clears them).
    #[arg(long)]
    notes: Option<String>,
}

/// The command's own name: what its lines of `GHOST_SOURCES` say.
const NAME: &str = "icloud-calendar";

/// What `open` opens: iCloud Calendar on the web, which has no address for one event.
const WEB: &str = "https://www.icloud.com/calendar/";

/// The longest window a search reads, in days: ten years.
const SEARCH_DAYS: i64 = 3660;

type Outcome = Result<Response, CliError>;

/// A calendar failure as the contract's code, message and hint: icloud-session's failures as every iCloud tool
/// reports them.
fn failure(e: Error) -> CliError {
    let message = e.to_string();
    match e {
        Error::Session(e) => output::session_failure(&e),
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
        at: Some(e.start.instant().timestamp_millis()),
        text,
    }
}

fn today() -> chrono::NaiveDate {
    chrono::Local::now().date_naive()
}

/// Runs the command line on the process arguments and returns the exit code.
pub fn run() -> u8 {
    let args = match output::parse::<Args>() {
        Ok(args) => args,
        Err(code) => return code,
    };
    let mode = args.out.mode();
    let cli = Cli {
        mode,
        icloud: ICloud::default(),
    };
    match cli.dispatch(args.command) {
        Ok(resp) => resp.print(mode),
        Err(e) => e.report(mode),
    }
}

struct Cli {
    mode: Mode,
    icloud: ICloud,
}

impl Cli {
    fn dispatch(&self, command: Command) -> Outcome {
        match command {
            Command::Calendars => self.calendars(),
            Command::Agenda(a) => {
                if !(1..=366).contains(&a.days) {
                    return Err(usage(format!("--days must be 1 to 366, not {}", a.days)));
                }
                let from = time::parse_date(&a.from, today()).map_err(failure)?;
                let range = Range::days(from, a.days).map_err(failure)?;
                self.agenda(range, format!("{} days from {from}", a.days))
            }
            Command::Today => {
                let range = Range::days(today(), 1).map_err(failure)?;
                self.agenda(range, format!("today, {}", today()))
            }
            Command::Week { date } => {
                let day = match date {
                    Some(d) => time::parse_date(&d, today()).map_err(failure)?,
                    None => today(),
                };
                let monday = day
                    .checked_sub_days(chrono::Days::new(u64::from(
                        chrono::Datelike::weekday(&day).num_days_from_monday(),
                    )))
                    .ok_or_else(|| usage(format!("the week of {day} is out of range")))?;
                let range = Range::days(monday, 7).map_err(failure)?;
                self.agenda(range, format!("the week of {monday}"))
            }
            Command::Search(a) => self.search(a),
            Command::Event(EventCommand::Show { id }) => self.show(&id),
            Command::Event(EventCommand::Add(a)) => self.add(a),
            Command::Event(EventCommand::Edit(a)) => self.edit(a),
            Command::Event(EventCommand::Delete { id, yes }) => self.delete(&id, yes),
            Command::Watch {
                since,
                interval,
                max_polls,
                minutes_before,
            } => self.watch(since, interval, max_polls, minutes_before),
            Command::Open { id } => open(&id, xdg_open),
        }
    }

    /// Says the events a command showed, unless only their number is printed, which shows none of them.
    fn say(&self, how: How, events: &[Event]) {
        if self.mode != Mode::Count {
            sources::say(NAME, how, events.iter().map(source));
        }
    }

    fn calendars(&self) -> Outcome {
        let list = self.icloud.calendars().map_err(failure)?;
        Ok(Response::new(&list, format!("{} calendars", list.len()))
            .human(render::calendars(&list).trim_end())
            .ids(list.iter().map(|c| c.id.clone()).collect()))
    }

    fn agenda(&self, range: Range, what: String) -> Outcome {
        let events = self.icloud.events(&range).map_err(failure)?;
        self.say(How::Listed, &events);
        Ok(Response::new(&events, format!("{} events in {what}", events.len()))
            .human(render::agenda(&events, &range).trim_end())
            .ids(events.iter().map(|e| e.id.clone()).collect()))
    }

    fn search(&self, a: SearchArgs) -> Outcome {
        if !(1..=500).contains(&a.limit) {
            return Err(usage(format!("--limit must be 1 to 500, not {}", a.limit)));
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
            None => today
                .checked_sub_months(chrono::Months::new(12))
                .ok_or_else(out_of_range)?,
        };
        let before = match &a.before {
            Some(day) => time::parse_date(day, today).map_err(failure)?,
            None => today
                .checked_add_months(chrono::Months::new(12))
                .ok_or_else(out_of_range)?,
        };
        let days = (before - since).num_days();
        if days < 1 {
            return Err(usage(format!(
                "--since ({since}) must be before --before ({before}); give both to look outside the year back and the year ahead"
            )));
        }
        if days > SEARCH_DAYS {
            return Err(usage(format!(
                "{since} to {before} is more than ten years; give a shorter --since and --before"
            )));
        }
        let range = Range::days(since, days as u32).map_err(failure)?;
        // The calendar asked for, by its ID or its name: named wrongly it is a mistake to say, not no events.
        let calendars = match &a.calendar {
            None => None,
            Some(wanted) => {
                let ids: Vec<String> = self
                    .icloud
                    .calendars()
                    .map_err(failure)?
                    .into_iter()
                    .filter(|cal| cal.id == *wanted || cal.name.to_lowercase() == wanted.to_lowercase())
                    .map(|cal| cal.id)
                    .collect();
                if ids.is_empty() {
                    return Err(failure(Error::NotFound(format!(
                        "no calendar \"{wanted}\" (see `icloud-calendar calendars`)"
                    ))));
                }
                Some(ids)
            }
        };
        let mut events = self.icloud.events(&range).map_err(failure)?;
        events.retain(|e| e.has_words(&words) && calendars.as_ref().is_none_or(|ids| ids.contains(&e.calendar_id)));
        soonest_first(&mut events, Utc::now());
        let found = events.len();
        events.truncate(a.limit);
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
        let human = format!("{}{summary}", render::found(&events));
        Ok(Response::new(&events, summary)
            .human(human)
            .ids(events.iter().map(|e| e.id.clone()).collect()))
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
            (None, None) => time::add_length(&start, chrono::Duration::hours(if start.is_date() { 24 } else { 1 })),
        }
        .map_err(failure)?;
        check_span(&start, &end).map_err(failure)?;
        let id = self
            .icloud
            .create(&NewEvent {
                calendar_id: a.calendar,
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
        let end = a
            .end
            .as_deref()
            .map(|s| time::parse_time(s, start.map(|s| s.local_date()).unwrap_or(today)))
            .transpose()
            .map_err(failure)?;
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
        confirm(self.mode, "event delete", yes, "Delete this event from iCloud?")?;
        self.icloud.delete(id).map_err(failure)?;
        Ok(Response::new(json!({ "id": id }), format!("deleted {id}")).ids(vec![id.to_string()]))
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
                DateTime::<Utc>::from_timestamp_millis(ms)
                    .ok_or_else(|| usage(format!("--since must be a time in Unix milliseconds, not {ms}")))
            })
            .transpose()?;
        watch::follow(
            |range| self.icloud.events(range),
            &leads,
            since,
            std::time::Duration::from_secs(interval),
            max_polls,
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
    let opener = "xdg-open";
    let status = std::process::Command::new(opener)
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .status()
        .map_err(|e| other(format!("could not run {opener}: {e}")))?;
    if status.success() {
        Ok(())
    } else {
        Err(other(format!("{opener} {url} failed ({status})")))
    }
}

/// `open`: see [`Command::Open`]. `opener` is the desktop's program for an address, passed in so a test runs
/// without a desktop. Nothing is asked of iCloud: an event deleted since still has an ID written as one.
fn open(id: &str, opener: impl FnOnce(&str) -> Result<(), CliError>) -> Outcome {
    if !ids::is_event_id(id) {
        return Err(usage(format!("`open` takes an event's ID, and {id:?} is not one"))
            .hint("event IDs are <calendar>/<event>, as `icloud-calendar search --ids-only` prints them"));
    }
    opener(WEB)?;
    Ok(
        Response::new(json!({ "id": id, "url": WEB, "opened": true }), format!("opened {WEB}"))
            .ids(vec![id.to_string()]),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Time;

    #[test]
    fn the_arguments_are_well_formed() {
        use clap::CommandFactory;
        Args::command().debug_assert();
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
            start: Time::At(DateTime::from_timestamp_millis(1_760_000_000_000).unwrap()),
            end: Time::At(DateTime::from_timestamp_millis(1_760_003_600_000).unwrap()),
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
        let refused = open("dentist", |_| panic!("nothing is opened for what is no ID")).unwrap_err();
        assert_eq!(refused.code, "usage");
        let mut opened = None;
        open("home/dentist", |url| {
            opened = Some(url.to_string());
            Ok(())
        })
        .unwrap();
        assert_eq!(opened.as_deref(), Some(WEB));
        let failed = open("home/dentist", |_| Err(other("no browser"))).unwrap_err();
        assert_eq!(failed.code, "error");
    }
}
