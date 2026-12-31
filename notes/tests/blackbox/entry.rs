//! What the first arguments make of a run: the version, the help, the
//! parsing of options and the usage errors.

use crate::world::{USAGE_HINT, World};

/// Every command, as `icloud notes --help` lists them.
pub const COMMANDS: [&[&str]; 12] = [
    &["status"],
    &["open"],
    &["export"],
    &["check"],
    &["sync"],
    &["clone"],
    &["resolve"],
    &["recover"],
    &["leave"],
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
    for command in [&["status"][..], &["check"], &["resolve"], &["attachment", "add"]] {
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
        (&["check", "--nope"], "unexpected argument '--nope' found"),
        (&["check", "-x"], "unexpected argument '-x' found"),
        (
            &["resolve", "beta", "--choices"],
            "a value is required for '--choices <C1,C2,...>' but none was supplied",
        ),
        (
            &["status", "--json=1"],
            "unexpected value '1' for '--json' found; no more were expected",
        ),
        (&["export", "alpha", "--yes"], "unexpected argument '--yes' found"),
        (&["status", "--push"], "unexpected argument '--push' found"),
        (&["sync", "--yes"], "unexpected argument '--yes' found"),
        (&["status", "--folder", "Notes"], "unexpected argument '--folder' found"),
        (&["status", "extra"], "unexpected argument 'extra' found"),
        (
            &["export"],
            "the following required arguments were not provided: <NOTE>",
        ),
        (
            &["attachment", "add", "alpha"],
            "the following required arguments were not provided: <FILE>",
        ),
        (&["--vault", "", "check"], "--vault needs a directory"),
        (
            &["--wait", "x", "resolve", "beta", "--keep", "local"],
            "--wait wants whole seconds, not \"x\"",
        ),
        (
            &["--wait", "-1", "resolve", "beta", "--keep", "local"],
            "--wait wants whole seconds, not \"-1\"",
        ),
        (
            &["--wait", "1.5", "resolve", "beta", "--keep", "local"],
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
    let (said, hint) = w.run(["--json"]).fails("usage");
    assert!(said.starts_with("'icloud notes' requires a subcommand"), "{said}");
    assert!(
        hint.starts_with("Try: icloud notes <") && hint.contains(USAGE_HINT),
        "{hint}"
    );
}

#[test]
fn a_usage_error_is_printed_in_the_mode_the_flags_ask_for() {
    let Some(w) = World::seeded() else { return };
    for args in [vec!["--styled", "bogus"], vec!["check", "--nope", "--styled"]] {
        let r = w.run(&args);
        assert_eq!((r.code, r.out.as_str()), (1, ""), "{args:?}");
        assert!(
            r.err.starts_with("error: unrecognized subcommand 'bogus'")
                || r.err.starts_with("error: unexpected argument '--nope' found"),
            "{r:#?}"
        );
    }
    w.run(["--styled", "check", "--nope", "--quiet"]).fails("usage");
    w.run(["status", "--nope", "--", "--styled"]).fails("usage");
}

#[test]
fn options_go_before_or_after_the_command() {
    let Some(w) = World::seeded() else { return };
    let after = w.run(["status", "--count"]);
    assert_eq!(after.out, "7\n");
    for args in [vec!["status", "--count"], vec!["--count", "status"]] {
        let r = w.run(&args);
        assert_eq!((r.code, r.out.as_str()), (0, after.out.as_str()), "{args:?}");
    }
}

#[test]
fn a_double_dash_ends_the_options() {
    let Some(w) = World::seeded() else { return };
    w.write(
        "Notes/--dashed.md",
        "# --dashed\n<<<<<<< local\na\n=======\nb\n>>>>>>> remote\n",
    );
    assert_eq!(
        w.run(["resolve", "--ids-only", "--keep", "local", "--", "--dashed"])
            .out,
        "Notes/--dashed.md\n"
    );
}

#[test]
fn the_vault_option_names_another_vault() {
    let Some(w) = World::seeded() else { return };
    let none = w.scratch().join("none");
    let (message, hint) = w
        .run(["--vault".as_ref(), none.as_os_str(), "check".as_ref()])
        .fails("not_cloned");
    assert_eq!(message, format!("no notes cloned at {}", none.display()));
    assert_eq!(
        hint,
        "Run `icloud notes clone` (signed in with `icloud auth sign-in`) first."
    );
    let status = w
        .json([
            format!("--vault={}/./vault/../vault", w.scratch().display()).as_str(),
            "status",
        ])
        .ok();
    assert_eq!(status["notes"], 7);
}
