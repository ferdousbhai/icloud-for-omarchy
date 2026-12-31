//! The engine's own commands: `check`, `sync --dry-run` (`push --dry-run`)
//! and `leave` become the engine, in the vault, so its output and exit code
//! are the command's. What is checked is how the engine is run, and what is
//! refused before it is.

use std::fs;
use std::path::Path;

use serde_json::json;

use crate::world::World;

/// Runs `args` with the recording engine and gives the run with the one
/// engine command line that was not `vault-info` or `commit --dry-run`.
fn recorded(w: &World, args: &[&str]) -> (crate::world::Run, String) {
    let (engine, log) = w.recording_engine();
    let _ = fs::remove_file(&log);
    let run = w.cmd(args).env("ICLOUD_NOTES_SYNC_BIN", &engine).run();
    let lines = fs::read_to_string(&log).unwrap_or_default();
    let mut ran: Vec<&str> = lines
        .lines()
        .filter(|l| !l.contains(" vault-info ") && !l.contains(" commit --dry-run"))
        .collect();
    assert_eq!(ran.len(), 1, "{lines}");
    (run, ran.remove(0).to_string())
}

fn argv(vault: &Path, args: &str) -> String {
    format!("cwd={} lock=no argv={args}", vault.display())
}

#[test]
fn the_engines_commands_run_the_engine_in_the_vault() {
    let Some(w) = World::seeded() else { return };
    let v = &w.vault;
    assert_eq!(
        recorded(&w, &["check", "ALPHA"]).1,
        argv(v, "--json check --file Notes/Alpha.md")
    );
    assert_eq!(
        recorded(&w, &["sync", "--dry-run"]).1,
        argv(v, "--json push --dry-run --committed")
    );
}

#[test]
fn the_output_flags_and_the_wait_go_to_the_engine_as_given() {
    let Some(w) = World::seeded() else { return };
    let v = &w.vault;
    let (_, ran) = recorded(&w, &["--quiet", "check", "alpha"]);
    assert_eq!(ran, argv(v, "--quiet check --file Notes/Alpha.md"));
    let (_, ran) = recorded(&w, &["check", "alpha", "--styled"]);
    assert_eq!(ran, argv(v, "--styled check --file Notes/Alpha.md"));
    assert_eq!(
        recorded(&w, &["--count", "--ids-only", "sync", "--dry-run"]).0.out,
        "stub-id\n"
    );
    let (_, ran) = recorded(&w, &["--wait", "5", "--quiet", "sync", "--dry-run"]);
    assert_eq!(ran, argv(v, "--quiet --wait 5 push --dry-run --committed"));
    let (_, ran) = recorded(&w, &["sync", "--dry-run", "--json", "--wait=7"]);
    assert_eq!(ran, argv(v, "--json --wait 7 push --dry-run --committed"));
}

#[test]
fn the_engines_exit_code_and_error_are_the_commands() {
    let Some(w) = World::seeded() else { return };
    let dry = w
        .cmd(["--json", "sync", "--dry-run"])
        .env("ICLOUD_NOTES_SYNC_STUB_EXIT", "1")
        .env("ICLOUD_NOTES_SYNC_STUB_ERROR", "some_code")
        .run();
    assert_eq!((dry.code, dry.out.as_str()), (1, ""), "{dry:#?}");
    assert_eq!(
        dry.error_doc(),
        json!({"ok": false, "error": {"code": "some_code", "message": "stub failure"}})
    );
}

#[test]
fn the_note_is_found_here_before_the_engine_runs() {
    let Some(w) = World::seeded() else { return };
    let (engine, log) = w.recording_engine();
    w.cmd(["check", "no such note"])
        .env("ICLOUD_NOTES_SYNC_BIN", &engine)
        .run()
        .fails("not_found");
    w.cmd(["check", "same title"])
        .env("ICLOUD_NOTES_SYNC_BIN", &engine)
        .run()
        .fails("ambiguous");
    let ran = fs::read_to_string(&log).unwrap_or_default();
    assert!(
        ran.lines()
            .all(|l| l.contains(" vault-info ") || l.contains(" commit --dry-run")),
        "{ran}"
    );
}

#[test]
fn leave_hands_the_vault_to_the_engine() {
    let Some(w) = World::seeded() else { return };
    let vault = w.vault.display().to_string();
    let (left, ran) = recorded(&w, &["leave"]);
    assert_eq!(ran, argv(&w.vault, &format!("--json leave {vault}")));
    assert_eq!(
        (left.code, left.err),
        (1, format!("stub: unknown args: --json leave {vault}\n"))
    );
    assert_eq!(
        recorded(&w, &["--styled", "leave", "--yes"]).1,
        argv(&w.vault, &format!("--styled leave {vault} --yes"))
    );
}

#[test]
fn without_the_engine_they_say_it_is_missing() {
    let Some(w) = World::seeded() else { return };
    let nowhere = w.scratch().join("no-engine");
    for args in [
        vec!["check"],
        vec!["sync", "--dry-run"],
        vec!["leave"],
        vec!["sync"],
        vec!["sync", "--only", "pull"],
        vec!["sync", "--only", "push"],
    ] {
        let said = w
            .cmd(&args)
            .env("ICLOUD_NOTES_SYNC_BIN", &nowhere)
            .run()
            .fails("sync_tool_missing");
        assert_eq!(said.0, "the sync engine (icloud-notes-sync) is missing.", "{args:?}");
        assert_eq!(
            said.1, "Reinstall icloud-notes: sudo pacman -S icloud-notes",
            "{args:?}"
        );
    }
    // What the engine has no part in still works.
    w.cmd(["resolve", "beta", "--keep", "local"])
        .env("ICLOUD_NOTES_SYNC_BIN", &nowhere)
        .run()
        .ok();
}

#[test]
fn they_need_a_cloned_vault_except_leave() {
    let Some(w) = World::new() else { return };
    for args in [vec!["sync", "--dry-run"], vec!["check"]] {
        w.run(&args).fails("not_cloned");
    }
    let (message, hint) = w.run(["leave"]).fails("error");
    assert_eq!(
        (message, hint.as_str()),
        (format!("cannot enter {}", w.vault.display()), "")
    );
    fs::create_dir(&w.vault).unwrap();
    let left = w.run(["leave"]);
    assert_eq!(left.code, 1);
    assert!(left.err.starts_with("stub: unknown args: --json leave "), "{left:#?}");
}
