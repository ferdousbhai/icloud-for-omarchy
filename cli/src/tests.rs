//! The parser and the records hold together, and every command keeps the grammar (docs/CLI.md, "The grammar").

use super::*;
use crate::schema::{self, Effect};

fn leaves() -> Vec<(String, clap::Command)> {
    let root = tree();
    schema::leaves(&root).into_iter().map(|(p, c)| (p, c.clone())).collect()
}

fn has(cmd: &clap::Command, id: &str) -> bool {
    cmd.get_arguments().any(|a| a.get_id() == id)
}

#[test]
fn the_parser_is_well_formed() {
    tree().debug_assert();
}

#[test]
fn every_command_has_a_record_and_every_record_a_command() {
    let paths: Vec<String> = leaves().into_iter().map(|(p, _)| p).collect();
    let missing: Vec<&String> = paths.iter().filter(|p| schema::record(p).is_none()).collect();
    assert!(
        missing.is_empty(),
        "commands with no record in cli/src/records/: {missing:?}"
    );
    let stray: Vec<&str> = records::APPS
        .iter()
        .flat_map(|app| app.records.iter().map(|r| r.path))
        .filter(|p| !paths.iter().any(|q| q == p))
        .collect();
    assert!(stray.is_empty(), "records naming no command: {stray:?}");
    let mut seen = std::collections::HashSet::new();
    for app in records::APPS {
        for r in app.records {
            assert!(seen.insert(r.path), "two records for {}", r.path);
            assert!(!r.data.is_empty(), "{}: no data shape", r.path);
            if !app.name.is_empty() {
                assert!(
                    r.path.starts_with(&format!("{}.", app.name)),
                    "{} is not {}'s",
                    r.path,
                    app.name
                );
            }
        }
    }
}

#[test]
fn every_command_keeps_the_grammar() {
    let mut wrong = Vec::new();
    for (path, cmd) in leaves() {
        let (_, r) = schema::record(&path).unwrap();
        if r.effect.changes() && !has(&cmd, "dry_run") {
            wrong.push(format!("{path} changes something and has no --dry-run"));
        }
        if !r.effect.changes() && has(&cmd, "dry_run") {
            wrong.push(format!("{path} only reads and has a --dry-run"));
        }
        if r.effect.asks() && !has(&cmd, "yes") {
            wrong.push(format!("{path} {}s and has no --yes", r.effect.name()));
        }
        if r.effect == Effect::Read && has(&cmd, "yes") {
            wrong.push(format!("{path} only reads and has a --yes"));
        }
        let verb = path.rsplit('.').next().unwrap_or_default();
        if matches!(verb, "list" | "search") {
            for id in ["limit", "page_token", "all"] {
                if !has(&cmd, id) {
                    wrong.push(format!("{path} has no --{}", id.replace('_', "-")));
                }
            }
            if r.effect != Effect::Read {
                wrong.push(format!("{path} is a {verb} that changes something"));
            }
        }
        for id in ["dry_run", "yes", "limit", "page_token", "all"] {
            if let Some(arg) = cmd.get_arguments().find(|a| a.get_id() == id) {
                let long = id.replace('_', "-");
                if arg.get_long() != Some(long.as_str()) {
                    wrong.push(format!("{path}: {id} is not spelled --{long}"));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn the_schema_describes_every_command() {
    let root = tree();
    let doc = schema::document(&root);
    let commands = doc["commands"].as_array().unwrap();
    assert_eq!(commands.len(), schema::leaves(&root).len());
    let list = commands.iter().find(|c| c["path"] == "mail.list").unwrap();
    assert_eq!(list["effect"], "read");
    assert_eq!(list["needs_sign_in"], true);
    let mailbox = list["arguments"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["name"] == "mailbox")
        .unwrap();
    assert_eq!(mailbox["default"], "inbox");
    assert_eq!(mailbox["values"], json!(["inbox", "archive", "sent", "all"]));
    let send = commands.iter().find(|c| c["path"] == "mail.send").unwrap();
    assert_eq!(
        (send["effect"].as_str(), send["dry_run"].as_str()),
        (Some("send"), Some("native"))
    );
    assert!(send["errors"].as_array().unwrap().contains(&json!("sign_in_required")));
    let data_dir = commands.iter().find(|c| c["path"] == "contacts.status").unwrap()["arguments"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["name"] == "data_dir")
        .cloned()
        .unwrap();
    assert_eq!(data_dir["inherited"], true);
    assert_eq!(
        schema::select(&root, "notes.attachment")
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert!(schema::select(&root, "nothing").is_none());
}

/// `icloud schema --markdown` renders a section for every leaf command.
#[test]
fn schema_markdown_renders_every_command() {
    let root = tree();
    let commands = schema::document(&root)["commands"].as_array().unwrap().clone();
    let rendered = schema::markdown(&commands);
    for c in &commands {
        let command = c["command"].as_str().unwrap();
        assert!(
            rendered.contains(&format!("#### `{command}`")),
            "schema --markdown missing section for `{command}`"
        );
    }
}

#[test]
fn a_usage_error_names_the_command_in_its_hint() {
    let argv: Vec<OsString> = ["icloud", "--json", "notes", "attachment", "add", "--nope"]
        .iter()
        .map(OsString::from)
        .collect();
    assert_eq!(command_words(&argv), ["notes", "attachment", "add"]);
}

#[test]
fn usage_errors_give_self_healing_try_hints() {
    let hint_of = |args: &[&str]| -> String {
        let argv: Vec<OsString> = args.iter().map(OsString::from).collect();
        let err = Args::command().try_get_matches_from(&argv).unwrap_err();
        let words = command_words(&argv);
        usage_hint_for(&err, &argv, &words)
    };
    let cases = [
        (&["icloud", "inbox"][..], "Try: rg in ~/Mail/iCloud/inbox/"),
        (&["icloud", "mail", "read", "t1"][..], "Try: read/rg ~/Mail/iCloud/"),
        (&["icloud", "mail", "draft"][..], "Try: write ~/Mail/iCloud/Drafts/"),
        (
            &["icloud", "mail", "list", "--folder", "inbox"][..],
            "Try: icloud mail list --mailbox",
        ),
        (
            &["icloud", "calendar", "today"][..],
            "Try: read/rg ~/Calendar/iCloud/YYYY-MM.md",
        ),
        (
            &["icloud", "reminders", "done", "r1"][..],
            "Try: icloud reminders edit <id> --done",
        ),
        (&["icloud", "notes", "list"][..], "Try: read/rg ~/Documents/Notes/*.md"),
        (
            &["icloud", "notes", "commit"][..],
            "Try: git -C ~/Documents/Notes commit",
        ),
        (
            &["icloud", "contacts", "search", "acme"][..],
            "Try: rg in ~/Contacts/iCloud/contacts.jsonl",
        ),
        (&["icloud", "drive", "list"][..], "Try: ls/fd/rg in \"~/iCloud Drive\""),
        (
            &["icloud", "photos", "search", "--kind", "painting"][..],
            "Try: --kind photo|video|live|screenshot",
        ),
        (
            &["icloud", "photos", "search", "--favourite"][..],
            "Try: icloud photos search --favorite",
        ),
        (
            &["icloud", "findmy", "history"][..],
            "Try: sqlite3 -readonly -json ~/.local/share/icloud-findmy/history.db",
        ),
        (
            &["icloud", "findmy", "locate"][..],
            "Try: icloud findmy locate <NAME|ID>",
        ),
        (&["icloud", "auth", "login"][..], "Try: icloud auth sign-in"),
    ];
    for (args, expected) in cases {
        let hint = hint_of(args);
        assert!(hint.contains(expected), "{args:?} -> {hint}");
    }
}

#[test]
fn cross_os_parity_flags_parse_cleanly() {
    let cases: &[&[&str]] = &[
        &[
            "icloud",
            "mail",
            "send",
            "--to",
            "a@b.com",
            "--subject",
            "Hi",
            "--body",
            "Hello",
            "--dry-run",
        ],
        &[
            "icloud",
            "calendar",
            "add",
            "--title",
            "Lunch",
            "--start",
            "2026-10-15 12:30",
        ],
        &["icloud", "reminders", "add", "--title", "Buy milk", "--priority", "1"],
        &[
            "icloud",
            "contacts",
            "add",
            "--first",
            "Ada",
            "--last",
            "Lovelace",
            "--dry-run",
        ],
    ];
    for args in cases {
        let res = Args::command().try_get_matches_from(*args);
        assert!(res.is_ok(), "{args:?} failed to parse: {}", res.unwrap_err());
    }
}

/// `icloud schema` says what each argument is: none goes without a description.
#[test]
fn every_argument_says_what_it_is() {
    let root = tree();
    let doc = schema::document(&root);
    let bare: Vec<String> = doc["commands"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|c| {
            let path = c["path"].as_str().unwrap().to_string();
            c["arguments"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|a| a["description"].as_str().unwrap_or_default().is_empty())
                .map(move |a| format!("{path} {}", a["name"]))
                .collect::<Vec<_>>()
        })
        .collect();
    assert!(bare.is_empty(), "arguments with no description:\n{}", bare.join("\n"));
}
