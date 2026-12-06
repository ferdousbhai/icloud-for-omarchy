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
    let data_dir = commands.iter().find(|c| c["path"] == "contacts.list").unwrap()["arguments"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["name"] == "data_dir")
        .cloned()
        .unwrap();
    assert_eq!(data_dir["inherited"], true);
    assert!(schema::select(&root, "mail.draft").unwrap().as_array().unwrap().len() >= 6);
    assert!(schema::select(&root, "nothing").is_none());
}

/// The reference in docs/CLI.md is `icloud schema --markdown`, so the doc cannot say other than the parser and
/// the records. `ICLOUD_SCHEMA_REGEN=1 cargo test -p icloud` writes it.
#[test]
fn the_doc_reference_is_the_schema() {
    const START: &str = "<!-- icloud schema --markdown: start -->\n";
    const END: &str = "<!-- icloud schema --markdown: end -->";
    let root = tree();
    let commands = schema::document(&root)["commands"].as_array().unwrap().clone();
    let generated = schema::markdown(&commands);
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../docs/CLI.md");
    let doc = std::fs::read_to_string(&path).unwrap();
    let (Some(start), Some(end)) = (doc.find(START), doc.find(END)) else {
        panic!("docs/CLI.md has no generated reference between {START:?} and {END:?}");
    };
    let current = &doc[start + START.len()..end];
    if current != generated {
        if std::env::var_os("ICLOUD_SCHEMA_REGEN").is_some() {
            let new = format!("{}{START}{generated}{}", &doc[..start], &doc[end..]);
            std::fs::write(&path, new).unwrap();
        } else {
            panic!(
                "docs/CLI.md's command reference is not `icloud schema --markdown`: run ICLOUD_SCHEMA_REGEN=1 cargo test -p icloud"
            );
        }
    }
}

#[test]
fn a_usage_error_names_the_command_in_its_hint() {
    let argv: Vec<OsString> = ["icloud", "--json", "mail", "draft", "add", "--nope"]
        .iter()
        .map(OsString::from)
        .collect();
    assert_eq!(command_words(&argv), ["mail", "draft", "add"]);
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
