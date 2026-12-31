//! `icloud notes <verb>`: the Notes commands as the `icloud` binary (`cli/`) mounts them, in the grammar every app
//! of it shares (docs/CLI.md, "The grammar"). Notes themselves are plain Markdown files and folders in
//! `~/Documents/Notes`, read and edited directly with filesystem tools and versioned with Git (`~/Documents/Notes/.git`);
//! this CLI covers CloudKit sync, format checks, conflict resolution, attachments, PDF export, and the window.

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
    /// The Notes window, or the window at one note (ID: its path in the vault)
    Open {
        /// A note's path in the vault (Groceries.md, Trips/Kyoto.md)
        id: Option<String>,
    },
    /// Save a note as a PDF next to it (never over an existing one)
    Export {
        #[arg(help = NOTE)]
        note: String,
    },
    /// List what in the changes here Apple Notes cannot hold, line by line, with what to write instead
    ///
    /// Reads the notes that changed here and are not in iCloud yet, as a sync would send them: a horizontal rule, a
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
    /// Send committed changes to iCloud, then pull what changed in iCloud, as the window does on its own
    ///
    /// One icloud-notes-sync run with the vault's lock held. When `<vault>/.git` exists, changes already committed in
    /// Git are adopted automatically before pushing. --dry-run previews the push.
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
    /// Settle a note's conflict blocks: this computer's version, iCloud's, or both
    #[command(group = clap::ArgGroup::new("how").args(["keep", "choices"]))]
    Resolve {
        #[arg(help = NOTE)]
        note: String,
        /// Keep this version of every block
        #[arg(long, value_enum)]
        keep: Option<Side>,
        /// Block by block, in order: local, remote or both, comma-separated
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
    Leave {
        /// Leave without asking: only when the person asked
        #[arg(long)]
        yes: bool,
        /// Print what would be done, and change nothing
        #[arg(long)]
        dry_run: bool,
    },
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
enum AttachmentCommand {
    /// Add a file to a note: copied into the folder's attachments/, and a link added at the end of the note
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
    /// Remove an attachment; once synced, it is gone on every device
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
        Command::Open { .. } | Command::Background { .. } => unreachable!("run handles open and background"),
        Command::Export { note } => v.extend([s("export-pdf"), s("--"), note.clone()]),
        Command::Check { notes } => {
            v.extend([s("check"), s("--")]);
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
            (&["sync", "--only", "pull"], &["pull", "--json"]),
            (&["sync", "--dry-run"], &["push", "--dry-run", "--json"]),
            (&["check", "a", "b"], &["check", "--json", "--", "a", "b"]),
            (
                &["resolve", "a", "--keep", "both"],
                &["resolve", "--all", "both", "--json", "--", "a"],
            ),
            (
                &["attachment", "delete", "a", "f.png", "--yes"],
                &["detach", "--yes", "--json", "--", "a", "f.png"],
            ),
            (&["status", "--vault", "/v"], &["status", "--json", "--vault", "/v"]),
        ];
        for (new, old) in cases {
            assert_eq!(words(new), *old, "{new:?}");
        }
    }
}
