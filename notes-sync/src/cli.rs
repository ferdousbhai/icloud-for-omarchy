//! The `icloud-notes-sync` CLI: clone, pull, push, status, restore, history,
//! diff (originally derived from icloud-md), plus `commit` (what the next sync
//! sends, and why; `cmd::commit`), `check` (what of it Apple Notes can't hold;
//! `cmd::check`), `sync` (push, then pull, in one run, for the
//! Notes app), `background` (a sync when one is due, what the Notes app runs
//! every minute; `cmd::background`) and `vault-info`.
//!
//! Can run either as the standalone `icloud-notes-sync` binary ([`main`]) or
//! directly in-process from `icloud` / `icloud-notes-app` ([`run_captured`],
//! [`run_passthrough`]) without spawning a child process or mutating the
//! process working directory.

use std::collections::HashSet;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{CommandFactory, Parser, Subcommand};
use icloud_session::output::{self, CliError, Flags, Mode, OutputFlags, Response};

use crate::cmd::lock::lock_vault_if_needed;
use crate::cmd::output::{error_json, usage_error};
use crate::cmd::plan::{PlanEntry, PlanEntryKind, PlanResolution, render_plan};
use crate::cmd::remote::DefaultConnector;
use crate::cmd::{
    self, NoProgress, NoticeLevel, SyncNotice, SyncProgress, background, check, clone, commit, diff, history, leave,
    pull, push, restore, status, sync, vault_info,
};
use crate::vault::commits::{self, Committed};
use crate::vault::gitlog;
use crate::vault::local::{display_path, find_vault_root};
use crate::vault::migrate::require_vault;
use crate::vault::state::is_legacy_state_dir;

#[derive(Parser)]
#[command(
    name = "icloud-notes-sync",
    about = "Sync iCloud Notes with a folder of Markdown files",
    after_help = "Output: text on a terminal; when piped (or with --json) the JSON envelope \
                  {\"ok\":true,\"data\",\"summary\",\"meta\"?} (clone, pull and push: their text report in \
                  meta.lines; diff: meta.text); --quiet prints only data (the command's result); \
                  --styled forces text; --count prints how many entries (status, push, pull changes, history, \
                  vault-info notes) and --ids-only their files (status, push, restore) or snapshot ids \
                  (history). The flags combine: ids-only > count > quiet > json > styled. In those machine \
                  modes stdout is one JSON document; status lines and progress (icloud-notes:progress:...) \
                  go to stderr too, and a failure is \
                  {\"ok\":false,\"error\":{\"code\",\"message\",\"hint\"?}} on the last line of stderr (text \
                  mode: error: and hint: lines on stderr); stdout holds only a result.\n\
                  Exit codes: 0 on success, 1 on any failure. The error's code says which: usage, \
                  ambiguous_tracked_file, already_cloned_directory, too_many_deletions (most of the vault's note \
                  files are gone, and commit --yes deletes the notes); sign_in_required, session_rejected \
                  (icloud auth sign-in); not_cloned_directory, account_mismatch, notes_unavailable, ... (not set \
                  up for this account); untracked_file, unknown_version_snapshot (not found); offline, network, \
                  session_service, keyring_unavailable, bad_response, cloudkit_request_failed (a service \
                  unavailable or failing). status, push --dry-run and diff \
                  report their changes in the result and exit 0.\n\
                  clone, pull, push, sync, restore and a background that syncs take the vault's lock, shared with the Notes app (icloud-notes); \
                  a busy lock is the error vault_busy.",
    version
)]
struct Cli {
    #[command(flatten)]
    out: OutputFlags,

    /// How long clone/pull/push/sync/restore wait for the vault's lock: default 30 when another run or a
    /// background sync holds it, none while the Notes window does
    #[arg(long, global = true, value_name = "SECS")]
    wait: Option<u64>,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Fetch all Notes into a fresh local directory
    Clone {
        directory: PathBuf,
        /// Carry each note's title in its file name rather than as the file's first line (a whole-vault choice made at clone time)
        #[arg(long)]
        filename_as_title: bool,
        /// Clone as this account (an Apple ID, or its dsid); must be the account icloud-session is signed in as
        #[arg(long, value_name = "appleId")]
        account: Option<String>,
    },
    /// Fetch changes since the last clone/pull (defaults to the current directory)
    Pull { directory: Option<PathBuf> },
    /// Reconcile local disk state up to iCloud (creates, updates, moves, deletes)
    Push {
        directory: Option<PathBuf>,
        /// Report what would be pushed without changing anything
        #[arg(long)]
        dry_run: bool,
        /// Delete the notes whose files are gone even when that is most of the vault (otherwise the error too_many_deletions)
        #[arg(long)]
        yes: bool,
        /// Send only what was committed (what the Notes app does)
        #[arg(long)]
        committed: bool,
    },
    /// Commit changes made here, with the reason for them: the next sync sends them
    #[command(
        after_help = "Talks to nobody, and needs no sign-in. What is committed goes to iCloud with the next \
                      push --committed, sync --committed or background; a file changed again before that waits for another commit. \
                      The history is a bare git repository, .icloud-notes/history.git in the vault: \
                      git -C VAULT/.icloud-notes/history.git log -p -- FILE.\n\
                      data is {\"message\", \"committed\", \"refused\", \"uncommitted\", \"unsent\", \"notices\"}: \
                      refused are the changes iCloud would not take as they are, with why, uncommitted the \
                      changes left out, and unsent all that is committed and not in iCloud yet. Deleting most of the vault is too_many_deletions without --yes."
    )]
    Commit {
        directory: Option<PathBuf>,
        /// Why; without it the commit says what changed
        #[arg(short, long)]
        message: Option<String>,
        /// Commit only this note or folder (repeatable); "." is the vault, and the default
        #[arg(long = "file", value_name = "PATH")]
        files: Vec<String>,
        /// Report what would be committed without changing anything
        #[arg(long)]
        dry_run: bool,
        /// Commit the deletion of most of the vault's notes
        #[arg(long)]
        yes: bool,
    },
    /// Say what in the changes made here Apple Notes can't hold, with the line of each
    #[command(
        after_help = "Reads the changes iCloud does not have yet, committed or not, as a push would. Talks to \
                      nobody, needs no sign-in and changes nothing.\n\
                      data is {\"checked\" (how many changes), \"problems\", \"notices\"}; a problem is {\"file\", \
                      \"line\" (from 1, without the ID block at the top of the file; null for the note as a whole), \
                      \"text\" (that line), \"problem\", \"instead\" (what to write there)}. Exit 1 when there is one."
    )]
    Check {
        directory: Option<PathBuf>,
        /// Read only this note or folder (repeatable); "." is the vault, and the default
        #[arg(long = "file", value_name = "PATH")]
        files: Vec<String>,
    },
    /// Push, then pull, in one run over one connection (what the Notes app does)
    #[command(
        after_help = "data is {\"push\": HALF, \"pull\": HALF or null, \"vault_info\": vault-info's \
                      answer or null, \"uncommitted\": the changes here that are not committed}, with --commit \
                      \"commit\": HALF too, even when a half failed; HALF is {\"ok\", \"exit_code\" (0 or 1), \"result\" (push's or \
                      pull's own data), \"lines\" (its human report)} or {\"ok\", \"exit_code\", \"error\" \
                      ({\"code\",\"message\",\"hint\"?})}. A failed half is reported only there: no separate error \
                      object. A push that ran but had a change refused (push_rejected) carries its result \
                      and lines as well as the error. The pull runs unless the push found the sign-in gone or iCloud out of reach (null \
                      then). Exit code: 0 when both halves worked, else 1; each failed half's error code says why."
    )]
    Sync {
        directory: Option<PathBuf>,
        /// As push --yes: delete the notes whose files are gone even when that is most of the vault
        #[arg(long)]
        yes: bool,
        /// As push --committed: send only what was committed
        #[arg(long)]
        committed: bool,
        /// Commit this note or folder first (repeatable; "." is the vault); implies --committed
        #[arg(long = "commit", value_name = "PATH")]
        commit: Vec<String>,
        /// Why, for --commit
        #[arg(short, long, requires = "commit")]
        message: Option<String>,
    },
    /// Preview exactly what the next push will do (requires signing in)
    Status { directory: Option<PathBuf> },
    /// Discard a tracked note's local edits, reverting it to the last synced copy
    Restore { file: String, directory: Option<PathBuf> },
    /// List a note's epoch timeline, newest first
    History {
        file: String,
        directory: Option<PathBuf>,
        /// Flat per-record snapshot listing instead of the epoch timeline
        #[arg(long)]
        records: bool,
    },
    /// What the Notes app reads from the vault's state: title mode, default folder, tracked notes (JSON, also in text mode)
    VaultInfo { directory: Option<PathBuf> },
    /// What the Notes app runs every minute: a sync when one is due or a commit waits, else nothing
    #[command(
        after_help = "Syncs (as sync --committed does) when the last sync is --every old or there was none, \
                      or sooner when something was committed since the last sync started. A \
                      commit a sync left behind (refused, or the sync failed) waits for the next due sync or a new \
                      commit. A due sync with nobody signed in to icloud-session, or icloud-session out of reach, is \
                      skipped and counts as a failed one. Every sync (this one or sync) is recorded in \
                      background.json beside the vault's state.\n\
                      data is {\"synced\", \"step\"} (step: due, changes, idle, signed_out or \
                      session_unavailable), \"uncommitted\" (the changes here that are not committed), plus sync's \"push\", \"pull\" and \"vault_info\" when it synced. Exit 0 \
                      when it did not sync, else sync's exit code; text mode prints nothing then."
    )]
    Background {
        directory: Option<PathBuf>,
        /// A sync is due once the last one is this old (the window asks for 60 while it is in front)
        #[arg(long, value_name = "SECS", default_value_t = background::DEFAULT_EVERY_SECS)]
        every: u64,
        /// Commit this note or folder first (repeatable; "." is the vault)
        #[arg(long = "commit", value_name = "PATH")]
        commit: Vec<String>,
        /// Why, for --commit
        #[arg(short, long, requires = "commit")]
        message: Option<String>,
    },
    /// Leave iCloud for Omacloud: a last sync, then Omacloud syncs the folder and nothing here talks to iCloud
    #[command(
        after_help = "Needs Omacloud installed, set up and syncing the vault's folder of home (omacloud_missing, \
                      omacloud_not_set_up, omacloud_folder_off, each with the command that fixes it; \
                      nothing changes). Then a sync as sync does (never deleting most of the vault); if it fails, \
                      nothing changes. Then the vault's state (.icloud-notes) moves to \
                      $XDG_DATA_HOME/icloud-notes/left-icloud-state/, the .nosync marker leaves the vault, and \
                      omacloud sync runs (a failure there is a warning). iCloud keeps its copy as it was. From \
                      then on clone, pull, push, sync, status, restore, history and diff refuse with left_icloud \
                      and background skips (step left). Asks on a terminal; otherwise needs --yes. Run \
                      again, it finishes a leave cut short.\n\
                      data is {\"folder\", \"left_at\" (seconds since the epoch), \"kept_state\", \
                      \"omacloud_synced\", \"already\"}."
    )]
    Leave {
        directory: Option<PathBuf>,
        /// Leave without asking
        #[arg(long)]
        yes: bool,
    },
    /// Diff two snapshots, or one snapshot against the current remote copy
    #[command(
        after_help = "<ref> is a snapshot id (diffed against the current remote copy) or <from>..<to> (two \
                            snapshot ids) - ids come from \"icloud notes history <file>\"."
    )]
    Diff {
        file: String,
        #[arg(name = "ref")]
        reference: String,
        directory: Option<PathBuf>,
    },
}

/// Machine-mode progress: one `icloud-notes:progress:...` line per event on
/// stderr (the prefix is what wrapping processes match).
struct MachineProgress {
    processed: usize,
    total: usize,
}

impl SyncProgress for MachineProgress {
    fn on_fetch_page(&mut self, records_so_far: usize) {
        eprintln!("icloud-notes:progress:fetch:{records_so_far}");
    }
    fn on_process_start(&mut self, total_records: usize) {
        self.total = total_records;
        eprintln!("icloud-notes:progress:process-start:{total_records}");
    }
    fn on_record_processed(&mut self) {
        self.processed += 1;
        eprintln!("icloud-notes:progress:process:{}/{}", self.processed, self.total);
    }
    fn on_process_complete(&mut self) {
        eprintln!("icloud-notes:progress:process-done");
    }
}

/// Captured output of an in-process run ([`run_captured`]).
#[derive(Debug, Default)]
pub struct Captured {
    pub exit_code: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// Standalone `icloud-notes-sync` binary entry point.
pub fn main() -> ExitCode {
    let cli = match output::parse::<Cli>() {
        Ok(cli) => cli,
        Err(code) => return ExitCode::from(code),
    };
    let mode = cli.out.mode();
    let mut stdout = io::stdout();
    let mut stderr = io::stderr();
    let code = execute(cli, mode, None, false, true, &mut stdout, &mut stderr);
    ExitCode::from(code)
}

/// Runs `icloud-notes-sync` in-process, writing directly to process stdout and
/// stderr while resolving relative paths against `base_dir` without mutating
/// the process working directory.
pub fn run_passthrough(args: &[String], base_dir: &Path) -> u8 {
    let mut stdout = io::stdout();
    let mut stderr = io::stderr();
    let cli = match parse_args(args, &mut stdout, &mut stderr) {
        Ok(cli) => cli,
        Err(code) => return code,
    };
    let mode = cli.out.mode();
    execute(cli, mode, Some(base_dir), false, true, &mut stdout, &mut stderr)
}

/// Runs `icloud-notes-sync` in-process and captures its stdout, stderr and exit
/// code in memory. When `already_locked` is true, the caller already holds the
/// vault's lock in this process.
pub fn run_captured(args: &[String], base_dir: &Path, already_locked: bool) -> Captured {
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let exit_code = match parse_args(args, &mut stdout, &mut stderr) {
        Ok(cli) => {
            let mode = cli.out.mode();
            i32::from(execute(
                cli,
                mode,
                Some(base_dir),
                already_locked,
                false,
                &mut stdout,
                &mut stderr,
            ))
        }
        Err(code) => i32::from(code),
    };
    Captured {
        exit_code,
        stdout,
        stderr,
    }
}

fn mode_from_slice(args: &[String]) -> Mode {
    let mut flags = Flags::default();
    for arg in args {
        if arg == "--" {
            break;
        }
        match arg.as_str() {
            "--json" => flags.json = true,
            "--styled" => flags.styled = true,
            "--quiet" => flags.quiet = true,
            "--ids-only" => flags.ids_only = true,
            "--count" => flags.count = true,
            _ => {}
        }
    }
    flags.mode()
}

fn parse_args(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> Result<Cli, u8> {
    let argv = std::iter::once("icloud-notes-sync").chain(args.iter().map(String::as_str));
    Cli::try_parse_from(argv).map_err(|e| {
        if !e.use_stderr() {
            let _ = write!(stdout, "{e}");
            return cmd::errors::EXIT_OK;
        }
        let mode = mode_from_slice(args);
        if !mode.is_machine() {
            let _ = write!(stderr, "{e}");
            return cmd::errors::EXIT_ERROR;
        }
        let err = usage_error(output::usage_message(&e));
        let _ = writeln!(stderr, "{}", err.render(mode));
        cmd::errors::EXIT_ERROR
    })
}

fn execute(
    cli: Cli,
    mode: Mode,
    base_dir: Option<&Path>,
    already_locked: bool,
    emit_progress: bool,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> u8 {
    let Some(command) = cli.command else {
        if !mode.is_machine() {
            let _ = writeln!(stderr, "{}", Cli::command().render_help());
        }
        let _ = writeln!(stderr, "{}", usage_error("no command given").render(mode));
        return cmd::errors::EXIT_ERROR;
    };

    let wait = cli.wait.map(std::time::Duration::from_secs);
    match run(
        command,
        mode,
        wait,
        base_dir,
        already_locked,
        emit_progress,
        stdout,
        stderr,
    ) {
        Ok(response) => response.write_to(mode, stdout, stderr),
        Err(error) => {
            let _ = writeln!(stderr, "{}", error.render(mode));
            cmd::errors::EXIT_ERROR
        }
    }
}

fn resolve_explicit_dir(dir: PathBuf, base_dir: Option<&Path>) -> PathBuf {
    if dir.is_absolute() {
        dir
    } else if let Some(base) = base_dir {
        base.join(dir)
    } else {
        dir
    }
}

/// An explicit directory wins; otherwise walk up from `base_dir` (or cwd) to
/// the vault, falling back to `base_dir` (or ".") so a not-cloned error names
/// where the caller stood.
fn resolve_target_dir(directory: Option<PathBuf>, base_dir: Option<&Path>) -> Result<PathBuf, cmd::Error> {
    if let Some(dir) = directory {
        return Ok(resolve_explicit_dir(dir, base_dir));
    }
    let start = base_dir.unwrap_or_else(|| Path::new("."));
    Ok(find_vault_root(start)?.unwrap_or_else(|| start.to_path_buf()))
}

/// One line of a human report, and whether it is a warning (stderr).
type Line = (bool, String);

/// The text-mode report: warnings go to stderr now (text mode only; in a
/// machine mode they are in the data's `notices`), the rest is returned for
/// stdout.
fn human(mode: Mode, lines: Vec<Line>, stderr: &mut dyn Write) -> String {
    let mut out = Vec::new();
    for (warn, line) in lines {
        if !warn {
            out.push(line);
        } else if mode == Mode::Human {
            let _ = writeln!(stderr, "{}", output::terminal_safe(&line));
        }
    }
    out.join("\n")
}

/// Every line of a human report, warnings included, for the envelope's
/// `meta.lines` (clone, pull, push): the Notes app runs them with `--json`, so
/// it gets the error code of a failure and still logs the text report.
fn report_lines(lines: &[Line]) -> Vec<String> {
    lines.iter().map(|(_, line)| line.clone()).collect()
}

fn notice_lines(notices: &[SyncNotice]) -> Vec<Line> {
    notices
        .iter()
        .map(|n| (n.level == NoticeLevel::Warn, n.message.clone()))
        .collect()
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// `clone`'s human report.
fn clone_lines(s: &clone::CloneSummary, directory: &Path) -> Vec<Line> {
    let mut lines = vec![(
        false,
        format!(
            "Cloned {} notes (plus {} shared with you) into {}, {} attachment(s) downloaded",
            s.written,
            s.written_shared,
            directory.display(),
            s.attachments_downloaded
        ),
    )];
    if s.written_unpublishable > 0 {
        lines.push((
            false,
            format!(
                "{} note(s) written read-only: which of their text their formatting is for can't be told",
                s.written_unpublishable
            ),
        ));
    }
    lines.push((
        false,
        format!(
            "Skipped: {} deleted, {} undecodable",
            s.skipped_deleted, s.skipped_undecodable
        ),
    ));
    lines.extend(notice_lines(&s.notices));
    lines
}

/// `pull`'s human report.
fn pull_lines(s: &pull::PullSummary, target: &Path) -> Vec<Line> {
    let mut lines: Vec<Line> = pull::render_pull_report(s, &|file| display_path(target, file))
        .into_iter()
        .map(|line| (false, line))
        .collect();
    if s.skipped_new_unsyncable > 0 {
        lines.push((
            false,
            format!("{} new unsyncable note(s) skipped", s.skipped_new_unsyncable),
        ));
    }
    if s.unshared_untracked > 0 {
        lines.push((
            false,
            format!(
                "{} shared note(s) no longer shared with you - removed here (a copy edited here is kept, not synced)",
                s.unshared_untracked
            ),
        ));
    }
    lines.extend(notice_lines(&s.notices));
    lines
}

fn pull_summary(s: &pull::PullSummary) -> String {
    if s.changes.is_empty() {
        pull::UP_TO_DATE.into()
    } else {
        format!(
            "Pulled {}: {} added, {} updated, {} merged, {} removed",
            plural(s.changes.len(), "change", "changes"),
            s.added,
            s.updated,
            s.merged,
            s.removed
        )
    }
}

/// `push`'s (and `push --dry-run`'s) human report.
fn push_lines(r: &push::PushResult, target: &Path) -> Vec<Line> {
    let mut lines = notice_lines(&r.notices);
    for entry in &r.entries {
        if let Some(outcome) = &entry.outcome {
            lines.push((false, outcome.message.clone()));
        }
    }
    if let Some(pushed) = r.pushed {
        // `pushed` counts folder changes too; name them apart.
        let folders = r
            .entries
            .iter()
            .filter(|e| {
                matches!(
                    e.entry.kind,
                    PlanEntryKind::CreateFolder | PlanEntryKind::RenameFolder | PlanEntryKind::DeleteFolder
                ) && e.entry.resolution == PlanResolution::Ready
                    && e.outcome.as_ref().is_some_and(|o| o.succeeded)
            })
            .count();
        let notes = pushed.saturating_sub(folders);
        let what = match (notes, folders) {
            (_, 0) => format!("{notes} note(s)"),
            (0, _) => format!("{folders} folder change(s)"),
            _ => format!("{notes} note(s) and {folders} folder change(s)"),
        };
        lines.push((false, format!("Pushed {what} from {}", target.display())));
    }
    let entries: Vec<_> = r.entries.iter().map(|e| e.entry.clone()).collect();
    let unchanged = r.dry_run.then_some(r.unchanged);
    lines.extend(plan_lines(&entries, unchanged, target));
    lines
}

/// The plan's listing: of what a push did, or (with the `unchanged` count)
/// the preview `status` and `push --dry-run` share.
fn plan_lines(entries: &[PlanEntry], unchanged: Option<usize>, target: &Path) -> Vec<Line> {
    render_plan(entries, &|file| display_path(target, file), unchanged)
        .into_iter()
        .map(|line| (false, line))
        .collect()
}

/// `commit`'s human report: what it took, what it could not, what is left.
fn commit_lines(r: &commit::CommitResult, target: &Path) -> Vec<Line> {
    let list = |title: &str, changes: &[push::LocalChange]| -> Vec<String> {
        let mut lines = Vec::new();
        if !changes.is_empty() {
            lines.push(format!("{title}:"));
            lines.extend(
                changes
                    .iter()
                    .map(|c| format!("  {}", gitlog::describe(std::slice::from_ref(c)))),
            );
        }
        lines
    };
    let mut lines = list("Committed", &r.committed);
    lines.extend(list("Not committed", &r.uncommitted));
    let mut lines: Vec<Line> = lines.into_iter().map(|line| (false, line)).collect();
    if !r.refused.is_empty() {
        lines.extend(plan_lines(&r.refused, None, target)); // which says so when there is nothing
    }
    lines
}

fn commit_summary(r: &commit::CommitResult, dry_run: bool) -> String {
    let changes = plural(r.committed.len(), "change", "changes");
    let mut summary = match (r.committed.is_empty(), dry_run) {
        (true, _) => "Nothing to commit".into(),
        (_, true) => format!("{changes} to commit: {}", r.message),
        _ => format!("Committed {changes}: {}", r.message),
    };
    if !r.refused.is_empty() {
        let refused = plural(r.refused.len(), "change", "changes");
        summary += &format!("; {refused} cannot go to iCloud");
    }
    summary
}

/// Each note with its problems under it.
fn check_lines(r: &check::CheckResult) -> Vec<String> {
    let mut lines = Vec::new();
    for note in r.problems.chunk_by(|a, b| a.file == b.file) {
        lines.push(format!("{}:", note[0].file));
        lines.extend(note.iter().map(|p| format!("  {}", p.problem)));
    }
    lines
}

fn check_summary(r: &check::CheckResult) -> String {
    if r.checked == 0 {
        return "Nothing to check: iCloud already has this as it is here".into();
    }
    let checked = plural(r.checked, "changed note", "changed notes");
    match r.problems.len() {
        0 => format!("{checked} checked: Apple Notes can hold them as they are"),
        n => format!(
            "{checked} checked: {} Apple Notes can't hold",
            plural(n, "thing", "things")
        ),
    }
}

fn preview_summary(changes: usize, unchanged: usize) -> String {
    format!(
        "{} to push, {unchanged} unchanged",
        plural(changes, "change", "changes")
    )
}

fn push_summary(r: &push::PushResult, target: &Path) -> String {
    match r.pushed {
        Some(pushed) => format!(
            "Pushed {} from {}",
            plural(pushed, "change", "changes"),
            target.display()
        ),
        None => preview_summary(r.entries.len(), r.unchanged),
    }
}

/// One half of `sync`'s data: `{ok, exit_code, result, lines}`, or `{ok,
/// exit_code, error}` when it failed.
/// A failed half's error is converted to its `CliError` once by the caller
/// (a sign-in error asks icloud-sessiond why, a D-Bus round trip).
fn sync_half_json<T: serde::Serialize>(
    half: &Result<&T, CliError>,
    lines: impl FnOnce(&T) -> Vec<Line>,
) -> serde_json::Value {
    match half {
        Ok(result) => serde_json::json!({
            "ok": true,
            "exit_code": cmd::errors::EXIT_OK,
            "result": result,
            "lines": lines(result).into_iter().map(|(_, line)| line).collect::<Vec<_>>(),
        }),
        Err(error) => serde_json::json!({
            "ok": false,
            "exit_code": error.exit,
            "error": error_json(error),
        }),
    }
}

/// The error of a push that ran but had changes refused (`push_rejected`):
/// the first one's message, and how many more there were.
fn push_failure_json(result: &push::PushResult) -> Option<serde_json::Value> {
    let failures = result.failures();
    let first = failures.first()?;
    let message = match failures.len() - 1 {
        0 => (*first).to_owned(),
        more => format!("{first} (and {more} more; see the log)"),
    };
    Some(serde_json::json!({ "code": "push_rejected", "message": message }))
}

fn half_summary<T>(name: &str, half: Option<&Result<T, CliError>>) -> String {
    match half {
        Some(Ok(_)) => format!("{name} ok"),
        Some(Err(error)) => format!("{name} failed ({})", error.code),
        None => format!("{name} not run"),
    }
}

/// The single problem recorded in `background.json` when a sync fails: a
/// sign-in refusal takes precedence (since nothing else works until then),
/// else push's failure, else pull's.
fn sync_problem<P, L>(
    push: &Result<P, CliError>,
    push_again: Option<&CliError>,
    push_failure: Option<&serde_json::Value>,
    pull: Option<&Result<L, CliError>>,
) -> Option<background::LastProblem> {
    let from_cli = |error: &CliError| background::LastProblem {
        code: error.code.to_string(),
        message: error.message.clone(),
    };
    let push_problem = match (push, push_again, push_failure) {
        (_, Some(error), _) => Some(from_cli(error)),
        (Err(error), _, _) => Some(from_cli(error)),
        (_, _, Some(error)) => Some(background::LastProblem {
            code: error["code"].as_str().unwrap_or("push_rejected").to_owned(),
            message: error["message"].as_str().unwrap_or_default().to_owned(),
        }),
        _ => None,
    };
    let pull_problem = pull.and_then(|p| p.as_ref().err()).map(from_cli);
    let is_auth = |p: &background::LastProblem| p.code == "sign_in_required" || p.code == "session_rejected";
    match (push_problem, pull_problem) {
        (Some(p), _) if is_auth(&p) => Some(p),
        (_, Some(p)) if is_auth(&p) => Some(p),
        (Some(p), _) => Some(p),
        (None, Some(p)) => Some(p),
        (None, None) => None,
    }
}

/// `sync` (and `background` once it syncs), with the vault locked: its
/// data, summary, text report and exit code. The run is recorded for
/// `background` (when it started, and whether it worked).
#[allow(clippy::too_many_arguments)]
fn run_sync_command(
    target: &Path,
    mode: Mode,
    progress: &mut dyn SyncProgress,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
    yes: bool,
    committed: bool,
) -> (serde_json::Value, String, String, u8) {
    let started = crate::vault::rt::now_ms();
    hold(target);
    let options = push::PushOptions {
        dry_run: false,
        allow_deletes: yes,
        committed,
    };
    let outcome = {
        let mut on_status = |message: &str| cmd::output::status_to(mode, message, stdout, stderr);
        match commits::lock(target) {
            Ok(_commits) => sync::run_sync(target, progress, &mut on_status, &options),
            Err(error) => sync::SyncOutcome {
                push: Err(error),
                pull: None,
                push_again: None,
            },
        }
    };
    // Each failed half's error, converted once for the data and the text
    // report alike.
    let push = outcome.push.as_ref().map_err(CliError::from);
    let pull = outcome.pull.as_ref().map(|p| p.as_ref().map_err(CliError::from));
    let mut push_half = sync_half_json(&push, |r| push_lines(r, target));
    // The push run again after the pull failed: the first one's result
    // stays, with that error.
    let push_again = outcome.push_again.as_ref().map(CliError::from);
    let push_failure = match &push_again {
        Some(error) => Some(error_json(error)),
        None => outcome.push.as_ref().ok().and_then(push_failure_json),
    };
    if let Some(error) = &push_failure {
        push_half["ok"] = false.into();
        push_half["exit_code"] = push_again.as_ref().map_or(cmd::errors::EXIT_ERROR, |e| e.exit).into();
        push_half["error"] = error.clone();
    }
    let problem = sync_problem(&push, push_again.as_ref(), push_failure.as_ref(), pull.as_ref());
    background::record_run(target, started, outcome.exit_code() == cmd::errors::EXIT_OK, problem);
    let data = serde_json::json!({
        "push": push_half,
        "pull": pull.as_ref().map(|p| sync_half_json(p, |s| pull_lines(s, target))),
        "vault_info": vault_info::run_vault_info(target).ok(),
        "uncommitted": commit::uncommitted(target).ok(),
    });
    let summary = format!(
        "{}, {}",
        if let Some(error) = &push_again {
            format!("push failed ({})", error.code)
        } else if push_failure.is_some() {
            "push failed (push_rejected)".to_owned()
        } else {
            half_summary("push", Some(&push))
        },
        half_summary("pull", pull.as_ref())
    );
    // Text mode: each half's report, or its error on stderr, as push and
    // pull alone would print them. A machine mode has it all in the data
    // (no separate error object).
    let mut lines = Vec::new();
    if mode == Mode::Human {
        match &push {
            Ok(r) => lines.extend(push_lines(r, target)),
            Err(error) => {
                let _ = writeln!(stderr, "{}", error.render(mode));
            }
        }
        if let Some(error) = &push_again {
            let _ = writeln!(stderr, "{}", error.render(mode));
        }
        match &pull {
            Some(Ok(s)) => lines.extend(pull_lines(s, target)),
            Some(Err(error)) => {
                let _ = writeln!(stderr, "{}", error.render(mode));
            }
            // The push's error says why (no sign-in, or no network).
            None => {
                let _ = writeln!(stderr, "Not pulled.");
            }
        }
    }
    let text = human(mode, lines, stderr);
    (data, summary, text, outcome.exit_code())
}

/// The commit `sync --commit` and `background --commit` make first, as a half
/// of their answer (without lines when there was nothing to commit). The sync
/// goes on without it when it fails.
fn commit_first(
    target: &Path,
    mode: Mode,
    files: Vec<String>,
    message: Option<String>,
    allow_deletes: bool,
    stderr: &mut dyn Write,
) -> Option<serde_json::Value> {
    if files.is_empty() {
        return None;
    }
    let options = commit::CommitOptions {
        message,
        files,
        allow_deletes,
        dry_run: false,
    };
    let committed = commit::run_commit(target, &options).map_err(CliError::from);
    if let (Mode::Human, Err(error)) = (mode, &committed) {
        let _ = writeln!(stderr, "{}", error.render(mode));
    }
    Some(sync_half_json(&committed.as_ref().map_err(Clone::clone), |r| {
        let made = (!r.committed.is_empty()).then(|| (false, commit_summary(r, false)));
        made.into_iter().collect()
    }))
}

/// Puts that half in the answer; the exit code, which a failed one is in too.
fn with_commit(data: &mut serde_json::Value, first: Option<serde_json::Value>, exit: u8) -> u8 {
    let Some(half) = first else { return exit };
    let failed = half["ok"] == false;
    data["commit"] = half;
    if failed { cmd::errors::EXIT_ERROR } else { exit }
}

/// While iCloud keeps the vault, Omacloud leaves it alone (`icloud_app::leave`).
fn hold(vault: &Path) {
    if let Err(e) = icloud_app::leave::hold(vault) {
        icloud_app::cli::warning(&format!("could not mark {} as iCloud's: {e}", vault.display()));
    }
}

#[allow(clippy::too_many_arguments)]
fn run(
    command: Command,
    mode: Mode,
    wait: Option<std::time::Duration>,
    base_dir: Option<&Path>,
    already_locked: bool,
    emit_progress: bool,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> Result<Response, CliError> {
    let mut machine = MachineProgress { processed: 0, total: 0 };
    let mut quiet = NoProgress;
    let progress: &mut dyn SyncProgress = if emit_progress && mode.is_machine() {
        &mut machine
    } else {
        &mut quiet
    };

    Ok(match command {
        Command::Clone {
            directory,
            filename_as_title,
            account,
        } => {
            let directory = resolve_explicit_dir(directory, base_dir);
            let options = clone::CloneOptions {
                filename_as_title,
                account,
            };
            leave::refuse_if_left(&directory)?;
            let _lock = lock_vault_if_needed(&directory, wait, already_locked)?;
            let s = clone::run_clone(&directory, progress, &options)?;
            hold(&directory);
            let summary = format!(
                "Cloned {} (plus {} shared with you) into {}",
                plural(s.written, "note", "notes"),
                s.written_shared,
                directory.display()
            );
            let lines = clone_lines(&s, &directory);
            let report = report_lines(&lines);
            Response::new(&s, summary)
                .human(human(mode, lines, stderr))
                .meta("lines", report)
        }
        Command::Pull { directory } => {
            let target = resolve_target_dir(directory, base_dir)?;
            leave::refuse_if_left(&target)?;
            let _lock = lock_vault_if_needed(&target, wait, already_locked)?;
            let _commits = commits::lock(&target)?;
            let s = {
                let mut on_status = |message: &str| cmd::output::status_to(mode, message, stdout, stderr);
                sync::run_pull_with(&DefaultConnector, &target, progress, &mut on_status)?
            };
            hold(&target);
            let lines = pull_lines(&s, &target);
            let report = report_lines(&lines);
            Response::new(&s, pull_summary(&s))
                .human(human(mode, lines, stderr))
                .meta("lines", report)
                .count(s.changes.len())
        }
        Command::Push {
            directory,
            dry_run,
            yes,
            committed,
        } => {
            let target = resolve_target_dir(directory, base_dir)?;
            leave::refuse_if_left(&target)?;
            let _locks = if dry_run {
                None
            } else {
                Some((
                    lock_vault_if_needed(&target, wait, already_locked)?,
                    commits::lock(&target)?,
                ))
            };
            let options = push::PushOptions {
                dry_run,
                allow_deletes: yes,
                committed,
            };
            let r = {
                let mut on_status = |message: &str| cmd::output::status_to(mode, message, stdout, stderr);
                sync::run_push_with(&DefaultConnector, &target, &mut on_status, &options)?
            };
            let lines = push_lines(&r, &target);
            let report = report_lines(&lines);
            // A change iCloud refused is in the result; the exit says so too.
            let exit = if r.failures().is_empty() {
                cmd::errors::EXIT_OK
            } else {
                cmd::errors::EXIT_ERROR
            };
            Response::new(&r, push_summary(&r, &target))
                .human(human(mode, lines, stderr))
                .meta("lines", report)
                .count(r.entries.len())
                .ids(r.entries.iter().map(|e| e.entry.file.clone()).collect())
                .exit(exit)
        }
        Command::Commit {
            directory,
            message,
            files,
            dry_run,
            yes,
        } => {
            let target = resolve_target_dir(directory, base_dir)?;
            leave::refuse_if_left(&target)?;
            let options = commit::CommitOptions {
                message,
                files,
                allow_deletes: yes,
                dry_run,
            };
            if is_legacy_state_dir(&target) {
                let _lock = lock_vault_if_needed(&target, wait, already_locked)?;
                let mut on_status = |message: &str| cmd::output::status_to(mode, message, stdout, stderr);
                require_vault(&target, &mut on_status)?;
            }
            let r = commit::run_commit(&target, &options)?;
            let mut lines = notice_lines(&r.notices);
            lines.extend(commit_lines(&r, &target));
            let summary = commit_summary(&r, dry_run);
            lines.push((false, summary.clone()));
            Response::new(&r, summary)
                .human(human(mode, lines, stderr))
                .count(r.committed.len())
                .ids(r.committed.iter().map(|c| c.file.clone()).collect())
        }
        Command::Check { directory, files } => {
            let target = resolve_target_dir(directory, base_dir)?;
            leave::refuse_if_left(&target)?;
            let r = check::run_check(&target, &files)?;
            let mut lines = notice_lines(&r.notices);
            lines.extend(check_lines(&r).into_iter().map(|line| (false, line)));
            let summary = check_summary(&r);
            lines.push((false, summary.clone()));
            let mut files: Vec<String> = r.problems.iter().map(|p| p.file.clone()).collect();
            files.dedup();
            Response::new(&r, summary)
                .human(human(mode, lines, stderr))
                .count(r.problems.len())
                .ids(files)
                .exit(u8::from(!r.problems.is_empty()))
        }
        Command::Sync {
            directory,
            yes,
            committed,
            commit,
            message,
        } => {
            let target = resolve_target_dir(directory, base_dir)?;
            leave::refuse_if_left(&target)?;
            let _lock = lock_vault_if_needed(&target, wait, already_locked)?;
            commit::adopt_git_commits(&target);
            let committed = committed || !commit.is_empty();
            let first = commit_first(&target, mode, commit, message, yes, stderr);
            let (mut data, summary, text, exit) =
                run_sync_command(&target, mode, progress, stdout, stderr, yes, committed);
            let exit = with_commit(&mut data, first, exit);
            Response::new(data, summary).human(text).exit(exit)
        }
        Command::Background {
            directory,
            every,
            commit,
            message,
        } => {
            let target = resolve_target_dir(directory, base_dir)?;
            // left iCloud: the timer has nothing to do, and says nothing
            if leave::left_here(&target).is_some() {
                let data = serde_json::json!({ "synced": false, "step": "left" });
                return Ok(if mode == Mode::Human {
                    Response::silent()
                } else {
                    Response::new(data, "Not synced (left)")
                });
            }
            commit::adopt_git_commits(&target);
            let first = commit_first(&target, mode, commit, message, false, stderr);
            let now = crate::vault::rt::now_ms();
            let every_ms = i64::try_from(every.saturating_mul(1000)).unwrap_or(i64::MAX);
            let step = background::decide(now, background::last_run(&target), &Committed::read(&target)?, every_ms);
            let skipped = |step: &str, first: Option<serde_json::Value>| {
                let mut data = serde_json::json!({
                    "synced": false,
                    "step": step,
                });
                let exit = with_commit(&mut data, first, cmd::errors::EXIT_OK);
                if mode == Mode::Human {
                    return Response::silent().exit(exit);
                }
                data["uncommitted"] = serde_json::json!(commit::uncommitted(&target).ok());
                Response::new(data, format!("Not synced ({step})")).exit(exit)
            };
            if !step.syncs() {
                let name = serde_json::to_value(step).ok();
                return Ok(skipped(name.as_ref().and_then(|v| v.as_str()).unwrap_or("idle"), first));
            }
            // Nobody to sync as: no connection tried, and asked again only
            // when the next sync is due.
            let signed_out = match icloud_session::status() {
                Ok(status) if status.signed_in => None,
                Ok(_) => Some("signed_out"),
                Err(_) => Some("session_unavailable"),
            };
            if let Some(why) = signed_out {
                let problem = match why {
                    "signed_out" => background::LastProblem {
                        code: "sign_in_required".into(),
                        message: "sign in to iCloud required".into(),
                    },
                    _ => background::LastProblem {
                        code: "session_service".into(),
                        message: "icloud-session is not available".into(),
                    },
                };
                background::record_run(&target, now, false, Some(problem));
                return Ok(skipped(why, first));
            }
            let _lock = lock_vault_if_needed(&target, wait, already_locked)?;
            let (mut data, summary, text, exit) =
                run_sync_command(&target, mode, progress, stdout, stderr, false, true);
            data["synced"] = true.into();
            data["step"] = serde_json::to_value(step).unwrap_or_default();
            let exit = with_commit(&mut data, first, exit);
            Response::new(data, summary).human(text).exit(exit)
        }
        Command::Status { directory } => {
            let target = resolve_target_dir(directory, base_dir)?;
            leave::refuse_if_left(&target)?;
            let r = {
                let mut on_status = |message: &str| cmd::output::status_to(mode, message, stdout, stderr);
                status::run_status(&target, &mut on_status)?
            };
            let mut lines = notice_lines(&r.notices);
            lines.extend(plan_lines(&r.entries, Some(r.unchanged), &target));
            let summary = preview_summary(r.entries.len(), r.unchanged);
            let text = human(mode, lines, stderr);
            Response::new(&r, summary)
                .human(text)
                .count(r.entries.len())
                .ids(r.entries.iter().map(|e| e.file.clone()).collect())
        }
        Command::Restore { file, directory } => {
            let target = resolve_target_dir(directory, base_dir)?;
            leave::refuse_if_left(&target)?;
            let _lock = lock_vault_if_needed(&target, wait, already_locked)?;
            let _commits = commits::lock(&target)?;
            let r = restore::run_restore(&target, &file)?;
            sync::catch_up(&target, &HashSet::new(), Some(gitlog::Source::Here));
            let summary = format!("Restored {} to match the last synced copy.", r.file);
            let ids = vec![r.file.clone()];
            Response::new(&r, summary).ids(ids)
        }
        Command::VaultInfo { directory } => {
            let target = resolve_target_dir(directory, base_dir)?;
            let info = vault_info::run_vault_info(&target)?;
            let text = output::pretty(&info);
            let summary = format!(
                "{} ({}), {} tracked",
                info.vault,
                if info.cloned { "cloned" } else { "not cloned" },
                plural(info.notes.len(), "note", "notes")
            );
            Response::new(&info, summary).human(text).count(info.notes.len())
        }
        Command::History {
            file,
            directory,
            records,
        } => {
            let target = resolve_target_dir(directory, base_dir)?;
            leave::refuse_if_left(&target)?;
            let r = history::run_history(&target, &file, &history::HistoryOptions { records })?;
            let (ids, summary): (Vec<String>, String) = match &r {
                history::HistoryResult::Records { records, .. } => (
                    records.iter().map(|row| row.id.clone()).collect(),
                    plural(records.len(), "snapshot", "snapshots"),
                ),
                history::HistoryResult::Epochs { epochs, .. } => (
                    epochs.iter().map(|e| e.id.clone()).collect(),
                    plural(epochs.len(), "epoch", "epochs"),
                ),
            };
            // A file left out is a warning on stderr in text mode, and in
            // the data's `notices` otherwise.
            let mut lines = notice_lines(r.notices());
            lines.push((false, history_text(&r)));
            Response::new(&r, summary).human(human(mode, lines, stderr)).ids(ids)
        }
        Command::Diff {
            file,
            reference,
            directory,
        } => {
            let parts: Vec<&str> = reference.split("..").collect();
            let (from, to) = match parts.as_slice() {
                [from] if !from.is_empty() => (*from, None),
                [from, to] if !from.is_empty() && !to.is_empty() => (*from, Some(*to)),
                _ => {
                    return Err(usage_error(format!(
                        "Invalid ref \"{reference}\" - expected a snapshot id or <from>..<to>."
                    )));
                }
            };
            let target = resolve_target_dir(directory, base_dir)?;
            leave::refuse_if_left(&target)?;
            let r = diff::run_diff(&target, &file, from, to)?;
            let summary = if r.has_differences() {
                "Differences found"
            } else {
                "No differences"
            };
            let text = diff::render_diff_result(&r);
            Response::new(&r, summary).human(text.clone()).meta("text", text)
        }
        Command::Leave { directory, yes } => {
            let target = resolve_target_dir(directory, base_dir)?;
            let vault = std::path::absolute(&target).map_err(cmd::Error::from)?;
            let already = leave::left_here(&vault);
            if already.is_none() {
                if crate::vault::state::read_clone_state(&vault)?.is_none() {
                    return Err(cmd::Error::NotClonedDirectory {
                        target_dir: vault.display().to_string(),
                    }
                    .into());
                }
                icloud_app::leave::omacloud_ready(&vault)?;
                icloud_app::leave::confirm(
                    mode,
                    yes,
                    "Notes",
                    &format!(
                        "Sync once more, then stop syncing {} with iCloud on this computer and let Omacloud sync it? iCloud keeps its copy as it is.",
                        vault.display()
                    ),
                )?;
                let _lock = lock_vault_if_needed(&vault, wait, already_locked)?;
                // All of it: nothing here can be sent any more afterwards.
                let (_, summary, text, exit) = run_sync_command(&vault, mode, progress, stdout, stderr, false, false);
                if exit != cmd::errors::EXIT_OK {
                    if mode == Mode::Human && !text.is_empty() {
                        let _ = writeln!(stderr, "{}", output::terminal_safe(&text));
                    }
                    return Err(CliError::new(
                        "sync_failed",
                        exit,
                        format!("the last sync with iCloud failed ({summary}); nothing changed"),
                    )
                    .hint("run `icloud notes sync` to see why, then leave again"));
                }
                let r = leave::finish(&vault, None)?;
                return Ok(leave_response(&r));
            }
            let r = leave::finish(&vault, already)?;
            leave_response(&r)
        }
    })
}

fn leave_response(r: &leave::LeaveResult) -> Response {
    let text = format!(
        "{} {} iCloud on this computer: Omacloud syncs it{}. iCloud keeps its copy as it was.",
        r.folder,
        if r.already { "had left" } else { "left" },
        if r.omacloud_synced { " (synced now)" } else { "" }
    );
    Response::new(r, format!("{} left iCloud", r.folder)).human(text)
}

/// `history`'s human report.
fn history_text(result: &history::HistoryResult) -> String {
    let mut lines = Vec::new();
    match result {
        history::HistoryResult::Records { records, .. } => {
            if records.is_empty() {
                lines.push("No version history recorded yet.".to_owned());
            }
            for row in records {
                lines.push(format!(
                    "{}  {}  {}  (changeTag {})",
                    row.id, row.timestamp, row.label, row.record_change_tag
                ));
            }
        }
        history::HistoryResult::Epochs { epochs, .. } => {
            if epochs.is_empty() {
                lines.push("No version history recorded yet.".to_owned());
            }
            for epoch in epochs {
                let mut line = format!(
                    "{}  {}  changed: {}",
                    epoch.id,
                    epoch.timestamp,
                    epoch.changed.join(", ")
                );
                if !epoch.carried_over.is_empty() {
                    line.push_str(&format!("  (carried over: {})", epoch.carried_over.join(", ")));
                }
                lines.push(line);
            }
        }
    }
    lines.join("\n")
}
