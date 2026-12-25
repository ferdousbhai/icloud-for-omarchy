//! The built binary's command line against the fake Find My server
//! (examples/fake_findme.rs) through `icloud-session`'s mock mode: no D-Bus,
//! no Apple account, and a temporary data directory for the history.

#[path = "../../findmy/examples/fake_findme.rs"]
mod fake;

use std::net::TcpListener;
use std::path::Path;
use std::process::Output;
use std::sync::Arc;

use icloud_app::testing::{app_command, code, envelope, failure, failure_code, stderr, stdout};
use icloud_findmy::history::{History, RETENTION_SECS};
use icloud_findmy::models::Fix;
use serde_json::Value;

const IPHONE: &str = "aVBob25lMTUtZml4dHVyZS1kZXZpY2UtaWQ=";
const MAC: &str = "TWFjQm9va0Fpci1maXh0dXJlLWRldmljZS1pZA==";

struct Env {
    base: String,
    state: Arc<fake::State>,
    dir: icloud_session::temp::TempDir,
}

/// A fake server of its own (its walk and recorded actions) per test.
fn start() -> Env {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let state = Arc::new(fake::State::default());
    let s = state.clone();
    std::thread::spawn(move || fake::serve_with(listener, s));
    Env {
        base,
        state,
        dir: icloud_session::temp::tempdir().unwrap(),
    }
}

impl Env {
    fn data(&self) -> std::path::PathBuf {
        self.dir.path().join("data")
    }

    fn run(&self, args: &[&str]) -> Output {
        run_at(&self.base, self.dir.path(), args)
    }

    /// The `data` of the JSON envelope on stdout (every caller passes `--json`).
    fn json(&self, args: &[&str]) -> Value {
        let out = self.run(args);
        assert_eq!(code(&out), 0, "{args:?}: {}", stderr(&out));
        envelope(&out.stdout)["data"].clone()
    }

    /// A human-readable run: `--styled` forces text even when piped.
    fn styled(&self, args: &[&str]) -> Output {
        styled_at(&self.base, self.dir.path(), args)
    }

    fn actions(&self) -> Vec<Value> {
        self.state.actions()
    }
}

/// Runs the binary against the fake server (see [`command`]), so nothing
/// reaches the real history.
fn run_at(base: &str, tmp: &Path, args: &[&str]) -> Output {
    app_command(env!("CARGO_BIN_EXE_icloud"), "findmy", base, tmp)
        .args(args)
        .output()
        .unwrap()
}

/// `--styled` forces human text even when piped (tests run with no terminal).
fn styled_at(base: &str, tmp: &Path, args: &[&str]) -> Output {
    let mut a = args.to_vec();
    a.push("--styled");
    run_at(base, tmp, &a)
}

#[test]
fn devices_lists_every_field_and_coords_only_when_asked() {
    let env = start();
    let out = env.styled(&["list"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let text = stdout(&out);
    for want in [
        "Test's iPhone",
        "iPhone 15 Pro (iphone)",
        IPHONE,
        "82%",
        "54%, charging",
        "online",
        "offline",
        "±5 m",
        "last fix: none",
    ] {
        assert!(text.contains(want), "missing {want:?} in\n{text}");
    }
    assert!(!text.contains("coords:"), "{text}");
    assert!(
        env.styled(&["list", "--coords"])
            .stdout
            .windows(7)
            .any(|w| w == b"coords:")
    );

    let list = env.json(&["list", "--json"]);
    let list = list.as_array().unwrap();
    assert_eq!(list.len(), 4);
    let phone = &list[0];
    assert_eq!(phone["id"], IPHONE);
    assert_eq!(phone["class"], "iphone");
    assert_eq!(phone["battery_percent"], 82);
    assert_eq!(phone["online"], true);
    assert_eq!(phone["last_fix"]["accuracy_m"], 4.7);
    assert!(phone["last_fix"]["time"].as_str().unwrap().ends_with('Z'));
    assert!(phone["last_fix"].get("lat").is_none());
    assert!(list[3]["last_fix"].is_null());

    let list = env.json(&["list", "--json", "--coords"]);
    assert!(list[0]["last_fix"]["lat"].is_f64());

    // Recorded in --data-dir, as the app records after a refresh.
    assert!(env.data().join("history.db").exists());
    assert!(!env.dir.path().join("xdg").join("icloud-findmy").exists());
}

#[test]
fn devices_locate_asks_for_a_fresh_fix() {
    let (a, b) = (start(), start());
    let last = a.json(&["list", "--json", "--coords"]);
    let fresh = b.json(&["list", "--json", "--coords", "--locate"]);
    // Only the locating refreshClient walks the fake iPhone.
    assert_ne!(last[0]["last_fix"]["lat"], fresh[0]["last_fix"]["lat"]);
}

#[test]
fn locate_prints_a_fresh_fix_with_coordinates() {
    let env = start();
    let fix = env.json(&["locate", "test's iphone", "--json"]);
    assert_eq!(fix["id"], IPHONE);
    assert!(fix["last_fix"]["lat"].is_f64() && fix["last_fix"]["lon"].is_f64());
    assert!(fix["last_fix"]["age_secs"].as_i64().unwrap() < 60);

    let out = env.styled(&["locate", IPHONE]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert!(stdout(&out).contains("coords:"), "{}", stdout(&out));
}

#[test]
fn locate_gives_up_on_a_device_with_only_an_old_fix() {
    let env = start();
    let out = env.styled(&["locate", "watch", "--wait", "1"]);
    assert_eq!(code(&out), 1);
    assert!(stderr(&out).contains("no fresh fix within 1 s"), "{}", stderr(&out));
}

#[test]
fn locate_refuses_a_wait_too_long_to_count() {
    let env = start();
    let out = env.run(&["locate", IPHONE, "--wait", "18446744073709551615"]);
    let err = failure(&out);
    assert_eq!(err["error"]["code"], "usage");
    assert!(err["error"]["message"].as_str().unwrap().contains("--wait"), "{err}");
}

#[test]
fn play_sound_needs_yes_without_a_terminal() {
    let env = start();
    let out = env.styled(&["sound", "Test's iPhone"]);
    assert_eq!(code(&out), 1);
    assert!(stderr(&out).contains("--yes"), "{}", stderr(&out));
    assert!(env.actions().is_empty());

    let out = env.styled(&["sound", "TEST'S IPHONE", "--yes"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert_eq!(stdout(&out).trim(), "Playing a sound on Test's iPhone");
    let actions = env.actions();
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0]["endpoint"], "playSound");
    assert_eq!(actions[0]["body"]["device"], IPHONE);

    let done = env.json(&["sound", MAC, "--yes", "--json"]);
    assert!(done.get("ok").is_none(), "the envelope carries ok: {done}");
    assert_eq!(done["action"], "play_sound");
    assert_eq!(done["device"]["id"], MAC);
    assert_eq!(env.actions()[1]["body"]["device"], MAC);
}

#[test]
fn ambiguous_or_unknown_names_list_the_devices_and_act_on_none() {
    let env = start();
    let out = env.styled(&["sound", "test's", "--yes"]);
    assert_eq!(code(&out), 1);
    let err = stderr(&out);
    assert!(err.starts_with("error: \"test's\" matches 4 devices\nhint: "), "{err}");
    assert!(err.contains(IPHONE), "{err}");

    let out = env.styled(&["sound", "nokia", "--yes"]);
    assert_eq!(code(&out), 1);
    assert!(stderr(&out).contains("no device matches"), "{}", stderr(&out));
    // Both exit 1; the machine-readable code tells them apart. The failure
    // object is on stderr in a machine mode, the device list in the hint.
    for (name, want) in [("nokia", "not_found"), ("test's", "ambiguous")] {
        let out = env.run(&["sound", name, "--yes", "--json"]);
        let err = failure(&out);
        assert_eq!(err["error"]["code"].as_str(), Some(want), "{name}");
        assert!(!err["error"]["message"].as_str().unwrap().contains('\n'), "{err}");
        assert!(err["error"]["hint"].as_str().unwrap().contains(MAC), "{err}");
    }

    // The AirPods cannot do Lost Mode in the fixture.
    let out = env.styled(&["lost-mode", "airpods", "--phone", "1", "--message", "m", "--yes"]);
    assert_eq!(code(&out), 1);
    assert!(stderr(&out).contains("does not support Lost Mode"), "{}", stderr(&out));
    assert!(env.actions().is_empty());
}

#[test]
fn lost_mode_sends_phone_and_message() {
    let env = start();
    let out = env.run(&["lost-mode", "macbook", "--phone", "+1555", "--message", "Lost"]);
    let err = failure(&out);
    assert_eq!(err["error"]["code"], "usage");
    assert!(err["error"]["hint"].as_str().unwrap().contains("--yes"), "{err}");
    let out = env.run(&["lost-mode", "macbook", "--phone", "+1555", "--yes"]);
    assert_eq!(failure_code(&out), "usage", "--message is required");
    assert!(env.actions().is_empty());

    let done = env.json(&[
        "lost-mode",
        "macbook",
        "--phone=+1 555 0100",
        "--message",
        " Please call me ",
        "--yes",
        "--json",
    ]);
    assert_eq!(done["action"], "lost_mode");
    let actions = env.actions();
    assert_eq!(actions.len(), 1);
    let body = &actions[0]["body"];
    assert_eq!(actions[0]["endpoint"], "lostDevice");
    assert_eq!(body["device"], MAC);
    assert_eq!(body["ownerNbr"], "+1 555 0100");
    assert_eq!(body["text"], "Please call me");
    assert_eq!(body["lostModeEnabled"], true);
}

#[test]
fn history_shows_the_trail_by_name_or_offline_by_id() {
    let env = start();
    env.json(&["list", "--json"]);
    // History keeps whole seconds and skips a fix no newer than the last.
    std::thread::sleep(std::time::Duration::from_millis(1100));
    env.json(&["list", "--json", "--locate"]);
    let trail = env.json(&["history", "test's iphone", "--json"]);
    assert_eq!(trail["device"]["id"], IPHONE);
    let points = trail["points"].as_array().unwrap();
    assert!(points.len() >= 2, "{trail}");
    assert!(points[0]["lat"].is_f64() && points[0]["time"].is_string());

    // A known ID needs no server at all.
    let dead = "http://127.0.0.1:9";
    let out = styled_at(dead, env.dir.path(), &["history", IPHONE, "--since", "1h"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert!(stdout(&out).contains("positions since"), "{}", stdout(&out));
    // --count is the number of positions, not 1 for the one object.
    let out = run_at(dead, env.dir.path(), &["history", IPHONE, "--count"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert_eq!(stdout(&out).trim(), points.len().to_string());
    let out = run_at(dead, env.dir.path(), &["history", IPHONE]);
    let summary = envelope(&out.stdout)["summary"].as_str().unwrap().to_string();
    assert_eq!(summary, format!("{} positions", points.len()));
    // History has no ids: --ids-only prints the data, with a note.
    let out = run_at(dead, env.dir.path(), &["history", IPHONE, "--ids-only"]);
    assert_eq!(code(&out), 0);
    assert_eq!(envelope(&out.stdout)["device"]["id"], IPHONE);
    assert!(stderr(&out).starts_with("note: "), "{}", stderr(&out));
    // An unknown ID needs the server, which is gone: count 0 is not faked.
    let out = run_at(dead, env.dir.path(), &["history", "nothing", "--count"]);
    assert_eq!(failure_code(&out), "offline");

    let out = env.run(&["history", "iphone", "--since", "soon"]);
    assert_eq!(failure_code(&out), "usage");
}

#[test]
fn prune_history_deletes_rows_past_retention() {
    let env = start();
    let now = icloud_session::time::now_ms() / 1000;
    let fix = |lat, ts: i64| Fix {
        lat,
        lon: 25.0,
        accuracy: 5.0,
        ts_ms: ts * 1000,
        is_old: false,
    };
    {
        let h = History::open(&env.data().join("history.db")).unwrap();
        h.record("old", &fix(10.0, now - RETENTION_SECS - 60), None).unwrap();
        h.record("new", &fix(20.0, now - 60), None).unwrap();
    }
    let out = env.run(&["prune"]);
    let envelope = envelope(&out.stdout);
    assert_eq!(envelope["summary"], "Deleted 1 position");
    let out = &envelope["data"];
    assert_eq!(out["deleted"], 1);
    assert_eq!(out["remaining"], 1);
    assert_eq!(out["retention_days"], 30);
    let out = env.styled(&["prune"]);
    assert_eq!(stdout(&out).trim(), "Deleted 0 positions older than 30 days; 1 remain.");
    let out = env.run(&["prune", "--count"]);
    assert_eq!(stdout(&out).trim(), "0");
}

#[test]
fn usage_errors_are_code_usage_and_exit_1() {
    let env = start();
    for args in [
        &["frobnicate"][..],
        &["list", "--wait", "3"],
        &["locate"],
        &["locate", "a", "b"],
        &["list", "--bogus"],
    ] {
        let out = env.run(args);
        assert_eq!(failure_code(&out), "usage", "{args:?}");
    }
    // Help never touches the network or the history.
    let help = |args: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_icloud"))
            .arg("findmy")
            .args(args)
            .env("ICLOUD_SESSION_MOCK", "1")
            .env("ICLOUD_SESSION_MOCK_URL", "http://127.0.0.1:9")
            .output()
            .unwrap()
    };
    let out = help(&["help"]);
    assert_eq!(code(&out), 0);
    assert!(stdout(&out).contains("sound"), "{}", stdout(&out));
    // Every command has its own --help (and `help COMMAND`), with its JSON
    // shape and the exit codes.
    for cmd in ["list", "locate", "sound", "lost-mode", "history", "prune"] {
        for args in [&[cmd, "--help"][..], &["help", cmd]] {
            let out = help(args);
            assert_eq!(code(&out), 0, "{args:?}");
            let text = stdout(&out);
            assert!(
                text.contains(&format!("Usage: icloud findmy {cmd}"))
                    && text.contains("JSON:")
                    && text.contains("Exit codes: 0 ok, 1 any failure"),
                "{text}"
            );
        }
    }
    assert!(env.actions().is_empty());
    // A usage error with --json is the JSON error object, on one line of
    // stderr and nothing else; --json may come before the command.
    let out = env.run(&["--json", "locate"]);
    let env_err = failure(&out);
    assert_eq!(env_err["ok"], false);
    assert_eq!(env_err["error"]["code"], "usage");
    assert_eq!(
        env_err["error"]["hint"],
        "Try: icloud findmy locate <NAME|ID> (run `icloud findmy locate --help`)"
    );
    assert_eq!(stderr(&out).lines().count(), 1, "{}", stderr(&out));
    // Piped with no flag is a machine too.
    let out = env.run(&["locate"]);
    assert_eq!(failure_code(&out), "usage");
    // In text mode clap's own message goes to stderr, nothing to stdout.
    let out = env.run(&["locate", "--styled"]);
    assert_eq!(code(&out), 1);
    assert!(out.stdout.is_empty(), "{}", stdout(&out));
    assert!(stderr(&out).starts_with("error: "), "{}", stderr(&out));
    let listed = env.json(&["--json", "list"]);
    assert!(listed.as_array().is_some_and(|a| !a.is_empty()));
}

/// A server answering every request with `status`.
fn answering(status: u16) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = icloud_session::test_http::Server::from_listener(listener, None).unwrap();
    std::thread::spawn(move || {
        for request in server.incoming_requests() {
            let _ = request.respond(icloud_session::test_http::Response::empty(status));
        }
    });
    base
}

#[test]
fn find_my_password_needed_is_find_my_auth_required() {
    let tmp = icloud_session::temp::tempdir().unwrap();
    let out = styled_at(&answering(450), tmp.path(), &["list"]);
    assert_eq!(code(&out), 1, "{}", stderr(&out));
    assert!(stderr(&out).contains("sign-in --find-my"), "{}", stderr(&out));

    let out = run_at(&answering(450), tmp.path(), &["list", "--json"]);
    let err = failure(&out);
    assert_eq!(err["ok"], false);
    assert_eq!(err["error"]["code"], "find_my_auth_required");
    // The remediation is the hint, not part of the message.
    assert!(
        !err["error"]["message"].as_str().unwrap().contains("icloud-session"),
        "{err}"
    );
    assert!(
        err["error"]["hint"].as_str().unwrap().contains("sign-in --find-my"),
        "{err}"
    );
}

#[test]
fn server_errors_are_http_with_a_hint_and_other_http_errors_without() {
    let tmp = icloud_session::temp::tempdir().unwrap();
    let out = run_at(&answering(503), tmp.path(), &["list"]);
    let err = failure(&out);
    assert_eq!(err["error"]["code"], "http");
    assert!(err["error"]["hint"].is_string());
    let out = run_at(&answering(404), tmp.path(), &["list"]);
    let err = failure(&out);
    assert_eq!(err["error"]["code"], "http");
    assert!(err["error"]["hint"].is_null(), "{err}");
}

#[test]
fn offline_is_code_offline_with_a_hint() {
    let tmp = icloud_session::temp::tempdir().unwrap();
    for args in [&["list"][..], &["list", "--json"], &["locate", "x", "--quiet"]] {
        let out = run_at("http://127.0.0.1:9", tmp.path(), args);
        let err = failure(&out);
        assert_eq!(err["error"]["code"], "offline", "{err}");
        assert!(err["error"]["hint"].is_string(), "{err}");
        assert_eq!(stderr(&out).lines().count(), 1, "{}", stderr(&out));
    }
    let out = styled_at("http://127.0.0.1:9", tmp.path(), &["list"]);
    assert_eq!(code(&out), 1);
    assert!(out.stdout.is_empty());
    assert!(stderr(&out).starts_with("error: offline: "), "{}", stderr(&out));
}

#[test]
fn a_bad_answer_is_bad_response() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = icloud_session::test_http::Server::from_listener(listener, None).unwrap();
    std::thread::spawn(move || {
        for request in server.incoming_requests() {
            let _ = request.respond(icloud_session::test_http::Response::from_string(
                "<html>maintenance</html>",
            ));
        }
    });
    let tmp = icloud_session::temp::tempdir().unwrap();
    let out = run_at(&base, tmp.path(), &["list"]);
    let err = failure(&out);
    assert_eq!(err["error"]["code"], "bad_response");
    assert!(err["error"]["hint"].is_string());
}

#[test]
fn signed_out_is_sign_in_required() {
    // Mock mode has no daemon to confirm a 421 with: it means signed out.
    let tmp = icloud_session::temp::tempdir().unwrap();
    let out = styled_at(&answering(421), tmp.path(), &["list"]);
    assert_eq!(code(&out), 1, "{}", stderr(&out));
    let err = stderr(&out);
    assert!(err.starts_with("error: sign in to iCloud required"), "{err}");
    assert!(err.contains("\nhint: run `icloud auth sign-in`"), "{err}");
    let out = run_at(&answering(421), tmp.path(), &["list"]);
    let err = failure(&out);
    assert_eq!(err["error"]["code"], "sign_in_required");
    assert!(
        err["error"]["hint"].as_str().unwrap().contains("icloud auth sign-in"),
        "{err}"
    );
}

/// The output modes: the envelope when piped (no flag), `--quiet` the data,
/// `--ids-only` the ids, `--count` the number; flags combine by precedence.
#[test]
fn output_modes() {
    let env = start();
    let out = env.run(&["list"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert!(out.stderr.is_empty(), "{}", stderr(&out));
    let whole = envelope(&out.stdout);
    assert_eq!(whole["ok"], true);
    assert_eq!(whole["summary"], "4 devices");
    assert_eq!(whole["data"].as_array().unwrap().len(), 4);
    assert!(
        stdout(&out).trim_start().starts_with("{\n  \"ok\": true,"),
        "ok first: {}",
        stdout(&out)
    );

    // The fake stamps fixes with "now": compare without the fix times.
    let timeless = |mut v: Value| {
        for d in v.as_array_mut().unwrap() {
            d["last_fix"].as_object_mut().map(|f| f.remove("timestamp_ms"));
            d["last_fix"].as_object_mut().map(|f| f.remove("time"));
            d["last_fix"].as_object_mut().map(|f| f.remove("age_secs"));
        }
        v
    };
    let out = env.run(&["list", "--quiet"]);
    assert_eq!(timeless(envelope(&out.stdout)), timeless(whole["data"].clone()));

    let ids: Vec<String> = whole["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["id"].as_str().unwrap().to_string())
        .collect();
    let out = env.run(&["list", "--ids-only"]);
    assert_eq!(stdout(&out).lines().collect::<Vec<_>>(), ids);
    let out = env.run(&["list", "--count"]);
    assert_eq!(stdout(&out).trim(), "4");

    // Combinations are not usage errors: ids-only > count > quiet > json > styled.
    for (args, want) in [
        (&["--json", "list", "--quiet"][..], "quiet"),
        (&["list", "--ids-only", "--count"], "ids"),
        (&["--styled", "--json", "list"], "json"),
        (&["list", "--quiet", "--quiet"], "quiet"),
        (&["--count", "list", "--json", "--styled"], "count"),
    ] {
        let out = env.run(args);
        assert_eq!(code(&out), 0, "{args:?}: {}", stdout(&out));
        let text = stdout(&out);
        match want {
            "quiet" => assert_eq!(
                timeless(envelope(&out.stdout)),
                timeless(whole["data"].clone()),
                "{args:?}"
            ),
            "json" => assert_eq!(envelope(&out.stdout)["ok"], true, "{args:?}"),
            "ids" => assert_eq!(text.lines().count(), 4, "{args:?}"),
            _ => assert_eq!(text.trim(), "4", "{args:?}"),
        }
    }

    // play-sound has the device's id.
    let out = env.run(&["sound", MAC, "--yes", "--ids-only"]);
    assert_eq!(stdout(&out).trim(), MAC);
    let out = env.run(&["sound", MAC, "--yes"]);
    assert_eq!(
        envelope(&out.stdout)["summary"],
        "Playing a sound on Test's MacBook Air"
    );
}

/// A machine-mode failure is the JSON error object on one line of stderr
/// and nothing on stdout, which holds only results; a text-mode one is
/// `error:` (and `hint:`) on stderr only. Either exits 1.
#[test]
fn errors_go_where_the_mode_says() {
    let env = start();
    for args in [
        &["locate", "nokia"][..],
        &["locate", "nokia", "--quiet"],
        &["locate", "nokia", "--count"],
    ] {
        let out = env.run(args);
        let err = failure(&out);
        assert_eq!(stderr(&out).lines().count(), 1, "{args:?}: {}", stderr(&out));
        // Parsed map order depends on serde_json's preserve_order (feature
        // unification); the byte check below pins `ok` first.
        let mut keys: Vec<&String> = err.as_object().unwrap().keys().collect();
        keys.sort();
        assert_eq!(keys, ["error", "ok"]);
        let mut fields: Vec<&String> = err["error"].as_object().unwrap().keys().collect();
        fields.sort();
        assert_eq!(fields, ["code", "hint", "message"]);
        assert!(stderr(&out).starts_with("{\"ok\":false,"), "{}", stderr(&out));
    }
    let out = env.styled(&["locate", "nokia"]);
    assert_eq!(code(&out), 1);
    assert!(out.stdout.is_empty());
    let err = stderr(&out);
    assert!(err.starts_with("error: no device matches \"nokia\"\nhint: "), "{err}");
}

/// `list --cached` prints the devices as this computer last heard of them, with when that was, and asks
/// Apple nothing: what the bar widget's card shows. The file it reads holds no position.
#[test]
fn devices_cached_reads_what_was_last_heard_and_asks_nothing() {
    use std::os::unix::fs::PermissionsExt;
    let env = start();
    // Nothing heard of yet: said, not an empty list.
    let out = env.run(&["list", "--cached", "--json"]);
    assert_eq!(failure_code(&out), "not_cached");
    assert!(
        failure(&out)["error"]["hint"]
            .as_str()
            .unwrap()
            .contains("icloud findmy list")
    );
    let live = env.json(&["list", "--json"]);
    let file = env.data().join("devices.json");
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(!text.contains("latitude") && !text.contains("\"lat\""), "{text}");
    assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    let stored: Value = serde_json::from_str(&text).unwrap();
    let at = stored["at"].as_i64().unwrap();

    // With the server gone it reads the same devices.
    let gone = "http://127.0.0.1:9";
    let out = run_at(gone, env.dir.path(), &["list", "--cached", "--json"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let v = envelope(&out.stdout);
    let cached = v["data"].as_array().unwrap();
    assert_eq!(cached.len(), 4);
    assert!(v["summary"].as_str().unwrap().starts_with("4 devices, as of "), "{v}");
    for (was, is) in live.as_array().unwrap().iter().zip(cached) {
        for field in [
            "id",
            "name",
            "model",
            "class",
            "battery_percent",
            "charging",
            "online",
            "lost_mode",
            "can_play_sound",
            "can_lost_mode",
        ] {
            assert_eq!(was[field], is[field], "{field}");
        }
        assert_eq!(was["last_fix"]["timestamp_ms"], is["last_fix"]["timestamp_ms"]);
        assert!(is["last_fix"].get("lat").is_none());
        assert_eq!(is["as_of_unix"], at);
        assert!(is["as_of"].as_str().unwrap().ends_with('Z'));
        assert!(was.get("as_of").is_none());
    }
    let out = run_at(gone, env.dir.path(), &["list", "--cached", "--ids-only"]);
    assert_eq!(stdout(&out).lines().next(), Some(IPHONE));
    let out = styled_at(gone, env.dir.path(), &["list", "--cached"]);
    let text = stdout(&out);
    assert!(text.contains("Test's iPhone\t82%\tonline"), "{text}");
    assert!(text.lines().last().unwrap().starts_with("as of "), "{text}");
    // It is one thing or the other.
    for args in [&["list", "--cached", "--locate"][..], &["list", "--cached", "--coords"]] {
        assert_eq!(failure_code(&env.run(args)), "usage", "{args:?}");
    }
    // A file that does not read is none, and the next refresh writes it again.
    std::fs::write(&file, "half a li").unwrap();
    assert_eq!(failure_code(&env.run(&["list", "--cached"])), "not_cached");
    env.json(&["list", "--json"]);
    assert_eq!(env.json(&["list", "--cached", "--json"]).as_array().unwrap().len(), 4);
}

/// `icloud findmy open ID` runs the window's binary with `open` and the id, as one argument, for a device this
/// computer has heard of. Anything else after `open` opens nothing, and nothing of it asks Apple.
#[test]
fn open_with_an_id_runs_the_app_at_that_device() {
    let env = start();
    let app = env.dir.path().join("icloud-findmy-app");
    let marker = env.dir.path().join("ran");
    icloud_app::testing::write_script(
        &app,
        &format!("#!/bin/sh\necho \"$#\" \"$@\" > '{}'\nexit 7\n", marker.display()),
    );
    let run = |args: &[&str]| {
        app_command(
            env!("CARGO_BIN_EXE_icloud"),
            "findmy",
            "http://127.0.0.1:9",
            env.dir.path(),
        )
        .args(args)
        .env("ICLOUD_FINDMY_APP", &app)
        .output()
        .unwrap()
    };
    // Before any device was heard of, none is known.
    assert_eq!(failure_code(&run(&["open", MAC])), "not_found");
    env.json(&["list", "--json"]);
    for id in [IPHONE, MAC] {
        let _ = std::fs::remove_file(&marker);
        let out = run(&["open", id]);
        assert_eq!(code(&out), 7, "{id}: {}", stderr(&out));
        assert_eq!(std::fs::read_to_string(&marker).unwrap().trim(), format!("2 open {id}"));
    }
    std::fs::remove_file(&marker).unwrap();
    for (args, wanted) in [
        (&["open", "Tm8tc3VjaC1kZXZpY2U="][..], "not_found"),
        (&["open", "Test's iPhone"], "usage"),
        (&["open", "two words"], "usage"),
        (&["open", "a;b"], "usage"),
        (&["open", ""], "usage"),
        (&["open", IPHONE, MAC], "usage"),
        (&["open", "--", "-x"], "usage"),
        (&["open", "-x"], "usage"),
    ] {
        let out = run(args);
        assert_eq!(failure_code(&out), wanted, "{args:?}");
        assert!(!marker.exists(), "{args:?} opened the window");
    }
}

/// `icloud findmy open` is what the desktop entry runs: it becomes the
/// window's binary (`$ICLOUD_FINDMY_APP` here, standing in for
/// /usr/lib/icloud-findmy/icloud-findmy-app), with no arguments, and its
/// exit is the window's. Help lists it, and help and the version need no
/// display.
#[test]
fn open_runs_the_window_and_help_needs_no_display() {
    let tmp = icloud_session::temp::tempdir().unwrap();
    let app = tmp.path().join("icloud-findmy-app");
    let marker = tmp.path().join("ran");
    icloud_app::testing::write_script(
        &app,
        &format!("#!/bin/sh\necho \"$#\" > '{}'\nexit 0\n", marker.display()),
    );
    let run = |args: &[&str], app: &Path| {
        // A test thread forking while the script was open for writing holds
        // its fd until that child execs: "Text file busy" for a moment.
        for _ in 0..50 {
            let out = std::process::Command::new(env!("CARGO_BIN_EXE_icloud"))
                .arg("findmy")
                .args(args)
                .env("ICLOUD_FINDMY_APP", app)
                .env("ICLOUD_SESSION_MOCK", "1")
                .env("ICLOUD_SESSION_MOCK_URL", "http://127.0.0.1:9")
                .env_remove("DISPLAY")
                .env_remove("WAYLAND_DISPLAY")
                .stdin(std::process::Stdio::null())
                .output()
                .unwrap();
            if !stderr(&out).contains("Text file busy") {
                return out;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        panic!("{} stayed busy", app.display());
    };
    let out = run(&["open"], &app);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert!(out.stdout.is_empty(), "{}", stdout(&out));
    assert_eq!(std::fs::read_to_string(&marker).unwrap().trim(), "0");

    // No window to start is a failure like any other, on one line of stderr
    // when piped.
    let out = run(&["open"], &tmp.path().join("missing"));
    assert_eq!(failure_code(&out), "error");
    assert!(
        failure(&out)["error"]["message"]
            .as_str()
            .unwrap()
            .contains("cannot open the app")
    );
    assert_eq!(stderr(&out).lines().count(), 1, "{}", stderr(&out));

    for args in [&["--help"][..], &["help"]] {
        let out = run(args, &app);
        assert_eq!(code(&out), 0, "{args:?}");
        let help = stdout(&out);
        assert!(
            help.lines()
                .any(|l| l.trim_start().starts_with("open ") && l.contains("Open the Find My window")),
            "{help}"
        );
    }
    let out = run(&["open", "--help"], &app);
    assert_eq!(code(&out), 0);
    assert!(stdout(&out).contains("Usage: icloud findmy open"), "{}", stdout(&out));
}

/// `show` is one device, live or as last heard of; `list` pages; `sound` and `lost-mode` take --dry-run,
/// which names the device and sends nothing.
#[test]
fn show_pages_and_dry_runs() {
    let env = start();
    let all = env.json(&["list", "--json"]);
    let n = all.as_array().unwrap().len();
    assert!(n >= 2, "{all}");
    let out = env.run(&["list", "--json", "--limit", "1"]);
    let doc = envelope(&out.stdout);
    assert_eq!(doc["data"].as_array().unwrap().len(), 1);
    assert_eq!(doc["meta"]["next_page_token"], "o1");
    let second = env.json(&["list", "--json", "--limit", "1", "--page-token", "o1"]);
    assert_eq!(second[0]["id"], all[1]["id"]);
    assert_eq!(
        env.json(&["list", "--json", "--limit", "1", "--all"])
            .as_array()
            .unwrap()
            .len(),
        n
    );
    assert_eq!(
        env.json(&["list", "--json", "--cached", "--limit", "1"])
            .as_array()
            .unwrap()
            .len(),
        1
    );

    let one = env.json(&["show", "--json", MAC]);
    assert_eq!(one["id"], MAC);
    assert!(one["last_fix"].get("lat").is_some(), "{one}");
    let cached = env.json(&["show", "--json", "--cached", MAC]);
    assert_eq!((cached["id"].as_str(), cached["as_of"].is_string()), (Some(MAC), true));
    assert_eq!(failure_code(&env.run(&["show", "nokia"])), "not_found");

    let before = env.actions().len();
    let would = env.json(&["sound", "--json", MAC, "--dry-run"]);
    assert_eq!(
        (would["dry_run"].as_bool(), would["device"]["id"].as_str()),
        (Some(true), Some(MAC))
    );
    let would = env.json(&[
        "lost-mode",
        "--json",
        MAC,
        "--phone",
        "1",
        "--message",
        "m",
        "--dry-run",
    ]);
    assert_eq!(would["action"], "lost_mode");
    assert_eq!(env.actions().len(), before, "a dry run sent something");
    // Without --yes and nobody to ask: refused before anything is asked of Apple.
    let out = env.run(&["sound", MAC]);
    assert_eq!(failure_code(&out), "usage");
    assert!(failure(&out)["error"]["hint"].as_str().unwrap().contains("--yes"));
}
