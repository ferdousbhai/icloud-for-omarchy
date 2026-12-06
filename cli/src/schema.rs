//! `icloud schema`: every command as data, made from the parser itself (clap's command tree: names, arguments,
//! options, their types, defaults and allowed values, the one-line description) and one [`Record`] a command
//! for what the parser does not know (what the command does to iCloud, whether it needs the sign-in, the shape
//! of its output, its error codes). The records are in `records/`, one file an app.
//!
//! `tests` hold the two together: a command with no record, or a record naming no command, fails; so does a
//! command that changes something without `--dry-run`, one that deletes or sends without `--yes`, and a
//! `list` or `search` without the paging flags (docs/CLI.md, "The grammar").

use std::any::TypeId;
use std::path::PathBuf;

use clap::{Arg, ArgAction, Command};
use serde_json::{Value, json};

use crate::records;

/// What a command does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    /// Reads: iCloud, a cache, a folder (writing at most a file the person named, or opening a window).
    Read,
    /// Adds or changes something, or syncs.
    Write,
    /// Removes something: needs `--yes` where nobody can be asked.
    Delete,
    /// Sends something on the person's behalf (mail; a sound or Lost Mode to a device): needs `--yes` too.
    Send,
}

impl Effect {
    pub fn name(self) -> &'static str {
        match self {
            Effect::Read => "read",
            Effect::Write => "write",
            Effect::Delete => "delete",
            Effect::Send => "send",
        }
    }

    /// Whether the command changes anything, and so takes `--dry-run`.
    pub fn changes(self) -> bool {
        self != Effect::Read
    }

    /// Whether the command asks first, and so takes `--yes`.
    pub fn asks(self) -> bool {
        matches!(self, Effect::Delete | Effect::Send)
    }
}

/// How a command's `--dry-run` answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DryRun {
    /// The command itself works out what it would send or change (resolving names, reading iCloud) and says it.
    Native,
    /// `icloud` answers before the command runs: `{dry_run: true, command, arguments}`, the request as parsed.
    Echo,
}

/// What the parser does not know of one command.
#[derive(Clone, Copy, Debug)]
pub struct Record {
    /// `mail.draft.add`: the words after `icloud`, joined by dots.
    pub path: &'static str,
    pub effect: Effect,
    /// Whether it needs the Apple sign-in (and so can fail with the session's codes).
    pub auth: bool,
    /// The shape of `data` in the envelope.
    pub data: &'static str,
    /// The shape of `meta`, or "" when it has none.
    pub meta: &'static str,
    /// The codes it can fail with beyond `usage`, the app's own and (with `auth`) the session's.
    pub errors: &'static [&'static str],
    pub dry_run: DryRun,
}

impl Record {
    /// A command at `path` that needs the sign-in, has no `meta`, fails only with the common codes, and whose
    /// `--dry-run` (if it changes anything) is [`DryRun::Echo`].
    pub const fn new(path: &'static str, effect: Effect) -> Record {
        Record {
            path,
            effect,
            auth: true,
            data: "",
            meta: "",
            errors: &[],
            dry_run: DryRun::Echo,
        }
    }

    /// Works on this computer alone, without the sign-in.
    pub const fn local(mut self) -> Record {
        self.auth = false;
        self
    }

    pub const fn data(mut self, data: &'static str) -> Record {
        self.data = data;
        self
    }

    pub const fn meta(mut self, meta: &'static str) -> Record {
        self.meta = meta;
        self
    }

    pub const fn errors(mut self, errors: &'static [&'static str]) -> Record {
        self.errors = errors;
        self
    }

    /// The command answers `--dry-run` itself.
    pub const fn native(mut self) -> Record {
        self.dry_run = DryRun::Native;
        self
    }
}

/// One app's records, and the codes every command of it can fail with.
pub struct App {
    /// The app's word after `icloud` ("" for the commands of `icloud` itself): its records' paths start with it.
    #[cfg_attr(not(test), allow(dead_code))]
    pub name: &'static str,
    /// Codes any command of the app can return, beyond `usage` and the session's.
    pub base: &'static [&'static str],
    pub records: &'static [Record],
}

/// The codes of a command that needs the sign-in: icloud-session's failures, as every app reports them.
pub const SESSION: &[&str] = &[
    "sign_in_required",
    "session_rejected",
    "offline",
    "network",
    "session_service",
    "keyring_unavailable",
    "bad_response",
    "http",
];

/// The arguments every command takes, which a command's own list leaves out.
pub const GLOBAL: &[&str] = &["json", "styled", "quiet", "ids_only", "count", "help", "version"];

/// The record of the command at `path`, with its app's base codes.
pub fn record(path: &str) -> Option<(&'static App, &'static Record)> {
    records::APPS
        .iter()
        .find_map(|app| app.records.iter().find(|r| r.path == path).map(|r| (app, r)))
}

/// Every leaf command of `cmd` (a command with no subcommands), with its path below the root.
#[cfg(test)]
pub fn leaves(cmd: &Command) -> Vec<(String, &Command)> {
    fn walk<'a>(cmd: &'a Command, prefix: &str, out: &mut Vec<(String, &'a Command)>) {
        for sub in cmd.get_subcommands() {
            if sub.get_name() == "help" {
                continue;
            }
            let path = if prefix.is_empty() {
                sub.get_name().to_string()
            } else {
                format!("{prefix}.{}", sub.get_name())
            };
            if sub.has_subcommands() {
                walk(sub, &path, out);
            } else {
                out.push((path, sub));
            }
        }
    }
    let mut out = Vec::new();
    walk(cmd, "", &mut out);
    out
}

fn value_type(arg: &Arg) -> &'static str {
    if matches!(arg.get_action(), ArgAction::SetTrue | ArgAction::SetFalse) {
        return "boolean";
    }
    if matches!(arg.get_action(), ArgAction::Count) {
        return "count";
    }
    if !arg.get_possible_values().is_empty() {
        return "enum";
    }
    let id = arg.get_value_parser().type_id();
    let ints = [
        TypeId::of::<u8>(),
        TypeId::of::<u16>(),
        TypeId::of::<u32>(),
        TypeId::of::<u64>(),
        TypeId::of::<usize>(),
        TypeId::of::<i32>(),
        TypeId::of::<i64>(),
    ];
    if ints.iter().any(|t| id == *t) {
        "integer"
    } else if id == TypeId::of::<f64>() {
        "number"
    } else if id == TypeId::of::<PathBuf>() {
        "path"
    } else {
        "string"
    }
}

fn text(s: Option<&clap::builder::StyledStr>) -> String {
    s.map(|s| s.to_string().trim().to_string()).unwrap_or_default()
}

fn first_line(s: &str) -> String {
    s.lines().next().unwrap_or_default().trim().to_string()
}

/// One argument or option of a command, as data.
fn argument(arg: &Arg) -> Value {
    let positional = arg.is_positional();
    let kind = if positional {
        "positional"
    } else if matches!(arg.get_action(), ArgAction::SetTrue | ArgAction::SetFalse) {
        "flag"
    } else {
        "option"
    };
    let multiple =
        matches!(arg.get_action(), ArgAction::Append) || arg.get_num_args().is_some_and(|n| n.max_values() > 1);
    let mut v = json!({
        "name": arg.get_id().as_str(),
        "kind": kind,
        "type": value_type(arg),
        "required": arg.is_required_set(),
        "multiple": multiple,
        "description": first_line(&text(arg.get_help())),
    });
    if let Some(long) = arg.get_long() {
        v["flag"] = json!(format!("--{long}"));
    }
    if let Some(short) = arg.get_short() {
        v["short"] = json!(format!("-{short}"));
    }
    if positional {
        v["value_name"] = json!(
            arg.get_value_names()
                .and_then(|n| n.first())
                .map(|n| n.to_string())
                .unwrap_or_else(|| arg.get_id().as_str().to_uppercase())
        );
    }
    let defaults: Vec<String> = arg
        .get_default_values()
        .iter()
        .map(|d| d.to_string_lossy().into_owned())
        .collect();
    if !defaults.is_empty() && kind != "flag" {
        v["default"] = if defaults.len() == 1 {
            json!(defaults[0])
        } else {
            json!(defaults)
        };
    }
    let values: Vec<String> = arg
        .get_possible_values()
        .iter()
        .filter(|p| !p.is_hide_set())
        .map(|p| p.get_name().to_string())
        .collect();
    if !values.is_empty() && kind != "flag" {
        v["values"] = json!(values);
    }
    v
}

/// The arguments of `cmd` that are its own (not the global output flags, not help).
pub fn own_arguments(cmd: &Command) -> impl Iterator<Item = &Arg> {
    cmd.get_arguments().filter(|a| !GLOBAL.contains(&a.get_id().as_str()))
}

/// The codes the command can fail with: `usage`, the app's, the session's when it needs the sign-in, its own.
pub fn errors(app: &App, r: &Record) -> Vec<&'static str> {
    let mut codes = vec!["usage"];
    codes.extend(app.base);
    if r.auth {
        codes.extend(SESSION);
    }
    codes.extend(r.errors);
    codes.sort_unstable();
    codes.dedup();
    codes
}

/// One command, as data. `path` is the record's; `cmd` the parser's command there; `inherited` the options of
/// the commands above it that it takes too (an app's `--data-dir`).
fn command(path: &str, cmd: &Command, inherited: &[&Arg]) -> Value {
    let (app, r) = record(path).unwrap_or_else(|| panic!("no record for {path}"));
    let about = first_line(&text(cmd.get_about()));
    let mut arguments: Vec<Value> = own_arguments(cmd).map(argument).collect();
    arguments.extend(inherited.iter().map(|a| {
        let mut v = argument(a);
        v["inherited"] = json!(true);
        v
    }));
    let mut v = json!({
        "path": path,
        "command": format!("icloud {}", path.replace('.', " ")),
        "description": about,
        "effect": r.effect.name(),
        "needs_sign_in": r.auth,
        "arguments": arguments,
        "output": { "data": r.data },
        "errors": errors(app, r),
    });
    if !r.meta.is_empty() {
        v["output"]["meta"] = json!(r.meta);
    }
    if r.effect.changes() {
        v["dry_run"] = json!(match r.dry_run {
            DryRun::Native => "native",
            DryRun::Echo => "echo",
        });
    }
    if cmd.is_hide_set() {
        v["hidden"] = json!(true);
    }
    v
}

/// Every command of `root`, as data, in the order of `--help`.
pub fn all(root: &Command) -> Vec<Value> {
    let mut out = Vec::new();
    fn walk(cmd: &Command, prefix: &str, inherited: &[&Arg], out: &mut Vec<Value>) {
        for sub in cmd.get_subcommands() {
            if sub.get_name() == "help" {
                continue;
            }
            let path = if prefix.is_empty() {
                sub.get_name().to_string()
            } else {
                format!("{prefix}.{}", sub.get_name())
            };
            if sub.has_subcommands() {
                let mut more: Vec<&Arg> = inherited.to_vec();
                more.extend(own_arguments(sub));
                walk(sub, &path, &more, out);
            } else {
                out.push(command(&path, sub, inherited));
            }
        }
    }
    walk(root, "", &[], &mut out);
    out
}

/// The whole schema: the program, its global options, the conventions, and every command.
pub fn document(root: &Command) -> Value {
    let globals: Vec<Value> = root
        .get_arguments()
        .filter(|a| GLOBAL.contains(&a.get_id().as_str()) && a.get_id() != "help")
        .map(argument)
        .collect();
    json!({
        "program": "icloud",
        "version": env!("CARGO_PKG_VERSION"),
        "global_options": globals,
        "conventions": {
            "envelope": "{ok: true, data, summary, meta?} on stdout (the default when stdout is not a terminal, or with --json); --quiet prints data alone",
            "error": "{ok: false, error: {code, message, hint?}} on the last line of stderr; exit 1",
            "exit_codes": {"0": "success", "1": "any failure (error.code says which); also a batch that failed for some items, with its data"},
            "paging": "--limit N, --page-token T (the meta.next_page_token of the page before), --all (up to 1000 items)",
            "dry_run": "every command whose effect is write, delete or send takes --dry-run: it prints what would be sent or changed, with data.dry_run true, changes nothing and exits 0",
            "yes": "every command whose effect is delete or send takes --yes; without it a terminal asks and anything else is refused with usage",
            "ids": "every id a command prints is taken by show, open and the other verbs of its app; icloud open <app>:<id> opens any of them",
        },
        "commands": all(root),
    })
}

/// The schema of one command, or of every command below `path` (`mail`, `mail.draft`).
pub fn select(root: &Command, path: &str) -> Option<Value> {
    let all = all(root);
    if let Some(one) = all.iter().find(|c| c["path"] == path) {
        return Some(one.clone());
    }
    let prefix = format!("{path}.");
    let some: Vec<Value> = all
        .into_iter()
        .filter(|c| c["path"].as_str().is_some_and(|p| p.starts_with(&prefix)))
        .collect();
    (!some.is_empty()).then_some(Value::Array(some))
}

fn markdown_command(c: &Value) -> String {
    let mut out = String::new();
    let hidden = if c["hidden"] == true {
        " (hidden: for a timer or a service)"
    } else {
        ""
    };
    out.push_str(&format!(
        "#### `{}`{hidden}\n\n",
        c["command"].as_str().unwrap_or_default()
    ));
    out.push_str(&format!("{}\n\n", c["description"].as_str().unwrap_or_default()));
    let mut facts = vec![format!("effect: {}", c["effect"].as_str().unwrap_or_default())];
    facts.push(if c["needs_sign_in"] == true {
        "needs the sign-in".into()
    } else {
        "works without the sign-in".into()
    });
    if let Some(d) = c["dry_run"].as_str() {
        facts.push(format!("--dry-run: {d}"));
    }
    out.push_str(&format!("{}.\n\n", facts.join("; ")));
    let args = c["arguments"].as_array().cloned().unwrap_or_default();
    if !args.is_empty() {
        out.push_str("| Argument | Type | Default | Description |\n|---|---|---|---|\n");
        for a in &args {
            let name = match a["flag"].as_str() {
                Some(flag) => match a["short"].as_str() {
                    Some(short) => format!("`{flag}`, `{short}`"),
                    None => format!("`{flag}`"),
                },
                None => format!("`{}`", a["value_name"].as_str().unwrap_or_default()),
            };
            let required = if a["required"] == true { " (required)" } else { "" };
            let ty = match a["values"].as_array() {
                Some(values) => values
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(" \\| "),
                None => a["type"].as_str().unwrap_or_default().to_string(),
            };
            let multiple = if a["multiple"] == true { ", repeatable" } else { "" };
            let default = match &a["default"] {
                Value::Null => String::new(),
                Value::String(s) => format!("`{s}`"),
                other => format!("`{other}`"),
            };
            let description = a["description"].as_str().unwrap_or_default().replace('|', "\\|");
            out.push_str(&format!(
                "| {name}{required} | {ty}{multiple} | {default} | {description} |\n"
            ));
        }
        out.push('\n');
    }
    out.push_str(&format!(
        "- data: `{}`\n",
        c["output"]["data"].as_str().unwrap_or_default()
    ));
    if let Some(meta) = c["output"]["meta"].as_str() {
        out.push_str(&format!("- meta: `{meta}`\n"));
    }
    let errors: Vec<String> = c["errors"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|e| format!("`{e}`"))
        .collect();
    out.push_str(&format!("- errors: {}\n\n", errors.join(", ")));
    out
}

/// The schema for a person: every command (or those selected) with its arguments, output and errors.
pub fn markdown(commands: &[Value]) -> String {
    let mut out = String::new();
    let mut app = "";
    for c in commands {
        let path = c["path"].as_str().unwrap_or_default();
        let this = path.split('.').next().unwrap_or_default();
        if this != app {
            app = this;
            out.push_str(&format!("### icloud {app}\n\n"));
        }
        out.push_str(&markdown_command(c));
    }
    out.trim_end().to_string() + "\n"
}

/// The parser's tree with each command's output shape at the end of its `--help`, from its record, so that the
/// help and the schema cannot say two things.
pub fn decorate(root: Command) -> Command {
    fn walk(mut cmd: Command, prefix: &str) -> Command {
        let names: Vec<String> = cmd
            .get_subcommands()
            .map(|s| s.get_name().to_string())
            .filter(|n| n != "help")
            .collect();
        for name in names {
            let path = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}.{name}")
            };
            cmd = cmd.mut_subcommand(&name, |sub| {
                if sub.has_subcommands() {
                    walk(sub, &path)
                } else if let Some((app, r)) = record(&path) {
                    let mut lines = vec![format!("JSON (data): {}", r.data)];
                    if !r.meta.is_empty() {
                        lines.push(format!("meta: {}", r.meta));
                    }
                    lines.push(format!(
                        "Effect: {}; error codes: {}.",
                        r.effect.name(),
                        errors(app, r).join(", ")
                    ));
                    let before = text(sub.get_after_help());
                    let after = if before.is_empty() {
                        lines.join("\n")
                    } else {
                        format!("{}\n\n{before}", lines.join("\n"))
                    };
                    sub.after_help(after)
                } else {
                    sub
                }
            });
        }
        cmd
    }
    walk(root, "")
}
