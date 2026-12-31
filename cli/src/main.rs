//! `icloud`: one command for every iCloud app here, `icloud <app> <verb>` (docs/CLI.md, "The grammar"). Each
//! app's command line is its library's `cli::Cli`, mounted below as a subcommand and run by its `cli::run`; this
//! file holds what they share: the output flags, the usage error, `--dry-run` and `--yes` as the grammar has
//! them, `icloud open <app>:<id>`, and `icloud schema` (`schema.rs`, from the parser and `records/`).
//!
//! No GTK is linked: an app's window is its own `*-app` binary, which `icloud <app> open` runs in its place.

mod bar;
mod records;
mod schema;
mod sessiond_bin;
mod signin_bin;

use std::ffi::OsString;
use std::path::Path;

use clap::{ArgMatches, CommandFactory, FromArgMatches, Parser, Subcommand};
use icloud_session::cli::{EXIT_ERROR, EXIT_OK};
use icloud_session::output::{self, CliError, Mode, OutputFlags, Response};
use serde_json::{Map, Value, json};

use schema::DryRun;

const AFTER_HELP: &str = "\
Grammar: icloud <app> <verb> for the app's main thing, icloud <app> <noun>
<verb> for its others. Local files, mirrors, Git and SQLite handle reading,
searching and drafting (~/Documents/Notes, ~/Documents/Reminders,
~/iCloud Drive, ~/Mail/iCloud, ~/Calendar/iCloud,
~/Contacts/iCloud/contacts.jsonl, ~/.local/share/icloud-photos/catalog.db,
~/.local/share/icloud-findmy/history.db); `icloud` handles remote writes,
sync, watch, semantic/place photo search, device actions, open and auth.
Every command that changes something takes --dry-run; one that deletes or
sends takes --yes, without which only a terminal is asked.

Output: human-readable text on a terminal, the JSON envelope
{\"ok\":true,\"data\",\"summary\",\"meta\"?} when piped. --json forces the
envelope, --styled text, --quiet prints only the data, --ids-only one id a
line, --count the number of results (ids-only > count > quiet > json >
styled). A failure prints nothing on stdout: it is
{\"ok\":false,\"error\":{\"code\",\"message\",\"hint\"?}} on the last line of
stderr, or error:/hint: lines in text mode. Exit codes: 0 ok, 1 any
failure; error.code says which.

`icloud schema` prints every command, its options, output and error codes
as JSON; `icloud schema mail.send` one of them.";

#[derive(Parser)]
#[command(
    name = "icloud",
    version,
    about = "iCloud on Omarchy from the command line: the sign-in, Mail, Calendar, Contacts, Notes, Reminders, iCloud Drive, Photos and Find My",
    after_help = AFTER_HELP
)]
struct Args {
    #[command(flatten)]
    out: OutputFlags,
    #[command(subcommand)]
    app: App,
}

#[derive(Subcommand)]
enum App {
    Auth(icloud_sessiond::cli::Cli),
    Mail(icloud_mail::cli::Cli),
    Calendar(icloud_calendar::cli::Cli),
    Contacts(Box<icloud_contacts::cli::Cli>),
    Notes(icloud_notes::command::Cli),
    Reminders(icloud_reminders::cli::Cli),
    Drive(icloud_drive::cli::Cli),
    Photos(icloud_photos::cli::Cli),
    Findmy(icloud_findmy::cli::Cli),
    /// Open any item by one argument: the app's name, a colon, and the id as a command printed it
    ///
    /// Examples:
    ///   icloud open mail:t101
    ///   icloud open calendar:home/1F2E3D4C-0000-4000-8000-000000000000
    #[command(verbatim_doc_comment)]
    Open {
        /// <app>:<id>, as the `id` of a line of GHOST_SOURCES
        #[arg(value_name = "APP:ID")]
        reference: String,
    },
    /// The agent skill for `icloud`: print it, or install it for the coding agents here
    #[command(subcommand)]
    Skill(icloud_sessiond::cli::SkillCommand),
    /// Leave iCloud for Omacloud: Notes, Reminders, iCloud Drive and Photos at once, or those named
    ///
    /// Optional, and for good on this computer. Checks Omacloud for every folder first (nothing changes until all
    /// are ready), asks once (type `leave`; elsewhere --yes, only when the person asked), then runs each app's
    /// `icloud <app> leave` in turn; the first that fails stops the rest. Prints {left: [{app, result}], skipped:
    /// [{app, why}], failed: {app, code, message} or null}; exits 1 when one failed.
    Leave(icloud_sessiond::cli::LeaveArgs),
    /// Local status and recent items across iCloud Drive, Photos, Notes and Find My, for the Omarchy bar widget
    Bar,
    /// Every command as JSON: its options, effect, output shape and error codes
    ///
    /// With PATH (`mail.list`, or `mail` for an app's), only those commands.
    Schema {
        /// A command's path, its words joined by dots (`mail.draft.add`), or the start of one (`mail`)
        path: Option<String>,
        /// The same for a person, as Markdown
        #[arg(long)]
        markdown: bool,
    },
}

/// The parser's tree as `icloud` runs it: the apps' commands, each with its output shape from its record.
fn tree() -> clap::Command {
    schema::decorate(Args::command())
}

/// The words of the command line that name commands (`mail`, `draft`, `add`), for a usage error's hint.
fn command_words(argv: &[OsString]) -> Vec<String> {
    let mut words = Vec::new();
    let mut cmd = Args::command();
    for arg in argv.iter().skip(1) {
        let Some(arg) = arg.to_str() else { break };
        if arg == "--" {
            break;
        }
        if arg.starts_with('-') {
            continue;
        }
        match cmd.find_subcommand(arg) {
            Some(sub) => {
                words.push(arg.to_string());
                cmd = sub.clone();
            }
            // An option's value (`--data-dir DIR`) before the next command's name.
            None if cmd.has_subcommands() => continue,
            None => break,
        }
    }
    words
}

fn usage_error(e: &clap::Error, argv: &[OsString], mode: Mode) -> u8 {
    let words = command_words(argv);
    let hint = usage_hint_for(e, argv, &words);
    CliError::new("usage", EXIT_ERROR, output::usage_message(e))
        .hint(hint)
        .report(mode)
}

/// Self-healing recovery hint for clap parse failures, giving Ghost/humans an exact `Try: ...` command.
fn usage_hint_for(e: &clap::Error, argv: &[OsString], words: &[String]) -> String {
    use clap::error::{ContextKind, ContextValue, ErrorKind};

    let root = Args::command();
    let bin = std::iter::once("icloud".to_string())
        .chain(words.iter().cloned())
        .collect::<Vec<_>>()
        .join(" ");
    let help = format!("run `{bin} --help`");
    let path = words.join(".");
    let target_cmd = if words.is_empty() {
        Some(&root)
    } else {
        find(&root, &path)
    };
    let visible_subs = |cmd: &clap::Command| -> String {
        cmd.get_subcommands()
            .filter(|s| !s.is_hide_set() && s.get_name() != "help")
            .map(|s| s.get_name())
            .collect::<Vec<_>>()
            .join("|")
    };

    match e.kind() {
        ErrorKind::InvalidSubcommand => {
            let bad = e
                .get(ContextKind::InvalidSubcommand)
                .and_then(|v| match v {
                    ContextValue::String(s) => Some(s.as_str()),
                    _ => None,
                })
                .or_else(|| first_bad_subcommand(argv, words));
            if let Some(bad) = bad
                && let Some(cmd) = suggest_subcommand(words, bad, &root)
            {
                return format!("Try: {cmd} ({help})");
            }
            if let Some(cmd) = target_cmd {
                let subs = visible_subs(cmd);
                if !subs.is_empty() {
                    return format!("Try: {bin} <{subs}> ({help})");
                }
            }
            format!("Try: {bin} --help")
        }
        ErrorKind::MissingSubcommand => {
            if let Some(cmd) = target_cmd {
                let subs = visible_subs(cmd);
                if !subs.is_empty() {
                    return format!("Try: {bin} <{subs}> ({help})");
                }
            }
            format!("Try: {bin} --help")
        }
        ErrorKind::UnknownArgument => {
            let bad = e.get(ContextKind::InvalidArg).and_then(|v| match v {
                ContextValue::String(s) => Some(s.as_str()),
                _ => None,
            });
            if let Some(bad) = bad
                && let Some(cmd) = suggest_flag(words, bad)
            {
                return format!("Try: {cmd} ({help})");
            }
            if let Some(ContextValue::String(suggested)) = e.get(ContextKind::SuggestedArg) {
                return format!("Try: {bin} {suggested} ({help})");
            }
            format!("Try: {bin} --help")
        }
        ErrorKind::InvalidValue => {
            if let Some(ContextValue::Strings(vals)) = e.get(ContextKind::ValidValue)
                && !vals.is_empty()
            {
                let arg = e
                    .get(ContextKind::InvalidArg)
                    .and_then(|v| match v {
                        ContextValue::String(s) => Some(s.as_str()),
                        _ => None,
                    })
                    .unwrap_or("value");
                let arg = arg.split_whitespace().next().unwrap_or(arg);
                return format!("Try: {arg} {} ({help})", vals.join("|"));
            }
            format!("Try: {bin} --help")
        }
        ErrorKind::MissingRequiredArgument => {
            if let Some(ContextValue::Strings(missing)) = e.get(ContextKind::InvalidArg)
                && !missing.is_empty()
            {
                return format!("Try: {bin} {} ({help})", missing.join(" "));
            }
            format!("Try: {bin} --help")
        }
        _ => format!("Try: {bin} --help"),
    }
}

fn first_bad_subcommand<'a>(argv: &'a [OsString], words: &[String]) -> Option<&'a str> {
    let mut matched = 0usize;
    for arg in argv.iter().skip(1) {
        let s = arg.to_str()?;
        if s == "--" {
            break;
        }
        if s.starts_with('-') {
            continue;
        }
        if matched < words.len() && s == words[matched] {
            matched += 1;
            continue;
        }
        return Some(s);
    }
    None
}

fn suggest_subcommand(words: &[String], bad: &str, root: &clap::Command) -> Option<String> {
    let low = bad.to_ascii_lowercase();
    let w: Vec<&str> = words.iter().map(String::as_str).collect();
    let specific: Option<&str> = match (w.as_slice(), low.as_str()) {
        // Top-level app guesses
        (&[], "inbox" | "email" | "emails") => Some("rg in ~/Mail/iCloud/inbox/ (refresh with `icloud mail sync`)"),
        (&[], "archive") => Some("rg in ~/Mail/iCloud/archive/ (refresh with `icloud mail sync`)"),
        (&[], "sent") => Some("rg in ~/Mail/iCloud/sent/ (refresh with `icloud mail sync`)"),
        (&[], "note") => Some("read/edit ~/Documents/Notes/*.md (`icloud notes status`)"),
        (&[], "reminder" | "task" | "tasks" | "todo" | "todos") => {
            Some("read/edit ~/Documents/Reminders/*.md (`icloud reminders status`)")
        }
        (&[], "contact") => Some("rg in ~/Contacts/iCloud/contacts.jsonl (`icloud contacts sync`)"),
        (&[], "photo" | "pictures") => Some("icloud photos search"),
        (&[], "event" | "events" | "agenda" | "cal") => {
            Some("read ~/Calendar/iCloud/YYYY-MM.md (`icloud calendar sync`)")
        }
        (&[], "file" | "files") => Some("ls \"~/iCloud Drive\" (`icloud drive status`)"),
        (&[], "device" | "devices" | "locate") => Some("icloud findmy list"),
        (&[], "login" | "signin" | "sign-in") => Some("icloud auth sign-in"),
        (&[], "logout" | "signout" | "sign-out") => Some("icloud auth sign-out"),
        (&[], "status" | "doctor") => Some("icloud auth status"),
        (&[], "messages" | "imessage") => Some("Linux has no iMessage; use wacli, tgcli, or sigcli"),
        // Mail guesses
        (&["mail"], "inbox" | "threads" | "thread" | "ls" | "search" | "find" | "show" | "read" | "get" | "view") => {
            Some("read/rg ~/Mail/iCloud/<mailbox>/*.md (refresh with `icloud mail sync`)")
        }
        (&["mail"], "archive") => Some("icloud mail edit <id> --mailbox archive (or read ~/Mail/iCloud/archive/)"),
        (&["mail"], "sent") => Some("read ~/Mail/iCloud/sent/ (refresh with `icloud mail sync`)"),
        (&["mail"], "compose" | "draft") => Some(
            "write ~/Mail/iCloud/Drafts/<slug>.md (YAML frontmatter to:/subject:), then `icloud mail send --draft-file <file> --yes`",
        ),
        (&["mail"], "markread" | "mark-read" | "mark_read") => Some("icloud mail edit <id> --read"),
        (&["mail"], "unread") => Some("icloud mail edit <id> --unread"),
        (&["mail"], "addresses") => Some("icloud mail address list"),
        (&["mail"], "raw") => Some("icloud mail export <message-id>"),
        // Calendar guesses
        (
            &["calendar"],
            "today" | "tomorrow" | "week" | "agenda" | "ls" | "search" | "find" | "show" | "event" | "read",
        ) => Some("read/rg ~/Calendar/iCloud/YYYY-MM.md (refresh with `icloud calendar sync`)"),
        (&["calendar"], "calendars") => Some("icloud calendar calendar list"),
        // Reminders guesses
        (&["reminders"], "ls" | "search" | "find" | "show" | "read" | "list-all") => {
            Some("read/rg ~/Documents/Reminders/*.md")
        }
        (&["reminders"], "done" | "complete" | "check") => Some("icloud reminders edit <id> --done"),
        (&["reminders"], "undone" | "uncomplete" | "reopen") => Some("icloud reminders edit <id> --undone"),
        // Notes guesses
        (&["notes"], "list" | "ls" | "search" | "find" | "show" | "read" | "cat" | "view") => {
            Some("read/rg ~/Documents/Notes/*.md directly")
        }
        (
            &["notes"],
            "add" | "new" | "create" | "edit" | "write" | "toggle" | "delete" | "rm" | "folder" | "folders"
            | "new-folder",
        ) => Some(
            "edit files/folders in ~/Documents/Notes directly, then `git -C ~/Documents/Notes commit -am \"WHY\" && icloud notes sync`",
        ),
        (&["notes"], "commit") => Some("git -C ~/Documents/Notes commit -am \"WHY\" && icloud notes sync"),
        (&["notes"], "history" | "diff") => Some("git -C ~/Documents/Notes log -p -- <note>"),
        (&["notes"], "revert" | "restore") => Some("git -C ~/Documents/Notes checkout -- <note>"),
        (&["notes"], "pull") => Some("icloud notes sync --only pull"),
        (&["notes"], "push") => Some("icloud notes sync --only push"),
        (&["notes"], "attach") => Some("icloud notes attachment add <note> <file>"),
        (&["notes"], "detach") => Some("icloud notes attachment delete <note> <file> --yes"),
        (&["notes"], "export-pdf") => Some("icloud notes export <note>"),
        // Contacts, Drive, Photos, Find My, Auth guesses
        (&["contacts"], "list" | "ls" | "search" | "find" | "show" | "read") => {
            Some("rg in ~/Contacts/iCloud/contacts.jsonl (refresh with `icloud contacts sync`)")
        }
        (&["contacts"], "refresh") => Some("icloud contacts sync"),
        (&["drive"], "list" | "ls" | "search" | "find" | "show" | "read") => {
            Some("ls/fd/rg in \"~/iCloud Drive\" directly")
        }
        (&["photos"], "list" | "ls" | "show" | "read" | "album" | "albums") => Some(
            "icloud photos search (or `sqlite3 -readonly -json ~/.local/share/icloud-photos/catalog.db \"SELECT ...\"`)",
        ),
        (&["photos"], "download" | "thumb") => Some("icloud photos export <id>"),
        (&["photos"], "upload") => Some("icloud photos add <file>"),
        (&["photos"], "restore") => Some("icloud photos undelete <id>"),
        (&["photos"], "prune-cache") => Some("icloud photos prune"),
        (&["findmy"], "history") => Some(
            "sqlite3 -readonly -json ~/.local/share/icloud-findmy/history.db \"SELECT * FROM history ORDER BY ts DESC LIMIT 50\"",
        ),
        (&["findmy"], "devices") => Some("icloud findmy list"),
        (&["findmy"], "play-sound" | "ring" | "ping") => Some("icloud findmy sound <name> --yes"),
        (&["auth"], "login" | "signin") => Some("icloud auth sign-in"),
        (&["auth"], "logout" | "signout") => Some("icloud auth sign-out"),
        (&["auth"], "authorize-find-my") => Some("icloud auth sign-in --find-my"),
        (&["auth"], "set-password") => Some("icloud auth password add"),
        (&["auth"], "forget-password") => Some("icloud auth password delete --yes"),
        _ => None,
    };
    if let Some(cmd) = specific {
        return Some(cmd.to_string());
    }
    // Generic verb mapping when the target app actually owns a visible canonical verb.
    let [app] = w.as_slice() else { return None };
    let (canonical, suffix) = match low.as_str() {
        "read" | "get" | "view" | "cat" | "info" => ("show", " <id>"),
        "create" | "new" => ("add", " --help"),
        "update" | "modify" | "set" | "rename" | "move" => ("edit", " --help"),
        "remove" | "rm" | "trash" => ("delete", " <id> --yes"),
        "ls" | "all" => ("list", ""),
        "find" | "query" | "grep" => ("search", " \"<words>\""),
        _ => return None,
    };
    find(root, &format!("{app}.{canonical}"))
        .filter(|c| !c.is_hide_set())
        .map(|_| format!("icloud {app} {canonical}{suffix}"))
}

fn suggest_flag(words: &[String], bad_arg: &str) -> Option<String> {
    let w: Vec<&str> = words.iter().map(String::as_str).collect();
    match (w.as_slice(), bad_arg) {
        (&["mail", "list"], "--folder") => Some("icloud mail list --mailbox inbox|archive|sent|all".into()),
        (&["mail", "send"] | &["mail", "reply"] | &["mail", "forward"], "--text") => {
            Some("pass -m \"<text>\" (or --message / --body)".into())
        }
        (&["mail", "list"], "--query" | "-q") => Some("rg \"<words>\" ~/Mail/iCloud/".into()),
        (&["calendar", "list"], "--query" | "-q") => Some("rg \"<words>\" ~/Calendar/iCloud/".into()),
        (&["reminders", "list"], "--query" | "-q") => Some("rg \"<words>\" ~/Documents/Reminders/".into()),
        (&["photos", "search"], "--favourite") => Some("icloud photos search --favorite".into()),
        _ => None,
    }
}

/// The leaf of the parsed command line: its path (`mail.draft.add`) and its matches.
fn leaf(matches: &ArgMatches) -> (String, &ArgMatches) {
    let mut path = Vec::new();
    let mut m = matches;
    while let Some((name, sub)) = m.subcommand() {
        path.push(name.to_string());
        m = sub;
    }
    (path.join("."), m)
}

fn flag(m: &ArgMatches, id: &str) -> bool {
    m.try_get_one::<bool>(id).ok().flatten().copied().unwrap_or(false)
}

/// What `--dry-run` prints for a command whose record says `icloud` answers it: the request as parsed.
fn echo(path: &str, cmd: &clap::Command, m: &ArgMatches) -> Response {
    let mut arguments = Map::new();
    for arg in schema::own_arguments(cmd) {
        let id = arg.get_id().as_str();
        if matches!(id, "dry_run" | "yes") {
            continue;
        }
        let value = if matches!(arg.get_action(), clap::ArgAction::SetTrue) {
            json!(flag(m, id))
        } else {
            let Ok(Some(raw)) = m.try_get_raw(id) else { continue };
            let values: Vec<String> = raw.map(|v| v.to_string_lossy().into_owned()).collect();
            let multiple = matches!(arg.get_action(), clap::ArgAction::Append)
                || arg.get_num_args().is_some_and(|n| n.max_values() > 1);
            if multiple {
                json!(values)
            } else {
                json!(values.into_iter().next())
            }
        };
        arguments.insert(id.to_string(), value);
    }
    let command = format!("icloud {}", path.replace('.', " "));
    let summary = format!("Would run {command}; nothing was changed (dry run)");
    Response::new(
        json!({ "dry_run": true, "command": command, "arguments": arguments }),
        summary,
    )
}

/// The subcommand of `root` at `path`.
fn find<'a>(root: &'a clap::Command, path: &str) -> Option<&'a clap::Command> {
    path.split('.').try_fold(root, |cmd, name| cmd.find_subcommand(name))
}

fn run(argv: Vec<OsString>) -> u8 {
    let mode_before_parse = output::argv_mode();
    let mut raw = Args::command();
    let matches = match raw.try_get_matches_from_mut(&argv) {
        Ok(m) => m,
        Err(e) if !e.use_stderr() => {
            if e.kind() == clap::error::ErrorKind::DisplayHelp
                && let Err(decorated) = tree().try_get_matches_from(&argv)
            {
                let _ = decorated.print();
            } else {
                let _ = e.print();
            }
            return EXIT_OK;
        }
        Err(e) => return usage_error(&e, &argv, mode_before_parse),
    };
    let args = match Args::from_arg_matches(&matches) {
        Ok(a) => a,
        Err(e) => return usage_error(&e, &argv, mode_before_parse),
    };
    let mode = args.out.mode();
    let (path, m) = leaf(&matches);
    if let Some((_, record)) = schema::record(&path) {
        if record.effect.asks() && !flag(m, "yes") && !flag(m, "dry_run") && !output::interactive(mode) {
            let command = format!("icloud {}", path.replace('.', " "));
            let past = match record.effect {
                schema::Effect::Send => "sent",
                schema::Effect::Delete => "deleted",
                _ => "changed",
            };
            return CliError::new(
                "usage",
                EXIT_ERROR,
                format!(
                    "{command} asks before it {}s, and nobody can be asked here; nothing was {past}",
                    record.effect.name()
                ),
            )
            .hint(format!(
                "Nothing was {past}. Try: `{command} ... --dry-run` to preview, or confirm with the user and pass `--yes`"
            ))
            .report(mode);
        }
        if record.effect.changes() && record.dry_run == DryRun::Echo && flag(m, "dry_run") {
            let cmd = find(&raw, &path).expect("a parsed command is in the tree");
            return echo(&path, cmd, m).print(mode);
        }
    }
    icloud_sessiond::cli::refresh_skill();
    let finish = |outcome: Result<Response, CliError>| match outcome {
        Ok(response) => response.print(mode),
        Err(e) => e.report(mode),
    };
    match args.app {
        App::Auth(cli) => finish(icloud_sessiond::cli::run(cli, mode)),
        App::Skill(icloud_sessiond::cli::SkillCommand::Show) => {
            print!("{}", icloud_sessiond::cli::SKILL_BODY);
            EXIT_OK
        }
        App::Skill(command) => finish(icloud_sessiond::cli::skill(command)),
        App::Leave(args) => finish(icloud_sessiond::cli::leave(args, mode)),
        App::Mail(cli) => icloud_mail::cli::run(cli, mode),
        App::Calendar(cli) => icloud_calendar::cli::run(cli, mode),
        App::Contacts(cli) => icloud_contacts::cli::run(*cli, mode),
        App::Notes(cli) => icloud_notes::command::run(cli, mode),
        App::Reminders(cli) => icloud_reminders::cli::run(cli, mode),
        App::Drive(cli) => icloud_drive::cli::run(cli, mode),
        App::Photos(cli) => icloud_photos::cli::run(cli, mode),
        App::Findmy(cli) => icloud_findmy::cli::run(cli, mode),
        App::Open { reference } => open(&reference, &argv, mode),
        App::Bar => bar::run().print(mode),
        App::Schema { path, markdown } => print_schema(&tree(), path.as_deref(), markdown, mode),
    }
}

/// The apps `icloud open <app>:<id>` hands an id to, as `icloud <app> open <id>`.
const OPENS: &[&str] = &[
    "mail",
    "calendar",
    "contacts",
    "notes",
    "reminders",
    "drive",
    "photos",
    "findmy",
];

/// `icloud open <app>:<id>`: runs `icloud <app> open <id>`, with the same output flags.
fn open(reference: &str, argv: &[OsString], mode: Mode) -> u8 {
    let Some((app, id)) = reference
        .split_once(':')
        .filter(|(app, id)| OPENS.contains(app) && !id.is_empty())
    else {
        return CliError::new("usage", EXIT_ERROR, format!("{reference:?} is not <app>:<id>"))
            .hint(format!("Try: icloud open <app>:<id> (apps: {})", OPENS.join(", ")))
            .report(mode);
    };
    let flags = argv.iter().skip(1).filter(|a| {
        a.to_str()
            .is_some_and(|a| ["--json", "--styled", "--quiet", "--ids-only", "--count"].contains(&a))
    });
    let mut again: Vec<OsString> = vec!["icloud".into()];
    again.extend(flags.cloned());
    again.extend([app.into(), "open".into(), "--".into(), id.into()]);
    run(again)
}

fn print_schema(root: &clap::Command, path: Option<&str>, markdown: bool, mode: Mode) -> u8 {
    let data = match path {
        None => schema::document(root),
        Some(path) => match schema::select(root, path) {
            Some(v) => v,
            None => {
                return CliError::new("not_found", EXIT_ERROR, format!("no command {path}"))
                    .hint("Try: icloud schema (lists every command's path)")
                    .report(mode);
            }
        },
    };
    let one;
    let commands: &[Value] = match &data {
        Value::Object(o) if o.contains_key("commands") => o["commands"].as_array().map(Vec::as_slice).unwrap_or(&[]),
        Value::Array(a) => a.as_slice(),
        v => {
            one = [v.clone()];
            &one
        }
    };
    if markdown {
        print!("{}", schema::markdown(commands));
        return EXIT_OK;
    }
    let paths: Vec<String> = commands
        .iter()
        .filter_map(|c| c["path"].as_str().map(str::to_string))
        .collect();
    let summary = match paths.len() {
        1 => format!("the command {}", paths[0]),
        n => format!("{n} commands"),
    };
    Response::new(data, summary.clone())
        .human(format!("{}\n\n{summary}", paths.join("\n")))
        .ids(paths)
        .print(mode)
}

fn main() {
    let argv: Vec<OsString> = std::env::args_os().collect();
    if let Some(name) = argv
        .first()
        .and_then(|a| Path::new(a).file_name())
        .and_then(|n| n.to_str())
    {
        match name {
            "icloud-sessiond" => {
                unsafe { libc::prctl(libc::PR_SET_NAME, c"icloud-sessiond".as_ptr(), 0, 0, 0) };
                std::process::exit(sessiond_bin::main().into());
            }
            "icloud-session-signin" => {
                unsafe { libc::prctl(libc::PR_SET_NAME, c"icloud-session-".as_ptr(), 0, 0, 0) };
                std::process::exit(signin_bin::main().into());
            }
            _ => {}
        }
    }
    std::process::exit(run(argv).into());
}

#[cfg(test)]
mod tests;
