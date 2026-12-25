//! What the first arguments make of a run: the version, the help, the
//! parsing of options and the usage errors.

use crate::world::{USAGE_HINT, World};

/// Every command, as `icloud notes --help` lists them.
pub const COMMANDS: [&[&str]; 25] = [
    &["status"],
    &["list"],
    &["search"],
    &["show"],
    &["add"],
    &["edit"],
    &["delete"],
    &["open"],
    &["export"],
    &["sync"],
    &["clone"],
    &["history"],
    &["diff"],
    &["revert"],
    &["resolve"],
    &["recover"],
    &["leave"],
    &["folder"],
    &["folder", "list"],
    &["folder", "add"],
    &["folder", "edit"],
    &["folder", "delete"],
    &["attachment"],
    &["attachment", "add"],
    &["attachment", "delete"],
];

#[test]
fn help_is_the_usage_text_in_every_mode() {
    let Some(w) = World::new() else { return };
    let help = w.run(["--help"]);
    assert_eq!((help.code, help.err.as_str()), (0, ""));
    assert!(
        help.out.contains("Usage: icloud notes [OPTIONS] <COMMAND>"),
        "{}",
        help.out
    );
    for command in COMMANDS.iter().filter(|c| c.len() == 1) {
        assert!(
            help.out.contains(&format!("\n  {}", command[0])),
            "help lists {command:?}"
        );
    }
    assert!(
        !help.out.contains("\n  background"),
        "the timer's command is not listed"
    );
    for args in [
        vec!["-h"],
        vec!["help"],
        vec!["--json", "--help"],
        vec!["--quiet", "--help"],
        vec!["--count", "-h"],
    ] {
        let r = w.run(&args);
        assert_eq!((r.code, r.err.as_str()), (0, ""), "{args:?}");
        assert!(r.out.contains("Usage: icloud notes [OPTIONS] <COMMAND>"), "{args:?}");
    }
}

#[test]
fn every_command_has_its_own_help() {
    let Some(w) = World::new() else { return };
    let top = w.run(["--help"]);
    assert_eq!((top.code, top.err.as_str()), (0, ""));
    for command in COMMANDS {
        if command.len() == 1 {
            assert!(
                top.out.contains(&format!("  {} ", command[0])),
                "{command:?} missing from top help: {}",
                top.out
            );
        }
    }
    for command in [&["list"][..], &["show"], &["folder", "list"], &["attachment", "add"]] {
        let mut args = command.to_vec();
        args.push("--help");
        let help = w.run(&args);
        assert_eq!((help.code, help.err.as_str()), (0, ""), "{command:?}");
        assert!(
            help.out.contains(&format!("Usage: icloud notes {}", command.join(" "))),
            "{command:?}: {}",
            help.out
        );
        let mut json = vec!["--json"];
        json.extend(&args);
        assert_eq!(w.run(&json).out, help.out, "{command:?}");
    }
    let (message, hint) = w.run(["help", "bogus"]).fails("usage");
    assert_eq!(message, "unrecognized subcommand 'bogus'");
    assert!(
        hint.starts_with("Try: icloud notes <") && hint.contains(USAGE_HINT),
        "{hint}"
    );
}

#[test]
fn usage_errors_name_what_is_wrong() {
    let Some(w) = World::seeded() else { return };
    let cases: &[(&[&str], &str)] = &[
        (&["--json", "bogus"], "unrecognized subcommand 'bogus'"),
        (&["list", "--nope"], "unexpected argument '--nope' found"),
        (&["list", "-x"], "unexpected argument '-x' found"),
        (
            &["list", "--folder"],
            "a value is required for '--folder <FOLDER>' but none was supplied",
        ),
        (
            &["add", "T", "--body"],
            "a value is required for '--body <BODY>' but none was supplied",
        ),
        (
            &["list", "--json=1"],
            "unexpected value '1' for '--json' found; no more were expected",
        ),
        (&["show", "alpha", "--yes"], "unexpected argument '--yes' found"),
        (&["list", "--push"], "unexpected argument '--push' found"),
        (&["sync", "--yes"], "unexpected argument '--yes' found"),
        (&["status", "--folder", "Notes"], "unexpected argument '--folder' found"),
        (&["list", "extra"], "unexpected argument 'extra' found"),
        (&["show"], "the following required arguments were not provided: <NOTE>"),
        (
            &["attachment", "add", "alpha"],
            "the following required arguments were not provided: <FILE>",
        ),
        (
            &["edit", "alpha", "--toggle", "1", "2"],
            "unexpected argument '2' found",
        ),
        (&["--vault", "", "list"], "--vault needs a directory"),
        (&["--wait", "x", "add", "T"], "--wait wants whole seconds, not \"x\""),
        (&["--wait", "-1", "add", "T"], "--wait wants whole seconds, not \"-1\""),
        (
            &["--wait", "1.5", "add", "T"],
            "--wait wants whole seconds, not \"1.5\"",
        ),
        (&["recover", "alpha"], "recover needs --strip or --synced"),
        (
            &["resolve", "alpha"],
            "resolve needs --keep local|remote|both or --choices C1,C2,...",
        ),
    ];
    for (args, message) in cases {
        let (said, _) = w.run(*args).fails("usage");
        assert_eq!(said.as_str(), *message, "{args:?}");
    }
    // With no command at all, the usage.
    let (said, hint) = w.run(["--json"]).fails("usage");
    assert!(said.starts_with("'icloud notes' requires a subcommand"), "{said}");
    assert!(
        hint.starts_with("Try: icloud notes <") && hint.contains(USAGE_HINT),
        "{hint}"
    );
    assert!(!w.exists("Notes/T.md"), "a usage error changes nothing");
}

#[test]
fn a_usage_error_is_printed_in_the_mode_the_flags_ask_for() {
    let Some(w) = World::seeded() else { return };
    // The flags count wherever they stand, even after what was wrong.
    // Text mode prints clap's own usage error.
    for args in [vec!["--styled", "bogus"], vec!["list", "--nope", "--styled"]] {
        let r = w.run(&args);
        assert_eq!((r.code, r.out.as_str()), (1, ""), "{args:?}");
        assert!(
            r.err.starts_with("error: unrecognized subcommand 'bogus'")
                || r.err.starts_with("error: unexpected argument '--nope' found"),
            "{r:#?}"
        );
    }
    w.run(["--styled", "list", "--nope", "--quiet"]).fails("usage");
    // After `--` nothing is a flag.
    w.run(["list", "--nope", "--", "--styled"]).fails("usage");
}

#[test]
fn options_go_before_or_after_the_command() {
    let Some(w) = World::seeded() else { return };
    let after = w.run(["list", "--folder", "Notes", "--ids-only"]);
    assert_eq!(after.out, "Notes/Twin.md\nNotes/Alpha.md\n");
    // Output flags go anywhere, even before the command.
    for args in [
        vec!["list", "--ids-only", "--folder=Notes"],
        vec!["--ids-only", "list", "--folder", "Notes"],
    ] {
        let r = w.run(&args);
        assert_eq!((r.code, r.out.as_str()), (0, after.out.as_str()), "{args:?}");
    }
    // An empty value is a value.
    assert_eq!(w.run(["list", "--folder=", "--count"]).out, "7\n");
}

#[test]
fn a_double_dash_ends_the_options() {
    let Some(w) = World::seeded() else { return };
    let made = w.json(["add", "--", "--dashed"]).ok();
    assert_eq!(made["path"], "Notes/--dashed.md");
    assert_eq!(w.read("Notes/--dashed.md"), "# --dashed\n");
    assert_eq!(
        w.run(["show", "--ids-only", "--", "--dashed"]).out,
        "Notes/--dashed.md\n"
    );
}

#[test]
fn the_vault_option_names_another_vault() {
    let Some(w) = World::seeded() else { return };
    let none = w.scratch().join("none");
    let (message, hint) = w
        .run(["--vault".as_ref(), none.as_os_str(), "list".as_ref()])
        .fails("not_cloned");
    assert_eq!(message, format!("no notes cloned at {}", none.display()));
    assert_eq!(
        hint,
        "Run `icloud notes clone` (signed in with `icloud auth sign-in`) first."
    );
    // A relative directory is taken from where the command runs.
    let status = w
        .json([
            format!("--vault={}/./vault/../vault", w.scratch().display()).as_str(),
            "status",
        ])
        .ok();
    assert_eq!(status["notes"], 7);
}
