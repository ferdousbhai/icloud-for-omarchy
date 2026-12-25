//! `icloud notes <verb>`: the Notes commands as the `icloud` binary (`cli/`) mounts them, in the grammar every app
//! of it shares (docs/CLI.md, "The grammar"). Each is translated to the words [`crate::cli`] runs, which hold the
//! window's rules and print the bytes the Qt app's command line printed; the translation is all this file does.
//!
//! `open` becomes the window (`icloud-notes-app`, found as every app's window is), as does `export`, which lays out
//! a page; `background` is what the systemd timer runs.

use std::os::unix::process::CommandExt;
use std::process::Command as Process;

use clap::{Args, Subcommand, ValueEnum};
use icloud_session::output::Mode;

use crate::cli::{self, Ran};

/// The app's one name, which its window binary is found by.
const NAME: &str = "icloud-notes";

/// Apple Notes, as the Markdown files of ~/Documents/Notes that sync with iCloud
#[derive(Args, Debug)]
pub struct Cli {
    /// The vault: a folder of notes other than ~/Documents/Notes
    #[arg(long, global = true, value_name = "DIR")]
    vault: Option<String>,
    /// How long to wait for the vault's lock, in seconds (30 when a background sync holds it; none while the Notes
    /// window holds it)
    #[arg(long, global = true, value_name = "SECS", allow_hyphen_values = true)]
    wait: Option<String>,
    #[command(subcommand)]
    command: Command,
}

/// NOTE, wherever a command takes one.
const NOTE: &str = "a note's path in the vault (Groceries.md, Trips/Kyoto.md; .md optional), its apple-note-id, or its title when only one note has it";

#[derive(Subcommand, Debug)]
enum Command {
    /// The vault, the sign-in, the lock, and the notes the window badges
    ///
    /// Where the vault is, whether it is cloned, the sign-in, who holds the vault's lock (the Notes window, a
    /// background sync), and the notes the window badges: conflict, new, read-only, missing-id, foreign-id,
    /// conflict-copy, tables. Signed out, it still prints all that, and exits 1. --count: the number of notes.
    Status,
    /// The notes, newest first within each folder, with the badges the window shows
    List {
        /// Only this folder and its subfolders ("" is every note, All Notes; "." the notes outside any folder, Notes)
        #[arg(long)]
        folder: Option<String>,
        /// Only notes with this badge: conflict, new, read-only, missing-id, foreign-id, conflict-copy or tables
        #[arg(long)]
        flag: Option<String>,
        /// At most this many notes on the page
        #[arg(long, default_value_t = cli::LIST_PAGE)]
        limit: usize,
        #[command(flatten)]
        paging: icloud_app::page::Paging,
    },
    /// Notes whose text holds the words (ignoring case, at least 2 characters), as the window's search finds them
    Search {
        /// What to look for
        query: String,
        /// At most this many notes on the page
        #[arg(long, default_value_t = cli::SEARCH_PAGE)]
        limit: usize,
        #[command(flatten)]
        paging: icloud_app::page::Paging,
    },
    /// One note's text as the window shows it, its attachments and its conflict blocks
    Show {
        #[arg(help = NOTE)]
        note: String,
        /// The whole file, ID block and all
        #[arg(long)]
        raw: bool,
    },
    /// Make a note: TITLE is its first line, and --body, --file or --stdin the text below it
    Add {
        /// The note's title
        #[arg(required_unless_present = "title_flag", conflicts_with = "title_flag")]
        title: Option<String>,
        /// The note's title (alias for positional TITLE)
        #[arg(long = "title", id = "title_flag", value_name = "TITLE", hide = true)]
        title_flag: Option<String>,
        /// The folder to make it in (unless given the account's default folder, Notes: the top of the vault)
        #[arg(long)]
        folder: Option<String>,
        #[command(flatten)]
        text: Text,
        /// Commit this change and sync
        #[arg(long)]
        push: bool,
        /// Print what would be made, and make nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// Change one note: its text (--body, --file, --stdin), its title, its folder, or one checklist item
    ///
    /// One kind of change a call. Text replaces the note's (everything `show` prints), or with --append is added
    /// at the end; the ID block stays. Refused for a read-only note, and (unless --force) when the text would add
    /// conflict markers or another note's id. Text that empties the note, or drops an attachment's link, deletes
    /// that in iCloud once committed: it asks first, or needs --yes.
    #[command(group = clap::ArgGroup::new("change").required(true).args(["body", "file", "stdin", "title", "folder", "toggle"]))]
    Edit {
        #[arg(help = NOTE)]
        note: String,
        #[command(flatten)]
        text: Text,
        /// Add the text at the end instead of replacing the note's
        #[arg(long)]
        append: bool,
        /// Write text that adds conflict markers or another note's id anyway
        #[arg(long)]
        force: bool,
        /// A new title: the note's first line, or its file name in a filename-as-title vault
        #[arg(long, conflicts_with_all = ["body", "file", "stdin", "folder", "toggle"])]
        title: Option<String>,
        /// Move the note to this existing folder ("." or "" is the top of the vault, Notes); its attachments go with it
        #[arg(long, conflicts_with_all = ["body", "file", "stdin", "toggle"])]
        folder: Option<String>,
        /// Tick or untick the checklist item on this line (1 is the first line `show` prints)
        #[arg(long, value_name = "LINE", allow_hyphen_values = true, conflicts_with_all = ["body", "file", "stdin"])]
        toggle: Option<String>,
        /// Empty the note, or drop an attachment's link, without asking: only when the person asked
        #[arg(long)]
        yes: bool,
        /// Commit this change and sync
        #[arg(long)]
        push: bool,
        /// Print what would change, and change nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// Move a note to the trash; once committed, it goes to Recently Deleted in iCloud (about 30 days)
    Delete {
        #[arg(help = NOTE)]
        note: String,
        /// Delete without asking: only when the person asked
        #[arg(long)]
        yes: bool,
        /// Commit this change and sync
        #[arg(long)]
        push: bool,
        /// Print what would be deleted, and delete nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// The Notes window, or the window at one note (ID: its path in the vault, as `list` gives it)
    Open {
        /// A note's path in the vault, as `list` gives it (Groceries.md, Trips/Kyoto.md)
        id: Option<String>,
    },
    /// Save a note as a PDF next to it (never over an existing one)
    Export {
        #[arg(help = NOTE)]
        note: String,
    },
    /// List what in the changes here Apple Notes cannot hold, line by line, with what to write instead
    ///
    /// Reads the notes that changed here and are not in iCloud yet, as a commit would send them: a horizontal rule, a
    /// heading below ###, HTML, a table in a list. Needs no sign-in, changes nothing, and works while the Notes window
    /// is open. NOTE is a note or a folder; with none, every change. Exits 1 when it finds something; --count: how
    /// many things, --ids-only: the notes they are in.
    Check {
        #[arg(
            value_name = "NOTE",
            help = "The notes and folders to check; every change when none is named"
        )]
        notes: Vec<String>,
    },
    /// Say what changed here is ready for iCloud, and why; then sync
    ///
    /// Changes to the files stay on this computer until they are committed, whoever made them. What the Notes window
    /// itself changes, it commits. NOTE is a note or a folder, also one that was deleted or moved away; with none,
    /// every change. While the Notes window is open it does the sync, within a minute. The reasons and the texts are
    /// kept in a git history in the vault: git -C ~/Documents/Notes/.icloud-notes/history.git log -p -- Groceries.md.
    /// Deleting more than 3 notes, and most of the vault, is refused (too_many_deletions) without --yes.
    Commit {
        #[arg(
            value_name = "NOTE",
            help = "The notes and folders to commit; every change when none is named"
        )]
        notes: Vec<String>,
        /// Why, in a line: what a person reading the history should know (without it, what changed)
        #[arg(short, long)]
        message: Option<String>,
        /// Delete most of the vault's notes in iCloud: only when the person asked
        #[arg(long)]
        yes: bool,
        /// Print what would be committed, and change nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// Send what is committed, then pull what changed in iCloud, as the window does on its own
    ///
    /// One icloud-notes-sync run with the vault's lock held. A sync that ran but failed still prints its result,
    /// with error in it, and exits 1. Changes here that are not committed stay here, and are listed. --dry-run
    /// previews the push (icloud-notes-sync's own push --dry-run; it takes no lock).
    Sync {
        /// Only one half: push what is committed, or pull what changed in iCloud
        #[arg(long, value_enum)]
        only: Option<Half>,
        /// Print what a push would send (icloud-notes-sync push --dry-run), and send nothing
        #[arg(long, conflicts_with = "only")]
        dry_run: bool,
    },
    /// Download every note into the (empty) vault, as the window's "Clone my notes"
    Clone {
        /// Print what would be done, and download nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// A note's past versions, newest first (icloud-notes-sync history)
    History {
        #[arg(help = NOTE)]
        note: String,
        /// Every snapshot record instead of the epoch timeline
        #[arg(long)]
        records: bool,
    },
    /// A past version (an id from history) against iCloud's copy, or FROM..TO
    Diff {
        #[arg(help = NOTE)]
        note: String,
        /// A version id from `history`, or FROM..TO
        #[arg(value_name = "REF")]
        reference: String,
    },
    /// Throw away a note's local edits and go back to the last synced copy
    Revert {
        #[arg(help = NOTE)]
        note: String,
        /// Throw them away without asking: only when the person asked
        #[arg(long)]
        yes: bool,
        /// Print what would be thrown away, and change nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// Settle a note's conflict blocks: this computer's version, iCloud's, or both
    #[command(group = clap::ArgGroup::new("how").args(["keep", "choices"]))]
    Resolve {
        #[arg(help = NOTE)]
        note: String,
        /// Keep this version of every block
        #[arg(long, value_enum)]
        keep: Option<Side>,
        /// Block by block, in order (`show` lists them): local, remote or both, comma-separated
        #[arg(long, value_name = "C1,C2,...")]
        choices: Option<String>,
        /// Commit this change and sync
        #[arg(long)]
        push: bool,
        /// Print what would change, and change nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// For conflict markers the picker cannot read: drop the marker lines, or go back to the text last synced
    ///
    /// The note is first copied as it was to .icloud-notes/conflict-backups/.
    #[command(group = clap::ArgGroup::new("way").args(["strip", "synced"]))]
    Recover {
        #[arg(help = NOTE)]
        note: String,
        /// Drop only the marker lines and keep every other line
        #[arg(long)]
        strip: bool,
        /// Go back to the text last synced with iCloud
        #[arg(long)]
        synced: bool,
        /// Commit this change and sync
        #[arg(long)]
        push: bool,
        /// Print what would change, and change nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// Leave iCloud for Omacloud: one last sync, then Omacloud syncs the folder (for good on this computer)
    ///
    /// Omacloud must be installed, set up and syncing the vault's folder (else omacloud_missing,
    /// omacloud_not_set_up or omacloud_folder_off, and nothing changes). iCloud keeps its copy as it was. Notes
    /// keeps working on the files; sync, clone, history, diff and revert then refuse (left_icloud). The Notes
    /// window must be closed (vault_busy otherwise).
    Leave {
        /// Leave without asking: only when the person asked
        #[arg(long)]
        yes: bool,
        /// Print what would be done, and change nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// The folders
    #[command(subcommand)]
    Folder(FolderCommand),
    /// A note's attachments
    #[command(subcommand)]
    Attachment(AttachmentCommand),
    /// What the systemd timer runs every minute while Notes is closed: a sync when one is due
    #[command(hide = true)]
    Background {
        /// Print what would run, and sync nothing
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Subcommand, Debug)]
enum FolderCommand {
    /// Every folder, Apple Notes' order, with how many notes it and its subfolders hold
    List {
        /// At most this many folders on the page
        #[arg(long, default_value_t = cli::FOLDER_PAGE)]
        limit: usize,
        #[command(flatten)]
        paging: icloud_app::page::Paging,
    },
    /// Make a folder; once committed, Notes has it too
    Add {
        /// The folder's name
        name: String,
        /// The folder to make it in (a folder path; not Notes, which holds no folder)
        #[arg(long = "in", value_name = "PARENT")]
        parent: Option<String>,
        /// Commit this change and sync
        #[arg(long)]
        push: bool,
        /// Print what would be made, and make nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// Rename a folder; once committed, in iCloud too
    Edit {
        /// The folder's path
        folder: String,
        /// Its new name
        #[arg(long)]
        name: String,
        /// Commit this change and sync
        #[arg(long)]
        push: bool,
        /// Print what would change, and change nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// Move a folder and its notes to the trash; once committed, it is deleted in iCloud
    Delete {
        /// The folder's path
        folder: String,
        /// Delete without asking: only when the person asked
        #[arg(long)]
        yes: bool,
        /// Commit this change and sync
        #[arg(long)]
        push: bool,
        /// Print what would be deleted, and delete nothing
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Subcommand, Debug)]
enum AttachmentCommand {
    /// Add a file to a note: copied into the folder's attachments/, and a link added at the end of the note
    ///
    /// Once committed, it is uploaded. FILE is a regular file of at most 100 MB. Refused for a read-only note.
    Add {
        #[arg(help = NOTE)]
        note: String,
        /// The file to attach
        file: String,
        /// Commit this change and sync
        #[arg(long)]
        push: bool,
        /// Print what would be added, and add nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// Remove an attachment (its file name, as `show` lists it); once committed, it is gone on every device
    Delete {
        #[arg(help = NOTE)]
        note: String,
        /// The attachment's file name
        file: String,
        /// Remove it without asking: only when the person asked
        #[arg(long)]
        yes: bool,
        /// Commit this change and sync
        #[arg(long)]
        push: bool,
        /// Print what would be removed, and remove nothing
        #[arg(long)]
        dry_run: bool,
    },
}

/// The text of `add` and `edit`.
#[derive(Args, Debug)]
struct Text {
    /// The text
    #[arg(long, conflicts_with_all = ["file", "stdin"])]
    body: Option<String>,
    /// The text, from this file
    #[arg(long, value_name = "PATH", conflicts_with = "stdin")]
    file: Option<String>,
    /// The text, from stdin
    #[arg(long)]
    stdin: bool,
}

impl Text {
    fn argv(&self, argv: &mut Vec<String>) {
        if let Some(body) = &self.body {
            argv.extend(["--body".into(), body.clone()]);
        }
        if let Some(file) = &self.file {
            argv.extend(["--file".into(), file.clone()]);
        }
        if self.stdin {
            argv.push("--stdin".into());
        }
    }
}

#[derive(ValueEnum, Clone, Copy, Debug)]
enum Half {
    Push,
    Pull,
}

#[derive(ValueEnum, Clone, Copy, Debug)]
enum Side {
    Local,
    Remote,
    Both,
}

fn value_name<T: ValueEnum>(v: &T) -> String {
    v.to_possible_value()
        .map(|p| p.get_name().to_string())
        .unwrap_or_default()
}

/// The output flag that asks for `mode`, as the words [`cli::run`] reads take it.
fn mode_flag(mode: Mode) -> &'static str {
    match mode {
        Mode::Ids => "--ids-only",
        Mode::Count => "--count",
        Mode::Quiet => "--quiet",
        Mode::Human => "--styled",
        _ => "--json",
    }
}

fn paging_argv(argv: &mut Vec<String>, limit: usize, paging: &icloud_app::page::Paging) {
    argv.extend(["--limit".into(), limit.to_string()]);
    if let Some(token) = &paging.page_token {
        argv.extend(["--page-token".into(), token.clone()]);
    }
    if paging.all {
        argv.push("--every".into());
    }
}

fn switch(argv: &mut Vec<String>, on: bool, name: &str) {
    if on {
        argv.push(name.into());
    }
}

/// What `icloud notes ...` asks of [`cli::run`]: the command's words, then its options.
fn argv(cli: &Cli, mode: Mode) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    let s = |x: &str| x.to_string();
    match &cli.command {
        Command::Status => v.push(s("status")),
        Command::List {
            folder,
            flag,
            limit,
            paging,
        } => {
            v.push(s("list"));
            if let Some(folder) = folder {
                v.extend([s("--folder"), folder.clone()]);
            }
            if let Some(flag) = flag {
                v.extend([s("--flag"), flag.clone()]);
            }
            paging_argv(&mut v, *limit, paging);
        }
        Command::Search { query, limit, paging } => {
            v.push(s("search"));
            paging_argv(&mut v, *limit, paging);
            v.extend([s("--"), query.clone()]);
        }
        Command::Show { note, raw } => {
            v.push(s("read"));
            switch(&mut v, *raw, "--raw");
            v.extend([s("--"), note.clone()]);
        }
        Command::Add {
            title,
            title_flag,
            folder,
            text,
            push,
            ..
        } => {
            v.push(s("new"));
            if let Some(folder) = folder {
                v.extend([s("--folder"), folder.clone()]);
            }
            text.argv(&mut v);
            switch(&mut v, *push, "--push");
            v.extend([
                s("--"),
                title.clone().or_else(|| title_flag.clone()).unwrap_or_default(),
            ]);
        }
        Command::Edit {
            note,
            text,
            append,
            force,
            title,
            folder,
            toggle,
            yes,
            push,
            ..
        } => {
            let rest = match (title, folder, toggle) {
                (Some(title), _, _) => {
                    v.push(s("rename"));
                    vec![note.clone(), title.clone()]
                }
                (_, Some(folder), _) => {
                    v.push(s("move"));
                    vec![note.clone(), folder.clone()]
                }
                (_, _, Some(line)) => {
                    v.push(s("toggle"));
                    vec![note.clone(), line.clone()]
                }
                _ => {
                    v.push(s("write"));
                    text.argv(&mut v);
                    switch(&mut v, *append, "--append");
                    switch(&mut v, *force, "--force");
                    switch(&mut v, *yes, "--yes");
                    vec![note.clone()]
                }
            };
            switch(&mut v, *push, "--push");
            v.push(s("--"));
            v.extend(rest);
        }
        Command::Delete { note, yes, push, .. } => {
            v.push(s("delete"));
            switch(&mut v, *yes, "--yes");
            switch(&mut v, *push, "--push");
            v.extend([s("--"), note.clone()]);
        }
        Command::Open { .. } | Command::Background { .. } => unreachable!("run handles open and background"),
        Command::Export { note } => v.extend([s("export-pdf"), s("--"), note.clone()]),
        Command::Check { notes } => {
            v.extend([s("check"), s("--")]);
            v.extend(notes.iter().cloned());
        }
        Command::Commit {
            notes,
            message,
            yes,
            dry_run,
        } => {
            v.push(s("commit"));
            if let Some(message) = message {
                v.extend([s("--message"), message.clone()]);
            }
            switch(&mut v, *yes, "--yes");
            switch(&mut v, *dry_run, "--dry-run");
            v.push(s("--"));
            v.extend(notes.iter().cloned());
        }
        Command::Sync { only, dry_run } => {
            v.push(match (only, dry_run) {
                (_, true) => s("push"),
                (Some(half), false) => value_name(half),
                (None, false) => s("sync"),
            });
            switch(&mut v, *dry_run, "--dry-run");
        }
        Command::Clone { .. } => v.push(s("clone")),
        Command::History { note, records } => {
            v.push(s("history"));
            switch(&mut v, *records, "--records");
            v.extend([s("--"), note.clone()]);
        }
        Command::Diff { note, reference } => v.extend([s("diff"), s("--"), note.clone(), reference.clone()]),
        Command::Revert { note, yes, .. } => {
            v.push(s("restore"));
            switch(&mut v, *yes, "--yes");
            v.extend([s("--"), note.clone()]);
        }
        Command::Resolve {
            note,
            keep,
            choices,
            push,
            ..
        } => {
            v.push(s("resolve"));
            if let Some(keep) = keep {
                v.extend([s("--all"), value_name(keep)]);
            }
            if let Some(choices) = choices {
                v.extend([s("--choices"), choices.clone()]);
            }
            switch(&mut v, *push, "--push");
            v.extend([s("--"), note.clone()]);
        }
        Command::Recover {
            note,
            strip,
            synced,
            push,
            ..
        } => {
            v.push(s("recover"));
            switch(&mut v, *strip, "--strip");
            switch(&mut v, *synced, "--synced");
            switch(&mut v, *push, "--push");
            v.extend([s("--"), note.clone()]);
        }
        Command::Leave { yes, .. } => {
            v.push(s("leave"));
            switch(&mut v, *yes, "--yes");
        }
        Command::Folder(FolderCommand::List { limit, paging }) => {
            v.push(s("folders"));
            paging_argv(&mut v, *limit, paging);
        }
        Command::Folder(FolderCommand::Add { name, parent, push, .. }) => {
            v.push(s("new-folder"));
            if let Some(parent) = parent {
                v.extend([s("--in"), parent.clone()]);
            }
            switch(&mut v, *push, "--push");
            v.extend([s("--"), name.clone()]);
        }
        Command::Folder(FolderCommand::Edit { folder, name, push, .. }) => {
            v.push(s("rename-folder"));
            switch(&mut v, *push, "--push");
            v.extend([s("--"), folder.clone(), name.clone()]);
        }
        Command::Folder(FolderCommand::Delete { folder, yes, push, .. }) => {
            v.push(s("delete-folder"));
            switch(&mut v, *yes, "--yes");
            switch(&mut v, *push, "--push");
            v.extend([s("--"), folder.clone()]);
        }
        Command::Attachment(AttachmentCommand::Add { note, file, push, .. }) => {
            v.push(s("attach"));
            switch(&mut v, *push, "--push");
            v.extend([s("--"), note.clone(), file.clone()]);
        }
        Command::Attachment(AttachmentCommand::Delete {
            note, file, yes, push, ..
        }) => {
            v.push(s("detach"));
            switch(&mut v, *yes, "--yes");
            switch(&mut v, *push, "--push");
            v.extend([s("--"), note.clone(), file.clone()]);
        }
    }
    // The options go before `--`, after which only arguments follow.
    let at = v.iter().position(|w| w == "--").unwrap_or(v.len());
    let mut options = vec![mode_flag(mode).to_string()];
    if let Some(vault) = &cli.vault {
        options.extend([s("--vault"), vault.clone()]);
    }
    if let Some(wait) = &cli.wait {
        options.extend([s("--wait"), wait.clone()]);
    }
    v.splice(at..at, options);
    v
}

/// Opens the Notes window (on `vault` when named), reporting exec failures in `mode`.
fn open_window(vault: Option<&str>, id: Option<&str>, mode: Mode) -> u8 {
    let err = match vault {
        None => match id {
            None => icloud_app::cli::open_app(NAME),
            Some(id) => icloud_app::cli::open_app_at(NAME, id),
        },
        Some(vault) => {
            let app = icloud_app::cli::app_binary(NAME);
            let mut command = Process::new(&app);
            command.arg0(format!("{NAME}-app")).env("ICLOUD_NOTES_VAULT", vault);
            if let Some(id) = id {
                command.args(["open", id]);
            }
            let err = command.exec();
            icloud_app::cli::other(format!("cannot open the app ({}: {err})", app.display()))
        }
    };
    err.report(mode)
}

/// `icloud notes ...`.
pub fn run(cli: Cli, mode: Mode) -> u8 {
    match &cli.command {
        Command::Background { .. } => return cli::run_background_sync(),
        Command::Open { id } => {
            if let Some(vault) = &cli.vault
                && vault.trim().is_empty()
            {
                return icloud_app::cli::usage("--vault needs a directory").report(mode);
            }
            let mut words = vec!["open".to_string(), mode_flag(mode).to_string()];
            words.extend(id.clone());
            return match cli::open_request(&words, cli.vault.as_deref()) {
                Ok(id) => open_window(cli.vault.as_deref(), id.as_deref(), mode),
                Err(code) => code,
            };
        }
        _ => {}
    }
    let words = argv(&cli, mode);
    match cli::run(&words) {
        Ran::Exit(code) => code,
        // `export` lays out a page, which only the window's binary can: it runs the same words.
        Ran::NeedsApp => {
            let app = icloud_app::cli::app_binary(NAME);
            let why = Process::new(&app).args(&words).exec();
            cli::report_no_app(&words, &app, &why)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(args: &[&str]) -> Vec<String> {
        use clap::FromArgMatches;
        let cmd = Cli::augment_args(clap::Command::new("notes"));
        let m = cmd
            .try_get_matches_from(std::iter::once("notes").chain(args.iter().copied()))
            .unwrap();
        argv(&Cli::from_arg_matches(&m).unwrap(), Mode::Json)
    }

    #[test]
    fn the_parser_is_well_formed() {
        Cli::augment_args(clap::Command::new("notes")).debug_assert();
    }

    /// Each command is the words the command line has always run, its options before `--`.
    #[test]
    fn each_command_is_the_words_it_always_was() {
        let cases: &[(&[&str], &[&str])] = &[
            (
                &["show", "--raw", "--", "-x.md"],
                &["read", "--raw", "--json", "--", "-x.md"],
            ),
            (&["edit", "a", "--title", "B"], &["rename", "--json", "--", "a", "B"]),
            (&["edit", "a", "--folder", ""], &["move", "--json", "--", "a", ""]),
            (
                &["edit", "a", "--toggle", "3", "--push"],
                &["toggle", "--push", "--json", "--", "a", "3"],
            ),
            (
                &["edit", "a", "--stdin", "--append", "--yes"],
                &["write", "--stdin", "--append", "--yes", "--json", "--", "a"],
            ),
            (&["sync", "--only", "pull"], &["pull", "--json"]),
            (&["sync", "--dry-run"], &["push", "--dry-run", "--json"]),
            (&["check", "a", "b"], &["check", "--json", "--", "a", "b"]),
            (
                &["commit", "a", "-m", "Why", "--yes", "--", "-b"],
                &["commit", "--message", "Why", "--yes", "--json", "--", "a", "-b"],
            ),
            (&["revert", "a", "--yes"], &["restore", "--yes", "--json", "--", "a"]),
            (
                &["resolve", "a", "--keep", "both"],
                &["resolve", "--all", "both", "--json", "--", "a"],
            ),
            (
                &["folder", "edit", "F", "--name", "G"],
                &["rename-folder", "--json", "--", "F", "G"],
            ),
            (
                &["attachment", "delete", "a", "f.png", "--yes"],
                &["detach", "--yes", "--json", "--", "a", "f.png"],
            ),
            (
                &["list", "--vault", "/v", "--all"],
                &["list", "--limit", "50", "--every", "--json", "--vault", "/v"],
            ),
        ];
        for (new, old) in cases {
            assert_eq!(words(new), *old, "{new:?}");
        }
    }

    #[test]
    fn edit_makes_one_kind_of_change_a_call() {
        let cmd = || Cli::augment_args(clap::Command::new("notes"));
        for wrong in [
            &["notes", "edit", "a"][..],
            &["notes", "edit", "a", "--title", "B", "--folder", "F"],
            &["notes", "edit", "a", "--body", "x", "--toggle", "2"],
        ] {
            assert!(cmd().try_get_matches_from(wrong).is_err(), "{wrong:?}");
        }
    }
}
