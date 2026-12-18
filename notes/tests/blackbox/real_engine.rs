//! The commands with the real engine instead of the stub, replaying iCloud
//! answers the engine's own tests recorded (its cassettes): what this tool
//! sends the engine and reads back from it, checked against what the engine
//! really takes and prints.

use std::fs;

use serde_json::json;

use crate::world::{CASSETTE_DSID, Run, World, cassette, column};

const NOTE: &str = "Test Note.md";

/// A world whose vault the real engine cloned from the recorded account.
fn cloned() -> Option<World> {
    let w = World::new()?;
    w.session.set_dsid(CASSETTE_DSID);
    let clone = replay(&w, &["clone"], "tiny-clone.json");
    let data = clone.ok();
    assert_eq!(
        (
            &data["runs"][0]["command"],
            &data["runs"][0]["ok"],
            &data["runs"][0]["result"]["written"]
        ),
        (&json!("clone"), &json!(true), &json!(1))
    );
    let log = data["log"].as_str().unwrap();
    assert!(
        log.starts_with(&format!("$ icloud-notes-sync --json clone --account {CASSETTE_DSID} ")),
        "{log}"
    );
    assert!(log.contains("Cloned 1 notes") && !log.contains(":progress:"), "{log}");
    Some(w)
}

fn replay(w: &World, args: &[&str], name: &str) -> Run {
    w.cmd(args).replay(&cassette(name)).run()
}

#[test]
fn clone_writes_the_vault_the_commands_then_read() {
    let Some(w) = cloned() else { return };
    assert!(w.read(NOTE).contains("apple-note-id: "));
    // vault-info, as the note list reads it: the note is tracked (not
    // "new"), and its folder is the default one.
    let list = replay(&w, &["list"], "tiny-lookup.json").ok();
    assert_eq!(column(&list, "path"), [NOTE]);
    assert_eq!(list[0]["flags"], json!([]));
    assert!(list[0]["id"].is_string());
    let folders = replay(&w, &["folder", "list"], "tiny-lookup.json").ok();
    // The default folder is the vault's top, no directory of its own: the
    // Notes entry, after All Notes.
    assert_eq!(
        folders,
        json!([
            {"folder": "", "name": "All Notes", "notes": 1, "default": false},
            {"folder": ".", "name": "Notes", "notes": 1, "default": true},
        ])
    );
    let status = replay(&w, &["status"], "tiny-lookup.json").ok();
    assert_eq!(
        (&status["cloned"], &status["title_mode"], &status["flagged"]),
        (&json!(true), &json!("in-body"), &json!({}))
    );
    assert_eq!(
        replay(&w, &["add", "Beside"], "tiny-lookup.json").ok()["path"],
        "Beside.md"
    );
}

#[test]
fn a_sync_with_nothing_to_do_reports_both_halves() {
    let Some(w) = cloned() else { return };
    let sync = replay(&w, &["sync"], "tiny-pull-noop.json");
    let data = sync.ok();
    let (push, pull) = (&data["runs"][0], &data["runs"][1]);
    assert_eq!(
        (&push["command"], &push["ok"], &push["exit_code"]),
        (&json!("push"), &json!(true), &json!(0))
    );
    assert_eq!(
        (
            &push["result"]["dryRun"],
            &push["result"]["pushed"],
            &push["result"]["unchanged"]
        ),
        (&json!(false), &json!(0), &json!(1))
    );
    assert_eq!(
        (&pull["command"], &pull["ok"], &pull["result"]["added"]),
        (&json!("pull"), &json!(true), &json!(0))
    );
    assert!(pull["result"]["changes"].is_array());
    let log = data["log"].as_str().unwrap();
    assert!(
        log.starts_with("$ icloud-notes-sync --quiet sync --committed\n"),
        "{log}"
    );
    assert!(
        log.contains("pull:\nAlready up to date.") && !log.contains(":progress:"),
        "{log}"
    );
    assert_eq!(replay(&w, &["background"], "tiny-pull-noop.json").code, 0);
}

#[test]
fn a_local_edit_is_planned_by_the_engines_dry_run() {
    let Some(w) = cloned() else { return };
    // A Syncthing conflict copy beside the note is no second note: to the
    // engine a warning, here a flag, and the note itself is still written.
    let copy = "Test Note.sync-conflict-20261114-101500-ABCDEF7.md";
    w.write(copy, w.read(NOTE));
    w.write(NOTE, format!("{}\nA line added locally.", w.read(NOTE)));
    let dry = || replay(&w, &["--quiet", "sync", "--dry-run"], "tiny-lookup.json");
    assert_eq!(dry().doc()["entries"], json!([]), "not committed yet");
    let status = replay(&w, &["status"], "tiny-lookup.json").ok();
    assert_eq!(
        (&status["uncommitted"], &status["unsent"]),
        (&json!([{"kind": "update", "file": NOTE}]), &json!([]))
    );
    // Committed while the window holds the vault, which then sends it.
    {
        let _held = w.hold_lock("Notes (pid 1)");
        replay(&w, &["commit", NOTE, "-m", "Say more"], "tiny-lookup.json").ok();
    }
    assert_eq!(
        replay(&w, &["status"], "tiny-lookup.json").ok()["unsent"][0]["file"],
        NOTE
    );
    let dry = dry();
    assert_eq!(dry.code, 0);
    let plan = dry.doc();
    assert_eq!(plan["dryRun"], true);
    assert_eq!(plan["entries"].as_array().unwrap().len(), 1);
    let entry = &plan["entries"][0];
    assert_eq!(
        (&entry["kind"], &entry["file"], &entry["resolution"]),
        (&json!("update"), &json!(NOTE), &json!("ready"))
    );
    assert_eq!(plan["notices"].as_array().unwrap().len(), 1);
    assert_eq!(plan["notices"][0]["level"], "warn");
    assert!(
        plan["notices"][0]["message"]
            .as_str()
            .unwrap()
            .starts_with(&format!("{copy} is a Syncthing conflict copy"))
    );
    assert_eq!(
        replay(
            &w,
            &["--ids-only", "list", "--flag", "conflict-copy"],
            "tiny-lookup.json"
        )
        .out,
        format!("{copy}\n")
    );
    replay(&w, &["edit", NOTE, "--append", "--body", "more"], "tiny-lookup.json").ok();
    assert!(w.read(NOTE).ends_with("A line added locally.\nmore\n"));
}

/// What Apple Notes has nothing like is found by the engine when it plans
/// the push; the command that committed it says so.
#[test]
fn a_commit_the_engine_cannot_send_says_why() {
    let Some(w) = cloned() else { return };
    w.write("Rule.md", "# Rule\n\n***\n");
    let commit = replay(&w, &["--quiet", "commit", "Rule.md"], "tiny-pull-noop.json");
    assert_eq!(commit.code, 1, "{}", commit.err);
    let data = commit.doc();
    assert_eq!(data["committed"], json!([{"kind": "create", "file": "Rule.md"}]));
    assert_eq!(
        data["refused"],
        json!([{
            "file": "Rule.md",
            "resolution": "refused",
            "reason": "line 3 (\"***\"): a horizontal rule has no Apple Notes equivalent - leave a blank line",
        }])
    );
    assert_eq!(data["sync"]["ok"], true);
    let status = replay(&w, &["status"], "tiny-lookup.json").ok();
    assert_eq!(status["unsent"], json!([{"kind": "create", "file": "Rule.md"}]));
}

#[test]
fn what_apple_notes_cannot_hold_is_listed_before_a_commit() {
    let Some(w) = cloned() else { return };
    let none = replay(&w, &["--quiet", "check"], "tiny-pull-noop.json");
    assert_eq!(none.code, 0, "{}", none.err);
    assert_eq!(none.doc(), json!({"checked": 0, "problems": [], "notices": []}));
    let added = replay(
        &w,
        &["add", "Plan", "--folder", ".", "--body", "One\n\n---\n\n#### Deep"],
        "tiny-pull-noop.json",
    )
    .ok();
    let problem = |line: u32, text: &str, problem: &str, instead: &str| json!({"file": "Plan.md", "line": line, "text": text, "problem": problem, "instead": instead});
    let problems = json!([
        problem(
            4,
            "---",
            "a horizontal rule has no Apple Notes equivalent",
            "leave a blank line"
        ),
        problem(
            6,
            "#### Deep",
            "a depth-4 heading has no Apple Notes equivalent (only # through ### map to Title/Heading/Subheading)",
            "write it as a ### heading, or as a line of **bold** text",
        ),
    ]);
    assert_eq!(added["problems"], problems);
    let check = replay(&w, &["--quiet", "check", "Plan"], "tiny-pull-noop.json");
    assert_eq!(check.code, 1);
    assert_eq!(check.doc(), json!({"checked": 1, "problems": problems, "notices": []}));
    // An edit that puts it right says nothing more.
    let edited = replay(
        &w,
        &["edit", "Plan", "--body", "Plan\n\n## Deep"],
        "tiny-pull-noop.json",
    )
    .ok();
    assert_eq!(edited["problems"], json!([]));
    assert_eq!(replay(&w, &["check"], "tiny-pull-noop.json").code, 0);
}

#[test]
fn history_and_diff_are_the_engines_own_answers() {
    let Some(w) = cloned() else { return };
    let history = replay(&w, &["--quiet", "history", "Test Note"], "tiny-lookup.json");
    assert_eq!(history.code, 0);
    assert_eq!(history.doc()["mode"], "epochs");
    assert!(history.doc()["epochs"].is_array());
    // An unknown version: the engine's error document (on stderr) and exit code.
    let diff = replay(&w, &["--json", "diff", "Test Note", "no-such-id"], "tiny-lookup.json");
    assert_eq!(diff.code, 1);
    assert_eq!(
        (&diff.error_doc()["ok"], &diff.error_doc()["error"]["code"]),
        (&json!(false), &json!("unknown_version_snapshot"))
    );
}

#[test]
fn a_vault_of_another_account_is_refused_by_the_engine_and_is_no_sign_in() {
    let Some(w) = cloned() else { return };
    let state = w.read(".icloud-notes/state.json");
    assert!(state.contains(&format!("\"{CASSETTE_DSID}\"")));
    fs::write(
        w.path(".icloud-notes/state.json"),
        state.replace(CASSETTE_DSID, "10000000002"),
    )
    .unwrap();
    let sync = replay(&w, &["sync"], "tiny-pull-noop.json");
    assert_eq!((sync.code, sync.err.as_str()), (1, ""));
    let data = sync.data();
    assert_eq!(
        (&data["ok"], &data["error"]["code"]),
        (&json!(false), &json!("account_mismatch"))
    );
    assert!(data["error"]["hint"].is_string());
    // The push had nothing to send and asked iCloud nothing; the pull is
    // the half that met the other account. A failure, and yet no sign-in.
    let runs = data["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 2);
    assert_eq!((&runs[0]["command"], &runs[0]["ok"]), (&json!("push"), &json!(true)));
    assert_eq!(
        (
            &runs[1]["ok"],
            &runs[1]["exit_code"],
            &runs[1]["result"]["error"]["code"]
        ),
        (&json!(false), &json!(1), &json!("account_mismatch"))
    );
    assert_eq!(w.session.reports(), 0);
}

#[test]
fn built_in_in_process_engine_runs_clone_status_commit_check_history_and_sync() {
    let Some(w) = World::new() else { return };
    w.session.set_dsid(CASSETTE_DSID);
    let run_builtin = |args: &[&str], cassette_name: &str| {
        w.cmd(args)
            .replay(&cassette(cassette_name))
            .env("ICLOUD_NOTES_SYNC_BIN", "")
            .run()
    };
    let clone = run_builtin(&["clone"], "tiny-clone.json").ok();
    assert_eq!(
        (
            &clone["runs"][0]["command"],
            &clone["runs"][0]["ok"],
            &clone["runs"][0]["result"]["written"]
        ),
        (&json!("clone"), &json!(true), &json!(1))
    );
    let status = run_builtin(&["status"], "tiny-lookup.json").ok();
    assert_eq!(
        (
            &status["cloned"],
            &status["sync_tool"],
            &status["title_mode"],
            &status["notes"]
        ),
        (&json!(true), &json!(true), &json!("in-body"), &json!(1))
    );
    let styled_status = w.cmd(["status"]).styled().env("ICLOUD_NOTES_SYNC_BIN", "").run();
    assert!(
        styled_status.out.contains("\nSync tool:   built-in\n"),
        "{styled_status:#?}"
    );

    // Edit locally -> status detects uncommitted via in-process commit --dry-run,
    // check runs in-process passthrough, commit runs in-process + sync.
    w.write(NOTE, format!("{}\nAdded via built-in engine.", w.read(NOTE)));
    let status2 = run_builtin(&["status"], "tiny-lookup.json").ok();
    assert_eq!(
        (&status2["uncommitted"], &status2["unsent"]),
        (&json!([{"kind": "update", "file": NOTE}]), &json!([]))
    );
    assert_eq!(run_builtin(&["check"], "tiny-lookup.json").code, 0);
    let history = run_builtin(&["--quiet", "history", "Test Note"], "tiny-lookup.json");
    assert_eq!(history.code, 0);
    assert_eq!(history.doc()["mode"], "epochs");

    // In-process sync with nothing committed yet (pull noop).
    let sync = run_builtin(&["sync"], "tiny-pull-noop.json").ok();
    assert_eq!(
        (
            &sync["runs"][0]["command"],
            &sync["runs"][0]["ok"],
            &sync["runs"][1]["ok"]
        ),
        (&json!("push"), &json!(true), &json!(true))
    );
}
