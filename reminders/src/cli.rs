//! The command line: `icloud-reminders sync` syncs with iCloud and applies
//! the edits made to the Markdown files in `~/Documents/Reminders` at once
//! (the folder's code is [`folder`]; reading and changing reminders is done
//! in those files), `icloud-reminders list` and `show` print the reminders
//! this computer holds, each with the id `open` takes ([`crate::shown`];
//! they read only, and sync nothing), `icloud-reminders done` and `undone`
//! complete and reopen one by that id (the one change made here and not in a
//! file: what the bar widget's card runs), `icloud-reminders background` is what
//! the systemd timer runs, `icloud-reminders leave` hands the folder to Omacloud for good
//! (after which `sync` refuses and `background` notifies from the files
//! alone, [`crate::files`]), and with no command it opens the app. Output
//! follows the shared product contract ([`icloud_session::output`]): text
//! on a terminal, the
//! JSON envelope when piped, `--json`/`--styled`/`--quiet`/`--ids-only`/
//! `--count` to choose.
//!
//! Exit codes are Omarchy's, shared by every iCloud tool (docs/CLI.md,
//! `icloud_session::cli`): 0 ok, 1 any failure, including a `sync` whose
//! folder step reported a problem (with the data). What kind of failure it
//! was is the JSON `code` (`usage`, `sign_in_required`, `not_found`,
//! `offline`, …), so a script needs the exit status alone to know whether a
//! call worked. A failure in a machine mode is
//! `{"ok":false,"error":{"code","message","hint"?}}` on one line of stderr;
//! in text mode `error:`/`hint:` lines on stderr. Stdout holds only results.

use std::path::PathBuf;

use clap::{Parser, Subcommand};
use icloud_app::cli::{no_data_dir, other, session_failure, usage, warn, warning};
use icloud_app::leave::{self, Left};
use icloud_app::sources::{self, How};
use icloud_session::cli::EXIT_ERROR;
use icloud_session::output::{self, CliError, Mode, OutputFlags, Response};
use jiff::tz::TimeZone;
use serde_json::{Value, json};

use crate::cloudkit::{self, SessionTransport};
use crate::due;
use crate::files;
use crate::folder;
use crate::notify;
use crate::service::{self, Service};
use crate::shown::{self, Filter, Shown, Which};
use crate::store::{Cache, Store};
use crate::watch;

const AFTER_HELP: &str = "\
Reminders are read and changed in ~/Documents/Reminders, one Markdown
checklist per list (Work.md): tick a box to complete, untick to reopen,
add a line to add, remove a line to delete (more than 3 lines that are
most of the list are refused and written back) or change its box to [-]
(deleted for sure, however many), indented lines under one
are its notes, and the text after 📅 is its due date (2026-10-10,
\"2026-10-10 17:30\", today, tomorrow, either followed by a time, a time
alone, or +30m, +2h, +3d). After the title a line may have #tags, 🚩 for
flagged and a priority (⏫ high, 🔼 medium, 🔽 low), which change the
reminder, and an indented checkbox under a line is its subtask. A repeat
(🔁 every week), a completion date (✅ 2026-11-14) and a list's sections
(## headings) are shown only. The file name is the list's name: a new file
makes a list (once unchanged for 10 seconds), renaming a file renames its
list, and removing one deletes its list and its reminders (once gone on two
runs at least 50 seconds apart; not when another list file went too, the
folder is empty, or the list is shared: the file is then written back).
Groups, sections, repeats and alerts are made in the app.
A list someone else shared with you has a file too, headed (shared with
you): ticks, new lines and edits are sent, as far as its owner lets you,
but a removed line, or the file removed or renamed, changes nothing of
theirs and is written back (mark a line [-] to delete its reminder).
The timer applies a changed file within a minute; sync applies it now and
reports what it did.

list and show print the reminders this computer holds (as last synced; a
file changed in the last minute may not be in yet), each with an id, and
change nothing: for finding one without reading every file, and for
`icloud-reminders open ID`, which shows that reminder in the window.
done ID completes that reminder in iCloud at once and undone ID reopens
it, without a file being edited; the timer brings the file in step.

A record this version cannot read is skipped, named on stderr (and as
warning in sync's and background's data), and kept as last synced; the
rest syncs.

Output: human-readable text on a terminal, a JSON envelope
{\"ok\":true,\"data\",\"summary\",\"meta\"?} when piped. --json forces the
envelope, --styled text, --quiet prints only the data, --ids-only the ids
(background: the notified reminders'; list, show, done, undone: the
reminders'), --count the number of results (changed records for sync;
notified for background; reminders for list; 1 or 0 changed for done and
undone). Flags combine:
ids-only > count > quiet > json > styled. A failure prints nothing on stdout: it is
{\"ok\":false,\"error\":{\"code\",\"message\",\"hint\"?}} on one line of
stderr, or error:/hint: lines on stderr in text mode.

Exit codes: 0 ok; 1 any failure, or a sync whose folder step reported a
problem (the data says which: folder.restored, folder.warnings). The error's
code says what failed:
  usage                 bad arguments
  sign_in_required      run icloud-session sign-in
  session_rejected      iCloud keeps refusing the session although
                        icloud-sessiond still holds it: sign in again
  left_icloud           the reminders left iCloud on this computer: change
                        the files
  omacloud_missing, omacloud_not_set_up, omacloud_folder_off
                        leave: what Omacloud lacks (the hint names the command)
  not_found             the reminder or list is gone
  read_only             someone else's, shared with you: their list to
                        rename or delete, or shared with you view-only
  offline, keyring_unavailable (unlock the keyring holding the session),
  bad_response (iCloud answered with something unreadable), http (a 5xx
  says iCloud has trouble; a 4xx no hint), error";

#[derive(Parser)]
#[command(
    name = "icloud-reminders",
    version,
    about = "iCloud Reminders from the command line. With no command, opens the app.",
    after_help = AFTER_HELP
)]
struct Args {
    #[command(flatten)]
    out: OutputFlags,
    /// Keep the cache in DIR (default ~/.local/share/icloud-reminders).
    #[arg(long, global = true, value_name = "DIR")]
    data_dir: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Open the Reminders window; with a reminder's id, at that reminder
    ///
    /// With no id it is what running with no command does too. Runs
    /// icloud-reminders-app in this process's place, from
    /// /usr/lib/icloud-reminders/ (or beside this command in a build, or
    /// $ICLOUD_REMINDERS_APP); the desktop entry and a click on a due
    /// reminder's notification run this. Prints nothing; fails, exit 1, only
    /// when the window cannot be started.
    ///
    /// With ID (as list and show give it) the window opens, or the one
    /// already open comes forward, on that reminder's list with the
    /// reminder focused (Show Completed turned on for a completed one). An
    /// ID not written as one is refused (usage) and one no reminder has is
    /// not_found: neither opens a window. Once the reminders left iCloud
    /// the window only says where the files are, and opens as that.
    ///
    /// Examples:
    ///   icloud-reminders open
    ///   icloud-reminders open 1F2E3D4C-0000-4000-8000-000000000000
    #[command(verbatim_doc_comment)]
    Open {
        /// The reminder to show, by the id list and show give.
        #[arg(value_name = "ID")]
        id: Option<String>,
    },
    /// The open reminders this computer holds, soonest due first (undated last)
    ///
    /// Read from what the timer keeps in step with iCloud (the files, once
    /// the reminders left iCloud): no sync, no network, nothing changed.
    /// Subtasks are listed too, each naming its parent. WHEN is a due date
    /// as the files take one (2026-10-10, "2026-10-10 17:30", today,
    /// "tomorrow 9:00", +3d); a reminder with no due date is neither before
    /// nor after one.
    ///
    /// JSON: [{id, title, list, due ("2026-10-10" or "2026-10-10 17:30") |
    /// null, due_at (Unix ms) | null, all_day, priority ("high", "medium",
    /// "low") | null, flagged, tags: [name], notes, subtasks: [{id, title,
    /// done}], parent (id) | null, done}]
    ///
    /// Examples:
    ///   icloud-reminders list
    ///   icloud-reminders list --list Groceries --all
    ///   icloud-reminders list --due-after today --due-before tomorrow
    ///   icloud-reminders list --query "dentist call" --limit 5
    #[command(after_help = AFTER_HELP, verbatim_doc_comment)]
    List {
        /// Only the reminders of this list (its name, case aside).
        #[arg(long, value_name = "NAME")]
        list: Option<String>,
        /// Only completed reminders.
        #[arg(long, conflicts_with = "all")]
        done: bool,
        /// Open and completed reminders.
        #[arg(long)]
        all: bool,
        /// Only reminders due before WHEN.
        #[arg(long, value_name = "WHEN")]
        due_before: Option<String>,
        /// Only reminders due at WHEN or after it.
        #[arg(long, value_name = "WHEN")]
        due_after: Option<String>,
        /// Only flagged reminders.
        #[arg(long)]
        flagged: bool,
        /// Only reminders with each of these words in the title, the notes or a tag.
        #[arg(long, value_name = "WORDS")]
        query: Option<String>,
        /// At most this many.
        #[arg(long, value_name = "N")]
        limit: Option<usize>,
    },
    /// One reminder in full, by the id list gives
    ///
    /// Read as list reads: no sync, nothing changed.
    ///
    /// JSON: the reminder, as in list.
    ///
    /// Examples:
    ///   icloud-reminders show 1F2E3D4C-0000-4000-8000-000000000000
    #[command(after_help = AFTER_HELP, verbatim_doc_comment)]
    Show {
        /// The reminder, by the id list gives.
        #[arg(value_name = "ID")]
        id: String,
    },
    /// Complete one reminder, by the id list gives
    ///
    /// What ticking its box in the window does: one write to iCloud, now.
    /// Its line in ~/Documents/Reminders is ticked by the timer within a
    /// minute. A reminder completed already is left as it is (changed:
    /// false, nothing sent). `undone ID` is the way back. The bar widget's
    /// card runs this for the box beside a due reminder. Once the reminders
    /// left iCloud it is refused (left_icloud): tick the line in the file.
    ///
    /// JSON: {id, title, list, done: true, changed, warning?}
    ///
    /// Examples:
    ///   icloud-reminders done 1F2E3D4C-0000-4000-8000-000000000000
    #[command(after_help = AFTER_HELP, verbatim_doc_comment)]
    Done {
        /// The reminder, by the id list gives.
        #[arg(value_name = "ID")]
        id: String,
    },
    /// Reopen one completed reminder, by the id list gives
    ///
    /// The way back from done: one write to iCloud, now, and none for a
    /// reminder that is open already (changed: false). Its id is the same
    /// as before it was completed; `list --done` names the completed ones.
    ///
    /// JSON: {id, title, list, done: false, changed, warning?}
    ///
    /// Examples:
    ///   icloud-reminders undone 1F2E3D4C-0000-4000-8000-000000000000
    #[command(after_help = AFTER_HELP, verbatim_doc_comment)]
    Undone {
        /// The reminder, by the id list gives.
        #[arg(value_name = "ID")]
        id: String,
    },
    /// Sync with iCloud and apply the files' edits now.
    ///
    /// Fetches what changed in iCloud, then runs the folder step the timer
    /// runs: the edits made to the files in ~/Documents/Reminders are sent
    /// to iCloud and the files rewritten as iCloud has them. Exits 1, with
    /// the data, when that step reported a problem: a file put back because
    /// it no longer listed most of its list (folder.restored), or a warning
    /// (a list that failed, a conflict copy, a removed list file written
    /// back, a new file not made into a list or still settling).
    ///
    /// JSON: {lists, reminders, changed, full, warning?, folder: {added,
    /// edited, deleted, written, restored: [{list, file, kept}], warnings,
    /// lists_created: [name], lists_renamed: [{from, to}], lists_deleted:
    /// [{list, file, reminders}], lists_kept: [{list, file, why}]} | null}
    #[command(after_help = AFTER_HELP)]
    Sync {
        /// Fetch every reminder again, not only the changes.
        #[arg(long)]
        full: bool,
    },
    /// What the systemd timer runs every minute: sync when the last one is
    /// over 4 minutes old, keep ~/Documents/Reminders (the lists as Markdown
    /// checklists) and iCloud in step, then notify about reminders that
    /// just fell due.
    ///
    /// A changed file is sent at once. iCloud stays where the reminders are
    /// kept.
    ///
    /// A sync that cannot run (signed out, offline) is reported and the
    /// notifications still come from the cache; that exits 0.
    ///
    /// JSON: {synced, sync_error, notified: [{id, title}], folder: {added, edited, deleted, written, restored, warnings, lists_created, lists_renamed, lists_deleted, lists_kept} | null, warning?}
    #[command(after_help = AFTER_HELP)]
    Background {
        /// Sync even if the last sync is recent.
        #[arg(long)]
        sync: bool,
    },
    /// Leave iCloud: hand ~/Documents/Reminders to Omacloud for good.
    ///
    /// Needs Omacloud installed, set up and syncing ~/Documents (each
    /// missing step is refused with the command that does it, and nothing
    /// changes). Syncs with iCloud a last time so the files hold every
    /// reminder, then stops talking to iCloud on this computer: the files
    /// are the reminders, Omacloud carries them to your other computers,
    /// and the timer still notifies when one falls due. iCloud keeps its
    /// copy as it was. What a file cannot hold stays behind in iCloud:
    /// alerts, repeats, list colours, groups, sections, sharing, and
    /// reminders completed over a week ago (`lost` counts them; its
    /// `priority` and `flagged` are 0, the files holding both as marks).
    /// Run it on each computer.
    ///
    /// JSON: {folder, left_at, already, omacloud_synced, lost: {completed_long_ago, alerts, priority, flagged, lists_with_colour, shared_lists, groups}}
    #[command(after_help = AFTER_HELP)]
    Leave {
        /// Leave without asking.
        #[arg(long)]
        yes: bool,
    },
    /// Print one JSON object a line as each open reminder falls due, until stopped.
    ///
    /// For a program that reads a pipe: the moment the timer would show a
    /// notification. It only reads what the timer keeps (the cache, or the
    /// files once the reminders left iCloud): it syncs nothing, shows no
    /// notification and saves nothing. A reminder made or moved into the
    /// past is not printed.
    ///
    /// Each line (JSONL, no envelope): {source: "reminders", id, at (Unix
    /// ms, when it fell due), from (the list), title, text, all_day}
    Watch {
        /// Also print what fell due since this time, in Unix milliseconds (12 hours back at most).
        #[arg(long, value_name = "UNIX_MS")]
        since: Option<i64>,
        /// Seconds between looks.
        #[arg(long, default_value_t = 30, value_name = "SECONDS")]
        interval: u64,
        /// Stop after this many looks (for scripts and tests).
        #[arg(long, value_name = "N")]
        max_polls: Option<u64>,
    },
}

/// The command's own name: what its lines of `GHOST_SOURCES` say, and the app `open` runs.
const NAME: &str = "icloud-reminders";

/// Where a reminder's id comes from.
const ID_HINT: &str = "run `icloud-reminders list` for the ids";

/// A failure: the contract's error object; its process exits 1.
type Failure = CliError;

type Outcome = Result<Response, Failure>;

/// A file of this computer's that cannot be read or written.
fn file(e: std::io::Error) -> Failure {
    other(e.to_string())
}

/// A Reminders failure as the contract's code, message and hint:
/// icloud-session's failures as every iCloud tool reports them.
fn cloud_error(e: cloudkit::Error) -> Failure {
    use cloudkit::Error as C;
    match e {
        C::Session(e) => session_failure(&e),
        C::Gone(_) => CliError::new("not_found", EXIT_ERROR, e.to_string()),
        C::ReadOnly(_) => CliError::new("read_only", EXIT_ERROR, e.to_string()),
        C::CloudKit { .. } | C::Other(_) => other(e.to_string()),
    }
}

/// Runs the command line on the process arguments and returns the exit code.
pub fn run() -> u8 {
    let args = match output::parse::<Args>() {
        Ok(args) => args,
        Err(code) => return code,
    };
    let mode = args.out.mode();
    // Needs no data directory or time zone: the window finds its own.
    if let Command::Open { id: None } = args.command {
        return icloud_app::cli::open_app(NAME).report(mode);
    }
    let transport = SessionTransport::default();
    let result = (|| {
        // The timer runs with no options: only it speaks for the bar widget.
        let bar = args.data_dir.is_none();
        let dir = args.data_dir.or_else(Store::default_dir).ok_or_else(no_data_dir)?;
        let cli = Cli {
            mode,
            bar,
            svc: Service::new(&transport, Store::new(dir)),
            local: due::local_zone().map_err(other)?,
        };
        cli.dispatch(args.command)
    })();
    match result {
        Ok(resp) => resp.print(mode),
        Err(e) => e.report(mode),
    }
}

struct Cli<'a> {
    mode: Mode,
    /// Leave the bar widget its line (`bar.rs`): the reminders kept in the
    /// default data directory, not another one named with `--data-dir`.
    bar: bool,
    svc: Service<'a>,
    local: TimeZone,
}

impl Cli<'_> {
    fn dispatch(&self, command: Command) -> Outcome {
        let left = self.svc.store.left().map_err(file)?;
        match (command, left) {
            // Run before a `Cli` is made (`run`).
            (Command::Open { id: None }, _) => Err(icloud_app::cli::open_app(NAME)),
            (Command::Open { id: Some(id) }, left) => self.open(&id, left.as_ref()),
            (
                Command::List {
                    list,
                    done,
                    all,
                    due_before,
                    due_after,
                    flagged,
                    query,
                    limit,
                },
                left,
            ) => {
                let now = folder::clock().to_zoned(self.local.clone());
                let when = |flag: &str, text: Option<String>| {
                    text.map(|text| {
                        due::parse_when(&text, &now)
                            .map(|d| d.instant(&self.local).as_millisecond())
                            .map_err(|e| usage(format!("--{flag} {e}")))
                    })
                    .transpose()
                };
                let filter = Filter {
                    which: match (done, all) {
                        (_, true) => Which::All,
                        (true, false) => Which::Done,
                        (false, false) => Which::Open,
                    },
                    list,
                    due_before: when("due-before", due_before)?,
                    due_after: when("due-after", due_after)?,
                    flagged,
                    query,
                };
                self.list(&filter, limit, left.as_ref())
            }
            (Command::Show { id }, left) => self.show(&id, left.as_ref()),
            (Command::Done { .. } | Command::Undone { .. }, Some(left)) => Err(leave::left_error("Reminders", &left)),
            (Command::Done { id }, None) => self.tick(&id, true),
            (Command::Undone { id }, None) => self.tick(&id, false),
            (Command::Leave { yes }, left) => self.leave(yes, left),
            (Command::Sync { .. }, Some(left)) => Err(leave::left_error("Reminders", &left)),
            (Command::Background { .. }, Some(left)) => self.background_files(&left.folder),
            (Command::Sync { full }, None) => self.sync(full),
            (Command::Background { sync }, None) => self.background(sync),
            (
                Command::Watch {
                    since,
                    interval,
                    max_polls,
                },
                _,
            ) => self.watch(since, interval, max_polls),
        }
    }

    /// Every reminder this computer holds: the cache's, or the files' once
    /// the reminders left iCloud. Read only: no sync, no lock taken for long.
    fn held(&self, left: Option<&Left>) -> Result<Vec<Shown>, Failure> {
        match left {
            Some(left) => {
                let now = folder::clock().to_zoned(self.local.clone());
                shown::from_files(&left.folder, &now).map_err(file)
            }
            None => Ok(shown::from_cache(&self.svc.store.cache().map_err(file)?, &self.local)),
        }
    }

    /// The reminder `id` names, or why none: an id not written as one is a
    /// usage error, one no reminder has is `not_found`.
    fn held_one(&self, id: &str, left: Option<&Left>) -> Result<Shown, Failure> {
        let written = if left.is_some() {
            shown::valid_file_id(id)
        } else {
            shown::valid_id(id)
        };
        if !written {
            return Err(usage(format!("{id:?} is not a reminder's id")).hint(ID_HINT));
        }
        self.held(left)?
            .into_iter()
            .find(|r| r.id == id)
            .ok_or_else(|| CliError::new("not_found", EXIT_ERROR, format!("no reminder {id}")).hint(ID_HINT))
    }

    /// `list`: see [`Command::List`].
    fn list(&self, filter: &Filter, limit: Option<usize>, left: Option<&Left>) -> Outcome {
        let all = self.held(left)?;
        if let Some(name) = &filter.list
            && !all
                .iter()
                .any(|r| icloud_app::cli::fold(&r.list) == icloud_app::cli::fold(name))
            && !self.has_list(name, left)?
        {
            return Err(
                CliError::new("not_found", EXIT_ERROR, format!("no list named {name:?}"))
                    .hint("the lists are the files in ~/Documents/Reminders, each named after its list"),
            );
        }
        let kept: Vec<&Shown> = all.iter().filter(|r| filter.keeps(r)).collect();
        let total = kept.len();
        let rows: Vec<&Shown> = kept.into_iter().take(limit.unwrap_or(usize::MAX)).collect();
        sources::say(NAME, How::Listed, rows.iter().map(|r| r.source()));
        let summary = if rows.len() < total {
            format!("{} of {total} reminders", rows.len())
        } else if total == 1 {
            "1 reminder".to_owned()
        } else {
            format!("{total} reminders")
        };
        let human = rows.iter().map(|r| r.line()).collect::<Vec<_>>().join("\n");
        Ok(Response::new(&rows, summary)
            .human(human)
            .ids(rows.iter().map(|r| r.id.clone()).collect()))
    }

    /// Whether there is a list named `name` (case aside) that holds no reminder to show it by.
    fn has_list(&self, name: &str, left: Option<&Left>) -> Result<bool, Failure> {
        let name = icloud_app::cli::fold(name);
        Ok(match left {
            Some(left) => files::list_files(&left.folder)
                .map_err(file)?
                .iter()
                .any(|f| icloud_app::cli::fold(f.strip_suffix(".md").unwrap_or(f)) == name),
            None => {
                let cache = self.svc.store.cache().map_err(file)?;
                cache.lists.iter().any(|l| icloud_app::cli::fold(&l.name) == name)
            }
        })
    }

    /// `show`: see [`Command::Show`].
    fn show(&self, id: &str, left: Option<&Left>) -> Outcome {
        let r = self.held_one(id, left)?;
        sources::say(NAME, How::Read, [r.source()]);
        let mut text = vec![
            format!("{} {}", if r.done { "[x]" } else { "[ ]" }, r.title),
            format!("  list:      {}", r.list),
            format!("  id:        {}", r.id),
        ];
        if let Some(due) = &r.due {
            text.push(format!("  due:       {due}"));
        }
        if let Some(priority) = r.priority {
            text.push(format!("  priority:  {priority}"));
        }
        if r.flagged {
            text.push("  flagged".to_owned());
        }
        if !r.tags.is_empty() {
            let tags: Vec<String> = r.tags.iter().map(|t| format!("#{t}")).collect();
            text.push(format!("  tags:      {}", tags.join(" ")));
        }
        if let Some(parent) = &r.parent {
            text.push(format!("  under:     {parent}"));
        }
        for s in &r.subtasks {
            text.push(format!(
                "  {} {}  ({})",
                if s.done { "[x]" } else { "[ ]" },
                s.title,
                s.id
            ));
        }
        if !r.notes.is_empty() {
            text.push(String::new());
            text.extend(r.notes.lines().map(|l| format!("  {l}")));
        }
        Ok(Response::new(&r, format!("{} ({})", r.title, r.list))
            .human(text.join("\n"))
            .ids(vec![r.id.clone()]))
    }

    /// `open ID`: the window at that reminder, in this process's place
    /// ([`Command::Open`]). Returns only to say why not: an id that is none,
    /// a reminder that is gone, or a window that cannot be started.
    fn open(&self, id: &str, left: Option<&Left>) -> Outcome {
        self.held_one(id, left)?;
        Err(match left {
            // The window is then where the files are, and no reminder's.
            Some(_) => icloud_app::cli::open_app(NAME),
            None => icloud_app::cli::open_app_at(NAME, id),
        })
    }

    /// `watch`: each look reads what waits (the files once the reminders
    /// left iCloud, else the cache) and prints what fell due since the last
    /// one, flushed, until the reader is gone.
    fn watch(&self, since: Option<i64>, interval: u64, max_polls: Option<u64>) -> Outcome {
        use std::io::Write;
        if !(1..=3600).contains(&interval) {
            return Err(CliError::new(
                "usage",
                EXIT_ERROR,
                format!("--interval must be 1 to 3600 seconds, not {interval}"),
            ));
        }
        let store = &self.svc.store;
        let mut after = watch::start(since, folder::clock().as_millisecond());
        let mut polls = 0u64;
        loop {
            let now = folder::clock().to_zoned(self.local.clone());
            let now_ms = now.timestamp().as_millisecond();
            let waiting = match store.left().map_err(file)? {
                Some(left) => watch::from_files(&left.folder, &now).map_err(file)?,
                None => watch::from_cache(&store.cache().map_err(file)?, &self.local),
            };
            for line in watch::lines(&waiting, after, now_ms, &self.local) {
                let mut stdout = std::io::stdout().lock();
                let said = serde_json::to_string(&line).unwrap_or_default();
                if writeln!(stdout, "{said}").and_then(|()| stdout.flush()).is_err() {
                    return Ok(Response::silent());
                }
            }
            after = now_ms;
            polls += 1;
            if max_polls.is_some_and(|max| polls >= max) {
                return Ok(Response::silent());
            }
            std::thread::sleep(std::time::Duration::from_secs(interval));
        }
    }

    /// One folder run under its lock: the files' changes to iCloud and
    /// iCloud's state to the files, with the state saved whatever happened.
    /// `None` without a home directory to keep the folder in, or once the
    /// reminders left iCloud (a run that waited for the lock while `leave`
    /// held it).
    fn folder_run(&self) -> Result<Option<folder::Report>, Failure> {
        let store = &self.svc.store;
        let _lock = store.folder_lock().map_err(file)?;
        let Some(dir) = folder::default_dir() else {
            return Ok(None);
        };
        if store.left().map_err(file)?.is_some() {
            return Ok(None);
        }
        let mut state = store.folder().map_err(file)?.unwrap_or_default();
        let now = folder::clock().to_zoned(self.local.clone());
        let result = folder::sync(&self.svc, &dir, &mut state, &now);
        store.save_folder(&state).map_err(file)?;
        Ok(Some(result.map_err(cloud_error)?))
    }

    /// The folder step as the timer runs it: a run that failed is a run
    /// with one warning, and each file put back is told in a notification
    /// (whoever emptied it may be at the phone).
    fn folder_step(&self) -> Option<folder::Report> {
        let report = self.folder_run().unwrap_or_else(|e| {
            Some(folder::Report {
                warnings: vec![e.message],
                ..folder::Report::default()
            })
        });
        for r in report.iter().flat_map(|r| &r.restored) {
            let body = format!(
                "It no longer listed {} reminders, most of the list, so they were put back and none was deleted. To delete that many, use the app.",
                r.kept
            );
            if let Err(e) = notify::send(&format!("Reminders: {} restored", r.file), &body) {
                warning(&format!("could not notify about {}: {e}", r.file));
            }
        }
        for d in report.iter().flat_map(|r| &r.lists_deleted) {
            let headline = format!("Deleted list {} and its {} reminders", d.list, d.reminders);
            let body = format!("Its file {} was removed from the folder.", d.file);
            if let Err(e) = notify::send(&headline, &body) {
                warning(&format!("could not notify about {}: {e}", d.file));
            }
        }
        for k in report.iter().flat_map(|r| &r.lists_kept) {
            let body = format!(
                "It was removed from the folder, but the list {} was not deleted: {}. The file was written back.",
                k.list, k.why
            );
            if let Err(e) = notify::send(&format!("Reminders: {} put back", k.file), &body) {
                warning(&format!("could not notify about {}: {e}", k.file));
            }
        }
        report
    }

    /// `icloud-reminders leave`: see [`Command::Leave`] and
    /// `icloud_app::leave`.
    fn leave(&self, yes: bool, left: Option<Left>) -> Outcome {
        let store = &self.svc.store;
        if let Some(left) = left {
            // Again: the folder goes to Omacloud once more, in case it was
            // not there to take it the first time.
            leave::release(&left.folder).map_err(file)?;
            let synced = omacloud_sync();
            let out = json!({
                "folder": left.folder,
                "left_at": left.at,
                "already": true,
                "omacloud_synced": synced,
                "lost": Value::Null,
            });
            let text = format!(
                "Reminders left iCloud already; Omacloud syncs {}",
                left.folder.display()
            );
            return Ok(Response::new(out, text));
        }
        let dir = folder::default_dir().ok_or_else(|| other("no home directory ($HOME) to keep the reminders in"))?;
        leave::omacloud_ready(&dir)?;
        let lost_now = Lost::of(&self.svc.cache().map_err(cloud_error)?, service::now_ms());
        let question = format!(
            "Leave iCloud? The reminders on this computer become the files in {}, which Omacloud syncs; nothing here talks to iCloud again, and iCloud keeps its copy as it is. {}",
            dir.display(),
            lost_now.sentence()
        );
        leave::confirm(self.mode, yes, "Reminders", &question)?;

        // A last sync: the files hold every reminder as iCloud has it, and
        // the edits made to them are in iCloud too.
        let report = self.svc.sync(false).map_err(cloud_error)?;
        if let Some(w) = report.warning() {
            warning(&w);
        }
        let folder_report = self
            .folder_run()?
            .ok_or_else(|| other("the folder was not written: no home directory"))?;
        let mut trouble: Vec<String> = folder_report.warnings.clone();
        trouble.extend(
            folder_report
                .restored
                .iter()
                .map(|r| format!("{} was put back (it no longer listed most of its list)", r.file)),
        );
        trouble.extend(
            folder_report
                .waiting
                .iter()
                .map(|n| format!("{n} changed in the last {} seconds", folder::SETTLE_MS / 1000)),
        );
        if !trouble.is_empty() {
            return Err(CliError::new(
                "folder_unsettled",
                EXIT_ERROR,
                format!(
                    "the folder is not in step with iCloud yet, so nothing was left: {}",
                    trouble.join("; ")
                ),
            )
            .hint("see to it (or wait a few seconds), then run `icloud-reminders leave` again"));
        }
        let now = folder::clock().to_zoned(self.local.clone());
        let lost = Lost::of(
            &self.svc.cache().map_err(cloud_error)?,
            now.timestamp().as_millisecond(),
        );
        // What waits to fall due now notifies when it does, from the files.
        let items = files::open_due(&dir, &now).map_err(file)?;
        let (_, waiting) = files::due_now(items, &files::Waiting::default(), now.timestamp().as_millisecond());
        let left = {
            // Not while a timer's folder run is under way: it would put the
            // marker back.
            let _folder = store.folder_lock().map_err(file)?;
            let _lock = store.lock().map_err(file)?;
            store.save_waiting(&waiting).map_err(file)?;
            let left = store.save_left(&dir).map_err(file)?;
            leave::release(&dir).map_err(file)?;
            left
        };
        let synced = omacloud_sync();
        let out = json!({
            "folder": dir,
            "left_at": left.at,
            "already": false,
            "omacloud_synced": synced,
            "lost": lost.json(),
        });
        let text = format!(
            "Reminders left iCloud: {} is yours now, synced by Omacloud. Run `icloud-reminders leave` on your other computers too.",
            dir.display()
        );
        Ok(Response::new(out, text))
    }

    /// The timer once the reminders left iCloud: relative due dates in the
    /// files pinned, and the reminders that just fell due notified, from
    /// the files alone.
    fn background_files(&self, dir: &std::path::Path) -> Outcome {
        let store = &self.svc.store;
        let now = folder::clock().to_zoned(self.local.clone());
        let pinned = {
            let _folder = store.folder_lock().map_err(file)?;
            files::pin_folder(dir, &now).map_err(file)?
        };
        let items = files::open_due(dir, &now).map_err(file)?;
        // A file's line has no id a command takes: its title opens the app.
        self.tell_bar(items.iter().map(|r| (None, r.title.as_str(), r.at)), None, &now);
        let _lock = store.lock().map_err(file)?;
        let previous = store.waiting().map_err(file)?;
        let (fire, mut next) = files::due_now(items, &previous, now.timestamp().as_millisecond());
        let mut notified = Vec::new();
        let mut titles = Vec::new();
        for r in fire {
            match notify::send(&r.title, &r.text(&self.local)) {
                Ok(()) => {
                    notified.push(json!({ "list": r.list, "title": r.title }));
                    titles.push(r.title.clone());
                }
                Err(e) => {
                    warning(&format!("could not notify about \"{}\": {e}", r.title));
                    // Try again next minute.
                    next.keys.insert(r.key());
                }
            }
        }
        store.save_waiting(&next).map_err(file)?;
        let count = notified.len();
        let quiet = count == 0 && pinned.is_empty();
        if quiet && self.mode == Mode::Human {
            return Ok(Response::silent());
        }
        let out = json!({
            "synced": false,
            "sync_error": Value::Null,
            "notified": notified,
            "folder": Value::Null,
            "left": true,
            "pinned": pinned,
        });
        let mut text = format!("Notified about {count} reminder(s)");
        if !pinned.is_empty() {
            text.push_str(&format!("; due dates pinned in {}", pinned.join(", ")));
        }
        Ok(Response::new(out, text).ids(titles).count(count))
    }

    /// What the bar widget shows of the reminders, left each minute.
    /// Never worth failing the timer for.
    fn tell_bar<'r>(&self, dated: impl Iterator<Item = crate::bar::Due<'r>>, open: Option<usize>, now: &jiff::Zoned) {
        if self.bar {
            let _ = icloud_app::bar::write("reminders", crate::bar::line(dated, open, now));
        }
    }

    /// [`Cli::tell_bar`] of the cache's open reminders: the timer's line, and `done`'s and `undone`'s.
    fn tell_bar_of(&self, cache: &Cache) {
        let open: Vec<&crate::model::Reminder> = cache.reminders.values().filter(|r| !r.completed).collect();
        self.tell_bar(
            open.iter().filter_map(|r| {
                Some((
                    Some(r.uuid()),
                    r.title.as_str(),
                    r.due.as_ref()?.instant(&self.local).as_millisecond(),
                ))
            }),
            Some(open.len()),
            &jiff::Timestamp::now().to_zoned(self.local.clone()),
        );
    }

    /// `done ID` and `undone ID`: see [`Command::Done`]. One write to iCloud,
    /// as the window's checkbox makes it, and none when the reminder is as
    /// asked already.
    fn tick(&self, id: &str, done: bool) -> Outcome {
        if !shown::valid_id(id) {
            return Err(usage(format!("{id:?} is not a reminder's id")).hint(ID_HINT));
        }
        let cache = self.svc.cache().map_err(cloud_error)?;
        let record = format!("Reminder/{id}");
        let Some(r) = cache.reminders.get(&record) else {
            return Err(CliError::new("not_found", EXIT_ERROR, format!("no reminder {id}")).hint(ID_HINT));
        };
        let list = cache.list(&r.list_id).map(|l| l.name.clone()).unwrap_or_default();
        let (title, changed, warned) = if r.completed == done {
            (r.title.clone(), false, None)
        } else {
            let saved = self
                .svc
                .update(r, &[crate::model::Change::Completed(done)])
                .map_err(cloud_error)?;
            let title = saved.value.map_or_else(|| r.title.clone(), |live| live.title);
            (title, true, saved.warning)
        };
        // The card's line, now: the next minute's would show it due for that long.
        if let Ok(cache) = self.svc.cache() {
            self.tell_bar_of(&cache);
        }
        let mut out = json!({ "id": id, "title": title, "list": list, "done": done, "changed": changed });
        warn(&mut out, warned);
        let text = match (done, changed) {
            (true, true) => format!("Completed \"{title}\""),
            (true, false) => format!("\"{title}\" is completed already"),
            (false, true) => format!("Reopened \"{title}\""),
            (false, false) => format!("\"{title}\" is open already"),
        };
        Ok(Response::new(out, text)
            .ids(vec![id.to_owned()])
            .count(usize::from(changed)))
    }

    fn sync(&self, full: bool) -> Outcome {
        let report = self.svc.sync(full).map_err(cloud_error)?;
        let mut folder_report = self.folder_step();
        // A new file still settling: said here, where someone is waiting
        // for its list, and not by the timer, which makes it a minute later.
        for report in folder_report.iter_mut() {
            for name in std::mem::take(&mut report.waiting) {
                report.warnings.push(format!(
                    "{name}: not read yet, as it changed in the last {} seconds; its list is made once it has not (the timer does so within a minute, or sync again)",
                    folder::SETTLE_MS / 1000
                ));
            }
        }
        let mut out = json!({
            "lists": report.lists,
            "shared_lists": report.shared_lists,
            "reminders": report.reminders,
            "changed": report.changed,
            "full": report.full,
            "folder": folder_report.as_ref().map_or(Value::Null, folder_json),
        });
        warn(&mut out, report.warning());
        let shared = match report.shared_lists {
            0 => String::new(),
            n => format!(" ({n} shared with you)"),
        };
        let mut text = format!(
            "Synced: {} lists{shared}, {} reminders ({} changed{})",
            report.lists,
            report.reminders,
            report.changed,
            if report.full { ", full" } else { "" }
        );
        let mut exit = 0;
        if let Some(f) = &folder_report {
            text.push_str(&format!("; {}", folder_summary(f)));
            for r in &f.restored {
                warning(&format!(
                    "folder: {} no longer listed {} reminders, most of the list: none was deleted and the lines were written back (delete that many in the app, or a few lines at a time)",
                    r.file, r.kept
                ));
            }
            for w in &f.warnings {
                warning(&format!("folder: {w}"));
            }
            if !f.restored.is_empty() || !f.warnings.is_empty() {
                exit = EXIT_ERROR;
            }
        }
        Ok(Response::new(out, text).count(report.changed).exit(exit))
    }

    fn background(&self, force_sync: bool) -> Outcome {
        let store = &self.svc.store;
        let attempt = store.notified().map_err(file)?.sync_attempt_ms;
        let synced_ms = self.svc.cache().map_err(cloud_error)?.synced_ms;
        // The last sync, or the last attempt when that failed.
        let last = synced_ms.max(attempt);
        let stale = last.is_none_or(|ms| service::now_ms() - ms >= service::SYNC_EVERY.as_millis() as i64);
        // A changed file in the folder is sent now, not at the next sync,
        // unless the last sync failed: that waits its turn.
        let last_failed = attempt > synced_ms;
        let pending = match (store.folder().map_err(file)?, folder::default_dir()) {
            (Some(state), Some(dir)) => folder::pending(&state, &dir),
            _ => false,
        };
        let attempted = (force_sync || stale || (pending && !last_failed)).then(service::now_ms);
        let mut synced = false;
        let mut sync_error = None;
        let mut sync_warning = None;
        if attempted.is_some() {
            match self.svc.sync(false) {
                Ok(report) => {
                    synced = true;
                    sync_warning = report.warning();
                }
                Err(e) => {
                    warning(&format!("not synced: {e}"));
                    sync_error = Some(e.to_string());
                }
            }
        }
        // The folder, before the cache is locked for the notifications: its
        // writes lock it themselves. Changed files need the sync just made.
        let folder_report = if synced || !pending { self.folder_step() } else { None };
        let _lock = store.lock().map_err(file)?;
        let cache = store.cache().map_err(file)?;
        let previous = store.notified().map_err(file)?;
        let now = jiff::Timestamp::now();
        self.tell_bar_of(&cache);
        let (fire, mut state) = notify::due_now(&cache, &previous, now, &self.local);
        state.sync_attempt_ms = attempted.or(state.sync_attempt_ms);
        let mut notified = Vec::new();
        let mut ids = Vec::new();
        for r in fire {
            match notify::send(&r.title, &notify::text(r, &cache, &self.local)) {
                Ok(()) => {
                    notified.push(json!({ "id": bare(&r.id), "title": r.title }));
                    ids.push(r.uuid().to_owned());
                }
                Err(e) => {
                    warning(&format!("could not notify about \"{}\": {e}", r.title));
                    // Try again next minute.
                    state.fired.remove(&r.id);
                }
            }
        }
        store
            .save_notified(&state)
            .map_err(|e| other(format!("cannot save notified.json: {e}")))?;
        let count = notified.len();
        let mut out = json!({ "synced": synced, "sync_error": sync_error, "notified": notified });
        warn(&mut out, sync_warning);
        let mut text = format!("Notified about {count} reminder(s)");
        let mut quiet = count == 0;
        out["folder"] = folder_report.as_ref().map_or(Value::Null, folder_json);
        if let Some(report) = folder_report.as_ref().filter(|r| !r.quiet()) {
            for w in &report.warnings {
                warning(&format!("folder: {w}"));
            }
            text.push_str(&format!("; {}", folder_summary(report)));
            quiet = false;
        }
        // The timer runs this every minute in text mode: nothing to say,
        // nothing in the journal.
        if quiet && self.mode == Mode::Human {
            return Ok(Response::silent());
        }
        Ok(Response::new(out, text).ids(ids))
    }
}

/// Asks Omacloud to take the released folder in now; a failure is a
/// warning, as its daemon takes it in at its next sync anyway.
fn omacloud_sync() -> bool {
    match leave::omacloud_sync() {
        Ok(()) => true,
        Err(e) => {
            warning(&format!(
                "Omacloud did not sync yet ({}); it takes the folder in at its next sync",
                e.message
            ));
            false
        }
    }
}

/// What the files cannot hold, which stays behind in iCloud on leaving.
#[derive(Debug, Default, PartialEq, Eq)]
struct Lost {
    completed_long_ago: usize,
    alerts: usize,
    priority: usize,
    flagged: usize,
    lists_with_colour: usize,
    shared_lists: usize,
    groups: usize,
    /// Lists someone else shared with the account: their files stay, as
    /// they were, and no longer change with the owner's list.
    lists_shared_with_you: usize,
}

impl Lost {
    fn of(cache: &Cache, now_ms: i64) -> Lost {
        let own: Vec<_> = cache.lists.iter().filter(|l| l.owner.is_none()).collect();
        let lists: Vec<_> = own.iter().filter(|l| !l.group).collect();
        let mut lost = Lost {
            lists_with_colour: lists.iter().filter(|l| l.color.is_some()).count(),
            shared_lists: lists.iter().filter(|l| l.shared).count(),
            groups: own.iter().filter(|l| l.group).count(),
            lists_shared_with_you: cache.lists.iter().filter(|l| l.owner.is_some()).count(),
            ..Lost::default()
        };
        for r in cache.reminders.values().filter(|r| r.owner.is_none()) {
            if r.completed && r.completed_ms.is_none_or(|ms| now_ms - ms >= folder::KEEP_DONE_MS) {
                lost.completed_long_ago += 1;
                continue;
            }
            lost.alerts += usize::from(r.alarms > 0);
        }
        lost
    }

    fn json(&self) -> Value {
        json!({
            "completed_long_ago": self.completed_long_ago,
            "alerts": self.alerts,
            "priority": self.priority,
            "flagged": self.flagged,
            "lists_with_colour": self.lists_with_colour,
            "shared_lists": self.shared_lists,
            "groups": self.groups,
            "lists_shared_with_you": self.lists_shared_with_you,
        })
    }

    /// The confirmation's sentence on what stays behind.
    fn sentence(&self) -> String {
        let parts: Vec<String> = [
            (self.completed_long_ago, "reminders completed over a week ago"),
            (self.alerts, "reminders' alerts"),
            (self.priority, "priorities"),
            (self.flagged, "flags"),
            (self.lists_with_colour, "list colours"),
            (self.shared_lists, "lists' sharing"),
            (self.groups, "groups"),
            (self.lists_shared_with_you, "lists shared with you"),
        ]
        .into_iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, what)| format!("{n} {what}"))
        .collect();
        let repeats = "repeats and sections, which the files only show";
        if parts.is_empty() {
            format!("The files hold everything but {repeats}.")
        } else {
            format!("Staying behind in iCloud: {}, and {repeats}.", parts.join(", "))
        }
    }
}

/// A folder run as `{added, edited, deleted, written, restored, warnings}`.
fn folder_json(report: &folder::Report) -> Value {
    let restored: Vec<Value> = report
        .restored
        .iter()
        .map(|r| json!({ "list": r.list, "file": r.file, "kept": r.kept }))
        .collect();
    let renamed: Vec<Value> = report
        .lists_renamed
        .iter()
        .map(|(from, to)| json!({ "from": from, "to": to }))
        .collect();
    let deleted: Vec<Value> = report
        .lists_deleted
        .iter()
        .map(|d| json!({ "list": d.list, "file": d.file, "reminders": d.reminders }))
        .collect();
    let kept: Vec<Value> = report
        .lists_kept
        .iter()
        .map(|k| json!({ "list": k.list, "file": k.file, "why": k.why }))
        .collect();
    json!({
        "added": report.added,
        "edited": report.edited,
        "deleted": report.deleted,
        "written": report.written,
        "restored": restored,
        "warnings": report.warnings,
        "lists_created": report.lists_created,
        "lists_renamed": renamed,
        "lists_deleted": deleted,
        "lists_kept": kept,
    })
}

fn folder_summary(report: &folder::Report) -> String {
    let mut text = format!(
        "Folder: {} added, {} edited, {} deleted in iCloud; {} file(s) written",
        report.added,
        report.edited,
        report.deleted,
        report.written.len()
    );
    let (made, renamed, deleted) = (
        report.lists_created.len(),
        report.lists_renamed.len(),
        report.lists_deleted.len(),
    );
    if made + renamed + deleted > 0 {
        text.push_str(&format!("; lists: {made} made, {renamed} renamed, {deleted} deleted"));
    }
    text
}

/// `List/ABC` and `Reminder/ABC` as `ABC`.
fn bare(id: &str) -> &str {
    id.split_once('/').map_or(id, |(_, rest)| rest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cli_definition_is_consistent() {
        use clap::CommandFactory;
        Args::command().debug_assert();
    }

    #[test]
    fn failures_use_the_shared_codes_and_hints_and_all_exit_1() {
        use icloud_session::Error as S;
        let code = |e: cloudkit::Error| {
            let f = cloud_error(e);
            (f.code, f.exit)
        };
        // icloud-session's failures read as in every iCloud tool.
        assert_eq!(code(S::Network("x".into()).into()), ("network".into(), 1));
        let rejected = cloud_error(cloudkit::Error::from(S::Http {
            status: 421,
            body: String::new(),
        }));
        assert_eq!((rejected.code.as_str(), rejected.exit), ("session_rejected", 1));
        assert_eq!(rejected.hint, Some(icloud_app::cli::sign_in_hint()));
        // Reminders' own.
        let refused = cloudkit::Error::CloudKit {
            code: "x".into(),
            reason: "y".into(),
        };
        assert_eq!(code(refused), ("error".into(), 1));
        assert_eq!(code(cloudkit::Error::Gone("x".into())), ("not_found".into(), 1));
        assert_eq!(code(cloudkit::Error::ReadOnly("x".into())), ("read_only".into(), 1));
        assert_eq!(code(cloudkit::Error::Other("x".into())), ("error".into(), 1));
    }
}
