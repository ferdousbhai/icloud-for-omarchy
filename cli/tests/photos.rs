//! The command-line interface, run as the built binary against the fake
//! CloudKit server (`ICLOUD_SESSION_MOCK=1`), every command end to end.
//! HOME and the XDG variables point into a temp directory as well, so a
//! mistake cannot reach the real catalog, cache or ~/Pictures; and PATH is
//! a directory of the test's own stand-ins (`Env::stub`), so the desktop's
//! `xdg-open`, `wl-copy` and `omarchy-theme-bg-set` never run.

#[path = "../../photos/tests/support/mod.rs"]
mod support;

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use support::fake_server::FakeServer;
use support::temp_dir;

struct Env {
    server: FakeServer,
    root: PathBuf,
    _tmp: icloud_session::temp::TempDir,
}

struct Run {
    code: i32,
    stdout: String,
    stderr: String,
}

impl Run {
    /// stdout as one JSON document (an envelope, an error object, or the
    /// bare data with `--quiet`).
    fn doc(&self) -> Value {
        serde_json::from_str(&self.stdout)
            .unwrap_or_else(|e| panic!("stdout is not JSON ({e}):\n{}\nstderr:\n{}", self.stdout, self.stderr))
    }

    /// The `data` of the `{"ok":true,"data","summary"}` envelope on stdout
    /// (whatever the exit code: a batch reports its items and exits 1).
    fn json(&self) -> Value {
        let v = self.doc();
        assert_eq!(v["ok"], true, "not a success envelope: {v}\nstderr:\n{}", self.stderr);
        assert!(v["summary"].is_string(), "{v}");
        v["data"].clone()
    }
}

impl Env {
    fn new(name: &str, count: usize) -> Env {
        let tmp = temp_dir(&format!("cli-{name}"));
        std::fs::create_dir(tmp.path().join("bin")).unwrap();
        Env {
            server: FakeServer::start(0, count),
            root: tmp.path().to_owned(),
            _tmp: tmp,
        }
    }

    fn data(&self) -> PathBuf {
        self.root.join("data-dir")
    }

    /// A stand-in for the program `name` on the binary's PATH: a shell
    /// script with this body (programs it runs need their full path).
    fn stub(&self, name: &str, body: &str) {
        use std::os::unix::fs::PermissionsExt;
        let path = self.root.join("bin").join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// The binary with the fake server, a sandboxed HOME/XDG, and no --data-dir.
    fn bare(&self, args: &[&str]) -> Run {
        self.bare_with(args, &[])
    }

    /// `bare` with extra environment variables.
    fn bare_with(&self, args: &[&str], vars: &[(&str, &Path)]) -> Run {
        self.bare_at(&self.server.url, args, vars)
    }

    /// `bare_with`, but mock mode sends every request to `url`.
    fn bare_at(&self, url: &str, args: &[&str], vars: &[(&str, &Path)]) -> Run {
        let home = self.root.join("home");
        let out: Output = Command::new(env!("CARGO_BIN_EXE_icloud"))
            .arg("photos")
            .args(args)
            // A harness the tests may run under is not told what they list.
            .env_remove("GHOST_SOURCES")
            // Where Recall's socket would be: the test's own, never the one of whoever runs the tests.
            .env("XDG_RUNTIME_DIR", self.root.join("run"))
            .envs(vars.iter().map(|(k, v)| (*k, *v)))
            .env("ICLOUD_SESSION_MOCK", "1")
            .env("ICLOUD_SESSION_MOCK_URL", url)
            .env("ICLOUD_PHOTOS_PLACE_PATIENCE_MS", "200")
            .env("PATH", self.root.join("bin"))
            .env("HOME", &home)
            .env("XDG_DATA_HOME", home.join("xdg-data"))
            .env("XDG_CACHE_HOME", home.join("xdg-cache"))
            .env("XDG_CONFIG_HOME", home.join("xdg-config"))
            .env_remove("DISPLAY")
            .env_remove("WAYLAND_DISPLAY")
            .output()
            .expect("run icloud-photos");
        Run {
            code: out.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        }
    }

    /// Signs the fake back in, as `icloud auth sign-in` does in mock mode.
    fn sign_in(&self) {
        let out = Command::new(env!("CARGO_BIN_EXE_icloud"))
            .args(["auth", "sign-in", "--no-wait"])
            .env("ICLOUD_SESSION_MOCK", "1")
            .env("ICLOUD_SESSION_MOCK_URL", &self.server.url)
            .env("HOME", self.root.join("home"))
            .env("XDG_RUNTIME_DIR", self.root.join("run"))
            .env("PATH", self.root.join("bin"))
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    }

    /// `icloud photos --data-dir <root>/data-dir <args>`.
    fn run(&self, args: &[&str]) -> Run {
        let data = self.data();
        let mut all = vec!["--data-dir", data.to_str().unwrap()];
        all.extend_from_slice(args);
        self.bare(&all)
    }

    /// `run` in text mode: `--styled` forces it even though stdout is a pipe.
    fn styled(&self, args: &[&str]) -> Run {
        let mut all = vec!["--styled"];
        all.extend_from_slice(args);
        self.run(&all)
    }

    /// Run with --json, expect exit 0, and give the envelope's `data`.
    fn json(&self, args: &[&str]) -> Value {
        let mut all = vec!["--json"];
        all.extend_from_slice(args);
        let r = self.run(&all);
        assert_eq!(r.code, 0, "{args:?} failed:\n{}\n{}", r.stdout, r.stderr);
        r.json()
    }

    fn synced(name: &str, count: usize) -> Env {
        let env = Env::new(name, count);
        let r = env.json(&["sync"]);
        assert_eq!(r["mode"], "full");
        env
    }

    fn ids(&self, args: &[&str]) -> Vec<String> {
        let mut all = vec!["list"];
        all.extend_from_slice(args);
        self.json(&all)
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["id"].as_str().unwrap().to_owned())
            .collect()
    }
}

/// `icloud photos leave`: refused without Omacloud (nothing downloaded),
/// then every original into the library, albums as lists, the leaving
/// recorded and Omacloud asked to sync; afterwards what reaches iCloud
/// refuses and status still answers.
#[test]
fn leave_hands_the_library_to_omacloud() {
    let env = Env::synced("leave", 4);
    let library = env.data().join("library");
    let data = env.data();
    let with = |args: &[&str], omacloud: &Path| {
        let mut all = vec!["--json", "--data-dir", data.to_str().unwrap()];
        all.extend_from_slice(args);
        env.bare_with(&all, &[("ICLOUD_OMACLOUD_BIN", omacloud)])
    };
    let missing = env.root.join("no-omacloud");
    let r = with(&["leave", "--yes"], &missing);
    assert_eq!(error_doc(&r)["error"]["code"], "omacloud_missing");
    assert!(!library.exists() || std::fs::read_dir(&library).unwrap().next().is_none());

    // Omacloud syncs one whole folder holding the data directory
    let calls = env.root.join("calls");
    env.stub(
        "omacloud",
        &format!(
            "echo \"$*\" >> '{}'\nif [ \"$1\" = status ]; then echo '{{\"ok\":true,\"data\":{{\"set_up\":true,\"folder\":\"{}\",\"folders\":null}}}}'; else echo '{{\"ok\":true,\"data\":null}}'; fi",
            calls.display(),
            env.root.display()
        ),
    );
    let omacloud = env.root.join("bin/omacloud");
    // nobody to ask and no --yes: nothing happens
    let r = with(&["leave"], &omacloud);
    assert_eq!(error_doc(&r)["error"]["code"], "usage");
    assert_eq!(env.json(&["status"])["downloaded"], 0);

    let r = with(&["leave", "--yes"], &omacloud);
    assert_eq!(r.code, 0, "{}\n{}", r.stdout, r.stderr);
    let d = r.json();
    assert_eq!(d["already"], false);
    assert_eq!(d["omacloud_synced"], true);
    assert_eq!(d["folder"], library.to_str().unwrap());
    assert_eq!(env.json(&["status"])["downloaded"], 4);
    let albums = env.json(&["album", "list"]);
    assert_eq!(d["albums"], albums.as_array().unwrap().len());
    for a in albums.as_array().unwrap() {
        let file = library
            .join("Albums")
            .join(format!("{}.txt", a["name"].as_str().unwrap()));
        let text = std::fs::read_to_string(&file).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
        let lines: Vec<&str> = text.lines().collect();
        assert!(lines.len() >= a["count"].as_u64().unwrap() as usize, "{text}");
        for l in lines {
            assert!(library.join(l).is_file(), "{l} is a file in the library");
        }
    }
    assert!(data.join("data/left-icloud.json").is_file());
    assert!(
        std::fs::read_to_string(&calls)
            .unwrap()
            .lines()
            .any(|l| l == "sync --json")
    );

    // afterwards: what reaches iCloud refuses; status and the catalog answer
    for args in [&["sync"][..], &["export", "--all"], &["export", "--thumb", "X"]] {
        let r = with(args, &omacloud);
        assert_eq!(error_doc(&r)["error"]["code"], "left_icloud", "{args:?}");
    }
    assert!(env.json(&["status"])["left"]["folder"].is_string());
    assert_eq!(env.json(&["list"]).as_array().unwrap().len(), 4);
    let again = with(&["leave", "--yes"], &omacloud);
    assert_eq!(again.code, 0);
    assert_eq!(again.json()["already"], true);
}

fn is_jpeg(p: &Path) -> bool {
    std::fs::read(p).is_ok_and(|b| b.starts_with(b"\xFF\xD8"))
}

#[test]
fn usage_help_and_exit_codes() {
    let env = Env::new("usage", 3);
    let help = env.bare(&["--help"]);
    assert_eq!(help.code, 0);
    for cmd in [
        "status",
        "sync",
        "album",
        "list",
        "search",
        "show",
        "export",
        "add",
        "delete",
        "undelete",
        "open",
        "copy",
        "wallpaper",
        "previews",
        "prune",
        "config",
        "leave",
    ] {
        assert!(help.stdout.contains(cmd), "--help lists {cmd}");
    }
    for cmd in ["list", "export"] {
        let own = env.bare(&[cmd, "--help"]);
        assert_eq!(own.code, 0, "{cmd} --help");
        assert!(
            own.stdout.contains("Exit codes: 0 ok, 1 any failure"),
            "{cmd} --help names the exit codes"
        );
    }
    // The --ids-only line names every command that sets ids, as docs/CLI.md does.
    for part in [
        "open, copy, wallpaper: item ids",
        "export, delete, undelete: the items that succeeded",
    ] {
        assert!(help.stdout.contains(part), "--help says {part}");
    }
    assert_eq!(env.bare(&["frobnicate"]).code, 1);
    assert_eq!(env.run(&["list", "--kind", "painting"]).code, 1);
    assert_eq!(env.run(&["list", "--since", "last tuesday"]).code, 1);
    assert_eq!(env.run(&["export"]).code, 1, "an id or --all is required");
    assert_eq!(env.run(&["add"]).code, 1);

    // Not found: exit 1, and with --json the error object on stderr.
    let r = env.run(&["--json", "show", "NO-SUCH-ID"]);
    assert_eq!(r.code, 1);
    let err = error_doc(&r);
    assert_eq!(err["error"]["code"], "not_found");
    assert!(err["error"]["message"].as_str().unwrap().contains("NO-SUCH-ID"));
    assert!(err["error"]["hint"].as_str().unwrap().contains("icloud photos sync"));
    // A usage error with --json is JSON too, with a --help hint.
    let r = env.run(&["--json", "list", "--kind", "painting"]);
    assert_eq!(r.code, 1);
    let err = error_doc(&r);
    assert_eq!(err["error"]["code"], "usage");
    assert_eq!(
        err["error"]["hint"],
        "Try: --kind photo|video|live|screenshot (run `icloud photos list --help`)"
    );
    // In text mode clap's own message, on stderr.
    let r = env.styled(&["list", "--kind", "painting"]);
    assert_eq!(r.code, 1);
    assert!(r.stdout.is_empty() && r.stderr.starts_with("error:"), "{}", r.stderr);
    // An unknown id is not found before delete asks anything.
    let r = env.run(&["--json", "delete", "NO-SUCH-ID"]);
    assert_eq!(r.code, 1, "the id is checked first: {}", r.stderr);
}

#[test]
fn open_runs_the_app_in_its_place() {
    use std::os::unix::fs::PermissionsExt;
    let env = Env::new("app", 1);
    let app = env.root.join("fake-app");
    std::fs::write(&app, "#!/bin/sh\necho \"app args:$#\"\nexit 7\n").unwrap();
    std::fs::set_permissions(&app, std::fs::Permissions::from_mode(0o755)).unwrap();
    // No command is a usage error, and runs nothing.
    let r = env.bare_with(&[], &[("ICLOUD_PHOTOS_APP", &app)]);
    assert_eq!(r.code, 1, "{}", r.stderr);
    assert!(!r.stdout.contains("app args"));
    // `open` with no id (the desktop entry's `Exec=icloud photos open`), whatever the output flags.
    for args in [&["open"][..], &["--json", "open"]] {
        let r = env.bare_with(args, &[("ICLOUD_PHOTOS_APP", &app)]);
        assert_eq!((r.code, r.stdout.trim()), (7, "app args:0"), "{args:?}: {}", r.stderr);
    }
    // A missing app is an error, not a hang: on stderr, exit 1, as JSON in a machine mode.
    let r = env.bare_with(&["open"], &[("ICLOUD_PHOTOS_APP", &env.root.join("nope"))]);
    assert_eq!(r.code, 1);
    assert!(r.stderr.contains("cannot open the app"), "{}", r.stderr);
    let r = env.bare_with(&["--json", "open"], &[("ICLOUD_PHOTOS_APP", &env.root.join("nope"))]);
    assert_eq!(r.code, 1);
    assert!(r.stdout.is_empty(), "{}", r.stdout);
    let err = error_doc(&r);
    assert!(
        err["error"]["message"]
            .as_str()
            .unwrap()
            .contains("cannot open the app"),
        "{err}"
    );
    // --medium needs an item to open.
    let r = env.bare_with(&["--json", "open", "--medium"], &[("ICLOUD_PHOTOS_APP", &app)]);
    assert_eq!(
        (r.code, error_doc(&r)["error"]["code"].as_str()),
        (1, Some("usage")),
        "{}",
        r.stderr
    );
    // Help and the version need no display (none is set here) and never start the app.
    for args in [&["--help"][..], &["open", "--help"]] {
        let r = env.bare_with(args, &[("ICLOUD_PHOTOS_APP", &app)]);
        assert_eq!(r.code, 0, "{args:?}: {}", r.stderr);
        assert!(!r.stdout.contains("app args"), "{args:?} started the app");
    }
    let help = env.bare(&["open", "--help"]).stdout;
    assert!(help.contains("Open the Photos window"), "{help}");
    assert!(env.bare(&["--help"]).stdout.contains("Open the Photos window"));
}

#[test]
fn status_and_sync() {
    let env = Env::new("status", 12);
    let s = env.json(&["status"]);
    assert_eq!(s["signed_in"], true);
    assert_eq!(s["mock"], true);
    assert_eq!(s["catalog_exists"], false);
    assert_eq!(s["last_sync"], Value::Null);
    let data = env.data();
    assert_eq!(
        s["catalog"].as_str().map(PathBuf::from),
        Some(data.join("data/catalog.db"))
    );
    assert_eq!(s["library_dir"].as_str().map(PathBuf::from), Some(data.join("library")));
    assert_eq!(s["cache_dir"].as_str().map(PathBuf::from), Some(data.join("cache")));
    assert!(
        !data.join("data/catalog.db").exists(),
        "status does not create the catalog"
    );

    let r = env.styled(&["sync"]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert!(
        r.stdout.starts_with("Full sync: 12 updated, 0 removed, 3 albums"),
        "{}",
        r.stdout
    );
    let again = env.json(&["sync"]);
    assert_eq!(
        (again["mode"].as_str(), again["assets"].as_i64()),
        (Some("incremental"), Some(0))
    );
    let full = env.json(&["sync", "--full"]);
    assert_eq!(
        (full["mode"].as_str(), full["assets"].as_i64(), full["albums"].as_i64()),
        (Some("full"), Some(12), Some(3))
    );

    let s = env.json(&["status"]);
    assert_eq!(
        (s["assets"].as_i64(), s["albums"].as_i64(), s["downloaded"].as_i64()),
        (Some(12), Some(3), Some(0))
    );
    assert_eq!(s["incremental_sync_ready"], true);
    assert!(s["last_sync"].as_str().is_some_and(|t| t.ends_with('Z')));
    let human = env.styled(&["status"]);
    assert!(
        human.stdout.contains("Signed in:     yes [mock]") && human.stdout.contains("Items:         12"),
        "{}",
        human.stdout
    );
}

#[test]
fn albums_list_and_info() {
    let env = Env::synced("list", 30);
    let albums = env.json(&["album", "list"]);
    let names: Vec<(&str, i64)> = albums
        .as_array()
        .unwrap()
        .iter()
        .map(|a| (a["name"].as_str().unwrap(), a["count"].as_i64().unwrap()))
        .collect();
    assert_eq!(names, vec![("Trips", 10), ("Family", 6), ("Empty album", 0)]);
    let human = env.styled(&["album", "list"]);
    assert_eq!(human.stdout.lines().next(), Some("ALBUM-TRIPS\t10\tTrips"));

    let all = env.json(&["list"]);
    let all = all.as_array().unwrap();
    assert_eq!(all.len(), 30);
    let created: Vec<i64> = all.iter().map(|r| r["created_unix"].as_i64().unwrap()).collect();
    assert!(created.windows(2).all(|w| w[0] >= w[1]), "newest first");
    for key in [
        "id",
        "filename",
        "created",
        "kind",
        "size",
        "local_path",
        "favorite",
        "duration",
        "title",
        "caption",
        "keywords",
        "latitude",
        "longitude",
    ] {
        assert!(all[0].get(key).is_some(), "list has {key}");
    }

    assert_eq!(env.ids(&["--album", "ALBUM-FAMILY"]).len(), 6);
    assert_eq!(env.ids(&["--limit", "4"]).len(), 4);
    // The fake library: every 10th item from #7 is a video, from #2 a Live Photo.
    assert_eq!(env.ids(&["--kind", "video"]).len(), 3);
    assert_eq!(env.ids(&["--kind", "live"]).len(), 3);
    // And from #4 a screenshot, which is none of the other three.
    assert_eq!(env.ids(&["--kind", "screenshot"]).len(), 3);
    assert_eq!(env.ids(&["--kind", "photo"]).len(), 21);
    let cutoff = all[9]["created"].as_str().unwrap();
    assert_eq!(env.ids(&["--since", cutoff]).len(), 10);
    let day = &cutoff[..10];
    assert!(env.ids(&["--since", day]).len() >= 10);
    assert_eq!(env.run(&["list", "--album", "NOPE"]).code, 1);

    let human = env.styled(&["list", "--limit", "1"]);
    let mut lines = human.stdout.lines();
    let cols: Vec<&str> = lines.next().unwrap().split('\t').collect();
    assert_eq!(cols.len(), 6, "{}", human.stdout);
    assert_eq!(cols[0], all[0]["id"]);
    assert_eq!(cols[5], "-", "not downloaded");
    assert_eq!(
        lines.next(),
        Some("Showing 1 item (more available; pass --page-token o1)")
    );

    let id = all[0]["id"].as_str().unwrap();
    let info = env.json(&["show", id]);
    assert_eq!(info["id"], id);
    assert_eq!(info["deleted"], false);
    let in_albums: Vec<&str> = info["albums"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["name"].as_str().unwrap())
        .collect();
    assert_eq!(in_albums, vec!["Trips", "Family"], "item #0 is in both albums");
    assert!(env.styled(&["show", id]).stdout.contains("Albums:    Trips, Family"));
}

/// The ids `search` gives for these arguments, in its order.
fn found(env: &Env, args: &[&str]) -> Vec<String> {
    let mut all = vec!["search"];
    all.extend_from_slice(args);
    let rows = env.json(&all);
    rows.as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].as_str().unwrap().to_owned())
        .collect()
}

/// `search` narrows by everything iCloud says of an item, which the sync
/// keeps: the fake's item #i is a favourite when i % 6 == 0, a screenshot
/// when i % 10 == 4, has a title ("Sunset i") when i % 12 == 5, a caption
/// ("Dinner at the Harbour, table i") when i % 8 == 1 and the keywords
/// beach and été when i % 9 == 3; two in three say where they were taken,
/// in Lisbon, in Sintra (23 km from it) or in Tokyo. #0 is the newest, two
/// days between one and the next.
/// `search --near NAME` asks Lastbook where the place is, the name one
/// argument, and says which place it used; what Lastbook says is held to
/// the globe, and without an answer the error says to give coordinates.
#[test]
fn search_near_a_place_by_name_asks_lastbook() {
    let env = Env::synced("search-place", 30);
    let asked = env.root.join("asked");
    let stub = |answer: &str| {
        env.stub(
            "lastbook",
            &format!(
                "for a in \"$@\"; do printf '<%s>' \"$a\"; done >>'{}'\nprintf '%s' '{}'",
                asked.display(),
                answer.replace('\'', "'\\''")
            ),
        );
    };
    let by_point = env
        .run(&["--quiet", "--ids-only", "search", "--near", "38.7223,-9.1393"])
        .stdout;
    assert!(by_point.lines().count() > 1, "{by_point}");

    // One exact match among partial ones: it is the place, and the summary names it.
    stub(
        r#"{"query":"x","places":[{"name":"Lisbon Falls","detail":"Maine, United States","lat":44.0,"lon":-70.06,"match":"partial"},
        {"name":"Lisbon","kind":"city","detail":"Lisbon, Portugal","lat":38.7223,"lon":-9.1393,"match":"exact"}]}"#,
    );
    let r = env.run(&["--quiet", "--ids-only", "search", "--near", "Lisbon"]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert_eq!(r.stdout, by_point);
    let r = env.run(&["--json", "search", "--near", "Lisbon", "--radius", "25"]);
    assert!(
        r.stderr.contains("near Lisbon, Lisbon, Portugal (25 km)")
            || r.stdout.contains("near Lisbon, Lisbon, Portugal (25 km)"),
        "{} {}",
        r.stdout,
        r.stderr
    );
    // The name is one argument, whatever is in it.
    let tricky = "St. John's \"Old\" Town; $(touch pwned) `id`";
    let r = env.run(&["--quiet", "--count", "search", "--near", tricky]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    let said = std::fs::read_to_string(&asked).unwrap();
    assert!(said.ends_with(&format!("<place><{tricky}>")), "{said}");
    assert!(said.contains("<place><Lisbon>"), "{said}");
    // A name is whatever is not two numbers with a comma between, though every letter of it could stand in a
    // number: Ee is a village in Friesland, and a street's number comes before a comma too.
    for name in [
        "Ee",
        "E",
        "e",
        "1600 Pennsylvania Avenue, Washington",
        "10, Downing Street",
        "1e, 2",
    ] {
        let r = env.run(&["--quiet", "--count", "search", "--near", name]);
        assert_eq!(r.code, 0, "{name}: {}", r.stderr);
        let said = std::fs::read_to_string(&asked).unwrap();
        assert!(said.ends_with(&format!("<place><{name}>")), "{name}: {said}");
    }
    // And two numbers are a point, however they are written: Lastbook is not asked.
    let before = std::fs::read_to_string(&asked).unwrap();
    for point in ["38.7223, -9.1393", " +38.7223,-9.1393", "3.87223e1,-9.1393E0"] {
        let r = env.run(&["--quiet", "--ids-only", "search", "--near", point]);
        assert_eq!(
            (r.code, r.stdout.as_str()),
            (0, by_point.as_str()),
            "{point}: {}",
            r.stderr
        );
    }
    assert_eq!(std::fs::read_to_string(&asked).unwrap(), before);

    // Several places of that very name: the first is used and the others are named.
    stub(
        r#"{"places":[{"name":"Lisbon","detail":"Lisbon, Portugal","lat":38.7223,"lon":-9.1393,"match":"exact"},
        {"name":"Lisbon","detail":"Ohio, United States","lat":40.77,"lon":-80.77,"match":"exact"}]}"#,
    );
    let r = env.run(&["--json", "search", "--near", "Lisbon"]);
    let all = format!("{}{}", r.stdout, r.stderr);
    assert!(
        all.contains(
            "near Lisbon, Lisbon, Portugal (10 km); also Lisbon, Ohio, United States: name one with its region"
        ),
        "{all}"
    );

    // Partial matches only: the first, and the summary says none is named so.
    stub(r#"{"places":[{"name":"Lisbon Falls","detail":"Maine","lat":38.7223,"lon":-9.1393,"match":"partial"}]}"#);
    let r = env.run(&["--json", "search", "--near", "Lisb"]);
    let all = format!("{}{}", r.stdout, r.stderr);
    assert_eq!(r.code, 0, "{all}");
    assert!(
        all.contains("near Lisbon Falls, Maine (10 km); no place is named exactly \\\"Lisb\\\""),
        "{all}"
    );

    let code = |args: &[&str]| {
        let r = env.run(args);
        assert_eq!((r.code, r.stdout.as_str()), (1, ""), "{args:?}");
        let e = icloud_session::output::error_line(r.stderr.as_bytes()).unwrap_or_else(|| panic!("{}", r.stderr));
        (e["error"]["code"].as_str().unwrap().to_owned(), e["error"].to_string())
    };
    // No place of that name.
    stub(r#"{"query":"Nowhere","places":[]}"#);
    let (kind, said) = code(&["--quiet", "search", "--near", "Nowhere"]);
    assert_eq!(kind, "not_found");
    assert!(said.contains("LAT,LON"), "{said}");
    // An answer that is none, a place off the globe, and a Lastbook that fails.
    for answer in [
        "half a li",
        "",
        r#"{"places":[{"name":"Off","lat":91,"lon":0,"match":"exact"}]}"#,
    ] {
        stub(answer);
        let (kind, said) = code(&["--quiet", "search", "--near", "Lisbon"]);
        assert_eq!(kind, "place_names_unavailable", "{answer}");
        assert!(said.contains("LAT,LON") && said.contains("Lastbook"), "{said}");
    }
    env.stub("lastbook", "exit 3");
    let (kind, said) = code(&["--quiet", "search", "--near", "Lisbon"]);
    assert_eq!(kind, "place_names_unavailable");
    assert!(said.contains("exited with 3"), "{said}");
    // One that never answers is stopped after a few seconds.
    env.stub("lastbook", "exec /usr/bin/sleep 60");
    let began = std::time::Instant::now();
    let (kind, said) = code(&["--quiet", "search", "--near", "Lisbon"]);
    assert_eq!(kind, "place_names_unavailable");
    assert!(said.contains("did not answer within"), "{said}");
    assert!(began.elapsed() < std::time::Duration::from_secs(20));
    env.stub("lastbook", "exit 3");
    // Coordinates never ask it.
    let before = std::fs::read_to_string(&asked).unwrap();
    assert_eq!(
        env.run(&["--quiet", "--ids-only", "search", "--near", "38.7223,-9.1393"])
            .stdout,
        by_point
    );
    assert_eq!(std::fs::read_to_string(&asked).unwrap(), before);
    assert!(!env.root.join("pwned").exists() && !std::path::Path::new("pwned").exists());
}

#[test]
fn search_finds_items_by_what_icloud_says_of_them() {
    let env = Env::synced("search", 30);
    let all = env.ids(&[]);
    let at = |indexes: &[usize]| -> Vec<String> { indexes.iter().map(|&i| all[i].clone()).collect() };
    let lisbon = "38.7223,-9.1393";

    // No argument: everything, newest first, as `list` gives it.
    assert_eq!(found(&env, &[]), all);
    assert_eq!(found(&env, &["--limit", "3"]), at(&[0, 1, 2]));

    // The kinds told apart, and favourites.
    assert_eq!(found(&env, &["--kind", "screenshot"]), at(&[4, 14, 24]));
    assert_eq!(found(&env, &["--kind", "video"]), at(&[7, 17, 27]));
    assert_eq!(found(&env, &["--kind", "live"]), at(&[2, 12, 22]));
    assert_eq!(found(&env, &["--kind", "photo"]).len(), 21);
    assert_eq!(found(&env, &["--favorite"]), at(&[0, 6, 12, 18, 24]));
    assert_eq!(found(&env, &["--favorite", "--kind", "screenshot"]), at(&[24]));
    let fav_err = env.run(&["--json", "search", "--favourite"]);
    let fav_e = &error_doc(&fav_err)["error"];
    assert_eq!(fav_e["code"], "usage");
    assert!(
        fav_e["hint"]
            .as_str()
            .unwrap()
            .contains("Try: icloud photos search --favorite"),
        "{fav_e}"
    );

    // Dates: --since takes the moment in, --before leaves it out.
    assert_eq!(found(&env, &["--since", "2026-09-10"]), at(&[0, 1, 2, 3, 4, 5]));
    assert_eq!(found(&env, &["--before", "2026-09-10"]).len(), 24);
    assert_eq!(
        found(&env, &["--since", "2026-09-10", "--before", "2026-09-15"]),
        at(&[3, 4, 5])
    );
    assert_eq!(
        found(&env, &["--since", "2026-09-15", "--before", "2026-09-10"]),
        at(&[])
    );

    // An album by its id or by its name, whatever its case.
    assert_eq!(found(&env, &["--album", "ALBUM-FAMILY"]), at(&[0, 5, 10, 15, 20, 25]));
    assert_eq!(found(&env, &["--album", "family"]), at(&[0, 5, 10, 15, 20, 25]));
    assert_eq!(found(&env, &["--album", "Trips", "--kind", "video"]), at(&[27]));

    // A place by its coordinates: ten kilometres around unless --radius says, the nearest not first but newest.
    assert_eq!(found(&env, &["--near", lisbon]), at(&[0, 1, 9, 10, 18, 19, 27, 28]));
    assert_eq!(
        found(&env, &["--near", lisbon, "--radius", "30"]),
        at(&[0, 1, 3, 4, 9, 10, 12, 13, 18, 19, 21, 22, 27, 28])
    );
    assert_eq!(found(&env, &["--near", "35.68,139.65", "--favorite"]), at(&[6, 24]));
    assert_eq!(found(&env, &["--near", "-33.87,151.21", "--radius", "500"]), at(&[]));
    let near = env.json(&["search", "--near", "38.8,-9.38", "--radius", "1", "--limit", "1"]);
    assert_eq!(near[0]["id"], all[3]);
    let km = near[0]["distance_km"].as_f64().unwrap();
    assert!((0.2..0.5).contains(&km), "{km} km from the point asked for");
    assert!(env.json(&["search", "--limit", "1"])[0].get("distance_km").is_none());

    // Words: every one of them, in the file name, the title, the caption or a keyword, case aside.
    assert_eq!(found(&env, &["dinner", "HARBOUR"]), at(&[1, 9, 17, 25]));
    assert_eq!(found(&env, &["dinner harbour", "25"]), at(&[25]));
    assert_eq!(found(&env, &["sunset"]), at(&[5, 17, 29]));
    assert_eq!(found(&env, &["ÉTÉ"]), at(&[3, 12, 21]));
    assert_eq!(found(&env, &["beach", "--kind", "live"]), at(&[12]));
    assert_eq!(found(&env, &["img_1030"]), at(&[0]));
    assert_eq!(found(&env, &["dinner", "beach"]), at(&[]));

    // The items are `list`'s, with what was searched by.
    let row = &env.json(&["search", "sunset", "dinner"])[0];
    assert_eq!(row["id"], all[17]);
    assert_eq!(
        (&row["kind"], &row["duration"], &row["favorite"]),
        (
            &serde_json::json!("video"),
            &serde_json::json!(29.5),
            &serde_json::json!(false)
        )
    );
    assert_eq!(row["title"], "Sunset 17");
    assert_eq!(row["caption"], "Dinner at the Harbour, table 17");
    assert_eq!(row["keywords"], serde_json::json!([]));
    assert_eq!(row["latitude"], Value::Null);
    let placed = &env.json(&["search", "beach", "--limit", "1"])[0];
    assert_eq!(placed["keywords"], serde_json::json!(["beach", "été"]));
    assert_eq!(
        (placed["latitude"].as_f64(), placed["longitude"].as_f64()),
        (Some(38.8029), Some(-9.3817))
    );
    assert_eq!(placed, &env.json(&["list"])[3], "list gives the same item");

    // `info` says the same of one item, to a person too.
    let info = env.json(&["show", &all[12]]);
    assert_eq!(
        (&info["favorite"], &info["kind"], &info["duration"]),
        (&serde_json::json!(true), &serde_json::json!("live"), &Value::Null)
    );
    assert!(
        env.styled(&["show", &all[17]])
            .stdout
            .contains("Length:    29.5 seconds")
    );
    let text = env.styled(&["show", &all[12]]).stdout;
    for line in [
        "Length:    -",
        "Favourite: yes",
        "Place:     38.80290,-9.38170",
        "Keywords:  beach, été",
    ] {
        assert!(text.contains(line), "no {line:?} in:\n{text}");
    }

    // The output modes, as `list` has them.
    let text = env.styled(&["search", "--near", lisbon, "--limit", "2"]).stdout;
    let cols: Vec<&str> = text.lines().next().unwrap().split('\t').collect();
    assert_eq!((cols.len(), cols[0], cols[6]), (7, all[0].as_str(), "0.0 km"), "{text}");
    assert_eq!(
        env.styled(&["search", "--limit", "1"])
            .stdout
            .trim_end()
            .split('\t')
            .count(),
        6
    );
    assert_eq!(env.run(&["search", "--favorite", "--count"]).stdout.trim(), "5");
    let ids = env.run(&["search", "--kind", "screenshot", "--ids-only"]).stdout;
    assert_eq!(ids.lines().collect::<Vec<_>>(), at(&[4, 14, 24]));
    let envelope = env.run(&["search", "nothing-is-called-this"]);
    assert_eq!(envelope.code, 0, "finding nothing is no failure");
    assert_eq!(envelope.doc()["summary"], "0 items");

    // What cannot be asked is a usage error that says why, and an album nothing has is not found.
    let code = |args: &[&str]| {
        let mut all = vec!["--json"];
        all.extend_from_slice(args);
        let r = env.run(&all);
        assert_eq!((r.code, r.stdout.as_str()), (1, ""), "{args:?}");
        let e = icloud_session::output::error_line(r.stderr.as_bytes()).unwrap_or_else(|| panic!("{}", r.stderr));
        (
            e["error"]["code"].as_str().unwrap().to_owned(),
            e["error"]["message"].to_string(),
        )
    };
    // A place's name with no Lastbook to look it up: said so, with the way that needs none.
    let (kind, message) = code(&["search", "--near", "Lisbon"]);
    assert_eq!(kind, "place_names_unavailable");
    assert!(
        message.contains("Lastbook") && message.contains("not installed"),
        "{message}"
    );
    for bad in [
        &["search", "--near", "91,0"][..],
        &["search", "--near", "38.7"],
        &["search", "--near", "1e5,0"],
        &["search", "--near", "0,181"],
        &["search", "--near", "-9"],
        &["search", "--near", "--help-me"],
        &["search", "--near", "-Lisbon"],
        &["search", "--near", ""],
        &["search", "--near", "a\nb"],
        &["search", "--near", lisbon, "--radius", "0"],
        &["search", "--radius", "5"],
        &["search", "--kind", "panorama"],
        &["search", "--since", "last week"],
    ] {
        assert_eq!(code(bad).0, "usage", "{bad:?}");
    }
    assert_eq!(code(&["search", "--album", "Nowhere"]).0, "not_found");
}

/// A catalog an earlier release made knows its items and nothing a search
/// goes by: `search` says so rather than answer "none" in silence, the next
/// sync lists everything although a change token was kept, and then it knows.
#[test]
fn a_catalog_from_before_search_says_so_until_a_sync_has_filled_it() {
    let env = Env::synced("search-old", 30);
    assert_eq!(found(&env, &["--favorite"]).len(), 5);
    {
        let conn = rusqlite::Connection::open(env.data().join("data/catalog.db")).unwrap();
        for column in [
            "favorite",
            "subtype",
            "duration_ms",
            "title",
            "caption",
            "keywords",
            "lat",
            "lon",
        ] {
            conn.execute(&format!("ALTER TABLE assets DROP COLUMN {column}"), [])
                .unwrap();
        }
    }
    let r = env.run(&["--json", "search", "--favorite"]);
    assert_eq!(r.code, 0);
    let v = r.doc();
    assert_eq!(
        (v["data"].as_array().unwrap().len(), &v["summary"]),
        (0, &serde_json::json!("0 items"))
    );
    assert!(
        v["meta"]["warning"].as_str().unwrap().contains("icloud photos sync"),
        "{v}"
    );
    assert!(
        r.stderr.starts_with("warning: this catalog was made before"),
        "{}",
        r.stderr
    );
    // `list` gives every item as before, with the same word about what it cannot say of them.
    let r = env.run(&["--json", "list"]);
    assert_eq!(r.json().as_array().unwrap().len(), 30);
    assert!(r.stderr.starts_with("warning: "), "{}", r.stderr);

    assert_eq!(env.json(&["status"])["incremental_sync_ready"], false);
    assert_eq!(env.json(&["sync"])["mode"], "full");
    assert_eq!(env.json(&["status"])["incremental_sync_ready"], true);
    let r = env.run(&["--json", "search", "--favorite"]);
    assert_eq!((r.json().as_array().unwrap().len(), r.stderr.as_str()), (5, ""));
    assert!(r.doc().get("meta").is_none());
    assert_eq!(env.json(&["sync"])["mode"], "incremental");
}

/// A change made on another device reaches an incremental sync as the
/// asset's record alone, and what it says is kept: the item is found by it.
#[test]
fn search_follows_what_an_incremental_sync_brings() {
    let env = Env::synced("search-sync", 30);
    let all = env.ids(&[]);
    let tokyo = "35.6762,139.6503";
    assert_eq!(found(&env, &["ferry"]), Vec::<String>::new());
    assert_eq!(found(&env, &["--near", tokyo]).len(), 6);

    // #2 said nothing of itself: no favourite, no caption, no place.
    env.server
        .describe_elsewhere(&all[2], true, Some("Ferry to the island"), Some((35.6762, 139.6503)));
    // #0 was a favourite in Lisbon, and is neither any more.
    env.server.describe_elsewhere(&all[0], false, None, None);
    assert_eq!(
        found(&env, &["ferry"]),
        Vec::<String>::new(),
        "search reads the catalog, not iCloud"
    );
    assert_eq!(env.json(&["sync"])["mode"], "incremental");

    assert_eq!(found(&env, &["ferry"]), vec![all[2].clone()]);
    assert_eq!(
        found(&env, &["--favorite", "--limit", "2"]),
        vec![all[2].clone(), all[6].clone()]
    );
    assert_eq!(found(&env, &["--near", tokyo]).len(), 7);
    let first = &env.json(&["search", "--limit", "1"])[0];
    assert_eq!(
        (&first["id"], &first["favorite"], &first["latitude"]),
        (&serde_json::json!(all[0]), &serde_json::json!(false), &Value::Null)
    );
    // What the master says stayed: the kind and the file's name.
    let ferry = &env.json(&["search", "ferry"])[0];
    assert_eq!(
        (ferry["kind"].as_str(), ferry["filename"].as_str()),
        (Some("live"), Some("IMG_1028.HEIC"))
    );
}

#[test]
fn the_items_a_command_showed_are_said_where_ghost_sources_names_a_file() {
    let env = Env::synced("sources", 30);
    let file = env.root.join("sources.jsonl");
    let data = env.data();
    let run = |args: &[&str]| {
        let mut all = vec!["--data-dir", data.to_str().unwrap(), "--json"];
        all.extend_from_slice(args);
        let r = env.bare_with(&all, &[("GHOST_SOURCES", &file)]);
        assert_eq!(r.code, 0, "{args:?}: {}", r.stderr);
        r.json()
    };
    let said = || -> Vec<Value> {
        let text = std::fs::read_to_string(&file).unwrap_or_default();
        text.lines().map(|line| serde_json::from_str(line).unwrap()).collect()
    };

    // Nothing asked, nothing written; albums and a status are no items.
    env.json(&["list", "--limit", "2"]);
    run(&["album", "list"]);
    run(&["status"]);
    assert!(!file.exists());

    // A list says each item: its id, its file name, when it was taken, and the album asked for.
    let rows = run(&["list", "--album", "ALBUM-FAMILY", "--limit", "2"]);
    let first = &rows[0];
    let listed = said();
    assert_eq!(listed.len(), 2);
    assert_eq!(
        listed[0],
        serde_json::json!({"app": "icloud", "id": format!("photos:{}", first["id"].as_str().unwrap()), "how": "listed", "title": first["filename"],
            "from": "Family", "at": first["created_unix"].as_i64().unwrap() * 1000})
    );
    // No album asked for, none said.
    run(&["list", "--limit", "1"]);
    assert!(said()[2].get("from").is_none());

    // One item shown or fetched is read: info, thumb, download by id.
    let id = first["id"].as_str().unwrap();
    run(&["show", id]);
    run(&["export", "--thumb", id]);
    run(&["export", id]);
    let all = said();
    assert_eq!(all.len(), 6);
    for line in &all[3..] {
        assert_eq!(
            (&line["how"], &line["id"], &line["title"]),
            (
                &serde_json::json!("read"),
                &serde_json::json!(format!("photos:{}", first["id"].as_str().unwrap())),
                &first["filename"]
            )
        );
    }
    // `download --all` fills the library folder: nothing is said of it.
    run(&["export", "--all"]);
    assert_eq!(said().len(), 6);

    // Every id a line records is the one `open` takes, as one argument that is no option: the original, handed
    // to the desktop's program for it (a stand-in for xdg-open here). Opening an item is no look at it: no line.
    let opened = env.root.join("opened");
    env.stub("xdg-open", &format!("echo \"$1\" >> '{}'", opened.display()));
    let ids: std::collections::BTreeSet<&str> = all
        .iter()
        .map(|line| line["id"].as_str().unwrap().strip_prefix("photos:").unwrap())
        .collect();
    assert!(ids.len() >= 2, "{ids:?}");
    for id in &ids {
        assert!(!id.starts_with('-'), "{id}");
        let v = run(&["open", id]);
        assert_eq!(
            (&v["id"], &v["opened"]),
            (&serde_json::json!(id), &serde_json::json!(true))
        );
    }
    assert_eq!(std::fs::read_to_string(&opened).unwrap().lines().count(), ids.len());
    assert_eq!(said().len(), 6);

    // A search says what it found as a list does, with an item's caption as its first words.
    let found = run(&["search", "dinner", "--album", "Family", "--limit", "1"]);
    assert_eq!(
        said()[6..],
        [
            serde_json::json!({"app": "icloud", "id": format!("photos:{}", found[0]["id"].as_str().unwrap()), "how": "listed",
            "title": found[0]["filename"], "from": "Family", "at": found[0]["created_unix"].as_i64().unwrap() * 1000,
            "text": "Dinner at the Harbour, table 25"})
        ]
    );
    // And its id is one `open` takes.
    assert_eq!(run(&["open", found[0]["id"].as_str().unwrap()])["opened"], true);
}

#[test]
fn thumb_and_download() {
    let env = Env::synced("download", 4);
    let live = env.ids(&["--kind", "live", "--limit", "1"]).remove(0);
    let photo = env.ids(&["--kind", "photo", "--limit", "1"]).remove(0);

    // Before it is fetched a row has no preview to show, and `list` fetches none.
    let row = |id: &str| {
        let rows = env.json(&["list"]);
        rows.as_array().unwrap().iter().find(|r| r["id"] == id).unwrap().clone()
    };
    assert!(row(&live)["thumb_path"].is_null());
    let t = env.json(&["export", "--thumb", &live]);
    let cached = PathBuf::from(t["path"].as_str().unwrap());
    assert!(cached.starts_with(env.data().join("cache/thumbs")) && is_jpeg(&cached));
    // Now `list` names the cached preview, and only that item's: what the bar widget's card draws from.
    assert_eq!(
        row(&live)["thumb_path"].as_str().map(PathBuf::from),
        Some(cached.clone())
    );
    assert!(row(&photo)["thumb_path"].is_null());
    assert_eq!(env.json(&["show", &live])["thumb_path"], row(&live)["thumb_path"]);
    let out = env.root.join("exports/t.jpg");
    let r = env.styled(&["export", "--thumb", &live, "--out", out.to_str().unwrap()]);
    assert_eq!((r.code, r.stdout.trim()), (0, out.to_str().unwrap()));
    assert!(is_jpeg(&out));

    // A Live Photo brings its video; both land in the library folder.
    let r = env.styled(&["export", &live]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    let paths: Vec<PathBuf> = r.stdout.lines().map(PathBuf::from).collect();
    let library = env.data().join("library");
    assert_eq!(paths.len(), 2, "{}", r.stdout);
    assert!(
        paths
            .iter()
            .all(|p| p.starts_with(env.data().join("library")) && p.exists())
    );
    assert!(paths[0].extension().is_some_and(|e| e == "HEIC") && paths[1].extension().is_some_and(|e| e == "MOV"));
    let info = env.json(&["show", &live]);
    assert_eq!(info["local_path"].as_str().map(PathBuf::from).as_ref(), Some(&paths[0]));
    assert_eq!(info["live_path"].as_str().map(PathBuf::from).as_ref(), Some(&paths[1]));
    // Again: already there, same paths, no second copy.
    let again = env.json(&["export", &live]);
    assert_eq!(again[0]["path"].as_str().map(PathBuf::from).as_ref(), Some(&paths[0]));

    // --out DIR puts the original there instead.
    let dir = env.root.join("elsewhere");
    let r = env.json(&["export", &photo, "--out", dir.to_str().unwrap()]);
    let p = PathBuf::from(r[0]["path"].as_str().unwrap());
    assert!(p.starts_with(&dir) && is_jpeg(&p), "{p:?}");
    assert_eq!(r[0]["live_path"], Value::Null);
    // An export is not the library's copy: the catalog does not record it.
    assert_eq!(env.json(&["show", &photo])["local_path"], Value::Null);
    // One already in the library is copied out, video and all, and the
    // catalog keeps the library's paths. Again: the same files, no "(2)".
    let mut p = PathBuf::new();
    for _ in 0..2 {
        let r = env.json(&["export", &live, "--out", dir.to_str().unwrap()]);
        p = PathBuf::from(r[0]["path"].as_str().unwrap());
        let v = PathBuf::from(r[0]["live_path"].as_str().unwrap());
        assert_eq!(p.strip_prefix(&dir).unwrap(), paths[0].strip_prefix(&library).unwrap());
        assert_eq!(v.strip_prefix(&dir).unwrap(), paths[1].strip_prefix(&library).unwrap());
        assert_eq!(std::fs::read(&p).unwrap(), std::fs::read(&paths[0]).unwrap());
        assert_eq!(std::fs::read(&v).unwrap(), std::fs::read(&paths[1]).unwrap());
    }
    let info = env.json(&["show", &live]);
    assert_eq!(info["local_path"].as_str().map(PathBuf::from).as_ref(), Some(&paths[0]));
    assert_eq!(info["live_path"].as_str().map(PathBuf::from).as_ref(), Some(&paths[1]));
    // A file of that name the user put there is not replaced.
    std::fs::write(&p, b"mine").unwrap();
    let r = env.json(&["export", &live, "--out", dir.to_str().unwrap()]);
    let second = PathBuf::from(r[0]["path"].as_str().unwrap());
    assert!(second != p && second.starts_with(&dir), "{second:?}");
    assert_eq!(std::fs::read(&p).unwrap(), b"mine");

    // --medium: iCloud's viewer preview, into the cache or to --out.
    let m = env.json(&["export", &photo, "--medium"]);
    let mp = PathBuf::from(m[0]["path"].as_str().unwrap());
    assert!(mp.starts_with(env.data().join("cache/medium")) && is_jpeg(&mp));
    let mdir = env.root.join("medium-out");
    let m = env.json(&["export", &photo, "--medium", "--out", mdir.to_str().unwrap()]);
    assert!(PathBuf::from(m[0]["path"].as_str().unwrap()).starts_with(&mdir));

    // --all fetches every original still missing (the exported one too).
    let all = env.json(&["export", "--all"]);
    assert_eq!(all.as_array().unwrap().len(), 3);
    assert_eq!(env.json(&["status"])["downloaded"], 4);
    assert_eq!(env.json(&["export", "--all"]).as_array().unwrap().len(), 0);

    // Several at once (on the download pool): the JSON keeps the order
    // asked for, a repeated id included.
    let ids = env.ids(&[]);
    let many = env.json(&["export", &ids[3], &ids[0], &ids[3]]);
    let got: Vec<&str> = many
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["id"].as_str().unwrap())
        .collect();
    assert_eq!(got, vec![ids[3].as_str(), ids[0].as_str(), ids[3].as_str()]);
    assert_eq!(many[0]["path"], many[2]["path"]);

    assert_eq!(env.run(&["export", "NO-SUCH-ID"]).code, 1);
    assert_eq!(env.run(&["export", "--thumb", "NO-SUCH-ID"]).code, 1);
    // Nothing escaped the sandbox.
    assert!(!env.root.join("home/Pictures").exists());
}

#[test]
fn out_naming_the_library_folder_is_a_plain_download() {
    let env = Env::synced("out-library", 3);
    let photo = env.ids(&["--kind", "photo", "--limit", "1"]).remove(0);
    // Not an export: the file is the library's copy, so the catalog records
    // it and a later download does not save a second one beside it.
    let library = env.data().join("library");
    let spelled = format!("{}/.", library.display());
    let r = env.json(&["export", &photo, "--out", &spelled]);
    let path = r[0]["path"].as_str().unwrap().to_owned();
    assert!(Path::new(&path).starts_with(&library), "{path}");
    assert_eq!(env.json(&["show", &photo])["local_path"], path.as_str());
    assert_eq!(env.json(&["export", &photo])[0]["path"], path.as_str());
    assert_eq!(env.json(&["status"])["downloaded"], 1);
}

#[test]
fn a_deleted_catalog_finds_the_originals_already_downloaded() {
    let env = Env::synced("catalog-deleted", 4);
    let library = env.data().join("library");
    let files = || {
        let mut all = Vec::new();
        for month in std::fs::read_dir(&library)
            .unwrap()
            .flat_map(|y| std::fs::read_dir(y.unwrap().path()).unwrap())
        {
            all.extend(
                std::fs::read_dir(month.unwrap().path())
                    .unwrap()
                    .map(|f| f.unwrap().path()),
            );
        }
        all.sort();
        all
    };
    assert_eq!(env.json(&["export", "--all"]).as_array().unwrap().len(), 4);
    let before = files();
    assert_eq!(before.len(), 5, "four originals and a Live Photo's video: {before:?}");
    let paths = |env: &Env| -> Vec<(Value, Value, Value)> {
        let rows = env.json(&["list"]);
        let row = |r: &Value| (r["id"].clone(), r["local_path"].clone(), r["live_path"].clone());
        rows.as_array().unwrap().iter().map(row).collect()
    };
    let recorded = paths(&env);

    // The README says deleting the catalog is safe: the next sync and
    // "download all" record the files that are there, and fetch none again.
    for name in ["catalog.db", "catalog.db-wal", "catalog.db-shm"] {
        let _ = std::fs::remove_file(env.data().join("data").join(name));
    }
    env.json(&["sync"]);
    assert_eq!(env.json(&["status"])["downloaded"], 0);
    assert_eq!(env.json(&["export", "--all"]).as_array().unwrap().len(), 4);
    assert_eq!(files(), before, "one copy of each");
    assert_eq!(paths(&env), recorded);
    assert_eq!(env.json(&["status"])["downloaded"], 4);

    // A file of an original's name that is not its size is left alone, and
    // the download goes beside it under a numbered name.
    let photo = env.ids(&["--kind", "photo", "--limit", "1"]).remove(0);
    let path = PathBuf::from(env.json(&["show", &photo])["local_path"].as_str().unwrap());
    for name in ["catalog.db", "catalog.db-wal", "catalog.db-shm"] {
        let _ = std::fs::remove_file(env.data().join("data").join(name));
    }
    std::fs::write(&path, b"mine").unwrap();
    env.json(&["sync"]);
    let again = env.json(&["export", &photo]);
    let numbered = PathBuf::from(again[0]["path"].as_str().unwrap());
    assert!(numbered.to_str().unwrap().contains(" (2)."), "{numbered:?}");
    assert!(is_jpeg(&numbered));
    assert_eq!(std::fs::read(&path).unwrap(), b"mine");
}

#[test]
fn a_png_with_no_preview_keeps_its_name_as_a_medium_download() {
    let env = Env::synced("medium-png", 4);
    let shot = env.ids(&["--kind", "photo", "--limit", "1"]).remove(0);
    // iCloud makes no preview for a small PNG: the original stands in, and
    // the copy to --out is named .png, not .jpg.
    env.server.make_screenshot(&shot, b"\x89PNG screenshot");
    env.json(&["sync"]);
    let dir = env.root.join("medium-out");
    let m = env.json(&["export", &shot, "--medium", "--out", dir.to_str().unwrap()]);
    let p = PathBuf::from(m[0]["path"].as_str().unwrap());
    assert_eq!(p, dir.join(format!("{shot}.png")), "{m}");
    assert_eq!(std::fs::read(&p).unwrap(), b"\x89PNG screenshot");
}

#[test]
fn open_downloads_then_hands_the_file_to_the_default_app() {
    let env = Env::synced("open", 4);
    let photo = env.ids(&["--kind", "photo", "--limit", "1"]).remove(0);
    // A stand-in for xdg-open that records what it was given.
    let opened = env.root.join("opened");
    env.stub("xdg-open", &format!("echo \"$1\" >> '{}'", opened.display()));
    let run = |args: &[&str]| {
        let mut all = vec!["--json"];
        all.extend_from_slice(args);
        env.run(&all)
    };

    // Not downloaded yet: fetched into the library first, then opened.
    let r = run(&["open", &photo]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    let v = r.json();
    let path = PathBuf::from(v["path"].as_str().unwrap());
    assert!(
        path.starts_with(env.data().join("library")) && is_jpeg(&path),
        "{path:?}"
    );
    assert_eq!(v["opened"], true);
    assert_eq!(std::fs::read_to_string(&opened).unwrap().trim(), path.to_str().unwrap());
    assert_eq!(env.json(&["show", &photo])["local_path"], v["path"]);

    // --medium opens the viewer's preview from the cache.
    let r = run(&["open", &photo, "--medium"]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert!(PathBuf::from(r.json()["path"].as_str().unwrap()).starts_with(env.data().join("cache/medium")));

    // An opener that fails is an error; an unknown id is not_found.
    let r = run(&["open", "NO-SUCH-ID"]);
    let err = error_doc(&r);
    assert_eq!((r.code, err["error"]["code"].as_str()), (1, Some("not_found")));
    env.stub("xdg-open", "exit 1");
    assert_eq!(run(&["open", &photo]).code, 1);
}

#[test]
fn copy_and_wallpaper_use_the_viewers_image() {
    let env = Env::synced("still", 10);
    let photo = env.ids(&["--kind", "photo", "--limit", "1"]).remove(0);
    let video = env.ids(&["--kind", "video", "--limit", "1"]).remove(0);
    let data = env.data();
    let run = |args: &[&str]| {
        let mut all = vec!["--json"];
        all.extend_from_slice(args);
        env.run(&all)
    };
    // Without Omarchy's command there is no wallpaper to set, and the hint says so.
    let r = run(&["wallpaper", &photo]);
    assert_eq!(r.code, 1);
    assert!(error_doc(&r)["error"]["hint"].as_str().unwrap().contains("Omarchy"));
    // Stand-ins for wl-copy and omarchy-theme-bg-set that record what they got.
    let (copied, set) = (env.root.join("copied"), env.root.join("set"));
    env.stub(
        "wl-copy",
        &format!("echo \"$2\" > '{0}'; /bin/cat >> '{0}'", copied.display()),
    );
    env.stub("omarchy-theme-bg-set", &format!("echo \"$1\" >> '{}'", set.display()));

    // Nothing local yet: iCloud's preview is fetched, and copied as a JPEG.
    let r = run(&["copy", &photo]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    let v = r.json();
    assert_eq!(v["type"], "image/jpeg");
    let preview = PathBuf::from(v["path"].as_str().unwrap());
    assert!(
        preview.starts_with(data.join("cache/medium")) && is_jpeg(&preview),
        "{preview:?}"
    );
    let mut expected = b"image/jpeg\n".to_vec();
    expected.extend(std::fs::read(&preview).unwrap());
    assert_eq!(std::fs::read(&copied).unwrap(), expected);

    // The wallpaper is a copy out of the cache, which pruning can't take away.
    let r = run(&["wallpaper", &photo]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    let kept = PathBuf::from(r.json()["path"].as_str().unwrap());
    assert!(kept.starts_with(data.join("data/wallpaper")), "{kept:?}");
    assert_eq!(std::fs::read(&kept).unwrap(), std::fs::read(&preview).unwrap());
    assert_eq!(std::fs::read_to_string(&set).unwrap().trim(), kept.to_str().unwrap());

    // A video is a usage error, before anything runs; an unknown id is not_found.
    for cmd in ["copy", "wallpaper"] {
        let r = run(&[cmd, &video]);
        let err = error_doc(&r);
        assert_eq!((r.code, err["error"]["code"].as_str()), (1, Some("usage")), "{cmd}");
        let r = run(&[cmd, "NO-SUCH-ID"]);
        assert_eq!(error_doc(&r)["error"]["code"], "not_found", "{cmd}");
    }
    assert_eq!(std::fs::read_to_string(&set).unwrap().lines().count(), 1);

    // A setter that fails is an error.
    env.stub("omarchy-theme-bg-set", "exit 1");
    assert_eq!(run(&["wallpaper", &photo]).code, 1);
}

#[test]
fn upload_then_sync_into_the_catalog() {
    let env = Env::synced("upload", 10);
    let a = env.root.join("NEW_A.JPG");
    let b = env.root.join("NEW_B.mov");
    std::fs::write(&a, b"\xFF\xD8 a pretend jpeg").unwrap();
    std::fs::write(&b, b"a pretend movie").unwrap();
    let txt = env.root.join("notes.txt");
    std::fs::write(&txt, b"not a photo").unwrap();

    let r = env.styled(&[
        "add",
        a.to_str().unwrap(),
        b.to_str().unwrap(),
        "--album",
        "ALBUM-EMPTY",
    ]);
    assert_eq!(r.code, 0, "{}\n{}", r.stdout, r.stderr);
    assert!(
        r.stderr.contains("[1/2] sending NEW_A.JPG") && r.stderr.contains("[2/2]"),
        "progress on stderr: {}",
        r.stderr
    );
    let ids: Vec<&str> = r.stdout.lines().take(2).collect();
    assert!(ids.iter().all(|id| id.contains("-UPLD-")), "{}", r.stdout);
    assert!(r.stdout.contains("Incremental sync: 2 updated"), "{}", r.stdout);

    // Synced in: the catalog has them, in the album too.
    assert_eq!(env.json(&["show", ids[0]])["filename"], "NEW_A.JPG");
    assert_eq!(env.json(&["show", ids[1]])["kind"], "video");
    assert_eq!(env.ids(&[]).len(), 12);
    let mut in_album = env.ids(&["--album", "ALBUM-EMPTY"]);
    in_album.sort();
    let mut want: Vec<String> = ids.iter().map(|s| s.to_string()).collect();
    want.sort();
    assert_eq!(in_album, want);

    // The same bytes again: a duplicate, same id, exit 0. An unsupported file
    // alongside is reported and fails the command.
    let r = env.run(&["--json", "add", a.to_str().unwrap(), txt.to_str().unwrap()]);
    assert_eq!(r.code, 1);
    let v = r.json();
    assert_eq!(
        (v["uploaded"].as_i64(), v["duplicates"].as_i64(), v["failed"].as_i64()),
        (Some(0), Some(1), Some(1))
    );
    let files = v["files"].as_array().unwrap();
    assert!(files.iter().any(|f| f["asset_id"] == ids[0] && f["duplicate"] == true));
    assert!(
        files
            .iter()
            .any(|f| f["error"].is_string() && f["file"].as_str().is_some_and(|p| p.ends_with("notes.txt")))
    );

    // --no-sync leaves the catalog alone.
    let c = env.root.join("NEW_C.png");
    std::fs::write(&c, b"\x89PNG pretend").unwrap();
    let v = env.json(&["add", c.to_str().unwrap(), "--no-sync"]);
    assert_eq!(v["sync"], Value::Null);
    assert_eq!(env.ids(&[]).len(), 12);
    assert_eq!(env.json(&["sync"])["assets"], 1);

    assert_eq!(env.run(&["add", a.to_str().unwrap(), "--album", "NOPE"]).code, 1);
}

#[test]
fn a_sync_that_fails_after_an_upload_keeps_the_uploads_report() {
    let env = Env::synced("upload-sync", 3);
    let f = env.root.join("NEW.JPG");
    std::fs::write(&f, b"\xFF\xD8 a pretend jpeg").unwrap();
    env.server.fail_syncs(true);
    let r = env.run(&["--json", "add", f.to_str().unwrap()]);
    assert_eq!(r.code, 1, "{}", r.stdout);
    let v = r.json();
    let id = v["files"][0]["asset_id"].as_str().expect("the uploaded file's id");
    assert!(env.server.asset_ids().iter().any(|a| a == id));
    assert_eq!((v["uploaded"].as_i64(), v["sync"].is_null()), (Some(1), true), "{v}");
    assert!(v["sync_error"].as_str().is_some_and(|e| e.contains("503")), "{v}");
    assert_eq!(v["not_in_catalog"], serde_json::json!([id]));
    let r = env.run(&["--ids-only", "add", f.to_str().unwrap(), "--no-sync"]);
    assert_eq!((r.code, r.stdout.trim()), (0, id), "a duplicate now: {}", r.stderr);
}

#[test]
fn delete_asks_refuses_or_moves_to_recently_deleted() {
    let env = Env::synced("delete", 10);
    let ids = env.ids(&[]);
    let (one, two, three) = (&ids[0], &ids[1], &ids[2]);

    // Nobody can be asked here (not a terminal, or a machine mode): without
    // --yes, nothing happens.
    let r = env.run(&["delete", one]);
    assert_eq!(r.code, 1);
    let err = error_doc(&r);
    assert_eq!(err["error"]["code"], "usage");
    assert!(err["error"]["hint"].as_str().unwrap().contains("--yes"), "{err}");
    let r = env.styled(&["delete", one]);
    assert_eq!(r.code, 1);
    assert!(
        r.stderr.starts_with("error:") && r.stderr.contains("--yes"),
        "{}",
        r.stderr
    );
    assert!(env.server.asset_ids().contains(one));

    let r = env.styled(&["delete", one, two, "--yes"]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert_eq!(r.stdout.lines().count(), 2);
    assert!(!env.server.asset_ids().contains(one) && !env.server.asset_ids().contains(two));
    assert_eq!(env.ids(&[]).len(), 8, "gone from the catalog at once");
    assert_eq!(env.json(&["show", one])["deleted"], true);
    // Again (a delete cut off after iCloud answered, run again): done already.
    let r = env.styled(&["delete", one, "--yes"]);
    assert_eq!(
        (r.code, r.stdout.trim()),
        (0, format!("{one}\talready deleted").as_str()),
        "{}",
        r.stderr
    );
    let v = env.json(&["delete", one, "--yes"]);
    assert_eq!(v, serde_json::json!([{ "id": one, "deleted": true, "already": true }]));

    // Edited on another device since the last sync: the stale change tag
    // conflicts, so it syncs and deletes with the fresh one.
    env.server.edit_elsewhere(three);
    let v = env.json(&["delete", three, "--yes"]);
    assert_eq!(v[0]["deleted"], true, "{v}");
    assert!(!env.server.asset_ids().contains(three));

    // Deleted elsewhere first: done already, and the catalog agrees.
    let four = &ids[3];
    env.server.delete_elsewhere(four);
    let v = env.json(&["delete", four, "--yes"]);
    assert_eq!(v, serde_json::json!([{ "id": four, "deleted": true, "already": true }]));
    assert_eq!(env.json(&["show", four])["deleted"], true);

    assert_eq!(env.run(&["delete", "NO-SUCH-ID", "--yes"]).code, 1);
    assert_eq!(env.json(&["sync"])["mode"], "incremental");
    assert_eq!(env.ids(&[]).len(), 6);
}

#[test]
fn an_unclear_answer_on_an_item_deleted_already_fails_it_and_only_it() {
    use support::fake_server::AssetLookups;
    // iCloud may answer a lookup of asset records otherwise than the fake
    // does: the item fails as "already deleted", the others are deleted.
    for how in [AssetLookups::BadRequest, AssetLookups::RecordError, AssetLookups::Bare] {
        let env = Env::synced("unclear", 4);
        let ids = env.ids(&[]);
        let (one, two) = (&ids[0], &ids[1]);
        assert_eq!(env.run(&["delete", one, "--yes"]).code, 0);
        env.server.asset_lookups(how);
        let r = env.run(&["delete", one, two, "--yes"]);
        assert_eq!(r.code, 1, "{how:?}: {}\n{}", r.stdout, r.stderr);
        let v = r.json();
        assert_eq!(v[0]["deleted"], false, "{how:?}: {v}");
        let err = v[0]["error"].as_str().unwrap();
        assert!(err.contains("is already deleted"), "{how:?}: {err}");
        assert_eq!(
            v[1],
            serde_json::json!({ "id": two, "deleted": true, "already": false })
        );
        assert!(!env.server.asset_ids().contains(two), "{how:?}");
        assert_eq!(env.json(&["show", one])["deleted"], true, "{how:?}");
        // Restore never asks: it still brings both back.
        assert_eq!(env.run(&["undelete", one, two]).code, 0, "{how:?}");
        assert_eq!(env.server.asset_ids().len(), 4, "{how:?}");
    }
}

#[test]
fn restore_undoes_delete() {
    let env = Env::synced("restore", 6);
    let ids = env.ids(&[]);
    let (one, two) = (&ids[0], &ids[1]);
    assert_eq!(env.run(&["delete", one, two, "--yes"]).code, 0);

    let r = env.styled(&["undelete", one]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert_eq!(r.stdout.trim(), format!("{one}\trestored"));
    assert!(env.server.asset_ids().contains(one));
    assert_eq!(env.json(&["show", one])["deleted"], false);
    assert_eq!(env.ids(&[]).len(), 5, "back in the catalog at once");

    // Edited on another device since the delete: syncs and restores with the fresh tag.
    env.server.edit_elsewhere(two);
    let v = env.json(&["undelete", two]);
    assert_eq!(v[0]["restored"], true, "{v}");
    assert!(env.server.asset_ids().contains(two));

    // Again (a restore cut off part-way, run again): done already, the rest restored.
    assert_eq!(env.run(&["delete", two, "--yes"]).code, 0);
    let r = env.styled(&["undelete", one, two]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert_eq!(r.stdout.trim(), format!("{one}\talready restored\n{two}\trestored"));
    let v = env.json(&["undelete", one]);
    assert_eq!(v, serde_json::json!([{ "id": one, "restored": true, "already": true }]));
    // One that was never deleted is a mistake.
    let r = env.run(&["undelete", one, &ids[2]]);
    let err = error_doc(&r);
    assert!(
        err["error"]["message"].as_str().unwrap().contains("is not deleted"),
        "{err}"
    );
    assert_eq!(env.run(&["undelete", "NO-SUCH-ID"]).code, 1);
    assert_eq!(env.json(&["sync"])["mode"], "incremental");
    assert_eq!(env.ids(&[]).len(), 6);
}

#[test]
fn an_id_named_twice_is_deleted_and_restored_once() {
    let env = Env::synced("delete-twice", 3);
    let id = env.ids(&[]).remove(0);
    let v = env.json(&["delete", &id, &id, "--yes"]);
    assert_eq!(v, serde_json::json!([{ "id": id, "deleted": true, "already": false }]));
    assert!(!env.server.asset_ids().contains(&id));
    let v = env.json(&["undelete", &id, &id]);
    assert_eq!(v, serde_json::json!([{ "id": id, "restored": true, "already": false }]));
    assert!(env.server.asset_ids().contains(&id));
}

#[test]
fn delete_sends_many_in_one_call_and_reports_each() {
    let env = Env::synced("delete-batch", 6);
    let ids = env.ids(&[]);
    // One fine, one edited elsewhere (a conflict, retried after a sync),
    // one deleted elsewhere (done already).
    env.server.edit_elsewhere(&ids[1]);
    env.server.delete_elsewhere(&ids[2]);
    let r = env.run(&["--json", "delete", &ids[0], &ids[1], &ids[2], &ids[3], "--yes"]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    let v = r.json();
    let got: Vec<(&str, bool, bool)> = v
        .as_array()
        .unwrap()
        .iter()
        .map(|x| {
            let flag = |k: &str| x[k].as_bool().unwrap();
            (x["id"].as_str().unwrap(), flag("deleted"), flag("already"))
        })
        .collect();
    assert_eq!(
        got,
        vec![
            (ids[0].as_str(), true, false),
            (ids[1].as_str(), true, false),
            (ids[2].as_str(), true, true),
            (ids[3].as_str(), true, false)
        ]
    );
    for id in [&ids[0], &ids[1], &ids[2], &ids[3]] {
        assert!(!env.server.asset_ids().contains(id));
        assert_eq!(env.json(&["show", id])["deleted"], true);
    }
    assert_eq!(env.ids(&[]).len(), 2);
}

#[test]
fn a_failed_resync_still_reports_what_was_deleted_or_restored() {
    let env = Env::synced("delete-resync", 6);
    let ids = env.ids(&[]);
    // The conflict needs a sync, and the sync fails: the item that went
    // through is still recorded and reported, the conflicting one fails.
    env.server.edit_elsewhere(&ids[1]);
    env.server.fail_syncs(true);
    let r = env.run(&["--json", "delete", &ids[0], &ids[1], "--yes"]);
    assert_eq!(r.code, 1, "{}", r.stdout);
    let v = r.json();
    assert_eq!(
        (v[0]["deleted"].as_bool(), v[1]["deleted"].as_bool()),
        (Some(true), Some(false)),
        "{v}"
    );
    assert!(v[1]["error"].as_str().unwrap().contains("re-sync failed"), "{v}");
    assert_eq!(env.json(&["show", &ids[0]])["deleted"], true);
    assert!(!env.server.asset_ids().contains(&ids[0]) && env.server.asset_ids().contains(&ids[1]));
    let r = env.run(&["--ids-only", "delete", &ids[2], "--yes"]);
    assert_eq!((r.code, r.stdout.trim()), (0, ids[2].as_str()));

    // restore: the conflicting item fails, the next one is still restored.
    env.server.edit_elsewhere(&ids[0]);
    let r = env.run(&["--json", "undelete", &ids[0], &ids[2]]);
    assert_eq!(r.code, 1, "{}", r.stdout);
    let v = r.json();
    assert_eq!(
        (v[0]["restored"].as_bool(), v[1]["restored"].as_bool()),
        (Some(false), Some(true)),
        "{v}"
    );
    assert!(v[0]["error"].as_str().unwrap().contains("re-sync failed"), "{v}");
    assert!(env.server.asset_ids().contains(&ids[2]));

    env.server.fail_syncs(false);
    assert_eq!(env.json(&["undelete", &ids[0]])[0]["restored"], true);
}

#[test]
fn a_sign_in_that_lapses_part_way_keeps_the_report_and_exits_1() {
    let env = Env::synced("restore-lapse", 4);
    let ids = env.ids(&[]);
    env.json(&["delete", &ids[0], &ids[1], &ids[2], "--yes"]);
    // The first restore goes through, then the account is signed out.
    env.server.sign_out_after_modifies(1);
    let r = env.run(&["--json", "undelete", &ids[0], &ids[1], &ids[2]]);
    assert_eq!(r.code, 1, "{}", r.stdout);
    let v = r.json();
    let got: Vec<Option<bool>> = (0..3).map(|i| v[i]["restored"].as_bool()).collect();
    assert_eq!(got, [Some(true), Some(false), Some(false)], "{v}");
    assert!(v[1]["error"].as_str().unwrap().contains("sign in"), "{v}");
    assert_eq!(env.json(&["show", &ids[0]])["deleted"], false);
    assert_eq!(env.json(&["show", &ids[1]])["deleted"], true);
    // Text mode: the line for what was done, then the sign-in error and its hint.
    env.sign_in();
    env.server.sign_out_after_modifies(1);
    let r = env.styled(&["undelete", &ids[1], &ids[2]]);
    assert_eq!(r.code, 1, "{}", r.stderr);
    assert_eq!(r.stdout.trim(), format!("{}\trestored", ids[1]));
    assert!(
        r.stderr.starts_with("error:") && r.stderr.contains("\nhint: run `icloud auth sign-in`"),
        "{}",
        r.stderr
    );
    // Nothing done at all is the sign-in error alone.
    let r = env.run(&["--json", "undelete", &ids[2]]);
    assert_eq!(error_doc(&r)["error"]["code"], "sign_in_required");
}

#[test]
fn an_upload_cut_short_by_a_lapsed_sign_in_lists_the_files_not_sent() {
    let env = Env::synced("upload-lapse", 3);
    let files: Vec<PathBuf> = (0..3).map(|i| env.root.join(format!("NEW_{i}.JPG"))).collect();
    for (i, f) in files.iter().enumerate() {
        std::fs::write(f, format!("\u{0}jpeg {i}")).unwrap();
    }
    env.server.sign_out_after_uploads(1);
    let mut args = vec!["--json", "add"];
    args.extend(files.iter().map(|f| f.to_str().unwrap()));
    let r = env.run(&args);
    assert_eq!(r.code, 1, "{}", r.stdout);
    let v = r.json();
    assert_eq!(
        (v["uploaded"].as_i64(), v["failed"].as_i64()),
        (Some(1), Some(2)),
        "{v}"
    );
    let listed = v["files"].as_array().unwrap();
    assert_eq!(listed.len(), 3, "every file is listed: {v}");
    assert!(listed[0]["asset_id"].is_string(), "{v}");
    for (entry, file) in listed.iter().zip(&files).skip(1) {
        assert_eq!(entry["file"].as_str().map(Path::new), Some(file.as_path()), "{v}");
        assert!(entry["error"].is_string(), "{v}");
    }
}

#[test]
fn prune_cache_drops_renditions_of_deleted_items() {
    let env = Env::synced("prune", 5);
    let ids = env.ids(&[]);
    let thumb = PathBuf::from(env.json(&["export", "--thumb", &ids[0]])["path"].as_str().unwrap());
    let medium = PathBuf::from(env.json(&["export", &ids[0], "--medium"])[0]["path"].as_str().unwrap());
    env.json(&["export", "--thumb", &ids[1]]);
    assert_eq!(env.json(&["prune"])["removed"], 0);
    env.json(&["delete", &ids[0], "--yes"]);
    assert_eq!(env.json(&["prune"])["removed"], 2);
    assert!(!thumb.exists() && !medium.exists());
    assert_eq!(env.styled(&["prune"]).stdout.trim(), "Removed 0 cached file(s)");
}

#[test]
fn signed_out_is_sign_in_required_until_sign_in() {
    let env = Env::synced("signin", 4);
    let id = env.ids(&[]).remove(0);
    env.server.sign_out();

    let s = env.run(&["--json", "status"]);
    assert_eq!(s.code, 1);
    assert_eq!(s.json()["signed_in"], false);
    for args in [
        vec!["sync"],
        vec!["sync", "--full"],
        vec!["delete", id.as_str(), "--yes"],
    ] {
        let r = env.styled(&args);
        assert_eq!(r.code, 1, "{args:?}: {}", r.stderr);
        assert!(r.stdout.is_empty(), "{args:?}: {}", r.stdout);
        assert!(
            r.stderr.starts_with("error:") && r.stderr.contains("\nhint: run `icloud auth sign-in`"),
            "{}",
            r.stderr
        );
    }
    let r = env.run(&["--json", "sync"]);
    assert_eq!(r.code, 1, "{}", r.stderr);
    let err = error_doc(&r);
    assert_eq!(err["error"]["code"], "sign_in_required");
    assert!(
        err["error"]["hint"].as_str().unwrap().contains("icloud auth sign-in"),
        "{err}"
    );
    assert!(
        !err["error"]["message"].as_str().unwrap().contains("icloud-session"),
        "{err}"
    );
    let f = env.root.join("X.JPG");
    std::fs::write(&f, b"\xFF\xD8 x").unwrap();
    assert_eq!(env.run(&["add", f.to_str().unwrap()]).code, 1);
    // Local-only commands still work, and so do content downloads (signed
    // URLs on Apple's content hosts carry no session).
    assert_eq!(env.run(&["list"]).code, 0);
    assert_eq!(env.run(&["export", "--thumb", &id]).code, 0);
    assert_eq!(env.run(&["prune"]).code, 0);

    env.sign_in();
    assert_eq!(env.json(&["status"])["signed_in"], true);
    assert_eq!(env.run(&["sync"]).code, 0);
}

/// A machine-mode failure: it exits 1, stdout (which holds only results) is
/// empty, and the last line of stderr is the contract's error object
/// `{"ok":false,"error":{"code","message","hint"?}}` with `ok` first, on one
/// line so a caller can tell it from progress lines before it.
fn error_doc(r: &Run) -> Value {
    assert_eq!(r.code, 1, "a failure exits 1: {}", r.stderr);
    assert!(r.stdout.is_empty(), "stdout: {}", r.stdout);
    let last = r.stderr.lines().last().unwrap_or_default();
    assert!(
        last.starts_with("{\"ok\":false,"),
        "ok first, on the last line: {}",
        r.stderr
    );
    let v: Value = serde_json::from_str(last).unwrap_or_else(|e| panic!("not JSON ({e}): {last}"));
    // Map order depends on serde_json's preserve_order (feature unification).
    let mut top: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
    top.sort();
    assert_eq!(top, ["error", "ok"], "{v}");
    assert_eq!(v["ok"], false);
    let error = v["error"].as_object().unwrap();
    assert!(error["code"].is_string() && error["message"].is_string(), "{v}");
    assert!(
        error.keys().all(|k| ["code", "message", "hint"].contains(&k.as_str())),
        "{v}"
    );
    v
}

#[test]
fn no_network_is_offline() {
    let env = Env::new("offline", 1);
    let data = env.data();
    // Nothing listens on port 1: the connect is refused, which is offline.
    let dead = "http://127.0.0.1:1";
    for args in [vec!["sync"], vec!["sync", "--full"]] {
        let mut all = vec!["--json", "--data-dir", data.to_str().unwrap()];
        all.extend_from_slice(&args);
        let r = env.bare_at(dead, &all, &[]);
        assert_eq!(r.code, 1, "{args:?}: {}", r.stderr);
        let err = error_doc(&r);
        assert_eq!(err["error"]["code"], "offline", "{err}");
        assert!(err["error"]["hint"].is_string(), "{err}");
    }
    // Piped with no flag, and --quiet: the same error object.
    for flag in [None, Some("--quiet"), Some("--count")] {
        let mut all = vec!["--data-dir", data.to_str().unwrap(), "sync"];
        all.extend(flag);
        let r = env.bare_at(dead, &all, &[]);
        assert_eq!(r.code, 1, "{flag:?}");
        assert_eq!(error_doc(&r)["error"]["code"], "offline", "{flag:?}");
    }
    // Text mode: the same exit code, 1, with `error:` and `hint:` on stderr.
    let r = env.bare_at(dead, &["--styled", "--data-dir", data.to_str().unwrap(), "sync"], &[]);
    assert_eq!(r.code, 1, "{}", r.stderr);
    assert!(r.stdout.is_empty(), "{}", r.stdout);
    assert!(
        r.stderr.starts_with("error:") && r.stderr.contains("offline") && r.stderr.contains("\nhint: "),
        "{}",
        r.stderr
    );
    // Local commands need no network.
    assert_eq!(
        env.bare_at(dead, &["--data-dir", data.to_str().unwrap(), "list"], &[])
            .code,
        0
    );
}

#[test]
fn config_reads_and_writes_the_preferences() {
    let env = Env::new("config", 3);
    let c = env.json(&["config"]);
    assert_eq!(c["download"], "on-demand");
    assert_eq!(c["saved"], false);
    let lib = env.root.join("my-library");
    let c = env.json(&["config", "--library-dir", lib.to_str().unwrap(), "--download", "all"]);
    assert_eq!(
        (c["download"].as_str(), c["saved"].as_bool()),
        (Some("all"), Some(true))
    );
    assert!(env.data().join("config/settings.json").exists());
    let s = env.json(&["status"]);
    assert_eq!(s["library_dir"].as_str().map(PathBuf::from), Some(lib.clone()));
    assert_eq!(s["download_mode"], "all");
    env.json(&["sync"]);
    let id = env.ids(&["--limit", "1"]).remove(0);
    let d = env.json(&["export", &id]);
    assert!(d[0]["path"].as_str().is_some_and(|p| Path::new(p).starts_with(&lib)));
}

#[test]
fn without_data_dir_it_uses_the_xdg_directories() {
    let env = Env::new("xdg", 3);
    let home = env.root.join("home");
    let r = env.bare(&["--json", "sync"]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert!(home.join("xdg-data/icloud-photos/catalog.db").exists());
    let s = env.bare(&["--json", "status"]).json();
    assert_eq!(s["assets"], 3);
    assert_eq!(
        s["library_dir"].as_str().map(PathBuf::from),
        Some(home.join("Pictures"))
    );
    assert_eq!(
        s["cache_dir"].as_str().map(PathBuf::from),
        Some(home.join("xdg-cache/icloud-photos"))
    );
    let id = env.bare(&["--json", "list", "--limit", "1"]).json()[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let t = env.bare(&["--json", "export", "--thumb", &id]).json();
    assert!(
        t["path"]
            .as_str()
            .is_some_and(|p| Path::new(p).starts_with(home.join("xdg-cache/icloud-photos/thumbs")))
    );
    assert!(!env.data().exists());
}

#[test]
fn the_library_sits_in_the_xdg_pictures_directory() {
    let env = Env::new("xdg-pictures", 0);
    let home = env.root.join("home");
    std::fs::create_dir_all(home.join("xdg-config")).unwrap();
    std::fs::write(
        home.join("xdg-config/user-dirs.dirs"),
        "XDG_PICTURES_DIR=\"$HOME/Photos\"\n",
    )
    .unwrap();
    let s = env.bare(&["--json", "status"]).json();
    assert_eq!(s["library_dir"].as_str().map(PathBuf::from), Some(home.join("Photos")));
}

#[test]
fn a_library_in_the_old_default_folder_moves_into_pictures() {
    let env = Env::new("move-library", 0);
    let home = env.root.join("home");
    let old = home.join("Pictures/icloud-photos/2025/09/IMG_0001.HEIC");
    std::fs::create_dir_all(old.parent().unwrap()).unwrap();
    std::fs::write(&old, b"heic").unwrap();
    let r = env.bare(&["--json", "status"]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert!(r.stderr.contains("moved the photo library"), "{}", r.stderr);
    assert_eq!(
        r.json()["library_dir"].as_str().map(PathBuf::from),
        Some(home.join("Pictures"))
    );
    assert!(home.join("Pictures/2025/09/IMG_0001.HEIC").exists());
    assert!(!home.join("Pictures/icloud-photos").exists());
    // Once only.
    assert!(!env.bare(&["status"]).stderr.contains("moved"));
}

/// The output modes: the envelope when piped (no flag), `--quiet` the data,
/// `--ids-only` the ids, `--count` the number; flags combine by precedence.
#[test]
fn output_modes() {
    let env = Env::synced("modes", 6);
    let r = env.run(&["list"]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert!(r.stderr.is_empty(), "{}", r.stderr);
    assert!(
        r.stdout.trim_start().starts_with("{\n  \"ok\": true,"),
        "ok first: {}",
        r.stdout
    );
    let whole = r.doc();
    assert_eq!(whole["ok"], true);
    assert_eq!(whole["summary"], "6 items");
    let data = whole["data"].clone();
    assert_eq!(data.as_array().unwrap().len(), 6);
    let ids: Vec<String> = data
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].as_str().unwrap().to_owned())
        .collect();

    assert_eq!(env.run(&["list", "--quiet"]).doc(), data);
    assert_eq!(env.run(&["list", "--ids-only"]).stdout.lines().collect::<Vec<_>>(), ids);
    assert_eq!(env.run(&["list", "--count"]).stdout.trim(), "6");
    assert_eq!(env.run(&["list", "--kind", "video", "--count"]).stdout.trim(), "0");
    let albums = env.run(&["album", "list", "--ids-only"]);
    assert_eq!(
        albums.stdout.lines().collect::<Vec<_>>(),
        ["ALBUM-TRIPS", "ALBUM-FAMILY", "ALBUM-EMPTY"]
    );
    assert_eq!(env.run(&["--count", "album", "list"]).stdout.trim(), "3");
    assert_eq!(env.run(&["show", &ids[0], "--ids-only"]).stdout.trim(), ids[0]);

    // Combinations are not usage errors: ids-only > count > quiet > json > styled.
    for (args, want) in [
        (&["--json", "list", "--quiet"][..], "quiet"),
        (&["list", "--ids-only", "--count"], "ids"),
        (&["--styled", "--json", "list"], "json"),
        (&["list", "--quiet", "--quiet"], "quiet"),
        (&["--count", "list", "--json", "--styled"], "count"),
    ] {
        let r = env.run(args);
        assert_eq!(r.code, 0, "{args:?}: {}", r.stdout);
        match want {
            "quiet" => assert_eq!(r.doc(), data, "{args:?}"),
            "json" => assert_eq!(r.doc()["ok"], true, "{args:?}"),
            "ids" => assert_eq!(r.stdout.lines().count(), 6, "{args:?}"),
            _ => assert_eq!(r.stdout.trim(), "6", "{args:?}"),
        }
    }

    // Batch commands: --ids-only lists the items that succeeded, and a
    // partial failure still prints the data, exiting 1.
    let r = env.run(&["export", &ids[0], &ids[1], "--ids-only"]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert_eq!(r.stdout.lines().collect::<Vec<_>>(), [&ids[0], &ids[1]]);
    assert!(r.stderr.is_empty(), "no per-item lines in machine modes: {}", r.stderr);
    let r = env.run(&["export", &ids[2], "--count"]);
    assert_eq!(r.stdout.trim(), "1");
    let r = env.run(&["export", &ids[2]]);
    assert_eq!(r.doc()["summary"], "Downloaded 1 item");

    // Changed elsewhere, and the sync that would bring the change fails.
    env.server.edit_elsewhere(&ids[4]);
    env.server.fail_syncs(true);
    let r = env.run(&["delete", &ids[3], &ids[4], "--yes"]);
    env.server.fail_syncs(false);
    assert_eq!(r.code, 1, "{}", r.stderr);
    assert!(r.stderr.is_empty(), "{}", r.stderr);
    let v = r.doc();
    assert_eq!(v["ok"], true);
    assert_eq!(v["summary"], "Moved 1 item to Recently Deleted; 1 failed");
    assert_eq!(v["data"][1]["deleted"], false);
    assert!(v["data"][1]["error"].is_string());
    let r = env.run(&["delete", &ids[5], "--yes", "--ids-only"]);
    assert_eq!((r.code, r.stdout.trim()), (0, ids[5].as_str()));

    // prune-cache counts the files removed.
    assert_eq!(env.run(&["prune", "--count"]).stdout.trim(), "0");
    // Without ids, --ids-only falls back to the data with a note.
    let r = env.run(&["status", "--ids-only"]);
    assert_eq!(r.doc()["assets"], 4, "the one that failed is still there");
    assert!(r.stderr.starts_with("note: "), "{}", r.stderr);
}

/// A machine-mode failure is one JSON document on stdout and nothing on
/// stderr; a text-mode one is `error:` (and `hint:`) on stderr only.
#[test]
fn errors_go_where_the_mode_says() {
    let env = Env::synced("errors", 2);
    for args in [
        &["show", "NOPE"][..],
        &["show", "NOPE", "--json"],
        &["show", "NOPE", "--quiet"],
        &["show", "NOPE", "--ids-only"],
        &["show", "NOPE", "--count"],
        &["list", "--album", "NOPE"],
    ] {
        let r = env.run(args);
        assert_eq!(r.code, 1, "{args:?}");
        let err = error_doc(&r);
        assert_eq!(err["error"]["code"], "not_found", "{args:?}");
        assert!(err["error"]["hint"].is_string(), "{args:?}");
    }
    let r = env.styled(&["show", "NOPE"]);
    assert_eq!(r.code, 1);
    assert!(r.stdout.is_empty(), "{}", r.stdout);
    assert!(
        r.stderr
            .starts_with("error: no item NOPE in the catalog\nhint: run `icloud photos sync`"),
        "{}",
        r.stderr
    );
}

/// A stand-in for Recall's service at the socket the command looks for
/// (`<root>/run/recall-for-omarchy.sock`): it answers each `records.search`
/// with what `answer` makes of the request, and keeps the requests.
struct FakeRecall {
    asked: Arc<Mutex<Vec<Value>>>,
    socket: PathBuf,
}

impl FakeRecall {
    fn start(env: &Env, answer: impl Fn(&Value) -> Value + Send + 'static) -> FakeRecall {
        use std::io::{BufRead, BufReader, Write};
        let run = env.root.join("run");
        std::fs::create_dir_all(&run).unwrap();
        let socket = run.join("recall-for-omarchy.sock");
        let _ = std::fs::remove_file(&socket);
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let asked = Arc::new(Mutex::new(Vec::new()));
        let heard = asked.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let mut line = String::new();
                if BufReader::new(stream.try_clone().unwrap())
                    .read_line(&mut line)
                    .is_err()
                {
                    continue;
                }
                let Ok(request) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                let reply = answer(&request);
                heard.lock().unwrap().push(request);
                let _ = writeln!(stream, "{reply}");
            }
        });
        FakeRecall { asked, socket }
    }

    fn asked(&self) -> Vec<Value> {
        self.asked.lock().unwrap().clone()
    }

    fn stop(self) {
        std::fs::remove_file(&self.socket).unwrap();
    }
}

/// A ranking as Recall gives one: each record scored by `score` of its id, the best first.
fn ranked(request: &Value, score: impl Fn(&str) -> f64) -> Value {
    let mut hits: Vec<(String, f64)> = request["records"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].as_str().unwrap().to_owned())
        .map(|id| (score(&id), id))
        .map(|(score, id)| (id, score))
        .collect();
    hits.sort_by(|a, b| b.1.total_cmp(&a.1));
    json!({"api": 1, "meaning": true, "source": "fake", "hits": hits
        .into_iter().map(|(id, score)| json!({"id": id, "score": score})).collect::<Vec<_>>()})
}

/// `previews` fetches the previews the cache lacks, when asked and only
/// then, and says how many items have one; `search --like` asks Recall
/// which of the cached previews look like the words, each as the record the
/// window hands it, and gives the best first with how many were covered.
#[test]
fn search_like_asks_recall_about_the_cached_previews_and_previews_fetches_the_rest() {
    let env = Env::synced("like", 40);
    let all = env.ids(&[]);
    assert_eq!(all.len(), 40);
    let code = |args: &[&str]| {
        let r = env.run(args);
        let e = error_doc(&r);
        (e["error"]["code"].as_str().unwrap().to_owned(), e["error"].to_string())
    };

    // Recall not installed, then installed and not running: each says what to do, and nothing starts it.
    let (kind, said) = code(&["--json", "search", "--like", "red bicycle"]);
    assert_eq!(kind, "recall_unavailable");
    assert!(said.contains("not installed"), "{said}");
    let started = env.root.join("recall-was-run");
    env.stub("recall", &format!(": > '{}'", started.display()));
    env.stub("systemctl", &format!(": > '{}'", started.display()));
    let (kind, said) = code(&["--json", "search", "--like", "red bicycle"]);
    assert_eq!(kind, "recall_unavailable");
    assert!(
        said.contains("not running") && said.contains("systemctl --user start"),
        "{said}"
    );
    assert!(!started.exists(), "Recall was started, or asked, by the command");
    for bad in [&["search", "--like", ""][..], &["search", "--like", "  "]] {
        assert_eq!(code(bad).0, "usage", "{bad:?}");
    }

    // Three previews are in the cache (the bar's card and the window fetch them as they show them).
    for id in &all[..3] {
        env.json(&["export", "--thumb", id]);
    }
    // The fake likes the oldest best: the reverse of the catalog's order.
    let order = all.clone();
    let liking = move |id: &str| order.iter().position(|known| known == id).unwrap() as f64 / 100.0;
    let recall = FakeRecall::start(&env, {
        let liking = liking.clone();
        move |request| ranked(request, &liking)
    });
    let r = env.run(&["--json", "search", "--like", "red   bicycle"]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    let doc = r.doc();
    assert_eq!(
        doc["summary"],
        "3 items most like \"red bicycle\"; searched 3 of 40 items; run `icloud photos previews` to cover the rest"
    );
    let rows = doc["data"].as_array().unwrap();
    let ids: Vec<&str> = rows.iter().map(|r| r["id"].as_str().unwrap()).collect();
    assert_eq!(ids, [&all[2], &all[1], &all[0]]);
    assert_eq!(rows[0]["score"], 0.02);
    assert!(rows[0]["thumb_path"].is_string() && rows[0]["filename"].is_string());
    // What Recall was handed: one request, the words, and each preview as the window writes its record.
    let asked = recall.asked();
    assert_eq!(asked.len(), 1);
    assert_eq!(
        (
            &asked[0]["api"],
            &asked[0]["op"],
            &asked[0]["collection"],
            &asked[0]["query"]
        ),
        (
            &json!(1),
            &json!("records.search"),
            &json!("icloud-photos"),
            &json!("red bicycle")
        )
    );
    let records = asked[0]["records"].as_array().unwrap();
    assert_eq!(records.len(), 3);
    for record in records {
        let row = rows.iter().find(|r| r["id"] == record["id"]).unwrap();
        assert_eq!(
            record,
            &json!({"id": row["id"], "title": row["filename"], "text": "", "kind": "image", "path": row["thumb_path"]})
        );
    }
    // The other refinements narrow what Recall is asked about; --limit keeps the best.
    let r = env.run(&[
        "--quiet",
        "--ids-only",
        "search",
        "--like",
        "red bicycle",
        "--limit",
        "1",
    ]);
    assert_eq!(r.stdout.trim(), all[2]);
    let before = recall.asked().len();
    let kind_of = |id: &str| env.json(&["show", id])["kind"].as_str().unwrap().to_owned();
    let kind = kind_of(&all[1]);
    let r = env.run(&["--json", "search", "--like", "red bicycle", "--kind", &kind]);
    let doc = r.doc();
    let of_kind: Vec<&String> = all[..3].iter().filter(|id| kind_of(id) == kind).collect();
    let expected: Vec<&String> = of_kind.iter().rev().copied().collect();
    let got: Vec<&str> = doc["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].as_str().unwrap())
        .collect();
    assert_eq!(got, expected);
    let sent: Vec<Value> = recall.asked()[before..]
        .iter()
        .flat_map(|a| a["records"].as_array().unwrap().clone())
        .collect();
    assert_eq!(sent.len(), of_kind.len());
    // In text, a line an item with its score, the best first.
    let text = env.styled(&["search", "--like", "red bicycle", "--limit", "2"]);
    let lines: Vec<&str> = text.stdout.lines().collect();
    assert!(
        lines[0].starts_with(all[2].as_str()) && lines[0].ends_with("\t0.020"),
        "{}",
        text.stdout
    );
    recall.stop();

    // `previews` fetches what the cache lacks, the newest first, as many as asked for.
    let some = env.json(&["previews", "--limit", "5"]);
    assert_eq!(
        some,
        json!({"fetched": 5, "failed": 0, "missing": 37, "remaining": 32, "covered": 8, "total": 40})
    );
    let cached = |id: &str| !env.json(&["show", id])["thumb_path"].is_null();
    assert!(all[..8].iter().all(|id| cached(id)) && !cached(&all[8]));
    let r = env.styled(&["previews"]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert!(
        r.stderr.contains("25 of 32 previews") && r.stderr.contains("32 of 32 previews"),
        "{}",
        r.stderr
    );
    assert_eq!(r.stdout.trim(), "Fetched 32 previews; 40 of 40 items have one");
    let r = env.run(&["--json", "previews"]);
    assert_eq!(r.doc()["summary"], "Each of the 40 items has its preview");
    assert_eq!(r.json()["fetched"], 0);

    // Everything covered: two requests of 32 at most, their rankings merged, the best 20 unless told.
    let recall = FakeRecall::start(&env, {
        let liking = liking.clone();
        move |request| ranked(request, &liking)
    });
    let r = env.run(&["--json", "search", "--like", "red bicycle"]);
    let doc = r.doc();
    assert_eq!(
        doc["summary"],
        "20 items most like \"red bicycle\"; searched 40 of 40 items"
    );
    let got: Vec<&str> = doc["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].as_str().unwrap())
        .collect();
    let expected: Vec<&String> = all.iter().rev().take(20).collect();
    assert_eq!(got, expected);
    let sizes: Vec<usize> = recall
        .asked()
        .iter()
        .map(|a| a["records"].as_array().unwrap().len())
        .collect();
    assert_eq!(sizes, [32, 8]);
    recall.stop();

    // A Recall that says it cannot, one that names what it was not asked about, one of another version:
    // an error that says so, and no items.
    let stranger = json!({"api": 1, "meaning": true, "hits": [{"id": "not-asked", "score": 0.9}]});
    for (reply, why) in [
        (
            json!({"api": 1, "error": "Shared inference queue is busy"}),
            "it said: Shared inference queue is busy",
        ),
        (stranger, "not a ranking of what was asked"),
        (json!({"api": 2, "meaning": true, "hits": []}), "another version"),
    ] {
        let recall = FakeRecall::start(&env, move |_| reply.clone());
        let (kind, said) = code(&["--json", "search", "--like", "red bicycle"]);
        assert_eq!(kind, "recall_unavailable");
        assert!(said.contains(why), "{said}");
        recall.stop();
    }
    assert!(!started.exists(), "Recall was started, or asked, by the command");
}

/// `previews` stops at once when the sign-in has lapsed: the first preview
/// that needs iCloud asked ends it with the sign-in's own error.
#[test]
fn previews_stops_when_signed_out() {
    let env = Env::synced("previews-out", 6);
    // The addresses a sync brought have run out, so each preview needs iCloud asked again.
    env.server.expire_downloads();
    env.server.sign_out();
    let r = env.run(&["--json", "previews"]);
    assert_eq!(error_doc(&r)["error"]["code"], "sign_in_required");
    assert!(
        env.json(&["list"])
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["thumb_path"].is_null())
    );
}

/// `list`, `search` and `album list` page: --limit, --page-token from meta.next_page_token, and --all.
#[test]
fn lists_page() {
    let env = Env::synced("paging", 7);
    let all = env.ids(&[]);
    assert_eq!(all.len(), 7);
    let first = env.run(&["--json", "list", "--limit", "3"]);
    let doc: Value = serde_json::from_str(&first.stdout).unwrap();
    assert_eq!(doc["meta"]["next_page_token"], "o3");
    assert_eq!(env.ids(&["--limit", "3", "--page-token", "o3"]), all[3..6]);
    assert_eq!(env.ids(&["--limit", "3", "--page-token", "o6"]), all[6..]);
    assert_eq!(env.ids(&["--limit", "3", "--all"]), all);
    let found = env.json(&["search", "--limit", "2", "--page-token", "o2"]);
    assert_eq!(found.as_array().unwrap().len(), 2);
    assert_eq!(env.run(&["list", "--page-token", "nope"]).code, 1);
    let albums = env.run(&["--json", "album", "list", "--limit", "1"]);
    let doc: Value = serde_json::from_str(&albums.stdout).unwrap();
    assert_eq!(doc["data"].as_array().unwrap().len(), 1);
    assert_eq!(doc["meta"]["next_page_token"], "o1");
}
