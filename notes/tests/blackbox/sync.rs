//! sync, pull, push and clone through the stub engine: what is checked
//! before the engine runs, how it is run, how its answer becomes the result
//! (the runs, the log, the failure and the exit code), when icloud-session
//! is told about a refused sign-in, and a change's `--push`.

use std::fs;

use serde_json::{Value, json};

use crate::world::{Cmd, DSID, Run, SIGN_IN_HINT, SYNCS, World};

const OFFLINE: &str = "iCloud could not be reached (offline: dns error: no network)";
const NETWORK_HINT: &str = "check the network connection and try again";
const REFUSED: &str = "Notes/Big.md: server rejected the delete: BAD_REQUEST";
const SESSION_HINT: &str = "check that icloud-sessiond is installed and the D-Bus session bus is running";

/// The stub's switches, by their short names.
fn stub<'w>(cmd: Cmd<'w>, switches: &[(&str, &str)]) -> Cmd<'w> {
    switches
        .iter()
        .fold(cmd, |c, (k, v)| c.env(&format!("ICLOUD_NOTES_SYNC_STUB_{k}"), v))
}

/// A sync that ran and failed: exit `exit`, nothing on stderr, and the
/// result in an envelope whose own `ok` is true, with `ok: false` and the
/// failure inside. Gives the data.
#[track_caller]
fn failed(run: &Run, exit: i32, code: &str) -> Value {
    assert_eq!((run.code, run.err.as_str()), (exit, ""), "{run:#?}");
    let data = run.data();
    assert_eq!(
        (&data["ok"], &data["error"]["code"]),
        (&json!(false), &json!(code)),
        "{run:#?}"
    );
    data
}

fn ran(command: &str, exit: i32, result: Value) -> Value {
    json!({"command": command, "ok": exit == 0, "exit_code": exit, "result": result})
}

fn error(code: &str, message: &str) -> Value {
    json!({"error": {"code": code, "message": message}})
}

// ---- what is checked first ----------------------------------------------------

#[test]
fn syncing_needs_a_cloned_vault_the_engine_and_a_sign_in_in_that_order() {
    let Some(mut w) = World::new() else { return };
    let nowhere = w.scratch().join("no-engine");
    for command in SYNCS {
        let (message, _) = w
            .cmd(command)
            .env("ICLOUD_NOTES_SYNC_BIN", &nowhere)
            .run()
            .fails("not_cloned");
        assert_eq!(message, format!("no notes cloned at {}", w.vault.display()));
    }
    w.state("in-body", &[], None);
    w.session.set_signed_in(false);
    for command in [SYNCS[0], SYNCS[1], SYNCS[2], &["clone"]] {
        if command != ["clone"] {
            w.cmd(command)
                .env("ICLOUD_NOTES_SYNC_BIN", &nowhere)
                .run()
                .fails("sync_tool_missing");
            let held = w.hold_lock("Notes (pid 1)");
            w.run(command).fails("vault_busy");
            drop(held);
        }
    }
    for command in SYNCS {
        let (message, hint) = w.run(command).fails("sign_in_required");
        assert_eq!(
            (message.as_str(), hint.as_str()),
            ("sign in to iCloud required", SIGN_IN_HINT)
        );
        w.text(command)
            .fails_in_text("sign in to iCloud required", SIGN_IN_HINT);
    }
    w.session.stop();
    for command in SYNCS {
        let (message, hint) = w.run(command).fails("session_service");
        assert_eq!(
            (message.as_str(), hint.as_str()),
            (
                "icloud-session is not available, so the sign-in is unknown",
                SESSION_HINT
            )
        );
    }
    let no_bus = w
        .cmd(["sync"])
        .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent/bus")
        .run();
    no_bus.fails("session_service");
    assert_eq!(w.stub_log(), [""; 0]);
    assert_eq!((w.session.sign_ins(), w.session.reports()), (0, 0));
}

// ---- runs that work --------------------------------------------------------------

#[test]
fn sync_is_one_engine_run_reported_as_a_push_and_a_pull() {
    let Some(w) = World::seeded() else { return };
    let log = "$ icloud-notes-sync --quiet sync --committed\nFetching changes from iCloud...\n(exit 0)\npush:\nstub push ok\npull:\nstub pull ok";
    let sync = w.run(["sync"]);
    assert_eq!(
        sync.ok(),
        json!({
            "ok": true,
            "runs": [ran("push", 0, json!({"stub": "push", "ok": true})), ran("pull", 0, json!({"stub": "pull", "ok": true}))],
            "log": log,
        })
    );
    assert_eq!(sync.summary(), "sync done");
    assert_eq!(w.stub_log(), ["sync"]);
    let text = w.text(["sync"]);
    assert_eq!((text.code, text.out, text.err.as_str()), (0, format!("{log}\n"), ""));
}

#[test]
fn pull_and_push_are_runs_of_their_own() {
    let Some(w) = World::seeded() else { return };
    let pull = w.run(["sync", "--only", "pull"]);
    assert_eq!(
        pull.ok(),
        json!({
            "ok": true,
            "runs": [ran("pull", 0, json!({"stub": "pull", "ok": true}))],
            "log": "$ icloud-notes-sync --json pull\n(exit 0)\nstub pull ok",
        })
    );
    assert_eq!(pull.summary(), "pull done");
    let push = w.run(["sync", "--only", "push"]);
    assert_eq!(
        push.ok()["log"],
        "$ icloud-notes-sync --json push --committed\n(exit 0)\nstub push ok"
    );
    assert_eq!(push.summary(), "push done");
    assert_eq!(w.stub_log(), ["pull", "push"]);
    let text = w.text(["sync", "--only", "pull"]);
    assert_eq!(
        (text.out.as_str(), text.err.as_str()),
        ("$ icloud-notes-sync --json pull\n(exit 0)\nstub pull ok\n", "")
    );
}

#[test]
fn what_a_pull_brought_is_there_when_the_command_ends() {
    let Some(w) = World::seeded() else { return };
    let added = w.path("Notes/Added.md");
    let sync = w.cmd(["sync"]).env("ICLOUD_NOTES_SYNC_STUB_PULL_ADDS", &added).run();
    let data = sync.ok();
    assert_eq!(data["runs"][1]["result"]["added"], 1);
    assert!(
        data["log"]
            .as_str()
            .unwrap()
            .ends_with(&format!("pull:\nstub pull ok\nadded: {}", added.display()))
    );
    assert_eq!(w.read("Notes/Added.md"), "# Added\nfrom iCloud\n");
}

#[test]
fn a_change_left_for_the_next_push_is_no_failure() {
    let Some(w) = World::seeded() else { return };
    let sync = stub(w.cmd(["sync"]), &[("PUSH_SKIPPED", "1")]).run();
    let data = sync.ok();
    assert_eq!(data["ok"], true);
    assert!(data.get("error").is_none());
    assert_eq!(
        data["runs"][0]["result"]["entries"][0]["outcome"],
        json!({
            "succeeded": true,
            "skipped": true,
            "message": "Notes/Alpha.md: changed here while it was being pushed - not sent yet",
        })
    );
    assert!(
        data["log"]
            .as_str()
            .unwrap()
            .contains("not sent yet\nPushed 0 note(s)\npull:")
    );
}

// ---- runs that fail --------------------------------------------------------------

#[test]
fn no_network_is_said_in_this_tools_words() {
    let Some(w) = World::seeded() else { return };
    let offline = error("offline", "offline: dns error: no network");
    let sync = stub(w.cmd(["sync"]), &[("OFFLINE", "1")]).run();
    assert_eq!(
        failed(&sync, 1, "offline"),
        json!({
            "ok": false,
            "error": {"code": "offline", "message": OFFLINE, "hint": NETWORK_HINT},
            "runs": [ran("push", 1, offline.clone()), ran("pull", 1, offline)],
            "log": format!("$ icloud-notes-sync --quiet sync --committed\n(exit 1)\npush: {OFFLINE}; the next sync tries again."),
        })
    );
    assert_eq!(sync.summary(), format!("sync failed: {OFFLINE}"));
    let text = stub(w.cmd(["sync"]).styled(), &[("OFFLINE", "1")]).run();
    assert_eq!(text.code, 1);
    assert_eq!(
        text.out,
        format!(
            "$ icloud-notes-sync --quiet sync --committed\n(exit 1)\npush: {OFFLINE}; the next sync tries again.\n"
        )
    );
    assert_eq!(text.err, format!("error: {OFFLINE}\nhint: {NETWORK_HINT}\n"));
    let pull = stub(w.cmd(["sync", "--only", "pull"]), &[("OFFLINE", "1")]).run();
    let data = failed(&pull, 1, "offline");
    assert_eq!(
        data["error"],
        json!({"code": "offline", "message": OFFLINE, "hint": NETWORK_HINT})
    );
    assert_eq!(
        data["log"],
        format!("$ icloud-notes-sync --json pull\n(exit 1)\npull: {OFFLINE}; the next sync tries again.")
    );
    assert_eq!(
        failed(&stub(w.cmd(["sync"]), &[("PUSH_FAIL", "network")]).run(), 1, "network")["error"]["hint"],
        NETWORK_HINT
    );
    assert_eq!(w.session.reports(), 0);
}

#[test]
fn the_engines_own_error_comes_through_with_its_exit() {
    let Some(w) = World::seeded() else { return };
    let mismatch = [
        ("EXIT", "1"),
        ("ERROR", "account_mismatch"),
        ("MESSAGE", "another account's vault"),
        ("HINT", "use its own vault"),
    ];
    let said = json!({"code": "account_mismatch", "message": "another account's vault", "hint": "use its own vault"});
    let sync = stub(w.cmd(["sync"]), &mismatch).run();
    assert_eq!(
        failed(&sync, 1, "account_mismatch"),
        json!({
            "ok": false,
            "error": said,
            "runs": [ran("push", 1, json!({"error": said})), ran("pull", 1, json!({"error": said}))],
            "log": "$ icloud-notes-sync --quiet sync --committed\nstub: failing with account_mismatch\n(exit 1)\n\
                    sync failed: another account's vault\nuse its own vault",
        })
    );
    assert_eq!(sync.summary(), "sync failed: another account's vault");
    assert_eq!(
        failed(
            &stub(w.cmd(["sync", "--only", "pull"]), &mismatch).run(),
            1,
            "account_mismatch"
        )["error"],
        said
    );
    let text = stub(w.cmd(["sync", "--only", "push"]).styled(), &mismatch).run();
    assert_eq!(
        (text.code, text.err.as_str()),
        (1, "error: another account's vault\nhint: use its own vault\n")
    );
    assert!(
        text.out
            .ends_with("(exit 1)\npush failed: another account's vault\nuse its own vault\n"),
        "{text:#?}"
    );
    assert_eq!(w.session.reports(), 0);
    let unavailable = stub(
        w.cmd(["sync", "--only", "pull"]),
        &[("EXIT", "1"), ("ERROR", "cloudkit_request_failed")],
    )
    .run();
    let data = failed(&unavailable, 1, "cloudkit_request_failed");
    assert_eq!(
        data["error"],
        json!({"code": "cloudkit_request_failed", "message": "stub failure"})
    );
}

#[test]
fn the_worse_half_of_a_sync_decides() {
    let Some(w) = World::seeded() else { return };
    let halves = |push: &str, pull: &str| stub(w.cmd(["sync"]), &[("PUSH_FAIL", push), ("PULL_FAIL", pull)]).run();
    failed(&halves("cloudkit_request_failed", "bad_response"), 1, "bad_response");
    failed(
        &halves("bad_response", "cloudkit_request_failed"),
        1,
        "cloudkit_request_failed",
    );
    failed(&halves("too_many_deletions", "internal"), 1, "too_many_deletions");
    failed(&halves("internal", "network"), 1, "network");
    failed(&halves("bad_response", "account_mismatch"), 1, "account_mismatch");
    failed(&halves("account_mismatch", "bad_response"), 1, "account_mismatch");
    let tie = halves("first", "second");
    let data = failed(&tie, 1, "second");
    assert_eq!(
        data["error"],
        json!({"code": "second", "message": "stub pull failed with second"})
    );
    assert_eq!(
        data["runs"],
        json!([
            ran("push", 1, error("first", "stub push failed with first")),
            ran("pull", 1, error("second", "stub pull failed with second"))
        ])
    );
    assert_eq!(
        data["log"],
        "$ icloud-notes-sync --quiet sync --committed\n(exit 1)\npush failed: stub push failed with first\npull failed: stub pull failed with second"
    );
    let one = stub(w.cmd(["sync"]), &[("PULL_FAIL", "bad_response")]).run();
    let data = failed(&one, 1, "bad_response");
    assert_eq!(data["runs"][0], ran("push", 0, json!({"stub": "push", "ok": true})));
}

#[test]
fn a_failure_that_says_nothing_is_sync_failed() {
    let Some(w) = World::seeded() else { return };
    let silent = stub(
        w.cmd(["sync", "--only", "pull"]),
        &[("EXPIRED", "1"), ("SIGNIN", "marker")],
    )
    .run();
    assert_eq!(
        failed(&silent, 1, "sync_failed"),
        json!({
            "ok": false,
            "error": {"code": "sync_failed", "message": "pull failed; see the log"},
            "runs": [ran("pull", 1, Value::Null)],
            "log": "$ icloud-notes-sync --json pull\nRun \"icloud-md reauthenticate\" to sign in interactively.\n(exit 1)",
        })
    );
    assert_eq!(silent.summary(), "pull failed: pull failed; see the log");
    assert_eq!(w.session.reports(), 0);
}

#[test]
fn a_change_icloud_refused_fails_the_push_and_the_pull_still_runs() {
    let Some(w) = World::seeded() else { return };
    let sync = stub(w.cmd(["sync"]), &[("PUSH_REFUSED", "1")]).run();
    let data = failed(&sync, 1, "push_rejected");
    assert_eq!(data["error"], json!({"code": "push_rejected", "message": REFUSED}));
    assert_eq!(
        data["runs"],
        json!([
            ran("push", 1, error("push_rejected", REFUSED)),
            ran("pull", 0, json!({"stub": "pull", "ok": true}))
        ])
    );
    assert_eq!(
        data["log"],
        format!(
            "$ icloud-notes-sync --quiet sync --committed\nFetching changes from iCloud...\n(exit 1)\npush:\n{REFUSED}\nPushed 0 note(s)\n\
             push failed: {REFUSED}\npull:\nstub pull ok"
        )
    );
    let push = stub(w.cmd(["sync", "--only", "push"]), &[("PUSH_REFUSED", "1")]).run();
    let data = failed(&push, 1, "push_rejected");
    assert_eq!(data["error"]["message"], REFUSED);
    assert_eq!(
        data["log"],
        format!(
            "$ icloud-notes-sync --json push --committed\n(exit 1)\n{REFUSED}\nPushed 0 note(s)\npush failed: {REFUSED}"
        )
    );
}

// ---- a refused sign-in ---------------------------------------------------------------

#[test]
fn a_refused_sign_in_is_reported_to_icloud_session() {
    let Some(w) = World::seeded() else { return };
    let message = "sign in to iCloud required: iCloud refused the sign-in; icloud-session was told";
    let engine_said =
        json!({"error": {"code": "sign_in_required", "message": "sign in to iCloud required", "hint": SIGN_IN_HINT}});
    let pull = stub(w.cmd(["sync", "--only", "pull"]), &[("EXPIRED", "1")]).run();
    assert_eq!(
        failed(&pull, 1, "sign_in_required"),
        json!({
            "ok": false,
            "error": {"code": "sign_in_required", "message": message, "hint": SIGN_IN_HINT},
            "runs": [ran("pull", 1, engine_said.clone())],
            "log": format!("$ icloud-notes-sync --json pull\n(exit 1)\npull failed: sign in to iCloud required\n{SIGN_IN_HINT}"),
        })
    );
    assert_eq!(w.session.reports(), 1);
    let sync = stub(w.cmd(["sync"]), &[("EXPIRED", "1")]).run();
    assert_eq!(
        failed(&sync, 1, "sign_in_required")["runs"],
        json!([ran("push", 1, engine_said)])
    );
    assert_eq!(sync.summary(), format!("sync failed: {message}"));
    assert_eq!(w.session.reports(), 2);
    let bare = stub(
        w.cmd(["sync", "--only", "pull"]),
        &[("EXPIRED", "1"), ("SIGNIN", "code")],
    )
    .run();
    let data = failed(&bare, 1, "sync_failed");
    assert_eq!(data["error"]["message"], "pull failed; see the log");
    assert_eq!(data["runs"], json!([ran("pull", 1, Value::Null)]));
    assert_eq!(
        data["log"],
        "$ icloud-notes-sync --json pull\nsign in to iCloud required\n(exit 1)"
    );
    assert_eq!(w.session.reports(), 2);
    assert_eq!(w.session.sign_ins(), 0, "a command never opens the sign-in window");
}

#[test]
fn a_session_apple_rejected_is_not_reported_again() {
    let Some(w) = World::seeded() else { return };
    let rejected = "Apple refused the iCloud session although icloud-sessiond still holds it (HTTP 401)";
    let pull = stub(
        w.cmd(["sync", "--only", "pull"]),
        &[("EXPIRED", "1"), ("SIGNIN", "rejected")],
    )
    .run();
    let data = failed(&pull, 1, "session_rejected");
    assert_eq!(
        data["error"],
        json!({"code": "session_rejected", "message": rejected, "hint": SIGN_IN_HINT})
    );
    let both = stub(
        w.cmd(["sync"]),
        &[
            ("PUSH_FAIL", "cloudkit_request_failed"),
            ("PULL_FAIL", "session_rejected"),
        ],
    )
    .run();
    let data = failed(&both, 1, "session_rejected");
    assert_eq!(
        data["error"],
        json!({"code": "session_rejected", "message": "stub pull failed with session_rejected"})
    );
    assert!(!both.out.contains("icloud-session was told"));
    assert_eq!(w.session.reports(), 0);
}

#[test]
fn a_sign_in_icloud_session_vouches_for_is_tried_once_more() {
    let Some(w) = World::seeded() else { return };
    w.session.vouch();
    let retried = stub(
        w.cmd(["sync", "--only", "pull"]),
        &[("EXPIRED", "pull"), ("PULL_FAIL", "cloudkit_transient")],
    )
    .run();
    let data = failed(&retried, 1, "cloudkit_transient");
    let commands: Vec<&str> = data["runs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["command"].as_str().unwrap())
        .collect();
    assert_eq!(commands, ["pull", "push", "pull"]);
    assert_eq!(w.session.reports(), 1);
    assert_eq!(w.stub_log(), ["pull", "sync"]);
    let again = stub(w.cmd(["sync"]), &[("EXPIRED", "1")]).run();
    failed(&again, 1, "sign_in_required");
    assert_eq!(w.stub_log(), ["pull", "sync", "sync", "sync"]);
    assert_eq!(w.session.reports(), 3);
}

// ---- uncommitted & refused changes ----------------------------------------------------------

#[test]
fn a_push_icloud_cannot_take_says_why() {
    let Some(w) = World::seeded() else { return };
    let cannot = |args: &[&str]| stub(w.cmd(args), &[("PUSH_CANNOT", "Work/Beta.md")]).run();
    let reason = "line 3 (\"---\"): a horizontal rule has no Apple Notes equivalent - leave a blank line";
    let refused = json!([{"file": "Work/Beta.md", "resolution": "refused", "reason": reason}]);

    let resolved = cannot(&["resolve", "beta", "--keep", "local", "--push"]);
    assert_eq!(resolved.code, 1, "{}", resolved.err);
    let envelope: Value = serde_json::from_str(&resolved.out).unwrap();
    assert_eq!(envelope["data"]["sync"]["refused"], refused);
    assert_eq!(cannot(&["sync"]).ok()["refused"], refused);
}

#[test]
fn a_sync_says_what_nobody_committed() {
    let Some(w) = World::seeded() else { return };
    let changes = [("UNCOMMITTED", r#"[{"kind":"update","file":"Work/Beta.md"}]"#)];
    let sync = stub(w.cmd(["sync"]), &changes).run();
    assert_eq!(
        sync.ok()["uncommitted"],
        json!([{"kind": "update", "file": "Work/Beta.md"}])
    );
    let text = stub(w.cmd(["sync"]).styled(), &changes).run();
    assert!(
        text.out
            .ends_with("\nNot committed (`git commit -m WHY && icloud notes sync`): Work/Beta.md\n"),
        "{text:#?}"
    );
    let status = stub(w.cmd(["status"]), &changes).run();
    assert_eq!(
        (&status.ok()["uncommitted"][0]["file"], &status.ok()["unsent"]),
        (&json!("Work/Beta.md"), &json!([]))
    );
}

#[test]
fn mass_deletions_are_not_confirmed_by_push_or_timer() {
    let Some(w) = World::seeded() else { return };
    let too_many = [("TOO_MANY", "1")];
    let changed = stub(w.cmd(["resolve", "beta", "--keep", "local", "--push"]), &too_many).run();
    assert_eq!(
        (changed.code, &changed.data()["sync"]["error"]["code"]),
        (1, &json!("too_many_deletions"))
    );
    w.write(".icloud-notes/edited-in-notes.json", r#"["Notes/Alpha.md"]"#);
    let background = stub(w.cmd(["background"]), &too_many).run();
    assert_eq!(background.code, 1, "{background:#?}");
    assert!(!w.exists(".icloud-notes/edited-in-notes.json"));
    assert_eq!(stub(w.cmd(["background"]), &too_many).run().code, 0);
    assert_eq!(
        w.stub_log(),
        [
            "commit --file Work/Beta.md",
            "background --commit Notes/Alpha.md",
            "background"
        ]
    );
}

#[test]
fn the_timer_commits_what_a_window_that_ended_left() {
    let Some(w) = World::seeded() else { return };
    let left = ".icloud-notes/edited-in-notes.json";
    w.write(left, r#"["Notes/Alpha.md","Work"]"#);
    let offline = stub(w.cmd(["background"]), &[("OFFLINE", "1")]).run();
    assert_eq!(offline.code, 0, "{offline:#?}");
    assert_eq!(w.stub_log(), ["background --commit Notes/Alpha.md --commit Work"]);
    assert!(!w.exists(left));
    w.write(left, r#"["Work"]"#);
    stub(w.cmd(["background"]), &[("EXIT", "1")]).run();
    assert!(w.exists(left));
}

// ---- a change's --push ----------------------------------------------------------------------

#[test]
fn a_change_with_push_syncs_after_it_under_the_same_lock() {
    let Some(w) = World::seeded() else { return };
    let pic = w.scratch().join("pic.png");
    fs::write(&pic, b"png").unwrap();
    let pushed = w.run(["attachment", "add", "alpha", pic.to_str().unwrap(), "--push"]);
    let data = pushed.ok();
    assert_eq!(data["path"], "Notes/Alpha.md");
    assert_eq!(data["sync"], w.run(["sync"]).ok());
    assert_eq!(pushed.summary(), "Attached pic.png to Notes/Alpha.md; synced");
    assert_eq!(w.stub_log(), ["commit --file Notes/Alpha.md", "sync", "sync"]);
    for args in [
        vec!["resolve", "beta", "--keep", "local", "--push"],
        vec!["recover", "tangle", "--strip", "--push"],
        vec!["attachment", "delete", "alpha", "pic.png", "--yes", "--push"],
    ] {
        assert_eq!(w.run(&args).ok()["sync"]["ok"], true, "{args:?}");
    }
    assert_eq!(w.stub_log().len(), 9);
    w.run(["resolve", "alpha", "--keep", "local", "--push"])
        .fails("no_conflicts");
    assert_eq!(w.stub_log().len(), 9);
}

#[test]
fn a_change_stays_done_when_its_push_fails() {
    let Some(mut w) = World::seeded() else { return };
    let offline = stub(
        w.cmd(["resolve", "beta", "--keep", "local", "--push"]),
        &[("OFFLINE", "1")],
    )
    .run();
    assert_eq!((offline.code, offline.err.as_str()), (1, ""));
    let data = offline.data();
    assert_eq!(
        data["sync"]["error"],
        json!({"code": "offline", "message": format!("resolve done here, but not synced: {OFFLINE}"), "hint": NETWORK_HINT})
    );
    assert_eq!(
        (&data["sync"]["ok"], data["sync"]["runs"].as_array().unwrap().len()),
        (&json!(false), 2)
    );
    assert_eq!(
        offline.summary(),
        "Resolved 2 conflict block(s) in Work/Beta.md; not synced"
    );
    assert!(!w.read("Work/Beta.md").contains("<<<<<<<"));

    w.session.set_signed_in(false);
    let signed_out = w.run(["recover", "tangle", "--strip", "--push"]);
    assert_eq!(signed_out.code, 1);
    let data = signed_out.data();
    assert_eq!(data["action"], "recover");
    assert_eq!(
        data["sync"],
        json!({"ok": false, "error": {
            "code": "sign_in_required",
            "message": "recover done here, but not synced: sign in to iCloud required",
            "hint": SIGN_IN_HINT,
        }})
    );

    w.session.stop();
    let pic = w.scratch().join("pic.png");
    fs::write(&pic, b"png").unwrap();
    let unknown = w.run(["attachment", "add", "alpha", pic.to_str().unwrap(), "--push"]);
    assert_eq!(
        (unknown.code, &unknown.data()["sync"]["error"]["code"]),
        (1, &json!("session_service"))
    );
    let missing = w
        .cmd(["attachment", "delete", "alpha", "pic.png", "--yes", "--push"])
        .env("ICLOUD_NOTES_SYNC_BIN", w.scratch().join("no-engine"))
        .run();
    assert_eq!(
        (missing.code, &missing.data()["sync"]["error"]["code"]),
        (1, &json!("sync_tool_missing"))
    );
}

// ---- clone ---------------------------------------------------------------------------------------

#[test]
fn clone_fills_a_new_vault_as_the_signed_in_account() {
    let Some(w) = World::new() else { return };
    let (engine, log) = w.recording_engine();
    let vault = w.vault.display().to_string();
    let cloned = w
        .cmd(["clone"])
        .env("ICLOUD_NOTES_SYNC_BIN", &engine)
        .env("ICLOUD_NOTES_SYNC_STUB_CLONE", "1")
        .run();
    let command = format!("--json clone --account {DSID} {vault}");
    assert_eq!(
        cloned.ok(),
        json!({
            "ok": true,
            "runs": [ran("clone", 0, json!({"written": 1}))],
            "log": format!("$ icloud-notes-sync {command}\n(exit 0)\nCloned 1 notes"),
        })
    );
    assert_eq!(cloned.summary(), "clone done");
    assert_eq!(w.run(["clone", "--count"]).code, 1, "cloned once");
    let ran_engine = fs::read_to_string(&log).unwrap();
    assert!(
        ran_engine.contains(&format!("cwd={vault} lock=yes argv={command}\n")),
        "{ran_engine}"
    );
    assert_eq!(w.read("Notes/Cloned.md"), "---\napple-note-id: id-c\n---\n# Cloned\n");
    assert_eq!(w.json(["status"]).ok()["notes"], 1);
    let (message, hint) = w.run(["clone"]).fails("already_cloned");
    assert_eq!(message, format!("{vault} is already cloned"));
    assert_eq!(hint, "Run `icloud notes sync --only pull` to fetch what changed.");
}

#[test]
fn clone_signed_out_does_nothing_but_make_the_directory() {
    let Some(w) = World::new() else { return };
    w.session.set_signed_in(false);
    w.run(["clone"]).fails("sign_in_required");
    assert!(w.vault.is_dir() && !w.exists(".icloud-notes"));
    assert_eq!(w.session.sign_ins(), 0, "never a sign-in window");
}

#[test]
fn a_clone_that_fails_reports_the_engines_error() {
    let Some(w) = World::new() else { return };
    let partial = stub(w.cmd(["clone"]), &[("CLONE", "partial")]).run();
    let data = failed(&partial, 1, "cloudkit_request_failed");
    assert_eq!(
        data["error"],
        json!({"code": "cloudkit_request_failed", "message": "Attachment download failed: HTTP 410"})
    );
    assert_eq!(partial.summary(), "clone failed: Attachment download failed: HTTP 410");
    assert!(w.exists("Notes/Cloned.md"));
    w.run(["sync", "--only", "pull"]).ok();
}
