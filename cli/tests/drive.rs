//! `icloud drive` on a scratch home: `status` and `open` inspect the folder
//! and the state the sync keeps, with no iCloud, no session bus and a
//! stand-in `xdg-open` that records what it was asked to open.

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

/// `status` reports the local Drive folder and sync state, while `open` hands
/// a local file or folder to the desktop's program for it and refuses invalid,
/// missing, or unsyncable paths without mutating state.
#[test]
fn status_and_open_read_the_folder_and_state_without_changing_them() {
    let home = Home::new();
    let state_before = fs::read(home.state_dir().join("state.db")).unwrap();

    // Synced files live directly under ~/iCloud Drive on disk.
    assert_eq!(fs::read_to_string(home.folder().join("Docs/Plan.pdf")).unwrap(), "plan");
    assert_eq!(
        fs::read_to_string(home.folder().join("Budget.numbers")).unwrap(),
        "12345"
    );

    let st = home.json(&["status"]);
    assert_eq!(st["sync"], "off");
    assert_eq!(st["folder"], json!(home.folder()));
    let styled = home.text(&["status", "--styled"]);
    assert!(styled.contains("Sync: off"), "{styled}");

    let file = home.path().join("sources.jsonl");
    assert!(
        home.command(&["status"])
            .env("GHOST_SOURCES", &file)
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(
        home.command(&["open", "Docs/Plan.pdf"])
            .env("GHOST_SOURCES", &file)
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(!file.exists(), "neither status nor open emits GHOST_SOURCES");
    assert_eq!(
        home.opened(),
        [home.folder().join("Docs/Plan.pdf").display().to_string()]
    );

    fs::remove_file(home.opened_log()).unwrap();
    for id in ["Budget.numbers", "Docs/Plan.pdf", "Docs/"] {
        let clean = id.trim_end_matches('/');
        let opened = home.json(&["open", id]);
        assert_eq!(
            opened,
            json!({ "path": clean, "local_path": home.folder().join(clean), "opened": true })
        );
    }
    assert_eq!(home.text(&["open", "Docs/Plan.pdf", "--ids-only"]), "Docs/Plan.pdf\n");
    assert_eq!(home.opened().len(), 4);

    // Invalid paths, removed read commands, missing paths, and cloud-only packages open nothing.
    fs::remove_file(home.opened_log()).unwrap();
    fs::write(home.path().join("home/outside.txt"), "secret").unwrap();
    for (args, code) in [
        (&["list"][..], "usage"),
        (&["search", "plan"], "usage"),
        (&["show", "Docs/Plan.pdf"], "usage"),
        (&["open"][..], "usage"),
        (&["open", ".nosync"], "usage"),
        (&["open", "../outside.txt"], "usage"),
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
    assert_eq!(fs::read(home.state_dir().join("state.db")).unwrap(), state_before);
    assert!(home.opened().is_empty(), "{:?}", home.opened());

    // Before the first sync there is no state: open reads the folder alone, and makes no state.
    fs::remove_dir_all(home.state_dir()).unwrap();
    assert_eq!(home.json(&["open", "Docs/Plan.pdf"])["opened"], true);
    assert!(!home.state_dir().exists());

    // Without the folder there is nothing to open: said as the sync says it.
    fs::remove_dir_all(home.folder()).unwrap();
    assert_eq!(home.fails(&["open", "Docs/Plan.pdf"]), "folder_missing");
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
    state
        .set_meta(icloud_drive::engine::FAILED, r#"["upload a.txt: refused"]"#)
        .unwrap();
    drop(state);
    let state_before = fs::read(home.state_dir().join("state.db")).unwrap();
    let error = |args: &[&str]| {
        let out = home.run(args);
        assert_eq!(out.status.code(), Some(1), "{args:?}");
        assert!(out.stdout.is_empty(), "{args:?}");
        icloud_session::output::error_line(&out.stderr).unwrap()["error"].clone()
    };

    assert_eq!(
        home.json(&["status"])["not_synced"],
        json!([{ "path": "Pages", "reason": "an app's own folder" }])
    );
    // What the last sync could not carry out is said, though it went through.
    assert_eq!(home.json(&["status"])["failed"], json!(["upload a.txt: refused"]));
    assert!(home.text(&["status", "--styled"]).contains("upload a.txt: refused"));

    for answer in [3, 0] {
        let log = systemctl(&home, answer);
        // Not yet downloaded: the fetch is tried, and with no session to ask iCloud with nothing is opened.
        let tried = error(&["open", "Docs/Taxes.pdf"]);
        assert_eq!(tried["code"], "session_service", "{tried}");
        // An app's own folder says why it is not here, as `status` does, and nothing is tried for it.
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

/// A folder that is a link leads outside iCloud Drive: nothing is opened
/// through it.
#[test]
fn nothing_is_opened_through_a_linked_folder() {
    let home = Home::new();
    let out = home.path().join("home/out");
    fs::create_dir_all(out.join("secret dir")).unwrap();
    fs::write(out.join("secret dir/private.txt"), "secret").unwrap();
    std::os::unix::fs::symlink(&out, home.folder().join("Up")).unwrap();
    let file = home.path().join("sources.jsonl");
    for args in [
        &["open", "Up"][..],
        &["open", "Up/secret dir"],
        &["open", "Up/secret dir/private.txt"],
    ] {
        let out = home.command(args).env("GHOST_SOURCES", &file).output().unwrap();
        assert!(out.stdout.is_empty(), "{args:?}");
        let error = icloud_session::output::error_line(&out.stderr).unwrap();
        assert_eq!(error["error"]["code"], "not_found", "{args:?}");
    }
    assert!(!file.exists(), "{:?}", fs::read_to_string(&file));
    assert!(home.opened().is_empty());
}
