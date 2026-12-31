//! The commands with the real engine instead of the stub, replaying iCloud
//! answers the engine's own tests recorded (its cassettes): what this tool
//! sends the engine and reads back from it, checked against what the engine
//! really takes and prints, including `.git` commit adoption.

use std::fs;
use std::process::Command;

use serde_json::json;

use crate::world::{CASSETTE_DSID, Run, World, cassette};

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
fn clone_writes_the_vault_that_status_then_reads() {
    let Some(w) = cloned() else { return };
    assert!(w.read(NOTE).contains("apple-note-id: "));
    let status = replay(&w, &["status"], "tiny-lookup.json").ok();
    assert_eq!(
        (
            &status["cloned"],
            &status["title_mode"],
            &status["flagged"],
            &status["notes"]
        ),
        (&json!(true), &json!("in-body"), &json!({}), &json!(1))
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
fn a_git_commit_is_adopted_and_planned_for_icloud() {
    let Some(w) = cloned() else { return };
    let git = |args: &[&str]| {
        let st = Command::new("git")
            .args(args)
            .current_dir(&w.vault)
            .env("GIT_AUTHOR_NAME", "Tester")
            .env("GIT_AUTHOR_EMAIL", "t@example.com")
            .env("GIT_COMMITTER_NAME", "Tester")
            .env("GIT_COMMITTER_EMAIL", "t@example.com")
            .status()
            .expect("git runs");
        assert!(st.success(), "git {args:?} failed");
    };
    git(&["init", "-q"]);
    fs::write(w.path(".gitignore"), ".icloud-notes/\n*.sync-conflict-*\n").unwrap();
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "Initial vault"]);

    // A Syncthing conflict copy beside the note is flagged, not uploaded.
    let copy = "Test Note.sync-conflict-20261114-101500-ABCDEF7.md";
    w.write(copy, w.read(NOTE));
    w.write(NOTE, format!("{}\nA line added locally.", w.read(NOTE)));

    let dry = || replay(&w, &["--quiet", "sync", "--dry-run"], "tiny-lookup.json");
    assert_eq!(dry().doc()["entries"], json!([]), "not committed in git yet");
    let status = replay(&w, &["status"], "tiny-lookup.json").ok();
    assert_eq!(
        (&status["uncommitted"], &status["unsent"]),
        (&json!([{"kind": "update", "file": NOTE}]), &json!([]))
    );
    assert_eq!(status["flagged"]["conflict-copy"], json!([copy]));

    // Committing in Git, then running sync (noop pull cassette) adopts the Git commit!
    git(&["add", NOTE]);
    git(&["commit", "-q", "-m", "Say more"]);
    // Trigger adoption via built-in engine's adopt_git_commits on a background/sync run,
    // or verify `icloud_notes_sync::cmd::commit::adopt_git_commits(&w.vault)` via real sync.
    // Let's run `sync` with offline/dry-run check: first let's adopt via sync (push fails or runs against cassette).
    // Even simpler: run `icloud-notes-sync commit` adoption via `icloud notes background` when offline!
    let _ = w
        .cmd(["background"])
        .env("ICLOUD_NOTES_SYNC_BIN", crate::world::real_engine())
        .env("ICLOUD_NOTES_SYNC_CASSETTE", cassette("tiny-lookup.json"))
        .run();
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
}

#[test]
fn what_apple_notes_cannot_hold_is_listed_by_check() {
    let Some(w) = cloned() else { return };
    let none = replay(&w, &["--quiet", "check"], "tiny-pull-noop.json");
    assert_eq!(none.code, 0, "{}", none.err);
    assert_eq!(none.doc(), json!({"checked": 0, "problems": [], "notices": []}));
    w.write("Plan.md", "# Plan\nOne\n\n---\n\n#### Deep\n");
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
    let check = replay(&w, &["--quiet", "check", "Plan"], "tiny-pull-noop.json");
    assert_eq!(check.code, 1);
    assert_eq!(check.doc(), json!({"checked": 1, "problems": problems, "notices": []}));
    w.write("Plan.md", "# Plan\n\n## Deep\n");
    assert_eq!(replay(&w, &["check"], "tiny-pull-noop.json").code, 0);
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
fn built_in_in_process_engine_runs_clone_status_check_and_sync() {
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

    w.write(NOTE, format!("{}\nAdded via built-in engine.", w.read(NOTE)));
    let status2 = run_builtin(&["status"], "tiny-lookup.json").ok();
    assert_eq!(
        (&status2["uncommitted"], &status2["unsent"]),
        (&json!([{"kind": "update", "file": NOTE}]), &json!([]))
    );
    assert_eq!(run_builtin(&["check"], "tiny-lookup.json").code, 0);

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
