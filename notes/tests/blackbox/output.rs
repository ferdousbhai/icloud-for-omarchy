//! The output contract: the envelope when piped, the flags that pick another
//! mode and how they combine, what `--ids-only` and `--count` print for each
//! kind of result, and where a failure goes.

use std::fs;

use serde_json::json;

use crate::world::{APPLE_ID, World};

#[test]
fn piped_output_is_the_envelope_and_json_asks_for_the_same() {
    let Some(w) = World::seeded() else { return };
    let piped = w.run(["status"]);
    let data = piped.ok();
    assert_eq!(data["notes"], 7);
    assert_eq!(data["apple_id"], APPLE_ID);
    assert_eq!(piped.summary(), format!("7 notes, signed in as {APPLE_ID}"));
    assert_eq!(w.json(["status"]).doc(), piped.doc());
    assert!(piped.out.ends_with("\n}\n"), "{piped:#?}");
}

#[test]
fn quiet_prints_the_data_alone() {
    let Some(w) = World::seeded() else { return };
    let quiet = w.run(["--quiet", "status"]);
    assert_eq!((quiet.code, quiet.err.as_str()), (0, ""));
    assert_eq!(quiet.doc(), w.run(["status"]).data());
    let resolved = w.run(["--quiet", "resolve", "beta", "--keep", "local"]);
    assert_eq!(
        resolved.doc(),
        json!({"action": "resolve", "path": "Work/Beta.md", "choices": ["local", "local"]})
    );
}

#[test]
fn the_strongest_flag_wins() {
    let Some(w) = World::seeded() else { return };
    let envelope = w.run(["status"]);
    let quiet = w.run(["--quiet", "status"]);
    let text = w.run(["--styled", "status"]);
    assert_eq!(w.run(["--quiet", "--count", "--json", "--styled", "status"]).out, "7\n");
    assert_eq!(w.run(["--json", "--quiet", "--styled", "status"]).out, quiet.out);
    assert_eq!(w.run(["--styled", "--json", "status"]).doc(), envelope.doc());
    assert!(text.out.starts_with("Vault:       "), "{text:#?}");
    assert_eq!(text.err, "");

    // On a command with ids, --ids-only beats --count, --quiet, --json, and --styled.
    let ids = w.run([
        "--json",
        "--count",
        "--ids-only",
        "--quiet",
        "--styled",
        "resolve",
        "beta",
        "--keep",
        "local",
    ]);
    assert_eq!(ids.out, "Work/Beta.md\n");
}

#[test]
fn ids_only_prints_what_each_command_is_about() {
    let Some(w) = World::seeded() else { return };
    let pic = w.scratch().join("pic.png");
    fs::write(&pic, b"png").unwrap();
    let ids = |args: &[&str]| {
        let r = w.run(args);
        assert_eq!((r.code, r.err.as_str()), (0, ""), "{r:#?}");
        r.out
    };
    assert_eq!(
        ids(&["--ids-only", "resolve", "beta", "--keep", "local"]),
        "Work/Beta.md\n"
    );
    assert_eq!(
        ids(&["--ids-only", "attachment", "add", "alpha", pic.to_str().unwrap()]),
        "Notes/Alpha.md\n"
    );
    assert_eq!(
        ids(&["--ids-only", "attachment", "delete", "alpha", "pic.png", "--yes"]),
        "Notes/Alpha.md\n"
    );
}

#[test]
fn ids_only_on_a_result_without_ids_prints_the_data_and_says_so() {
    let Some(w) = World::seeded() else { return };
    let status = w.run(["status", "--ids-only"]);
    assert_eq!(status.code, 0);
    assert_eq!(
        status.err,
        "note: this command has no ids to list; printing its result instead\n"
    );
    assert_eq!(status.doc(), w.run(["status", "--quiet"]).doc());
    let sync = w.run(["sync", "--ids-only"]);
    assert_eq!(
        sync.err,
        "note: this command has no ids to list; printing its result instead\n"
    );
    assert_eq!(sync.doc()["ok"], true);
}

#[test]
fn count_prints_one_number() {
    let Some(w) = World::seeded() else { return };
    let count = |args: &[&str]| {
        let r = w.run(args);
        assert_eq!((r.code, r.err.as_str()), (0, ""), "{r:#?}");
        r.out
    };
    assert_eq!(count(&["--count", "status"]), "7\n");
    assert_eq!(count(&["--count", "resolve", "beta", "--keep", "local"]), "1\n");
    assert_eq!(count(&["--count", "sync"]), "2\n");
    assert_eq!(count(&["--count", "sync", "--only", "pull"]), "1\n");
}

#[test]
fn text_mode_prints_the_commands_own_text() {
    let Some(w) = World::seeded() else { return };
    let not_committed = "Not committed: `git commit -m WHY && icloud notes sync` sends it to iCloud.\n";
    let r = w.text(["resolve", "beta", "--keep", "local"]);
    assert_eq!((r.code, r.err.as_str()), (0, ""), "{r:#?}");
    assert_eq!(
        r.out,
        format!("Resolved 2 conflict block(s) in Work/Beta.md\n{not_committed}")
    );
}

#[test]
fn control_characters_never_reach_a_terminal_or_an_id_line() {
    let Some(w) = World::seeded() else { return };
    w.write(
        "Notes/tab\there\nnow.md",
        "# Named\n<<<<<<< local\na\n=======\nb\n>>>>>>> remote\n",
    );
    let ids = w.run(["--ids-only", "resolve", "Named", "--keep", "local"]);
    assert_eq!(ids.out, "Notes/tab here now.md\n");
}

#[test]
fn text_beyond_ascii_comes_through_whole() {
    let Some(w) = World::seeded() else { return };
    w.write(
        "Notes/Żółw.md",
        "# Żółw 🐢\n<<<<<<< local\nnaïve\n=======\n日本語\n>>>>>>> remote\n",
    );
    let resolved = w.run(["resolve", "żółw 🐢", "--keep", "both"]);
    assert!(resolved.out.contains("Notes/Żółw.md"), "{}", resolved.out);
    assert!(w.read("Notes/Żółw.md").contains("naïve\n日本語\n"));
}

#[test]
fn a_failure_is_the_error_object_in_every_machine_mode() {
    let Some(w) = World::seeded() else { return };
    let message = "no note \"nothing like it\"";
    let hint = "Name the note by its path in the vault (e.g. Groceries.md), or a unique title.";
    for flags in [
        vec![],
        vec!["--json"],
        vec!["--quiet"],
        vec!["--ids-only"],
        vec!["--count"],
        vec!["--count", "--styled"],
    ] {
        let said = w
            .run(
                flags
                    .iter()
                    .copied()
                    .chain(["resolve", "nothing like it", "--keep", "local"]),
            )
            .fails("not_found");
        assert_eq!((said.0.as_str(), said.1.as_str()), (message, hint), "{flags:?}");
    }
    w.text(["resolve", "nothing like it", "--keep", "local"])
        .fails_in_text(message, hint);
    let (said, hint) = w.json(["resolve", "alpha", "--keep", "local"]).fails("no_conflicts");
    assert_eq!(
        (said.as_str(), hint.as_str()),
        ("Notes/Alpha.md has no conflict to resolve", "")
    );
    w.text(["resolve", "alpha", "--keep", "local"])
        .fails_in_text("Notes/Alpha.md has no conflict to resolve", "");
}
