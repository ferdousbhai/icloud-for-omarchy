//! `icloud photos <verb>`: every feature of the app from a terminal (or an
//! agent), without GTK or a display, as the `icloud` binary (`cli/`) mounts it. The commands run the same library code
//! as the window: `sync::run`, `thumbs::fetch` and the download pool,
//! `upload::upload_batch`, `CloudKit::delete_assets`, `thumbs::prune_cache`.
//!
//! Output follows the shared product contract ([`icloud_session::output`]):
//! text on a terminal, the JSON envelope `{"ok":true,"data","summary"}` when
//! piped, and `--json`/`--styled`/`--quiet`/`--ids-only`/`--count` to choose.
//! A failure in a machine mode is `{"ok":false,"error":{"code","message","hint"?}}`
//! on one line of stderr; in text mode `error:`/`hint:` lines on stderr.
//! Stdout holds only results. Progress (sync on a terminal, upload steps)
//! goes to stderr.
//!
//! Exit codes, Omarchy's as in every iCloud tool (docs/CLI.md): 0 ok and 1
//! for any failure, including some items of a `download`/`upload`/`delete`
//! failing (the data still lists every item, each failed one with its
//! `error`) and `status` while signed out. The error's `code` says which
//! failure it was (`usage`, `sign_in_required`, `photos_unavailable`,
//! `not_found`, `offline`, ...), so a caller branches on that.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use crate::catalog::{Catalog, Find, LAST_SYNC_KEY, Row, SYNC_TOKEN_KEY, Shown};
use crate::cloudkit::{CloudKit, Kind, Modified, sanitize};
use crate::config::{Dirs, DownloadMode, Settings};
use crate::crash;
use crate::place;
use crate::recall;
use crate::session;
use crate::still;
use crate::sync::{self, Mode, Progress, Report};
use crate::thumbs::{self, Downloader, Job, Priority, Targets};
use crate::transport::{Error, Result as LibResult, Transport};
use crate::upload::{self, BatchEvent, Step};
use clap::{Subcommand, ValueEnum};
use icloud_app::cli::{fold, usage, with_sign_in_hint};
use icloud_app::leave::{self, Left};
use icloud_app::page::Paging;
use icloud_app::sources::{self, How};
use icloud_session::cli::{self, EXIT_ERROR};
use icloud_session::output::{self, CliError, Mode as OutMode, Response, SIGN_IN_HINT};
use icloud_session::time::{days_from_civil, rfc3339};
use serde_json::{Value, json};

/// The command's name, as the lines of what it showed say it (`icloud_app::sources`).
const NAME: &str = "icloud-photos";

const AFTER_HELP: &str = "\
Output: human-readable text on a terminal, a JSON envelope
{\"ok\":true,\"data\",\"summary\"} when piped. --json forces the envelope,
--styled text, --quiet prints only the data, --ids-only one id per line
(album list: album ids; list, search, show, open, copy, wallpaper: item ids;
export, delete, undelete: the items that succeeded; add: the new asset
ids), --count the number of results (list, search, album list; the ids above;
prune: files removed; previews: previews fetched). Flags
combine: ids-only > count > quiet > json > styled. A failure is
{\"ok\":false,\"error\":{\"code\",\"message\",\"hint\"?}} on one line of
stderr, or error:/hint: lines on stderr in text mode; stdout holds only
results. Progress goes to stderr.

Exit codes: 0 ok, 1 any failure. Some items of export, add, delete,
undelete or previews failing also exits 1 (the data lists each item with its error), and
so does status while signed out. The error code tells failures apart:
  usage (also delete without --yes when nobody can be asked), not_found,
  cancelled, error, io, http (a 5xx with a hint);
  sign_in_required (icloud auth sign-in), photos_unavailable (iCloud
    Photos is not on for this Apple ID), session_rejected (iCloud keeps
    refusing the session although icloud-sessiond still holds it: sign in
    again);
  offline, network, session_service (icloud-sessiond unreachable),
    keyring_unavailable, bad_response;
  place_names_unavailable (search --near NAME without Lastbook: give
    LAT,LON), recall_unavailable (search --like without Recall installed
    and running)

ICLOUD_SESSION_MOCK=1 with ICLOUD_SESSION_MOCK_URL talks to the fake CloudKit server instead of Apple.";

/// Apple Photos: the catalog of the library, downloads and exports, uploads, deletes, and the window
#[derive(clap::Args)]
#[command(after_help = AFTER_HELP)]
pub struct Cli {
    /// Keep the catalog, cache, settings and library all under DIR instead
    /// of the XDG directories and ~/Pictures.
    #[arg(long, global = true, value_name = "DIR")]
    data_dir: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Sign-in state, where things live, catalog counts and the last sync.
    #[command(after_help = AFTER_HELP)]
    Status,
    /// Bring the catalog up to date (incremental, falling back to a full listing).
    #[command(after_help = AFTER_HELP)]
    Sync {
        /// List the whole library even when an incremental sync is possible.
        #[arg(long)]
        full: bool,
        /// Say what would be done, and do nothing.
        #[arg(long)]
        dry_run: bool,
    },
    /// The albums
    #[command(subcommand, after_help = AFTER_HELP)]
    Album(AlbumCommand),
    /// Photos and videos in the catalog, newest first.
    #[command(after_help = AFTER_HELP)]
    List {
        /// Only this album (an id from `album list`).
        #[arg(long, value_name = "ID")]
        album: Option<String>,
        /// Only items taken at or after DATE (YYYY-MM-DD, YYYY-MM-DDTHH:MM:SS[Z], UTC, or Unix seconds).
        #[arg(long, value_name = "DATE", value_parser = parse_date)]
        since: Option<i64>,
        /// At most N items on this page.
        #[arg(long, value_name = "N", default_value_t = PAGE)]
        limit: usize,
        #[command(flatten)]
        paging: Paging,
        /// Only this kind.
        #[arg(long, value_enum)]
        kind: Option<KindFilter>,
    },
    /// Find photos and videos in the catalog by what iCloud says of them, newest first
    ///
    /// WORDS must all be in an item's file name, title, caption or keywords
    /// (case ignored); each option narrows further, and all must hold. Reads
    /// the catalog only: no network, nothing changed; run `sync` first for
    /// what changed in iCloud. iCloud says nothing of what a picture shows
    /// or who is in it; --like asks Recall, where it is installed and
    /// running, which of the previews in the cache look like some words
    /// ("red bicycle"), and gives those most like them, the best first
    /// (20 unless --limit says). A preview that is not cached cannot be
    /// found so: the summary says how many items were covered, and
    /// `icloud photos previews` fetches the rest. iCloud says where an item
    /// was taken as coordinates alone, so --near takes coordinates, or a
    /// place's name where Lastbook is installed: its offline index of places
    /// (`lastbook place NAME`, no network) says where that is, and the
    /// summary says which place was used ("near Ubud, Bali, Indonesia (10
    /// km)") and names the others of that name, to narrow ("Ubud, Bali").
    /// Without Lastbook, or for a name it does not know, give LAT,LON.
    ///
    /// JSON: the items as `list` gives them: [{id, filename, created,
    /// created_unix, kind ("photo", "video", "live", "screenshot"), size,
    /// width, height, local_path, live_path, thumb_path, favorite, duration
    /// (a video's seconds) | null, title | null, caption | null, keywords:
    /// [word], latitude | null, longitude | null, distance_km (with --near),
    /// score (with --like: higher is more like the words)}]
    ///
    /// Examples:
    ///   icloud photos search --favorite --limit 20
    ///   icloud photos search --kind screenshot --since 2026-11-01
    ///   icloud photos search --since 2026-07-01 --before 2026-08-01 --kind video
    ///   icloud photos search --near 38.72,-9.14 --radius 25 --album Trips
    ///   icloud photos search --near "Ubud, Bali" --since 2026-01-01
    ///   icloud photos search --like "red bicycle" --since 2026-06-01 --limit 10
    ///   icloud photos search harbour dinner
    #[command(after_help = AFTER_HELP, verbatim_doc_comment)]
    Search {
        /// Words to find in the file name, title, caption or keywords.
        words: Vec<String>,
        /// Only this album: an id from `album list`, or its name.
        #[arg(long, value_name = "ALBUM")]
        album: Option<String>,
        /// Only items taken at or after DATE (YYYY-MM-DD, YYYY-MM-DDTHH:MM:SS[Z], UTC, or Unix seconds).
        #[arg(long, value_name = "DATE", value_parser = parse_date)]
        since: Option<i64>,
        /// Only items taken before DATE (a day alone: before that day began).
        #[arg(long, value_name = "DATE", value_parser = parse_date)]
        before: Option<i64>,
        /// Only this kind.
        #[arg(long, value_enum)]
        kind: Option<KindFilter>,
        /// Only favourites.
        #[arg(long, visible_alias = "favourite")]
        favorite: bool,
        /// Only items taken within --radius of this point, in degrees (38.72,-9.14), or of the place of this
        /// name ("Ubud, Bali"), which Lastbook looks up.
        #[arg(long, value_name = "LAT,LON|PLACE", value_parser = parse_near, allow_hyphen_values = true)]
        near: Option<Near>,
        /// How far from --near, in kilometres.
        #[arg(long, value_name = "KM", requires = "near", default_value = "10", value_parser = parse_radius)]
        radius: f64,
        /// Only the items whose preview looks most like these words, the best first (asks Recall).
        #[arg(long, value_name = "WORDS", value_parser = parse_like)]
        like: Option<String>,
        /// At most N items on this page (20 with --like, else 50).
        #[arg(long, value_name = "N")]
        limit: Option<usize>,
        #[command(flatten)]
        paging: Paging,
    },
    /// Fetch the previews the cache lacks, so that `search --like` covers every item
    ///
    /// `search --like` finds an item by its preview in the cache, and the
    /// cache holds the previews something has shown so far. This fetches
    /// iCloud's small preview of each item that has none here, the newest
    /// first, a few at a time, saying how far it is; it stops at once when
    /// the sign-in has lapsed, and can be stopped and run again. It runs
    /// only when asked: nothing fetches them in the background.
    ///
    /// JSON: {fetched, failed, missing (before it ran), remaining, covered,
    /// total}; exit 1 with the data when some failed.
    ///
    /// Examples:
    ///   icloud photos previews
    ///   icloud photos previews --limit 200
    #[command(after_help = AFTER_HELP, verbatim_doc_comment)]
    Previews {
        /// At most N previews, the newest items first.
        #[arg(long, value_name = "N")]
        limit: Option<usize>,
    },
    /// Everything the catalog knows about one item.
    #[command(after_help = AFTER_HELP)]
    Show {
        /// The item, by the id list gives.
        id: String,
    },
    /// Download originals (and a Live Photo's video) into the library folder, or export them
    ///
    /// In text mode prints each saved path as it finishes (failures on
    /// stderr). The data is one entry per id asked for, in that order:
    /// {id, path, live_path, live_error} or {id, error}. Exits 1 if any
    /// item failed. With --thumb: iCloud's thumbnail of one item, fetched
    /// into the cache, and its path: {id, path, cache_path}.
    #[command(after_help = AFTER_HELP)]
    Export {
        /// The items, by the ids list gives.
        #[arg(required_unless_present = "every", conflicts_with = "every")]
        ids: Vec<String>,
        /// Every original, or Live Photo video, not in the library folder (never downloaded, or its file gone) (what "download all" does in the app).
        #[arg(long = "all", id = "every")]
        every: bool,
        /// iCloud's large JPEG preview (the viewer's image) instead of the original.
        #[arg(long, conflicts_with = "thumb")]
        medium: bool,
        /// iCloud's thumbnail of one item, into the cache (--out: copied to that file too).
        #[arg(long, conflicts_with = "every")]
        thumb: bool,
        /// Export originals to DIR/<year>/<month>/ instead of the library
        /// folder (copied from the library when already downloaded; nothing
        /// there is replaced, and the catalog keeps the library's paths; DIR
        /// being the library folder is a plain download);
        /// with --medium, copy the preview to DIR.
        #[arg(long, value_name = "DIR")]
        out: Option<PathBuf>,
    },
    /// Open the Photos window; with an item id, download that original if
    /// needed and open it in the default app instead (the viewer's Open).
    #[command(after_help = AFTER_HELP)]
    Open {
        /// The item to open in the default app; without one, the window opens.
        id: Option<String>,
        /// Open iCloud's large JPEG preview instead of the original.
        #[arg(long)]
        medium: bool,
    },
    /// Put a photo on the clipboard as an image (the viewer's Copy Image).
    ///
    /// Uses the file the viewer shows (a JPEG or PNG original, else iCloud's
    /// JPEG preview, fetched if needed), copied with wl-copy. The data is
    /// {id, path, type}.
    #[command(after_help = AFTER_HELP)]
    Copy {
        /// The item, by the id list gives.
        id: String,
    },
    /// Make a photo the Omarchy background (the viewer's Set as Wallpaper).
    ///
    /// Uses the file the viewer shows, fetched if needed, and runs
    /// omarchy-theme-bg-set. A preview from the cache is first copied to the
    /// data folder, which keeps only the current wallpaper. The data is
    /// {id, path}.
    #[command(after_help = AFTER_HELP)]
    Wallpaper {
        /// The item, by the id list gives.
        id: String,
        /// Say what would be done, and do nothing.
        #[arg(long)]
        dry_run: bool,
    },
    /// Upload photos and videos, then sync so they appear in the catalog.
    ///
    /// Progress on stderr. The data is {files: [{file, asset_id,
    /// master_id, duplicate} | {file, error}], uploaded, duplicates,
    /// failed, album, album_error, sync, sync_error, not_in_catalog}. Exits
    /// 1 if any file failed, or the album or the sync afterwards did.
    #[command(after_help = AFTER_HELP)]
    Add {
        /// The photos and videos to upload.
        #[arg(required = true)]
        files: Vec<PathBuf>,
        /// Also add the uploaded items to this album.
        #[arg(long, value_name = "ID")]
        album: Option<String>,
        /// Skip the sync afterwards.
        #[arg(long)]
        no_sync: bool,
        /// Say what would be uploaded, and upload nothing.
        #[arg(long)]
        dry_run: bool,
    },
    /// Move items to Recently Deleted in iCloud (on every device).
    ///
    /// Asks in text mode on a terminal (stdin and stdout); anywhere else
    /// --yes is required (a usage error otherwise). The data is
    /// [{id, deleted, already, error?}]; an item iCloud has deleted already
    /// (a delete run before) is done, with already true. Exits 1 if any
    /// item failed.
    #[command(after_help = AFTER_HELP)]
    Delete {
        /// The items, by the ids list gives.
        #[arg(required = true)]
        ids: Vec<String>,
        /// Do not ask; required when nobody can be asked (not a terminal, or a machine output mode).
        #[arg(long, short)]
        yes: bool,
        /// Say what would be deleted, and delete nothing.
        #[arg(long)]
        dry_run: bool,
    },
    /// Bring items back from Recently Deleted: undo `delete`.
    ///
    /// Takes the ids `delete` printed. The data is [{id, restored, already,
    /// error?}]; an item restored here already (a restore run before) is
    /// done, with already true; one never deleted is an error. Exits 1 if
    /// any item failed (one emptied from Recently Deleted, or
    /// gone after its 30 days, cannot come back).
    #[command(after_help = AFTER_HELP)]
    Undelete {
        /// The items, by the ids delete printed.
        #[arg(required = true)]
        ids: Vec<String>,
        /// Say what would be brought back, and change nothing.
        #[arg(long)]
        dry_run: bool,
    },
    /// Remove cached previews of deleted items and trim the preview cache.
    #[command(after_help = AFTER_HELP)]
    Prune {
        /// Say what would be removed, and remove nothing.
        #[arg(long)]
        dry_run: bool,
    },
    /// Leave iCloud for Omacloud: every original into the library folder, which Omacloud syncs.
    ///
    /// Optional, and for good on this computer. Needs Omacloud installed, set
    /// up and syncing the library folder (~/Pictures); then syncs the
    /// catalog, asks (type `leave` at a terminal; elsewhere --yes, only when
    /// the person asked), downloads every original and Live Photo video not
    /// in the folder yet, writes each album as a list of files in Albums/,
    /// and records the leaving: nothing here talks to iCloud again, and
    /// iCloud keeps its copy as it is. A download that fails stops it
    /// (download_incomplete), leaving nothing; run it again to resume. Data:
    /// {folder, left_at, downloaded, albums, omacloud_synced, already, warnings}.
    #[command(after_help = AFTER_HELP)]
    Leave {
        /// Leave without asking: only when the person asked to leave iCloud for Photos.
        #[arg(long)]
        yes: bool,
        /// Say what would be done, and do nothing.
        #[arg(long)]
        dry_run: bool,
    },
    /// Show the preferences, or change them.
    #[command(after_help = AFTER_HELP)]
    Config {
        /// Folder for downloaded originals.
        #[arg(long, value_name = "DIR")]
        library_dir: Option<PathBuf>,
        /// Download originals on demand, or all of them in the background (the app).
        #[arg(long, value_enum)]
        download: Option<DownloadMode>,
        /// Say what would change, and change nothing.
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Subcommand)]
enum AlbumCommand {
    /// Albums in the catalog: id, name, photo count.
    #[command(after_help = AFTER_HELP)]
    List {
        /// At most N albums on this page.
        #[arg(long, value_name = "N", default_value_t = PAGE)]
        limit: usize,
        #[command(flatten)]
        paging: Paging,
    },
}

/// The page `list`, `search` and `album list` print when no --limit says.
const PAGE: usize = 50;

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum KindFilter {
    /// A still that is neither a Live Photo nor a screenshot.
    Photo,
    Video,
    /// A Live Photo.
    Live,
    Screenshot,
}

impl KindFilter {
    fn shown(self) -> Shown {
        match self {
            KindFilter::Photo => Shown::Photo,
            KindFilter::Video => Shown::Video,
            KindFilter::Live => Shown::Live,
            KindFilter::Screenshot => Shown::Screenshot,
        }
    }
}

/// A failure: either already the contract's error object (usage, not
/// found, cancelled), or a library error that [`classify`] maps.
enum Fail {
    Cli(CliError),
    Err(Error),
}

impl From<Error> for Fail {
    fn from(e: Error) -> Self {
        Fail::Err(e)
    }
}

impl From<std::io::Error> for Fail {
    fn from(e: std::io::Error) -> Self {
        Fail::Err(e.into())
    }
}

impl From<CliError> for Fail {
    fn from(e: CliError) -> Self {
        Fail::Cli(e)
    }
}

type Res<T> = std::result::Result<T, Fail>;

fn other(msg: impl Into<String>) -> Fail {
    Fail::Err(Error::Other(msg.into()))
}

fn not_found(msg: impl Into<String>) -> CliError {
    CliError::new("not_found", EXIT_ERROR, msg)
}

fn cancelled(msg: impl Into<String>) -> CliError {
    CliError::new("cancelled", EXIT_ERROR, msg)
}

/// Runs `icloud photos` as parsed, in the output mode `icloud` chose; returns the exit code.
/// Compact local Photos status and newest items for `icloud bar`: opens the
/// SQLite catalog once (never creates it), counts rows via `COUNT(*)` without
/// stating every library file, and never touches `icloud-sessiond`.
pub fn bar_snapshot(limit: usize) -> (Value, Value) {
    let dirs = Dirs::from_env();
    let settings = Settings::load(&dirs);
    let ctx = Ctx {
        mode: OutMode::Quiet,
        dirs,
        settings,
    };
    let left = left_here(&ctx).map(|l| json!({ "at": l.at, "folder": l.folder }));
    let catalog = ctx.dirs.catalog();
    let (assets, last_sync, recent) = if catalog.exists() {
        let Ok(cat) = ctx.catalog() else {
            return (Value::Null, json!([]));
        };
        let Ok(count) = cat.count() else {
            return (Value::Null, json!([]));
        };
        let last = cat
            .meta(LAST_SYNC_KEY)
            .ok()
            .flatten()
            .and_then(|v| v.parse::<i64>().ok());
        let rows = cat.search(&Find::default(), |_| true, limit).unwrap_or_default();
        let items: Vec<Value> = rows
            .iter()
            .map(|r| {
                json!({
                    "id": r.id,
                    "thumb_path": existing(&r.thumb_path),
                })
            })
            .collect();
        (count.max(0) as usize, last, items)
    } else {
        (0, None, Vec::new())
    };
    let status = json!({
        "assets": assets,
        "last_sync_unix": last_sync,
        "left": left,
    });
    (status, Value::Array(recent))
}

pub fn run(cli: Cli, mode: OutMode) -> u8 {
    match dispatch(cli, mode) {
        Ok(resp) => resp.print(mode),
        Err(fail) => classify(fail).report(mode),
    }
}

/// A failure as the contract's error: exit code, JSON `code`, message and
/// remediation hint, per the shared mapping (docs/CLI.md). Everything shaped
/// like an icloud-session failure (sign-in, HTTP, network, icloud-sessiond,
/// keyring, I/O, ...) goes through `output::session_failure`, so it reads
/// exactly as in every iCloud tool; a 401/421 there persisted although the
/// daemon says signed in (`session_rejected`). The sign-in hint gains
/// Photos' own ways to sign in.
fn classify(fail: Fail) -> CliError {
    let e = match fail {
        Fail::Cli(e) => return e,
        Fail::Err(e) => e,
    };
    match e {
        Error::Session(session) => with_sign_in_hint(output::session_failure(&session), sign_in_hint()),
        // An I/O error, local or the session's, reads the same (`io`).
        Error::Io(e) => output::session_failure(&icloud_session::Error::Io(e)),
        e @ Error::NotOffered(_) => CliError::new("photos_unavailable", EXIT_ERROR, e.to_string())
            .hint("turn on iCloud Photos for this Apple ID (on an Apple device or icloud.com), then try again"),
        e => CliError::new("error", EXIT_ERROR, e.to_string()),
    }
}

/// The shared sign-in hint, plus Photos' own ways to sign in.
fn sign_in_hint() -> String {
    format!("{SIGN_IN_HINT}, or sign in from any iCloud app")
}

struct Ctx {
    mode: OutMode,
    dirs: Dirs,
    settings: Settings,
}

impl Ctx {
    fn catalog(&self) -> Res<Catalog> {
        Ok(Catalog::open(&self.dirs.catalog())?)
    }

    fn transport(&self) -> Res<Arc<dyn Transport>> {
        if let Some(left) = left_here(self) {
            return Err(leave::left_error("Photos", &left).into());
        }
        Ok(session::connect()?)
    }

    /// The library folder, or with `out` that folder as an export
    /// (`download --out`), which the catalog does not record. `out` naming
    /// the library folder itself is no export: the file is the library's.
    fn targets(&self, out: Option<&Path>) -> Targets {
        let real = |p: &Path| std::fs::canonicalize(p).or_else(|_| std::path::absolute(p)).ok();
        let out = out.filter(|dir| real(dir).is_none_or(|dir| Some(dir) != real(&self.settings.library_dir)));
        Targets {
            dirs: self.dirs.clone(),
            library: out.map_or_else(|| self.settings.library_dir.clone(), Path::to_path_buf),
            export: out.is_some(),
        }
    }

    /// Text mode: per-item lines are streamed as they happen.
    fn text(&self) -> bool {
        self.mode == OutMode::Human
    }
}

/// A line on stdout, safe for a terminal (file names come from iCloud).
fn say(line: &str) {
    println!("{}", output::terminal_safe(line));
}

/// A line on stderr, safe for a terminal.
fn warn(line: &str) {
    eprintln!("{}", output::terminal_safe(line));
}

fn plural(n: usize, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {many}")
    }
}

fn dispatch(cli: Cli, mode: OutMode) -> Res<Response> {
    let (dirs, settings) = match &cli.data_dir {
        Some(dir) => {
            let root = std::path::absolute(dir)?;
            let dirs = Dirs::under(&root);
            // The library is kept under that directory too.
            let settings = Settings::saved(&dirs).unwrap_or(Settings {
                library_dir: root.join("library"),
                download: DownloadMode::OnDemand,
            });
            (dirs, settings)
        }
        None => {
            let dirs = Dirs::from_env();
            let settings = Settings::load(&dirs);
            (dirs, settings)
        }
    };
    let ctx = Ctx { mode, dirs, settings };
    // Left iCloud: what reaches iCloud refuses; what reads the catalog or
    // the files here still works.
    if let Some(left) = left_here(&ctx) {
        match &cli.command {
            Command::Status
            | Command::Album(_)
            | Command::List { .. }
            | Command::Search { .. }
            | Command::Show { .. }
            | Command::Prune { .. }
            | Command::Config { .. }
            | Command::Leave { .. }
            // The window, which shows for itself that Photos left iCloud here,
            // and local file actions (refusing in `Ctx::transport` only if a fetch is needed).
            | Command::Open { .. }
            | Command::Copy { .. }
            | Command::Wallpaper { .. } => {}
            _ => return Err(leave::left_error("Photos", &left).into()),
        }
    }
    match cli.command {
        Command::Status => status(&ctx),
        Command::Sync { full, .. } => sync_cmd(&ctx, full),
        Command::Album(AlbumCommand::List { limit, paging }) => albums(&ctx, limit, &paging),
        Command::List {
            album,
            since,
            limit,
            paging,
            kind,
        } => list(&ctx, album.as_deref(), since, limit, &paging, kind),
        Command::Search {
            words,
            album,
            since,
            before,
            kind,
            favorite,
            near,
            radius,
            like,
            limit,
            paging,
        } => {
            let find = Find {
                album,
                since,
                before,
                kind: kind.map(KindFilter::shown),
                favorite,
                placed: near.is_some(),
            };
            // The place first: a name nobody knows fails before anything is read.
            let near = near.map(|near| around(near, radius)).transpose()?;
            search(&ctx, &words, find, near, like.as_deref(), limit, &paging)
        }
        Command::Previews { limit } => previews(&ctx, limit),
        Command::Show { id } => info(&ctx, &id),
        Command::Export {
            ids, thumb: true, out, ..
        } => match ids.as_slice() {
            [id] => self::thumb(&ctx, id, out.as_deref()),
            _ => Err(usage("--thumb takes one item's id").into()),
        },
        Command::Export {
            ids,
            every,
            medium,
            out,
            ..
        } => download(&ctx, ids, every, medium, out.as_deref()),
        Command::Open { id: Some(id), medium } => open(&ctx, &id, medium),
        Command::Open { id: None, medium } => open_window(medium),
        Command::Copy { id } => copy(&ctx, &id),
        Command::Wallpaper { id, .. } => wallpaper(&ctx, &id),
        Command::Add {
            files, album, no_sync, ..
        } => upload_cmd(&ctx, &files, album.as_deref(), no_sync),
        Command::Delete { ids, yes, .. } => delete(&ctx, &ids, yes),
        Command::Undelete { ids, .. } => restore(&ctx, &ids),
        Command::Prune { .. } => prune(&ctx),
        Command::Leave { yes, .. } => leave_cmd(&ctx, yes),
        Command::Config {
            library_dir, download, ..
        } => config(ctx, library_dir, download),
    }
}

// ---- status, sync, config --------------------------------------

fn status(ctx: &Ctx) -> Res<Response> {
    let (signed_in, sign_in_error) = match session::sign_in_state() {
        Ok(s) => (Some(s.signed_in), None),
        Err(e) => (None, Some(e.to_string())),
    };
    let catalog = ctx.dirs.catalog();
    // Do not create a catalog just to report that there is none.
    let (assets, albums, downloaded, last_sync, token) = if catalog.exists() {
        let cat = ctx.catalog()?;
        let rows = cat.assets(None)?;
        let downloaded = rows
            .iter()
            .filter(|r| r.local_path.as_ref().is_some_and(|p| p.exists()))
            .count();
        let last = cat.meta(LAST_SYNC_KEY)?.and_then(|v| v.parse::<i64>().ok());
        (
            rows.len(),
            cat.albums()?.len(),
            downloaded,
            last,
            cat.meta(SYNC_TOKEN_KEY)?.is_some() && !cat.details_pending()?,
        )
    } else {
        (0, 0, 0, None, false)
    };
    let mode = download_mode_name(ctx.settings.download);
    let v = json!({
        "signed_in": signed_in,
        "sign_in_error": sign_in_error,
        "mock": session::is_mock(),
        "catalog": catalog,
        "catalog_exists": catalog.exists(),
        "assets": assets,
        "albums": albums,
        "downloaded": downloaded,
        "last_sync": last_sync.map(rfc3339),
        "last_sync_unix": last_sync,
        "incremental_sync_ready": token,
        "library_dir": ctx.settings.library_dir,
        "cache_dir": ctx.dirs.cache,
        "settings": ctx.dirs.settings(),
        "download_mode": mode,
        "left": left_here(ctx).map(|l| json!({ "at": l.at, "folder": l.folder })),
    });
    let signed = match (signed_in, &sign_in_error) {
        (Some(true), _) => "yes".to_owned(),
        (Some(false), _) => "no (run `icloud auth sign-in`)".to_owned(),
        (None, e) => format!("unknown ({})", e.as_deref().unwrap_or("")),
    };
    let human = [
        format!(
            "Signed in:     {signed}{}",
            if session::is_mock() { " [mock]" } else { "" }
        ),
        format!(
            "Catalog:       {}{}",
            catalog.display(),
            if catalog.exists() { "" } else { " (not created yet)" }
        ),
        format!("Items:         {assets} ({downloaded} downloaded)"),
        format!("Albums:        {albums}"),
        format!(
            "Last sync:     {}",
            last_sync.map_or_else(|| "never".to_owned(), rfc3339)
        ),
        format!("Library:       {}", ctx.settings.library_dir.display()),
        format!("Cache:         {}", ctx.dirs.cache.display()),
        format!("Download mode: {mode}"),
    ]
    .join("\n");
    let state = match signed_in {
        Some(true) => "Signed in",
        Some(false) => "Not signed in",
        None => "Sign-in state unknown",
    };
    let summary = format!(
        "{state}; {}, {}",
        plural(assets, "item", "items"),
        plural(albums, "album", "albums")
    );
    let left = left_here(ctx);
    let human = match &left {
        Some(l) => format!("{human}\nLeft iCloud:   Omacloud syncs {}", l.folder.display()),
        None => human,
    };
    let resp = Response::new(v, summary).human(human);
    // left iCloud, being signed out is no failure
    Ok(if signed_in == Some(false) && left.is_none() {
        resp.exit(EXIT_ERROR)
    } else {
        resp
    })
}

fn download_mode_name(mode: DownloadMode) -> &'static str {
    match mode {
        DownloadMode::OnDemand => "on-demand",
        DownloadMode::All => "all",
    }
}

fn report_json(r: &Report) -> Value {
    json!({
        "mode": match r.mode { Mode::Full => "full", Mode::Incremental => "incremental" },
        "assets": r.assets,
        "removed": r.removed,
        "albums": r.albums,
        "fell_back": r.fell_back,
    })
}

fn report_summary(r: &Report) -> String {
    let mode = match r.mode {
        Mode::Full => "Full",
        Mode::Incremental => "Incremental",
    };
    format!(
        "{mode} sync: {} updated, {} removed, {} albums",
        r.assets, r.removed, r.albums
    )
}

fn report_text(r: &Report) -> String {
    let mut s = report_summary(r);
    if let Some(why) = &r.fell_back {
        s.push_str(&format!("\n(incremental sync failed: {why}; did a full listing)"));
    }
    s
}

/// Run the app's sync, with progress on stderr in text mode when stderr is a
/// terminal.
fn run_sync(ctx: &Ctx, t: &dyn Transport, full: bool) -> Res<Report> {
    let tty = ctx.text() && std::io::stderr().is_terminal();
    let progress = move |p: Progress| {
        if !tty {
            return;
        }
        let text = match p {
            Progress::Albums => "listing albums".to_owned(),
            Progress::Assets(n) => format!("listed {n} items"),
            Progress::AlbumMembers { done, total } => format!("album {}/{total}", done + 1),
            Progress::Changes(n) => format!("{n} changes"),
        };
        eprint!("\r\x1b[2Ksyncing: {text}");
    };
    let result = sync::run(t, &ctx.dirs, full, &progress);
    if tty {
        eprint!("\r\x1b[2K");
    }
    Ok(result?)
}

fn sync_cmd(ctx: &Ctx, full: bool) -> Res<Response> {
    let t = ctx.transport()?;
    let report = run_sync(ctx, &*t, full)?;
    Ok(Response::new(report_json(&report), report_summary(&report)).human(report_text(&report)))
}

fn config(mut ctx: Ctx, library_dir: Option<PathBuf>, download: Option<DownloadMode>) -> Res<Response> {
    let changed = library_dir.is_some() || download.is_some();
    if let Some(dir) = library_dir {
        ctx.settings.library_dir = std::path::absolute(dir)?;
    }
    if let Some(d) = download {
        ctx.settings.download = d;
    }
    if changed {
        ctx.settings.save(&ctx.dirs)?;
    }
    let mode = download_mode_name(ctx.settings.download);
    let v = json!({ "library_dir": ctx.settings.library_dir, "download": mode, "file": ctx.dirs.settings(), "saved": changed });
    let summary = if changed {
        "Saved the preferences"
    } else {
        "The preferences"
    };
    let human = format!(
        "library_dir = {}\ndownload    = {mode}",
        ctx.settings.library_dir.display()
    );
    Ok(Response::new(v, summary).human(human))
}

// ---- reading the catalog ------------------------------------------------

fn kind_of(r: &Row) -> &'static str {
    r.shown().as_str()
}

/// A video's length in seconds; none for a photo.
fn seconds(r: &Row) -> Option<f64> {
    (r.details.duration_ms > 0).then_some(r.details.duration_ms as f64 / 1000.0)
}

fn existing(p: &Option<PathBuf>) -> Option<&PathBuf> {
    p.as_ref().filter(|p| p.exists())
}

fn row_json(r: &Row) -> Value {
    json!({
        "id": r.id,
        "filename": r.filename,
        "created": rfc3339(r.created),
        "created_unix": r.created,
        "kind": kind_of(r),
        "size": r.size,
        "width": r.w,
        "height": r.h,
        "local_path": existing(&r.local_path),
        "live_path": existing(&r.live_path),
        // The preview already in the cache, if any: `thumb` fetches one.
        "thumb_path": existing(&r.thumb_path),
        "favorite": r.details.favorite,
        "duration": seconds(r),
        "title": r.details.title,
        "caption": r.details.caption,
        "keywords": r.details.keywords,
        "latitude": r.details.place.map(|p| p.0),
        "longitude": r.details.place.map(|p| p.1),
    })
}

/// A row of `list` and `search` for a person: tab-separated, the path of a downloaded original last.
fn row_line(r: &Row) -> String {
    let local = existing(&r.local_path)
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "-".into());
    format!(
        "{}\t{}\t{}\t{}\t{}\t{}",
        r.id,
        rfc3339(r.created),
        kind_of(r),
        r.size,
        r.filename,
        local
    )
}

/// An item as a line of what a command showed (`icloud_app::sources`): its file name, when it was taken, its
/// caption where it has one, and the album where the command is about one.
fn source(r: &Row, album: Option<&str>) -> sources::Item {
    sources::Item {
        id: r.id.clone(),
        title: r.filename.clone(),
        from: album.unwrap_or_default().to_owned(),
        at: Some(r.created.saturating_mul(1000)),
        text: r.details.caption.clone().unwrap_or_default(),
    }
}

/// Says the item a command fetched to be looked at, where a harness asked.
fn say_read(cat: &Catalog, id: &str) {
    if let Ok(Some(r)) = cat.asset(id) {
        sources::say(NAME, How::Read, [source(&r, None)]);
    }
}

/// `list` and `search` on a catalog made before it kept what a search goes
/// by, not synced since: said on stderr and as the envelope's
/// `meta.warning`, since an empty answer would read as "no such photo".
fn with_stale_warning(cat: &Catalog, response: Response) -> Res<Response> {
    if !cat.details_pending()? {
        return Ok(response);
    }
    let warning = "this catalog was made before it kept favourites, screenshots, captions, keywords and places: \
                   run `icloud photos sync` once to fill them in";
    icloud_app::cli::warning(warning);
    Ok(response.meta("warning", warning))
}

fn albums(ctx: &Ctx, limit: usize, paging: &Paging) -> Res<Response> {
    let page = paging.page(ctx.catalog()?.albums()?, limit)?;
    let (rows, next) = (page.items, page.next);
    let v: Vec<Value> = rows
        .iter()
        .map(|a| json!({ "id": a.id, "name": a.name, "count": a.count }))
        .collect();
    let human = rows
        .iter()
        .map(|a| format!("{}\t{}\t{}", a.id, a.count, a.name))
        .collect::<Vec<_>>()
        .join("\n");
    let response = Response::new(v, plural(page.total, "album", "albums"))
        .human(human)
        .ids(rows.iter().map(|a| a.id.clone()).collect());
    Ok(icloud_app::page::next_meta(response, next.as_deref()))
}

fn check_album(cat: &Catalog, album: &str) -> Res<()> {
    if cat.albums()?.iter().any(|x| x.id == album) {
        Ok(())
    } else {
        Err(not_found(format!("no album {album} in the catalog"))
            .hint("see `icloud photos album list` (or run `icloud photos sync` first)")
            .into())
    }
}

fn list(
    ctx: &Ctx,
    album: Option<&str>,
    since: Option<i64>,
    limit: usize,
    paging: &Paging,
    kind: Option<KindFilter>,
) -> Res<Response> {
    let cat = ctx.catalog()?;
    if let Some(a) = album {
        check_album(&cat, a)?;
    }
    let find = Find {
        album: album.map(str::to_owned),
        since,
        kind: kind.map(KindFilter::shown),
        ..Find::default()
    };
    let page = paging.page(cat.search(&find, |_| true, paging.want(limit)?)?, limit)?;
    let rows = page.items;
    let mut human = if rows.is_empty() {
        "No items (0).".to_string()
    } else {
        rows.iter().map(row_line).collect::<Vec<_>>().join("\n")
    };
    if let Some(next) = &page.next {
        human.push_str(&format!(
            "\nShowing {} (more available; pass --page-token {next})",
            plural(rows.len(), "item", "items")
        ));
    }
    let data: Vec<Value> = rows.iter().map(row_json).collect();
    let name = album.and_then(|id| cat.albums().ok()?.into_iter().find(|a| a.id == id).map(|a| a.name));
    sources::say(NAME, How::Listed, rows.iter().map(|r| source(r, name.as_deref())));
    let response = Response::new(data, plural(rows.len(), "item", "items"))
        .human(human)
        .ids(rows.iter().map(|r| r.id.clone()).collect());
    with_stale_warning(&cat, icloud_app::page::next_meta(response, page.next.as_deref()))
}

/// The album `--album` names: an id as `albums` prints it, or a name, its case ignored.
fn album_named(cat: &Catalog, album: &str) -> Res<(String, String)> {
    let albums = cat.albums()?;
    if let Some(a) = albums.iter().find(|a| a.id == album) {
        return Ok((a.id.clone(), a.name.clone()));
    }
    let wanted = fold(album.trim());
    let mut named = albums.iter().filter(|a| fold(a.name.trim()) == wanted);
    match (named.next(), named.next()) {
        (Some(a), None) => Ok((a.id.clone(), a.name.clone())),
        (Some(_), Some(_)) => Err(usage(format!("more than one album is named {album:?}"))
            .hint("give the album's id, from `icloud photos album list`")
            .into()),
        _ => Err(not_found(format!("no album {album} in the catalog"))
            .hint("see `icloud photos album list` (or run `icloud photos sync` first)")
            .into()),
    }
}

/// Kilometres between two points in degrees, along the globe (haversine, a sphere of the Earth's mean radius).
fn distance_km(a: (f64, f64), b: (f64, f64)) -> f64 {
    let (lat1, lat2) = (a.0.to_radians(), b.0.to_radians());
    let (dlat, dlon) = (lat2 - lat1, (b.1 - a.1).to_radians());
    let h = (dlat / 2.0).sin().powi(2) + lat1.cos() * lat2.cos() * (dlon / 2.0).sin().powi(2);
    2.0 * 6371.0088 * h.sqrt().min(1.0).asin()
}

/// Whether every word is in what iCloud says of the item in words: its file name, title, caption and keywords.
fn has_words(r: &Row, words: &[String]) -> bool {
    if words.is_empty() {
        return true;
    }
    let d = &r.details;
    let mut text = fold(&r.filename);
    for part in d.title.iter().chain(&d.caption).chain(&d.keywords) {
        text.push('\n');
        text.push_str(&fold(part));
    }
    words.iter().all(|w| text.contains(w.as_str()))
}

fn search(
    ctx: &Ctx,
    words: &[String],
    mut find: Find,
    around: Option<Around>,
    like: Option<&str>,
    limit: Option<usize>,
    paging: &Paging,
) -> Res<Response> {
    let limit = limit.unwrap_or(if like.is_some() { LIKE_LIMIT } else { PAGE });
    let near = around.as_ref().map(|a| (a.point, a.radius));
    let cat = ctx.catalog()?;
    let album = find.album.take().map(|a| album_named(&cat, &a)).transpose()?;
    find.album = album.as_ref().map(|(id, _)| id.clone());
    let words: Vec<String> = words.iter().flat_map(|w| w.split_whitespace()).map(fold).collect();
    let within = |r: &Row| match (near, r.details.place) {
        (Some((point, radius)), Some(place)) => distance_km(point, place) <= radius,
        (Some(_), None) => false,
        (None, _) => true,
    };
    let rows = cat.search(
        &find,
        |r| has_words(r, &words) && within(r),
        // By likeness the best of them all are kept, not the newest.
        if like.is_some() {
            usize::MAX
        } else {
            paging.want(limit)?
        },
    )?;
    let (rows, likeness) = match like {
        Some(like) => {
            let (rows, likeness) = alike(ctx, rows, like, paging.want(limit)?)?;
            (rows, Some(likeness))
        }
        None => (rows, None),
    };
    let page = paging.page(rows, limit)?;
    let rows = page.items;
    let score = |r: &Row| likeness.as_ref().and_then(|l| l.scores.get(&r.id).copied());
    let away = |r: &Row| {
        near.zip(r.details.place)
            .map(|((point, _), place)| distance_km(point, place))
    };
    let mut human = if rows.is_empty() {
        "No matches (0).".to_string()
    } else {
        rows.iter()
            .map(|r| {
                let mut line = row_line(r);
                if let Some(km) = away(r) {
                    line.push_str(&format!("\t{km:.1} km"));
                }
                if let Some(score) = score(r) {
                    line.push_str(&format!("\t{score:.3}"));
                }
                line
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    if let Some(next) = &page.next {
        human.push_str(&format!(
            "\nShowing {} (more available; pass --page-token {next})",
            plural(rows.len(), "item", "items")
        ));
    }
    let data: Vec<Value> = rows
        .iter()
        .map(|r| {
            let mut v = row_json(r);
            if let Some(km) = away(r) {
                v["distance_km"] = json!((km * 1000.0).round() / 1000.0);
            }
            if let Some(score) = score(r) {
                v["score"] = json!((score * 10_000.0).round() / 10_000.0);
            }
            v
        })
        .collect();
    let name = album.as_ref().map(|(_, name)| name.as_str());
    sources::say(NAME, How::Listed, rows.iter().map(|r| source(r, name)));
    let mut summary = plural(rows.len(), "item", "items");
    if let Some(said) = around.as_ref().and_then(|a| a.said.as_deref()) {
        summary.push(' ');
        summary.push_str(said);
    }
    if let Some(l) = &likeness {
        summary.push_str(&format!(
            " most like {:?}; searched {} of {}",
            l.words,
            l.covered,
            plural(l.total, "item", "items")
        ));
        if l.covered < l.total {
            summary.push_str("; run `icloud photos previews` to cover the rest");
        }
    }
    let response = Response::new(data, summary)
        .human(human)
        .ids(rows.iter().map(|r| r.id.clone()).collect());
    with_stale_warning(&cat, icloud_app::page::next_meta(response, page.next.as_deref()))
}

/// The items `search --like` gives unless `--limit` says.
const LIKE_LIMIT: usize = 20;

/// How long Recall has for one `search --like`, and for each request of it:
/// a preview it has not seen yet is looked at then, which takes it a moment.
const LIKE_PATIENCE: Duration = Duration::from_secs(1800);
const LIKE_EACH: Duration = Duration::from_secs(150);

/// What `search --like` came to, for the rows and the summary.
struct Likeness {
    words: String,
    /// How like the words Recall finds each item kept.
    scores: HashMap<String, f64>,
    /// The items whose preview is in the cache, which is all Recall can look at.
    covered: usize,
    /// The items the rest of the search left.
    total: usize,
}

/// The `limit` of `rows` whose cached preview Recall finds most like
/// `words`, the best first. An item with no preview in the cache is not
/// among them. Recall is asked and nothing else: it is neither started nor
/// set up from here.
fn alike(ctx: &Ctx, rows: Vec<Row>, words: &str, limit: usize) -> Res<(Vec<Row>, Likeness)> {
    let total = rows.len();
    let records: Vec<Value> = rows
        .iter()
        .filter_map(|r| {
            let preview = existing(&r.thumb_path).filter(|p| p.is_absolute() && p.is_file())?;
            Some(recall::record(&r.id, &r.filename, preview))
        })
        .collect();
    let covered = records.len();
    let text = ctx.text();
    let unavailable = |message: String, hint: &str| CliError::new("recall_unavailable", EXIT_ERROR, message).hint(hint);
    let socket = recall::socket();
    let scored = if records.is_empty() && !recall::running(&socket) {
        // Nothing to ask about yet: it is still said that Recall is not there to ask.
        Err(recall::Failure::NotRunning)
    } else {
        recall::scores(
            &socket,
            recall::COLLECTION,
            words,
            &records,
            LIKE_PATIENCE,
            Some(LIKE_EACH),
            |asked| {
                if text && covered > recall::BATCH && asked < covered {
                    warn(&format!("Recall has looked at {asked} of {covered} previews"));
                }
            },
        )
    }
    .map_err(|failure| match failure {
        recall::Failure::NotRunning if on_path("recall") => unavailable(
            "Recall, which looks at the pictures for --like, is installed but its service is not running".into(),
            "start it: systemctl --user start recall-for-omarchy.service (see `recall doctor`), then search again",
        ),
        recall::Failure::NotRunning => unavailable(
            "--like needs Recall, which looks at the pictures, and Recall is not installed".into(),
            "install Recall (recall-for-omarchy) and let it set itself up, then search again; without it, search \
             by date, place, album or words",
        ),
        recall::Failure::Failed(why) => unavailable(
            format!("Recall did not rank the previews: {why}"),
            "see `recall status` and `recall doctor`; a first search looks at every preview, and one that ran \
             out of time goes on from there when run again",
        ),
    })?;
    let mut by_id: HashMap<String, Row> = rows.into_iter().map(|r| (r.id.clone(), r)).collect();
    let mut kept = Vec::new();
    let mut scores = HashMap::new();
    for (id, score) in scored.into_iter().take(limit) {
        if let Some(row) = by_id.remove(&id) {
            scores.insert(id, score);
            kept.push(row);
        }
    }
    Ok((
        kept,
        Likeness {
            words: words.to_owned(),
            scores,
            covered,
            total,
        },
    ))
}

/// Whether a program of this name is on `PATH`.
fn on_path(program: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join(program).is_file()))
}

/// `previews`: see [`Command::Previews`].
fn previews(ctx: &Ctx, limit: Option<usize>) -> Res<Response> {
    let cat = ctx.catalog()?;
    let total = cat.count()?.max(0) as usize;
    let lacking = cat.search(&Find::default(), |r| existing(&r.thumb_path).is_none(), usize::MAX)?;
    let missing = lacking.len();
    let ids: Vec<String> = lacking
        .into_iter()
        .take(limit.unwrap_or(usize::MAX))
        .map(|r| r.id)
        .collect();
    let report = |fetched: usize, failed: usize| {
        let remaining = missing - fetched;
        let covered = total.saturating_sub(remaining);
        let items = plural(total, "item", "items");
        let summary = match (fetched, failed) {
            (0, 0) if missing == 0 => format!("Each of the {items} has its preview"),
            (n, 0) => format!(
                "Fetched {}; {covered} of {items} have one",
                plural(n, "preview", "previews")
            ),
            (n, f) => format!(
                "Fetched {}, {f} failed; {covered} of {items} have one",
                plural(n, "preview", "previews")
            ),
        };
        Response::new(
            json!({
                "fetched": fetched, "failed": failed, "missing": missing, "remaining": remaining,
                "covered": covered, "total": total,
            }),
            summary,
        )
        .count(fetched)
        .exit(if failed > 0 { EXIT_ERROR } else { 0 })
    };
    if ids.is_empty() {
        return Ok(report(0, 0));
    }
    let t = ctx.transport()?;
    // The app's download pool: a few threads, each with its own catalog connection.
    let (tx, rx) = std::sync::mpsc::channel::<thumbs::Event>();
    let pool = Downloader::start(
        t,
        ctx.targets(None),
        thumbs::DOWNLOAD_WORKERS.min(ids.len()),
        Box::new(move |e| {
            let _ = tx.send(e);
        }),
    );
    for id in &ids {
        pool.enqueue(id, Job::Thumb, Priority::Background);
    }
    let (mut fetched, mut failed) = (0, 0);
    while fetched + failed < ids.len() {
        let e = rx.recv().map_err(|_| other("the download threads stopped"))?;
        match e.result {
            // A lapsed sign-in fails every other item too: stop.
            Err(err) if err.is_sign_in() => {
                pool.clear_background();
                if ctx.text() && fetched > 0 {
                    warn(&format!(
                        "fetched {} before the sign-in lapsed",
                        plural(fetched, "preview", "previews")
                    ));
                }
                return Err(err.into());
            }
            Err(err) => {
                failed += 1;
                if ctx.text() {
                    warn(&format!("error: {}: {err}", e.id));
                }
            }
            Ok(_) => fetched += 1,
        }
        let done = fetched + failed;
        if ctx.text() && (done % 25 == 0 || done == ids.len()) {
            warn(&format!("{done} of {}", plural(ids.len(), "preview", "previews")));
        }
    }
    Ok(report(fetched, failed))
}

/// What `--near` was given: a point, or a place's name for Lastbook to find.
#[derive(Debug, Clone, PartialEq)]
enum Near {
    Point(f64, f64),
    Place(String),
}

/// Where `search --near` looks: within `radius` kilometres of `point`. For a
/// place asked for by name, `said` is which place that came to, for the
/// summary: `near Ubud, Bali, Indonesia (10 km)`, and the others of that name.
struct Around {
    point: (f64, f64),
    radius: f64,
    said: Option<String>,
}

/// A distance as the summary says it: `10 km`, `0.5 km`.
fn km(radius: f64) -> String {
    if radius.fract() == 0.0 && radius < 1e9 {
        format!("{radius:.0} km")
    } else {
        format!("{radius} km")
    }
}

/// The point `--near` means: the one given, or where Lastbook says the place of that name is.
fn around(near: Near, radius: f64) -> std::result::Result<Around, CliError> {
    const HINT: &str = "give the place as LAT,LON in degrees: --near 38.72,-9.14";
    let name = match near {
        Near::Point(lat, lon) => {
            return Ok(Around {
                point: (lat, lon),
                radius,
                said: None,
            });
        }
        Near::Place(name) => name,
    };
    let found = place::named(&name).map_err(|failure| match failure {
        place::Failure::Missing => CliError::new(
            "place_names_unavailable",
            EXIT_ERROR,
            format!(
                "{name:?} is a place's name, and Lastbook, which supplies the places' names, is not installed \
                 (iCloud says where a photo was taken as coordinates alone)"
            ),
        )
        .hint(HINT),
        place::Failure::Unknown => not_found(format!("Lastbook knows no place named {name:?}"))
            .hint("give another name for it, or LAT,LON in degrees: --near 38.72,-9.14"),
        place::Failure::Failed(why) => CliError::new(
            "place_names_unavailable",
            EXIT_ERROR,
            format!("Lastbook could not say where {name:?} is: {why}"),
        )
        .hint(HINT),
    })?;
    let mut said = format!("near {} ({})", found.place.full(), km(radius));
    if !found.place.exact {
        said.push_str(&format!("; no place is named exactly {name:?}"));
    }
    if !found.others.is_empty() {
        let others: Vec<String> = found.others.iter().take(4).map(place::Place::full).collect();
        let more = found.others.len() - others.len();
        said.push_str(&format!(
            "; also {}{}: name one with its region, as --near {:?}",
            others.join("; "),
            if more > 0 {
                format!(" and {more} more")
            } else {
                String::new()
            },
            others[0],
        ));
    }
    Ok(Around {
        point: (found.place.lat, found.place.lon),
        radius,
        said: Some(said),
    })
}

/// The ids in the order given, each once: an id named twice is acted on once.
fn distinct(ids: &[String]) -> Vec<&str> {
    let mut seen = HashSet::new();
    ids.iter().map(String::as_str).filter(|id| seen.insert(*id)).collect()
}

fn row_or_fail(cat: &Catalog, id: &str) -> Res<Row> {
    cat.asset(id)?.ok_or_else(|| {
        not_found(format!("no item {id} in the catalog"))
            .hint("run `icloud photos sync`, then `icloud photos list`")
            .into()
    })
}

fn info(ctx: &Ctx, id: &str) -> Res<Response> {
    let cat = ctx.catalog()?;
    let r = row_or_fail(&cat, id)?;
    let albums = cat.albums_of(id)?;
    let mut v = row_json(&r);
    v["master_id"] = json!(r.master_id);
    v["deleted"] = json!(r.deleted);
    v["change_tag"] = json!(r.change_tag);
    v["original_type"] = json!(r.orig_type);
    v["live_type"] = json!(r.live_type);
    v["medium_path"] = json!(existing(&r.medium_path));
    v["albums"] = albums
        .iter()
        .map(|(id, name)| json!({ "id": id, "name": name }))
        .collect();
    let path = |p: &Option<PathBuf>| existing(p).map_or_else(|| "-".to_owned(), |p| p.display().to_string());
    let human = [
        format!("ID:        {}", r.id),
        format!("File:      {}", r.filename),
        format!("Taken:     {}", rfc3339(r.created)),
        format!("Kind:      {}", kind_of(&r)),
        format!("Size:      {} bytes, {}x{}", r.size, r.w, r.h),
        format!(
            "Length:    {}",
            match seconds(&r) {
                Some(s) => format!("{s:.1} seconds"),
                None => "-".to_owned(),
            }
        ),
        format!("Favourite: {}", if r.details.favorite { "yes" } else { "no" }),
        format!(
            "Place:     {}",
            r.details
                .place
                .map_or_else(|| "-".to_owned(), |(lat, lon)| format!("{lat:.5},{lon:.5}"))
        ),
        format!("Title:     {}", r.details.title.as_deref().unwrap_or("-")),
        format!("Caption:   {}", r.details.caption.as_deref().unwrap_or("-")),
        format!(
            "Keywords:  {}",
            if r.details.keywords.is_empty() {
                "-".to_owned()
            } else {
                r.details.keywords.join(", ")
            }
        ),
        format!(
            "Albums:    {}",
            if albums.is_empty() {
                "-".into()
            } else {
                albums.iter().map(|a| a.1.as_str()).collect::<Vec<_>>().join(", ")
            }
        ),
        format!("Original:  {}", path(&r.local_path)),
        format!("Live:      {}", path(&r.live_path)),
        format!("Thumbnail: {}", path(&r.thumb_path)),
        format!("Preview:   {}", path(&r.medium_path)),
        format!(
            "Deleted:   {}",
            if r.deleted {
                "yes (in Recently Deleted or gone)"
            } else {
                "no"
            }
        ),
    ]
    .join("\n");
    sources::say(NAME, How::Read, [source(&r, None)]);
    Ok(
        Response::new(v, format!("{} ({}, {})", r.filename, kind_of(&r), rfc3339(r.created)))
            .human(human)
            .ids(vec![r.id]),
    )
}

// ---- downloads ----------------------------------------------------------

fn copy_to(src: &Path, dest: &Path) -> std::io::Result<PathBuf> {
    if let Some(dir) = dest.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::copy(src, dest)?;
    Ok(dest.to_path_buf())
}

fn thumb(ctx: &Ctx, id: &str, out: Option<&Path>) -> Res<Response> {
    let cat = ctx.catalog()?;
    row_or_fail(&cat, id)?;
    let t = ctx.transport()?;
    let cached = thumbs::fetch(&*t, &cat, &ctx.targets(None), id, Job::Thumb)?;
    let path = match out {
        Some(p) => copy_to(&cached, p)?,
        None => cached.clone(),
    };
    let text = path.display().to_string();
    say_read(&cat, id);
    Ok(Response::new(json!({ "id": id, "path": path, "cache_path": cached }), text).ids(vec![id.to_owned()]))
}

/// `open` with no id: the window takes this process's place (with no
/// arguments, as the desktop entry's `icloud photos open` starts it), or this
/// says why it could not.
fn open_window(medium: bool) -> Res<Response> {
    if medium {
        return Err(usage("--medium opens an item: give its id").into());
    }
    Err(icloud_app::cli::open_app("icloud-photos").into())
}

/// The viewer's Open: the original (downloaded first when it is not yet),
/// or with `medium` iCloud's preview, handed to the desktop's default app
/// (`xdg-open`).
fn open(ctx: &Ctx, id: &str, medium: bool) -> Res<Response> {
    let cat = ctx.catalog()?;
    let row = row_or_fail(&cat, id)?;
    let path = match existing(&row.local_path) {
        Some(p) if !medium => p.clone(),
        _ => {
            let t = ctx.transport()?;
            let job = if medium { Job::Medium } else { Job::Original };
            thumbs::fetch(&*t, &cat, &ctx.targets(None), id, job)?
        }
    };
    icloud_app::cli::xdg_open(&path)?;
    let text = path.display().to_string();
    Ok(Response::new(json!({ "id": id, "path": path, "opened": true }), text).ids(vec![id.to_owned()]))
}

/// The file the viewer shows for a photo, fetching iCloud's preview when
/// nothing local will do. Videos are refused: their still is only a poster.
fn still_of(ctx: &Ctx, id: &str) -> Res<PathBuf> {
    let cat = ctx.catalog()?;
    let row = row_or_fail(&cat, id)?;
    if row.kind == Kind::Video {
        return Err(usage(format!("{id} is a video; only photos can be used as an image")).into());
    }
    match still::display_file(&row) {
        Some(p) => Ok(p),
        None => Ok(thumbs::fetch(
            &*ctx.transport()?,
            &cat,
            &ctx.targets(None),
            id,
            Job::Medium,
        )?),
    }
}

fn copy(ctx: &Ctx, id: &str) -> Res<Response> {
    let path = still_of(ctx, id)?;
    let mime = still::copy_to_clipboard(&path).map_err(other)?;
    Ok(Response::new(json!({ "id": id, "path": path, "type": mime }), "Copied").ids(vec![id.to_owned()]))
}

fn wallpaper(ctx: &Ctx, id: &str) -> Res<Response> {
    if !still::has_wallpaper_command() {
        return Err(CliError::new(
            "error",
            EXIT_ERROR,
            format!("{} is not on PATH", still::WALLPAPER_COMMAND),
        )
        .hint("setting the wallpaper needs Omarchy")
        .into());
    }
    let path = still_of(ctx, id)?;
    let set = still::set_wallpaper(&path, &ctx.dirs).map_err(other)?;
    let text = set.display().to_string();
    Ok(Response::new(json!({ "id": id, "path": set }), text).ids(vec![id.to_owned()]))
}

fn download(ctx: &Ctx, ids: Vec<String>, all: bool, medium: bool, out: Option<&Path>) -> Res<Response> {
    let cat = ctx.catalog()?;
    let ids = if all { cat.missing_originals()? } else { ids };
    for id in &ids {
        row_or_fail(&cat, id)?;
    }
    let unique = distinct(&ids);
    if unique.is_empty() {
        return Ok(Response::new(json!([]), "Nothing to download").ids(Vec::new()));
    }
    let t = ctx.transport()?;
    let job = if medium { Job::Medium } else { Job::Original };

    // The app's download pool: a few threads, each with its own catalog connection.
    let (tx, rx) = std::sync::mpsc::channel::<thumbs::Event>();
    let pool = Downloader::start(
        t,
        ctx.targets(if medium { None } else { out }),
        thumbs::DOWNLOAD_WORKERS.min(unique.len()),
        Box::new(move |e| {
            let _ = tx.send(e);
        }),
    );
    for id in &unique {
        pool.enqueue(id, job, Priority::Background);
    }

    let mut done: HashMap<String, LibResult<Value>> = HashMap::new();
    let mut failed = 0;
    while done.len() < unique.len() {
        let e = rx.recv().map_err(|_| other("the download threads stopped"))?;
        let id = e.id;
        let result: LibResult<Value> = match e.result {
            // A lapsed sign-in fails every other item too: stop.
            Err(err) if err.is_sign_in() => {
                pool.clear_background();
                return Err(err.into());
            }
            Err(err) => Err(err),
            Ok(f) if medium => (|| {
                let path = match out {
                    // A PNG original that stands in for a missing preview stays .png.
                    Some(dir) => {
                        let ext = f.path.extension().and_then(|e| e.to_str()).unwrap_or("jpg");
                        copy_to(&f.path, &dir.join(format!("{}.{ext}", sanitize(&id))))?
                    }
                    None => f.path,
                };
                Ok(json!({ "id": id, "path": path }))
            })(),
            Ok(f) => Ok(json!({
                "id": id,
                "path": f.path,
                "live_path": f.live,
                "live_error": f.live_error.map(|e| e.to_string()),
            })),
        };
        // Text mode: lines as each finishes; the data keeps the order asked for.
        match &result {
            Ok(v) => {
                // The items asked for by id were fetched to be looked at; `--all` fills the library.
                if !all {
                    say_read(&cat, &id);
                }
                if !v["live_error"].is_null() {
                    failed += 1;
                }
                if ctx.text() {
                    say(v["path"].as_str().unwrap_or_default());
                    if let Some(p) = v["live_path"].as_str() {
                        say(p);
                    }
                    if let Some(err) = v["live_error"].as_str() {
                        warn(&format!("error: {id}: Live Photo video: {err}"));
                    }
                }
            }
            Err(err) => {
                failed += 1;
                if ctx.text() {
                    warn(&format!("error: {id}: {err}"));
                }
            }
        }
        done.insert(id, result);
    }
    let code = if failed > 0 { EXIT_ERROR } else { 0 };
    if ctx.text() {
        // Every line is already out.
        return Ok(Response::silent().exit(code));
    }
    let results: Vec<Value> = ids
        .iter()
        .map(|id| match &done[id] {
            Ok(v) => v.clone(),
            Err(e) => json!({ "id": id, "error": e.to_string() }),
        })
        .collect();
    let ok: Vec<String> = unique
        .iter()
        .filter(|id| matches!(&done[**id], Ok(v) if v["live_error"].is_null()))
        .map(|id| id.to_string())
        .collect();
    let summary = match (unique.len(), failed) {
        (n, 0) => format!("Downloaded {}", plural(n, "item", "items")),
        (n, f) => format!("Downloaded {} of {}; {f} failed", n - f, plural(n, "item", "items")),
    };
    Ok(Response::new(results, summary).ids(ok).exit(code))
}

// ---- upload -------------------------------------------------------------

fn upload_cmd(ctx: &Ctx, files: &[PathBuf], album: Option<&str>, no_sync: bool) -> Res<Response> {
    let (paths, skipped): (Vec<PathBuf>, Vec<PathBuf>) = files
        .iter()
        .cloned()
        .partition(|p| p.is_file() && upload::is_supported(p));
    if let Some(a) = album {
        check_album(&ctx.catalog()?, a)?;
    }
    let mut results: Vec<Value> = skipped
        .iter()
        .map(|p| {
            let why = if p.is_file() {
                "not a photo or video iCloud Photos takes"
            } else {
                "no such file"
            };
            if ctx.text() {
                warn(&format!("error: skipping {}: {why}", p.display()));
            }
            json!({ "file": p, "error": why })
        })
        .collect();
    let mut failed = skipped.len();
    let mut uploaded = 0;
    let mut duplicates = 0;
    let mut sign_in_lapsed = false;
    let mut new_ids: Vec<String> = Vec::new();
    let mut album_error = None;
    let mut sync_report = None;
    let mut sync_error = None;
    let mut missing: Vec<String> = Vec::new();

    if !paths.is_empty() {
        let t = ctx.transport()?;
        let done: RefCell<Vec<(usize, LibResult<upload::Uploaded>)>> = RefCell::new(Vec::new());
        // Progress goes to stderr in every mode: it is not the result.
        let summary = upload::upload_batch(&*t, &paths, Duration::from_secs(60), &|| false, &|event| match event {
            BatchEvent::Step {
                index,
                total,
                name,
                step,
            } => {
                let text = match step {
                    Step::Reserving => format!("preparing {name}"),
                    Step::Sending { bytes } => format!("sending {name} ({bytes} bytes)"),
                    Step::Registering => format!("adding {name} to the library"),
                    Step::Ingesting { progress } => format!("iCloud is processing the upload ({progress}%)"),
                };
                warn(&format!("[{}/{total}] {text}", (index + 1).min(total)));
            }
            BatchEvent::FileDone { index, result, .. } => done.borrow_mut().push((index, result)),
        })?;
        failed += summary.failed;
        uploaded = summary.uploaded;
        duplicates = summary.duplicates;

        let done = done.into_inner();
        // A lapsed sign-in ends the batch: the files after it were not sent.
        let unsent = paths.get(done.len()..).unwrap_or_default();
        for (index, result) in done {
            match result {
                Ok(u) => {
                    new_ids.push(u.asset_id.clone());
                    results.push(json!({ "file": paths[index], "asset_id": u.asset_id, "master_id": u.master_id, "duplicate": u.duplicate }));
                }
                Err(e) => {
                    sign_in_lapsed |= e.is_sign_in();
                    if ctx.text() {
                        warn(&format!("error: {}: {e}", paths[index].display()));
                    }
                    results.push(json!({ "file": paths[index], "error": e.to_string() }));
                }
            }
        }
        if sign_in_lapsed && new_ids.is_empty() {
            return Err(Fail::Err(Error::sign_in()));
        }
        for file in unsent {
            results.push(json!({ "file": file, "error": "not sent: the sign-in lapsed" }));
        }

        if let (Some(album), false) = (album, new_ids.is_empty()) {
            let ids: Vec<&str> = new_ids.iter().map(String::as_str).collect();
            if let Err(e) = CloudKit::connect(&*t).and_then(|ck| ck.add_to_album(album, &ids)) {
                if ctx.text() {
                    warn(&format!("error: adding to album {album}: {e}"));
                }
                album_error = Some(e.to_string());
                failed += 1;
            }
        }

        // CloudKit can take ~15-20 s to make new assets queryable: sync until
        // they are in the catalog, for up to a minute.
        if !no_sync && !new_ids.is_empty() && !sign_in_lapsed {
            missing = new_ids.clone();
            for attempt in 0..4 {
                if attempt > 0 {
                    eprintln!("waiting for iCloud to index {} new item(s)…", missing.len());
                    std::thread::sleep(Duration::from_secs(15));
                }
                let synced = run_sync(ctx, &*t, false).and_then(|report| Ok((report, ctx.catalog()?)));
                let (report, cat) = match synced {
                    Ok(done) => done,
                    // The files are in iCloud all the same: a failed sync
                    // must not lose their report.
                    Err(fail) => {
                        sign_in_lapsed |= matches!(&fail, Fail::Err(e) if e.is_sign_in());
                        let e = classify(fail);
                        if ctx.text() {
                            warn(&format!("error: syncing: {}", e.message));
                        }
                        sync_error = Some(e.message);
                        failed += 1;
                        break;
                    }
                };
                sync_report = Some(report);
                missing.retain(|id| !cat.asset(id).ok().flatten().is_some_and(|r| !r.deleted));
                if missing.is_empty() {
                    break;
                }
            }
            if !missing.is_empty() && ctx.text() {
                warn(&format!(
                    "warning: not in the catalog yet (a later sync will bring them): {}",
                    missing.join(", ")
                ));
            }
        }
    }

    let v = json!({
        "files": results,
        "uploaded": uploaded,
        "duplicates": duplicates,
        "failed": failed,
        "album": album,
        "album_error": album_error,
        "sync": sync_report.as_ref().map(report_json),
        "sync_error": sync_error,
        "not_in_catalog": missing,
    });
    let mut lines: Vec<String> = results
        .iter()
        .filter_map(|r| {
            let id = r["asset_id"].as_str()?;
            Some(if r["duplicate"] == true {
                format!("{id}\t(already in iCloud)")
            } else {
                id.to_owned()
            })
        })
        .collect();
    if let Some(r) = &sync_report {
        lines.push(report_text(r));
    }
    let mut summary = format!("Uploaded {}", plural(uploaded, "file", "files"));
    if duplicates > 0 {
        summary.push_str(&format!(", {duplicates} already in iCloud"));
    }
    if failed > 0 {
        summary.push_str(&format!(", {failed} failed"));
    }
    // A sign-in that lapsed part-way is a failure like a failed file: the
    // data's items say which, and their errors say why.
    let code = if sign_in_lapsed || failed > 0 { EXIT_ERROR } else { 0 };
    // With nothing uploaded the text is the summary (the failures are on stderr).
    Ok(Response::new(v, summary)
        .human(lines.join("\n"))
        .ids(new_ids)
        .exit(code))
}

// ---- delete, prune ------------------------------------------------------

fn delete(ctx: &Ctx, ids: &[String], yes: bool) -> Res<Response> {
    let mut cat = ctx.catalog()?;
    let mut rows = Vec::new();
    for id in distinct(ids) {
        rows.push(row_or_fail(&cat, id)?);
    }
    if !yes {
        // Ask only when someone can answer: text mode, stdin and stdout a terminal.
        if !output::interactive(ctx.mode) {
            return Err(usage("delete asks before it acts, and nobody can be asked here")
                .hint("pass --yes to delete without asking")
                .into());
        }
        for r in &rows {
            warn(&format!("  {}\t{}", r.id, r.filename));
        }
        if !cli::confirm(&format!(
            "Move {} item(s) to Recently Deleted in iCloud, on all your devices? \
             They can be recovered there for about 30 days.",
            rows.len()
        )) {
            return Err(cancelled("nothing deleted").into());
        }
    }
    let t = ctx.transport()?;
    let ck = CloudKit::connect(&*t)?;
    // Up to 200 deletions per request, each answered on its own. One the
    // catalog has as deleted already (a delete run before, here or on
    // another device) is not sent again: iCloud is asked whether it is.
    let first: Vec<(&str, Option<&str>)> = rows
        .iter()
        .filter(|r| !r.deleted)
        .map(|r| (r.id.as_str(), r.change_tag.as_deref()))
        .collect();
    let mut sent = ck.delete_assets(&first).into_iter();
    crash::point("delete.sent");
    let mut outcome: Vec<LibResult<Done>> = rows
        .iter()
        .map(|r| match r.deleted {
            true => already_deleted(&ck, &r.id),
            false => sent
                .next()
                .unwrap_or_else(|| Err(Error::Other("records/modify gave no answer".into())))
                .map(Done::Changed),
        })
        .collect();
    let code_of = |r: &LibResult<Done>| match r {
        Err(Error::CloudKit { code, .. }) => Some(code.clone()),
        _ => None,
    };
    // Changed on another device since the last sync (as the app does: sync,
    // then try again with the fresh change tag). ATOMIC_ERROR: failed only
    // because another record did; send it again as it was.
    let conflicts = outcome.iter().any(|r| code_of(r).as_deref() == Some("CONFLICT"));
    let mut retry: Vec<(usize, String, Option<String>)> = Vec::new();
    // A failed re-sync must not lose the deletions that already went
    // through: report the conflicting items as failed instead.
    let resynced = match conflicts.then(|| sync::sync(&ck, &mut cat, false, &|_| {})) {
        Some(Err(e)) => Err(e),
        _ => Ok(()),
    };
    for (i, r) in outcome.iter_mut().enumerate() {
        match code_of(r).as_deref() {
            Some("CONFLICT") => {
                if let Err(e) = &resynced {
                    *r = Err(resync_failed(e));
                    continue;
                }
                let fresh = row_or_fail(&cat, &rows[i].id)?;
                if fresh.deleted {
                    *r = already_deleted(&ck, &fresh.id);
                } else {
                    retry.push((i, fresh.id, fresh.change_tag));
                }
            }
            Some("ATOMIC_ERROR") => retry.push((i, rows[i].id.clone(), rows[i].change_tag.clone())),
            _ => {}
        }
    }
    if !retry.is_empty() {
        let again: Vec<(&str, Option<&str>)> = retry.iter().map(|(_, id, tag)| (id.as_str(), tag.as_deref())).collect();
        for ((i, ..), r) in retry.iter().zip(ck.delete_assets(&again)) {
            outcome[*i] = r.map(Done::Changed);
        }
        crash::point("delete.retried");
    }
    cat.transaction(|cat| {
        for (row, r) in rows.iter().zip(&outcome) {
            if let Ok(done) = r {
                cat.mark_deleted(&row.id, done.change_tag())?;
            }
        }
        Ok(())
    })?;
    let mut report = Changed::new(ctx, "deleted", "moved to Recently Deleted", "already deleted");
    for (row, result) in rows.iter().zip(outcome) {
        report.item(&row.id, result);
    }
    report.finish(|items| format!("Moved {items} to Recently Deleted"))
}

/// What `delete` or `restore` did to one item: changed it in iCloud, or
/// found it so already (a run killed after iCloud answered, run again).
enum Done {
    Changed(Modified),
    Already,
}

impl Done {
    fn change_tag(&self) -> Option<&str> {
        match self {
            Done::Changed(m) => m.change_tag.as_deref(),
            Done::Already => None,
        }
    }
}

/// An item the catalog has as deleted: done already when iCloud has it
/// deleted too; hidden, or back in the library on another device, it fails.
/// When iCloud gives no clear answer (the lookup is unverified for asset
/// records) the item fails as it did before the lookup was asked.
fn already_deleted(ck: &CloudKit, id: &str) -> LibResult<Done> {
    match ck.is_deleted(id) {
        Ok(true) => Ok(Done::Already),
        Ok(false) => Err(Error::Other(format!(
            "{id} is not in the library here, but not deleted in iCloud (hidden, or changed on another device); \
             run `icloud photos sync` and try again"
        ))),
        Err(e) if e.is_sign_in() => Err(e),
        Err(e) => Err(Error::Other(format!(
            "{id} is already deleted (iCloud could not confirm it: {e})"
        ))),
    }
}

/// A conflict's re-sync failed: the item fails (a lapsed sign-in as itself).
fn resync_failed(e: &Error) -> Error {
    if e.is_sign_in() {
        Error::sign_in()
    } else {
        Error::Other(format!("changed on another device; re-sync failed: {e}"))
    }
}

/// What `delete` and `restore` report: a line per item in text mode, else
/// `[{id, <key>: bool, already: bool, error?}]` (`already`: it was so
/// before this run) and the ids that went through; exit 1 if
/// any item failed. A sign-in that lapsed before anything was done is the
/// sign-in error; one that lapsed part-way keeps the report and exits 1.
struct Changed<'a> {
    ctx: &'a Ctx,
    key: &'static str,
    done: &'static str,
    already: &'static str,
    results: Vec<Value>,
    ok: Vec<String>,
    found_done: usize,
    failed: usize,
    signed_out: bool,
}

impl<'a> Changed<'a> {
    fn new(ctx: &'a Ctx, key: &'static str, done: &'static str, already: &'static str) -> Self {
        Changed {
            ctx,
            key,
            done,
            already,
            results: Vec::new(),
            ok: Vec::new(),
            found_done: 0,
            failed: 0,
            signed_out: false,
        }
    }

    fn item(&mut self, id: &str, result: LibResult<Done>) {
        let already = matches!(result, Ok(Done::Already));
        let mut entry = json!({ "id": id, self.key: result.is_ok(), "already": already });
        match result {
            Ok(_) => {
                if self.ctx.text() {
                    say(&format!("{id}\t{}", if already { self.already } else { self.done }));
                }
                self.found_done += already as usize;
                self.ok.push(id.to_owned());
            }
            Err(e) => {
                self.failed += 1;
                // Said once, with its hint, when the report ends.
                if e.is_sign_in() {
                    self.signed_out = true;
                } else if self.ctx.text() {
                    warn(&format!("error: {id}: {e}"));
                }
                entry["error"] = json!(e.to_string());
            }
        }
        self.results.push(entry);
    }

    fn finish(self, summary: impl Fn(String) -> String) -> Res<Response> {
        if self.signed_out && self.ok.is_empty() {
            return Err(Error::sign_in().into());
        }
        let code = if self.signed_out || self.failed > 0 {
            EXIT_ERROR
        } else {
            0
        };
        if self.ctx.text() {
            // Every line is already out.
            if self.signed_out {
                classify(Error::sign_in().into()).report(self.ctx.mode);
            }
            return Ok(Response::silent().exit(code));
        }
        let mut summary = summary(plural(self.ok.len(), "item", "items"));
        if self.found_done > 0 {
            summary.push_str(&format!(" ({} already)", self.found_done));
        }
        if self.failed > 0 {
            summary.push_str(&format!("; {} failed", self.failed));
        }
        Ok(Response::new(self.results, summary).ids(self.ok).exit(code))
    }
}

fn restore(ctx: &Ctx, ids: &[String]) -> Res<Response> {
    let mut cat = ctx.catalog()?;
    let mut rows = Vec::new();
    for id in distinct(ids) {
        let r = row_or_fail(&cat, id)?;
        // Restored here before (a run killed part-way, run again) is done.
        if !r.deleted && !cat.was_restored(id)? {
            return Err(other(format!("{id} is not deleted")));
        }
        rows.push(r);
    }
    let t = ctx.transport()?;
    let ck = CloudKit::connect(&*t)?;
    let mut report = Changed::new(ctx, "restored", "restored", "already restored");
    for row in &rows {
        if !row.deleted {
            report.item(&row.id, Ok(Done::Already));
            continue;
        }
        // After a lapsed sign-in nothing more is sent.
        if report.signed_out {
            report.item(&row.id, Err(Error::sign_in()));
            continue;
        }
        let mut result = ck.restore_asset(&row.id, row.change_tag.as_deref()).map(Done::Changed);
        crash::point("restore.sent");
        // Changed on another device since the last sync: sync, then try
        // again with the fresh change tag, as delete does.
        // A failed re-sync fails only this item; the others are still tried.
        if matches!(&result, Err(Error::CloudKit { code, .. }) if code == "CONFLICT") {
            result = match sync::sync(&ck, &mut cat, false, &|_| {}) {
                Err(e) => Err(resync_failed(&e)),
                Ok(_) => {
                    let fresh = row_or_fail(&cat, &row.id)?;
                    if fresh.deleted {
                        let again = ck.restore_asset(&fresh.id, fresh.change_tag.as_deref());
                        crash::point("restore.retried");
                        again.map(Done::Changed)
                    } else {
                        Ok(Done::Already)
                    }
                }
            };
        }
        if let Ok(done) = &result {
            cat.mark_restored(&row.id, done.change_tag())?;
        }
        report.item(&row.id, result);
    }
    report.finish(|items| format!("Restored {items}"))
}

fn prune(ctx: &Ctx) -> Res<Response> {
    let cat = ctx.catalog()?;
    let removed = thumbs::prune_cache(&cat, &ctx.dirs, thumbs::MEDIUM_CACHE_CAP)?;
    Ok(Response::new(
        json!({ "removed": removed }),
        format!("Removed {removed} cached file(s)"),
    )
    .count(removed))
}

// ---- dates --------------------------------------------------------------

/// `YYYY-MM-DD`, `YYYY-MM-DDTHH:MM[:SS][Z]` (UTC), or Unix seconds.
fn parse_date(s: &str) -> std::result::Result<i64, String> {
    let bad = || format!("{s:?} is not YYYY-MM-DD, YYYY-MM-DDTHH:MM:SS or Unix seconds");
    if let Ok(n) = s.parse::<i64>() {
        return Ok(n);
    }
    let (date, time) = s.split_once(['T', ' ']).unwrap_or((s, ""));
    let num = |p: &str| p.parse::<i64>().map_err(|_| bad());
    let parts: Vec<&str> = date.split('-').collect();
    let [y, m, d] = parts.as_slice() else { return Err(bad()) };
    let (y, m, d) = (num(y)?, num(m)?, num(d)?);
    let (Ok(yi), Ok(mi8), Ok(di8)) = (i16::try_from(y), i8::try_from(m), i8::try_from(d)) else {
        return Err(bad());
    };
    if jiff::civil::Date::new(yi, mi8, di8).is_err() {
        return Err(bad());
    }
    let mut secs = 0i64;
    let time = time.trim_end_matches('Z');
    if !time.is_empty() {
        let t: Vec<&str> = time.split(':').collect();
        if !(2..=3).contains(&t.len()) {
            return Err(bad());
        }
        let (h, mi, se) = (num(t[0])?, num(t[1])?, t.get(2).map_or(Ok(0), |x| num(x))?);
        if !(0..=23).contains(&h) || !(0..=59).contains(&mi) || !(0..=60).contains(&se) {
            return Err(bad());
        }
        secs = h * 3600 + mi * 60 + se;
    }
    days_from_civil(y, m as u32, d as u32)
        .checked_mul(86_400)
        .and_then(|ds| ds.checked_add(secs))
        .ok_or_else(bad)
}

/// `LAT,LON` in degrees, or a place's name. Two numbers with a comma between
/// are a point, which has to be one on the globe, and one number alone is
/// half of one; anything else is a name ("Ee", "E", "1600 Pennsylvania
/// Avenue"), which is one line and never an option of the program that
/// looks it up.
fn parse_near(s: &str) -> std::result::Result<Near, String> {
    let s = s.trim();
    let degrees = |part: &str| part.trim().parse::<f64>().ok().filter(|d| d.is_finite());
    let bad = || format!("{s:?} is not LAT,LON in degrees, as 38.72,-9.14");
    if let Some((lat, lon)) = s.split_once(',') {
        if let (Some(lat), Some(lon)) = (degrees(lat), degrees(lon)) {
            return if (-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon) {
                Ok(Near::Point(lat, lon))
            } else {
                Err(bad())
            };
        }
    } else if degrees(s).is_some() {
        return Err(bad());
    }
    if s.is_empty() || s.starts_with('-') || s.len() > place::NAME_MOST || s.chars().any(char::is_control) {
        return Err(format!(
            "{s:?} is neither LAT,LON in degrees, as 38.72,-9.14, nor a place's name, as \"Ubud, Bali\""
        ));
    }
    Ok(Near::Place(s.to_owned()))
}

/// The words of `--like`: some, on one line.
fn parse_like(s: &str) -> std::result::Result<String, String> {
    let words = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if words.is_empty() || words.chars().count() > 400 || words.chars().any(char::is_control) {
        return Err(format!(
            "{s:?} is not what a picture looks like in a few words, as \"red bicycle\""
        ));
    }
    Ok(words)
}

/// A distance in kilometres, above zero.
fn parse_radius(s: &str) -> std::result::Result<f64, String> {
    match s.trim().parse::<f64>() {
        Ok(km) if km.is_finite() && km > 0.0 => Ok(km),
        _ => Err(format!("{s:?} is not a distance in kilometres, as 10 or 0.5")),
    }
}

// ---- leaving iCloud -----------------------------------------------------

/// The record that Photos left iCloud, kept in the data directory
/// (`left-icloud.json`; with the default directories the one
/// `icloud_app::leave::left("icloud-photos")` reads, as the window does).
fn left_file(ctx: &Ctx) -> PathBuf {
    ctx.dirs.data.join("left-icloud.json")
}

fn left_here(ctx: &Ctx) -> Option<Left> {
    match icloud_app::store::read_json::<Left>(&left_file(ctx)) {
        Ok(l) => l,
        // unreadable: left all the same, so nothing reaches iCloud by mistake
        Err(_) => Some(Left {
            version: 1,
            at: 0,
            folder: ctx.settings.library_dir.clone(),
        }),
    }
}

/// `omacloud sync`, a failure only a warning: its daemon syncs soon anyway.
fn omacloud_sync(ctx: &Ctx, warnings: &mut Vec<String>) -> bool {
    match leave::omacloud_sync() {
        Ok(()) => true,
        Err(e) => {
            let w = format!(
                "omacloud sync: {} (Omacloud's next sync takes the folder in)",
                e.message
            );
            if ctx.text() {
                warn(&format!("warning: {w}"));
            }
            warnings.push(w);
            false
        }
    }
}

/// `bytes` as a person reads a download's size.
fn about(bytes: i64) -> String {
    let gb = bytes as f64 / 1e9;
    if gb >= 10.0 {
        format!("about {gb:.0} GB")
    } else if gb >= 0.1 {
        format!("about {gb:.1} GB")
    } else {
        format!("about {:.0} MB", (bytes as f64 / 1e6).ceil().max(1.0))
    }
}

fn leave_cmd(ctx: &Ctx, yes: bool) -> Res<Response> {
    let mut warnings = Vec::new();
    if let Some(left) = left_here(ctx) {
        // Again: Omacloud takes the folder in once more, in case it could
        // not the first time.
        let synced = omacloud_sync(ctx, &mut warnings);
        let v = json!({
            "folder": left.folder, "left_at": left.at, "downloaded": 0, "albums": 0,
            "omacloud_synced": synced, "already": true, "warnings": warnings,
        });
        let text = format!("Photos left iCloud already; Omacloud syncs {}", left.folder.display());
        return Ok(Response::new(v, text));
    }
    let dir = std::path::absolute(&ctx.settings.library_dir)?;
    leave::omacloud_ready(&dir)?;

    // The catalog up to date: every photo iCloud has now.
    let t = ctx.transport()?;
    run_sync(ctx, &*t, false)?;
    let cat = ctx.catalog()?;
    let missing = cat.missing_originals()?;
    let rows: HashMap<String, Row> = cat.assets(None)?.into_iter().map(|r| (r.id.clone(), r)).collect();
    let bytes: i64 = missing
        .iter()
        .filter_map(|id| rows.get(id))
        .map(|r| r.size.max(0) + r.live_size.max(0))
        .sum();
    let size = if bytes > 0 {
        format!(" ({})", about(bytes))
    } else {
        String::new()
    };
    let question = format!(
        "Leave iCloud for Photos? Every original not here yet, {}{size}, is downloaded into {dir}, and Omacloud then \
         uploads them to your own storage. Albums become lists of files in {dir}/Albums. Nothing here talks to iCloud \
         again; iCloud keeps its copy as it is, and an iPhone keeps sending new photos to iCloud, not to Omacloud.",
        plural(missing.len(), "item", "items"),
        dir = dir.display(),
    );
    leave::confirm(ctx.mode, yes, "Photos", &question)?;

    // Every original and Live Photo video into the folder.
    let downloaded = download_all(ctx, t, &missing)?;

    // Albums as lists of files, newest first, paths relative to the folder.
    let albums = write_albums(&ctx.catalog()?, &dir)?;

    let left = Left {
        version: 1,
        at: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs()),
        folder: dir.clone(),
    };
    icloud_app::store::write_json(&left_file(ctx), &left)?;
    let synced = omacloud_sync(ctx, &mut warnings);
    let v = json!({
        "folder": dir, "left_at": left.at, "downloaded": downloaded, "albums": albums,
        "omacloud_synced": synced, "already": false, "warnings": warnings,
    });
    let summary = format!(
        "Photos left iCloud: {} downloaded, {} written; Omacloud syncs {}",
        plural(downloaded, "item", "items"),
        plural(albums, "album", "albums"),
        dir.display()
    );
    Ok(Response::new(v, summary))
}

/// Downloads `ids` with the app's pool, progress on stderr at a terminal;
/// any failure is `download_incomplete`.
fn download_all(ctx: &Ctx, t: Arc<dyn Transport>, ids: &[String]) -> Res<usize> {
    if ids.is_empty() {
        return Ok(0);
    }
    let (tx, rx) = std::sync::mpsc::channel::<thumbs::Event>();
    let pool = Downloader::start(
        t,
        ctx.targets(None),
        thumbs::DOWNLOAD_WORKERS.min(ids.len()),
        Box::new(move |e| {
            let _ = tx.send(e);
        }),
    );
    for id in ids {
        pool.enqueue(id, Job::Original, Priority::Background);
    }
    let tty = ctx.text() && std::io::stderr().is_terminal();
    let (mut done, mut failed) = (HashSet::new(), Vec::new());
    while done.len() < ids.len() {
        let e = rx.recv().map_err(|_| other("the download threads stopped"))?;
        match e.result {
            Err(err) if err.is_sign_in() => {
                pool.clear_background();
                return Err(err.into());
            }
            Err(err) => failed.push(format!("{}: {err}", e.id)),
            Ok(f) => {
                if let Some(err) = f.live_error {
                    failed.push(format!("{}: Live Photo video: {err}", e.id));
                }
            }
        }
        done.insert(e.id);
        if tty {
            eprint!("\r\x1b[2Kdownloading: {}/{}", done.len(), ids.len());
        }
    }
    if tty {
        eprint!("\r\x1b[2K");
    }
    if let Some(first) = failed.first() {
        if ctx.text() {
            for f in &failed {
                warn(&format!("error: {f}"));
            }
        }
        return Err(CliError::new(
            "download_incomplete",
            EXIT_ERROR,
            format!(
                "{} of {} did not download, so Photos did not leave iCloud ({first})",
                failed.len(),
                ids.len()
            ),
        )
        .hint("run `icloud photos leave` again: it picks up where it stopped")
        .into());
    }
    Ok(ids.len())
}

/// A name made safe for a file: no `/`, no leading dot, not empty.
fn file_name(name: &str) -> String {
    let n: String = name
        .chars()
        .map(|c| if c == '/' || c.is_control() { '-' } else { c })
        .collect();
    let n = n.trim().trim_start_matches('.').trim();
    if n.is_empty() {
        "Album".to_string()
    } else {
        n.to_string()
    }
}

/// `<dir>/Albums/<name>.txt` for each album: one line per item, its path
/// relative to `dir` (its Live Photo video on the next line), newest first.
/// Written fresh every time. Returns how many.
fn write_albums(cat: &Catalog, dir: &Path) -> Res<usize> {
    let albums = cat.albums()?;
    if albums.is_empty() {
        return Ok(0);
    }
    let out = dir.join("Albums");
    std::fs::create_dir_all(&out)?;
    let rel = |p: &Path| p.strip_prefix(dir).unwrap_or(p).display().to_string();
    let mut taken: HashSet<String> = HashSet::new();
    for a in &albums {
        let base = file_name(&a.name);
        let mut name = base.clone();
        let mut n = 2;
        while !taken.insert(name.to_lowercase()) {
            name = format!("{base} ({n})");
            n += 1;
        }
        let mut text = String::new();
        for r in cat.assets(Some(&a.id))? {
            for p in [existing(&r.local_path), existing(&r.live_path)].into_iter().flatten() {
                text.push_str(&rel(p));
                text.push('\n');
            }
        }
        icloud_app::store::write_atomic(&out.join(format!("{name}.txt")), text.as_bytes())?;
    }
    Ok(albums.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn album_file_names_are_safe() {
        assert_eq!(file_name("Trips/2024"), "Trips-2024");
        assert_eq!(file_name(".hidden"), "hidden");
        assert_eq!(file_name("  "), "Album");
        assert_eq!(about(2_500_000_000), "about 2.5 GB");
        assert_eq!(about(12_000_000_000), "about 12 GB");
        assert_eq!(about(1_200_000), "about 2 MB");
    }

    #[test]
    fn dates_round_trip() {
        assert_eq!(parse_date("1970-01-01"), Ok(0));
        assert_eq!(parse_date("2024-02-29T12:30:05Z"), Ok(1_709_209_805));
        assert_eq!(rfc3339(1_709_209_805), "2024-02-29T12:30:05Z");
        assert_eq!(parse_date("1709209805"), Ok(1_709_209_805));
        assert_eq!(rfc3339(-1), "1969-12-31T23:59:59Z");
        assert!(parse_date("2024-13-01").is_err());
        assert!(parse_date("yesterday").is_err());
    }

    #[test]
    fn the_cli_definition_is_consistent() {
        use clap::Args as _;
        Cli::augment_args(clap::Command::new("photos")).debug_assert();
    }
}

#[cfg(test)]
mod exit_tests {
    use super::*;
    use icloud_session::Error as S;

    fn exit_and_code(e: impl Into<Error>) -> (u8, String, bool) {
        let e = classify(Fail::Err(e.into()));
        (e.exit, e.code, e.hint.is_some())
    }

    #[test]
    fn failures_follow_the_shared_code_mapping_and_all_exit_1() {
        let s = || "x".to_owned();
        let t = |exit, code: &str, hint| (exit, code.to_owned(), hint);
        assert_eq!(exit_and_code(S::Offline(s())), t(1, "offline", true));
        assert_eq!(exit_and_code(S::Network(s())), t(1, "network", true));
        assert_eq!(exit_and_code(S::BadResponse(s())), t(1, "bad_response", true));
        assert_eq!(exit_and_code(S::Service(s())), t(1, "session_service", true));
        assert_eq!(
            exit_and_code(S::KeyringUnavailable(s())),
            t(1, "keyring_unavailable", true)
        );
        assert_eq!(exit_and_code(Error::http(503, "x")), t(1, "http", true));
        assert_eq!(exit_and_code(Error::http(421, "x")), t(1, "session_rejected", true));
        assert_eq!(exit_and_code(Error::http(401, "x")), t(1, "session_rejected", true));
        assert_eq!(exit_and_code(Error::http(404, "x")), t(1, "http", false));
        assert_eq!(
            exit_and_code(Error::NotOffered("ckdatabasews".into())),
            t(1, "photos_unavailable", true)
        );
        let rejected = classify(Fail::Err(Error::http(421, "x")));
        assert_eq!(rejected.hint.as_deref(), Some(sign_in_hint().as_str()));
        assert!(rejected.message.contains("HTTP 421"), "{}", rejected.message);
        let sign_in = classify(Fail::Err(Error::sign_in()));
        assert_eq!((sign_in.code.as_str(), sign_in.exit), ("sign_in_required", 1));
        assert_eq!(sign_in.hint, Some(sign_in_hint()));
        assert_eq!(exit_and_code(Error::Other(s())), t(1, "error", false));
        // I/O reads the same whether it was Photos' own or the session's.
        assert_eq!(exit_and_code(std::io::Error::other("x")), t(1, "io", false));
        assert_eq!(exit_and_code(S::Io(std::io::Error::other("x"))), t(1, "io", false));
        let daemon = S::Daemon {
            name: "org.freedesktop.DBus.Error.Failed".into(),
            message: "x".into(),
        };
        assert_eq!(exit_and_code(daemon), t(1, "error", false));
        assert_eq!(
            exit_and_code(S::FindMyAuthRequired),
            t(1, "find_my_auth_required", true)
        );
        assert_eq!(
            exit_and_code(Error::CloudKit {
                code: "CONFLICT".into(),
                reason: s()
            }),
            t(1, "error", false)
        );
        for (e, code) in [
            (not_found(s()), "not_found"),
            (usage(s()), "usage"),
            (cancelled(s()), "cancelled"),
        ] {
            let e = classify(e.into());
            assert_eq!((e.code.as_str(), e.exit), (code, 1));
        }
    }
}
