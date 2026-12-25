//! `icloud notes <command>` (in `command.rs`'s grammar): every feature of the Notes window from a
//! terminal (or an agent), without a window: list, read, search, create,
//! edit, rename, move and delete notes and folders, resolve conflicts, and
//! sync. Commands go through [`Backend`] and `syncmodel`, the window's own
//! rules, and take the vault's lock before they change the vault or run
//! icloud-notes-sync, as the window and the background sync do.
//!
//! Output follows the contract every iCloud tool shares
//! (`icloud_session::output`): text on a terminal, the JSON envelope
//! `{"ok":true,"data","summary"}` when piped or with `--json`; `--quiet`
//! (data only), `--styled` (text), `--ids-only`, `--count`, combinable
//! (ids-only > count > quiet > json > styled). A failure is
//! `{"ok":false,"error":{"code","message","hint"?}}` on one line of stderr
//! in those machine modes, `error:`/`hint:` on stderr in text mode, so
//! stdout only ever holds a result. A result's JSON is laid out as the Qt
//! app's command line laid it out (`json.rs`), so a caller sees the bytes it
//! saw before.
//!
//! Exit codes are Omarchy's, as in every iCloud tool: 0 on success, 1 on any
//! failure; the error's `code` says which (`usage`, `not_found`,
//! `sign_in_required`, `not_cloned`, `offline`, …). `push --dry-run` and
//! `diff` report their changes and exit 0; a sync, pull, push or clone that
//! ran but failed prints its result (with `error` in it: the engine's own
//! code, message and hint when it gave one, sync_failed only when it did
//! not) and exits 1.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::io::{self, IsTerminal, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use icloud_app::page::Paging;
use icloud_app::sources::{self, How};
use icloud_session::cli::{EXIT_ERROR, EXIT_OK};
use icloud_session::output::{
    CliError, Flags, Mode, NETWORK_HINT, SESSION_SERVICE_HINT, SIGN_IN_HINT, interactive, sign_in_message,
    terminal_safe,
};
use serde_json::{Map, Value, json};

use crate::backend::{Backend, Refusal, Role};
use crate::commit::Uncommitted;
use crate::engine::{self, SyncEngine};
use crate::files::os_error_text;
use crate::files::utf8;
use crate::help::{self, Spec};
use crate::lock::{Taken, VaultLock};
use crate::notify;
use crate::sync::{Kind, NotSent};
use crate::syncmodel;
use crate::text::{UNFILED, eq_ignoring_case, join_path, split_path, to_int, utf16_len};
use crate::vault::Vault;
use crate::{files, json as layout};

/// The command's name, as the lines of what it showed say it (`icloud_app::sources`).
const NAME: &str = "notes";

/// How long a command waits for the vault's lock when a background sync or
/// another command holds it (the window holds it while open: no waiting
/// for that unless --wait says so).
const DEFAULT_WAIT: Duration = Duration::from_secs(30);
/// How often a command waiting for the lock looks again.
const LOCK_POLL: Duration = Duration::from_millis(200);
/// How many notes a `list` page holds, unless `--limit` says otherwise.
pub const LIST_PAGE: usize = 50;
/// How many hits a `search` page holds, unless `--limit` says otherwise.
pub const SEARCH_PAGE: usize = 25;
/// How many folders a `folder list` page holds.
pub const FOLDER_PAGE: usize = 100;

/// What text mode adds to a change made without `--push`.
const NOT_COMMITTED: &str = "\nNot committed: `icloud notes commit -m WHY` sends it to iCloud.";

/// How often the background step syncs when nothing changed here.
const BACKGROUND_EVERY_SECS: u32 = 900;

/// How a run of the command line ended.
#[derive(Debug, PartialEq, Eq)]
pub enum Ran {
    /// With this exit code.
    Exit(u8),
    /// Not here: the command (`export-pdf`) lays out a page, which only the
    /// app's binary can. Its arguments are fine.
    NeedsApp,
}

fn failure(code: &str, exit: u8, message: impl Into<String>) -> CliError {
    CliError::new(code, exit, message)
}

/// Every usage error points at the help.
fn usage_error(message: impl Into<String>) -> CliError {
    failure("usage", EXIT_ERROR, message).hint("run `icloud notes --help`")
}

fn error(message: impl Into<String>) -> CliError {
    failure("error", EXIT_ERROR, message)
}

// ---- arguments ---------------------------------------------------------------

/// The five global output flags, strongest first: they combine, and the
/// strongest wins (then text on a terminal, the envelope when piped).
const OUTPUT_FLAGS: [&str; 5] = ["--ids-only", "--count", "--quiet", "--json", "--styled"];
const VALUED: [&str; 12] = [
    "--message",
    "--page-token",
    "--folder",
    "--flag",
    "--limit",
    "--body",
    "--file",
    "--in",
    "--all",
    "--choices",
    "--vault",
    "--wait",
];
/// The switches besides the output flags.
const SWITCHES: [&str; 13] = [
    // `icloud notes list --all` (follow the pages), which `resolve --all` would be taken for.
    "--every",
    "--yes",
    "--push",
    "--append",
    "--force",
    "--stdin",
    "--raw",
    "--dry-run",
    "--strip",
    "--synced",
    "--records",
    "--help",
    "--version",
];

/// The output flags given, in the order given, as icloud-notes-sync takes
/// them (the same five).
#[derive(Debug, Default, Clone)]
struct OutputFlags {
    given: Vec<String>,
}

impl OutputFlags {
    /// Takes `arg` when it is one of the five.
    fn set(&mut self, arg: &str) -> bool {
        if !OUTPUT_FLAGS.contains(&arg) {
            return false;
        }
        if !self.given.iter().any(|flag| flag == arg) {
            self.given.push(arg.to_string());
        }
        true
    }

    fn mode(&self) -> Mode {
        let has = |flag: &str| self.given.iter().any(|given| given == flag);
        Flags {
            json: has("--json"),
            styled: has("--styled"),
            quiet: has("--quiet"),
            ids_only: has("--ids-only"),
            count: has("--count"),
        }
        .mode()
    }
}

/// The output flags among the arguments (up to `--`), for a usage error
/// found before the arguments are fully parsed.
fn scan_output_flags(argv: &[String]) -> OutputFlags {
    let mut flags = OutputFlags::default();
    for arg in argv.iter().take_while(|arg| *arg != "--") {
        flags.set(arg);
    }
    flags
}

struct Args {
    command: String,
    positional: Vec<String>,
    /// The valued options and the switches, in the order first given.
    values: Vec<(String, String)>,
    switches: Vec<String>,
    flags: OutputFlags,
    mode: Mode,
}

impl Args {
    fn has(&self, name: &str) -> bool {
        self.switches.iter().any(|switch| switch == name)
    }

    fn value(&self, name: &str) -> Option<&str> {
        self.values
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }
}

fn parse_args(argv: &[String]) -> Result<Args, CliError> {
    let mut a = Args {
        command: String::new(),
        positional: Vec::new(),
        values: Vec::new(),
        switches: Vec::new(),
        flags: OutputFlags::default(),
        mode: Mode::Json,
    };
    let mut rest = argv.iter();
    while let Some(arg) = rest.next() {
        if arg == "--" {
            a.positional.extend(rest.cloned());
            break;
        }
        let arg = match arg.as_str() {
            "-h" => "--help",
            "-V" => "--version",
            other => other,
        };
        if !arg.starts_with("--") {
            if arg.starts_with('-') && arg.len() > 1 {
                return Err(usage_error(format!("unknown option {arg}")));
            }
            if a.command.is_empty() {
                a.command = arg.to_string();
            } else {
                a.positional.push(arg.to_string());
            }
            continue;
        }
        let (name, inline) = match arg.split_once('=') {
            Some((name, value)) => (name, Some(value)),
            None => (arg, None),
        };
        if VALUED.contains(&name) {
            let value = match inline {
                Some(value) => value.to_string(),
                None => rest
                    .next()
                    .ok_or_else(|| usage_error(format!("{name} needs a value")))?
                    .clone(),
            };
            // Given again, the last one counts.
            match a.values.iter_mut().find(|(key, _)| key == name) {
                Some(entry) => entry.1 = value,
                None => a.values.push((name.to_string(), value)),
            }
        } else if SWITCHES.contains(&name) || OUTPUT_FLAGS.contains(&name) {
            if inline.is_some() {
                return Err(usage_error(format!("{name} takes no value")));
            }
            if !a.flags.set(name) && !a.has(name) {
                a.switches.push(name.to_string());
            }
        } else {
            return Err(usage_error(format!("unknown option {name}")));
        }
    }
    a.mode = a.flags.mode();
    Ok(a)
}

fn check_args(spec: &Spec, a: &Args) -> Result<(), CliError> {
    const GLOBAL: [&str; 3] = ["--vault", "--wait", "--help"];
    let given = a.values.iter().map(|(name, _)| name).chain(&a.switches);
    for name in given {
        if !GLOBAL.contains(&name.as_str()) && !spec.options.contains(&name.as_str()) {
            return Err(usage_error(format!("{} does not take {name}", spec.name)));
        }
    }
    if !(spec.min_args..=spec.max_args).contains(&a.positional.len()) {
        return Err(usage_error(format!("usage: icloud notes {}", spec.synopsis)));
    }
    Ok(())
}

// ---- output ------------------------------------------------------------------

/// Prints to stdout; a reader that went away (`… | head`) is not an error.
fn out(text: &str) {
    let mut stdout = io::stdout().lock();
    let _ = stdout.write_all(text.as_bytes());
    let _ = stdout.flush();
}

/// Prints a line to stderr. `eprintln!` panics when nothing reads it any
/// more, and the run would end with the panic's exit code, not its own.
pub fn say(line: &str) {
    let _ = writeln!(io::stderr().lock(), "{line}");
}

/// What a command produced: the result (`data`), a one-line summary (the
/// text output when there is no `text`), and for the machine modes its ids
/// and count; `exit` non-zero for a result that still failed (a sync).
struct Done {
    json: Value,
    text: String,
    summary: String,
    ids: Option<Vec<String>>,
    count: Option<usize>,
    exit: u8,
    /// `meta` in the envelope: `{next_page_token}` on a page with more after it.
    meta: Option<Value>,
}

impl Done {
    fn new(json: Value, text: impl Into<String>, summary: impl Into<String>) -> Done {
        Done {
            json,
            text: text.into(),
            summary: summary.into(),
            ids: None,
            count: None,
            exit: EXIT_OK,
            meta: None,
        }
    }

    /// A change's result: its one line is also its summary.
    fn change(json: Value, line: impl Into<String>) -> Done {
        Done::new(json, line, "")
    }
}

/// The result in `mode`; returns its exit code. The envelope is written key
/// by key so `ok` comes first.
fn print_result(d: &Done, mode: Mode) -> u8 {
    match mode {
        Mode::Quiet => out(&format!("{}\n", layout::text(&d.json, 0))),
        Mode::Count => {
            let n = match (&d.count, &d.ids, &d.json) {
                (Some(count), _, _) => *count,
                (None, Some(ids), _) => ids.len(),
                (None, None, Value::Array(items)) => items.len(),
                (None, None, Value::Null) => 0,
                _ => 1,
            };
            out(&format!("{n}\n"));
        }
        Mode::Ids => match &d.ids {
            Some(ids) => {
                let lines: String = ids
                    .iter()
                    .map(|id| terminal_safe(id).replace(['\n', '\t'], " ") + "\n")
                    .collect();
                out(&lines);
            }
            None => {
                say("note: this command has no ids to list; printing its result instead");
                out(&format!("{}\n", layout::text(&d.json, 0)));
            }
        },
        Mode::Human => {
            let text = if d.text.trim().is_empty() { &d.summary } else { &d.text };
            if !text.is_empty() {
                let newline = if text.ends_with('\n') { "" } else { "\n" };
                out(&format!("{}{newline}", terminal_safe(text)));
            }
        }
        // Mode::Json, and any mode added to the shared contract later.
        _ => match &d.meta {
            None => out(&format!(
                "{{\n    \"ok\": true,\n    \"data\": {},\n    \"summary\": {}\n}}\n",
                layout::text(&d.json, 1),
                layout::text(&json!(d.summary), 0)
            )),
            Some(meta) => out(&format!(
                "{{\n    \"ok\": true,\n    \"data\": {},\n    \"summary\": {},\n    \"meta\": {}\n}}\n",
                layout::text(&d.json, 1),
                layout::text(&json!(d.summary), 0),
                layout::text(meta, 1)
            )),
        },
    }
    d.exit
}

/// `{code, message, hint?}`: the error object inside a result that failed
/// (`data.error`).
fn failure_json(f: &CliError) -> Value {
    let mut error = json!({"code": f.code, "message": f.message});
    if let Some(hint) = &f.hint {
        error["hint"] = json!(hint);
    }
    error
}

/// The failure's `error:`/`hint:` lines on stderr (text mode).
fn print_error_text(f: &CliError) {
    let mut text = format!("error: {}", f.message);
    if let Some(hint) = &f.hint {
        text += &format!("\nhint: {hint}");
    }
    say(&terminal_safe(&text));
}

/// The failure, on stderr: in a machine mode `{"ok":false,"error":{"code",
/// "message","hint"?}}` on one line (`ok` first), as every iCloud tool
/// writes it, so a caller finds it as the last line after any status lines;
/// in text mode `error:`/`hint:` lines. Stdout stays empty, for results
/// only. Returns the exit code, 1.
fn report(f: &CliError, mode: Mode) -> u8 {
    say(&f.render(mode));
    EXIT_ERROR
}

/// A result that carries a sync's failure: the result, then in text mode
/// the failure's `error:`/`hint:` lines on stderr too.
fn print_result_with(d: &Done, failure: Option<&CliError>, mode: Mode) -> u8 {
    let code = print_result(d, mode);
    if let Some(failure) = failure.filter(|_| !mode.is_machine()) {
        print_error_text(failure);
    }
    code
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

fn iso(ms: i64) -> String {
    icloud_session::time::rfc3339(ms.div_euclid(1000))
}

fn or_null(text: &str) -> Value {
    if text.is_empty() { Value::Null } else { json!(text) }
}

/// A hint, when there is one to give.
fn hinted(f: CliError, hint: &str) -> CliError {
    if hint.is_empty() { f } else { f.hint(hint) }
}

// ---- notes -------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
struct Note {
    folder: String,
    file: String,
    title: String,
    snippet: String,
    id: String,
    modified_ms: i64,
    flags: Vec<&'static str>,
}

impl Note {
    fn path(&self) -> String {
        join_path(&self.folder, &self.file)
    }

    fn stem(&self) -> &str {
        &self.file[..self.file.len().saturating_sub(3)]
    }

    /// The note as a line of what a command showed (`icloud_app::sources`): its path is what `read` takes.
    fn source(&self) -> sources::Item {
        sources::Item {
            id: self.path(),
            title: titled(&self.title, &self.file),
            from: self.folder.clone(),
            at: (self.modified_ms > 0).then_some(self.modified_ms),
            text: self.snippet.clone(),
        }
    }

    fn json(&self) -> Value {
        json!({
            "path": self.path(),
            "folder": self.folder,
            "file": self.file,
            "title": self.title,
            "snippet": self.snippet,
            "modified": iso(self.modified_ms),
            "modified_ms": self.modified_ms,
            "id": or_null(&self.id),
            "flags": self.flags,
        })
    }
}

/// The note's title, or its file's name where it has none.
fn titled(title: &str, file: &str) -> String {
    if title.trim().is_empty() {
        file.strip_suffix(".md").unwrap_or(file).to_string()
    } else {
        title.to_string()
    }
}

/// Every note in the given folder (all of them for ""), as the window
/// lists them: its note list's order, details and badges.
fn scan_notes(b: &mut Backend, folder: &str) -> Vec<Note> {
    if b.folders().is_empty() {
        b.refresh();
    }
    b.set_current_folder(folder);
    b.notes()
        .iter()
        .map(|file| {
            let details = b.note_details(file);
            let path = join_path(folder, file);
            let (folder, name) = split_path(&path);
            Note {
                folder: folder.to_string(),
                file: name.to_string(),
                title: details.title,
                snippet: details.snippet,
                id: details.id,
                modified_ms: details.modified_ms,
                flags: b.note_flags(file).to_vec(),
            }
        })
        .collect()
}

/// `to` as a path from the directory `from` (both absolute and clean).
fn relative_path(from: &Path, to: &Path) -> String {
    let (from, to): (Vec<_>, Vec<_>) = (from.components().collect(), to.components().collect());
    let shared = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    let mut parts: Vec<String> = vec!["..".into(); from.len() - shared];
    parts.extend(
        to[shared..]
            .iter()
            .map(|part| part.as_os_str().to_string_lossy().into_owned()),
    );
    parts.join("/")
}

/// A note by path, id or unique title (see the usage text).
fn resolve_note(b: &mut Backend, arg: &str) -> Result<Note, CliError> {
    let mut want = arg.trim().to_string();
    if Path::new(&want).is_absolute() {
        want = relative_path(&b.vault().absolute(), &files::absolute_clean(Path::new(&want)));
    }
    if let Some(rest) = want.strip_prefix("./") {
        want = rest.to_string();
    }
    let notes = scan_notes(b, "");
    if let Some(note) = notes
        .iter()
        .find(|n| n.path() == want || n.path() == format!("{want}.md"))
    {
        return Ok(note.clone());
    }
    let mut matches: Vec<&Note> = notes.iter().filter(|n| !n.id.is_empty() && n.id == want).collect();
    if matches.is_empty() {
        let named = |n: &&Note| eq_ignoring_case(&n.title, &want) || eq_ignoring_case(n.stem(), &want);
        matches = notes.iter().filter(named).collect();
    }
    match matches.as_slice() {
        [only] => Ok((*only).clone()),
        [] => Err(failure("not_found", EXIT_ERROR, format!("no note \"{arg}\""))
            .hint("`icloud notes list` shows every note's path; a title must match exactly.")),
        several => {
            let paths: Vec<String> = several.iter().map(|n| n.path()).collect();
            Err(failure(
                "ambiguous",
                EXIT_ERROR,
                format!("\"{arg}\" names {} notes: {}", several.len(), paths.join(", ")),
            )
            .hint("Name the note by its path."))
        }
    }
}

/// Makes the note the backend's open one, as a click in the list does.
fn open_note(b: &mut Backend, n: &Note) -> Result<(), CliError> {
    if b.current_folder() != n.folder {
        b.set_current_folder(&n.folder);
    } else if b.folders().is_empty() {
        b.refresh();
    }
    b.open_note(&n.file);
    if b.current_note() != n.file {
        return Err(failure("not_found", EXIT_ERROR, format!("could not open {}", n.path())));
    }
    Ok(())
}

/// [`resolve_note`], then [`open_note`]: the note named by arg, open in the backend.
fn resolve_and_open(b: &mut Backend, arg: &str) -> Result<Note, CliError> {
    let note = resolve_note(b, arg)?;
    open_note(b, &note)?;
    Ok(note)
}

/// A folder path as given ("" and "/" are the vault root, `.` and, unless a
/// folder has the name, `Notes` the notes outside any folder), if it exists.
fn resolve_folder(b: &Backend, arg: &str) -> Result<String, CliError> {
    let folder = arg.trim().trim_end_matches('/').trim_start_matches('/');
    let found = b.folders().iter().find(|f| *f == folder);
    let found = found.or_else(|| b.folders().iter().find(|f| eq_ignoring_case(f, folder)));
    // "Notes", the default folder's name, when no folder of the owner's has it.
    let found = found.or_else(|| {
        eq_ignoring_case(folder, UNFILED_NAME)
            .then(|| b.folders().iter().find(|f| *f == UNFILED))
            .flatten()
    });
    found.cloned().ok_or_else(|| {
        failure("not_found", EXIT_ERROR, format!("no folder \"{arg}\""))
            .hint("`icloud notes folder list` lists them; `icloud notes folder add` makes one.")
    })
}

// ---- the lock, the sign-in, syncing --------------------------------------------

/// The lock's holder is the Notes window, which keeps it for as long as it
/// is open.
fn is_app_holder(holder: &str) -> bool {
    holder.starts_with("Notes (pid")
}

/// The vault's lock, as the window and the background sync take it. The
/// window holds it for as long as it is open: refused at once then (unless
/// --wait), since it may be syncing this very vault. A background sync or
/// another command is waited for (--wait SECS, 30 by default).
fn take_lock(b: &mut Backend, a: &Args) -> Result<(), CliError> {
    let wait = match a.value("--wait") {
        Some(given) => {
            let seconds = to_int(given).and_then(|seconds| u64::try_from(seconds).ok());
            let seconds = seconds.ok_or_else(|| usage_error(format!("--wait wants whole seconds, not \"{given}\"")))?;
            Some(Duration::from_secs(seconds))
        }
        None => None,
    };
    let started = Instant::now();
    loop {
        match b.lock_vault() {
            Taken::Locked => return Ok(()),
            Taken::Failed => {
                let lock = b.vault().lock_path();
                return Err(failure(
                    "vault_lock",
                    EXIT_ERROR,
                    format!("could not open the vault's lock {}", lock.display()),
                ));
            }
            Taken::Busy => {}
        }
        let holder = b.lock_holder();
        let app = is_app_holder(&holder);
        let limit = wait.unwrap_or(if app { Duration::ZERO } else { DEFAULT_WAIT });
        if started.elapsed() >= limit {
            return Err(if app {
                failure(
                    "vault_busy",
                    EXIT_ERROR,
                    format!("{holder} is open and owns the notes vault while it is open."),
                )
                .hint("Make the change in Notes, or quit it and retry (or --wait SECS for it to close).")
            } else {
                failure("vault_busy", EXIT_ERROR, format!("{holder} holds the notes vault."))
                    .hint("Retry later, or pass --wait SECS.")
            });
        }
        std::thread::sleep(LOCK_POLL);
    }
}

fn session_unknown() -> CliError {
    failure(
        "session_service",
        EXIT_ERROR,
        "icloud-session is not available, so the sign-in is unknown",
    )
    .hint(SESSION_SERVICE_HINT)
}

fn signed_out() -> CliError {
    failure("sign_in_required", EXIT_ERROR, sign_in_message(None)).hint(SIGN_IN_HINT)
}

/// What icloud-session says, for commands that talk to iCloud.
fn need_sign_in(b: &mut Backend) -> Result<(), CliError> {
    b.read_sign_in();
    if !b.sign_in_known() {
        return Err(session_unknown());
    }
    if !b.signed_in() || b.auth_expired() {
        return Err(signed_out());
    }
    Ok(())
}

/// The sync engine, which a command that syncs cannot do without.
fn need_sync_tool(b: &Backend) -> Result<SyncEngine, CliError> {
    b.engine().cloned().ok_or_else(|| {
        failure(
            "sync_tool_missing",
            EXIT_ERROR,
            "the sync engine (icloud-notes-sync) is missing.",
        )
        .hint("Reinstall icloud-notes: sudo pacman -S icloud-notes")
    })
}

/// A vault that left iCloud (`leave`): what would reach iCloud refuses, as
/// the engine does.
fn left_failure(vault: &Vault) -> Result<(), CliError> {
    if !vault.left_icloud() {
        return Ok(());
    }
    let root = vault.root();
    Err(failure(
        "left_icloud",
        EXIT_ERROR,
        format!("Notes left iCloud on this computer; Omacloud syncs {root} now"),
    )
    .hint(format!("change the files in {root}")))
}

/// The vault's notes can be read and changed: cloned, or left iCloud for
/// Omacloud (plain files then). `not_cloned` is this tool's own code for a
/// vault with nothing cloned into it, found before the engine runs.
fn need_cloned(vault: &Vault) -> Result<(), CliError> {
    if vault.cloned() || vault.left_icloud() {
        return Ok(());
    }
    Err(
        failure("not_cloned", EXIT_ERROR, format!("no notes cloned at {}", vault.root()))
            .hint("Run `icloud notes clone` (signed in with `icloud auth sign-in`) first."),
    )
}

#[derive(Default)]
struct SyncOutcome {
    /// `{ok, runs, log}`; `None` when nothing ran.
    json: Option<Map<String, Value>>,
    text: String,
    failure: Option<CliError>,
    /// What its push could not send as it is (`refused` in the json).
    not_sent: Vec<NotSent>,
}

/// What a sync command runs: "sync" (push, then pull, in one engine run),
/// "pull", "push" or "clone", or "background", the engine's step.
fn kind_of(what: &str) -> Kind {
    match what {
        "sync" => Kind::Sync,
        "background" => Kind::Background {
            every_secs: BACKGROUND_EVERY_SECS,
        },
        "pull" => Kind::Pull,
        "push" => Kind::Push,
        _ => Kind::Clone,
    }
}

/// How much an engine failure's `code` says, for picking the one a sync
/// reports when both halves failed. Every failure exits 1, so the code is
/// all there is to rank: one only a person fixes (a sign-in, a vault not set
/// up for this account) comes first, since nothing else works until then;
/// then iCloud or a service out of reach, then a thing not found, then a
/// request the engine refused, and the generic errors last. The order is
/// the one the engine's numbered exit codes gave before they were folded
/// into 1, so a sync reports the failure it always did.
fn weight(code: &str) -> u8 {
    match code {
        "sign_in_required"
        | "session_rejected"
        | "not_cloned_directory"
        | "unbound_account"
        | "account_mismatch"
        | "requested_account_mismatch"
        | "notes_unavailable"
        | "left_icloud"
        | "omacloud_missing"
        | "omacloud_not_set_up"
        | "omacloud_folder_off" => 4,
        "offline"
        | "network"
        | "session_service"
        | "keyring_unavailable"
        | "bad_response"
        | "cloudkit_request_failed"
        | "cloudkit_zone_fetch_failed" => 3,
        "untracked_file" | "unknown_version_snapshot" | "not_found" => 2,
        "usage" | "ambiguous_tracked_file" | "already_cloned_directory" | "too_many_deletions" => 1,
        _ => 0,
    }
}

/// Runs `what` through the backend with its lock held, as the window runs
/// it. A sync still reports two runs, one per half. For "background", a
/// sync when one is due: when none is, the outcome is empty (no json, no
/// failure), or the sign-in's failure when the engine found nobody to sync
/// as (it asks icloud-session, only when a sync is due).
fn run_sync(b: &mut Backend, what: &str) -> SyncOutcome {
    let mut result = SyncOutcome::default();
    let ready = left_failure(b.vault())
        .and_then(|()| need_sync_tool(b).map(drop))
        .and_then(|()| if what == "background" { Ok(()) } else { need_sign_in(b) });
    if let Err(f) = ready {
        result.failure = Some(f);
        return result;
    }
    b.clear_log();
    let mut runs = Vec::new();
    let mut last: HashMap<&str, bool> = HashMap::new();
    // The failure that decided the outcome: of the latest engine run (an
    // answer from icloud-session may retry, and the retry's failure is the
    // one that counts), its worse half by `weight` of its code (one that
    // needs a person beats everything, then a specific reason beats the
    // generic error); on a tie the later half. {code, message, hint?}.
    let mut engine_error: Map<String, Value> = Map::new();
    // The last run refused for the sign-in: sign_in_required or
    // session_rejected, as the engine said it.
    let mut sign_in_error: Map<String, Value> = Map::new();
    let said =
        |error: &Map<String, Value>, key: &str| error.get(key).and_then(Value::as_str).unwrap_or_default().to_string();
    for engine_run in b.run(kind_of(what)) {
        engine_error = Map::new(); // an earlier run's failure no longer decides
        for run in engine_run {
            runs.push(json!({"command": run.command, "ok": run.ok, "exit_code": run.exit_code, "result": run.result}));
            last.insert(run.command, run.ok);
            let code = said(&run.error, "code");
            if run.ok || code.is_empty() {
                continue;
            }
            if code == "sign_in_required" || code == "session_rejected" {
                sign_in_error = run.error.clone();
            }
            if engine_error.is_empty() || weight(&code) >= weight(&said(&engine_error, "code")) {
                engine_error = run.error;
            }
        }
    }
    let halves = what == "sync" || what == "background";
    if what == "background" && runs.is_empty() {
        result.failure = match b.last_step() {
            "signed_out" => Some(signed_out()),
            "session_unavailable" => Some(session_unknown()),
            _ => None,
        };
        return result;
    }

    let wanted: &[&str] = if halves { &["push", "pull"] } else { &[what] };
    let ok = last.get("commit") != Some(&false) && wanted.iter().all(|half| last.get(half) == Some(&true));
    let log = b.sync_log().to_string();
    let pushed = runs.iter().rfind(|run| run["command"] == "push");
    result.not_sent = pushed.map(|run| NotSent::list(&run["result"])).unwrap_or_default();
    result.json = json!({"ok": ok, "runs": runs, "log": log}).as_object().cloned();
    if let (Some(json), false) = (&mut result.json, result.not_sent.is_empty()) {
        json.insert("refused".into(), refused_json(&result.not_sent));
    }
    result.text = log;
    // Which failure the run reports: a refused sign-in the backend paused on
    // as the engine said it when it said session_rejected (icloud-session
    // was told by the session library), else in this tool's words
    // (sign_in_required: the backend told icloud-session); iCloud out of
    // reach in this tool's words; any other engine error as the engine said
    // it, code, message and hint (account_mismatch,
    // not_cloned_directory, cloudkit_request_failed, ...); sync_failed only
    // for a run that failed without saying why (a crash, no engine output).
    let engine_code = said(&engine_error, "code");
    result.failure = if b.auth_expired() && said(&sign_in_error, "code") == "session_rejected" {
        Some(hinted(
            failure("session_rejected", EXIT_ERROR, said(&sign_in_error, "message")),
            &said(&sign_in_error, "hint"),
        ))
    } else if b.auth_expired() {
        let refused = sign_in_message(Some("iCloud refused the sign-in; icloud-session was told"));
        Some(failure("sign_in_required", EXIT_ERROR, refused).hint(SIGN_IN_HINT))
    } else if !ok && (engine_code == "offline" || engine_code == "network") {
        let unreachable = format!("iCloud could not be reached ({})", said(&engine_error, "message"));
        Some(failure(&engine_code, EXIT_ERROR, unreachable).hint(NETWORK_HINT))
    } else if !ok && !engine_error.is_empty() {
        Some(hinted(
            failure(&engine_code, EXIT_ERROR, said(&engine_error, "message")),
            &said(&engine_error, "hint"),
        ))
    } else if !ok {
        let what = if halves { "sync" } else { what };
        Some(failure(
            "sync_failed",
            EXIT_ERROR,
            format!("{what} failed; see the log"),
        ))
    } else {
        None
    };
    result
}

/// Runs icloud-notes-sync (in-process for [`SyncEngine::Builtin`], or `exec` for
/// [`SyncEngine::External`]) for push --dry-run, commit --dry-run, history, diff,
/// restore and leave, in the vault: its output, errors and exit codes are this
/// tool's. It speaks the same output contract, so the output flags are passed on
/// as given (it resolves them the same way); with none, --styled on a terminal
/// and --json otherwise, which is what this tool would pick. The engine takes the
/// vault's lock where it needs it (restore; the others only read), honouring --wait.
fn exec_engine(b: &Backend, a: &Args, tool_args: &[&str]) -> u8 {
    let tool = match need_sync_tool(b) {
        Ok(tool) => tool,
        Err(f) => return report(&f, a.mode),
    };
    let mut full_args: Vec<String> = Vec::new();
    if a.flags.given.is_empty() {
        full_args.push(if io::stdout().is_terminal() {
            "--styled".into()
        } else {
            "--json".into()
        });
    } else {
        full_args.extend(a.flags.given.iter().cloned());
    }
    if let Some(wait) = a.value("--wait") {
        full_args.push("--wait".into());
        full_args.push(wait.into());
    }
    full_args.extend(tool_args.iter().map(|s| (*s).to_string()));
    match tool {
        SyncEngine::Builtin => icloud_notes_sync::cli::run_passthrough(&full_args, b.vault().path()),
        SyncEngine::External(path) => {
            let mut command = Command::new(path);
            command.args(&full_args);
            let root = b.vault().root();
            if std::env::set_current_dir(root).is_err() {
                return report(&error(format!("cannot enter {root}")), a.mode);
            }
            // Only returns on failure; on success the engine replaces this process.
            let failed = command.exec();
            report(
                &error(format!("icloud-notes-sync did not run: {}", os_error_text(&failed))),
                a.mode,
            )
        }
    }
}

// ---- input -------------------------------------------------------------------

/// The text a command was given: --body, --file or --stdin, once. `None`
/// when it was given none.
fn read_body(a: &Args) -> Result<Option<String>, CliError> {
    let sources = [
        a.value("--body").is_some(),
        a.value("--file").is_some(),
        a.has("--stdin"),
    ];
    if sources.iter().filter(|given| **given).count() > 1 {
        return Err(usage_error("give the text once: --body, --file or --stdin"));
    }
    if let Some(text) = a.value("--body") {
        return Ok(Some(text.to_string()));
    }
    if let Some(path) = a.value("--file") {
        let unreadable = |why: String| error(format!("cannot read {path}: {why}"));
        if Path::new(path).is_dir() {
            return Err(unreadable("file to open is a directory".into()));
        }
        return match std::fs::read(path) {
            Ok(bytes) => Ok(Some(utf8(&bytes))),
            Err(e) => Err(unreadable(os_error_text(&e))),
        };
    }
    if a.has("--stdin") {
        let mut bytes = Vec::new();
        if io::stdin().lock().read_to_end(&mut bytes).is_err() {
            return Err(error("cannot read stdin"));
        }
        return Ok(Some(utf8(&bytes)));
    }
    Ok(None)
}

/// Asks unless --yes, only in text mode with stdin and stdout a terminal;
/// anywhere else it refuses (`usage`).
fn confirm(a: &Args, question: &str) -> Result<(), CliError> {
    if a.has("--yes") {
        return Ok(());
    }
    if !interactive(a.mode) {
        return Err(failure(
            "usage",
            EXIT_ERROR,
            format!(
                "{} asks before it acts, and cannot ask here (no terminal, or a machine output mode)",
                a.command
            ),
        )
        .hint("Pass --yes to go ahead."));
    }
    if icloud_session::cli::confirm(question) {
        return Ok(());
    }
    Err(failure("cancelled", EXIT_ERROR, "cancelled"))
}

/// [`confirm`] for a write that costs something in iCloud: where it cannot
/// ask, it says what the write would do, and how to go ahead.
fn confirm_write(a: &Args, question: &str, message: String, hint: String) -> Result<(), CliError> {
    confirm(a, question).map_err(|f| {
        if f.code == "usage" {
            failure("usage", EXIT_ERROR, message).hint(hint)
        } else {
            f
        }
    })
}

// ---- the commands --------------------------------------------------------------

/// A sync (or a pull, push, clone) that ran but failed keeps its result,
/// with the failure in it as `error`; one that never ran is the failure.
fn with_error(json: Option<Map<String, Value>>, f: &CliError) -> Value {
    let mut json = json.unwrap_or_default();
    json.insert("ok".into(), json!(false));
    json.insert("error".into(), failure_json(f));
    Value::Object(json)
}

/// A refusal of the backend's (its message, and the class it gave it) as a
/// failure with a code a caller can branch on.
fn refused(r: Refusal) -> CliError {
    match r.code {
        "usage" => usage_error(r.message),
        "not_found" => hinted(failure(r.code, EXIT_ERROR, r.message), &r.hint),
        "exists" => hinted(failure(r.code, EXIT_ERROR, r.message), &r.hint),
        code => hinted(failure(code, EXIT_ERROR, r.message), &r.hint),
    }
}

/// A change's result, and with --push its commit and the sync after it: in
/// `sync` (with `error` when it failed, the change itself done all the same,
/// and the exit code the sync's).
fn finish(b: &mut Backend, a: &Args, result: Result<Done, CliError>) -> u8 {
    let mut done = match result {
        Ok(done) => done,
        Err(f) => return report(&f, a.mode),
    };
    // A change's one line is its summary; its id the file it made (a PDF)
    // or the note or folder it touched.
    if done.summary.is_empty() {
        done.summary = done.text.clone();
    }
    if done.ids.is_none() {
        let id = ["pdf", "path", "folder"].iter().find_map(|key| done.json.get(key));
        done.ids = id.map(|id| vec![id.as_str().unwrap_or_default().to_string()]);
    }
    // What follows goes on after the sentence a recovery is told in.
    let told = done.summary.trim_end_matches('.').len();
    let mut sync_failure = None;
    if a.has("--push") {
        done.summary.truncate(told);
        let files = b.take_edits();
        let (sync, refused) = match engine_answer(b, "commit", file_args(files)) {
            Ok(commit) => {
                let sync = run_sync(b, "sync");
                let refused = cannot_go(&commit, &sync.not_sent);
                (sync, refused)
            }
            Err(f) => {
                let failure = Some(f);
                (
                    SyncOutcome {
                        failure,
                        ..SyncOutcome::default()
                    },
                    Vec::new(),
                )
            }
        };
        if sync.failure.is_none() {
            notify::clear(b.vault().path());
        }
        sync_failure = sync.failure.map(|mut f| {
            f.message = format!("{} done here, but not synced: {}", a.command, f.message);
            f
        });
        done.json["sync"] = match &sync_failure {
            Some(f) => with_error(sync.json, f),
            None => Value::Object(sync.json.unwrap_or_default()),
        };
        if !sync.text.is_empty() {
            done.text += &format!("\n{}", sync.text);
        }
        if let Some(f) = &sync_failure {
            done.summary += "; not synced";
            done.exit = f.exit;
        } else {
            done.summary += "; synced";
            say_refused(&mut done, &refused);
        }
    } else if b.has_edits_to_commit() && b.vault().cloned() {
        done.summary.truncate(told);
        done.summary += "; not committed";
        if matches!(a.command.as_str(), "new" | "write") {
            say_problems(b, &mut done);
        }
        done.text += NOT_COMMITTED;
    }
    print_result_with(&done, sync_failure.as_ref(), a.mode)
}

fn status(b: &mut Backend) -> Done {
    b.read_sign_in();
    let holder = match b.lock_vault() {
        Taken::Locked => {
            b.unlock_vault();
            String::new()
        }
        Taken::Busy => b.lock_holder(),
        Taken::Failed => String::new(),
    };
    let (cloned, left) = (b.vault().cloned(), b.vault().left_icloud());
    let mut flagged: Map<String, Value> = Map::new();
    let mut count = 0;
    if cloned || left {
        let notes = scan_notes(b, "");
        count = notes.len();
        for note in &notes {
            for flag in &note.flags {
                let paths = flagged.entry(*flag).or_insert_with(|| json!([]));
                paths.as_array_mut().expect("an array").push(json!(note.path()));
            }
        }
    }
    let folders = if cloned || left { b.folders().len() - 1 } else { 0 };
    let known = b.sign_in_known();
    let root = b.vault().root().to_string();
    let tool = b.engine().cloned();
    let last_sync = if !left && cloned { b.last_sync() } else { None };
    // Unknown (null) without an engine to ask, as the rest of the status still is.
    let waiting = if !left && cloned { waiting(b).ok() } else { None };
    let last_sync_iso = last_sync.as_ref().and_then(|s| s.last_ok_ms()).map(iso);
    let problem = last_sync.as_ref().and_then(|s| s.problem());
    let data = json!({
        "vault": root,
        "cloned": cloned,
        "left_icloud": left,
        "title_mode": b.vault_title_mode(),
        "sync_tool": tool.is_some(),
        "sign_in_known": known,
        "signed_in": if known { json!(b.signed_in()) } else { Value::Null },
        "apple_id": or_null(b.apple_id()),
        "sign_in_days_left": b.sign_in_days_left(),
        "lock": {"held_by": or_null(&holder), "app_open": is_app_holder(&holder)},
        "notes": count,
        "folders": folders,
        "flagged": flagged,
        "last_sync": last_sync_iso,
        "problem": problem.as_ref().map(|p| json!({"code": p.code, "message": p.message})),
        "uncommitted": waiting.as_ref().map(|(uncommitted, _)| changes_json(uncommitted)),
        "unsent": waiting.as_ref().map(|(_, unsent)| changes_json(unsent)),
    });
    let mut lines = vec![
        format!(
            "Vault:       {root}{}",
            if left {
                " (left iCloud: Omacloud syncs it)"
            } else if cloned {
                ""
            } else {
                " (not cloned)"
            }
        ),
        format!(
            "Signed in:   {}",
            if !known {
                "unknown (icloud-session is not available)".to_string()
            } else if b.signed_in() {
                format!("yes, as {}", b.apple_id())
            } else {
                "no (icloud auth sign-in)".to_string()
            }
        ),
        format!(
            "Sync tool:   {}",
            tool.as_ref().map_or_else(|| "missing".to_string(), SyncEngine::display)
        ),
    ];
    if !left && cloned {
        lines.push(format!("Last sync:   {}", last_sync_iso.as_deref().unwrap_or("never")));
        if let Some(p) = &problem {
            lines.push(format!("Problem:     {}", p.message));
        }
        if let Some((uncommitted, unsent)) = &waiting {
            lines.push(format!(
                "Changes:     {} not committed, {} waiting for a sync",
                uncommitted.len(),
                unsent.len()
            ));
        }
    }
    lines.push(format!(
        "Lock:        {}",
        if holder.is_empty() { "free" } else { &holder }
    ));
    lines.push(format!("Notes:       {count} in {folders} folders"));
    let mut flags: Vec<(&String, &Value)> = flagged.iter().collect();
    flags.sort_by_key(|(flag, _)| *flag);
    lines.extend(
        flags
            .iter()
            .map(|(flag, paths)| format!("  {flag}: {}", paths.as_array().map_or(0, Vec::len))),
    );
    let sign_in = if !known {
        "sign-in unknown".to_string()
    } else if b.signed_in() {
        format!("signed in as {}", b.apple_id())
    } else {
        "signed out".to_string()
    };
    let notes = plural(count, "note", "notes");
    let summary = if left {
        format!("{notes}, left iCloud")
    } else if cloned {
        match &problem {
            Some(p) if !known || b.signed_in() => format!("{notes}, sync problem: {}", p.message),
            _ => format!("{notes}, {sign_in}"),
        }
    } else {
        format!("not cloned, {sign_in}")
    };
    let mut done = Done::new(data, lines.join("\n"), summary);
    done.count = Some(count);
    // Signed out is reported, and exits 1 (the result printed all the same):
    // a script's `icloud notes status &&` goes on only when the notes sync.
    // A vault that left iCloud needs no sign-in.
    done.exit = if !left && known && !b.signed_in() {
        EXIT_ERROR
    } else {
        EXIT_OK
    };
    done
}

/// The page a `list`, `search` or `folder list` asks for (`--limit`, `--page-token`, `--all`), as every command of
/// `icloud` pages: `default` items unless `--limit` says otherwise.
fn paging(a: &Args, default: usize) -> Result<(Paging, usize), CliError> {
    let limit = match a.value("--limit") {
        Some(given) => to_int(given)
            .and_then(|n| usize::try_from(n).ok())
            .ok_or_else(|| usage_error(format!("--limit wants a whole number, not \"{given}\"")))?,
        None => default,
    };
    let paging = Paging {
        page_token: a.value("--page-token").map(str::to_string),
        all: a.has("--every"),
    };
    paging.offset()?;
    Ok((paging, limit))
}

/// `done` with `meta.next_page_token` when there is a page after it.
fn paged(mut done: Done, next: Option<String>) -> Done {
    done.meta = next.map(|next| json!({ "next_page_token": next }));
    done
}

/// What Notes calls the default folder, the [`UNFILED`] entry.
const UNFILED_NAME: &str = "Notes";

/// A folder as Notes names it: its last part, All Notes for the vault root,
/// Notes for the notes outside any folder.
fn folder_name(folder: &str) -> &str {
    match folder {
        "" => "All Notes",
        UNFILED => UNFILED_NAME,
        folder => split_path(folder).1,
    }
}

fn folders(b: &mut Backend, a: &Args) -> Result<Done, CliError> {
    let default = b.default_folder();
    let mut list = Vec::new();
    let mut lines = Vec::new();
    let mut ids = Vec::new();
    let (paging, limit) = paging(a, FOLDER_PAGE)?;
    let page = paging.page(b.folders().to_vec(), limit)?;
    for folder in &page.items {
        if !folder.is_empty() {
            ids.push(folder.clone());
        }
        let notes = b.folder_note_counts().get(folder).copied().unwrap_or(0);
        list.push(json!({
            "folder": folder,
            "name": folder_name(folder),
            "notes": notes,
            // The default folder is Notes (`.`, the notes at the top) since
            // 0.18; `Notes/` in a vault no pull has moved yet.
            "default": *folder == default,
        }));
        lines.push(format!(
            "{notes}\t{}",
            match folder.as_str() {
                "" => "(All Notes)",
                UNFILED => "(Notes)",
                folder => folder,
            }
        ));
    }
    // The ids and the count are the folders, Notes too, not the vault root
    // (All Notes).
    let mut done = Done::new(json!(list), lines.join("\n"), plural(ids.len(), "folder", "folders"));
    done.ids = Some(ids);
    Ok(paged(done, page.next))
}

fn list(b: &mut Backend, a: &Args) -> Result<Done, CliError> {
    let folder = match a.value("--folder") {
        Some(folder) => resolve_folder(b, folder)?,
        None => String::new(),
    };
    let flag = a.value("--flag");
    let (paging, limit) = paging(a, LIST_PAGE)?;
    let notes: Vec<Note> = scan_notes(b, &folder)
        .into_iter()
        .filter(|note| flag.is_none_or(|flag| note.flags.contains(&flag)))
        .collect();
    let page = paging.page(notes, limit)?;
    let mut items = Vec::new();
    let mut lines = Vec::new();
    let mut ids = Vec::new();
    for note in &page.items {
        items.push(note.json());
        ids.push(note.path());
        lines.push(format!(
            "{}\t{}\t{}\t{}",
            note.path(),
            note.title,
            iso(note.modified_ms),
            note.flags.join(",")
        ));
    }
    sources::say(
        NAME,
        How::Listed,
        page.items.iter().filter(|n| note_id(&n.path())).map(Note::source),
    );
    let summary = if page.next.is_some() {
        format!("showing {} of {}", ids.len(), plural(page.total, "note", "notes"))
    } else {
        plural(ids.len(), "note", "notes")
    };
    let text = if lines.is_empty() {
        "No notes (0).".to_string()
    } else if let Some(next) = &page.next {
        lines.push(format!(
            "Showing {} of {} notes (pass --page-token {next} for more)",
            ids.len(),
            page.total
        ));
        lines.join("\n")
    } else {
        lines.join("\n")
    };
    let mut done = Done::new(json!(items), text, summary);
    done.ids = Some(ids);
    Ok(paged(done, page.next))
}

fn read(b: &mut Backend, a: &Args) -> Result<Done, CliError> {
    let note = resolve_and_open(b, &a.positional[0])?;
    let attachments: Vec<Value> = b
        .note_attachments()
        .iter()
        .map(|attachment| json!({"name": attachment.name, "path": attachment.path.display().to_string(), "image": attachment.image}))
        .collect();
    let conflicts: Vec<Value> = b
        .note_conflicts()
        .iter()
        .map(|conflict| {
            let lines =
                |side: &[crate::backend::ConflictLine]| side.iter().map(|line| line.text.clone()).collect::<Vec<_>>();
            json!({
                "local": lines(&conflict.local),
                "remote": lines(&conflict.remote),
                "before": conflict.before,
                "after": conflict.after,
            })
        })
        .collect();
    let raw = a.has("--raw");
    let mut data = note.json();
    let fields = data.as_object_mut().expect("an object");
    fields.remove("snippet");
    fields.insert("read_only".into(), or_null(b.read_only_reason()));
    fields.insert("body".into(), json!(b.note_body()));
    if raw {
        fields.insert("text".into(), json!(b.note_content()));
    }
    fields.insert("attachments".into(), json!(attachments));
    fields.insert("conflicts".into(), json!(conflicts));
    fields.insert("conflicts_unreadable".into(), json!(b.note_conflicts_unreadable()));
    fields.insert("has_synced_copy".into(), json!(b.note_has_synced_copy()));
    let text = if raw { b.note_content() } else { b.note_body() };
    if note_id(&note.path()) {
        sources::say(NAME, How::Read, [note.source()]);
    }
    let mut done = Done::new(data, text, format!("{} ({})", note.title, note.path()));
    done.ids = Some(vec![note.path()]);
    Ok(done)
}

fn search(b: &mut Backend, a: &Args) -> Result<Done, CliError> {
    let query = a.positional[0].trim();
    if utf16_len(query) < 2 {
        return Err(usage_error("search wants at least 2 characters"));
    }
    let (paging, limit) = paging(a, SEARCH_PAGE)?;
    let page = paging.page(b.search_vault_upto(query, paging.want(limit)?), limit)?;
    let mut items = Vec::new();
    let mut lines = Vec::new();
    let mut ids = Vec::new();
    let mut shown = Vec::new();
    for hit in page.items {
        let path = join_path(&hit.folder, &hit.file);
        if note_id(&path) {
            shown.push(sources::Item {
                id: path.clone(),
                title: titled(&hit.title, &hit.file),
                from: hit.folder.clone(),
                at: None,
                text: hit.snippet.clone(),
            });
        }
        items.push(json!({
            "path": path,
            "folder": hit.folder,
            "file": hit.file,
            "title": hit.title,
            "snippet": hit.snippet,
        }));
        lines.push(format!("{path}\t{}\t{}", hit.title, hit.snippet));
        ids.push(path);
    }
    sources::say(NAME, How::Listed, shown);
    let summary = if page.next.is_some() {
        format!(
            "showing {} matching \"{query}\" (more available)",
            plural(ids.len(), "note", "notes")
        )
    } else {
        format!("{} matching \"{query}\"", plural(ids.len(), "note", "notes"))
    };
    let text = if lines.is_empty() {
        format!("No matches (0) for \"{query}\".")
    } else if let Some(next) = &page.next {
        lines.push(format!(
            "Showing {} matching notes (more available; pass --page-token {next})",
            ids.len()
        ));
        lines.join("\n")
    } else {
        lines.join("\n")
    };
    let mut done = Done::new(json!(items), text, summary);
    done.ids = Some(ids);
    Ok(paged(done, page.next))
}

/// `old`, then `text` on a line of its own.
fn appended(old: &str, text: &str) -> String {
    if old.is_empty() || old.ends_with('\n') {
        format!("{old}{text}")
    } else {
        format!("{old}\n{text}")
    }
}

fn new_note(b: &mut Backend, a: &Args) -> Result<Done, CliError> {
    let mut folder = b.default_folder();
    if !b.folders().contains(&folder) {
        folder.clear();
    }
    if let Some(given) = a.value("--folder") {
        folder = resolve_folder(b, given)?;
    }
    let body = read_body(a)?;
    let title = Backend::clean_name(&a.positional[0]);
    if title.is_empty() {
        return Err(usage_error("the title is empty"));
    }
    let reason = Backend::unsynced_name_reason(&title, false);
    if !reason.is_empty() {
        return Err(usage_error(reason));
    }
    let file = if title.to_lowercase().ends_with(".md") {
        title.clone()
    } else {
        format!("{title}.md")
    };
    b.set_current_folder(&folder);
    b.refresh();
    if b.notes().contains(&file) || b.vault().folder(&folder).join(&file).exists() {
        let place = match folder.as_str() {
            "" => "the vault root",
            UNFILED => UNFILED_NAME,
            folder => folder,
        };
        return Err(failure(
            "exists",
            EXIT_ERROR,
            format!("a note named \"{file}\" is already in {place}"),
        )
        .hint("Edit it with `icloud notes edit`, or pick another title."));
    }
    b.new_note(&title);
    if b.current_note() != file {
        return Err(error(format!("could not create {file}")));
    }
    if let Some(body) = body {
        let mut text = appended(b.note_body(), &body);
        if !text.ends_with('\n') {
            text.push('\n');
        }
        if !b.save_note(&text, None) {
            return Err(error(format!(
                "created {} but could not write its text",
                b.current_path()
            )));
        }
    }
    let path = b.current_path();
    // Its directory, as `list` gives it ("" at the top, made in Notes too).
    let folder = split_path(&path).0;
    Ok(Done::change(
        json!({"action": "new", "path": path, "folder": folder, "file": b.current_note(), "title": title}),
        format!("Created {path}"),
    ))
}

fn write(b: &mut Backend, a: &Args) -> Result<Done, CliError> {
    let Some(text) = read_body(a)? else {
        return Err(usage_error("write needs the text: --body TEXT, --file PATH or --stdin"));
    };
    let note = resolve_and_open(b, &a.positional[0])?;
    let path = note.path();
    if !b.read_only_reason().is_empty() {
        return Err(failure(
            "read_only",
            EXIT_ERROR,
            format!("{path} is read-only here: this note {}", b.read_only_reason()),
        )
        .hint("Edit it in Apple Notes; the changes still sync here."));
    }
    let mut body = if a.has("--append") {
        appended(b.note_body(), &text)
    } else {
        text
    };
    if !body.is_empty() && !body.ends_with('\n') {
        body.push('\n');
    }
    // Notes discards a note left empty, and so does committing it: emptying
    // one deletes it in iCloud, which is `delete`'s to do (or --yes). Blank
    // lines are no text either: the engine drops them after the ID block.
    if body.chars().all(|c| c == '\n') && b.vault_title_mode() != "filename" {
        confirm_write(
            a,
            &format!("Empty {path}? Once committed, it goes to Recently Deleted in iCloud."),
            format!("the text is empty, which once committed would delete {path} in iCloud"),
            "To delete it, use `icloud notes delete NOTE --yes`; to empty it anyway, pass --yes.".into(),
        )?;
    }
    // A link gone from the text removes its attachment in iCloud at the
    // commit: never without --yes (or a yes on a terminal).
    let removed = b.removed_attachments(&body);
    if !removed.is_empty() {
        let names = removed.join(", ");
        let (what, it) = if removed.len() == 1 {
            ("attachment", "it")
        } else {
            ("attachments", "them")
        };
        confirm_write(
            a,
            &format!("Remove the {what} {names} from {path}? Once committed, {it} will be gone on all your devices."),
            format!(
                "the text no longer links the {what} {names} of {path}, which once committed would remove {it} on all \
                 your devices"
            ),
            format!("Keep the link(s) as `icloud notes show` shows them, or pass --yes to remove the {what}."),
        )?;
    }
    let warning = b.guardrail_warning(&body);
    if !warning.is_empty() && !a.has("--force") {
        return Err(failure("guardrail", EXIT_ERROR, warning)
            .hint("Nothing was written. Pass --force to write it anyway (as Ctrl+S does in Notes)."));
    }
    let before = b.note_content().to_string();
    if !b.save_note(&body, None) {
        return Err(error(format!("could not write {path}")));
    }
    let changed = b.note_content() != before;
    let path = b.current_path();
    Ok(Done::change(
        json!({"action": "write", "path": path, "changed": changed}),
        if changed {
            format!("Wrote {path}")
        } else {
            format!("{path} unchanged")
        },
    ))
}

fn rename(b: &mut Backend, a: &Args) -> Result<Done, CliError> {
    let note = resolve_and_open(b, &a.positional[0])?;
    b.rename_current_note(&a.positional[1]).map_err(refused)?;
    let title = a.positional[1].trim();
    Ok(Done::change(
        json!({"action": "rename", "path": b.current_path(), "from": note.path(), "title": title}),
        format!("Renamed {} to \"{title}\"", note.path()),
    ))
}

fn move_note(b: &mut Backend, a: &Args) -> Result<Done, CliError> {
    let note = resolve_and_open(b, &a.positional[0])?;
    let folder = resolve_folder(b, &a.positional[1])?;
    b.move_current_note(&folder).map_err(refused)?;
    let path = b.current_path();
    Ok(Done::change(
        json!({"action": "move", "path": path, "from": note.path()}),
        format!("Moved {} to {path}", note.path()),
    ))
}

fn delete_note(b: &mut Backend, a: &Args) -> Result<Done, CliError> {
    let note = resolve_note(b, &a.positional[0])?;
    let path = note.path();
    confirm(
        a,
        &format!("Move \"{path}\" to the trash? Once committed, it goes to Recently Deleted in iCloud."),
    )?;
    open_note(b, &note)?;
    b.delete_current_note().map_err(refused)?;
    Ok(Done::change(
        json!({"action": "delete", "path": path}),
        format!("Moved {path} to the trash"),
    ))
}

fn toggle(b: &mut Backend, a: &Args) -> Result<Done, CliError> {
    let given = &a.positional[1];
    let Some(line) = to_int(given).filter(|line| *line >= 1) else {
        return Err(usage_error(format!(
            "LINE is a line number, 1 or more, not \"{given}\""
        )));
    };
    let note = resolve_and_open(b, &a.positional[0])?;
    if !b.read_only_reason().is_empty() {
        return Err(failure(
            "read_only",
            EXIT_ERROR,
            format!("This note is read-only here: it {}", b.read_only_reason()),
        ));
    }
    let body = b.note_body().to_string();
    let toggled = syncmodel::toggle_checkbox(&body, i64::from(line) - 1);
    if toggled == body {
        return Err(failure(
            "not_a_list_item",
            EXIT_ERROR,
            format!("line {line} of {} is not a list item", note.path()),
        ));
    }
    if !b.save_note(&toggled, None) {
        return Err(error(format!("could not write {}", note.path())));
    }
    let text = b
        .note_body()
        .split('\n')
        .nth(line as usize - 1)
        .unwrap_or_default()
        .to_string();
    let path = b.current_path();
    let mut done = Done::change(
        json!({"action": "toggle", "path": path, "line": line, "text": text}),
        text.clone(),
    );
    done.summary = format!("Line {line} of {path}: {text}");
    Ok(done)
}

/// The vault-relative path of an attachment of the open note's folder.
fn attachment_path(b: &Backend, name: &str) -> String {
    join_path(b.current_folder(), &format!("attachments/{name}"))
}

fn attach(b: &mut Backend, a: &Args) -> Result<Done, CliError> {
    let note = resolve_and_open(b, &a.positional[0])?;
    let added = b.add_attachment(&a.positional[1]).map_err(refused)?;
    let old = b.note_body();
    let newline = if old.is_empty() || old.ends_with('\n') {
        ""
    } else {
        "\n"
    };
    let body = format!("{old}{newline}{}\n", added.link);
    if !b.save_note(&body, None) {
        let _ = std::fs::remove_file(&added.path);
        return Err(error(format!("could not write {}", note.path())));
    }
    let path = b.current_path();
    Ok(Done::change(
        json!({"action": "attach", "path": path, "file": attachment_path(b, &added.name), "link": added.link}),
        format!("Attached {} to {path}", added.name),
    ))
}

fn detach(b: &mut Backend, a: &Args) -> Result<Done, CliError> {
    let note = resolve_and_open(b, &a.positional[0])?;
    let path = note.path();
    if !b.read_only_reason().is_empty() {
        return Err(failure(
            "read_only",
            EXIT_ERROR,
            format!("{path} is read-only here: this note {}", b.read_only_reason()),
        )
        .hint("Remove the attachment in Apple Notes; the change still syncs here."));
    }
    let name = &a.positional[1];
    let names: Vec<String> = b
        .note_attachments()
        .iter()
        .map(|attachment| attachment.name.clone())
        .collect();
    let old = b.note_body().to_string();
    let body = crate::attachments::without_attachment_link(&old, name);
    if !names.contains(name) || body == old || b.removed_attachments(&body) != [name.as_str()] {
        return Err(failure(
            "not_found",
            EXIT_ERROR,
            format!("{path} has no attachment named \"{name}\""),
        )
        .hint(if names.is_empty() {
            "The note has no attachments.".to_string()
        } else {
            format!("Its attachments: {}.", names.join(", "))
        }));
    }
    confirm(
        a,
        &format!("Remove the attachment {name} from {path}? Once committed, it will be gone on all your devices."),
    )?;
    if !b.save_note(&body, None) {
        return Err(error(format!("could not write {path}")));
    }
    let path = b.current_path();
    Ok(Done::change(
        json!({"action": "detach", "path": path, "file": attachment_path(b, name)}),
        format!("Removed the attachment {name} from {path}"),
    ))
}

fn resolve(b: &mut Backend, a: &Args) -> Result<Done, CliError> {
    let (all, choices) = (a.value("--all"), a.value("--choices"));
    if all.is_some() == choices.is_some() {
        return Err(usage_error(
            "resolve needs --keep local|remote|both or --choices C1,C2,...",
        ));
    }
    let note = resolve_and_open(b, &a.positional[0])?;
    let path = note.path();
    if b.note_conflicts_unreadable() {
        return Err(failure(
            "conflicts_unreadable",
            EXIT_ERROR,
            format!("{path} has conflict markers the version picker cannot read"),
        )
        .hint("Use `icloud notes recover NOTE --strip` (keep every line) or --synced (the last synced text)."));
    }
    let blocks = b.note_conflicts().len();
    if blocks == 0 {
        return Err(failure(
            "no_conflicts",
            EXIT_ERROR,
            format!("{path} has no conflict to resolve"),
        ));
    }
    let picked: Vec<String> = match (all, choices) {
        (Some(all), _) => vec![all.trim().to_string(); blocks],
        (None, choices) => {
            let given = choices
                .unwrap_or_default()
                .split(',')
                .filter(|choice| !choice.is_empty());
            given.map(|choice| choice.trim().to_string()).collect()
        }
    };
    if let Some(choice) = picked
        .iter()
        .find(|c| !matches!(c.as_str(), "local" | "remote" | "both"))
    {
        return Err(usage_error(format!(
            "a choice is local, remote or both, not \"{choice}\""
        )));
    }
    if picked.len() != blocks {
        return Err(failure(
            "choices_mismatch",
            EXIT_ERROR,
            format!(
                "{path} has {blocks} conflict blocks, and {} choices were given",
                picked.len()
            ),
        )
        .hint("`icloud notes show NOTE --json` lists the blocks."));
    }
    b.resolve_conflicts(&picked).map_err(refused)?;
    let path = b.current_path();
    Ok(Done::change(
        json!({"action": "resolve", "path": path, "choices": picked}),
        format!("Resolved {blocks} conflict block(s) in {path}"),
    ))
}

fn recover(b: &mut Backend, a: &Args) -> Result<Done, CliError> {
    if a.has("--strip") == a.has("--synced") {
        return Err(usage_error("recover needs --strip or --synced"));
    }
    let how = if a.has("--strip") { "strip" } else { "synced" };
    resolve_and_open(b, &a.positional[0])?;
    let recovered = b.recover_conflicted_note(how).map_err(refused)?;
    Ok(Done::change(
        json!({
            "action": "recover",
            "path": b.current_path(),
            "how": how,
            "backup": recovered.backup.display().to_string(),
            "message": recovered.message,
        }),
        recovered.message,
    ))
}

fn export_pdf(b: &mut Backend, a: &Args, render: Render) -> Result<Done, CliError> {
    let note = resolve_and_open(b, &a.positional[0])?;
    let pdf = b.export_pdf(render).map_err(refused)?.display().to_string();
    let data = json!({"action": "export-pdf", "path": note.path(), "pdf": pdf});
    Ok(Done::new(data, pdf.clone(), pdf))
}

fn new_folder(b: &mut Backend, a: &Args) -> Result<Done, CliError> {
    let parent = match a.value("--in") {
        Some(parent) => resolve_folder(b, parent)?,
        None => String::new(),
    };
    if parent == UNFILED {
        return Err(failure(
            "default_folder",
            EXIT_ERROR,
            "no folder can be made inside Notes; leave out --in to make it at the top",
        ));
    }
    let name = Backend::clean_name(&a.positional[0]);
    if name.is_empty() {
        return Err(usage_error("the folder name is empty"));
    }
    let reason = Backend::unsynced_name_reason(&name, true);
    if !reason.is_empty() {
        return Err(usage_error(reason));
    }
    let folder = join_path(&parent, &name);
    if b.folders().contains(&folder) {
        return Err(failure(
            "exists",
            EXIT_ERROR,
            format!("folder \"{folder}\" already exists"),
        ));
    }
    b.set_current_folder(&parent);
    b.new_folder(&name);
    if !b.folders().contains(&folder) {
        return Err(error(format!("could not create folder \"{folder}\"")));
    }
    Ok(Done::change(
        json!({"action": "new-folder", "folder": folder}),
        format!("Created folder {folder}"),
    ))
}

fn rename_folder(b: &mut Backend, a: &Args) -> Result<Done, CliError> {
    let folder = resolve_folder(b, &a.positional[0])?;
    b.set_current_folder(&folder);
    b.rename_current_folder(&a.positional[1]).map_err(refused)?;
    let renamed = b.current_folder();
    Ok(Done::change(
        json!({"action": "rename-folder", "folder": renamed, "from": folder}),
        format!("Renamed folder {folder} to {renamed}"),
    ))
}

fn delete_folder(b: &mut Backend, a: &Args) -> Result<Done, CliError> {
    let folder = resolve_folder(b, &a.positional[0])?;
    if folder.is_empty() {
        return Err(error("All Notes cannot be deleted."));
    }
    if folder == UNFILED {
        return Err(failure("default_folder", EXIT_ERROR, "Notes cannot be deleted."));
    }
    let count = b.folder_note_counts().get(&folder).copied().unwrap_or(0);
    confirm(
        a,
        &format!(
            "Move \"{folder}\" and its {count} note(s) to the trash? Once committed, the notes go to Recently \
             Deleted in iCloud."
        ),
    )?;
    b.set_current_folder(&folder);
    b.delete_current_folder().map_err(refused)?;
    Ok(Done::change(
        json!({"action": "delete-folder", "folder": folder}),
        format!("Moved folder {folder} to the trash"),
    ))
}

/// Runs the engine's `command` (`commit` or `check`), which takes no vault
/// lock: its data.
fn engine_answer(b: &Backend, command: &str, args: Vec<String>) -> Result<Map<String, Value>, CliError> {
    left_failure(b.vault())?;
    let tool = need_sync_tool(b)?;
    let all = ["--quiet".to_string(), command.to_string()].into_iter().chain(args);
    engine::answer(&tool, &all.collect::<Vec<_>>(), b.vault().path()).map_err(|error| {
        let said = |key: &str| error.get(key).and_then(Value::as_str).unwrap_or_default();
        if said("code").is_empty() {
            failure(
                "error",
                EXIT_ERROR,
                format!("icloud-notes-sync {command} failed, and gave no reason"),
            )
        } else {
            hinted(failure(said("code"), EXIT_ERROR, said("message")), said("hint"))
        }
    })
}

fn file_args(files: Vec<String>) -> Vec<String> {
    files.into_iter().flat_map(|file| ["--file".into(), file]).collect()
}

fn local_change_to_uncommitted(change: &icloud_notes_sync::cmd::push::LocalChange) -> Uncommitted {
    use icloud_notes_sync::cmd::plan::PlanEntryKind;
    let kind = match change.kind {
        PlanEntryKind::Create => "create",
        PlanEntryKind::CreateFolder => "createFolder",
        PlanEntryKind::RenameFolder => "renameFolder",
        PlanEntryKind::DeleteFolder => "deleteFolder",
        PlanEntryKind::Update => "update",
        PlanEntryKind::Delete => "delete",
        PlanEntryKind::Move => "move",
        PlanEntryKind::Rename => "rename",
    };
    Uncommitted {
        kind: kind.to_string(),
        file: change.file.clone(),
        previous_file: change.previous_file.clone().unwrap_or_default(),
    }
}

/// What is not committed, and what is but has not reached iCloud yet.
fn waiting(b: &Backend) -> Result<(Vec<Uncommitted>, Vec<Uncommitted>), CliError> {
    if matches!(b.engine(), Some(SyncEngine::Builtin))
        && !icloud_notes_sync::vault::state::is_legacy_state_dir(b.vault().path())
    {
        left_failure(b.vault())?;
        let options = icloud_notes_sync::cmd::commit::CommitOptions {
            message: None,
            files: Vec::new(),
            allow_deletes: false,
            dry_run: true,
        };
        let r = icloud_notes_sync::cmd::commit::run_commit(b.vault().path(), &options).map_err(CliError::from)?;
        return Ok((
            r.committed.iter().map(local_change_to_uncommitted).collect(),
            r.unsent.iter().map(local_change_to_uncommitted).collect(),
        ));
    }
    let preview = engine_answer(b, "commit", vec!["--dry-run".into()])?;
    Ok((
        Uncommitted::list(preview.get("committed")),
        Uncommitted::list(preview.get("unsent")),
    ))
}

fn changes_json(changes: &[Uncommitted]) -> Value {
    let change = |c: &Uncommitted| {
        let mut change = json!({"kind": c.kind, "file": c.file});
        if !c.previous_file.is_empty() {
            change["previousFile"] = json!(c.previous_file);
        }
        change
    };
    Value::Array(changes.iter().map(change).collect())
}

/// What of a commit cannot go to iCloud as it is: what the engine did not
/// commit for it, and what the sync after it found.
fn cannot_go(commit: &Map<String, Value>, not_sent: &[NotSent]) -> Vec<NotSent> {
    let entries = commit.get("refused").cloned().unwrap_or_default();
    let mut refused = NotSent::list(&json!({ "entries": entries }));
    let mut sent = Uncommitted::list(commit.get("committed"));
    if sent.is_empty() {
        sent = Uncommitted::list(commit.get("unsent")); // tried again
    }
    for change in not_sent.iter().filter(|n| sent.iter().any(|c| c.file == n.file)) {
        if !refused.iter().any(|r| r.file == change.file) {
            refused.push(change.clone());
        }
    }
    refused
}

fn refused_json(refused: &[NotSent]) -> Value {
    let change = |n: &NotSent| json!({"file": n.file, "resolution": n.resolution, "reason": n.reason});
    Value::Array(refused.iter().map(change).collect())
}

/// Says so, and fails for it: what was asked for is not all done.
fn say_refused(done: &mut Done, refused: &[NotSent]) {
    if refused.is_empty() {
        return;
    }
    for n in refused {
        done.text += &format!("\nCannot go to iCloud: {} ({})", n.file, n.reason);
    }
    done.summary += &format!("; {} cannot go to iCloud", plural(refused.len(), "change", "changes"));
    done.exit = EXIT_ERROR;
}

/// Says what of the text just written Apple Notes cannot hold, while it is
/// still at hand.
fn say_problems(b: &mut Backend, done: &mut Done) {
    let Ok(mut found) = engine_answer(b, "check", file_args(vec![b.current_path()])) else {
        return; // the commit says so
    };
    let problems = found.remove("problems").unwrap_or_else(|| json!([]));
    let list = problems.as_array().map(Vec::as_slice).unwrap_or_default();
    if !list.is_empty() {
        done.text += "\nApple Notes cannot hold all of it:";
        done.summary += &format!("; {} Apple Notes cannot hold", plural(list.len(), "thing", "things"));
    }
    for problem in list {
        let said = |key: &str| problem.get(key).and_then(Value::as_str).unwrap_or_default();
        let line = problem.get("line").and_then(Value::as_u64);
        done.text += "\n  ";
        done.text += &line.map_or_else(String::new, |line| format!("line {line} (\"{}\"): ", said("text")));
        done.text += said("problem");
        if !said("instead").is_empty() {
            done.text += &format!(" - {}", said("instead"));
        }
    }
    done.json["problems"] = problems;
}

fn not_committed(changes: &[Uncommitted]) -> String {
    let files: Vec<&str> = changes.iter().map(|c| c.file.as_str()).collect();
    format!("Not committed (`icloud notes commit`): {}", files.join(", "))
}

/// `commit`'s NOTE as the engine names it: a note, a folder, or either when
/// it is gone from here and that is the change.
fn changed_path(b: &mut Backend, arg: &str) -> Result<String, CliError> {
    if arg == "." {
        return Ok(arg.into());
    }
    let unknown = match resolve_note(b, arg) {
        Ok(note) => return Ok(note.path()),
        Err(f) if f.code == "not_found" => f,
        Err(f) => return Err(f),
    };
    let want = arg.trim_start_matches("./").trim_end_matches('/');
    if b.folders().iter().any(|folder| folder == want) {
        return Ok(want.into());
    }
    let (changes, _) = waiting(b)?;
    let gone = |path: &str| path == want || path.strip_suffix(".md") == Some(want);
    let named = changes
        .iter()
        .flat_map(|c| [&c.file, &c.previous_file])
        .find(|path| gone(path));
    named.cloned().ok_or(unknown)
}

/// `check`: what in the changes here Apple Notes cannot hold.
fn check(b: &mut Backend, a: &Args) -> Result<u8, CliError> {
    let files: Result<Vec<String>, CliError> = a.positional.iter().map(|note| changed_path(b, note)).collect();
    let args = file_args(files?);
    let args: Vec<&str> = std::iter::once("check")
        .chain(args.iter().map(String::as_str))
        .collect();
    Ok(exec_engine(b, a, &args))
}

/// `commit`: what changed here is for iCloud, with the reason. The engine
/// records it, also while the Notes window holds the vault's lock; then it is
/// sent by a sync here, or by whoever holds the lock.
fn commit(b: &mut Backend, a: &Args) -> Result<u8, CliError> {
    let files: Result<Vec<String>, CliError> = a.positional.iter().map(|note| changed_path(b, note)).collect();
    let mut args = file_args(files?);
    if let Some(message) = a.value("--message") {
        args.extend(["--message".into(), message.into()]);
    }
    for switch in ["--yes", "--dry-run"] {
        if a.has(switch) {
            args.push(switch.into());
        }
    }
    if a.has("--dry-run") {
        let args: Vec<&str> = std::iter::once("commit")
            .chain(args.iter().map(String::as_str))
            .collect();
        return Ok(exec_engine(b, a, &args));
    }
    let mut data = engine_answer(b, "commit", args)?;
    let committed = Uncommitted::list(data.get("committed"));
    let mut summary = if committed.is_empty() {
        "Nothing to commit".to_string()
    } else {
        let message = data.get("message").and_then(Value::as_str).unwrap_or_default();
        format!("Committed {}: {message}", plural(committed.len(), "change", "changes"))
    };
    let mut text = vec![summary.clone()];
    let mut not_sent = Vec::new();
    let left = Uncommitted::list(data.get("uncommitted"));
    if !left.is_empty() {
        text.push(not_committed(&left));
    }
    let mut failed = None;
    if !Uncommitted::list(data.get("unsent")).is_empty() {
        match take_lock(b, a) {
            Ok(()) => {
                let sync = run_sync(b, "sync");
                not_sent = sync.not_sent;
                match sync.failure {
                    None => {
                        notify::clear(b.vault().path());
                        summary += "; synced";
                        data.insert("sync".into(), Value::Object(sync.json.unwrap_or_default()));
                    }
                    Some(mut f) => {
                        f.message = format!("committed here, but not synced: {}", f.message);
                        summary += "; not synced";
                        data.insert("sync".into(), with_error(sync.json, &f));
                        failed = Some(f);
                    }
                }
                text.push(sync.text);
            }
            // Whoever holds the vault syncs it: the window, or another sync.
            Err(f) if f.code == "vault_busy" => {
                summary += "; the next sync sends it";
                text.push(format!(
                    "{} holds the notes, and its next sync sends this.",
                    b.lock_holder()
                ));
            }
            Err(f) => return Err(f),
        }
    }
    let refused = cannot_go(&data, &not_sent);
    data.insert("refused".into(), refused_json(&refused));
    data.remove("unsent"); // as it was before the sync
    let mut done = Done::new(Value::Object(data), text.join("\n"), summary);
    done.count = Some(committed.len());
    done.ids = Some(committed.into_iter().map(|c| c.file).collect());
    say_refused(&mut done, &refused);
    if let Some(f) = &failed {
        done.exit = f.exit;
    }
    Ok(print_result_with(&done, failed.as_ref(), a.mode))
}

fn sync_command(b: &mut Backend, a: &Args, what: &str) -> Result<u8, CliError> {
    left_failure(b.vault())?;
    if what == "clone" {
        if b.vault().cloned() {
            return Err(failure(
                "already_cloned",
                EXIT_ERROR,
                format!("{} is already cloned", b.vault().root()),
            )
            .hint("Run `icloud notes sync --only pull` to fetch what changed."));
        }
        let _ = std::fs::create_dir_all(b.vault().path());
    } else {
        need_cloned(b.vault())?;
    }
    need_sync_tool(b)?;
    take_lock(b, a)?;
    let sync = run_sync(b, what);
    if what == "sync" && sync.failure.is_none() {
        notify::clear(b.vault().path());
    }
    let (json, failure) = match (sync.json, sync.failure) {
        (None, Some(f)) => return Err(f),
        (json, failure) => (json, failure),
    };
    // It ran: its result (the runs and the log) whether or not it worked,
    // with the failure in it and its exit code.
    let left: Vec<Uncommitted> = b.uncommitted().into_iter().cloned().collect();
    let mut json = json;
    let mut text = sync.text;
    if what == "sync" && !left.is_empty() {
        if let Some(json) = &mut json {
            json.insert("uncommitted".into(), changes_json(&left));
        }
        text += &format!("\n{}", not_committed(&left));
    }
    let runs = json
        .as_ref()
        .and_then(|json| json.get("runs")?.as_array())
        .map_or(0, Vec::len);
    let mut done = match &failure {
        Some(f) => Done::new(with_error(json, f), text, format!("{what} failed: {}", f.message)),
        None => Done::new(Value::Object(json.unwrap_or_default()), text, format!("{what} done")),
    };
    done.count = Some(runs);
    if let Some(f) = &failure {
        done.exit = f.exit;
    }
    Ok(print_result_with(&done, failure.as_ref(), a.mode))
}

/// What lays out a PDF (the app's binary has one): the note's Markdown, and
/// the file to write.
pub type Render<'a> = &'a dyn Fn(&str, &Path) -> io::Result<()>;

fn run_command(a: &Args, spec: &Spec, render: Option<Render>) -> Result<Ran, CliError> {
    let named = match a.value("--vault") {
        Some(vault) if vault.trim().is_empty() => return Err(usage_error("--vault needs a directory")),
        named => named,
    };
    let cmd = spec.name;
    // The page is laid out by the app's binary, which runs the whole command.
    let render = match render {
        Some(render) => render,
        None if cmd == "export-pdf" => return Ok(Ran::NeedsApp),
        None => &no_page,
    };
    run_vault_command(a, cmd, named, render)
}

/// What no command but `export-pdf` calls.
fn no_page(_: &str, _: &Path) -> io::Result<()> {
    Err(io::Error::other("no page to lay out"))
}

/// The command `cmd`, on the vault `named` (else the default one).
fn run_vault_command(a: &Args, cmd: &str, named: Option<&str>, render: Render) -> Result<Ran, CliError> {
    let mut backend = Backend::new(Vault::locate(named), Role::Cli);
    let b = &mut backend;
    let exit = |code: u8| Ok(Ran::Exit(code));

    if cmd == "status" {
        return exit(print_result(&status(b), a.mode));
    }
    if matches!(cmd, "sync" | "pull" | "clone") || (cmd == "push" && !a.has("--dry-run")) {
        return exit(sync_command(b, a, cmd)?);
    }
    // the engine's own leave: it asks, syncs once more, and hands the vault over
    if cmd == "leave" {
        let root = b.vault().root().to_string();
        let yes: &[&str] = if a.has("--yes") { &["--yes"] } else { &[] };
        return exit(exec_engine(b, a, &[&["leave", &root], yes].concat()));
    }
    need_cloned(b.vault())?;
    if matches!(cmd, "check" | "commit" | "push" | "history" | "diff" | "restore") {
        left_failure(b.vault())?;
    }
    if cmd == "check" {
        return exit(check(b, a)?);
    }
    if cmd == "commit" {
        return exit(commit(b, a)?);
    }

    // icloud-notes-sync's own commands, on a resolved note.
    if cmd == "push" {
        return exit(exec_engine(b, a, &["push", "--dry-run", "--committed"]));
    }
    if matches!(cmd, "history" | "diff" | "restore") {
        let path = resolve_note(b, &a.positional[0])?.path();
        if cmd == "restore" {
            confirm(
                a,
                &format!("Throw away the local edits to \"{path}\" and go back to the last synced copy?"),
            )?;
        }
        let mut args = vec![cmd];
        if cmd == "history" && a.has("--records") {
            args.push("--records");
        }
        args.push("--");
        args.push(path.as_str());
        if cmd == "diff" {
            args.push(&a.positional[1]);
        }
        return exit(exec_engine(b, a, &args));
    }

    // Reading needs no lock.
    let read_only = match cmd {
        "folders" => Some(folders(b, a)),
        "list" => Some(list(b, a)),
        "read" => Some(read(b, a)),
        "search" => Some(search(b, a)),
        _ => None,
    };
    if let Some(result) = read_only {
        return exit(print_result(&result?, a.mode));
    }

    // Changing the vault: under its lock, so no sync runs meanwhile.
    take_lock(b, a)?;
    b.refresh();
    let result = match cmd {
        "new" => new_note(b, a),
        "write" => write(b, a),
        "rename" => rename(b, a),
        "move" => move_note(b, a),
        "delete" => delete_note(b, a),
        "toggle" => toggle(b, a),
        "attach" => attach(b, a),
        "detach" => detach(b, a),
        "resolve" => resolve(b, a),
        "recover" => recover(b, a),
        "new-folder" => new_folder(b, a),
        "rename-folder" => rename_folder(b, a),
        "delete-folder" => delete_folder(b, a),
        "export-pdf" => export_pdf(b, a, render),
        // A command of the table that nothing above runs.
        other => Err(usage_error(format!("unknown command \"{other}\""))),
    };
    exit(finish(b, a, result))
}

/// An argument as text: each byte that is not UTF-8 as one U+FFFD.
pub fn argument(arg: &OsStr) -> String {
    files::utf8_lossy(arg.as_bytes())
}

/// Whether `arg`, the first argument the window's binary is handed, starts a command's words (as `icloud notes
/// export` hands it them) rather than the window.
pub fn is_cli_invocation(arg: &str) -> bool {
    const STARTS: [&str; 7] = ["help", "-h", "--help", "-V", "--version", "--vault", "--wait"];
    STARTS.contains(&arg)
        || OUTPUT_FLAGS.contains(&arg)
        || arg.starts_with("--vault=")
        || arg.starts_with("--wait=")
        || help::find(arg).is_some()
}

/// A note's id as `list`, `search` and `read` give it, and as a line of
/// `GHOST_SOURCES` records it: its path in the vault, with its `.md`
/// (`Groceries.md`, `Trips/Kyoto.md`). One argument that is no option and stays in the
/// vault: no `.` or `..` step, no hidden name, one line. What `open` hands
/// the window is held to this, by the command and by the window again.
pub fn note_id(id: &str) -> bool {
    id.len() <= 4096
        && id.len() > ".md".len()
        && files::ends_with_md(id)
        && !id.starts_with('-')
        && !id.chars().any(char::is_control)
        && id.split('/').all(|step| !step.is_empty() && !step.starts_with('.'))
}

/// What follows `open` (`argv` from that word on): nothing, which is the
/// window as it is, or one note's id ([`note_id`]) of a note that is in the
/// vault, which is the window at that note. Anything else opens nothing: it
/// is reported here, as a command's failure is, and this is its exit code.
/// The output flags are no id and are left out, as before.
pub fn open_request(argv: &[String], vault: Option<&str>) -> Result<Option<String>, u8> {
    let mode = scan_output_flags(argv).mode();
    let rest: Vec<&String> = argv
        .iter()
        .skip(1)
        .filter(|arg| !OUTPUT_FLAGS.contains(&arg.as_str()))
        .collect();
    let id = match rest.as_slice() {
        [] => return Ok(None),
        [id] if note_id(id) => id.as_str(),
        [id] => {
            let f = failure("usage", EXIT_ERROR, format!("{id:?} is not a note's id"))
                .hint("open takes a note's path in the vault as `icloud notes list` gives it: Groceries.md");
            return Err(report(&f, mode));
        }
        _ => return Err(report(&usage_error("open takes one note's id, or nothing"), mode)),
    };
    if !Vault::locate(vault).path().join(id).is_file() {
        let f = failure("not_found", EXIT_ERROR, format!("no note {id}"))
            .hint("`icloud notes list` gives the notes' paths");
        return Err(report(&f, mode));
    }
    Ok(Some(id.to_owned()))
}

/// Compact local Notes status and most recently modified notes for `icloud bar`:
/// scans the vault once with in-process `vault-info`, never touches `icloud-sessiond`,
/// and skips `commit --dry-run` (uncommitted/unsent counts are not shown in the bar).
pub fn bar_snapshot(limit: usize) -> (Value, Value) {
    let mut b = Backend::new(Vault::locate(None), Role::Cli);
    let (cloned, left) = (b.vault().cloned(), b.vault().left_icloud());
    let mut count = 0usize;
    let mut conflicts = 0usize;
    let mut recent = Vec::new();
    if cloned || left {
        let notes = b.notes();
        count = notes.len();
        for (idx, file) in notes.iter().enumerate() {
            if b.note_flags(file).contains(&"conflict") {
                conflicts += 1;
            }
            if idx < limit {
                let details = b.note_details(file);
                recent.push(json!({
                    "path": file,
                    "title": details.title,
                    "modified_ms": details.modified_ms,
                }));
            }
        }
    }
    let last_sync = if !left && cloned { b.last_sync() } else { None };
    let last_sync_iso = last_sync.as_ref().and_then(|s| s.last_ok_ms()).map(iso);
    let problem = last_sync.as_ref().and_then(|s| s.problem());
    let status = json!({
        "cloned": cloned,
        "left_icloud": left,
        "sync_tool": b.engine().is_some(),
        "notes": count,
        "conflicts": conflicts,
        "last_sync": last_sync_iso,
        "problem": problem.as_ref().map(|p| json!({"code": p.code, "message": p.message})),
    });
    (status, Value::Array(recent))
}

/// Runs the command line on `argv` (without the program's name).
/// `export-pdf` is not run here ([`Ran::NeedsApp`]).
pub fn run(argv: &[String]) -> Ran {
    run_with(argv, None)
}

/// The command line as the app's binary runs it, `export-pdf` included:
/// `render` lays out its page.
pub fn run_in_app(argv: &[String], render: Render) -> u8 {
    match run_with(argv, Some(render)) {
        Ran::Exit(code) => code,
        Ran::NeedsApp => EXIT_ERROR,
    }
}

fn run_with(argv: &[String], render: Option<Render>) -> Ran {
    let a = match parse_args(argv) {
        Ok(a) => a,
        // The output mode, also for a usage error found before parsing ended.
        Err(f) => return Ran::Exit(report(&f, scan_output_flags(argv).mode())),
    };
    let fail = |f: CliError| Ran::Exit(report(&f, a.mode));
    if a.command.is_empty() {
        return fail(usage_error("no command given"));
    }
    let Some(spec) = help::find(&a.command) else {
        return fail(usage_error(format!("unknown command \"{}\"", a.command)));
    };
    match check_args(spec, &a).and_then(|()| run_command(&a, spec, render)) {
        Ok(ran) => ran,
        Err(f) => fail(f),
    }
}

/// A command the app's binary was needed for could not be handed to it:
/// the failure, in the output mode `argv` asks for.
pub fn report_no_app(argv: &[String], app: &Path, why: &io::Error) -> u8 {
    let mode = parse_args(argv).map_or_else(|_| scan_output_flags(argv).mode(), |a| a.mode);
    let f = error(format!(
        "the Notes app is needed to lay out a PDF, and {} did not run: {}",
        app.display(),
        os_error_text(why)
    ))
    .hint("Reinstall icloud-notes: sudo pacman -S icloud-notes");
    report(&f, mode)
}

/// `icloud notes background`: what the systemd user timer runs every minute
/// while Notes is closed: the engine's step (`icloud-notes-sync
/// background`), which syncs every 15 minutes and within about a minute of a
/// local change (an editor's, an agent's) to push, and otherwise does
/// nothing. The decision is the engine's (notes-sync/src/cmd/background.rs);
/// the window runs the same step while it is open. Once it syncs, the `sync`
/// command's path through the backend (conflict handling, reporting a
/// refused session to icloud-session, the one retry).
///
/// It never waits for the lock and does nothing (0) when there is no vault
/// or the window or another sync holds the vault's lock; a due sync with
/// nobody signed in to icloud-session (or it unknown) is a one-line skip
/// (0). Returns 0 once both halves worked (or nothing was due), non-zero
/// when either failed or the engine is missing. What it did is printed; a
/// minute with nothing to do prints nothing.
pub fn run_background_sync() -> u8 {
    let vault = Vault::locate(None);
    // Asked every minute until there is one: nothing to say.
    if !vault.cloned() {
        return EXIT_OK;
    }
    let root = vault.root().to_string();
    // Never waits for the lock: whoever holds it (the window, which runs
    // the same step itself, or another sync) syncs this vault already.
    // Acquire the lock and check due timestamps before constructing `Backend`
    // so idle ticks never spawn `vault-info` or scan every `.md` file.
    let mut lock = VaultLock::new(vault.lock_path());
    match lock.try_lock(&format!(
        "a background sync (icloud notes background, pid {})",
        std::process::id()
    )) {
        Taken::Locked => {}
        Taken::Busy => return EXIT_OK,
        Taken::Failed => {
            let message = format!(
                "Could not open the sync lock {}; not syncing.",
                vault.lock_path().display()
            );
            notify::report(
                vault.path(),
                notify::Outcome::Failed {
                    code: "vault_lock",
                    message: &message,
                },
                false,
            );
            out(&format!("{message}\n"));
            return EXIT_ERROR;
        }
    }
    if !background_is_due(
        &vault,
        icloud_session::time::now_ms(),
        i64::from(BACKGROUND_EVERY_SECS) * 1000,
    ) {
        return EXIT_OK;
    }
    let mut b = Backend::for_background(vault, lock);
    let sync = run_sync(&mut b, "background");
    match (&sync.json, &sync.failure) {
        // Nothing due: nothing to say.
        (None, None) => return EXIT_OK,
        // Nothing ran: signed out or the sign-in unknown is a skip (the
        // timer tries again), a missing engine an error.
        (None, Some(f)) => {
            let skip = f.code == "sign_in_required" || f.code == "session_service";
            let end = if skip {
                "; skipped.".to_string()
            } else {
                notify::report(
                    b.vault().path(),
                    notify::Outcome::Failed {
                        code: &f.code,
                        message: &f.message,
                    },
                    false,
                );
                format!(" ({})", f.hint.as_deref().unwrap_or_default())
            };
            out(&format!("{}{end}\n", f.message));
            return if skip { EXIT_OK } else { EXIT_ERROR };
        }
        // No network: one line, and a skip like signed out (the timer tries again).
        (Some(_), Some(f)) if f.code == "offline" || f.code == "network" => {
            out(&format!("{}; skipped, the next sync tries again.\n", f.message));
            return EXIT_OK;
        }
        _ => {}
    }
    let mut said = format!("{}\n", sync.text);
    let failed = match &sync.failure {
        Some(f) if f.code == "sign_in_required" => {
            said += "iCloud refused the sign-in; icloud-session was told. Sync paused until you sign in.\n";
            true
        }
        Some(f) if f.code == "session_rejected" => {
            let hint = f.hint.as_deref().unwrap_or_default();
            said += &format!("Apple refused the iCloud session icloud-session holds; sign in again ({hint}).\n");
            true
        }
        Some(f) => {
            notify::report(
                b.vault().path(),
                notify::Outcome::Failed {
                    code: &f.code,
                    message: &f.message,
                },
                false,
            );
            said += &format!("Sync failed for {root}.\n");
            true
        }
        None => {
            notify::report(b.vault().path(), notify::Outcome::Ok, false);
            said += &format!("Synced {root}.\n");
            false
        }
    };
    out(&said);
    if failed { EXIT_ERROR } else { EXIT_OK }
}

/// Offline check matching `notes-sync/src/cmd/background.rs::decide` plus
/// pending window edits in `edited-in-notes.json`: returns `false` only when
/// `background.json` shows a sync ran within `every_ms` (without clock
/// rollback), no newer `committed.json` awaits push, and no window edits wait
/// to be committed.
fn background_is_due(vault: &Vault, now_ms: i64, every_ms: i64) -> bool {
    if vault.left_icloud() {
        return true;
    }
    let state = vault.state_dir();
    if let Ok(Some(files)) = icloud_app::store::read_json::<Vec<String>>(&state.join("edited-in-notes.json"))
        && !files.is_empty()
    {
        return true;
    }
    let Some(last_run_ms) = std::fs::read(state.join("background.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .and_then(|v| v.get("lastRunMs")?.as_i64())
    else {
        return true;
    };
    if now_ms - last_run_ms >= every_ms || now_ms < last_run_ms {
        return true;
    }
    if let Ok(bytes) = std::fs::read(state.join("committed.json"))
        && let Ok(v) = serde_json::from_slice::<Value>(&bytes)
        && v.get("changes")
            .and_then(Value::as_object)
            .is_some_and(|c| !c.is_empty())
        && v.get("at").and_then(Value::as_i64).is_some_and(|at| at > last_run_ms)
    {
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::{background_is_due, note_id};
    use crate::vault::Vault;

    #[test]
    fn background_is_due_matches_cadence_commits_and_pending_edits() {
        let dir = icloud_session::temp::tempdir().unwrap();
        let state = dir.path().join(".icloud-notes");
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(state.join("state.json"), "{}").unwrap();
        let vault = Vault::at(dir.path().to_string_lossy());
        let now = 1_800_000_000_000_i64;
        let every = 900_000_i64;

        // No background.json -> due.
        assert!(background_is_due(&vault, now, every));

        // Recent run, no commits, no edits -> idle.
        std::fs::write(
            state.join("background.json"),
            format!(r#"{{"lastRunMs":{},"lastOk":true}}"#, now - 60_000),
        )
        .unwrap();
        assert!(!background_is_due(&vault, now, every));

        // Elapsed >= every -> due.
        assert!(background_is_due(&vault, now + every, every));

        // Clock rolled back (now < lastRunMs) -> due.
        assert!(background_is_due(&vault, now - 120_000, every));

        // Commit older than lastRunMs stays idle; commit newer than lastRunMs is due.
        std::fs::write(
            state.join("committed.json"),
            format!(r#"{{"at":{},"changes":{{"a":{{"file":"A.md"}}}}}}"#, now - 120_000),
        )
        .unwrap();
        assert!(!background_is_due(&vault, now, every));
        std::fs::write(
            state.join("committed.json"),
            format!(r#"{{"at":{},"changes":{{"a":{{"file":"A.md"}}}}}}"#, now - 1_000),
        )
        .unwrap();
        assert!(background_is_due(&vault, now, every));
        std::fs::remove_file(state.join("committed.json")).unwrap();

        // Pending window edits force a commit even when background.json is fresh.
        std::fs::write(state.join("edited-in-notes.json"), r#"["Notes/A.md"]"#).unwrap();
        assert!(background_is_due(&vault, now, every));
    }

    /// What `open` hands the window is a note's path in the vault, with its `.md`, and never an option or a
    /// path out of the vault.
    #[test]
    fn a_note_s_id_is_its_path_in_the_vault() {
        for id in [
            "Plan.md",
            "Groceries.md",
            "Notes/Groceries.MD",
            "Notes/Groceries.md",
            "Notes/Trips/Kyoto in spring.md",
            "Büro/Tee.md",
        ] {
            assert!(note_id(id), "{id}");
        }
        for id in [
            "",
            ".md",
            "Groceries",
            "Notes/Groceries",
            "-x.md",
            "--help",
            "/etc/passwd.md",
            "../outside.md",
            "Notes/../../outside.md",
            "./Plan.md",
            "Notes//Plan.md",
            ".icloud-notes/state.md",
            "Notes/.hidden.md",
            "Notes/Pl\nan.md",
        ] {
            assert!(!note_id(id), "{id:?}");
        }
    }
}
