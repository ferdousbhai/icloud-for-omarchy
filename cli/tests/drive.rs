//! `icloud drive` on a scratch home: `list`, `show` and `open` read
//! the folder and the state the sync keeps, with no iCloud, no session bus
//! and a stand-in `xdg-open` that records what it was asked to open.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use icloud_drive::remote::{Kind, Node, ROOT_ID};
use icloud_drive::state::State;
use serde_json::{Value, json};

struct Home {
    dir: icloud_session::temp::TempDir,
}

fn node(id: &str, parent: &str, name: &str, kind: Kind) -> Node {
    Node {
        id: id.into(),
        docwsid: id.into(),
        zone: "com.apple.CloudDocs".into(),
        parent: parent.into(),
        name: name.into(),
        kind,
        etag: "e".into(),
        size: 7,
        mtime_ms: 1_760_000_000_000,
    }
}

impl Home {
    /// `~/iCloud Drive` with two files, and a state whose last listing of
    /// iCloud names one more that is not here yet and a package the sync
    /// leaves there.
    fn new() -> Home {
        let dir = icloud_session::temp::tempdir().unwrap();
        let home = Home { dir };
        fs::create_dir_all(home.folder().join("Docs")).unwrap();
        fs::write(home.folder().join("Docs/Plan.pdf"), "plan").unwrap();
        fs::write(home.folder().join("Budget.numbers"), "12345").unwrap();
        fs::write(home.folder().join(".nosync"), "").unwrap();
        let mut state = State::open(&home.state_dir()).unwrap();
        let nodes = [
            node("d", ROOT_ID, "Docs", Kind::Folder),
            node("t", "d", "Taxes.pdf", Kind::File),
            node("k", ROOT_ID, "Deck.key", Kind::File),
        ];
        state.store_remote(&nodes).unwrap();
        state.ignore(&nodes[2], "Deck.key", "it is a package").unwrap();
        drop(state);
        let bin = home.path().join("bin");
        fs::create_dir_all(&bin).unwrap();
        let opener = bin.join("xdg-open");
        fs::write(
            &opener,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" >> '{}'\n",
                home.opened_log().display()
            ),
        )
        .unwrap();
        fs::set_permissions(&opener, fs::Permissions::from_mode(0o755)).unwrap();
        home
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    fn folder(&self) -> PathBuf {
        self.path().join("home/iCloud Drive")
    }

    fn state_dir(&self) -> PathBuf {
        self.path().join("state/icloud-drive")
    }

    fn opened_log(&self) -> PathBuf {
        self.path().join("opened.log")
    }

    fn opened(&self) -> Vec<String> {
        fs::read_to_string(self.opened_log())
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_icloud"));
        c.arg("drive")
            .args(args)
            .env_clear()
            .env("HOME", self.path().join("home"))
            .env("XDG_STATE_HOME", self.path().join("state"))
            .env("XDG_DATA_HOME", self.path().join("data"))
            .env("XDG_RUNTIME_DIR", self.path().join("run"))
            .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent/bus")
            .env("PATH", self.path().join("bin"))
            .stdin(Stdio::null());
        c
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    /// The `data` of the envelope a command that worked printed.
    fn json(&self, args: &[&str]) -> Value {
        let out = self.run(args);
        assert_eq!(
            out.status.code(),
            Some(0),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(v["ok"], true, "{args:?}");
        v["data"].clone()
    }

    fn text(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert_eq!(
            out.status.code(),
            Some(0),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }

    /// The `code` of the error a command that failed wrote, having printed no result.
    fn fails(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert_eq!(out.status.code(), Some(1), "{args:?}");
        assert!(
            out.stdout.is_empty(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stdout)
        );
        let error = icloud_session::output::error_line(&out.stderr)
            .unwrap_or_else(|| panic!("{args:?}: no error object: {}", String::from_utf8_lossy(&out.stderr)));
        error["error"]["code"].as_str().unwrap().to_owned()
    }
}

fn paths(data: &Value) -> Vec<&str> {
    data.as_array()
        .unwrap()
        .iter()
        .map(|r| r["path"].as_str().unwrap())
        .collect()
}

/// `list` and `show` name the files by their paths below the folder, say
/// which are here and which are still only in iCloud, and change nothing:
/// not the folder, and not the state, which they do not make either.
#[test]
fn list_and_show_read_the_folder_and_the_last_listing_of_icloud() {
    let home = Home::new();
    let state_before = fs::read(home.state_dir().join("state.db")).unwrap();

    let top = home.json(&["list"]);
    assert_eq!(paths(&top), ["Budget.numbers", "Deck.key", "Docs"]);
    assert_eq!(
        top[0],
        json!({
            "path": "Budget.numbers", "name": "Budget.numbers", "kind": "file", "size": 5,
            "modified": top[0]["modified"], "downloaded": true,
            "local_path": home.folder().join("Budget.numbers")
        })
    );
    assert!(top[0]["modified"].as_str().is_some_and(|m| m.ends_with('Z')), "{top}");
    assert_eq!(
        top[1],
        json!({
            "path": "Deck.key", "name": "Deck.key", "kind": "file", "size": 7,
            "modified": "2025-10-09T08:53:20Z", "downloaded": false, "local_path": null,
            "reason": "it is a package"
        })
    );
    assert_eq!((&top[2]["kind"], &top[2]["size"]), (&json!("folder"), &Value::Null));

    assert_eq!(
        paths(&home.json(&["list", "Docs"])),
        ["Docs/Plan.pdf", "Docs/Taxes.pdf"]
    );
    assert_eq!(
        paths(&home.json(&["list", "Docs/"])),
        ["Docs/Plan.pdf", "Docs/Taxes.pdf"]
    );
    let all = ["Budget.numbers", "Deck.key", "Docs", "Docs/Plan.pdf", "Docs/Taxes.pdf"];
    assert_eq!(paths(&home.json(&["list", "--recursive"])), all);
    assert_eq!(paths(&home.json(&["search", "PDF plan"])), ["Docs/Plan.pdf"]);
    assert_eq!(paths(&home.json(&["list", "--recursive", "--limit", "2"])), all[..2]);
    let page: Value = serde_json::from_str(&home.text(&["list", "--recursive", "--limit", "2", "--json"])).unwrap();
    assert_eq!(page["meta"]["next_page_token"], "o2");
    assert_eq!(
        paths(&home.json(&["list", "--recursive", "--limit", "2", "--page-token", "o2"])),
        all[2..4]
    );
    assert_eq!(
        paths(&home.json(&["list", "--recursive", "--limit", "2", "--all"])),
        all
    );
    assert_eq!(
        home.text(&["list", "Docs", "--ids-only"]),
        "Docs/Plan.pdf\nDocs/Taxes.pdf\n"
    );
    assert_eq!(home.text(&["list", "--recursive", "--count"]).trim(), "5");
    let quiet: Value = serde_json::from_str(&home.text(&["list", "--quiet"])).unwrap();
    assert_eq!(quiet, top);
    let lines = home.text(&["list", "Docs", "--styled"]);
    let rows: Vec<Vec<&str>> = lines.lines().map(|l| l.split('\t').collect()).collect();
    assert_eq!(
        (rows[0][0], rows[0][1], rows[0][2], rows[0][4]),
        ("Docs/Plan.pdf", "file", "4", "downloaded")
    );
    assert_eq!((rows[1][0], rows[1][4]), ("Docs/Taxes.pdf", "in iCloud only"));

    let taxes = home.json(&["show", "Docs/Taxes.pdf"]);
    assert_eq!(
        taxes,
        json!({
            "path": "Docs/Taxes.pdf", "name": "Taxes.pdf", "kind": "file", "size": 7,
            "modified": "2025-10-09T08:53:20Z", "downloaded": false, "local_path": null
        })
    );
    let plan = home.json(&["show", "Docs/Plan.pdf"]);
    assert_eq!((&plan["downloaded"], &plan["size"]), (&json!(true), &json!(4)));
    assert_eq!(plan["local_path"], json!(home.folder().join("Docs/Plan.pdf")));
    assert_eq!(home.text(&["show", "Docs/Plan.pdf", "--ids-only"]), "Docs/Plan.pdf\n");
    let text = home.text(&["show", "Deck.key", "--styled"]);
    assert!(
        text.starts_with("Deck.key\n  kind:      file\n  size:      7 bytes\n"),
        "{text}"
    );
    assert!(text.ends_with("  in iCloud only: it is a package\n"), "{text}");

    for (args, code) in [
        (&["list", "Nowhere"][..], "not_found"),
        (&["list", "Budget.numbers"], "not_found"),
        (&["list", "../home"], "usage"),
        (&["list", "/etc"], "usage"),
        (&["show", "Docs/Nothing.pdf"], "not_found"),
        (&["show", ".nosync"], "usage"),
        (&["show", ""], "usage"),
        (&["show"], "usage"),
        (&["open"], "usage"),
    ] {
        assert_eq!(home.fails(args), code, "{args:?}");
    }
    assert_eq!(fs::read(home.state_dir().join("state.db")).unwrap(), state_before);
    assert!(home.opened().is_empty());

    // Before the first sync there is no state: the folder alone, and none is made.
    fs::remove_dir_all(home.state_dir()).unwrap();
    assert_eq!(
        paths(&home.json(&["list", "--recursive"])),
        ["Budget.numbers", "Docs", "Docs/Plan.pdf"]
    );
    assert!(!home.state_dir().exists());
    // Without the folder there is nothing to list: said as the sync says it.
    fs::remove_dir_all(home.folder()).unwrap();
    assert_eq!(home.fails(&["list"]), "folder_missing");
}

/// What a command showed is said where `GHOST_SOURCES` names a file, with
/// the path `show` and `open` take as the id, and `open PATH` hands that
/// file to the desktop's program for it.
#[test]
fn a_listed_path_is_said_and_is_what_open_takes() {
    let home = Home::new();
    let file = home.path().join("sources.jsonl");
    let said = || -> Vec<Value> {
        fs::read_to_string(&file)
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    };
    let run = |args: &[&str]| home.command(args).env("GHOST_SOURCES", &file).output().unwrap();
    assert!(run(&["search", "plan budget"]).status.success());
    assert!(said().is_empty(), "nothing shown, nothing said");
    assert!(run(&["list", "--limit", "1"]).status.success());
    assert!(run(&["show", "Docs/Plan.pdf", "--count"]).status.success());
    // A failure shows nothing, and neither a status nor an open is a look at an item.
    run(&["show", "Docs/Nothing.pdf"]);
    run(&["status"]);
    assert!(run(&["open", "Docs/Plan.pdf"]).status.success());
    let lines = said();
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert_eq!(
        lines[0],
        json!({
            "app": "icloud", "id": "drive:Budget.numbers", "how": "listed", "title": "Budget.numbers",
            "from": "iCloud Drive", "at": lines[0]["at"]
        })
    );
    assert!(
        lines[0]["at"].as_i64().is_some_and(|at| at > 1_700_000_000_000),
        "{lines:?}"
    );
    assert_eq!(
        (&lines[1]["id"], &lines[1]["how"], &lines[1]["title"], &lines[1]["from"]),
        (
            &json!("drive:Docs/Plan.pdf"),
            &json!("read"),
            &json!("Plan.pdf"),
            &json!("Docs")
        )
    );
    assert_eq!(
        home.opened(),
        [home.folder().join("Docs/Plan.pdf").display().to_string()]
    );

    // Every id a line records is one `show` takes and `open` opens, as one argument.
    fs::remove_file(home.opened_log()).unwrap();
    for line in &lines {
        let id = line["id"].as_str().unwrap().strip_prefix("drive:").unwrap();
        assert_eq!(home.json(&["show", id])["path"], id);
        let opened = home.json(&["open", id]);
        assert_eq!(
            opened,
            json!({ "path": id, "local_path": home.folder().join(id), "opened": true })
        );
    }
    assert_eq!(home.opened().len(), 2);

    // What is no path of the folder's, and a path nothing is at, opens nothing.
    fs::remove_file(home.opened_log()).unwrap();
    fs::write(home.path().join("home/outside.txt"), "secret").unwrap();
    for (args, code) in [
        (&["open", "../outside.txt"][..], "usage"),
        (&["open", "/etc/passwd"], "usage"),
        (&["open", "Docs/../../outside.txt"], "usage"),
        (&["open", ""], "usage"),
        (&["open", "-x"], "usage"),
        (&["open", "Docs/Plan.pdf", "Budget.numbers"], "usage"),
        (&["open", "Docs/Nothing.pdf"], "not_found"),
        // Left in iCloud by the sync: not here to open, and it says why.
        (&["open", "Deck.key"], "not_downloaded"),
    ] {
        assert_eq!(home.fails(args), code, "{args:?}");
    }
    assert!(home.opened().is_empty(), "{:?}", home.opened());
}

/// A stand-in `systemctl` that notes how it was called and says `answer`
/// (0: the background sync is on).
fn systemctl(home: &Home, answer: u8) -> PathBuf {
    let log = home.path().join("systemctl.log");
    let systemctl = home.path().join("bin/systemctl");
    fs::write(
        &systemctl,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nexit {answer}\n",
            log.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&systemctl, fs::Permissions::from_mode(0o755)).unwrap();
    log
}

/// `open` on a file that is still only in iCloud fetches that one file,
/// whether the background sync is on or off, and neither asks the service
/// nor tells it anything; never for what a sync would leave in iCloud.
/// With nobody to ask iCloud as (no session here) nothing is opened and the
/// state is as it was. The fetch itself is the engine's
/// (`tests/sync.rs`, on the in-memory Drive).
#[test]
fn open_fetches_one_file_and_leaves_the_background_sync_alone() {
    let home = Home::new();
    let mut state = State::open(&home.state_dir()).unwrap();
    let mut nodes = state.cached_remote().unwrap();
    nodes.push(node("pages", ROOT_ID, "Pages", Kind::AppLibrary));
    state.store_remote(&nodes).unwrap();
    state
        .set_not_synced(&[("Pages".into(), "an app's own folder".into())])
        .unwrap();
    drop(state);
    let state_before = fs::read(home.state_dir().join("state.db")).unwrap();
    let error = |args: &[&str]| {
        let out = home.run(args);
        assert_eq!(out.status.code(), Some(1), "{args:?}");
        assert!(out.stdout.is_empty(), "{args:?}");
        icloud_session::output::error_line(&out.stderr).unwrap()["error"].clone()
    };

    for answer in [3, 0] {
        let log = systemctl(&home, answer);
        // Not yet downloaded: the fetch is tried, and with no session to ask iCloud with nothing is opened.
        let tried = error(&["open", "Docs/Taxes.pdf"]);
        assert_eq!(tried["code"], "session_service", "{tried}");
        // An app's own folder says why it is not here, as `show` does, and nothing is tried for it.
        assert_eq!(home.json(&["show", "Pages"])["reason"], "an app's own folder");
        let refused = error(&["open", "Pages"]);
        assert_eq!(refused["code"], "not_downloaded", "{refused}");
        assert!(
            refused["message"].as_str().unwrap().ends_with("an app's own folder"),
            "{refused}"
        );
        let refused = error(&["open", "Deck.key"]);
        assert_eq!(refused["code"], "not_downloaded", "{refused}");
        // A folder the command names is fetched into the same way.
        let folder = home.folder();
        let named = error(&["--dir", folder.to_str().unwrap(), "open", "Docs/Taxes.pdf"]);
        assert_eq!(named["code"], "session_service", "{named}");

        assert!(!log.exists(), "the service was asked: {:?}", fs::read_to_string(&log));
        assert_eq!(fs::read(home.state_dir().join("state.db")).unwrap(), state_before);
        assert!(!home.folder().join("Docs/Taxes.pdf").exists());
        assert!(home.opened().is_empty(), "{:?}", home.opened());
    }
}

/// A folder that is a link leads outside iCloud Drive: nothing is listed,
/// shown or said through it.
#[test]
fn nothing_is_listed_or_shown_through_a_linked_folder() {
    let home = Home::new();
    let out = home.path().join("home/out");
    fs::create_dir_all(out.join("secret dir")).unwrap();
    fs::write(out.join("secret dir/private.txt"), "secret").unwrap();
    std::os::unix::fs::symlink(&out, home.folder().join("Up")).unwrap();
    let file = home.path().join("sources.jsonl");
    for args in [
        &["list", "Up"][..],
        &["list", "Up/secret dir"],
        &["show", "Up/secret dir"],
        &["show", "Up/secret dir/private.txt"],
        &["open", "Up/secret dir/private.txt"],
    ] {
        let out = home.command(args).env("GHOST_SOURCES", &file).output().unwrap();
        assert!(out.stdout.is_empty(), "{args:?}");
        let error = icloud_session::output::error_line(&out.stderr).unwrap();
        assert_eq!(error["error"]["code"], "not_found", "{args:?}");
    }
    let all = home.json(&["list", "--recursive"]);
    assert!(!paths(&all).iter().any(|p| p.starts_with("Up")), "{all}");
    assert!(!file.exists(), "{:?}", fs::read_to_string(&file));
    assert!(home.opened().is_empty());
}
