//! `icloud drive <verb>`, as the `icloud` binary (`cli/`) mounts it. iCloud Drive is a folder, so there is nothing here for
//! reading or writing files: `status`, a sync on demand, turning the
//! background service on and off, and `list`, `search`, `show` and `open`, which name
//! the files by their paths below the folder ([`crate::shown`]), say what
//! is here and what is still only in iCloud, and open one in the desktop's
//! program for it. Output follows the shared product
//! contract ([`icloud_session::output`]): text on a terminal, the JSON
//! envelope when piped. Exit codes are Omarchy's, shared by every iCloud
//! tool (docs/CLI.md): 0 ok and 1 any failure, the JSON `code` naming the
//! kind, with the error on stderr so stdout holds only results.

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use clap::Subcommand;
use icloud_app::leave::{self, Left};
use icloud_app::page::Paging;
use icloud_app::sources::{self, How};
use icloud_session::cli::EXIT_ERROR;
use icloud_session::output::{self, CliError, Mode, Response};
use icloud_session::time::rfc3339;
use serde_json::{Value, json};

use crate::engine::{self, Engine, Fetched, Outcome};
use crate::remote::{self, DriveApi, ROOT_ID};
use crate::shown::{self, Shown};
use crate::state::State;
use crate::watch::LocalWatch;

const SERVICE: &str = "icloud-drive.service";
/// The app's name for [`leave`]'s record.
const APP: &str = "icloud-drive";
/// How long the background service rests between periodic remote sync checks.
const INTERVAL: Duration = Duration::from_secs(30);
/// Coalesce window for local `inotify` events before waking a sync pass.
const WATCH_DEBOUNCE: Duration = Duration::from_millis(250);
/// Wait past `plan::SETTLE_NS` (2 s) after local writes so the woken pass syncs immediately.
const WATCH_SETTLE: Duration = Duration::from_millis(2_100);
/// How long `sync` waits for the background service's pass to end.
const SYNC_WAIT: Duration = Duration::from_secs(120);

const AFTER_HELP: &str = "\
iCloud Drive is the folder ~/iCloud Drive: read and write files there with
anything. This command reports on the sync and turns it on and off; list
and show name the files by their paths below the folder and say which are
here and which are still only in iCloud (from the folder and the last
listing of iCloud the sync kept: no network, nothing changed), and open
opens one in the desktop's program for it.

Conflicts keep both files: yours is renamed `name (conflicted copy <host>
<date>).ext` and iCloud's version takes the name. A file removed in iCloud
goes to the trash here; one removed here goes to Recently Deleted in iCloud.
App folders (Pages, Shortcuts), packages and hidden names are not synced.

`leave` hands ~/iCloud Drive to Omacloud for good on this computer: a last
sync, then the folder syncs through Omacloud and nothing here talks to iCloud
Drive again (iCloud keeps its copy as it was). Omacloud must be installed, set
up and syncing the folder (`omacloud folders add ~/'iCloud Drive'`); `--to DIR`
moves the folder into one Omacloud already syncs instead.

Output: text on a terminal, a JSON envelope {\"ok\":true,\"data\",\"summary\"}
when piped. --json forces the envelope, --styled text, --quiet prints only
the data, --ids-only one line per change a sync made (list, search, show,
open: the paths), --count their number. A
failure prints nothing on stdout: it is
{\"ok\":false,\"error\":{\"code\",\"message\",\"hint\"?}} on one line of
stderr, or error:/hint: lines on stderr in text mode.

Exit codes: 0 ok; 1 any failure, a sync that left some items for later, or
status while signed out (the status is printed all the same). The error's
code says what failed:
  usage, too_many_deletions (run `icloud drive sync --yes` after checking
    `icloud drive sync --dry-run`), other_account, other_folder, other_top
  sign_in_required, session_rejected, drive_unavailable
  left_icloud (sync, start or leave after leaving); omacloud_missing,
    omacloud_not_set_up, omacloud_folder_off (leave: what Omacloud lacks)
  folder_missing
  not_found (list, show, open: no such file or folder), not_downloaded
    (open: the file is still only in iCloud and stays there: the sync
    leaves it, or something is in its way here)
  offline, network, session_service, keyring_unavailable, bad_response, http
  io, error, busy";

/// iCloud Drive: keeps ~/iCloud Drive in sync with iCloud, and names and opens its files
#[derive(clap::Args)]
#[command(after_help = AFTER_HELP)]
pub struct Cli {
    /// The local folder for `status` and `sync` (default: ~/iCloud Drive,
    /// the one the background sync keeps).
    #[arg(long, global = true, value_name = "DIR")]
    dir: Option<PathBuf>,
    /// Where the sync state is kept (default: ~/.local/state/icloud-drive).
    /// One state serves one folder.
    #[arg(long, global = true, value_name = "DIR", hide = true)]
    state_dir: Option<PathBuf>,
    /// Sync one folder of iCloud Drive (its drivewsid) instead of all of it.
    #[arg(long, global = true, value_name = "ID", hide = true)]
    top: Option<String>,
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Whether the sync is on, when it last ran, and what it left out.
    Status,
    /// Sync once, now.
    Sync {
        /// Say what would be done, and do nothing.
        #[arg(long)]
        dry_run: bool,
        /// Go ahead with a sync that removes many items at once.
        #[arg(long = "yes")]
        allow_deletes: bool,
    },
    /// Turn the background sync on, now and at every login.
    Start {
        /// Say what would be done, and do nothing.
        #[arg(long)]
        dry_run: bool,
    },
    /// Turn the background sync off.
    Stop {
        /// Say what would be done, and do nothing.
        #[arg(long)]
        dry_run: bool,
    },
    /// Leave iCloud Drive for Omacloud on this computer: a last sync, then
    /// the folder syncs through Omacloud only.
    Leave {
        /// Move the folder here first: a folder that does not exist yet (or
        /// is empty), in one Omacloud syncs, on the same disk.
        #[arg(long, value_name = "DIR")]
        to: Option<PathBuf>,
        /// Leave without asking.
        #[arg(long)]
        yes: bool,
        /// Say what would be done, and do nothing.
        #[arg(long)]
        dry_run: bool,
    },
    /// The files and folders in iCloud Drive's folder, or in FOLDER of it
    ///
    /// Read from ~/iCloud Drive and the last listing of iCloud the sync
    /// kept: no network, nothing changed. What is in iCloud and not here
    /// (not yet downloaded, or left out by the sync, as a package is) is
    /// listed with downloaded false. Hidden names and links are not listed,
    /// and nothing is listed through a folder that is a link.
    ///
    /// JSON: [{path, name, kind ("file", "folder"), size (bytes) | null,
    /// modified (RFC 3339) | null, downloaded, local_path | null, reason?
    /// (why the sync leaves it in iCloud)}]; path is the item's id, below
    /// the folder (Docs/Plan.pdf)
    ///
    /// Examples:
    ///   icloud drive list
    ///   icloud drive list Docs --recursive
    #[command(verbatim_doc_comment)]
    List {
        /// A folder's path below ~/iCloud Drive (default: the folder itself).
        #[arg(value_name = "FOLDER")]
        folder: Option<String>,
        /// Also what is in the folders below it.
        #[arg(long)]
        recursive: bool,
        /// At most this many on this page.
        #[arg(long, value_name = "N", default_value_t = PAGE)]
        limit: usize,
        #[command(flatten)]
        paging: Paging,
    },
    /// The files and folders with each of these words in the name, in every folder (or below --in FOLDER)
    ///
    /// As list --recursive reads: no network, nothing changed.
    ///
    /// JSON: as list.
    ///
    /// Examples:
    ///   icloud drive search "plan pdf"
    ///   icloud drive search invoice --in Docs --limit 10
    #[command(verbatim_doc_comment)]
    Search {
        /// The words (case aside).
        #[arg(value_name = "WORDS")]
        query: String,
        /// Only below this folder (its path below ~/iCloud Drive).
        #[arg(long = "in", value_name = "FOLDER")]
        folder: Option<String>,
        /// At most this many on this page.
        #[arg(long, value_name = "N", default_value_t = PAGE)]
        limit: usize,
        #[command(flatten)]
        paging: Paging,
    },
    /// One file's or folder's facts, by its path below the folder
    ///
    /// Its size, kind, when it was last changed, whether its content is on
    /// this computer or still only in iCloud, and where it is here. Read as
    /// list reads: no network, nothing changed, and never the content.
    ///
    /// JSON: the item, as in list.
    ///
    /// Examples:
    ///   icloud drive show Docs/Plan.pdf
    #[command(verbatim_doc_comment)]
    Show {
        /// Its path below ~/iCloud Drive, as list gives it (Docs/Plan.pdf).
        #[arg(value_name = "PATH")]
        path: String,
    },
    /// Open a file or a folder in the desktop's program for it
    ///
    /// A file that is still only in iCloud is downloaded first: that one
    /// file, as a sync would bring it, and nothing else (no sync runs,
    /// nothing is sent or removed, and the background sync stays on or off
    /// as it is; one that is running is waited for). What the sync leaves
    /// in iCloud is not downloaded, and nothing is opened (not_downloaded,
    /// which says why): a package, an app's folder, a file whose folder
    /// here is a link. Signed out, nothing is opened (sign_in_required). A
    /// path that is none of the folder's is refused (usage) and one nothing
    /// is at is not_found.
    ///
    /// JSON: {path, local_path, opened: true}
    ///
    /// Examples:
    ///   icloud drive open Docs/Plan.pdf
    #[command(verbatim_doc_comment)]
    Open {
        /// Its path below ~/iCloud Drive, as list gives it (Docs/Plan.pdf).
        #[arg(value_name = "PATH")]
        path: String,
    },
    /// Sync again and again (what the background service runs).
    #[command(hide = true)]
    Run {
        /// Say what would be done, and do nothing.
        #[arg(long)]
        dry_run: bool,
    },
}

/// The page `list` and `search` print when no --limit says.
const PAGE: usize = 50;

struct Paths {
    folder: PathBuf,
    state_dir: PathBuf,
    top: String,
}

impl Paths {
    fn of(args: &Cli) -> Paths {
        Paths {
            folder: args.dir.clone().unwrap_or_else(engine::default_folder),
            state_dir: args.state_dir.clone().unwrap_or_else(engine::default_state_dir),
            top: args.top.clone().unwrap_or_else(|| ROOT_ID.to_string()),
        }
    }
}

/// Runs `icloud drive` as parsed, in the output mode `icloud` chose; returns the exit code.
pub fn run(args: Cli, mode: Mode) -> u8 {
    let paths = Paths::of(&args);
    // The service runs with no options, so it only ever keeps the default
    // folder: saying "on" for another one would be untrue.
    let own_folder = args.dir.is_some() || args.state_dir.is_some() || args.top.is_some();
    let result = match args.command {
        Cmd::Start { .. } | Cmd::Stop { .. } | Cmd::Leave { .. } if own_folder => Err(CliError::new(
            "usage",
            EXIT_ERROR,
            "the background sync keeps ~/iCloud Drive only; --dir does not apply to start, stop and leave",
        )
        .hint("sync another folder by hand: `icloud drive --dir DIR --state-dir DIR sync`")),
        Cmd::Status => status(&paths),
        Cmd::List {
            folder,
            recursive,
            limit,
            paging,
        } => list(
            &shown_paths(&paths, own_folder),
            folder.as_deref(),
            recursive,
            None,
            limit,
            &paging,
        ),
        Cmd::Search {
            query,
            folder,
            limit,
            paging,
        } => list(
            &shown_paths(&paths, own_folder),
            folder.as_deref(),
            true,
            Some(&query),
            limit,
            &paging,
        ),
        Cmd::Show { path } => show(&shown_paths(&paths, own_folder), &path),
        Cmd::Open { path } => {
            let paths = shown_paths(&paths, own_folder);
            open(
                &paths,
                &path,
                || {
                    if let Some(left) = left_here() {
                        return Err(leave::left_error("iCloud Drive", &left));
                    }
                    // That one file, and no sync: a sync sends and removes as
                    // well as brings, and is the owner's to turn on.
                    fetch_one(&paths, &path)
                },
                xdg_open,
            )
        }
        Cmd::Sync { .. } | Cmd::Start { .. } if left_here().is_some() => {
            Err(leave::left_error("iCloud Drive", &left_here().expect("checked")))
        }
        Cmd::Sync { dry_run, allow_deletes } => sync_once(&paths, dry_run, allow_deletes, mode),
        Cmd::Leave { to, yes, .. } => leave_icloud(
            &paths,
            to.as_deref(),
            yes,
            mode,
            || {
                let _lock = lock(&paths, SYNC_WAIT)?;
                let outcome = one_sync(&paths, false, false, Box::new(|_| {})).map_err(|e| failure(&e))?;
                record(&paths, None);
                Ok(outcome)
            },
            || service(&["disable", "--now", SERVICE], "off", &paths).map(|_| ()),
        ),
        Cmd::Start { .. } => service(&["enable", "--now", SERVICE], "on", &paths),
        Cmd::Stop { .. } => service(&["disable", "--now", SERVICE], "off", &paths).inspect(|_| record(&paths, None)),
        Cmd::Run { .. } => run_forever(&paths, INTERVAL),
    };
    match result {
        Ok(response) => response.print(mode),
        Err(e) => e.report(mode),
    }
}

/// Where `list`, `show` and `open` look: the folder the sync keeps, or,
/// once iCloud Drive left iCloud here, the folder it left as (which `leave
/// --to` may have moved), unless the command named its own.
fn shown_paths(paths: &Paths, own_folder: bool) -> Paths {
    let folder = match left_here().filter(|_| !own_folder) {
        Some(left) => left.folder,
        None => paths.folder.clone(),
    };
    Paths {
        folder,
        state_dir: paths.state_dir.clone(),
        top: paths.top.clone(),
    }
}

/// The sync's state, when there is one to read: `list` and `show` make none.
fn state_there(paths: &Paths) -> Result<Option<State>, CliError> {
    if !paths.state_dir.join("state.db").is_file() {
        return Ok(None);
    }
    State::open(&paths.state_dir)
        .map(Some)
        .map_err(|e| failure(&engine::Error::Db(e)))
}

fn shown_failure(e: shown::Error) -> CliError {
    match e {
        shown::Error::Io(e) => failure(&engine::Error::Io(e)),
        shown::Error::Db(e) => failure(&engine::Error::Db(e)),
        e @ shown::Error::TooMany(_) => CliError::new("too_many_items", EXIT_ERROR, format!("the folder holds {e}"))
            .hint("list a folder within it, or without --recursive"),
    }
}

fn not_found(message: String) -> CliError {
    CliError::new("not_found", EXIT_ERROR, message).hint("run `icloud drive list --recursive` for the paths")
}

/// A path as `list` gives one, or the usage error for what is none.
fn item_path(path: &str) -> Result<String, CliError> {
    shown::clean(path).ok_or_else(|| {
        icloud_app::cli::usage(format!("{path:?} is not a path below iCloud Drive's folder"))
            .hint("give it as `icloud drive list` does: Docs/Plan.pdf")
    })
}

fn folder_there(paths: &Paths) -> Result<(), CliError> {
    if paths.folder.is_dir() {
        Ok(())
    } else {
        Err(failure(&engine::Error::FolderMissing(paths.folder.clone())))
    }
}

/// `list` and `search`: see [`Cmd::List`].
fn list(
    paths: &Paths,
    folder: Option<&str>,
    recursive: bool,
    query: Option<&str>,
    limit: usize,
    paging: &Paging,
) -> Result<Response, CliError> {
    let folder = folder.map(item_path).transpose()?.unwrap_or_default();
    folder_there(paths)?;
    let state = state_there(paths)?;
    // Only what the page needs is kept: its items and those before it.
    let wanted = |item: &Shown| query.is_none_or(|words| shown::named(item.name(), words));
    let listing = shown::list(
        &paths.folder,
        state.as_ref(),
        &paths.top,
        &folder,
        recursive,
        &wanted,
        paging.want(limit)?,
    )
    .map_err(shown_failure)?
    .ok_or_else(|| not_found(format!("no folder {folder} in iCloud Drive")))?;
    let page = paging.page_of_first(listing.items, listing.total, limit)?;
    let (total, rows) = (page.total, page.items);
    sources::say(APP, How::Listed, rows.iter().map(|item| item.source(&paths.folder)));
    let summary = if rows.len() < total {
        format!("showing {} of {total} items", rows.len())
    } else if total == 1 {
        "1 item".to_string()
    } else {
        format!("{total} items")
    };
    let mut human = if rows.is_empty() {
        if query.is_some() {
            "No matches (0).".to_string()
        } else {
            "No items (0).".to_string()
        }
    } else {
        rows.iter().map(|item| item.line()).collect::<Vec<_>>().join("\n")
    };
    if let Some(next) = &page.next {
        human.push_str(&format!(
            "\nShowing {} of {total} items (pass --page-token {next} for more)",
            rows.len()
        ));
    }
    let data: Vec<_> = rows.iter().map(|item| item.json()).collect();
    let response = Response::new(data, summary)
        .human(human)
        .ids(rows.iter().map(|item| item.path.clone()).collect());
    Ok(icloud_app::page::next_meta(response, page.next.as_deref()))
}

/// The item at `path`, or why none.
fn item(paths: &Paths, path: &str) -> Result<Shown, CliError> {
    let path = item_path(path)?;
    folder_there(paths)?;
    let state = state_there(paths)?;
    shown::one(&paths.folder, state.as_ref(), &paths.top, &path)
        .map_err(shown_failure)?
        .ok_or_else(|| not_found(format!("no {path} in iCloud Drive")))
}

/// `show`: see [`Cmd::Show`].
fn show(paths: &Paths, path: &str) -> Result<Response, CliError> {
    let item = item(paths, path)?;
    sources::say(APP, How::Read, [item.source(&paths.folder)]);
    let mut text = vec![item.path.clone(), format!("  kind:      {}", item.kind())];
    if let Some(size) = item.size {
        text.push(format!("  size:      {size} bytes"));
    }
    if let Some(ms) = item.modified_ms {
        text.push(format!("  modified:  {}", rfc3339(ms.div_euclid(1000))));
    }
    match (&item.local_path, &item.reason) {
        (Some(local), _) => text.push(format!("  here:      {}", local.display())),
        (None, Some(reason)) => text.push(format!("  in iCloud only: {reason}")),
        (None, None) => text.push("  in iCloud only: not downloaded yet".to_string()),
    }
    let summary = format!(
        "{} ({})",
        item.path,
        if item.downloaded {
            "downloaded"
        } else {
            "in iCloud only"
        }
    );
    Ok(Response::new(item.json(), summary)
        .human(text.join("\n"))
        .ids(vec![item.path.clone()]))
}

/// The desktop's program for `path` (`xdg-open`).
fn xdg_open(path: &Path) -> Result<(), CliError> {
    icloud_app::cli::xdg_open(path)
}

/// `open`: see [`Cmd::Open`]. `fetch` brings a file that is still only in
/// iCloud ([`fetch_one`]) and `opener` is the desktop's program for a file;
/// both are passed in so tests run without iCloud or a desktop.
fn open(
    paths: &Paths,
    path: &str,
    fetch: impl FnOnce() -> Result<(), CliError>,
    opener: impl FnOnce(&Path) -> Result<(), CliError>,
) -> Result<Response, CliError> {
    let mut found = item(paths, path)?;
    if !found.downloaded {
        // Set aside by the sync: another sync would leave it there too.
        if found.reason.is_none() {
            fetch()?;
            found = item(paths, path)?;
        }
        if !found.downloaded {
            let why = found.reason.as_deref().unwrap_or("the sync has not brought it yet");
            return Err(CliError::new(
                "not_downloaded",
                EXIT_ERROR,
                format!("{} is still only in iCloud: {why}", found.path),
            )
            .hint("see `icloud drive status` for what the sync leaves out, and why"));
        }
    }
    let local = found.local_path.clone().expect("a downloaded item is here");
    // Nothing outside the folder is opened, whatever a folder on the way links to.
    let inside = fs::canonicalize(&local)
        .and_then(|real| Ok(real.starts_with(fs::canonicalize(&paths.folder)?)))
        .unwrap_or(false);
    if !inside {
        return Err(not_found(format!("no {} in iCloud Drive", found.path)));
    }
    opener(&local)?;
    Ok(Response::new(
        json!({"path": found.path, "local_path": local, "opened": true}),
        local.display().to_string(),
    )
    .ids(vec![found.path.clone()]))
}

fn failure(e: &engine::Error) -> CliError {
    use engine::Error as E;
    match e {
        E::Remote(remote::Error::Session(e)) => output::session_failure(e),
        E::Remote(remote::Error::NotOffered(_)) => {
            CliError::new("drive_unavailable", EXIT_ERROR, e.to_string()).hint("turn on iCloud Drive for this Apple ID")
        }
        E::Remote(remote::Error::Listing { .. } | remote::Error::Partial { .. }) => {
            CliError::new("bad_response", EXIT_ERROR, e.to_string())
                .hint("iCloud gave an incomplete answer; nothing was changed. Try again later")
        }
        E::FolderMissing(folder) => CliError::new("folder_missing", EXIT_ERROR, e.to_string()).hint(format!(
            "put {} back (mount its disk, or move it back); nothing is removed in iCloud while it is missing",
            folder.display()
        )),
        E::TooManyDeletions { .. } => CliError::new("too_many_deletions", EXIT_ERROR, e.to_string())
            .hint("see them with `icloud drive sync --dry-run`, then run `icloud drive sync --yes`"),
        E::OtherAccount { .. } => CliError::new("other_account", EXIT_ERROR, e.to_string()).hint(
            "sign in to that account again, or sync this one into a folder of its own: \
             `icloud drive --dir DIR --state-dir DIR sync`",
        ),
        E::OtherFolder { .. } => CliError::new("other_folder", EXIT_ERROR, e.to_string())
            .hint("give this folder a state of its own: `icloud drive --dir DIR --state-dir DIR sync`"),
        E::OtherTop { .. } => CliError::new("other_top", EXIT_ERROR, e.to_string()).hint(
            "give this folder of iCloud Drive a local folder and a state of its own: \
             `icloud drive --top ID --dir DIR --state-dir DIR sync`",
        ),
        E::Io(_) => CliError::new("io", EXIT_ERROR, e.to_string()),
        _ => CliError::new("error", EXIT_ERROR, e.to_string()),
    }
}

/// One sync at a time: the background service and `sync` share the state.
/// The service holds the lock only while it syncs, so `sync` waits up to
/// `wait` for the service's pass to end.
fn lock(paths: &Paths, wait: Duration) -> Result<fs::File, CliError> {
    fs::create_dir_all(&paths.state_dir).map_err(|e| failure(&engine::Error::Io(e)))?;
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(paths.state_dir.join("lock"))
        .map_err(|e| failure(&engine::Error::Io(e)))?;
    let until = Instant::now().checked_add(wait);
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(fs::TryLockError::WouldBlock) if until.is_none_or(|u| Instant::now() < u) => {
                let step = until.map_or(Duration::from_millis(50), |u| {
                    u.saturating_duration_since(Instant::now())
                        .min(Duration::from_millis(50))
                });
                if !step.is_zero() {
                    std::thread::sleep(step);
                }
            }
            Err(fs::TryLockError::WouldBlock) => {
                return Err(CliError::new("busy", EXIT_ERROR, "a sync is running already")
                    .hint("the background service is in the middle of a sync; try again in a few minutes"));
            }
            Err(fs::TryLockError::Error(e)) => return Err(failure(&engine::Error::Io(e))),
        }
    }
}

fn hostname() -> String {
    fs::read_to_string("/etc/hostname")
        .map(|s| s.trim().to_string())
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "this computer".to_string())
}

/// Brings the one file at `path` that is still only in iCloud
/// ([`Engine::fetch_one`]), under the sync's own lock: a sync that is
/// running, the background one or another command's, is waited for, and
/// none starts while this holds it. The service is neither asked nor told.
fn fetch_one(paths: &Paths, path: &str) -> Result<(), CliError> {
    let path = item_path(path)?;
    let _lock = lock(paths, SYNC_WAIT)?;
    let fetched = (|| {
        let api = DriveApi::connect()?;
        let state = State::open(&paths.state_dir)?;
        engine::bind(&state, api.dsid(), &paths.folder, &paths.top)?;
        Engine {
            remote: &api,
            state,
            root: paths.folder.clone(),
            top: engine::top_node(&paths.top),
            trash_dir: engine::default_trash_dir(),
            host: hostname(),
            progress: Box::new(|_| {}),
        }
        .fetch_one(&path)
    })()
    .map_err(|e: engine::Error| failure(&e))?;
    match fetched {
        // `open` looks again, and says why for what stayed in iCloud.
        Fetched::Placed => Ok(()),
        Fetched::Gone => Err(not_found(format!("no {path} in iCloud Drive any more"))),
        Fetched::Left(why) => Err(CliError::new(
            "not_downloaded",
            EXIT_ERROR,
            format!("{path} is still only in iCloud: {why}"),
        )
        .hint("see `icloud drive status` for what the sync leaves out, and why")),
    }
}

fn one_sync(
    paths: &Paths,
    dry_run: bool,
    allow_deletes: bool,
    progress: Box<dyn Fn(&str)>,
) -> Result<Outcome, engine::Error> {
    let api = DriveApi::connect()?;
    let state = State::open(&paths.state_dir)?;
    engine::bind(&state, api.dsid(), &paths.folder, &paths.top)?;
    let mut engine = Engine {
        remote: &api,
        state,
        root: paths.folder.clone(),
        top: engine::top_node(&paths.top),
        trash_dir: engine::default_trash_dir(),
        host: hostname(),
        progress,
    };
    let outcome = engine.sync(dry_run, allow_deletes)?;
    if !dry_run {
        // iCloud keeps this folder, so Omacloud leaves it alone. Hidden
        // names are never synced, so the marker stays on this computer.
        if let Err(e) = leave::hold(&paths.folder) {
            icloud_app::cli::warning(&format!("could not mark {} as iCloud's: {e}", paths.folder.display()));
        }
    }
    Ok(outcome)
}

/// The record that iCloud Drive left iCloud here. One that does not read
/// counts as left, so nothing reaches iCloud by mistake.
fn left_here() -> Option<Left> {
    leave::left(APP).unwrap_or_else(|_| {
        Some(Left {
            version: 1,
            at: 0,
            folder: engine::default_folder(),
        })
    })
}

/// `leave`: the steps are in [`icloud_app::leave`]. `last_sync` is the final
/// sync with iCloud and `stop` turns the background service off; both are
/// passed in so tests run without iCloud or systemd.
fn leave_icloud(
    paths: &Paths,
    to: Option<&Path>,
    yes: bool,
    mode: Mode,
    last_sync: impl FnOnce() -> Result<Outcome, CliError>,
    stop: impl FnOnce() -> Result<(), CliError>,
) -> Result<Response, CliError> {
    if let Some(left) = left_here() {
        return Err(leave::left_error("iCloud Drive", &left));
    }
    let io = |e: std::io::Error| failure(&engine::Error::Io(e));
    let folder = paths.folder.clone();
    let target = match to {
        None => folder.clone(),
        Some(to) => {
            let to = if to.is_absolute() {
                to.to_path_buf()
            } else {
                std::env::current_dir().map_err(io)?.join(to)
            };
            if to.starts_with(&folder) {
                return Err(icloud_app::cli::usage("--to must be outside the folder it moves"));
            }
            // empty or absent: nothing there is replaced
            if fs::read_dir(&to).is_ok_and(|mut d| d.next().is_some()) {
                return Err(CliError::new(
                    "exists",
                    EXIT_ERROR,
                    format!(
                        "{} is not empty; the folder moves only into an empty or new one",
                        to.display()
                    ),
                ));
            }
            if !to.parent().is_some_and(Path::is_dir) {
                return Err(CliError::new(
                    "folder_missing",
                    EXIT_ERROR,
                    format!("{} is not there to move into", to.parent().unwrap_or(&to).display()),
                ));
            }
            to
        }
    };
    leave::omacloud_ready(&target)?;
    let question = format!(
        "Leave iCloud Drive for Omacloud on this computer? After a last sync, {} syncs through Omacloud only; \
         iCloud keeps its copy as it is now.",
        target.display()
    );
    leave::confirm(mode, yes, "iCloud Drive", &question)?;

    // a last sync: everything made here reaches iCloud first
    let outcome = last_sync()?;
    if !outcome.problems.is_empty() {
        return Err(CliError::new(
            "sync_incomplete",
            EXIT_ERROR,
            format!(
                "the last sync left {} items for later, so iCloud Drive was not left",
                outcome.problems.len()
            ),
        )
        .hint("see `icloud drive sync`, then leave again"));
    }
    let mut warnings = Vec::new();
    if let Err(e) = stop() {
        // the service stops by itself at its next pass: it finds the record
        warnings.push(format!("the background sync did not turn off: {}", e.message));
    }
    // held while the record is written and the state moves, so no pass of
    // the service runs in between
    let held = lock(paths, SYNC_WAIT)?;
    let left = leave::record_left(APP, &target).map_err(io)?;
    // the sync state is kept: what was in sync with iCloud when it was left
    if paths.state_dir.exists() {
        let aside = icloud_app::store::data_dir(APP).map(|d| d.join(format!("left-icloud-state-{}", left.at)));
        let moved = aside.as_ref().map(|aside| {
            fs::create_dir_all(aside.parent().expect("in the data directory"))
                .and_then(|()| fs::rename(&paths.state_dir, aside))
        });
        match moved {
            Some(Ok(())) => {}
            Some(Err(e)) => warnings.push(format!("the sync state stays in {}: {e}", paths.state_dir.display())),
            None => warnings.push("no data directory to keep the sync state in".to_string()),
        }
    }
    drop(held);
    leave::release(&folder).map_err(io)?;
    if target != folder && folder.exists() {
        if target.is_dir() {
            fs::remove_dir(&target).map_err(io)?;
        }
        fs::rename(&folder, &target).map_err(|e| {
            CliError::new(
                "io",
                EXIT_ERROR,
                format!(
                    "{} could not move to {} ({e}); iCloud Drive left iCloud and the folder stays where it was",
                    folder.display(),
                    target.display()
                ),
            )
            .hint(format!(
                "move it yourself, or have Omacloud sync it: `omacloud folders add '{}'`",
                folder.display().to_string().replace('\'', "'\\''")
            ))
        })?;
    }
    let synced = match leave::omacloud_sync() {
        Ok(()) => true,
        Err(e) => {
            warnings.push(format!(
                "Omacloud did not sync yet ({}); its next sync takes the folder in",
                e.message
            ));
            false
        }
    };
    for w in &warnings {
        icloud_app::cli::warning(w);
    }
    let summary = format!("iCloud Drive left iCloud: Omacloud syncs {} now", target.display());
    let text = format!("{summary}\nOn your other computers, run `icloud drive leave` too.");
    Ok(Response::new(
        json!({
            "folder": target,
            "left_at": rfc3339(i64::try_from(left.at).unwrap_or(0)),
            "omacloud_synced": synced,
            "warnings": warnings,
        }),
        summary,
    )
    .human(text))
}

fn sync_once(paths: &Paths, dry_run: bool, allow_deletes: bool, mode: Mode) -> Result<Response, CliError> {
    let _lock = lock(paths, SYNC_WAIT)?;
    let progress: Box<dyn Fn(&str)> = if mode == Mode::Human && !dry_run {
        Box::new(|line| eprintln!("{line}"))
    } else {
        Box::new(|_| {})
    };
    let outcome = one_sync(paths, dry_run, allow_deletes, progress).map_err(|e| {
        let error = failure(&e);
        if !dry_run {
            record(paths, Some(&error));
        }
        error
    })?;
    if !dry_run {
        record(paths, None);
    }
    let n = outcome.done.len();
    let summary = match (dry_run, n) {
        (true, 0) => "Nothing to do: already in sync".to_string(),
        (true, n) => format!("{n} changes would be made"),
        (false, 0) if outcome.problems.is_empty() => "In sync".to_string(),
        (false, n) if outcome.problems.is_empty() => format!("{n} changes made"),
        (false, n) => format!("{n} changes made, {} left for later", outcome.problems.len()),
    };
    let mut text = Vec::new();
    if dry_run {
        text.extend(outcome.done.iter().cloned());
    }
    text.extend(outcome.problems.iter().map(|p| format!("failed: {p}")));
    text.extend(outcome.pending.iter().map(|p| format!("still being written: {p}")));
    text.push(summary.clone());
    let exit = if outcome.problems.is_empty() { 0 } else { EXIT_ERROR };
    Ok(Response::new(&outcome, summary)
        .human(text.join("\n"))
        .ids(outcome.done.clone())
        .count(n)
        .exit(exit))
}

/// Notes the last failure (or clears it) on an already-open [`State`].
fn record_on(state: &State, error: Option<&CliError>) {
    let _ = match error {
        Some(e) => state
            .set_meta("last_error", &e.message)
            .and_then(|()| state.set_meta("last_error_code", &e.code))
            .and_then(|()| state.set_meta("last_error_hint", e.hint.as_deref().unwrap_or(""))),
        None => state
            .clear_meta("last_error")
            .and_then(|()| state.clear_meta("last_error_code"))
            .and_then(|()| state.clear_meta("last_error_hint")),
    };
}

/// Notes the last failure (or clears it) for `status`.
fn record(paths: &Paths, error: Option<&CliError>) {
    let Ok(state) = State::open(&paths.state_dir) else {
        return;
    };
    record_on(&state, error);
}

fn state_db_ino(paths: &Paths) -> Option<u64> {
    fs::metadata(paths.state_dir.join("state.db")).ok().map(|m| m.ino())
}

/// Keeps `DriveApi` (D-Bus + pooled TLS HTTP client) and `State` (SQLite + prepared statements)
/// warm across passes in [`run_forever`].
struct WarmRunner {
    api: Option<DriveApi>,
    state: Option<(State, Option<u64>)>,
    bound: bool,
    host: String,
    had_error: Option<bool>,
    last_recorded_error: Option<(String, String, String)>,
}

impl WarmRunner {
    fn new() -> Self {
        Self {
            api: None,
            state: None,
            bound: false,
            host: hostname(),
            had_error: None,
            last_recorded_error: None,
        }
    }

    fn ensure_state(&mut self, paths: &Paths) -> Result<&State, engine::Error> {
        let current_ino = state_db_ino(paths);
        let stale = self
            .state
            .as_ref()
            .is_some_and(|(_, ino)| current_ino.is_some() && *ino != current_ino);
        if stale {
            self.state = None;
            self.bound = false;
            self.had_error = None;
        }
        if self.state.is_none() {
            let state = State::open(&paths.state_dir)?;
            let ino = state_db_ino(paths);
            if self.had_error.is_none() {
                self.had_error = Some(state.meta("last_error")?.is_some());
            }
            self.state = Some((state, ino));
            self.bound = false;
        }
        Ok(&self.state.as_ref().unwrap().0)
    }

    fn sync_pass(&mut self, paths: &Paths) -> Result<Outcome, engine::Error> {
        if self.api.is_none() {
            self.api = Some(DriveApi::connect()?);
            self.bound = false;
        }
        let _ = self.ensure_state(paths)?;
        let (state, ino) = self.state.take().unwrap();
        if !self.bound {
            let dsid = self.api.as_ref().unwrap().dsid();
            if let Err(e) = engine::bind(&state, dsid, &paths.folder, &paths.top) {
                self.state = Some((state, ino));
                if matches!(e, engine::Error::OtherAccount { .. }) {
                    self.api = None;
                }
                return Err(e);
            }
            self.bound = true;
        }
        let (result, state) = {
            let api = self.api.as_ref().unwrap();
            let mut engine = Engine {
                remote: api,
                state,
                root: paths.folder.clone(),
                top: engine::top_node(&paths.top),
                trash_dir: engine::default_trash_dir(),
                host: self.host.clone(),
                progress: Box::new(|line| println!("{line}")),
            };
            let result = engine.sync(false, false);
            (result, engine.state)
        };
        let keep_state = !matches!(&result, Err(engine::Error::Db(_)));
        if keep_state {
            let ino = state_db_ino(paths);
            self.state = Some((state, ino));
        } else {
            self.bound = false;
        }
        match result {
            Ok(outcome) => {
                if let Err(e) = leave::hold(&paths.folder) {
                    icloud_app::cli::warning(&format!("could not mark {} as iCloud's: {e}", paths.folder.display()));
                }
                Ok(outcome)
            }
            Err(e) => {
                if matches!(
                    &e,
                    engine::Error::Remote(remote::Error::Session(
                        icloud_session::Error::SignInRequired | icloud_session::Error::Http { status: 401 | 421, .. }
                    )) | engine::Error::OtherAccount { .. }
                ) {
                    self.api = None;
                    self.bound = false;
                }
                Err(e)
            }
        }
    }

    fn record_outcome(&mut self, paths: &Paths, error: Option<&CliError>) {
        match error {
            None => {
                if self.had_error != Some(false) {
                    if let Ok(state) = self.ensure_state(paths) {
                        record_on(state, None);
                    }
                    self.had_error = Some(false);
                    self.last_recorded_error = None;
                }
            }
            Some(e) => {
                let key = (
                    e.code.to_string(),
                    e.message.clone(),
                    e.hint.clone().unwrap_or_default(),
                );
                if self.had_error != Some(true) || self.last_recorded_error.as_ref() != Some(&key) {
                    if let Ok(state) = self.ensure_state(paths) {
                        record_on(state, Some(e));
                    }
                    self.had_error = Some(true);
                    self.last_recorded_error = Some(key);
                }
            }
        }
    }
}

fn run_forever(paths: &Paths, interval: Duration) -> Result<Response, CliError> {
    let mut last_code = String::new();
    let mut runner = WarmRunner::new();
    let mut watch = LocalWatch::new(paths.folder.clone());
    loop {
        // Held only for the pass, so a `sync` from the command line can run
        // between passes.
        let held = lock(paths, Duration::MAX)?;
        // left iCloud meanwhile: never another pass, and a clean exit, so
        // systemd does not start it again
        if let Some(left) = left_here() {
            println!("{}", leave::left_error("iCloud Drive", &left).message);
            return Ok(Response::silent());
        }
        let result = runner.sync_pass(paths);
        match result {
            Ok(outcome) => {
                for problem in &outcome.problems {
                    eprintln!("failed: {problem}");
                }
                runner.record_outcome(paths, None);
                last_code.clear();
            }
            Err(e) => {
                let error = failure(&e);
                // Said once, not every half minute.
                if error.code != last_code {
                    eprintln!("{}", error.message);
                    last_code.clone_from(&error.code);
                }
                runner.record_outcome(paths, Some(&error));
            }
        }
        if let Some(w) = &mut watch {
            w.sync_watches();
            w.drain();
        }
        drop(held);
        match &mut watch {
            Some(w) => {
                let _ = w.wait_or_timeout(interval, WATCH_DEBOUNCE, WATCH_SETTLE);
            }
            None => std::thread::sleep(interval),
        }
    }
}

fn service_state(what: &str) -> bool {
    Command::new("systemctl")
        .args(["--user", "--quiet", what, SERVICE])
        .status()
        .is_ok_and(|s| s.success())
}

fn service(args: &[&str], now: &str, paths: &Paths) -> Result<Response, CliError> {
    let done = Command::new("systemctl").arg("--user").args(args).status();
    match done {
        Ok(status) if status.success() => {
            let summary = if now == "on" {
                format!("iCloud Drive sync is on: {}", paths.folder.display())
            } else {
                "iCloud Drive sync is off (the folder and its files stay)".to_string()
            };
            Ok(Response::new(json!({"sync": now, "folder": paths.folder}), summary))
        }
        Ok(_) => Err(
            CliError::new("error", EXIT_ERROR, format!("systemctl could not turn the sync {now}"))
                .hint(format!("see `systemctl --user status {SERVICE}`")),
        ),
        Err(e) => Err(CliError::new(
            "error",
            EXIT_ERROR,
            format!("systemctl could not be run: {e}"),
        )),
    }
}

fn status(paths: &Paths) -> Result<Response, CliError> {
    if let Some(left) = left_here() {
        let summary = format!("iCloud Drive left iCloud: Omacloud syncs {}", left.folder.display());
        return Ok(Response::new(
            json!({
                "sync": "off",
                "left": {"at": rfc3339(i64::try_from(left.at).unwrap_or(0)), "folder": left.folder},
                "folder": left.folder,
            }),
            summary.clone(),
        )
        .human(summary));
    }
    let db = |e: rusqlite::Error| failure(&engine::Error::Db(e));
    let state = State::open(&paths.state_dir).map_err(db)?;
    let (files, folders) = state.count().map_err(db)?;
    let last_sync = state
        .meta("last_sync_ms")
        .map_err(db)?
        .and_then(|v| v.parse::<i64>().ok())
        .map(|ms| rfc3339(ms / 1000));
    let last_error = state.meta("last_error").map_err(db)?;
    let hint = state.meta("last_error_hint").map_err(db)?.filter(|h| !h.is_empty());
    let code = state.meta("last_error_code").map_err(db)?;
    let not_synced = state.not_synced().map_err(db)?;
    let running = service_state("is-active");
    let enabled = service_state("is-enabled");
    // None: icloud-sessiond could not be asked, which is not the same as signed out.
    let signed_in = icloud_session::status().ok().map(|s| s.signed_in);

    let data = json!({
        "sync": if running { "on" } else { "off" },
        "starts_at_login": enabled,
        "signed_in": signed_in,
        "folder": paths.folder,
        "files": files,
        "folders": folders,
        "last_sync": last_sync,
        "problem": last_error.as_ref().map(|message| json!({"code": code, "message": message, "hint": hint})),
        "not_synced": not_synced.iter().map(|(path, reason)| json!({"path": path, "reason": reason})).collect::<Vec<_>>(),
    });
    let mut text = vec![
        format!(
            "Sync: {}",
            if running {
                "on"
            } else {
                "off (turn it on with `icloud drive start`)"
            }
        ),
        format!("Folder: {}", paths.folder.display()),
        format!("In sync: {files} files in {folders} folders"),
        format!("Last sync: {}", last_sync.as_deref().unwrap_or("never")),
    ];
    match signed_in {
        Some(false) => text.push("Not signed in to iCloud: run `icloud auth sign-in`".to_string()),
        None => text.push("Sign-in state unknown: icloud-sessiond did not answer".to_string()),
        Some(true) => {}
    }
    if let Some(message) = &last_error {
        text.push(format!("Problem: {message}"));
        if let Some(hint) = &hint {
            text.push(format!("  {hint}"));
        }
    }
    for (path, reason) in &not_synced {
        text.push(format!("Not synced: {path} ({reason})"));
    }
    let summary = match (&last_error, running, signed_in) {
        (_, _, Some(false)) => "Not signed in to iCloud".to_string(),
        (Some(message), _, _) => format!("iCloud Drive sync has a problem: {message}"),
        (None, true, _) => format!("iCloud Drive sync is on, {files} files in sync"),
        (None, false, _) => "iCloud Drive sync is off".to_string(),
    };
    // Signed out, the status is still the answer, but a script checking the exit status learns it cannot sync.
    let exit = if signed_in == Some(false) { EXIT_ERROR } else { 0 };
    Ok(Response::new(data, summary).human(text.join("\n")).exit(exit))
}

/// Compact local Drive status for `icloud bar`: reads `state.db` if it exists
/// (never creates it), checks only `is-active`, and never calls `icloud-sessiond`.
pub fn bar_status() -> Value {
    if let Some(left) = left_here() {
        return json!({
            "sync": "off",
            "left": {"at": rfc3339(i64::try_from(left.at).unwrap_or(0)), "folder": left.folder},
        });
    }
    let state_dir = engine::default_state_dir();
    let (files, last_sync, last_error, code) = if state_dir.join("state.db").exists() {
        let Ok(state) = State::open(&state_dir) else {
            return Value::Null;
        };
        let Ok((files, _)) = state.count() else {
            return Value::Null;
        };
        let last_sync = state
            .meta("last_sync_ms")
            .ok()
            .flatten()
            .and_then(|v| v.parse::<i64>().ok())
            .map(|ms| rfc3339(ms / 1000));
        let last_error = state.meta("last_error").ok().flatten();
        let code = state.meta("last_error_code").ok().flatten();
        (files, last_sync, last_error, code)
    } else {
        (0, None, None, None)
    };
    let running = service_state("is-active");
    json!({
        "sync": if running { "on" } else { "off" },
        "left": Value::Null,
        "files": files,
        "last_sync": last_sync,
        "problem": last_error.map(|message| json!({"code": code, "message": message})),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_waits_for_the_service_pass_then_gives_up_busy() {
        let dir = icloud_session::temp::tempdir().unwrap();
        let paths = Paths {
            folder: dir.path().join("Drive"),
            state_dir: dir.path().join("state"),
            top: ROOT_ID.to_string(),
        };
        let service = lock(&paths, Duration::ZERO).unwrap();
        let refused = lock(&paths, Duration::from_millis(1500)).unwrap_err();
        assert_eq!(refused.code, "busy");
        drop(service);
        assert!(lock(&paths, Duration::ZERO).is_ok());
    }

    /// A folder with two files and a state whose last listing of iCloud
    /// names one more, not here yet, and a package the sync leaves there.
    fn drive() -> (icloud_session::temp::TempDir, Paths) {
        use crate::remote::{Kind, Node};
        let dir = icloud_session::temp::tempdir().unwrap();
        let paths = Paths {
            folder: dir.path().join("iCloud Drive"),
            state_dir: dir.path().join("state"),
            top: ROOT_ID.to_string(),
        };
        fs::create_dir_all(paths.folder.join("Docs")).unwrap();
        fs::write(paths.folder.join("Docs/Plan.pdf"), "plan").unwrap();
        fs::write(paths.folder.join("Budget.numbers"), "12345").unwrap();
        let node = |id: &str, parent: &str, name: &str, kind| Node {
            id: id.into(),
            docwsid: id.into(),
            zone: "com.apple.CloudDocs".into(),
            parent: parent.into(),
            name: name.into(),
            kind,
            etag: "e".into(),
            size: 7,
            mtime_ms: 1_760_000_000_000,
        };
        let mut state = State::open(&paths.state_dir).unwrap();
        let nodes = [
            node("d", ROOT_ID, "Docs", Kind::Folder),
            node("t", "d", "Taxes.pdf", Kind::File),
            node("k", ROOT_ID, "Deck.key", Kind::File),
        ];
        state.store_remote(&nodes).unwrap();
        state.ignore(&nodes[2], "Deck.key", "it is a package").unwrap();
        (dir, paths)
    }

    /// `open` with a sync and a desktop of the test's own: what was opened, and how often a sync ran.
    fn open_with(
        paths: &Paths,
        path: &str,
        fetch: impl FnOnce() -> Result<(), CliError>,
    ) -> (Result<Response, CliError>, Vec<PathBuf>) {
        let opened = std::cell::RefCell::new(Vec::new());
        let result = open(paths, path, fetch, |file| {
            opened.borrow_mut().push(file.to_path_buf());
            Ok(())
        });
        (result, opened.into_inner())
    }

    #[test]
    fn open_opens_the_file_that_is_here_without_a_sync() {
        let (_dir, paths) = drive();
        let (result, opened) = open_with(&paths, "Docs/Plan.pdf", || panic!("a file that is here needs no sync"));
        assert!(result.is_ok());
        assert_eq!(opened, [paths.folder.join("Docs/Plan.pdf")]);
        // A folder opens too, named with or without a slash after it.
        let (result, opened) = open_with(&paths, "Docs/", || panic!("no sync"));
        assert!(result.is_ok());
        assert_eq!(opened, [paths.folder.join("Docs")]);
    }

    #[test]
    fn open_downloads_a_file_that_is_only_in_icloud_first() {
        let (_dir, paths) = drive();
        let brought = paths.folder.join("Docs/Taxes.pdf");
        let (result, opened) = open_with(&paths, "Docs/Taxes.pdf", || {
            fs::write(&brought, "taxes").unwrap();
            Ok(())
        });
        assert!(result.is_ok());
        assert_eq!(opened, std::slice::from_ref(&brought));

        // A sync that does not bring it, and one that fails: nothing is opened.
        fs::remove_file(&brought).unwrap();
        let (result, opened) = open_with(&paths, "Docs/Taxes.pdf", || Ok(()));
        assert_eq!(result.unwrap_err().code, "not_downloaded");
        assert!(opened.is_empty());
        let (result, opened) = open_with(&paths, "Docs/Taxes.pdf", || {
            Err(CliError::new("offline", EXIT_ERROR, "no network"))
        });
        assert_eq!(result.unwrap_err().code, "offline");
        assert!(opened.is_empty());
        // Signed out: nothing is opened, and the error is the sign-in's.
        let (result, opened) = open_with(&paths, "Docs/Taxes.pdf", || {
            Err(failure(&engine::Error::Remote(remote::Error::Session(
                icloud_session::Error::SignInRequired,
            ))))
        });
        assert_eq!(result.unwrap_err().code, "sign_in_required");
        assert!(opened.is_empty());
        // Once here it is opened as any file is: nothing is fetched a second time.
        let (first, _) = open_with(&paths, "Docs/Taxes.pdf", || {
            fs::write(&brought, "taxes").unwrap();
            Ok(())
        });
        assert!(first.is_ok());
        let (second, opened) = open_with(&paths, "Docs/Taxes.pdf", || panic!("it is here already"));
        assert!(second.is_ok());
        assert_eq!(opened, std::slice::from_ref(&brought));
        // What the sync leaves in iCloud is not asked for again: it says why.
        let (result, opened) = open_with(&paths, "Deck.key", || panic!("a sync would leave a package there too"));
        let refused = result.unwrap_err();
        assert_eq!(refused.code, "not_downloaded");
        assert!(refused.message.ends_with("it is a package"), "{}", refused.message);
        assert!(opened.is_empty());
    }

    #[test]
    fn open_refuses_what_is_no_file_of_the_folder() {
        let (dir, paths) = drive();
        fs::write(dir.path().join("outside.txt"), "secret").unwrap();
        std::os::unix::fs::symlink(dir.path(), paths.folder.join("Up")).unwrap();
        std::os::unix::fs::symlink(dir.path().join("outside.txt"), paths.folder.join("link.txt")).unwrap();
        for (path, code) in [
            ("", "usage"),
            ("/etc/passwd", "usage"),
            ("../outside.txt", "usage"),
            ("Docs/../../outside.txt", "usage"),
            (".nosync", "usage"),
            ("Docs/Nothing.pdf", "not_found"),
            // A link is no item of the folder, and nothing is opened through one.
            ("link.txt", "not_found"),
            ("Up/outside.txt", "not_found"),
        ] {
            let (result, opened) = open_with(&paths, path, || panic!("{path}: no sync for what is not there"));
            assert_eq!(result.unwrap_err().code, code, "{path:?}");
            assert!(opened.is_empty(), "{path:?} was opened");
        }
    }

    /// A home with `~/iCloud Drive` (a file and the marker) and its sync
    /// state, the data directory there, and a stand-in `omacloud` whose
    /// `status` says `synced` syncs (a path under home) and which logs its
    /// calls.
    struct Home {
        dir: icloud_session::temp::TempDir,
        paths: Paths,
    }

    // the environment is the process's: one test sets it at a time
    static ENV: std::sync::Mutex<()> = std::sync::Mutex::new(());

    impl Home {
        fn new(synced: &str) -> Home {
            use std::os::unix::fs::PermissionsExt;
            let dir = icloud_session::temp::tempdir().unwrap();
            let h = dir.path();
            let folder = h.join("iCloud Drive");
            fs::create_dir_all(folder.join("Docs")).unwrap();
            fs::write(folder.join("Docs/a.txt"), "a").unwrap();
            leave::hold(&folder).unwrap();
            let state_dir = h.join("state/icloud-drive");
            fs::create_dir_all(&state_dir).unwrap();
            fs::write(state_dir.join("state.sqlite"), "rows").unwrap();
            let status = format!(
                r#"{{"ok":true,"data":{{"set_up":true,"folder":"{}","folders":{{"synced":[{{"path":"{}"}}]}}}}}}"#,
                h.display(),
                h.join(synced).display()
            );
            let bin = h.join("omacloud");
            fs::write(
                &bin,
                format!(
                    "#!/bin/sh\necho \"$1\" >> '{}'\nif [ \"$1\" = status ]; then echo '{status}'; else echo '{{\"ok\":true,\"data\":null}}'; fi\n",
                    h.join("omacloud.log").display()
                ),
            )
            .unwrap();
            fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
            // SAFETY: only tests holding ENV touch the environment
            unsafe {
                std::env::set_var("XDG_DATA_HOME", h.join("data"));
                std::env::set_var("ICLOUD_OMACLOUD_BIN", &bin);
            }
            Home {
                paths: Paths {
                    folder,
                    state_dir,
                    top: ROOT_ID.to_string(),
                },
                dir,
            }
        }

        fn leave(&self, to: Option<&Path>, problems: usize) -> Result<Response, CliError> {
            leave_icloud(
                &self.paths,
                to,
                true,
                Mode::Json,
                || {
                    Ok(Outcome {
                        problems: (0..problems).map(|i| format!("p{i}")).collect(),
                        ..Outcome::default()
                    })
                },
                || Ok(()),
            )
        }

        fn omacloud_calls(&self) -> String {
            fs::read_to_string(self.dir.path().join("omacloud.log")).unwrap_or_default()
        }
    }

    #[test]
    fn leave_refuses_without_omacloud_and_changes_nothing() {
        let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let home = Home::new("iCloud Drive");
        unsafe { std::env::set_var("ICLOUD_OMACLOUD_BIN", "/nonexistent/omacloud") };
        let e = home.leave(None, 0).unwrap_err();
        assert_eq!(e.code, "omacloud_missing");
        assert!(left_here().is_none());
        assert!(home.paths.folder.join(leave::MARKER).is_file());
        assert!(home.paths.state_dir.exists());
    }

    #[test]
    fn leave_refuses_while_omacloud_skips_the_folder() {
        let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let home = Home::new("Work");
        let e = home.leave(None, 0).unwrap_err();
        assert_eq!(e.code, "omacloud_folder_off");
        assert!(e.hint.unwrap().contains("omacloud folders add ~/'iCloud Drive'"));
        assert!(left_here().is_none());
    }

    #[test]
    fn leave_stops_when_the_last_sync_leaves_something() {
        let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let home = Home::new("iCloud Drive");
        assert_eq!(home.leave(None, 1).unwrap_err().code, "sync_incomplete");
        assert!(left_here().is_none());
        assert!(home.paths.folder.join(leave::MARKER).is_file());
    }

    #[test]
    fn leave_hands_the_folder_to_omacloud_once() {
        let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let home = Home::new("iCloud Drive");
        home.leave(None, 0).unwrap();
        let left = left_here().expect("recorded");
        assert_eq!(left.folder, home.paths.folder);
        assert!(!home.paths.folder.join(leave::MARKER).exists());
        assert_eq!(fs::read_to_string(home.paths.folder.join("Docs/a.txt")).unwrap(), "a");
        // the state is kept aside, not deleted
        assert!(!home.paths.state_dir.exists());
        let aside = home
            .dir
            .path()
            .join(format!("data/icloud-drive/left-icloud-state-{}", left.at));
        assert_eq!(fs::read_to_string(aside.join("state.sqlite")).unwrap(), "rows");
        assert_eq!(home.omacloud_calls(), "status\nsync\n");
        // and once only; status reports it without making a new state
        assert_eq!(home.leave(None, 0).unwrap_err().code, "left_icloud");
        assert!(status(&home.paths).is_ok());
        assert!(!home.paths.state_dir.exists());
    }

    #[test]
    fn leave_to_moves_the_folder_into_one_omacloud_syncs() {
        let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let home = Home::new("Documents");
        let docs = home.dir.path().join("Documents");
        fs::create_dir_all(docs.join("full/x")).unwrap();
        assert_eq!(home.leave(Some(&docs.join("full")), 0).unwrap_err().code, "exists");
        let to = docs.join("iCloud Drive");
        home.leave(Some(&to), 0).unwrap();
        assert!(!home.paths.folder.exists());
        assert_eq!(fs::read_to_string(to.join("Docs/a.txt")).unwrap(), "a");
        assert!(!to.join(leave::MARKER).exists());
        assert_eq!(left_here().unwrap().folder, to);
    }
}
