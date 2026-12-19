//! `icloud notes` as a binary: what it hands to the Notes window's binary (`icloud-notes-app`), which `open` and
//! `export` become. Its commands are held by notes/tests/blackbox/, which drives this binary too.

use std::fs;
use std::path::Path;
use std::process::{Command, Output, Stdio};

use icloud_app::testing::write_script;

const BIN: &str = env!("CARGO_BIN_EXE_icloud");

/// A run of `icloud notes <args>` with nothing of the owner's in reach: a scratch home, no session bus, no engine,
/// and a vault that is not there.
fn scratch(binary: &Path, args: &[&str], scratch: &Path) -> Command {
    let mut command = Command::new(binary);
    command
        .arg("notes")
        .args(args)
        .env_clear()
        .env("PATH", scratch)
        .env("HOME", scratch)
        .env("XDG_RUNTIME_DIR", scratch)
        .env("XDG_DATA_HOME", scratch)
        .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent")
        .env("ICLOUD_NOTES_VAULT", scratch.join("no-vault"))
        .env("ICLOUD_NOTES_SYNC_BIN", scratch.join("no-engine"))
        .stdin(Stdio::null());
    command
}

/// Runs it ([`scratch`]), retrying while a copy of the binary is still busy being written.
fn run(binary: &Path, args: &[&str], scratch_dir: &Path, app: Option<&Path>) -> Output {
    for _ in 0..50 {
        let mut command = scratch(binary, args, scratch_dir);
        if let Some(app) = app {
            command.env("ICLOUD_NOTES_APP", app);
        }
        match command.output() {
            Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            out => return out.expect("the binary runs"),
        }
    }
    panic!("the binary stayed busy");
}

/// A stand-in window that records its arguments (their number first) and exits 7.
fn stand_in(dir: &Path) -> (std::path::PathBuf, std::path::PathBuf) {
    let (app, ran) = (dir.join("icloud-notes-app"), dir.join("ran"));
    write_script(
        &app,
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$#\" \"$@\" > '{}'\nexit 7\n",
            ran.display()
        ),
    );
    (app, ran)
}

/// `icloud notes <args>` beside the stand-in window: the output, and what the window was handed.
fn beside_an_app(args: &[&str]) -> (Output, String) {
    let tmp = icloud_session::temp::tempdir().unwrap();
    let (app, ran) = stand_in(tmp.path());
    let out = run(Path::new(BIN), args, tmp.path(), Some(&app));
    (out, fs::read_to_string(ran).unwrap_or_default())
}

#[test]
fn a_command_stays_here_and_the_app_is_not_run() {
    for args in [
        &["--help"][..],
        &["--json", "status"],
        &["list", "--bogus"],
        &[],
        &["bogus"],
    ] {
        let (out, ran) = beside_an_app(args);
        assert_ne!(out.status.code(), Some(7), "{args:?}: {out:?}");
        assert_eq!(ran, "", "{args:?}");
    }
}

#[test]
fn open_runs_the_app_with_nothing_after_it() {
    for args in [&["open"][..], &["open", "--json"]] {
        let (out, ran) = beside_an_app(args);
        assert_eq!(out.status.code(), Some(7), "{args:?}: {out:?}");
        assert_eq!(ran, "0\n", "{args:?}: the app is given no arguments");
    }
}

/// `icloud notes open ID` hands the window `open` and the note's id, as one argument, for the id `list` gives and a
/// line of `GHOST_SOURCES` records (without its `notes:`): the note's path in the vault. `icloud open notes:ID` is
/// the same. Anything else opens nothing: what is not written as an id is a usage error, an id no note has is
/// not_found.
#[test]
fn open_with_a_note_s_id_runs_the_app_at_that_note() {
    let tmp = icloud_session::temp::tempdir().unwrap();
    let (app, ran) = stand_in(tmp.path());
    let vault = tmp.path().join("no-vault");
    fs::create_dir_all(vault.join("Notes/Trips")).unwrap();
    fs::write(vault.join("Notes/Groceries.md"), "# Groceries\nmilk\n").unwrap();
    fs::write(vault.join("Notes/Trips/Kyoto in spring.md"), "# Kyoto\n").unwrap();
    fs::write(vault.join("Plan.md"), "# Plan\n").unwrap();
    // A vault the engine has cloned, as `list` wants one.
    fs::create_dir_all(vault.join(".icloud-notes")).unwrap();
    fs::write(
        vault.join(".icloud-notes/state.json"),
        r#"{"layoutVersion":4,"titleMode":"in-body","notes":{}}"#,
    )
    .unwrap();
    fs::write(tmp.path().join("outside.md"), "# Outside\n").unwrap();

    let sources = tmp.path().join("sources.jsonl");
    let listed = scratch(Path::new(BIN), &["list", "--ids-only"], tmp.path())
        .env("GHOST_SOURCES", &sources)
        .output()
        .unwrap();
    let listed = String::from_utf8(listed.stdout).unwrap();
    let mut ids: Vec<&str> = listed.lines().collect();
    ids.sort_unstable();
    assert_eq!(ids, ["Notes/Groceries.md", "Notes/Trips/Kyoto in spring.md", "Plan.md"]);
    let said = fs::read_to_string(&sources).unwrap();
    let mut recorded: Vec<String> = said
        .lines()
        .map(|line| {
            let v: serde_json::Value = serde_json::from_str(line).unwrap();
            assert_eq!(v["app"], "icloud");
            v["id"].as_str().unwrap().to_owned()
        })
        .collect();
    recorded.sort_unstable();
    let prefixed: Vec<String> = ids.iter().map(|id| format!("notes:{id}")).collect();
    assert_eq!(recorded, prefixed);
    for (id, said) in ids.iter().zip(&recorded) {
        let _ = fs::remove_file(&ran);
        let out = run(Path::new(BIN), &["open", id], tmp.path(), Some(&app));
        assert_eq!(out.status.code(), Some(7), "{id}: {out:?}");
        assert_eq!(fs::read_to_string(&ran).unwrap(), format!("2\nopen\n{id}\n"), "{id}");
        // `icloud open notes:<id>` is the same.
        let _ = fs::remove_file(&ran);
        let out = Command::new(BIN)
            .args(["open", said])
            .env_clear()
            .env("HOME", tmp.path())
            .env("ICLOUD_NOTES_VAULT", &vault)
            .env("ICLOUD_NOTES_APP", &app)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(7), "{said}: {out:?}");
        assert_eq!(fs::read_to_string(&ran).unwrap(), format!("2\nopen\n{id}\n"), "{said}");
    }
    fs::remove_file(&ran).unwrap();

    let code_of = |out: &Output| {
        icloud_session::output::error_line(&out.stderr)
            .unwrap_or_else(|| panic!("no error object: {out:?}"))["error"]["code"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    for (args, code) in [
        (&["open", "--json", "Notes/Nothing.md"][..], "not_found"),
        // A title, and a path without its `.md`, are what `show` takes, not an id.
        (&["open", "--json", "Groceries"], "usage"),
        (&["open", "--json", "Notes/Groceries"], "usage"),
        (&["open", "--json", "../outside.md"], "usage"),
        (&["open", "--json", "Notes/../../outside.md"], "usage"),
        (&["open", "--json", "/etc/passwd.md"], "usage"),
        (&["open", "--json", "--", "-x.md"], "usage"),
        (&["open", "--json", ".icloud-notes/state.md"], "usage"),
        (&["open", "--json", ""], "usage"),
        (&["open", "--json", "Plan.md", "Notes/Groceries.md"], "usage"),
        (&["open", "--json", "list"], "usage"),
    ] {
        let out = run(Path::new(BIN), args, tmp.path(), Some(&app));
        assert_eq!(out.status.code(), Some(1), "{args:?}: {out:?}");
        assert!(out.stdout.is_empty(), "{args:?}: {out:?}");
        assert_eq!(code_of(&out), code, "{args:?}");
        assert!(!ran.exists(), "{args:?} opened the window");
    }
    // In text mode the same refusal is error: and hint: lines.
    let out = run(
        Path::new(BIN),
        &["open", "--styled", "Groceries"],
        tmp.path(),
        Some(&app),
    );
    assert_eq!(out.status.code(), Some(1));
    let said = String::from_utf8(out.stderr).unwrap();
    assert!(
        said.starts_with("error: \"Groceries\" is not a note's id\nhint: "),
        "{said}"
    );
}

/// The package puts the window in /usr/lib/icloud-notes/, beside nothing on `PATH`: `icloud` finds it there, from
/// its own directory.
#[test]
fn open_finds_the_app_where_the_package_puts_it() {
    let tmp = icloud_session::temp::tempdir().unwrap();
    let (bin, lib) = (tmp.path().join("bin"), tmp.path().join("lib/icloud-notes"));
    fs::create_dir_all(&bin).unwrap();
    fs::create_dir_all(&lib).unwrap();
    let copy = bin.join("icloud");
    fs::copy(BIN, &copy).unwrap();
    let ran = tmp.path().join("ran");
    write_script(
        &lib.join("icloud-notes-app"),
        &format!("#!/bin/sh\necho opened > '{}'\nexit 7\n", ran.display()),
    );
    let out = run(&copy, &["open"], tmp.path(), None);
    assert_eq!(out.status.code(), Some(7), "{out:?}");
    assert_eq!(fs::read_to_string(ran).unwrap(), "opened\n");
}

#[test]
fn export_is_laid_out_by_the_app_once_its_arguments_are_right() {
    // The window is handed the words the command line runs, which it runs itself.
    let (out, ran) = beside_an_app(&["--json", "--vault", "/nowhere", "export", "Some note"]);
    assert_eq!(out.status.code(), Some(7), "{out:?}");
    assert_eq!(
        ran.lines().collect::<Vec<_>>(),
        ["6", "export-pdf", "--json", "--vault", "/nowhere", "--", "Some note"]
    );
    // A usage error is this binary's own, and so is the help.
    let (out, ran) = beside_an_app(&["--json", "export"]);
    assert_eq!((out.status.code(), ran.as_str()), (Some(1), ""), "{out:?}");
    assert!(out.stdout.is_empty(), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("icloud notes export --help"),
        "{out:?}"
    );
    let (out, ran) = beside_an_app(&["export", "--help"]);
    assert_eq!((out.status.code(), ran.as_str()), (Some(0), ""), "{out:?}");
}

#[test]
fn a_failure_keeps_its_exit_code_when_nobody_reads_stderr() {
    // `icloud notes … 2>&1 | head -1`, once head has gone.
    let tmp = icloud_session::temp::tempdir().unwrap();
    for (args, code) in [
        (&["--styled", "list", "--nope"][..], 1),
        (&["--styled", "show", "no such note"], 1),
        (&["--ids-only", "status"], 0),
    ] {
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        let mut command = scratch(Path::new(BIN), args, tmp.path());
        let status = command.stdout(Stdio::null()).stderr(writer).status().unwrap();
        assert_eq!(status.code(), Some(code), "{args:?}");
    }
}

#[test]
fn without_an_app_the_binary_says_so() {
    let tmp = icloud_session::temp::tempdir().unwrap();
    let nowhere = tmp.path().join("no-app");
    // The window: the contract's failure in the mode asked for (JSON when piped, text with --styled).
    let out = run(Path::new(BIN), &["open"], tmp.path(), Some(&nowhere));
    assert_eq!(
        (out.status.code(), out.stdout.as_slice()),
        (Some(1), &b""[..]),
        "{out:?}"
    );
    let said = String::from_utf8(out.stderr).unwrap();
    assert!(
        said.starts_with("{\"ok\":false,\"error\":{\"code\":\"error\","),
        "{said}"
    );
    assert!(said.contains("cannot open the app"), "{said}");
    let out = run(Path::new(BIN), &["--styled", "open"], tmp.path(), Some(&nowhere));
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let said = String::from_utf8(out.stderr).unwrap();
    assert!(said.contains("cannot open the app"), "{said}");
    // export: the contract's failure, in the mode asked for.
    let out = run(
        Path::new(BIN),
        &["--json", "export", "Some note"],
        tmp.path(),
        Some(&nowhere),
    );
    assert_eq!(
        (out.status.code(), out.stdout.as_slice()),
        (Some(1), &b""[..]),
        "{out:?}"
    );
    let said = String::from_utf8(out.stderr).unwrap();
    assert!(
        said.starts_with("{\"ok\":false,\"error\":{\"code\":\"error\","),
        "{said}"
    );
    assert!(
        said.contains("the Notes app is needed to lay out a PDF, and "),
        "{said}"
    );
    let out = run(
        Path::new(BIN),
        &["--styled", "export", "Some note"],
        tmp.path(),
        Some(&nowhere),
    );
    assert_eq!(
        (out.status.code(), out.stdout.as_slice()),
        (Some(1), &b""[..]),
        "{out:?}"
    );
    assert!(
        String::from_utf8(out.stderr)
            .unwrap()
            .starts_with("error: the Notes app is needed")
    );
}
